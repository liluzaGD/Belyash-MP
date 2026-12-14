use super::search::{request_art, track_line};
use super::*;
use crate::playback::{SearchResponse, SearchState, SearchTrack};
use crate::search_input::SearchInput;
use gpui::{Entity, UniformListScrollHandle};
use std::time::Instant;

#[cfg(test)]
#[test]
#[ignore = "read-only test using the signed-in VK WebView2 profile"]
fn live_library() {
    use Section::*;
    let success = Rc::new(Cell::new(false));
    let passed = success.clone();
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            let opening = cx.open_window(
                WindowOptions {
                    focus: false,
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(820.), px(550.)),
                        cx,
                    ))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Проверка медиатеки".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| Player::new(window, cx)),
            );
            let timer = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opening.await.unwrap();
                if !access::wait_for_access(&handle,cx,Access::Active).await {
                    let _=handle.update(cx,|_,w,_|w.remove_window());
                    return;
                }
                let mut ok = true;
                for section in [
                    Mine, Artists, Lists, Album, Albums, Album, AlbumMine, Create, General, Explore,
                ] {
                    let loaded = handle
                        .update(cx, |p, w, cx| {
                            if section == Mine {
                                p.act(Action::Show(Page::Library), w, cx);
                            } else if section == AlbumMine && !p.catalog.album.my_tracks {
                                return false;
                            } else if section == Album {
                                if p.catalog.tracks.is_empty() {
                                    return false;
                                }
                                let index = std::env::var("VK_TEST_ALBUM").ok()
                                    .filter(|_| p.catalog.section == Albums)
                                    .and_then(|title| p.catalog.tracks.iter().position(|row| row.track.title == title))
                                    .unwrap_or(0);
                                p.choose_song(p.catalog.serial, index, w, cx);
                            } else {
                                p.catalog_action(CatalogAction::Show(section), w, cx);
                            }
                            true
                        })
                        .unwrap();
                    if !loaded {
                        continue;
                    }
                    for _ in 0..110 {
                        timer.timer(Duration::from_millis(500)).await;
                        if handle
                            .update(cx, |p, _, _| {
                                p.catalog.state != SearchState::Loading
                                    || matches!(p.connection, Connection::Failed(_))
                            })
                            .unwrap_or(true)
                        {
                            break;
                        }
                    }
                    ok &= handle
                        .update(cx, |p, w, cx| {
                            let c = &p.catalog;
                            let ready = c.state == SearchState::Ready && c.section == section;
                            if section == Artists && c.tracks.iter().any(|r| !r.is_artist || !r.followed || r.save.is_some()) {
                                return false;
                            }
                            if section == Album && c.album.is_album {
                                eprintln!("Album followable={} linked={}", c.album.followable,
                                    c.tracks.iter().filter(|row| row.library_id.is_some()).count());
                                if let Ok(title) = std::env::var("VK_TEST_SAVED_TRACK") {
                                    return ready && c.tracks.iter().any(|row| row.track.title == title &&
                                        row.library_id.is_some() && row.save == Some(SaveState::Saved));
                                }
                            }
                            eprintln!(
                                "{section:?} ready={ready} rows={} editable={} removable={} partial={}",
                                c.tracks.len(),
                                c.tracks.iter().filter(|r| r.editable).count(),
                                c.tracks.iter().filter(|r| r.removable).count(),
                                c.notice.is_some()
                            );
                            if section == Create && !c.tracks.is_empty() {
                                p.choose_song(c.serial, 0, w, cx);
                                return ready && p.catalog.selected.len() == 1;
                            }
                            ready
                        })
                        .unwrap_or(false);
                }
                passed.set(ok);
                let _ = handle.update(cx, |_, w, _| w.remove_window());
            })
            .detach();
        });
    assert!(success.get(), "A library section did not load");
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Section {
    Mine,
    Artists,
    Lists,
    Albums,
    Album,
    AlbumMine,
    Create,
    Add,
    General,
    Explore,
}

impl Section {
    fn source(self) -> &'static str {
        match self {
            Self::Mine | Self::Create | Self::Add => "mine",
            Self::Artists => "artists",
            Self::Lists => "lists",
            Self::Albums => "albums",
            Self::Album => "album",
            Self::AlbumMine => "album_mine",
            Self::General => "general",
            Self::Explore => "explore",
        }
    }

    fn picking(self) -> bool {
        matches!(self, Self::Create | Self::Add)
    }

    fn directory(self) -> bool {
        matches!(self, Self::Lists | Self::Albums)
    }

    fn playable(self) -> bool {
        !self.picking() && !self.directory() && self != Self::Artists
    }
}

