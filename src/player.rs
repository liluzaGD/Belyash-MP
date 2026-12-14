use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use anyhow::Result;
use gpui::{
    App, Bounds, Context, Div, FocusHandle, FontWeight, Image, ObjectFit, Pixels, QuitMode, Render,
    SharedString, Task, TitlebarOptions, Window, WindowBounds, WindowOptions, div, img,
    linear_color_stop, linear_gradient, prelude::*, px, relative, rgb, rgba, size,
};
use wry::{
    Rect,
    dpi::{LogicalPosition, LogicalSize},
};

use crate::{
    brand::{self, SHORT_NAME, TITLE, logo},
    browser::{BrowserEvent, MUSIC_URL, MusicBrowser},
    playback::{
        Control, LibraryAction, Playback, Queue, Repeat, SaveState, Track, cover_url, load_cover,
    },
    theme::{Palette, Settings, palette},
};

mod access;
mod library;
mod links;
mod rows;
mod search;
mod settings;
mod transport;
mod updates;
use access::{Access, AccessAction};
use library::{Catalog, CatalogAction};
use search::Search;
use settings::{Logout, Preference, SettingsView};
use updates::{UpdateAction, UpdateView};

const SIDEBAR: f32 = 220.0;
const HEADER: f32 = 68.0;
const TRANSPORT: f32 = 108.0;
const CONTROL_FONT: &str = "Segoe MDL2 Assets";

