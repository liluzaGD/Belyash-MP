//! Auth-only WebView2 login surface. It obtains the official VK web session
//! token and is destroyed after authentication; music UI and playback stay native.
use std::{fs, rc::Rc};

use anyhow::{Context, Result};
use async_channel::Sender;
use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use serde_json::Value;
use url::Url;
use webview2_com::{
    ClearBrowsingDataCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE, ICoreWebView2_13, ICoreWebView2Profile2,
    },
};
use windows_core::Interface;
use wry::{
    NewWindowResponse, Rect, Theme, WebContext, WebView, WebViewBuilder, WebViewExtWindows,
    dpi::{LogicalPosition, LogicalSize},
};

use crate::{auth::valid_token, theme::Settings};

mod navigation;
use navigation::{Failure, Navigation};

// Use VK's compact sign-in page. The desktop /login?to=audio route can abort
// its initial document and redirect to an empty home page in WebView2.
const LOGIN_URL: &str = "https://m.vk.com/login";
const BACKUP_LOGIN_URL: &str = "https://m.vk.ru/login";

const AUTH_SCRIPT: &str = concat!(include_str!("web_auth.js"), "(false)");
const RENEW_SCRIPT: &str = concat!(include_str!("web_auth.js"), "(true)");
const AUTH_INIT_SCRIPT: &str = r#"
(() => {
  const hide = () => {
    try {
      const host = String(location.hostname || "").toLowerCase();
      const path = String(location.pathname || "").toLowerCase();
      const mainHost = /(^|\.)vk\.(com|ru)$/.test(host);
      const musicPath = /^\/(audio|audios|music)(\/|$)/.test(path);
      if (!mainHost || !musicPath) return;
      const style = document.createElement("style");
      style.textContent = "html, body { visibility: hidden !important; background: #101421 !important; }";
      (document.head || document.documentElement).appendChild(style);
    } catch (_) {}
  };
  if (document.documentElement) hide();
  else document.addEventListener("DOMContentLoaded", hide, { once: true });
})();
"#;

pub struct Token {
    pub access_token: String,
    pub expires_at: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AuthError {
    Unauthorized,
    Captcha,
    Network,
    Format,
    Anonymous,
}

impl AuthError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Unauthorized => "VK не подтвердил вход. Войди в официальной форме VK ещё раз.",
            Self::Captcha => {
                "VK запросил проверку. Попробуй войти ещё раз и заверши проверку в форме VK."
            }
            Self::Network => {
                "Не удалось получить сеанс VK. Проверь подключение и попробуй ещё раз."
            }
            Self::Format => "VK вернул неожиданный ответ при входе. Попробуй ещё раз.",
            Self::Anonymous => "VK не подтвердил вход в аккаунт. Войди в официальной форме VK.",
        }
    }
}

pub enum AuthEvent {
    Token(std::result::Result<Token, AuthError>),
    LoadFailed { id: u64, reason: Failure },
    Cleared(bool),
}

pub struct AuthView {
    view: WebView,
    navigation: Rc<Navigation>,
    events: Sender<AuthEvent>,
    _profile: WebContext,
}

impl AuthView {
    pub fn parent(window: &Window) -> Result<Win32WindowHandle> {
        match HasWindowHandle::window_handle(window)
            .map_err(|_| anyhow::anyhow!("No login window"))?
            .as_raw()
        {
            RawWindowHandle::Win32(handle) => Ok(handle),
            _ => anyhow::bail!("Expected a Win32 parent"),
        }
    }

    pub fn new(
        parent: Win32WindowHandle,
        settings: Settings,
        events: Sender<AuthEvent>,
        profile: Option<&std::path::Path>,
    ) -> Result<Self> {
        Self::build(parent, settings, events, profile, false)
    }

    pub fn for_renewal(
        parent: Win32WindowHandle,
        settings: Settings,
        events: Sender<AuthEvent>,
        profile: Option<&std::path::Path>,
    ) -> Result<Self> {
        let view = Self::build(parent, settings, events, profile, true)?;
        // Never show or focus the background view or interact with a sign-in prompt.
        view.view.load_url("https://vk.com/audio")?;
        Ok(view)
    }

