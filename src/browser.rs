use std::{cell::Cell, fs, path::PathBuf, rc::Rc};

use crate::theme::{Settings, app_dir};
use anyhow::{Context, Result};
use async_channel::Sender;
use gpui::Window;
use url::Url;
use webview2_com::{
    ClearBrowsingDataCompletedHandler, HistoryChangedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE,
        COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, ICoreWebView2_13, ICoreWebView2Profile2,
    },
    NavigationCompletedEventHandler,
};
use windows_core::Interface;
use wry::{NewWindowResponse, Rect, Theme, WebContext, WebView, WebViewBuilder, WebViewExtWindows};

use crate::audio_ads;
use crate::playback::{Control, LibraryAction, Playback, Queue, RowResult, SearchResponse};

pub const MUSIC_URL: &str = "https://vk.com/audio";
pub const LOGIN_URL: &str = "https://m.vk.ru/login?to=audio";

pub enum BrowserEvent {
    SessionCleared(bool),
    Finished { success: bool },
    HistoryChanged,
    Playback(Option<Playback>),
    Queue(Option<Queue>),
    Search(u32, Option<SearchResponse>),
    Library(u32, bool, Option<SearchResponse>),
    Row(u32, Option<RowResult>),
}

pub struct MusicBrowser {
    pub view: WebView,
    audio_filter: Rc<Cell<bool>>,
    events: Sender<BrowserEvent>,
    _profile: WebContext,
}

impl MusicBrowser {
    pub fn new(
        window: &Window,
        bounds: Rect,
        events: Sender<BrowserEvent>,
        profile: Option<&std::path::Path>,
    ) -> Result<Self> {
        let path = match profile {
            Some(path) => path.to_owned(),
            None => app_dir()?.join("WebView2"),
        };
        Self::in_profile(window, bounds, events, path)
    }

