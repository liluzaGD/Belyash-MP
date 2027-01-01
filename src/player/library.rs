use super::search::{request_art, track_line};
use super::*;
use crate::playback::{SearchResponse, SearchState, SearchTrack};
use crate::search_input::SearchInput;
use gpui::Entity;

mod upload;
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Section {
    Mine,
    Artists,
    Lists,
    Albums,
    Album,
    Create,
    Add,
    General,
    Explore,
}

impl Section {
    fn icon(self) -> Icon {
        match self {
            Self::Albums => Icon::Album,
            Self::Artists => Icon::Artist,
            Self::Lists => Icon::Queue,
            _ => Icon::Music,
        }
    }

    fn source(self) -> &'static str {
        match self {
            Self::Mine | Self::Create | Self::Add => "mine",
            Self::Artists => "artists",
            Self::Lists => "lists",
            Self::Albums => "albums",
            Self::Album => "album",
            Self::General => "general",
            Self::Explore => "explore",
        }
    }

    pub(super) fn picking(self) -> bool {
        matches!(self, Self::Create | Self::Add)
    }

    fn directory(self) -> bool {
        matches!(self, Self::Lists | Self::Albums)
    }

    fn count_label(self, count: usize) -> String {
        let forms = match self {
            Self::Albums => ["альбом", "альбома", "альбомов"],
            Self::Lists => ["плейлист", "плейлиста", "плейлистов"],
            Self::Artists => ["подписка", "подписки", "подписок"],
            _ => ["трек", "трека", "треков"],
        };
        let form = match (count % 100, count % 10) {
            (11..=14, _) => 2,
            (_, 1) => 0,
            (_, 2..=4) => 1,
            _ => 2,
        };
        format!("{count} {}", forms[form])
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
    ChooseAudio,
    SendAudio,
    CancelAudio,
}

pub(super) struct Catalog {
    pub(super) section: Section,
    pub(super) upload: upload::Upload,
    state: SearchState,
    pub(super) serial: u32,
    pub(super) album: SearchTrack,
    pub(super) tracks: Vec<SearchTrack>,
    visible: Vec<usize>,
    scroll: motion::ListScroll,
    filter: Entity<SearchInput>,
    name: Entity<SearchInput>,
    description: Entity<SearchInput>,
    selected: Vec<String>,
    saving: bool,
    partial: bool,
    notice: Option<&'static str>,
    dirty: bool,
}