#[derive(Clone, Copy)]
pub(super) enum CatalogAction {
    Show(Section),
    Refresh,
    Clear,
    Back,
    Save,
    Play,
}

pub(super) struct Catalog {
    section: Section,
    state: SearchState,
    pub(super) serial: u32,
    started: Option<Instant>,
    pending: Option<(usize, Instant)>,
    album: SearchTrack,
    pub(super) tracks: Vec<SearchTrack>,
    visible: Vec<usize>,
    scroll: UniformListScrollHandle,
    filter: Entity<SearchInput>,
    name: Entity<SearchInput>,
    description: Entity<SearchInput>,
    selected: Vec<String>,
    saving: bool,
    notice: Option<&'static str>,
    dirty: bool,
}

impl Catalog {
    pub(super) fn new(cx: &mut Context<Player>) -> Self {
        let filter =
            cx.new(|cx| SearchInput::with_placeholder("Фильтр по названию или исполнителю", cx));
        let name = cx.new(|cx| SearchInput::with_placeholder("Название плейлиста", cx));
        let description =
            cx.new(|cx| SearchInput::with_placeholder("Описание · необязательно", cx));
        cx.observe(&filter, |player, _, cx| {
            player.catalog.refilter(cx);
            cx.notify();
        })
        .detach();
        for field in [&name, &description] {
            cx.observe(field, |_, _, cx| cx.notify()).detach();
        }
        Self {
            section: Section::Mine,
            state: SearchState::Idle,
            serial: 0,
            started: None,
            pending: None,
            album: SearchTrack::default(),
            tracks: Vec::new(),
            visible: Vec::new(),
            scroll: Default::default(),
            filter,
            name,
            description,
            selected: Vec::new(),
            saving: false,
            notice: None,
            dirty: false,
        }
    }

    fn refilter(&mut self, cx: &App) {
        let query = self.filter.read(cx).text.trim().to_lowercase();
        self.visible = self
            .tracks
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                let t = &row.track;
                (query.is_empty()
                    || t.title.to_lowercase().contains(&query)
                    || t.artist.to_lowercase().contains(&query))
                .then_some(i)
            })
            .collect();
        self.scroll = Default::default();
    }

    fn can_save(&self, cx: &App) -> bool {
        !self.saving
            && self.state == SearchState::Ready
            && match self.section {
                Section::Create => !self.name.read(cx).text.trim().is_empty(),
                Section::Add => self.album.editable && !self.selected.is_empty(),
                _ => false,
            }
    }

    fn fail(&mut self) {
        self.started = None;
        self.state = SearchState::Failed;
        if self.saving {
            self.saving = false;
            self.notice = Some("VK не подтвердил сохранение. Проверь плейлисты перед повтором.");
        }
    }
}

impl Player {
    pub(super) fn collection_changed(&mut self, item: &SearchTrack, cx: &mut Context<Self>) {
        if self.catalog.section.directory() {
            if self.page == Page::Library {
                self.load_catalog(self.catalog.section, cx);
            } else {
                self.catalog.dirty = true;
            }
        } else if self.catalog.album.track.id == item.track.id {
            self.catalog.album.followable = item.followable;
            self.catalog.album.removable = item.removable;
        }
    }

    pub(super) fn update_album(
        &mut self,
        album: Option<SearchTrack>,
        subscription: bool,
        cx: &mut Context<Self>,
    ) {
        let c = &mut self.catalog;
        if c.section.directory() {
            if let Some(album) = album
                && !album.followable
                && let Some(row) = c
                    .tracks
                    .iter_mut()
                    .find(|row| row.track.id == album.track.id)
            {
                row.removable = album.removable;
                row.followable = false;
                c.notice = Some("Альбом в моей музыке");
            } else {
                self.load_catalog(self.catalog.section, cx);
            }
        } else if let Some(album) = album
            && c.album.track.id == album.track.id
        {
            c.album = album;
            if subscription {
                c.notice = Some(if c.album.followable {
                    "Альбом убран из моей музыки"
                } else {
                    "Альбом в моей музыке"
                });
            }
        }
    }