pub fn run() -> Result<()> {
    let outcome = Rc::new(Cell::new(Ok(())));
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run({
            let outcome = outcome.clone();
            move |cx: &mut App| {
                let bounds = Bounds::centered(None, size(px(1160.), px(770.)), cx);
                let opening = cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        window_min_size: Some(size(px(820.), px(550.))),
                        titlebar: Some(TitlebarOptions {
                            title: Some(TITLE.into()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    |window, cx| cx.new(|cx| Player::new(window, cx)),
                );
                cx.spawn(async move |cx| match opening.await {
                    Ok(_) => cx.update(|cx| cx.activate(true)),
                    Err(error) => {
                        outcome.set(Err(error));
                        cx.update(|cx| cx.quit());
                    }
                })
                .detach();
            }
        });
    outcome.replace(Ok(()))
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    NowPlaying,
    Search,
    Library,
    Settings,
    Vk,
}

enum Connection {
    Loading,
    Ready,
    Failed(SharedString),
}

#[derive(Clone, Copy, PartialEq)]
enum LibrarySlot {
    NowPlaying,
    Transport,
}

#[derive(Clone, Copy)]
enum Action {
    Access(AccessAction),
    Update(UpdateAction),
    Show(Page),
    ToggleQueue,
    Library(LibraryAction),
    Catalog(CatalogAction),
    AskRemove(LibrarySlot),
    CancelRemove,
    Find,
    SearchKind(search::SearchKind),
    SearchPage(u32),
    SearchBack,
    ArtistAlbums(bool),
    PlaySearch,
    ClearSearch,
    Back,
    Reload,
    External,
    Preference(Preference),
    Playback(Control),
    Mute,
}

enum QueuePanel {
    Loading,
    Open(Queue),
    Unavailable,
}

struct Player {
    access: Access,
    access_started: std::time::Instant,
    profile: Option<std::path::PathBuf>,
    page: Page,
    connection: Connection,
    browser: Option<MusicBrowser>,
    generation: u64,
    preferences: Settings,
    settings: SettingsView,
    updates: UpdateView,
    can_go_back: bool,
    focus: FocusHandle,
    playback: Playback,
    sample_pending: bool,
    last_volume: f64,
    volume_drag: Option<Bounds<Pixels>>,
    cover: Option<Arc<Image>>,
    cover_task: Option<Task<()>>,
    queue: Option<QueuePanel>,
    queue_scroll: gpui::UniformListScrollHandle,
    remove_confirmation: Option<(String, LibrarySlot)>,
    search: Search,
    catalog: Catalog,
    edits: rows::RowEdits,
    queue_pending: Option<(String, std::time::Instant)>,
    queue_failed: bool,
}

impl Player {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let preferences = Settings::load();
        cx.set_global(preferences.palette());
        brand::install_icons(window);
        brand::update_caption(window, preferences);
        cx.observe_window_appearance(window, |player, window, _| {
            brand::update_caption(window, player.preferences);
        })
        .detach();
        let mut scale = window.scale_factor();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.observe_window_bounds(window, move |player, window, cx| {
            if window.scale_factor() != scale {
                scale = window.scale_factor();
                brand::install_icons(window);
            }
            player.layout_catalog(window, cx);
        })
        .detach();
        cx.defer_in(window, Player::connect);
        cx.defer_in(window, |player, _, cx| player.schedule_updates(cx));

        Self {
            access: Access::Checking,
            access_started: std::time::Instant::now(),
            profile: None,
            page: Page::NowPlaying,
            connection: Connection::Loading,
            browser: None,
            generation: 0,
            preferences,
            settings: SettingsView::new(cx),
            updates: UpdateView::new(cx),
            can_go_back: false,
            focus,
            playback: Playback::default(),
            sample_pending: false,
            last_volume: 0.75,
            volume_drag: None,
            cover: None,
            cover_task: None,
            queue: None,
            queue_scroll: Default::default(),
            remove_confirmation: None,
            search: Search::new(cx),
            catalog: Catalog::new(cx),
            edits: Default::default(),
            queue_pending: None,
            queue_failed: false,
        }
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let clearing = self.settings.logout == Logout::Clearing;
        let (sender, receiver) = async_channel::unbounded();
        self.access_started = std::time::Instant::now();
        let browser = match MusicBrowser::new(
            window,
            self.browser_bounds(window),
            sender,
            self.profile.as_deref(),
        ) {
            Ok(browser) => browser,
            Err(error) => {
                if clearing {
                    self.settings.logout = Logout::Failed;
                }
                self.fail(format!("{error:#}"), cx);
                return;
            }
        };
        browser.apply_settings(self.preferences);
        let opening = if clearing {
            browser.clear_session()
        } else {
            browser
                .view
                .load_url(MUSIC_URL)
                .map_err(anyhow::Error::from)
        };
        self.browser = Some(browser);
        cx.spawn_in(window, async move |player, cx| {
            while let Ok(event) = receiver.recv().await {
                if !player
                    .update_in(cx, |player, window, cx| {
                        if generation != player.generation {
                            return false;
                        }
                        player.on_browser_event(event, window, cx);
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();

        // Request snapshots from Rust so the playback display still updates when the catalog is hidden.
        let timer = cx.background_executor().clone();
        cx.spawn_in(window, async move |player, cx| {
            loop {
                timer.timer(Duration::from_millis(650)).await;
                if !player
                    .update_in(cx, |player, _, cx| {
                        if generation != player.generation {
                            return false;
                        }
                        player.check_access_timeout(cx);
                        player.sample_playback();
                        if player.access == Access::Active {
                            player.poll_search(cx);
                            player.poll_catalog(cx);
                            player.poll_edits(cx);
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();

        if let Err(error) = opening {
            if clearing {
                self.settings.logout = Logout::Failed;
            }
            self.fail(format!("Не удалось открыть VK Музыку. {error}"), cx);
        }
    }

    fn sample_playback(&mut self) {
        if matches!(self.access, Access::Checking | Access::Active)
            && !self.sample_pending
            && matches!(self.connection, Connection::Ready)
            && let Some(browser) = &self.browser
        {
            self.sample_pending = browser.sample_playback().is_ok();
            if let Some(QueuePanel::Open(queue)) = &mut self.queue
                && queue.loading
            {
                // A response re-arms polling only while VK is loading more tracks.
                queue.loading = false;
                let _ = browser.read_queue(false);
            }
        }
    }

    fn on_browser_event(
        &mut self,
        event: BrowserEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            BrowserEvent::SessionCleared(success) => self.finish_logout(success, window, cx),
            _ if matches!(self.settings.logout, Logout::Clearing | Logout::Failed) => return,
            _ if self.access == Access::Guest => return,
            BrowserEvent::Finished { success: true } => {
                if self.access == Access::Checking && !matches!(self.connection, Connection::Ready)
                {
                    self.access_started = std::time::Instant::now();
                }
                self.connection = Connection::Ready;
                self.sample_pending = false;
                if self.access != Access::Login
                    && self
                        .browser
                        .as_ref()
                        .is_some_and(MusicBrowser::on_identity_page)
                {
                    if self.access == Access::Checking {
                        self.access = Access::Guest;
                        self.layout_catalog(window, cx);
                        cx.notify();
                    } else {
                        self.receive_session(Some(Playback::default()), window, cx);
                    }
                    return;
                }
                if self.access == Access::Login
                    && self
                        .browser
                        .as_ref()
                        .is_some_and(MusicBrowser::returned_from_login)
                {
                    self.access_action(AccessAction::Check, window, cx);
                    return;
                }
                self.layout_catalog(window, cx);
                self.sample_playback();
            }
            BrowserEvent::Finished { success: false } => {
                self.fail("Проверь подключение и попробуй ещё раз.", cx);
            }
            BrowserEvent::HistoryChanged => {
                if self.access == Access::Login
                    && matches!(self.connection, Connection::Ready)
                    && self
                        .browser
                        .as_ref()
                        .is_some_and(MusicBrowser::returned_from_login)
                {
                    self.access_action(AccessAction::Check, window, cx);
                    return;
                }
                self.can_go_back = self
                    .browser
                    .as_ref()
                    .is_some_and(|browser| browser.view.can_go_back().unwrap_or(false));
            }
            BrowserEvent::Playback(snapshot) => {
                self.sample_pending = false;
                self.receive_session(snapshot, window, cx);
                return;
            }
            _ if self.access != Access::Active => return,
            BrowserEvent::Search(serial, result) => {
                self.receive_search(serial, result, cx);
                return;
            }
            BrowserEvent::Library(serial, saving, result) => {
                self.receive_catalog(serial, saving, result, cx);
                return;
            }
            BrowserEvent::Row(token, result) => {
                self.receive_edit(token, result, cx);
                return;
            }
            BrowserEvent::Queue(queue) => {
                if self.queue.is_some() {
                    if let Some(list) = &queue {
                        let index = list
                            .tracks
                            .iter()
                            .position(|track| list.current.as_deref() == Some(track.id.as_str()));
                        let keep_scroll = matches!(&self.queue, Some(QueuePanel::Open(old))
                            if old.current == list.current && old.tracks.len() > 3
                            && index.is_some_and(|i| old.tracks.get(i).is_some_and(|track| Some(&track.id) == list.current.as_ref())));
                        if !keep_scroll {
                            self.queue_scroll.scroll_to_item_strict(
                                index.unwrap_or(0),
                                gpui::ScrollStrategy::Center,
                            );
                        }
                    }
                    self.queue = Some(queue.map_or(QueuePanel::Unavailable, QueuePanel::Open));
                }
            }
        }
        cx.notify();
    }

    fn update_playback(&mut self, mut snapshot: Playback, window: &Window, cx: &mut Context<Self>) {
        if self.volume_drag.is_some() && snapshot.volume.is_some() {
            snapshot.volume = self.playback.volume;
        }
        if self.playback == snapshot {
            return;
        }
        let previous_cover = self
            .playback
            .track
            .as_ref()
            .and_then(|track| track.cover.as_deref());
        let current_cover = snapshot
            .track
            .as_ref()
            .and_then(|track| track.cover.as_deref());
        if current_cover != previous_cover {
            self.cover = None;
            self.cover_task = current_cover.and_then(cover_url).map(|url| {
                let download = cx.background_spawn(async move { load_cover(url) });
                cx.spawn_in(window, async move |player, cx| {
                    let cover = download.await;
                    let _ = player.update_in(cx, |player, _, cx| {
                        player.cover = cover;
                        cx.notify();
                    });
                })
            });
        }
        if let Some(volume) = snapshot.volume.filter(|volume| *volume > 0.0) {
            self.last_volume = volume;
        }
        let changed_track = snapshot
            .track
            .as_ref()
            .and_then(|track| track.id.as_deref())
            != self
                .playback
                .track
                .as_ref()
                .and_then(|track| track.id.as_deref());
        let changed_order = self.playback.shuffled != snapshot.shuffled;
        if changed_track
            || !snapshot
                .track
                .as_ref()
                .is_some_and(|track| LibraryAction::Remove.transition(track.save).is_some())
        {
            self.remove_confirmation = None;
        }
        let changed_library = self.playback.track.as_ref().is_some_and(|t| {
            matches!(
                t.save,
                SaveState::Saving | SaveState::Removing | SaveState::Restoring
            )
        }) && snapshot.track.as_ref().is_some_and(|t| {
            matches!(
                t.save,
                SaveState::Saved
                    | SaveState::SavedReadonly
                    | SaveState::Removed
                    | SaveState::RemovedReadonly
            )
        });
        self.playback = snapshot;
        if changed_track {
            self.queue_pending = None;
            self.queue_failed = false;
        }
        if let Some(track) = &self.playback.track
            && let Some(id) = &track.id
        {
            let id = id.clone();
            let library_id = track.library_id.clone();
            self.sync_rows(&id, library_id.as_deref(), track.save);
        }
        if changed_library {
            self.catalog_changed(cx);
        }
        if (changed_track || changed_order) && self.queue.is_some() {
            self.refresh_queue();
        }
        cx.notify();
    }

    fn refresh_queue(&mut self) {
        let requested = self
            .browser
            .as_ref()
            .is_some_and(|browser| browser.read_queue(true).is_ok());
        self.queue = Some(if requested {
            QueuePanel::Loading
        } else {
            QueuePanel::Unavailable
        });
    }

    fn confirming_removal(&self, track: &Track, slot: LibrarySlot) -> bool {
        self.remove_confirmation
            .as_ref()
            .is_some_and(|(id, origin)| *origin == slot && track.id.as_ref() == Some(id))
    }

    fn change_library(&mut self, action: LibraryAction) {
        let (Some(browser), Some(track)) = (&self.browser, &mut self.playback.track) else {
            return;
        };
        if let Some(id) = track.id.as_deref()
            && let Some((pending, failed)) = action.transition(track.save)
            && (action != LibraryAction::Remove
                || self
                    .remove_confirmation
                    .take()
                    .is_some_and(|(confirmed, _)| confirmed == id))
        {
            track.save = if browser.change_library(action, id).is_ok() {
                pending
            } else {
                failed
            };
        }
    }

    fn layout_catalog(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(browser) = &self.browser {
            let visible = matches!(
                self.access,
                Access::Checking | Access::Login | Access::Active
            ) && matches!(self.connection, Connection::Ready);
            if let Err(error) = browser
                .view
                .set_bounds(self.browser_bounds(window))
                .and_then(|_| browser.view.set_visible(visible))
            {
                self.fail(format!("Не удалось разместить медиатеку. {error}"), cx);
                return;
            }
            let content_width = f64::from(f32::from(window.viewport_size().width) - SIDEBAR);
            let zoom = if self.access == Access::Login {
                (f64::from(f32::from(window.viewport_size().height) - 104.) / 580.).clamp(0.78, 1.)
            } else {
                (content_width / 1136.).clamp(0.72, 1.)
            };
            let _ = browser.view.zoom(zoom);
        }
    }

    fn fail(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        if let Some(browser) = &self.browser {
            let _ = browser.view.set_visible(false);
        }
        self.connection = Connection::Failed(message.into());
        self.playback = Playback::default();
        self.sample_pending = false;
        self.cover = None;
        self.cover_task = None;
        self.remove_confirmation = None;
        self.queue = None;
        cx.notify();
    }

    fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.logout == Logout::Clearing {
            return;
        }
        match action {
            Action::Access(action) => self.access_action(action, window, cx),
            Action::Update(action) => self.update_action(action, window, cx),
            _ if self.access != Access::Active => return,
            Action::Show(page) => {
                if self.settings.logout == Logout::Confirm {
                    self.settings.logout = Logout::Idle;
                }
                self.edits.cancel();
                self.search.leave_links(self.browser.as_ref());
                let from_vk = self.page == Page::Vk;
                self.page = page;
                self.remove_confirmation = None;
                self.queue = None;
                self.layout_catalog(window, cx);
                if page == Page::Library {
                    self.open_catalog(from_vk, cx);
                }
                if page == Page::Search && !self.search.in_collection() {
                    window.focus(&self.search.input.read(cx).focus.clone(), cx);
                } else {
                    window.focus(&self.focus, cx);
                }
            }
            Action::Find => self.submit_search(cx),
            Action::SearchKind(kind) => self.change_search_kind(kind, window, cx),
            Action::SearchPage(page) => self.search_page(page, cx),
            Action::SearchBack => self.search_back(window, cx),
            Action::ArtistAlbums(albums) => self.artist_albums(albums, cx),
            Action::PlaySearch => self.play_result(self.search.serial, 0, cx),
            Action::Catalog(action) => self.catalog_action(action, window, cx),
            Action::ClearSearch => {
                self.search
                    .input
                    .update(cx, |input, cx| input.clear(window, cx));
                self.search.reset();
                window.focus(&self.search.input.read(cx).focus.clone(), cx);
            }
            Action::ToggleQueue => {
                self.remove_confirmation = None;
                self.queue_failed = false;
                self.queue_pending = None;
                if self.queue.is_some() {
                    self.queue = None;
                } else {
                    self.refresh_queue();
                }
            }
            Action::AskRemove(slot) => {
                self.remove_confirmation = self
                    .playback
                    .track
                    .as_ref()
                    .filter(|track| LibraryAction::Remove.transition(track.save).is_some())
                    .and_then(|track| track.id.clone())
                    .map(|id| (id, slot));
                window.focus(&self.focus, cx);
            }
            Action::CancelRemove => self.remove_confirmation = None,
            Action::Library(action) => self.change_library(action),
            Action::External => cx.open_url(MUSIC_URL),
            Action::Back | Action::Reload => self.navigate(action, window, cx),
            Action::Preference(change) => self.change_preference(change, window, cx),
            Action::Playback(control) => {
                self.send_control(control);
                if matches!(control, Control::Shuffle | Control::Repeat) {
                    self.sample_playback();
                }
            }
            Action::Mute => {
                let level = if self.playback.volume.unwrap_or(0.0) > 0.0 {
                    0.0
                } else {
                    self.last_volume
                };
                self.send_control(Control::Volume(level));
            }
        }
        cx.notify();
    }

    fn navigate(&mut self, action: Action, window: &Window, cx: &mut Context<Self>) {
        if self.settings.logout == Logout::Failed {
            self.page = Page::Settings;
            return;
        }
        let Some(browser) = &self.browser else {
            self.connection = Connection::Loading;
            cx.defer_in(window, Player::connect);
            return;
        };
        let result = if matches!(action, Action::Back) {
            browser.view.go_back()
        } else {
            browser.view.reload()
        };
        if let Err(error) = result {
            self.fail(format!("Не удалось открыть VK Музыку. {error}"), cx);
        } else if matches!(self.connection, Connection::Failed(_)) {
            self.connection = Connection::Loading;
        }
    }

    fn send_control(&self, control: Control) {
        if let Some(browser) = &self.browser {
            let _ = browser.control(control);
        }
    }

    fn sidebar(&self, cx: &Context<Self>) -> Div {
        let colors = crate::theme::palette(cx);
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(SIDEBAR))
            .h_full()
            .bg(rgb(colors.panel))
            .border_r_1()
            .border_color(rgb(colors.stroke))
            .px(px(15.))
            .py(px(17.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .px(px(8.))
                    .mb(px(32.))
                    .child(logo(42.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .font_weight(FontWeight::BOLD)
                                    .text_size(px(19.))
                                    .line_height(px(23.))
                                    .whitespace_nowrap()
                                    .child(SHORT_NAME),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(rgb(colors.muted))
                                    .whitespace_nowrap()
                                    .child(TITLE),
                            ),
                    ),
            )
            .child(
                button(
                    "now",
                    "◉   Сейчас играет",
                    Action::Show(Page::NowPlaying),
                    self.page == Page::NowPlaying,
                    cx,
                )
                .w_full(),
            )
            .child(
                button(
                    "search",
                    "   Поиск",
                    Action::Show(Page::Search),
                    self.page == Page::Search && !self.search.from_library(),
                    cx,
                )
                .w_full()
                .mt(px(5.)),
            )
            .child(
                button(
                    "library",
                    "▤   Медиатека",
                    Action::Show(Page::Library),
                    matches!(self.page, Page::Library | Page::Vk)
                        || (self.page == Page::Search && self.search.from_library()),
                    cx,
                )
                .w_full()
                .mt(px(5.)),
            )
            .child(div().flex_1())
            .children(self.update_prompt(cx))
            .child(
                button(
                    "settings",
                    "   Настройки",
                    Action::Show(Page::Settings),
                    self.page == Page::Settings,
                    cx,
                )
                .w_full(),
            )
    }

    fn header(&self, cx: &Context<Self>) -> Div {
        let title = match self.page {
            Page::NowPlaying => "Сейчас играет",
            Page::Search if self.search.on_artist() => "Исполнитель",
            Page::Search if self.search.from_library() => "Медиатека",
            Page::Search => "Поиск",
            Page::Library => "Медиатека",
            Page::Vk => "VK Музыка",
            Page::Settings => "Настройки",
        };
        div()
            .flex()
            .items_center()
            .flex_none()
            .h(px(HEADER))
            .px(px(26.))
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().flex_1())
            .when(
                self.page == Page::NowPlaying
                    && (self.queue.is_some() || self.playback.track.is_some()),
                |row| {
                    let open = self.queue.is_some();
                    row.child(button(
                        "queue",
                        if open {
                            "Закрыть очередь"
                        } else {
                            "▤  Очередь"
                        },
                        Action::ToggleQueue,
                        open,
                        cx,
                    ))
                },
            )
            .when(self.page == Page::Library, |row| {
                row.child(button(
                    "library-refresh",
                    "Обновить",
                    Action::Catalog(CatalogAction::Refresh),
                    false,
                    cx,
                ))
                .child(button(
                    "vk-tools",
                    "Открыть VK",
                    Action::Show(Page::Vk),
                    false,
                    cx,
                ))
            })
            .when(self.page == Page::Vk, |row| {
                row.child(button(
                    "return-library",
                    "← Медиатека",
                    Action::Show(Page::Library),
                    true,
                    cx,
                ))
                .when(self.can_go_back, |row| {
                    row.child(button("back", "← Назад", Action::Back, false, cx))
                })
                .when(self.browser.is_some(), |row| {
                    row.child(button("reload", "Обновить", Action::Reload, false, cx))
                })
                .child(button(
                    "external",
                    "В браузере ↗",
                    Action::External,
                    false,
                    cx,
                ))
            })
    }

    fn main_content(&self, window: &Window, cx: &Context<Self>) -> Div {
        let colors = crate::theme::palette(cx);
        if self.page == Page::Settings {
            return self.settings_content(window, cx);
        }
        let base = div()
            .flex()
            .flex_1()
            .min_h(px(0.))
            .items_center()
            .justify_center()
            .px(px(27.))
            .overflow_hidden();
        if self.page == Page::Vk && matches!(self.connection, Connection::Ready) {
            return base;
        }
        if let Connection::Failed(message) = &self.connection {
            return base.child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(16.))
                    .max_w(px(450.))
                    .child(
                        div()
                            .text_size(px(31.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("VK Музыка не загрузилась"),
                    )
                    .child(div().text_color(rgb(colors.muted)).child(message.clone()))
                    .child(button("retry", "Повторить", Action::Reload, true, cx)),
            );
        }
        if self.page == Page::Vk {
            return base.child(
                div()
                    .text_color(rgb(colors.muted))
                    .child("Загружаем медиатеку…"),
            );
        }
        if self.page == Page::Library {
            return self.catalog_content(window, cx);
        }
        if self.page == Page::Search {
            return self.search_content(window, cx);
        }
        if let Some(queue) = &self.queue {
            return self.queue_content(queue, cx);
        }

        let viewport = window.viewport_size();
        let art_size = ((f32::from(viewport.width) - SIDEBAR) * 0.36)
            .min(f32::from(viewport.height) - HEADER - TRANSPORT - 56.)
            .clamp(170., 320.);
        let track = self.playback.track.as_ref();
        let id = track.and_then(|t| t.id.as_deref());
        base.child(
            div()
                .w_full()
                .max_w(px(940.))
                .flex()
                .items_center()
                .gap(px(30.))
                .child(album_cover(self.cover.clone(), art_size, colors))
                .child(
                    div()
                        .id("now-track-links")
                        .min_w(px(0.))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(12.))
                        .child(links::title(
                            div()
                                .text_size(px(42.))
                                .line_height(px(47.))
                                .font_weight(FontWeight::BOLD)
                                .line_clamp(3),
                            track.map_or("Выбери трек", |t| &t.title),
                            id,
                            cx,
                        ))
                        .child(
                            links::artists(
                                div().text_color(rgb(colors.muted)).text_size(px(16.)),
                                track.map_or(
                                    "Треки, поиск и плейлисты в медиатеке VK.",
                                    |t| &t.artist,
                                ),
                                track.map_or(&[][..], |t| t.credits.as_slice()),
                                id,
                                cx,
                            )
                            .flex_wrap(),
                        )
                        .children(track.map(|track| self.library_controls(track, cx)))
                        .when(track.is_none(), |column| {
                            column.child(
                                button(
                                    "open-library",
                                    "Открыть медиатеку  →",
                                    Action::Show(Page::Library),
                                    true,
                                    cx,
                                )
                                .mt(px(8.)),
                            )
                        }),
                ),
        )
    }

    fn library_controls(&self, track: &Track, cx: &Context<Self>) -> Div {
        let colors = crate::theme::palette(cx);
        let column = div().flex().flex_col().items_start().gap(px(6.)).mt(px(6.));
        let hint = |label: &'static str| {
            div()
                .text_size(px(13.))
                .text_color(rgb(colors.muted))
                .child(label)
        };
        match track.save {
            SaveState::Ready | SaveState::Failed => column
                .child(button(
                    "save-track",
                    "+  В мою музыку",
                    Action::Library(LibraryAction::Add),
                    true,
                    cx,
                ))
                .when(track.save == SaveState::Failed, |column| {
                    column.child(hint("VK не подтвердил добавление. Попробуй ещё раз."))
                }),
            SaveState::Saving => column.child(hint("Добавляем…")),
            SaveState::Removing => column.child(hint("Удаляем…")),
            SaveState::Restoring => column.child(hint("Восстанавливаем…")),
            SaveState::Saved | SaveState::RemoveFailed => {
                if self.confirming_removal(track, LibrarySlot::NowPlaying) {
                    return column
                        .child(hint("Удалить этот трек из моей музыки?"))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(button(
                                    "confirm-remove",
                                    "Удалить",
                                    Action::Library(LibraryAction::Remove),
                                    true,
                                    cx,
                                ))
                                .child(button(
                                    "cancel-remove",
                                    "Отмена",
                                    Action::CancelRemove,
                                    false,
                                    cx,
                                )),
                        );
                }
                column
                    .child(button(
                        "remove-track",
                        "−  Удалить из моей музыки",
                        Action::AskRemove(LibrarySlot::NowPlaying),
                        false,
                        cx,
                    ))
                    .when(track.save == SaveState::RemoveFailed, |column| {
                        column.child(hint("VK не подтвердил удаление. Попробуй ещё раз."))
                    })
            }
            SaveState::Removed | SaveState::RestoreFailed => column
                .child(hint(if track.save == SaveState::Removed {
                    "Трек удалён из моей музыки"
                } else {
                    "Не удалось восстановить трек"
                }))
                .child(button(
                    "restore-track",
                    "Восстановить",
                    Action::Library(LibraryAction::Restore),
                    true,
                    cx,
                )),
            SaveState::SavedReadonly => {
                column.child(hint("✓  В моей музыке · удаление недоступно"))
            }
            SaveState::RemovedReadonly => column.child(hint("Трек удалён из моей музыки")),
            SaveState::Unavailable => column.child(hint("Добавление трека недоступно")),
        }
    }

    fn queue_content(&self, panel: &QueuePanel, cx: &Context<Self>) -> Div {
        let colors = crate::theme::palette(cx);
        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .px(px(27.))
            .pb(px(17.));
        let heading = div().text_size(px(30.)).font_weight(FontWeight::BOLD);
        let QueuePanel::Open(queue) = panel else {
            let message = if matches!(panel, QueuePanel::Loading) {
                "Загружаем очередь…"
            } else {
                "Не удалось получить очередь VK."
            };
            return body.child(heading.child("Текущий плейлист")).child(
                div()
                    .mt(px(13.))
                    .text_color(rgb(colors.muted))
                    .child(message),
            );
        };
        let title: SharedString = if queue.title.is_empty() {
            "Текущий плейлист".into()
        } else {
            queue.title.clone().into()
        };
        let count = queue.tracks.len();
        let position = queue
            .tracks
            .iter()
            .position(|track| Some(&track.id) == queue.current.as_ref());
        let mut detail = if count == 0 {
            "VK пока не передал треки из очереди.".into()
        } else if queue.loading {
            format!("Загружаем треки…  ·  Получено {count}")
        } else if queue.partial {
            format!("Доступная часть плейлиста  ·  Треков: {count}")
        } else if let Some(index) = position {
            format!("Трек {} из {count}", index + 1)
        } else {
            format!("Треков: {count}")
        };
        if queue.playlist_order {
            detail.push_str("  ·  Перемешивание включено, показан порядок плейлиста");
        } else if queue.shuffled {
            detail.push_str("  ·  Включено перемешивание");
        }
        if self.queue_failed {
            detail.push_str("  ·  Не удалось включить трек");
        }
        body.child(heading.line_clamp(1).child(title))
            .child(
                div()
                    .mt(px(5.))
                    .mb(px(15.))
                    .text_color(rgb(colors.muted))
                    .child(detail),
            )
            .when(!queue.tracks.is_empty(), |body| {
                body.child(
                    gpui::uniform_list(
                        "queue-tracks",
                        queue.tracks.len(),
                        cx.processor(move |player, range: std::ops::Range<usize>, _, cx| {
                            let Some(QueuePanel::Open(queue)) = &player.queue else {
                                return Vec::new();
                            };
                            range
                                .filter_map(|index| {
                                    queue.tracks.get(index).map(|track| {
                                        let current =
                                            queue.current.as_deref() == Some(track.id.as_str());
                                        let id = track.id.clone();
                                        let waiting = player
                                            .queue_pending
                                            .as_ref()
                                            .is_some_and(|(key, _)| key == &id);
                                        let expected = queue.current.clone();
                                        div()
                                            .id(("queue-item", index))
                                            .cursor_pointer()
                                            .hover(|style| style.bg(rgb(colors.tint)))
                                            .on_click(cx.listener(move |player, _, _, cx| {
                                                let Some(active) = expected.as_deref() else {
                                                    return;
                                                };
                                                if player
                                                    .playback
                                                    .track
                                                    .as_ref()
                                                    .and_then(|t| t.id.as_deref())
                                                    != Some(active)
                                                {
                                                    return;
                                                }
                                                player.queue_failed = false;
                                                if id == active {
                                                    player.send_control(Control::Toggle);
                                                } else if player.browser.as_ref().is_some_and(|b| {
                                                    b.play_queue(index, &id, active).is_ok()
                                                }) {
                                                    player.queue_pending = Some((
                                                        id.clone(),
                                                        std::time::Instant::now(),
                                                    ));
                                                } else {
                                                    player.queue_failed = true;
                                                }
                                                cx.notify();
                                            }))
                                            .h(px(52.))
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .gap(px(12.))
                                            .px(px(10.))
                                            .rounded(px(8.))
                                            .when(current, |row| row.bg(rgb(colors.stroke)))
                                            .child(
                                                div()
                                                    .w(px(32.))
                                                    .text_right()
                                                    .text_color(rgb(if current {
                                                        colors.mark
                                                    } else {
                                                        colors.muted
                                                    }))
                                                    .child(if waiting {
                                                        "…".into()
                                                    } else if current {
                                                        "♪".into()
                                                    } else {
                                                        (index + 1).to_string()
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .min_w(px(0.))
                                                    .flex_1()
                                                    .flex()
                                                    .flex_col()
                                                    .child(links::title(
                                                        div()
                                                            .text_ellipsis()
                                                            .font_weight(FontWeight::MEDIUM),
                                                        &track.title,
                                                        Some(&track.id),
                                                        cx,
                                                    ))
                                                    .child(links::artists(
                                                        div()
                                                            .text_size(px(12.))
                                                            .text_color(rgb(colors.muted)),
                                                        &track.artist,
                                                        &track.credits,
                                                        Some(&track.id),
                                                        cx,
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(rgb(colors.muted))
                                                    .child(if track.duration > 0. {
                                                        clock(track.duration)
                                                    } else {
                                                        String::new()
                                                    }),
                                            )
                                    })
                                })
                                .collect()
                        }),
                    )
                    .track_scroll(&self.queue_scroll)
                    .flex_1()
                    .min_h(px(0.))
                    .w_full(),
                )
            })
    }
}

impl Render for Player {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.access != Access::Active {
            return self.access_screen(window, cx);
        }
        let colors = crate::theme::palette(cx);
        div()
            .size_full()
            .flex()
            .track_focus(&self.focus)
            .on_mouse_move(cx.listener(|player, event: &gpui::MouseMoveEvent, _, cx| {
                if event.dragging() {
                    player.drag_volume(event.position.x, cx);
                } else {
                    player.volume_drag = None;
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|player, event: &gpui::MouseUpEvent, _, cx| {
                    player.drag_volume(event.position.x, cx);
                    player.volume_drag = None;
                }),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|player, _, _, _| player.volume_drag = None),
            )
            .bg(rgb(colors.background))
            .text_color(rgb(colors.text))
            .font_family("Segoe UI")
            .text_size(px(14.))
            .on_key_down(
                cx.listener(|player, event: &gpui::KeyDownEvent, window, cx| {
                    if player.page == Page::Settings && !event.is_held {
                        if player.updates.editing
                            && player.updates.field.read(cx).focus.is_focused(window)
                        {
                            let change = match event.keystroke.key.as_str() {
                                "enter" | "return" => UpdateAction::Save,
                                "escape" => UpdateAction::Cancel,
                                _ => return,
                            };
                            player.act(Action::Update(change), window, cx);
                            cx.stop_propagation();
                            return;
                        }
                        let change = match event.keystroke.key.as_str() {
                            "escape" if player.settings.logout == Logout::Confirm => {
                                Preference::CancelLogout
                            }
                            "enter" | "return"
                                if player.settings.color.read(cx).focus.is_focused(window) =>
                            {
                                Preference::Custom
                            }
                            _ => return,
                        };
                        player.act(Action::Preference(change), window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if event.keystroke.key == "escape" && player.edits.cancel() {
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    if event.keystroke.key == "escape" && player.remove_confirmation.is_some() {
                        player.act(Action::CancelRemove, window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if player.page == Page::Library
                        && !event.is_held
                        && event.keystroke.key == "escape"
                    {
                        player.catalog_action(CatalogAction::Back, window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if player.page == Page::Search && !event.is_held {
                        match event.keystroke.key.as_str() {
                            "escape" if player.search.in_collection() => {
                                player.act(Action::SearchBack, window, cx)
                            }
                            _ if player.search.in_collection() => return,
                            "enter" | "return" => player.act(Action::Find, window, cx),
                            "escape" => player.act(Action::ClearSearch, window, cx),
                            _ => return,
                        }
                        cx.stop_propagation();
                        return;
                    }
                    if event.is_held || player.page != Page::NowPlaying {
                        return;
                    }
                    let control = match event.keystroke.key.as_str() {
                        "escape" if player.queue.is_some() => {
                            player.act(Action::ToggleQueue, window, cx);
                            cx.stop_propagation();
                            return;
                        }
                        "space" if player.playback.can_toggle => Control::Toggle,
                        "left" | "right" if player.playback.can_seek => {
                            let step = if event.keystroke.key == "left" {
                                -5.
                            } else {
                                5.
                            };
                            Control::Seek(
                                (player.playback.position + step) / player.playback.duration,
                            )
                        }
                        _ => return,
                    };
                    player.act(Action::Playback(control), window, cx);
                    cx.stop_propagation();
                }),
            )
            .child(self.sidebar(cx))
            .child(
                div()
                    .min_w(px(0.))
                    .h_full()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(self.header(cx))
                    .child(self.main_content(window, cx))
                    .child(self.transport(cx)),
            )
    }
}

fn album_cover(cover: Option<Arc<Image>>, edge: f32, colors: Palette) -> Div {
    let ring = |scale: f32, stroke| {
        div()
            .absolute()
            .size(px(edge * scale))
            .rounded_full()
            .border_1()
            .border_color(rgba(stroke))
    };
    let placeholder = div()
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(linear_gradient(
            140.,
            linear_color_stop(rgb(colors.gradient_start), 0.),
            linear_color_stop(rgb(colors.gradient_end), 1.),
        ))
        .child(ring(0.85, 0xffffff26))
        .child(ring(0.72, 0xffffff40))
        .child(ring(0.60, 0xffffff32))
        .child(ring(0.48, 0xffffff55))
        .child(logo(edge * 0.34));
    div()
        .relative()
        .flex_none()
        .size(px(edge))
        .overflow_hidden()
        .rounded(px(24.))
        .border_1()
        .border_color(rgb(colors.stroke))
        .child(placeholder)
        .children(cover.map(|cover| {
            img(cover)
                .absolute()
                .size_full()
                .rounded(px(24.))
                .object_fit(ObjectFit::Cover)
        }))
}

fn button(
    id: &'static str,
    label: &'static str,
    action: Action,
    selected: bool,
    cx: &Context<Player>,
) -> gpui::Stateful<Div> {
    button_face(id, label, action, selected, palette(cx))
        .on_click(cx.listener(move |player, _, window, cx| player.act(action, window, cx)))
}

fn button_face(
    id: &'static str,
    label: &'static str,
    action: Action,
    selected: bool,
    colors: Palette,
) -> gpui::Stateful<Div> {
    let face = div()
        .id(id)
        .flex()
        .items_center()
        .h(px(40.))
        .px(px(11.))
        .rounded(px(9.))
        .whitespace_nowrap()
        .cursor_pointer()
        .when(
            matches!(action, Action::Show(Page::Search | Page::Settings)),
            |face| {
                face.child(div().font_family(CONTROL_FONT).text_size(px(14.)).child(
                    if matches!(action, Action::Show(Page::Settings)) {
                        "\u{e713}"
                    } else {
                        "\u{e721}"
                    },
                ))
            },
        )
        .child(label);
    // GPUI accepts exactly one hover style per element, including overrides.
    match action {
        Action::AskRemove(_) => face
            .bg(rgb(colors.stroke))
            .text_color(rgb(colors.text))
            .hover(|style| style.text_color(rgb(colors.danger))),
        Action::Preference(Preference::AskLogout) => face
            .bg(rgb(colors.warning))
            .text_color(rgb(colors.danger))
            .hover(|style| style.bg(rgb(colors.stroke))),
        Action::Library(LibraryAction::Remove) | Action::Preference(Preference::Logout) => face
            .bg(rgb(colors.danger))
            .text_color(rgb(colors.background))
            .font_weight(FontWeight::SEMIBOLD)
            .hover(|style| style.bg(rgb(colors.danger))),
        _ if selected => face
            .bg(rgb(colors.accent))
            .text_color(rgb(colors.ink))
            .font_weight(FontWeight::SEMIBOLD)
            .hover(|style| style.bg(rgb(colors.accent_hover))),
        _ => face
            .text_color(rgb(colors.muted))
            .hover(|style| style.bg(rgb(colors.stroke)).text_color(rgb(colors.text))),
    }
}

fn clock(seconds: f64) -> String {
    let seconds = seconds as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn web_bounds(window: &Window, page: Page) -> Rect {
    let viewport = window.viewport_size();
    let width = f32::from(viewport.width);
    // Keep playback active with the catalog outside the parent window's client area.
    let x = if page == Page::Vk { SIDEBAR } else { width };
    Rect {
        position: LogicalPosition::new(x, HEADER).into(),
        size: LogicalSize::new(
            (width - SIDEBAR).max(0.),
            (f32::from(viewport.height) - HEADER - TRANSPORT).max(0.),
        )
        .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_track_can_render_remove_button() {
        let _ = button_face(
            "remove-track",
            "Удалить из моей музыки",
            Action::AskRemove(LibrarySlot::NowPlaying),
            false,
            Settings::default().palette(),
        );
    }

    #[test]
    fn saved_track_can_render_removal_confirmation() {
        let _ = button_face(
            "confirm-remove",
            "Удалить",
            Action::Library(LibraryAction::Remove),
            true,
            Settings::default().palette(),
        );
    }
}