    fn build(
        parent: Win32WindowHandle,
        settings: Settings,
        events: Sender<AuthEvent>,
        profile: Option<&std::path::Path>,
        renewing: bool,
    ) -> Result<Self> {
        let profile_dir = match profile {
            Some(path) => path.to_owned(),
            None => crate::theme::app_dir()?.join("WebView2"),
        };
        // SAFETY: this is the Win32 HWND just obtained from the live player
        // on this UI thread, with no await or dispatch between lookup and use.
        // Wry copies the HWND to create its child before pumping messages.
        let window = unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(parent)) };
        fs::create_dir_all(&profile_dir).context("Не удалось создать профиль WebView2.")?;
        let mut profile = WebContext::new(Some(profile_dir));
        let background = if settings.light {
            (255, 255, 255, 255)
        } else {
            (16, 20, 33, 255)
        };

        let view = WebViewBuilder::new_with_web_context(&mut profile)
            .with_bounds(Rect::default())
            .with_background_color(background)
            .with_visible(false)
            .with_focused(false)
            .with_autoplay(false)
            .with_download_started_handler(|_, _| false)
            .with_initialization_script_for_main_only(AUTH_INIT_SCRIPT, true)
            .with_navigation_handler(|url| is_vk_url(&url))
            .with_new_window_req_handler(move |url, _| {
                if !renewing && (url == "about:blank" || is_vk_url(&url)) {
                    NewWindowResponse::Allow
                } else {
                    NewWindowResponse::Deny
                }
            })
            .build_as_child(&window)
            .context("Не удалось запустить Microsoft Edge WebView2.")?;

        let navigation = Navigation::watch(&view.webview(), events.clone())?;
        let this = Self {
            view,
            navigation,
            events,
            _profile: profile,
        };
        this.apply_settings(settings);
        Ok(this)
    }

    pub fn apply_settings(&self, settings: Settings) {
        let _ = self.view.set_theme(if settings.light {
            Theme::Light
        } else {
            Theme::Dark
        });
        let _ = self.view.set_background_color(if settings.light {
            (255, 255, 255, 255)
        } else {
            (16, 20, 33, 255)
        });
    }

    pub fn open_login(&self, bounds: Rect) -> Result<()> {
        self.view.set_bounds(bounds)?;
        self.view.load_url(LOGIN_URL)?;
        self.view.set_visible(true)?;
        let _ = self.view.focus();
        Ok(())
    }

    pub fn current_navigation(&self, id: u64) -> bool {
        self.navigation.is_current(id)
    }

    // Called on the GPUI thread after WebView2 has returned from its callback.
    // Only replay the initial GET. Never replay a form submission or its URL.
    pub fn login_failure(&self, id: u64, reason: Failure) -> Option<&'static str> {
        if !self.current_navigation(id) {
            return None;
        }
        if self.navigation.retry_initial(reason) && self.view.load_url(BACKUP_LOGIN_URL).is_ok() {
            #[cfg(test)]
            eprintln!("Using alternate VK login page");
            return None;
        }
        Some(reason.message())
    }

    pub fn set_bounds(&self, bounds: Rect) -> Result<()> {
        self.view.set_bounds(bounds)?;
        Ok(())
    }

    #[cfg(test)]
    pub fn check_login_form(&self, ready: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        // Empty test profile. Check visibility only, never inspect field values.
        let _ = self.view.evaluate_script_with_callback(
            r#"(() => {
                if (!/^(?:www\.|m\.|id\.)?vk\.(com|ru)$/.test(location.hostname)) return false;
                const visible = el => el.getClientRects().length > 0 &&
                    getComputedStyle(el).visibility === "visible";
                const inputs = [...document.querySelectorAll('input:not([type=hidden]),iframe')].some(visible);
                const buttons = [...document.querySelectorAll('button,[role=button]')].some(visible);
                return inputs && buttons;
            })()"#,
            move |value| ready.store(value == "true", std::sync::atomic::Ordering::Relaxed),
        );
    }

    // Only the player's private WebView2 profile is involved. Wait for completion
    // before allowing the next login so old cookies cannot restore the account.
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
                    let _ = events.try_send(AuthEvent::Cleared(result.is_ok()));
                    Ok(())
                })),
            )?;
        }
        Ok(())
    }

    pub fn poll_token(&self) {
        self.poll(AUTH_SCRIPT);
    }

    pub fn poll_renewal(&self) {
        self.poll(RENEW_SCRIPT);
    }

    pub fn needs_interaction(&self) -> bool {
        self.view
            .url()
            .ok()
            .and_then(|s| Url::parse(&s).ok())
            .is_some_and(|url| {
                matches!(
                    url.host_str(),
                    Some("id.vk.com" | "id.vk.ru" | "login.vk.com" | "login.vk.ru")
                ) || matches!(url.path(), "/login" | "/login/" | "/join" | "/restore")
            })
    }

    fn poll(&self, script: &'static str) {
        let events = self.events.clone();
        let _ = self
            .view
            .evaluate_script_with_callback(script, move |value| {
                if let Some(event) = parse_result(&value) {
                    let _ = events.try_send(event);
                }
            });
    }
}