impl Catalog {
    pub(super) fn new(cx: &mut Context<Player>) -> Self {
        let filter = cx.new(|cx| SearchInput::with_placeholder("Фильтр по трекам", cx));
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
            upload: upload::Upload::new(cx),
            state: SearchState::Idle,
            serial: 0,
            album: SearchTrack::default(),
            tracks: Vec::new(),
            visible: Vec::new(),
            scroll: Default::default(),
            filter,
            name,
            description,
            selected: Vec::new(),
            saving: false,
            partial: false,
            notice: None,
            dirty: false,
        }
    }

    pub(super) fn focus_filter(&self, window: &mut Window, cx: &mut App) -> bool {
        if self.saving
            || self.state != SearchState::Ready
            || (self.section == Section::Mine && self.upload.visible())
        {
            return false;
        }
        window.focus(&self.filter.read(cx).focus.clone(), cx);
        true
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

    pub(super) fn open_catalog(&mut self, cx: &mut Context<Self>) {
        let c = &self.catalog;
        if c.dirty || matches!(c.state, SearchState::Idle | SearchState::Failed) {
            self.load_catalog(c.section, cx);
        }
    }

    pub(super) fn catalog_changed(&mut self, cx: &mut Context<Self>) {
        if matches!(self.catalog.section, Section::Mine | Section::Albums)
            || self.catalog.section.picking()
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
            c.refilter(cx);
            cx.notify();
            return;
        }
        c.section = section;
        c.dirty = false;
        c.serial = c.serial.wrapping_add(1);
        c.notice = None;
        c.tracks.clear();
        c.visible.clear();
        c.state = SearchState::Loading;
        if let Some(native) = &self.native {
            let serial = c.serial;
            let kind = c.section.source();
            let album = c.album.clone();
            native.request(
                cx,
                move |p| p.catalog.serial == serial,
                move |api| api.library(kind, &album),
                move |p, result, cx| {
                    p.receive_catalog(serial, false, result, cx);
                },
            );
        }
        cx.notify();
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
                c.state = data.state;
                c.partial = data.partial;
                c.tracks = data.tracks;
                if c.section == Section::Mine
                    && let Some(native) = &mut self.native
                {
                    native.deck.versions.set_library(&c.tracks);
                    native.deck.refresh_rows(&c.tracks);
                }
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
            ChooseAudio => self.choose_audio(window, cx),
            SendAudio => self.send_audio(window, cx),
            CancelAudio => self.cancel_audio(window, cx),
            Show(next) => {
                self.catalog.filter.update(cx, |f, cx| {
                    f.set_placeholder(if next == Artists {
                        "Фильтр по исполнителям"
                    } else if next == Lists {
                        "Фильтр по плейлистам"
                    } else if next == Albums {
                        "Фильтр по альбомам"
                    } else {
                        "Фильтр по трекам"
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
                if section == Mine && self.catalog.upload.visible() {
                    self.cancel_audio(window, cx);
                    return;
                }
                let back = if !self.catalog.filter.read(cx).text.is_empty() {
                    Clear
                } else if section == Add {
                    Show(Album)
                } else if section == Album && self.catalog.album.is_album {
                    Show(Albums)
                } else if matches!(section, Album | Create) {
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
                c.saving = true;
                c.notice = None;
                c.filter.update(cx, |f, cx| f.clear(window, cx));
                if let Some(native) = &self.native {
                    let serial = c.serial;
                    let album = (section == Add).then(|| c.album.clone());
                    let name = c.name.read(cx).text.trim().to_owned();
                    let description = c.description.read(cx).text.clone();
                    let ids = c.selected.clone();
                    native.request(
                        cx,
                        move |p| p.catalog.serial == serial,
                        move |api| api.save_playlist(album, name, description, ids),
                        move |p, result, cx| p.receive_catalog(serial, true, result, cx),
                    );
                }
            }
            Play => {
                if let Some(index) = self
                    .catalog
                    .visible
                    .iter()
                    .copied()
                    .find(|&i| !self.catalog.tracks[i].missing_stream())
                    .or_else(|| self.catalog.visible.first().copied())
                {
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
            self.send_control(Control::Toggle);
        } else if let Some(native) = &mut self.native {
            let title = match c.section {
                Section::Album => c.album.track.title.as_str(),
                Section::Explore => "Обзор",
                Section::General => "Для вас",
                _ => "Мои треки",
            };
            native.deck.start(&c.tracks, index, title, c.partial);
        }
        cx.notify();
    }

    fn catalog_row(&mut self, visible: usize, cx: &mut Context<Self>) -> Option<Animated> {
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
            (false, Icon::Open)
        } else if c.section.picking() {
            let selected = c.selected.contains(&row.track.id);
            (selected, if selected { Icon::Saved } else { Icon::Add })
        } else {
            let playing = self
                .playback
                .track
                .as_ref()
                .and_then(|track| track.id.as_ref())
                == Some(&row.track.id);
            (playing, Icon::playback(playing && self.playback.playing))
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
        };
        let input = |field: &Entity<SearchInput>| {
            input_frame(colors, &field.read(cx).focus, window, false)
                .flex_1()
                .when(field == &c.filter, |frame| {
                    frame.child(Icon::Search.render(20., colors.muted))
                })
                .child(field.clone())
        };
        let row = || div().flex().items_center().flex_none().gap(px(7.));
        let title = |label: String| {
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(type_size::LEAD)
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
        if section == Mine && c.upload.visible() {
            return body.child(c.upload.panel(window, cx));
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
        } else if section == Album {
            body = body.child(
                row()
                    .child(
                        button(
                            "album-back",
                            if c.album.is_album {
                                "Альбомы"
                            } else {
                                "Плейлисты"
                            },
                            Action::Catalog(Show(if c.album.is_album { Albums } else { Lists })),
                            false,
                            cx,
                        )
                        .h(px(36.)),
                    )
                    .child(title(c.album.track.title.clone()))
                    .when(c.album.is_album && c.state == SearchState::Ready, |r| {
                        r.child(self.edits.decorate(
                            row().id("album-action").animated(),
                            "album",
                            c.serial,
                            0,
                            &c.album,
                            cx,
                        ))
                    })
                    .when(c.album.editable, |r| {
                        r.child(ctl("add-tracks", "Треки", Show(Add), true))
                    }),
            );
        } else if !matches!(section, General | Explore) {
            body = body.child(
                row().gap(px(8.)).children(
                    [
                        ("mine", "Мои треки", Mine),
                        ("lists", "Плейлисты", Lists),
                        ("own-albums", "Альбомы", Albums),
                        ("followed-artists", "Исполнители", Artists),
                    ]
                    .into_iter()
                    .map(|(id, label, tab)| {
                        pill(
                            id,
                            label,
                            tab.icon(),
                            Action::Catalog(Show(tab)),
                            section == tab,
                            cx,
                        )
                    }),
                ),
            );
        }
        if let Some(message) = c.notice {
            body = body.child(
                div()
                    .text_size(type_size::META)
                    .text_color(rgb(colors.mark))
                    .child(message),
            );
        }
        if c.state != SearchState::Ready {
            let message = match c.state {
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
                    .child(if c.state == SearchState::Failed {
                        Icon::Warning.render(32., colors.danger)
                    } else {
                        Icon::Loading.render(32., colors.muted)
                    })
                    .child(div().text_color(rgb(colors.muted)).child(message))
                    .when(c.state == SearchState::Failed, |r| {
                        r.child(ctl("retry-list", "Обновить", Refresh, true))
                    }),
            );
        }
        let count = c.visible.len();
        let label = if section.picking() {
            format!("Выбрано  {}", c.selected.len())
        } else if count != c.tracks.len() {
            format!("{count} из {}", c.tracks.len())
        } else {
            section.count_label(count)
        };
        body = body.child(
            row()
                .gap(px(10.))
                .child(
                    input(&c.filter).when(!c.filter.read(cx).text.is_empty(), |r| {
                        r.child(
                            ctl("clear-filter", "", Clear, false)
                                .size(px(30.))
                                .px(px(0.))
                                .tooltip(|_, cx| {
                                    cx.new(|_| transport::ControlHint("Очистить фильтр")).into()
                                }),
                        )
                    }),
                )
                .child(
                    div()
                        .text_color(rgb(colors.muted))
                        .text_size(type_size::META)
                        .child(label),
                )
                .when(section.playable() && count > 0, |r| {
                    r.child(
                        ctl("start-list", "Слушать", Play, true)
                            .h(px(42.))
                            .px(px(18.)),
                    )
                }),
        );
        if count == 0 {
            let empty = if !c.filter.read(cx).text.is_empty() {
                "Ничего не найдено"
            } else if section == Albums {
                "В твоей музыке пока нет альбомов"
            } else if section == Lists {
                "Пока нет плейлистов. Нажми «Плейлист», чтобы создать первый."
            } else if section == Artists {
                "Здесь появятся исполнители, на которых ты подпишешься в VK"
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
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(12.))
                    .text_color(rgb(colors.muted))
                    .child(
                        if !c.filter.read(cx).text.is_empty() {
                            Icon::Search
                        } else {
                            section.icon()
                        }
                        .render(32., colors.muted),
                    )
                    .child(div().text_center().child(empty))
                    .when(!c.filter.read(cx).text.is_empty(), |v| {
                        v.child(ctl("reset-filter", "Сбросить фильтр", Clear, false))
                    })
                    .when(
                        c.filter.read(cx).text.is_empty()
                            && matches!(section, Artists | Albums | Mine),
                        |v| {
                            v.child(button(
                                "find-music",
                                "Перейти к поиску",
                                Action::Show(Page::Search),
                                false,
                                cx,
                            ))
                        },
                    ),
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
            .smooth_scroll(&c.scroll)
            .flex_1()
            .min_h(px(0.))
            .w_full(),
        )
        .child(c.scroll.bar())
    }
}

#[test]
fn library_counts_use_the_right_noun_form() {
    assert_eq!(Section::Artists.count_label(1), "1 подписка");
    assert_eq!(Section::Albums.count_label(23), "23 альбома");
    assert_eq!(Section::Lists.count_label(112), "112 плейлистов");
    assert_eq!(Section::General.count_label(0), "0 треков");
}