    pub(super) fn artist_changed(&mut self, artist: &SearchTrack, cx: &mut Context<Self>) {
        let c = &mut self.catalog;
        if c.section != Section::Artists || !artist.is_artist {
            return;
        }
        if c.state != SearchState::Ready {
            self.load_catalog(Section::Artists, cx);
            return;
        }
        let found = c
            .tracks
            .iter()
            .position(|row| row.track.id == artist.track.id);
        match (artist.followed, found) {
            (true, None) => c.tracks.insert(0, artist.clone()),
            (false, Some(index)) => {
                c.tracks.remove(index);
            }
            _ => return,
        }
        let scroll = c.scroll.clone();
        c.refilter(cx);
        c.scroll = scroll;
    }

    pub(super) fn open_catalog(&mut self, from_vk: bool, cx: &mut Context<Self>) {
        let c = &self.catalog;
        if from_vk
            || c.dirty
            || matches!(
                c.state,
                SearchState::Idle | SearchState::Login | SearchState::Failed
            )
        {
            let section = if from_vk
                && matches!(
                    c.section,
                    Section::Album | Section::AlbumMine | Section::Add
                ) {
                Section::Lists
            } else {
                c.section
            };
            self.load_catalog(section, cx);
        }
    }

    pub(super) fn catalog_changed(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.catalog.section,
            Section::Mine | Section::Albums | Section::AlbumMine
        ) || self.catalog.section.picking()
        {
            if self.page == Page::Library {
                self.load_catalog(self.catalog.section, cx);
            } else {
                self.catalog.dirty = true;
            }
        }
    }

    fn load_catalog(&mut self, section: Section, cx: &mut Context<Self>) {
        self.edits.cancel();
        let c = &mut self.catalog;
        if c.saving {
            return;
        }
        if section != c.section {
            c.selected.clear();
        }
        // The create form and the track list use the same VK records.
        if section == Section::Create
            && c.section == Section::Mine
            && c.state == SearchState::Ready
            && !c.dirty
        {
            c.section = section;
            c.pending = None;
            c.refilter(cx);
            cx.notify();
            return;
        }
        c.section = section;
        c.dirty = false;
        c.serial = c.serial.wrapping_add(1);
        c.started = None;
        c.pending = None;
        c.notice = None;
        c.tracks.clear();
        c.visible.clear();
        c.state = SearchState::Loading;
        self.poll_catalog(cx);
        cx.notify();
    }

    pub(super) fn poll_catalog(&mut self, cx: &mut Context<Self>) {
        let c = &mut self.catalog;
        if let Some((i, start)) = c.pending {
            let current = self.playback.track.as_ref().and_then(|t| t.id.as_deref());
            if c.tracks
                .get(i)
                .is_some_and(|row| Some(row.track.id.as_str()) == current)
            {
                c.pending = None;
                cx.notify();
            } else if start.elapsed() > Duration::from_secs(12) {
                c.pending = None;
                c.notice = Some("Не удалось запустить трек.");
                cx.notify();
            }
        }
        if (!c.saving && c.state != SearchState::Loading)
            || !matches!(self.connection, Connection::Ready)
        {
            return;
        }
        let Some(browser) = self.browser.as_ref() else {
            return;
        };
        let ok = if let Some(start) = c.started {
            start.elapsed() < Duration::from_secs(50)
                && browser.read_library(c.serial, c.saving).is_ok()
        } else {
            c.started = Some(Instant::now());
            browser
                .library(c.serial, c.section.source(), &c.album.track.id)
                .is_ok()
        };
        if !ok {
            c.fail();
            cx.notify();
        }
    }

    pub(super) fn receive_catalog(
        &mut self,
        serial: u32,
        saving: bool,
        result: Option<SearchResponse>,
        cx: &mut Context<Self>,
    ) {
        let c = &mut self.catalog;
        if c.serial != serial || c.saving != saving || (!saving && c.state != SearchState::Loading)
        {
            return;
        }
        match result {
            Some(data) if data.state == SearchState::Loading => return,
            Some(data) if data.state == SearchState::Ready && saving && data.tracks.len() == 1 => {
                let created = c.section == Section::Create;
                c.saving = false;
                c.album = data.tracks[0].clone();
                self.load_catalog(Section::Album, cx);
                self.catalog.notice = Some(if created {
                    "Плейлист создан в VK"
                } else {
                    "Треки добавлены в плейлист"
                });
            }
            Some(data) if !saving => {
                c.started = None;
                c.state = data.state;
                c.tracks = data.tracks;
                if let Some(album) = data.album {
                    c.album = album;
                }
                if data.partial {
                    c.notice = Some(if c.section == Section::Artists {
                        "VK вернул только часть подписок. Нажми «Обновить», чтобы попробовать ещё раз."
                    } else if c.section == Section::Albums {
                        "VK вернул только часть альбомов."
                    } else if c.section == Section::Lists {
                        "VK вернул только часть плейлистов."
                    } else {
                        "Загружена часть списка. Нажми «Обновить», чтобы попробовать ещё раз."
                    });
                }
                if !c.selected.is_empty() {
                    let ids = c
                        .tracks
                        .iter()
                        .map(|r| &r.track.id)
                        .collect::<std::collections::HashSet<_>>();
                    c.selected.retain(|id| ids.contains(id));
                }
                c.refilter(cx);
            }
            _ => c.fail(),
        }
        cx.notify();
    }

    pub(super) fn catalog_action(
        &mut self,
        action: CatalogAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use CatalogAction::*;
        use Section::*;
        if self.catalog.saving {
            return;
        }
        let section = self.catalog.section;
        match action {
            Show(next) => {
                self.catalog.filter.update(cx, |f, cx| {
                    f.set_placeholder(if next == Artists {
                        "Фильтр по имени исполнителя"
                    } else {
                        "Фильтр по названию или исполнителю"
                    });
                    f.clear(window, cx);
                });
                if next == Create {
                    for entity in [&self.catalog.name, &self.catalog.description] {
                        entity.update(cx, |f, cx| f.clear(window, cx));
                    }
                    window.focus(&self.catalog.name.read(cx).focus.clone(), cx);
                } else {
                    window.focus(&self.focus, cx);
                }
                self.load_catalog(next, cx);
            }
            Refresh => self.load_catalog(section, cx),
            Clear => {
                self.catalog.filter.update(cx, |f, cx| f.clear(window, cx));
                window.focus(&self.catalog.filter.read(cx).focus.clone(), cx);
            }
            Back => {
                let back = if !self.catalog.filter.read(cx).text.is_empty() {
                    Clear
                } else if section == Add {
                    Show(Album)
                } else if matches!(section, Album | AlbumMine) && self.catalog.album.is_album {
                    Show(Albums)
                } else if section == Albums || matches!(section, Album | Create) {
                    Show(Lists)
                } else {
                    return;
                };
                self.catalog_action(back, window, cx);
            }
            Save => {
                let c = &mut self.catalog;
                if !c.can_save(cx) {
                    return;
                }
                let Some(browser) = self.browser.as_ref() else {
                    return;
                };
                let key = if section == Add {
                    &c.album.track.id
                } else {
                    ""
                };
                c.saving = true;
                c.started = Some(Instant::now());
                c.notice = None;
                c.filter.update(cx, |f, cx| f.clear(window, cx));
                if browser
                    .save_playlist(
                        c.serial,
                        key,
                        &c.name.read(cx).text,
                        &c.description.read(cx).text,
                        &c.selected,
                    )
                    .is_err()
                {
                    c.fail();
                }
            }
            Play => {
                if let Some(index) = self.catalog.visible.first().copied() {
                    self.choose_song(self.catalog.serial, index, window, cx);
                }
            }
        }
        cx.notify();
    }

    fn choose_song(
        &mut self,
        serial: u32,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let c = &mut self.catalog;
        if c.serial != serial || c.saving || c.state != SearchState::Ready {
            return;
        }
        let Some(row) = c.tracks.get(index) else {
            return;
        };
        let id = &row.track.id;
        if c.section == Section::Artists {
            let Some(artist) = id.strip_prefix("artist:") else {
                return;
            };
            let artist = artist.to_owned();
            let id = id.clone();
            let title = row.track.title.clone();
            self.open_track_link(&id, Some(&artist), &title, window, cx);
        } else if c.section.directory() {
            c.album = row.clone();
            self.catalog_action(CatalogAction::Show(Section::Album), window, cx);
        } else if c.section.picking() {
            if let Some(i) = c.selected.iter().position(|v| v == id) {
                c.selected.remove(i);
            } else {
                c.selected.push(id.clone());
            }
        } else if self
            .playback
            .track
            .as_ref()
            .and_then(|track| track.id.as_ref())
            == Some(id)
        {
            c.pending = None;
            self.send_control(Control::Toggle);
        } else if self
            .browser
            .as_ref()
            .is_some_and(|b| b.play_library(serial, index, id).is_ok())
        {
            c.pending = Some((index, Instant::now()));
            c.notice = None;
        } else {
            c.notice = Some("Не удалось запустить трек.");
        }
        cx.notify();
    }

    fn catalog_row(
        &mut self,
        visible: usize,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let c = &mut self.catalog;
        let serial = c.serial;
        let index = *c.visible.get(visible)?;
        let row = c.tracks.get_mut(index)?;
        let artist_id = row.is_artist.then(|| row.track.id.clone());
        request_art(row, self.generation, cx, move |player| {
            if player.catalog.serial != serial {
                return None;
            }
            if let Some(id) = artist_id {
                // Removing a subscription can shift rows while thumbnails are loading.
                return player.catalog.tracks.iter_mut().find(|r| r.track.id == id);
            }
            player.catalog.tracks.get_mut(index)
        });
        let (active, icon) = if c.section.directory() || c.section == Section::Artists {
            (false, "\u{e76c}")
        } else if c.section.picking() {
            let selected = c.selected.contains(&row.track.id);
            (selected, if selected { "\u{e73e}" } else { "\u{e710}" })
        } else {
            let playing = self
                .playback
                .track
                .as_ref()
                .and_then(|track| track.id.as_ref())
                == Some(&row.track.id);
            (
                playing,
                if c.pending.is_some_and(|p| p.0 == index) {
                    "\u{e895}"
                } else if playing && self.playback.playing {
                    "\u{e769}"
                } else {
                    "\u{e768}"
                },
            )
        };
        let line = track_line(index, row, active, icon, c.section.playable(), cx);
        let line = if c.section.picking() {
            line
        } else {
            self.edits.decorate(line, "library", serial, index, row, cx)
        };
        Some(line.on_click(
            cx.listener(move |player, _, window, cx| player.choose_song(serial, index, window, cx)),
        ))
    }

    pub(super) fn catalog_content(&self, window: &Window, cx: &Context<Self>) -> Div {
        let colors = crate::theme::palette(cx);
        use CatalogAction::*;
        use Section::*;
        let c = &self.catalog;
        let section = c.section;
        let ctl = |id, label, action, selected| {
            button(id, label, Action::Catalog(action), selected, cx)
                .h(px(36.))
                .when(window.viewport_size().width < px(900.), |b| b.px(px(7.)))
                .justify_center()
                .text_size(px(13.))
        };
        let input = |field: &Entity<SearchInput>| {
            div()
                .flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .h(px(40.))
                .bg(rgb(colors.panel))
                .border_1()
                .border_color(rgb(if field.read(cx).focus.is_focused(window) {
                    colors.mark
                } else {
                    colors.stroke
                }))
                .rounded(px(10.))
                .px(px(12.))
                .child(field.clone())
        };
        let row = || div().flex().items_center().flex_none().gap(px(7.));
        let title = |label: String| {
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(px(18.))
                .text_ellipsis()
                .font_weight(FontWeight::SEMIBOLD)
                .child(label)
        };
        let mut body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .px(px(26.))
            .pb(px(12.))
            .gap(px(12.));
        if c.saving {
            return body
                .items_center()
                .justify_center()
                .child("Сохраняем плейлист в VK…");
        }
        if section.picking() {
            let creating = section == Create;
            body = body.child(
                row()
                    .child(title(if creating {
                        "Новый плейлист".to_string()
                    } else {
                        format!("Добавить в «{}»", c.album.track.title)
                    }))
                    .child(ctl(
                        "cancel-draft",
                        "Отмена",
                        Show(if creating { Lists } else { Album }),
                        false,
                    ))
                    .child(
                        ctl(
                            "save-draft",
                            if creating {
                                "Создать"
                            } else {
                                "Добавить"
                            },
                            Save,
                            true,
                        )
                        .when(!c.can_save(cx), |el| el.opacity(0.42).cursor_default()),
                    ),
            );
            if creating {
                body = body.child(row().child(input(&c.name)).child(input(&c.description)));
            }
        } else if matches!(section, Album | AlbumMine) {
            body = body.child(
                row()
                    .child(if c.album.is_album {
                        ctl("album-back", "← Альбомы", Show(Albums), false)
                    } else {
                        ctl("album-back", "← Плейлисты", Show(Lists), false)
                    })
                    .child(title(c.album.track.title.clone()))
                    .when(c.album.my_tracks, |r| {
                        r.child(ctl(
                            "full-release",
                            "Весь альбом",
                            Show(Album),
                            section == Album,
                        ))
                        .child(ctl(
                            "my-release",
                            "Мои треки",
                            Show(AlbumMine),
                            section == AlbumMine,
                        ))
                    })
                    .when(c.album.editable, |r| {
                        r.child(ctl("add-tracks", "+  Треки", Show(Add), true))
                    }),
            );
        } else {
            body = body.child(
                row()
                    .child(ctl("mine", "Мои треки", Show(Mine), section == Mine))
                    .child(ctl("lists", "Плейлисты", Show(Lists), section.directory()))
                    .child(ctl(
                        "followed-artists",
                        "Исполнители",
                        Show(Artists),
                        section == Artists,
                    ))
                    .child(ctl("general", "Для вас", Show(General), section == General))
                    .child(ctl("explore", "Обзор", Show(Explore), section == Explore))
                    .child(div().flex_1())
                    .when(section == Lists || section == Mine, |r| {
                        r.child(ctl("new-list", "+  Плейлист", Show(Create), true))
                    }),
            );
        }
        if section.directory() {
            body = body.child(
                row()
                    .child(ctl(
                        "own-lists",
                        "Плейлисты и подписки",
                        Show(Lists),
                        section == Lists,
                    ))
                    .child(ctl(
                        "own-albums",
                        "Альбомы",
                        Show(Albums),
                        section == Albums,
                    )),
            );
        }
        if let Some(message) = c.notice {
            body = body.child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(colors.mark))
                    .child(message),
            );
        }
        if c.state != SearchState::Ready {
            let message = match c.state {
                SearchState::Login => "Войди в VK, чтобы открыть свою музыку",
                SearchState::Failed if section == Artists => "Не удалось загрузить подписки",
                SearchState::Failed => "Не удалось загрузить медиатеку",
                _ if section == Artists => "Загружаем подписки…",
                _ => "Загружаем музыку…",
            };
            return body.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(14.))
                    .child(div().text_color(rgb(colors.muted)).child(message))
                    .when(c.state == SearchState::Login, |r| {
                        r.child(button(
                            "catalog-login",
                            "Войти в VK",
                            Action::Show(Page::Vk),
                            true,
                            cx,
                        ))
                    })
                    .when(c.state == SearchState::Failed, |r| {
                        r.child(ctl("retry-list", "Обновить", Refresh, true))
                    }),
            );
        }
        let count = c.visible.len();
        let label = if section.picking() {
            format!("Выбрано  {}", c.selected.len())
        } else if section == Albums {
            format!("Альбомы  {count}")
        } else if section == Lists {
            format!("Плейлисты  {count}")
        } else if section == Artists {
            format!("Подписки  {count}")
        } else {
            format!("Треки  {count}")
        };
        body = body.child(
            row()
                .gap(px(12.))
                .child(
                    input(&c.filter).when(!c.filter.read(cx).text.is_empty(), |r| {
                        r.child(ctl("clear-filter", "×", Clear, false).text_size(px(19.)))
                    }),
                )
                .child(
                    div()
                        .text_color(rgb(colors.muted))
                        .text_size(px(13.))
                        .child(label),
                )
                .when(
                    matches!(section, Album | AlbumMine) && c.album.is_album,
                    |r| {
                        r.child(self.edits.decorate(
                            row().id("album-action"),
                            "album",
                            c.serial,
                            0,
                            &c.album,
                            cx,
                        ))
                    },
                )
                .when(section.playable() && count > 0, |r| {
                    r.child(ctl("start-list", "Слушать", Play, true))
                }),
        );
        if count == 0 {
            let empty = if !c.filter.read(cx).text.is_empty() {
                "Ничего не найдено"
            } else if section == Albums {
                "В твоей музыке пока нет альбомов"
            } else if section == Lists {
                "Пока нет плейлистов. Создай первый кнопкой «+ Плейлист»."
            } else if section == Artists {
                "Здесь появятся исполнители, на которых ты подпишешься в VK"
            } else if section == AlbumMine {
                "В моей музыке нет треков из этого альбома"
            } else if section == Album && c.album.is_album {
                "В этом альбоме пока нет доступных треков"
            } else if section == Album {
                "В этом плейлисте пока нет треков"
            } else if matches!(section, General | Explore) {
                "В этом разделе VK пока нет треков"
            } else {
                "В твоей музыке пока нет треков"
            };
            return body.child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(colors.muted))
                    .child(empty),
            );
        }
        body.child(
            gpui::uniform_list(
                "catalog-tracks",
                count,
                cx.processor(|player, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|index| player.catalog_row(index, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&c.scroll)
            .flex_1()
            .min_h(px(0.))
            .w_full(),
        )
    }
}