pub fn bounds(window: &Window, header: f32, bottom: f32, max_width: f32, max_height: f32) -> Rect {
    let viewport = window.viewport_size();
    let width = f32::from(viewport.width);
    let height = f32::from(viewport.height);
    let w = (width - 40.).clamp(320., max_width);
    let h = (height - header - bottom).clamp(320., max_height);
    let x = ((width - w) * 0.5).round();
    let y = (header + ((height - header - bottom - h) * 0.5).max(0.)).round();
    Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(w, h).into(),
    }
}

fn parse_result(value: &str) -> Option<AuthEvent> {
    if value.is_empty() || value.len() > 64 * 1024 {
        return None;
    }
    let parsed: Value = serde_json::from_str(value).ok()?;
    match parsed.get("state")?.as_str()? {
        "done" => {
            let token = parsed.get("access_token")?.as_str()?;
            if !valid_token(token) {
                return Some(AuthEvent::Token(Err(AuthError::Format)));
            }
            let expires_at = parsed
                .get("expires_at")
                .and_then(Value::as_u64)
                .filter(|expires| *expires > 0);
            Some(AuthEvent::Token(Ok(Token {
                access_token: token.to_owned(),
                expires_at,
            })))
        }
        "error" => {
            let error = match parsed.get("error").and_then(Value::as_str) {
                Some("unauthorized") => AuthError::Unauthorized,
                Some("captcha") => AuthError::Captcha,
                Some("network") => AuthError::Network,
                Some("anonymous") => AuthError::Anonymous,
                _ => AuthError::Format,
            };
            Some(AuthEvent::Token(Err(error)))
        }
        _ => None,
    }
}

pub fn is_vk_url(input: &str) -> bool {
    Url::parse(input).is_ok_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.host_str().is_some_and(|host| {
                let host = host.to_ascii_lowercase();
                host == "vk.com"
                    || host == "vk.ru"
                    || host.ends_with(".vk.com")
                    || host.ends_with(".vk.ru")
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_official_vk_origins() {
        assert!(is_vk_url(LOGIN_URL));
        assert!(is_vk_url(BACKUP_LOGIN_URL));
        assert!(is_vk_url("https://vk.com/audio"));
        assert!(is_vk_url("https://m.vk.ru/audio"));
        assert!(is_vk_url("https://ID.VK.COM/auth"));
        assert!(is_vk_url("https://login.vk.com/?act=web_token"));
    }

    #[test]
    fn rejects_other_origins_and_insecure_urls() {
        for input in [
            "http://vk.com/audio",
            "https://vk.com.example.org/audio",
            "https://example.org@vk.com/audio",
            "https://vk.com@example.org/audio",
            "https://vk.com:444/audio",
            "https://evil-vk.com/audio",
            "file:///vk.com/audio",
        ] {
            assert!(!is_vk_url(input), "allowed {input}");
        }
    }

    #[test]
    fn parses_only_explicit_login_results() {
        assert!(parse_result(r#"{"state":"waiting"}"#).is_none());
        assert!(parse_result(r#"{"state":"pending"}"#).is_none());
        assert!(parse_result("").is_none());
        match parse_result(
            r#"{"state":"done","access_token":"vk1.synthetic-test-value","expires_at":1700000000}"#,
        ) {
            Some(AuthEvent::Token(Ok(token))) => {
                assert_eq!(token.access_token, "vk1.synthetic-test-value");
                assert_eq!(token.expires_at, Some(1700000000));
            }
            _ => panic!("expected a token"),
        }
        assert!(matches!(
            parse_result(r#"{"state":"done","access_token":"bad token","expires_at":1}"#),
            Some(AuthEvent::Token(Err(AuthError::Format)))
        ));
        for (code, expected) in [
            ("unauthorized", AuthError::Unauthorized),
            ("captcha", AuthError::Captcha),
            ("network", AuthError::Network),
            ("anonymous", AuthError::Anonymous),
            ("other", AuthError::Format),
        ] {
            assert!(matches!(
                parse_result(&format!(r#"{{"state":"error","error":"{code}"}}"#)),
                Some(AuthEvent::Token(Err(error))) if error == expected
            ));
        }
    }
}