    fn in_profile(
        window: &Window,
        bounds: Rect,
        events: Sender<BrowserEvent>,
        profile_dir: PathBuf,
    ) -> Result<Self> {
        fs::create_dir_all(&profile_dir).context("Не удалось создать профиль WebView2.")?;
        let mut profile = WebContext::new(Some(profile_dir));

        let view = WebViewBuilder::new_with_web_context(&mut profile)
            .with_bounds(bounds)
            .with_background_color((16, 20, 33, 255))
            .with_visible(false)
            .with_focused(false)
            .with_initialization_script_for_main_only(include_str!("playback.js"), true)
            .with_navigation_handler(|url| is_vk_url(&url))
            .with_new_window_req_handler(|url, _| {
                if url == "about:blank" || is_vk_url(&url) {
                    NewWindowResponse::Allow
                } else {
                    NewWindowResponse::Deny
                }
            })
            .build_as_child(window)
            .context("Не удалось запустить Microsoft Edge WebView2.")?;

        let audio_filter =
            audio_ads::install(&view).context("Не удалось включить фильтр аудиорекламы.")?;
        let core = view.webview();
        let navigation_events = events.clone();
        let history_events = events.clone();
        // The controller owns the callbacks. They only send messages to the GPUI thread.
        unsafe {
            core.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut success = false.into();
                        let mut error = Default::default();
                        args.IsSuccess(&mut success)?;
                        args.WebErrorStatus(&mut error)?;
                        if success.as_bool()
                            || error != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED
                        {
                            let _ = navigation_events.try_send(BrowserEvent::Finished {
                                success: success.as_bool(),
                            });
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            core.add_HistoryChanged(
                &HistoryChangedEventHandler::create(Box::new(move |_, _| {
                    let _ = history_events.try_send(BrowserEvent::HistoryChanged);
                    Ok(())
                })),
                &mut 0,
            )?;
        }

        Ok(Self {
            view,
            audio_filter,
            events,
            _profile: profile,
        })
    }

    pub fn apply_settings(&self, prefs: Settings) {
        self.audio_filter.set(prefs.audio_filter);
        let _ = self.view.set_theme(if prefs.light {
            Theme::Light
        } else {
            Theme::Dark
        });
        let _ = self.view.set_background_color(if prefs.light {
            (255, 255, 255, 255)
        } else {
            (0, 0, 0, 255)
        });
    }

    // Called on a blank WebView after closing the old player. Only the player's
    // private WebView2 profile is involved. Wait for completion before visiting VK.
    pub fn clear_session(&self) -> Result<()> {
        let events = self.events.clone();
        unsafe {
            let profile = self
                .view
                .webview()
                .cast::<ICoreWebView2_13>()?
                .Profile()?
                .cast::<ICoreWebView2Profile2>()?;
            profile.ClearBrowsingData(
                COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE,
                &ClearBrowsingDataCompletedHandler::create(Box::new(move |result| {
                    let _ = events.try_send(BrowserEvent::SessionCleared(result.is_ok()));
                    Ok(())
                })),
            )?;
        }
        Ok(())
    }

    pub fn on_identity_page(&self) -> bool {
        self.view
            .url()
            .ok()
            .and_then(|url| Url::parse(&url).ok())
            .is_some_and(|url| {
                matches!(
                    url.host_str(),
                    Some(
                        "id.vk.com"
                            | "id.vk.ru"
                            | "login.vk.com"
                            | "login.vk.ru"
                            | "oauth.vk.ru"
                            | "oauth.vk.com"
                    )
                )
            })
    }

    pub fn returned_from_login(&self) -> bool {
        self.view.url().is_ok_and(|url| is_login_return(&url))
    }

    pub fn sample_playback(&self) -> wry::Result<()> {
        let events = self.events.clone();
        self.view.evaluate_script_with_callback(
            "window.belyashPlayer?.snapshot() ?? null",
            move |value| {
                let snapshot = (value.len() < 32_768)
                    .then(|| serde_json::from_str::<Playback>(&value).ok())
                    .flatten();
                let _ = events.try_send(BrowserEvent::Playback(snapshot));
            },
        )
    }

    pub fn control(&self, control: Control) -> wry::Result<()> {
        self.view.evaluate_script(&control.script())
    }

    pub fn change_library(&self, action: LibraryAction, id: &str) -> wry::Result<()> {
        self.view.evaluate_script(&action.script(id))
    }

    pub fn search(&self, serial: u32, text: &str, kind: &str, page: u32) -> wry::Result<()> {
        let args = serde_json::json!([serial, text, kind, page]);
        self.view
            .evaluate_script(&format!("void window.belyashPlayer?.search(...{args})"))
    }

    pub fn open_search(&self, serial: u32, parent: u32, index: usize, id: &str) -> wry::Result<()> {
        let args = serde_json::json!([serial, parent, index, id]);
        self.view
            .evaluate_script(&format!("void window.belyashPlayer?.openSearch(...{args})"))
    }

    pub fn open_track_link(
        &self,
        serial: u32,
        id: &str,
        artist_id: Option<&str>,
    ) -> wry::Result<()> {
        let args = serde_json::json!([serial, id, artist_id]);
        self.view.evaluate_script(&format!(
            "void window.belyashPlayer?.openTrackLink(...{args})"
        ))
    }

    pub fn close_detail(&self, serial: u32) {
        let _ = self
            .view
            .evaluate_script(&format!("void window.belyashPlayer?.closeDetail({serial})"));
    }

    pub fn read_search(&self, serial: u32) -> wry::Result<()> {
        let events = self.events.clone();
        self.view.evaluate_script_with_callback(
            &format!("window.belyashPlayer?.searchResult({serial}) ?? null"),
            move |value| {
                let result = (value.len() < 32 * 1024 * 1024)
                    .then(|| serde_json::from_str::<SearchResponse>(&value).ok())
                    .flatten();
                let _ = events.try_send(BrowserEvent::Search(serial, result));
            },
        )
    }

    pub fn play_result(&self, serial: u32, index: usize, id: &str) -> wry::Result<()> {
        let id = serde_json::Value::from(id);
        self.view.evaluate_script(&format!(
            "void window.belyashPlayer?.playResult({serial},{index},{id})"
        ))
    }

    pub fn library(&self, serial: u32, kind: &str, key: &str) -> wry::Result<()> {
        let args = serde_json::json!([serial, kind, key]);
        self.view
            .evaluate_script(&format!("void window.belyashPlayer?.library(...{args})"))
    }

    pub fn save_playlist(
        &self,
        serial: u32,
        key: &str,
        title: &str,
        description: &str,
        ids: &[String],
    ) -> wry::Result<()> {
        let args = serde_json::json!([serial, key, title, description, ids]);
        self.view.evaluate_script(&format!(
            "void window.belyashPlayer?.savePlaylist(...{args})"
        ))
    }

    pub fn read_library(&self, serial: u32, saving: bool) -> wry::Result<()> {
        let method = if saving {
            "playlistResult"
        } else {
            "libraryResult"
        };
        let events = self.events.clone();
        self.view.evaluate_script_with_callback(
            &format!("window.belyashPlayer?.{method}({serial}) ?? null"),
            move |value| {
                let result = (value.len() < 32 * 1024 * 1024)
                    .then(|| serde_json::from_str::<SearchResponse>(&value).ok())
                    .flatten();
                let _ = events.try_send(BrowserEvent::Library(serial, saving, result));
            },
        )
    }

    pub fn play_library(&self, serial: u32, index: usize, id: &str) -> wry::Result<()> {
        let args = serde_json::json!([serial, index, id]);
        self.view.evaluate_script(&format!(
            "void window.belyashPlayer?.playLibrary(...{args})"
        ))
    }

    pub fn play_queue(&self, index: usize, id: &str, current: &str) -> wry::Result<()> {
        let args = serde_json::json!([index, id, current]);
        self.view
            .evaluate_script(&format!("void window.belyashPlayer?.playQueue(...{args})"))
    }

    pub fn edit_row(
        &self,
        token: u32,
        source: &str,
        serial: u32,
        index: usize,
        id: &str,
        op: &str,
    ) -> wry::Result<()> {
        let args = serde_json::json!([token, source, serial, index, id, op]);
        self.view
            .evaluate_script(&format!("void window.belyashPlayer?.editRow(...{args})"))
    }

    pub fn read_row(&self, token: u32) -> wry::Result<()> {
        let events = self.events.clone();
        self.view.evaluate_script_with_callback(
            &format!("window.belyashPlayer?.editResult({token}) ?? null"),
            move |value| {
                let result = (value.len() < 16 * 1024)
                    .then(|| serde_json::from_str::<RowResult>(&value).ok())
                    .flatten();
                let _ = events.try_send(BrowserEvent::Row(token, result));
            },
        )
    }

    pub fn read_queue(&self, opening: bool) -> wry::Result<()> {
        let events = self.events.clone();
        self.view.evaluate_script_with_callback(
            &format!("window.belyashPlayer?.queue({opening}) ?? null"),
            move |value| {
                let queue = (value.len() < 32 * 1024 * 1024)
                    .then(|| serde_json::from_str::<Queue>(&value).ok())
                    .flatten();
                let _ = events.try_send(BrowserEvent::Queue(queue));
            },
        )
    }
}

// VK ID can return to the mobile site. Use the desktop player only
// after the redirect has finished, never while a challenge is in progress.
fn is_login_return(input: &str) -> bool {
    is_vk_url(input)
        && Url::parse(input).is_ok_and(|url| {
            matches!(
                url.host_str(),
                Some("vk.com" | "vk.ru" | "m.vk.com" | "m.vk.ru" | "www.vk.com" | "www.vk.ru")
            ) && matches!(
                url.path().trim_end_matches('/'),
                "/audio" | "/feed" | "/music"
            )
        })
}

fn is_vk_url(input: &str) -> bool {
    Url::parse(input).is_ok_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && matches!(
                url.host_str(),
                Some(
                    "vk.com"
                        | "www.vk.com"
                        | "m.vk.com"
                        | "id.vk.com"
                        | "login.vk.com"
                        | "oauth.vk.com"
                        | "music.vk.com"
                        | "vk.ru"
                        | "www.vk.ru"
                        | "m.vk.ru"
                        | "id.vk.ru"
                        | "login.vk.ru"
                        | "oauth.vk.ru"
                        | "music.vk.ru"
                )
            )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "opens a hidden WebView2 in a new temporary profile"]
    fn isolated_logout() {
        use gpui::{AppContext, EmptyView, QuitMode, WindowOptions};
        use std::{process, time::Duration};
        use webview2_com::{
            GetCookiesCompletedHandler, Microsoft::Web::WebView2::Win32::ICoreWebView2_2,
        };
        use windows_core::w;

        async fn count(browser: &MusicBrowser) -> u32 {
            let (send, recv) = async_channel::bounded(1);
            unsafe {
                let manager = browser
                    .view
                    .webview()
                    .cast::<ICoreWebView2_2>()
                    .unwrap()
                    .CookieManager()
                    .unwrap();
                manager
                    .GetCookies(
                        w!("https://test.invalid"),
                        &GetCookiesCompletedHandler::create(Box::new(move |result, list| {
                            result?;
                            let mut n = 0;
                            if let Some(list) = list {
                                list.Count(&mut n)?;
                            }
                            let _ = send.try_send(n);
                            Ok(())
                        })),
                    )
                    .unwrap();
            }
            recv.recv().await.unwrap()
        }

        let dir = std::env::temp_dir().join(format!("belyash-mp-test-profile-{}", process::id()));
        fs::create_dir(&dir).unwrap();
        let profile = dir.clone();
        let success = Rc::new(Cell::new(false));
        let passed = success.clone();
        gpui_platform::application()
            .with_quit_mode(QuitMode::LastWindowClosed)
            .run(move |cx| {
                let opening = cx.open_window(
                    WindowOptions {
                        focus: false,
                        show: false,
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| EmptyView),
                );
                let timer = cx.background_executor().clone();
                cx.spawn(async move |cx| {
                    timer.timer(Duration::from_secs(30)).await;
                    cx.update(|cx| cx.quit());
                })
                .detach();
                cx.spawn(async move |cx| {
                    let handle = opening.await.unwrap();
                    let (send, recv) = async_channel::unbounded();
                    let open = |window: &Window| {
                        MusicBrowser::in_profile(
                            window,
                            Rect::default(),
                            send.clone(),
                            profile.clone(),
                        )
                        .unwrap()
                    };
                    let first = handle.update(cx, |_, window, _| open(window)).unwrap();
                    first.apply_settings(Settings {
                        light: true,
                        audio_filter: false,
                        ..Settings::default()
                    });
                    assert!(!first.audio_filter.get());
                    unsafe {
                        let manager = first
                            .view
                            .webview()
                            .cast::<ICoreWebView2_2>()
                            .unwrap()
                            .CookieManager()
                            .unwrap();
                        let cookie = manager
                            .CreateCookie(w!("session"), w!("dummy"), w!("test.invalid"), w!("/"))
                            .unwrap();
                        cookie.SetExpires(2_000_000_000.).unwrap();
                        manager.AddOrUpdateCookie(&cookie).unwrap();
                    }
                    assert_eq!(count(&first).await, 1);
                    drop(first);
                    let second = handle.update(cx, |_, window, _| open(window)).unwrap();
                    assert_eq!(count(&second).await, 1);
                    second.clear_session().unwrap();
                    while let Ok(event) = recv.recv().await {
                        if let BrowserEvent::SessionCleared(ok) = event {
                            passed.set(ok && count(&second).await == 0);
                            break;
                        }
                    }
                    drop(second);
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                })
                .detach();
            });
        for _ in 0..30 {
            if fs::remove_dir_all(&dir).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(success.get(), "clearing the temporary profile failed");
    }

    #[test]
    fn login_returns_only_from_a_vk_destination() {
        for url in [
            "https://m.vk.ru/audio",
            "https://vk.com/feed?x=abc",
            "https://vk.ru/music/",
        ] {
            assert!(is_login_return(url));
        }
        for url in [
            LOGIN_URL,
            "https://id.vk.ru/auth",
            "https://id.vk.com/audio",
            "https://vk.ru/login",
            "https://vk.ru.example.org/audio",
        ] {
            assert!(!is_login_return(url));
        }
    }

    #[test]
    fn allows_vk_music_and_id_origins() {
        assert!(is_vk_url(MUSIC_URL));
        assert!(is_vk_url("https://m.vk.ru/audio"));
        assert!(is_vk_url("https://ID.VK.COM/auth"));
    }

    #[test]
    fn rejects_other_origins_and_insecure_urls() {
        for input in [
            "http://vk.com/audio",
            "https://vk.com.example.org/audio",
            "https://example.org@vk.com/audio",
            "https://vk.com@example.org/audio",
            "https://vk.com:444/audio",
            "file:///vk.com/audio",
        ] {
            assert!(!is_vk_url(input), "allowed {input}");
        }
    }
}
