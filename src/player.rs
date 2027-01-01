use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use anyhow::Result;
use gpui::{
    App, Bounds, Context, Div, FocusHandle, FontWeight, Image, ObjectFit, Pixels, QuitMode, Render,
    SharedString, Task, TitlebarOptions, Window, WindowBounds, WindowOptions, div, img, prelude::*,
    px, relative, rgb, rgba, size,
};

use crate::{
    brand::{self, SHORT_NAME, TITLE, logo},
    playback::{
        Control, LibraryAction, Playback, Queue, Repeat, SaveState, Track, cover_url, load_cover,
    },
    theme::{Palette, Settings, palette, tokens, type_size},
};

mod access;
mod icons;
mod library;
mod links;
mod lyrics;
mod motion;
mod native;
mod rows;
mod search;
mod settings;
mod transport;
mod ui;
mod updates;
mod winter;
use access::{Access, AccessAction};
use gpui::AnimationExt;
use icons::Icon;
use library::{Catalog, CatalogAction};
use motion::{Animate, Animated, SmoothScroll};
use search::Search;
use settings::{Logout, Preference, SettingsView};
#[cfg(test)]
use ui::button_face;
use ui::{button, input_frame, pill, vinyl};
use updates::{UpdateAction, UpdateView};

fn sidebar_width(window: &Window) -> f32 {
    if window.viewport_size().width < px(960.) {
        184.
    } else {
        226.
    }
}
const HEADER: f32 = 80.0;
const TRANSPORT: f32 = 96.0;

const FONT_FAMILY: &str = "Onest";

fn application() -> gpui::Application {
    let app = gpui_platform::application().with_quit_mode(QuitMode::LastWindowClosed);
    // Register the variable font before GPUI measures any text, including login controls.
    let onest: &'static [u8] = include_bytes!("../assets/onest/Onest.ttf");
    if let Err(error) = app
        .text_system()
        .add_fonts(vec![std::borrow::Cow::Borrowed(onest)])
    {
        // GPUI falls back to the platform font if the family cannot be resolved.
        eprintln!("Не удалось загрузить {FONT_FAMILY}: {error}");
    }
    app
}

