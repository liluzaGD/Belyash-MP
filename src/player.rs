use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use anyhow::Result;
use gpui::{
    App, Bounds, Context, Div, FocusHandle, FontWeight, Image, ObjectFit, Pixels, QuitMode, Render,
    SharedString, Task, TitlebarOptions, Window, WindowBounds, WindowOptions, div, img,
    linear_color_stop, linear_gradient, prelude::*, px, relative, rgb, rgba, size,
};

use crate::{
    brand::{self, SHORT_NAME, TITLE, logo},
    playback::{
        Control, LibraryAction, Playback, Queue, Repeat, SaveState, Track, cover_url, load_cover,
    },
    theme::{Palette, Settings, palette},
};

mod access;
mod library;
mod links;
mod lyrics;
mod native;
mod rows;
mod search;
mod settings;
mod transport;
mod updates;
mod winter;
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
    ToggleLyrics,
    RetryLyrics,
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
    last_volume: f64,
    slider_drag: Option<SliderDrag>,
    lyrics: lyrics::Lyrics,
    cover: Option<Arc<Image>>,
    cover_task: Option<Task<()>>,
    queue: Option<Queue>,
    queue_scroll: gpui::UniformListScrollHandle,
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
                player.refresh_winter(window, cx);
                if player.snow.is_some() {
                    cx.notify();
                }
            } else if player.slider_drag.take().is_some() {
                cx.notify();
            }
        })
        .detach();
        cx.on_app_quit(|player, _| {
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
            last_volume: 0.75,
            slider_drag: None,
            lyrics: Default::default(),
            cover: None,
            cover_task: None,
            queue: None,
            queue_scroll: Default::default(),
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
        let changed_song = changed_track
            || self.playback.track.as_ref().map(|t| (&t.title, &t.artist))
                != snapshot.track.as_ref().map(|t| (&t.title, &t.artist));
        self.playback = snapshot;
        if changed_song {
            self.load_lyrics(window, cx);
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
                self.queue_scroll
                    .scroll_to_item_strict(index, gpui::ScrollStrategy::Center);
            }
            self.queue = Some(queue);
        }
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
            Action::Show(page) => {
                self.lyrics.close();
                if self.settings.logout == Logout::Confirm {
                    self.settings.logout = Logout::Idle;
                }
                self.edits.cancel();
                self.search.leave_links();
                self.page = page;
                self.remove_confirmation = None;
                self.queue = None;
                if page == Page::Library {
                    self.open_catalog(cx);
                }
                if page == Page::Search {
                    self.request_search(cx);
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
            Action::RetryLyrics => self.load_lyrics(window, cx),
            Action::ToggleQueue => {
                self.lyrics.close();
                self.remove_confirmation = None;
                self.queue_failed = false;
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
            Action::Library(action) => self.change_library(action, cx),
            Action::Preference(change) => self.change_preference(change, window, cx),
            Action::Playback(control) => self.send_control(control),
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

    fn send_control(&mut self, control: Control) {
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
            .when(self.snow.is_some(), |v| v.pt(px(34.)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .px(px(8.))
                    .mb(px(if self.snow.is_some() { 15. } else { 32. }))
                    .child(self.app_logo(42.))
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
                                    .child("VK API"),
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
                    self.page == Page::Search && !self.search.comes_from_library(),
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
                    self.page == Page::Library
                        || (self.page == Page::Search && self.search.comes_from_library()),
                    cx,
                )
                .w_full()
                .mt(px(5.)),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .when_some(self.snow.as_ref(), |v, snow| {
                        v.child(winter::landscape(snow))
                    }),
            )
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
            _ if self.lyrics.open => "Текст песни",
            Page::NowPlaying => "Сейчас играет",
            Page::Search if self.search.on_artist() => "Исполнитель",
            Page::Search if self.search.comes_from_library() => "Медиатека",
            Page::Search => "Поиск",
            Page::Library => "Медиатека",
            Page::Settings => "Настройки",
        };
        div()
            .flex()
            .items_center()
            .flex_none()
            .h(px(HEADER))
            .px(px(26.))
            .gap(px(6.))
            .when(self.snow.is_some(), |v| v.pt(px(16.)))
            .child(
                div()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().flex_1())
            .when(self.lyrics.open, |row| {
                row.child(button(
                    "lyrics-close",
                    "Закрыть текст",
                    Action::ToggleLyrics,
                    true,
                    cx,
                ))
            })
            .when(
                !self.lyrics.open && self.page == Page::NowPlaying && self.playback.track.is_some(),
                |row| {
                    row.child(button(
                        "lyrics",
                        "Текст песни",
                        Action::ToggleLyrics,
                        false,
                        cx,
                    ))
                },
            )
            .when(
                !self.lyrics.open
                    && self.page == Page::NowPlaying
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
            .when(!self.lyrics.open && self.page == Page::Library, |row| {
                row.child(button(
                    "library-refresh",
                    "Обновить",
                    Action::Catalog(CatalogAction::Refresh),
                    false,
                    cx,
                ))
            })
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
        let heading = div().text_size(px(30.)).font_weight(FontWeight::BOLD);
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
                                                } else if let Some(native) = &mut player.native {
                                                    player.queue_failed =
                                                        !native.deck.select(index, &id);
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
                                                    .child(if current {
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
                    player.drag_slider(event.position.x, cx);
                } else if player.slider_drag.take().is_some() {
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
            .font_family("Segoe UI")
            .text_size(px(14.))
            .on_key_down(
                cx.listener(|player, event: &gpui::KeyDownEvent, window, cx| {
                    if player.lyrics.open && player.lyrics.scroll_key(event.keystroke.key.as_str())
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
            .relative()
            .child(self.sidebar(cx))
            .child(
                div()
                    .min_w(px(0.))
                    .h_full()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(self.header(cx))
                    .when_some(
                        self.native.as_ref().and_then(|n| n.error.or(n.deck.error)),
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
                    .child(self.main_content(window, cx))
                    .child(self.transport(cx)),
            )
            .when(self.snow.is_some(), |v| v.child(winter::lights()))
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