pub fn run() -> Result<()> {
    let outcome = Rc::new(Cell::new(Ok(())));
    application().run({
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
    Browse(library::Section),
    ToggleQueue,
    ToggleLyrics,
    LyricsSource(Option<lyrics::Source>),
    RetryLyrics,
    FollowLyrics,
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
    Preference(Preference),
    Playback(Control),
    Mute,
}

#[derive(Clone, Copy)]
enum SliderDrag {
    Volume(Bounds<Pixels>),
    Seek(Bounds<Pixels>, f64),
}

struct Player {
    access: Access,
    login_error: Option<&'static str>,
    login_view: Option<crate::web_auth::AuthView>,
    profile: Option<std::path::PathBuf>,
    store: crate::auth::Store,
    page: Page,
    native: Option<native::Native>,
    generation: u64,
    preferences: Settings,
    settings: SettingsView,
    updates: UpdateView,
    snow: Option<gpui::Entity<winter::Snow>>,
    focus: FocusHandle,
    playback: Playback,
    slider_drag: Option<SliderDrag>,
    lyrics: lyrics::Lyrics,
    cover: Option<Arc<Image>>,
    cover_task: Option<Task<()>>,
    queue: Option<Queue>,
    queue_origin: Option<(Page, Option<FocusHandle>)>,
    queue_scroll: motion::ListScroll,
    nav_scroll: motion::Scroll,
    settings_scroll: motion::Scroll,
    login_scroll: motion::Scroll,
    remove_confirmation: Option<(String, LibrarySlot)>,
    search: Search,
    catalog: Catalog,
    edits: rows::RowEdits,
    queue_failed: bool,
}

impl Player {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_store(window, cx, crate::auth::Store::local())
    }

    fn with_store(window: &mut Window, cx: &mut Context<Self>, store: crate::auth::Store) -> Self {
        motion::sync_preferences(cx);
        let preferences = Settings::load();
        cx.set_global(preferences.palette());
        brand::install_icons(window, false);
        brand::update_caption(window, preferences);
        cx.observe_window_appearance(window, |player, window, _| {
            brand::update_caption(window, player.preferences);
        })
        .detach();
        let mut scale = window.scale_factor();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.observe_window_bounds(window, move |player, window, _| {
            if window.scale_factor() != scale {
                scale = window.scale_factor();
                brand::install_icons(window, player.snow.is_some());
            }
            player.layout_login(window);
        })
        .detach();
        cx.observe_window_activation(window, |player, window, cx| {
            if window.is_window_active() {
                motion::sync_preferences(cx);
                player.refresh_winter(window, cx);
                if player.snow.is_some() {
                    cx.notify();
                }
            } else if player.finish_drag().is_some() {
                cx.notify();
            }
        })
        .detach();
        cx.on_app_quit(|player, _| {
            player.finish_drag();
            player.native = None;
            std::future::ready(())
        })
        .detach();
        cx.defer_in(window, Player::schedule_winter);
        cx.defer_in(window, Player::restore_session);
        cx.defer_in(window, |player, _, cx| player.schedule_updates(cx));

        Self {
            access: Access::Checking,
            login_error: None,
            login_view: None,
            profile: None,
            store,
            page: Page::NowPlaying,
            native: None,
            generation: 0,
            preferences,
            settings: SettingsView::new(cx),
            updates: UpdateView::new(cx),
            snow: None,
            focus,
            playback: Playback::default(),
            slider_drag: None,
            lyrics: Default::default(),
            cover: None,
            cover_task: None,
            queue: None,
            queue_origin: None,
            queue_scroll: Default::default(),
            nav_scroll: Default::default(),
            settings_scroll: Default::default(),
            login_scroll: Default::default(),
            remove_confirmation: None,
            search: Search::new(cx),
            catalog: Catalog::new(cx),
            edits: Default::default(),
            queue_failed: false,
        }
    }

    fn update_playback(&mut self, mut snapshot: Playback, window: &Window, cx: &mut Context<Self>) {
        if matches!(self.slider_drag, Some(SliderDrag::Volume(_))) && snapshot.volume.is_some() {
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
        let changed_song = changed_track
            || self.playback.track.as_ref().map(|t| (&t.title, &t.artist))
                != snapshot.track.as_ref().map(|t| (&t.title, &t.artist));
        self.playback = snapshot;
        if changed_song {
            self.lyrics.reset_track();
            if self.lyrics.open {
                self.load_lyrics(window, cx);
            }
        }
        if changed_track {
            if matches!(self.slider_drag, Some(SliderDrag::Seek(..))) {
                self.slider_drag = None;
            }
            self.queue_failed = false;
        }
        if (changed_track || changed_order) && self.queue.is_some() {
            self.refresh_queue();
        }
        cx.notify();
    }

    fn refresh_queue(&mut self) {
        if let Some(native) = &self.native {
            let queue = native.deck.queue();
            if let Some(index) = queue
                .tracks
                .iter()
                .position(|row| Some(&row.id) == queue.current.as_ref())
            {
                self.queue_scroll.center(index, None);
            }
            self.queue = Some(queue);
        }
    }

    fn toggle_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lyrics = self.lyrics.open;
        if lyrics {
            self.toggle_lyrics(window, cx);
        }
        self.remove_confirmation = None;
        self.edits.cancel();
        self.queue_failed = false;
        if self.page == Page::NowPlaying && self.queue.is_some() {
            if !lyrics {
                self.queue = None;
                if let Some((page, focus)) = self.queue_origin.take() {
                    self.page = page;
                    if page == Page::Library {
                        self.open_catalog(cx);
                    } else if page == Page::Search {
                        self.request_search(cx);
                    }
                    window.focus(focus.as_ref().unwrap_or(&self.focus), cx);
                }
            }
            return;
        }
        // Keep the search stack and list scroll handles alive behind the queue.
        if self.queue.is_some() {
            self.search.leave_queue_links();
        } else {
            self.queue_origin = Some((self.page, window.focused(cx)));
        }
        self.page = Page::NowPlaying;
        window.focus(&self.focus, cx);
        self.refresh_queue();
    }

    fn confirming_removal(&self, track: &Track, slot: LibrarySlot) -> bool {
        self.remove_confirmation
            .as_ref()
            .is_some_and(|(id, origin)| *origin == slot && track.id.as_ref() == Some(id))
    }

    fn change_library(&mut self, action: LibraryAction, cx: &mut Context<Self>) {
        let Some(track) = &mut self.playback.track else {
            return;
        };
        if let Some(id) = track.id.as_deref()
            && action.transition(track.save).is_some()
            && (action != LibraryAction::Remove
                || self
                    .remove_confirmation
                    .take()
                    .is_some_and(|(confirmed, _)| confirmed == id))
        {
            let id = id.to_owned();
            self.edit_current(id, action, cx);
        }
    }

    fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.logout == Logout::Clearing {
            return;
        }
        if self.updates.busy()
            && matches!(
                action,
                Action::Access(_) | Action::Preference(Preference::AskLogout | Preference::Logout)
            )
        {
            return;
        }
        match action {
            Action::Access(action) => self.access_action(action, window, cx),
            Action::Update(action) => self.update_action(action, window, cx),
            _ if self.access != Access::Active => return,
            Action::Show(page) => self.navigate(page, window, cx),
            Action::Browse(section) => {
                if self.catalog.section != section {
                    self.catalog_action(CatalogAction::Show(section), window, cx);
                }
                self.navigate(Page::Library, window, cx);
            }
            Action::Find => self.submit_search(cx),
            Action::SearchKind(kind) => self.change_search_kind(kind, window, cx),
            Action::SearchPage(page) => self.search_page(page, cx),
            Action::SearchBack => self.search_back(window, cx),
            Action::ArtistAlbums(albums) => self.artist_albums(albums, cx),
            Action::PlaySearch => {
                let index = self
                    .search
                    .tracks
                    .iter()
                    .position(|row| !row.missing_stream())
                    .unwrap_or(0);
                self.play_result(self.search.serial, index, cx);
            }
            Action::Catalog(action) => self.catalog_action(action, window, cx),
            Action::ClearSearch => {
                self.search
                    .input
                    .update(cx, |input, cx| input.clear(window, cx));
                self.search.reset();
                window.focus(&self.search.input.read(cx).focus.clone(), cx);
            }
            Action::ToggleLyrics => self.toggle_lyrics(window, cx),
            Action::LyricsSource(source) => self.select_lyrics_source(source, window, cx),
            Action::RetryLyrics => self.load_lyrics(window, cx),
            Action::FollowLyrics => self.lyrics.follow(),
            Action::ToggleQueue => self.toggle_queue(window, cx),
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
            Action::Library(action) => self.change_library(action, cx),
            Action::Preference(change) => self.change_preference(change, window, cx),
            Action::Playback(control) => self.send_control(control),
            Action::Mute => {
                self.finish_drag();
                self.preferences.muted = !self.preferences.muted;
                let level = self.preferences.volume_level();
                self.playback.volume = Some(level);
                self.send_control(Control::Volume(level));
                self.save_preferences();
            }
        }
        cx.notify();
    }

    fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.lyrics.close();
        if self.settings.logout == Logout::Confirm {
            self.settings.logout = Logout::Idle;
        }
        self.edits.cancel();
        self.search.leave_links();
        self.page = page;
        self.remove_confirmation = None;
        self.queue = None;
        self.queue_origin = None;
        if page == Page::Library {
            self.open_catalog(cx);
        }
        if page == Page::Search {
            self.search.return_to_results();
            self.request_search(cx);
            window.focus(&self.search.input.read(cx).focus.clone(), cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    fn send_control(&mut self, control: Control) {
        if let Control::Seek(fraction) = control
            && self.playback.can_seek
        {
            self.playback.position = fraction.clamp(0., 1.) * self.playback.duration;
            self.lyrics.follow();
        }
        if let Some(native) = &mut self.native {
            native.deck.control(control);
            if matches!(control, Control::Shuffle | Control::Repeat) {
                let (shuffle, repeat) = native.deck.modes();
                self.preferences.shuffle = shuffle;
                self.preferences.repeat = repeat;
                self.playback.shuffled = Some(shuffle);
                self.playback.repeat = Some(repeat);
                self.save_preferences();
                if matches!(control, Control::Shuffle) && self.queue.is_some() {
                    self.refresh_queue();
                }
            }
        }
    }

    fn sidebar(&self, window: &Window, cx: &Context<Self>) -> Div {
        use library::Section::{Explore, General, Mine};
        let c = palette(cx);
        let width = sidebar_width(window);
        let compact = window.viewport_size().height < px(680.);
        let library = self.page == Page::Library
            || (self.page == Page::Search && self.search.comes_from_library());
        let section = self.catalog.section;
        let discovery = matches!(section, General | Explore);
        let nav = |id: &'static str, label: &'static str, symbol: Icon, action: Action, active| {
            div()
                .id(id)
                .animated()
                .w_full()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .h(px(if compact { 39. } else { 46. }))
                .px(px(if width < 200. { 9. } else { 15. }))
                .rounded(px(tokens::R_LG))
                .whitespace_nowrap()
                .text_size(type_size::BODY)
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(if active { c.text } else { c.muted }))
                .when(active, |v| v.bg(rgb(c.panel)))
                .cursor_pointer()
                .smooth_hover(|s| {
                    s.bg(rgb(if active { c.hover } else { c.panel }))
                        .text_color(rgb(c.text))
                })
                .child(label)
                .child(symbol.render(
                    if width < 200. { 20. } else { 23. },
                    if active { c.text } else { c.muted },
                ))
                .on_click(cx.listener(move |p, _, w, cx| p.act(action, w, cx)))
        };
        div()
            .flex_none()
            .w(px(width))
            .h_full()
            .child(
                div()
                    .id("navigation")
                    .flex()
                    .flex_col()
                    .size_full()
                    .smooth_scroll(&self.nav_scroll)
                    .px(px(12.))
                    .pb(px(4.))
                    .gap(px(if compact { 3. } else { 6. }))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .gap(px(10.))
                            .h(px(if compact { 58. } else { 82. }))
                            .child(self.app_logo(if width < 200. { 32. } else { 40. }))
                            .child(
                                div()
                                    .text_size(if width < 200. {
                                        type_size::LEAD
                                    } else {
                                        type_size::SECTION
                                    })
                                    .font_weight(FontWeight::BOLD)
                                    .whitespace_nowrap()
                                    .child(SHORT_NAME),
                            ),
                    )
                    .child(nav(
                        "library",
                        "Медиатека",
                        Icon::Library,
                        if discovery {
                            Action::Browse(Mine)
                        } else {
                            Action::Show(Page::Library)
                        },
                        library && !discovery,
                    ))
                    .child(
                        nav(
                            "search",
                            "Поиск",
                            Icon::Search,
                            Action::Show(Page::Search),
                            self.page == Page::Search && !library,
                        )
                        .tooltip(|_, cx| {
                            cx.new(|_| transport::ControlHint("Поиск  ·  Ctrl+K"))
                                .into()
                        }),
                    )
                    .child(nav(
                        "now",
                        "Сейчас играет",
                        Icon::Waveform,
                        Action::Show(Page::NowPlaying),
                        self.page == Page::NowPlaying,
                    ))
                    .child(
                        div()
                            .flex_none()
                            .mx(px(16.))
                            .my(px(if compact { 4. } else { 10. }))
                            .h(px(1.))
                            .bg(rgb(c.elevated)),
                    )
                    .child(nav(
                        "general",
                        "Для вас",
                        Icon::ForYou,
                        Action::Browse(General),
                        library && section == General,
                    ))
                    .child(nav(
                        "explore",
                        "Обзор",
                        Icon::Discover,
                        Action::Browse(Explore),
                        library && section == Explore,
                    ))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h(px(0.))
                            .when_some(self.snow.as_ref(), |v, snow| {
                                v.child(winter::landscape(snow, compact))
                            }),
                    )
                    .child(nav(
                        "settings",
                        "Настройки",
                        Icon::Settings,
                        Action::Show(Page::Settings),
                        self.page == Page::Settings,
                    )),
            )
            .child(self.nav_scroll.inset_bar())
    }

    fn header(&self, cx: &Context<Self>) -> Div {
        use library::Section::*;
        let c = palette(cx);
        let section = self.catalog.section;
        let title = match self.page {
            _ if self.lyrics.open => "Текст песни",
            Page::NowPlaying if self.queue.is_some() => "Очередь",
            Page::NowPlaying => "Сейчас играет",
            Page::Search if self.search.on_artist() => "Исполнитель",
            Page::Search if self.search.header().is_some_and(|item| item.is_album) => "Альбом",
            Page::Search if self.search.in_collection() => "Плейлист",
            Page::Search => "Поиск",
            Page::Library if section == General => "Для вас",
            Page::Library if section == Explore => "Обзор",
            Page::Library if section == Mine && self.catalog.upload.visible() => "Загрузка трека",
            Page::Library => "Медиатека",
            Page::Settings => "Настройки",
        };
        let mut row = div()
            .flex()
            .items_center()
            .flex_none()
            .h(px(HEADER))
            .px(px(26.))
            .gap(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_ellipsis()
                    .text_size(type_size::PAGE)
                    .font_weight(FontWeight::BOLD)
                    .child(title),
            );
        if self.lyrics.open {
            if self.lyrics.detached() {
                row = row.child(button(
                    "lyrics-follow",
                    "К текущей строке",
                    Action::FollowLyrics,
                    true,
                    cx,
                ));
            }
            return row.child(button(
                "lyrics-close",
                "Закрыть текст",
                Action::ToggleLyrics,
                false,
                cx,
            ));
        }
        if self.page == Page::Search {
            return row.children(self.search_pages(cx));
        }
        if self.page == Page::Library && !section.picking() {
            if section == Mine {
                if self.catalog.upload.visible() {
                    return row;
                }
                row = row.child(
                    button(
                        "upload-track",
                        "Загрузить",
                        Action::Catalog(CatalogAction::ChooseAudio),
                        false,
                        cx,
                    )
                    .tooltip(|_, cx| {
                        cx.new(|_| transport::ControlHint("Загрузить свой MP3 в VK"))
                            .into()
                    }),
                );
            }
            if matches!(section, Mine | Lists) {
                row = row.child(button(
                    "new-list",
                    "Плейлист",
                    Action::Catalog(CatalogAction::Show(Create)),
                    false,
                    cx,
                ));
            }
            row = row.child(
                div()
                    .id("library-refresh")
                    .animated()
                    .size(px(40.))
                    .rounded(px(tokens::R_XS))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .bg(rgb(c.elevated))
                    .text_color(rgb(c.secondary))
                    .smooth_hover(|s| s.bg(rgb(c.stroke)).text_color(rgb(c.text)))
                    .tooltip(|_, cx| cx.new(|_| transport::ControlHint("Обновить")).into())
                    .on_click(cx.listener(|p, _, w, cx| {
                        p.act(Action::Catalog(CatalogAction::Refresh), w, cx)
                    }))
                    .child(Icon::Refresh.render(21., c.secondary)),
            );
        }
        if self.page == Page::NowPlaying && (self.queue.is_some() || self.playback.track.is_some())
        {
            row = row
                .child(button(
                    "lyrics",
                    "Текст песни",
                    Action::ToggleLyrics,
                    false,
                    cx,
                ))
                .child(button(
                    "queue",
                    if self.queue.is_some() {
                        "Закрыть очередь"
                    } else {
                        "Очередь"
                    },
                    Action::ToggleQueue,
                    false,
                    cx,
                ));
        }
        row
    }

    fn content_key(&self) -> (&'static str, u32) {
        match self.page {
            _ if self.lyrics.open => ("lyrics", 0),
            Page::Library => ("catalog", self.catalog.section as u32),
            Page::Search => ("search-results", self.search.serial),
            Page::NowPlaying => ("now", u32::from(self.queue.is_some())),
            Page::Settings => ("settings", 0),
        }
    }

    fn main_content(&self, window: &Window, cx: &Context<Self>) -> Div {
        if self.lyrics.open {
            return self.lyrics_content(window, cx);
        }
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
        let art_size = ((f32::from(viewport.width) - sidebar_width(window)) * 0.36)
            .min(f32::from(viewport.height) - HEADER - TRANSPORT - 106.)
            .clamp(150., 356.);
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
                                .text_size(if art_size < 240. {
                                    type_size::PAGE
                                } else {
                                    type_size::DISPLAY
                                })
                                .line_height(px(if art_size < 240. { 34. } else { 46. }))
                                .font_weight(FontWeight::BOLD)
                                .text_ellipsis()
                                .line_clamp(3),
                            track.map_or("Что послушаем?", |t| &t.title),
                            track.is_some_and(|t| t.explicit),
                            id,
                            cx,
                        ))
                        .child(
                            links::artists(
                                div()
                                    .text_color(rgb(colors.muted))
                                    .text_size(type_size::LEAD),
                                track.map_or(
                                    "Выбери трек в медиатеке или найди его в поиске.",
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
                                    "Открыть медиатеку",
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
                .text_size(type_size::META)
                .text_color(rgb(colors.muted))
                .child(label)
        };
        match track.save {
            SaveState::Ready | SaveState::Failed => column
                .child(button(
                    "save-track",
                    "В мою музыку",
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
                    .child(
                        button(
                            "remove-track",
                            "В моей музыке",
                            Action::AskRemove(LibrarySlot::NowPlaying),
                            false,
                            cx,
                        )
                        .tooltip(|_, cx| {
                            cx.new(|_| transport::ControlHint("Убрать из моей музыки"))
                                .into()
                        }),
                    )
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
            SaveState::SavedReadonly => column.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(Icon::Check.render(16., colors.mark))
                    .child(
                        hint("В моей музыке · удаление недоступно").text_color(rgb(colors.mark)),
                    ),
            ),
            SaveState::Unavailable => column.child(hint("Добавление трека недоступно")),
        }
    }

    fn queue_content(&self, queue: &Queue, cx: &Context<Self>) -> Div {
        let colors = crate::theme::palette(cx);
        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .px(px(27.))
            .pb(px(17.));
        let heading = div()
            .text_size(type_size::SECTION)
            .font_weight(FontWeight::BOLD);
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
        } else if queue.partial {
            format!("Доступная часть плейлиста  ·  Треков: {count}")
        } else if let Some(index) = position {
            format!("Трек {} из {count}", index + 1)
        } else {
            format!("Треков: {count}")
        };
        if queue.shuffled {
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
                    .text_size(type_size::META)
                    .text_color(rgb(colors.muted))
                    .child(detail),
            )
            .when(!queue.tracks.is_empty(), |body| {
                body.child(
                    gpui::uniform_list(
                        "queue-tracks",
                        queue.tracks.len(),
                        cx.processor(move |player, range: std::ops::Range<usize>, _, cx| {
                            let Some(queue) = &player.queue else {
                                return Vec::new();
                            };
                            range
                                .filter_map(|index| {
                                    queue.tracks.get(index).map(|track| {
                                        let current =
                                            queue.current.as_deref() == Some(track.id.as_str());
                                        let id = track.id.clone();
                                        let expected = queue.current.clone();
                                        div()
                                            .id(("queue-item", index))
                                            .animated()
                                            .cursor_pointer()
                                            .smooth_hover(|style| {
                                                style.bg(rgb(if current {
                                                    colors.tint_hover
                                                } else {
                                                    colors.hover
                                                }))
                                            })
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
                                                } else if let Some(native) = &mut player.native {
                                                    player.queue_failed =
                                                        !native.deck.select(index, &id);
                                                }
                                                cx.notify();
                                            }))
                                            .h(px(56.))
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .gap(px(12.))
                                            .px(px(10.))
                                            .rounded(px(tokens::R_XS))
                                            .when(current, |row| row.bg(rgb(colors.tint)))
                                            .child(
                                                div()
                                                    .w(px(32.))
                                                    .text_size(type_size::META)
                                                    .flex()
                                                    .items_center()
                                                    .justify_end()
                                                    .text_color(rgb(colors.muted))
                                                    .when(current, |v| {
                                                        v.child(
                                                            Icon::Waveform.render(20., colors.mark),
                                                        )
                                                    })
                                                    .when(!current, |v| {
                                                        v.child((index + 1).to_string())
                                                    }),
                                            )
                                            .child(
                                                ui::track_labels()
                                                    .flex_1()
                                                    .child(links::title(
                                                        div()
                                                            .text_ellipsis()
                                                            .font_weight(FontWeight::SEMIBOLD),
                                                        &track.title,
                                                        track.explicit,
                                                        Some(&track.id),
                                                        cx,
                                                    ))
                                                    .child(links::artists(
                                                        div()
                                                            .text_size(type_size::META)
                                                            .text_color(rgb(colors.muted)),
                                                        &track.artist,
                                                        &track.credits,
                                                        Some(&track.id),
                                                        cx,
                                                    )),
                                            )
                                            .child(
                                                ui::numeric_label()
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
                    .smooth_scroll(&self.queue_scroll)
                    .flex_1()
                    .min_h(px(0.))
                    .w_full(),
                )
                .child(self.queue_scroll.bar())
            })
    }
}

impl Render for Player {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.access != Access::Active {
            return self.with_update_prompt(self.access_screen(window, cx), cx);
        }
        let colors = crate::theme::palette(cx);
        let root = div()
            .size_full()
            .flex()
            .track_focus(&self.focus)
            .on_mouse_move(cx.listener(|player, event: &gpui::MouseMoveEvent, _, cx| {
                if event.dragging() {
                    player.drag_slider(event.position.x, cx);
                } else if player.finish_drag().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|player, event: &gpui::MouseUpEvent, _, cx| {
                    player.release_slider(event.position.x, cx);
                }),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|player, event: &gpui::MouseUpEvent, _, cx| {
                    player.release_slider(event.position.x, cx);
                }),
            )
            .bg(rgb(colors.background))
            .text_color(rgb(colors.text))
            .font_family(FONT_FAMILY)
            .text_size(type_size::BODY)
            .on_key_down(
                cx.listener(|player, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.modifiers.control
                        && matches!(event.keystroke.key.as_str(), "k" | "л")
                        && !event.is_held
                    {
                        player.act(Action::Show(Page::Search), window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if !event.is_held
                        && player.page == Page::Library
                        && !player.lyrics.open
                        && event.keystroke.modifiers.control
                        && matches!(event.keystroke.key.as_str(), "f" | "а")
                        && player.catalog.focus_filter(window, cx)
                    {
                        cx.stop_propagation();
                        return;
                    }
                    if !event.is_held
                        && event.keystroke.key == "space"
                        && player.focus.is_focused(window)
                        && player.playback.can_toggle
                    {
                        player.act(Action::Playback(Control::Toggle), window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if player.lyrics.open
                        && player
                            .lyrics
                            .scroll_key(event.keystroke.key.as_str(), window, cx)
                    {
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    if player.lyrics.open && event.keystroke.key == "escape" && !event.is_held {
                        player.act(Action::ToggleLyrics, window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if event.keystroke.key == "escape" && player.remove_confirmation.is_some() {
                        player.act(Action::CancelRemove, window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if !player.lyrics.open && player.page == Page::Settings && !event.is_held {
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
                    if player.page == Page::Library
                        && !event.is_held
                        && event.keystroke.key == "escape"
                    {
                        player.catalog_action(CatalogAction::Back, window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if !player.lyrics.open && player.page == Page::Search && !event.is_held {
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
                    if event.is_held || (!player.lyrics.open && player.page != Page::NowPlaying) {
                        return;
                    }
                    let control = match event.keystroke.key.as_str() {
                        "escape" if player.queue.is_some() => {
                            player.act(Action::ToggleQueue, window, cx);
                            cx.stop_propagation();
                            return;
                        }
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
            .relative()
            .flex_col()
            .pt(px(if self.snow.is_some() { 34. } else { 14. }))
            .pb(px(12.))
            .pr(px(14.))
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.sidebar(window, cx))
                    .child(
                        div()
                            .min_w(px(0.))
                            .h_full()
                            .bg(rgb(colors.panel))
                            .rounded(px(tokens::R_XL))
                            .overflow_hidden()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(self.header(cx))
                            .when(
                                self.native.as_ref().is_some_and(|n| n.needs_login()),
                                |body| {
                                    body.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .px(px(26.))
                                            .pb(px(8.))
                                            .gap(px(10.))
                                            .child(
                                                div()
                                                    .text_color(rgb(colors.muted))
                                                    .child("VK просит подтвердить вход"),
                                            )
                                            .child(button(
                                                "renew-login",
                                                "Войти через VK",
                                                Action::Access(AccessAction::Login),
                                                true,
                                                cx,
                                            )),
                                    )
                                },
                            )
                            .when_some(
                                self.native
                                    .as_ref()
                                    .filter(|n| !n.needs_login())
                                    .and_then(|n| n.error.or(n.deck.error)),
                                |body, message| {
                                    body.child(
                                        div()
                                            .px(px(26.))
                                            .pb(px(6.))
                                            .text_color(rgb(colors.danger))
                                            .child(message),
                                    )
                                },
                            )
                            .child(self.main_content(window, cx).with_animation(
                                self.content_key(),
                                motion::entrance(),
                                motion::reveal,
                            )),
                    ),
            )
            .child(self.transport(cx).ml(px(14.)))
            .when(self.snow.is_some(), |v| v.child(winter::lights()));
        self.with_update_prompt(root, cx)
    }
}

fn album_cover(cover: Option<Arc<Image>>, edge: f32, colors: Palette) -> Div {
    let radius = px(if edge < 72. {
        tokens::R_XS
    } else {
        tokens::R_LG
    });
    let slot = div().relative().flex_none().size(px(edge)).rounded(radius);
    slot.flex()
        .items_center()
        .justify_center()
        .bg(rgb(colors.elevated))
        .child(vinyl(edge * 0.88, logo(edge * 0.18)))
        .when_some(cover, |slot, cover| {
            let id = cover.id();
            slot.child(
                img(cover)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(radius)
                    .object_fit(ObjectFit::Cover)
                    .with_animation(("cover", id), motion::entrance(), |image, t| {
                        image.opacity(t)
                    }),
            )
        })
}

fn clock(seconds: f64) -> String {
    let seconds = seconds as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "initializes the Windows GPUI text system"]
    fn embedded_onest_covers_player_text() {
        let app = application();
        let text = app.text_system();
        for weight in [
            FontWeight::NORMAL,
            FontWeight::MEDIUM,
            FontWeight::SEMIBOLD,
            FontWeight::BOLD,
        ] {
            let mut font = gpui::font(FONT_FAMILY);
            font.weight = weight;
            let id = text.resolve_font(&font);
            assert_eq!(text.get_font_for_id(id), Some(font));
            for ch in ('А'..='я').chain("ЁёBelyash MP0123456789:…".chars()) {
                assert!(
                    text.advance(id, type_size::META, ch).is_ok(),
                    "{weight:?} {ch}"
                );
            }
        }
        let mut digits = gpui::font(FONT_FAMILY);
        digits.features = ui::TABULAR.clone();
        let id = text.resolve_font(&digits);
        let width = |ch| text.layout_width(id, type_size::META, ch);
        for digit in '1'..='9' {
            assert_eq!(width(digit), width('0'));
        }
        assert!(width('0') * 3. + width('%') <= transport::VOLUME_LABEL_WIDTH);
    }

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
