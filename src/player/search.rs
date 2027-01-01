use super::*;
use crate::{
    playback::{SearchResponse, SearchState, SearchTrack},
    search_input::SearchInput,
};
use gpui::Entity;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum SearchKind {
    Tracks,
    Albums,
    Playlists,
    Artists,
}

impl SearchKind {
    fn key(self) -> &'static str {
        match self {
            Self::Tracks => "tracks",
            Self::Albums => "albums",
            Self::Playlists => "playlists",
            Self::Artists => "artists",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Tracks => "Треки",
            Self::Albums => "Альбомы",
            Self::Playlists => "Плейлисты",
            Self::Artists => "Исполнители",
        }
    }
}

enum Destination {
    Row(usize),
    Link {
        track_id: String,
        artist_id: Option<String>,
        header: Box<SearchTrack>,
    },
}

struct ParentResults {
    serial: u32,
    destination: Destination,
    page: Page,
    state: SearchState,
    partial: bool,
    rows: Vec<SearchTrack>,
    scroll: motion::ListScroll,
    alternate: Vec<SearchTrack>,
    alternate_scroll: motion::ListScroll,
    artist_albums: bool,
    artist_songs_failed: bool,
    focus_row: Option<usize>,
    missing: bool,
}

impl ParentResults {
    fn item(&self) -> &SearchTrack {
        match &self.destination {
            Destination::Row(index) => &self.rows[*index],
            Destination::Link { header, .. } => header,
        }
    }
}

pub(super) struct Search {
    pub(super) input: Entity<SearchInput>,
    pub(super) serial: u32,
    sequence: u32,
    kind: SearchKind,
    page: u32,
    more: bool,
    partial: bool,
    parents: Vec<ParentResults>,
    focus_row: Option<usize>,
    missing: bool,
    artist_albums: bool,
    artist_songs_failed: bool,
    pub(super) alternate: Vec<SearchTrack>,
    alternate_scroll: motion::ListScroll,
    query: String,
    pub(super) tracks: Vec<SearchTrack>,
    state: SearchState,
    scroll: motion::ListScroll,
    requested: bool,
}

impl Search {
    pub(super) fn header(&self) -> Option<&SearchTrack> {
        self.parents.last().map(ParentResults::item)
    }

    pub(super) fn new(cx: &mut Context<Player>) -> Self {
        let input = cx.new(SearchInput::new);
        cx.observe(&input, |player, input, cx| {
            if input.read(cx).text.is_empty() && player.search.state != SearchState::Idle {
                player.search.reset();
            }
            cx.notify();
        })
        .detach();
        Self {
            input,
            serial: 0,
            sequence: 0,
            kind: SearchKind::Tracks,
            page: 0,
            more: false,
            partial: false,
            parents: Vec::new(),
            focus_row: None,
            missing: false,
            artist_albums: false,
            artist_songs_failed: false,
            alternate: Vec::new(),
            alternate_scroll: Default::default(),
            query: String::new(),
            tracks: Vec::new(),
            state: SearchState::Idle,
            scroll: Default::default(),
            requested: false,
        }
    }

    pub(super) fn reset(&mut self) {
        self.new_serial();
        self.parents.clear();
        self.artist_albums = false;
        self.artist_songs_failed = false;
        self.alternate.clear();
        self.alternate_scroll = Default::default();
        self.focus_row = None;
        self.missing = false;
        self.page = 0;
        self.more = false;
        self.partial = false;
        self.query.clear();
        self.tracks.clear();
        self.state = SearchState::Idle;
        self.requested = false;
        self.scroll = Default::default();
    }

    fn new_serial(&mut self) {
        self.sequence = self.sequence.wrapping_add(1);
        self.serial = self.sequence;
    }

    pub(super) fn in_collection(&self) -> bool {
        !self.parents.is_empty()
    }

    pub(super) fn on_artist(&self) -> bool {
        self.parents.last().is_some_and(|p| p.item().is_artist)
    }

    pub(super) fn comes_from_library(&self) -> bool {
        self.parents.iter().any(|p| p.page == Page::Library)
    }

    fn push(&mut self, destination: Destination, page: Page) {
        self.parents.push(ParentResults {
            destination,
            page,
            serial: self.serial,
            state: self.state,
            partial: std::mem::take(&mut self.partial),
            rows: std::mem::take(&mut self.tracks),
            scroll: std::mem::take(&mut self.scroll),
            alternate: std::mem::take(&mut self.alternate),
            alternate_scroll: std::mem::take(&mut self.alternate_scroll),
            artist_albums: std::mem::take(&mut self.artist_albums),
            artist_songs_failed: std::mem::take(&mut self.artist_songs_failed),
            focus_row: self.focus_row.take(),
            missing: std::mem::take(&mut self.missing),
        });
        self.new_serial();
        self.state = SearchState::Loading;
        self.requested = false;
    }

    fn pop(&mut self) -> Option<Page> {
        let parent = self.parents.pop()?;
        self.tracks = parent.rows;
        self.scroll = parent.scroll;
        self.serial = parent.serial;
        self.state = parent.state;
        // An HTTP response can arrive while a different detail page is open.
        // Restart the pending query on return if the result was discarded.
        self.requested = false;
        self.partial = parent.partial;
        self.alternate = parent.alternate;
        self.alternate_scroll = parent.alternate_scroll;
        self.artist_albums = parent.artist_albums;
        self.artist_songs_failed = parent.artist_songs_failed;
        self.focus_row = parent.focus_row;
        self.missing = parent.missing;
        Some(parent.page)
    }

    pub(super) fn return_to_results(&mut self) {
        while self.pop().is_some() {}
    }

    pub(super) fn leave_queue_links(&mut self) {
        while let Some(page) = self.pop() {
            if page == Page::NowPlaying {
                break;
            }
        }
    }

    pub(super) fn leave_links(&mut self) {
        if let Some(depth) = self
            .parents
            .iter()
            .position(|p| matches!(p.destination, Destination::Link { .. }))
        {
            while self.parents.len() > depth {
                self.pop();
            }
        }
    }

    pub(super) fn all_rows(&mut self) -> impl Iterator<Item = &mut SearchTrack> {
        self.tracks.iter_mut().chain(&mut self.alternate).chain(
            self.parents
                .iter_mut()
                .flat_map(|p| p.rows.iter_mut().chain(&mut p.alternate)),
        )
    }

    fn collections(&self) -> bool {
        (!self.in_collection() && self.kind != SearchKind::Tracks)
            || (self.on_artist() && self.artist_albums)
    }

    // A follow can finish after the user has already gone back to the results.
    // Apply the confirmed state to the matching collection in either view.
    pub(super) fn update_collection(&mut self, item: SearchTrack) {
        for parent in &mut self.parents {
            if let Destination::Link { header, .. } = &mut parent.destination
                && header.track.id == item.track.id
            {
                header.followable = item.followable;
                header.followed = item.followed;
                header.removable = item.removable;
            }
        }
        for row in self
            .all_rows()
            .filter(|row| row.save.is_none() && row.track.id == item.track.id)
        {
            row.followable = item.followable;
            row.followed = item.followed;
            row.removable = item.removable;
        }
    }
}

impl Player {
    pub(super) fn change_search_kind(
        &mut self,
        kind: SearchKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search.kind != kind {
            self.search.kind = kind;
            self.search.state = SearchState::Idle;
            self.submit_search(cx);
        }
        window.focus(&self.search.input.read(cx).focus.clone(), cx);
        cx.notify();
    }

    pub(super) fn search_page(&mut self, page: u32, cx: &mut Context<Self>) {
        if self.search.in_collection() || self.search.query.is_empty() {
            return;
        }
        self.edits.cancel();
        let query = self.search.query.clone();
        self.search.reset();
        self.search.query = query;
        self.search.page = page;
        self.search.state = SearchState::Loading;
        self.request_search(cx);
        cx.notify();
    }

    pub(super) fn artist_albums(&mut self, albums: bool, cx: &mut Context<Self>) {
        let search = &mut self.search;
        if !search.on_artist()
            || search.state != SearchState::Ready
            || search.artist_albums == albums
        {
            return;
        }
        self.edits.cancel();
        search.artist_albums = albums;
        std::mem::swap(&mut search.tracks, &mut search.alternate);
        std::mem::swap(&mut search.scroll, &mut search.alternate_scroll);
        cx.notify();
    }

    pub(super) fn search_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edits.cancel();
        let search = &mut self.search;
        let Some(page) = search.pop() else {
            return;
        };
        self.page = page;
        if page != Page::Search || search.in_collection() {
            window.focus(&self.focus, cx);
        } else {
            window.focus(&search.input.read(cx).focus.clone(), cx);
        }
        if page == Page::Library {
            self.open_catalog(cx);
        } else if page == Page::Search {
            self.request_search(cx);
        }
        cx.notify();
    }

    pub(super) fn open_track_link(
        &mut self,
        id: &str,
        artist_id: Option<&str>,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.lyrics.close();
        if self.page == Page::Search
            && artist_id.is_none()
            && self
                .search
                .parents
                .last()
                .is_some_and(|parent| parent.item().is_album)
            && let Some(index) = self
                .search
                .tracks
                .iter()
                .position(|row| row.track.id == id || row.library_id.as_deref() == Some(id))
        {
            self.search.focus_row = Some(index);
            self.search.scroll.center(index, Some((window, cx)));
            cx.notify();
            return;
        }
        if self.page == Page::Search
            && self.search.on_artist()
            && artist_id.is_some_and(|artist| {
                self.search
                    .parents
                    .last()
                    .is_some_and(|p| p.item().track.id.strip_prefix("artist:") == Some(artist))
            })
        {
            self.artist_albums(false, cx);
            return;
        }
        self.edits.cancel();
        self.remove_confirmation = None;
        let header = SearchTrack {
            is_artist: artist_id.is_some(),
            track: crate::playback::QueueTrack {
                title: name.to_owned(),
                ..Default::default()
            },
            ..Default::default()
        };
        self.search.push(
            Destination::Link {
                track_id: id.to_owned(),
                artist_id: artist_id.map(str::to_owned),
                header: Box::new(header),
            },
            self.page,
        );
        self.page = Page::Search;
        window.focus(&self.focus, cx);
        self.request_search(cx);
        cx.notify();
    }

    fn select_result(
        &mut self,
        serial: u32,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if serial != self.search.serial || self.search.tracks.get(index).is_none() {
            return;
        }
        if !self.search.collections() {
            self.play_result(serial, index, cx);
            return;
        }
        self.edits.cancel();
        self.search.push(Destination::Row(index), self.page);
        window.focus(&self.focus, cx);
        self.request_search(cx);
        cx.notify();
    }

    pub(super) fn submit_search(&mut self, cx: &mut Context<Self>) {
        self.edits.cancel();
        let query = self.search.input.read(cx).text.trim().to_owned();
        if self.search.state == SearchState::Loading && self.search.query == query {
            return;
        }
        self.search.reset();
        if query.is_empty() {
            return;
        }
        self.search.query = query;
        self.search.state = SearchState::Loading;
        self.request_search(cx);
    }

    pub(super) fn request_search(&mut self, cx: &mut Context<Self>) {
        let search = &mut self.search;
        if search.state != SearchState::Loading || search.requested {
            return;
        }
        if let Some(native) = &self.native {
            search.requested = true;
            let serial = search.serial;
            let current = move |p: &Player| p.search.serial == serial;
            let finish = move |p: &mut Player, result, cx: &mut Context<Player>| {
                p.receive_search(serial, result, cx)
            };
            if let Some(parent) = search.parents.last() {
                let item = parent.item().clone();
                let link = match &parent.destination {
                    Destination::Link {
                        track_id,
                        artist_id,
                        ..
                    } => Some((track_id.clone(), artist_id.clone())),
                    Destination::Row(_) => None,
                };
                native.request(cx, current, move |api| api.detail(item, link), finish);
            } else {
                let query = search.query.clone();
                let kind = search.kind.key();
                let page = search.page;
                native.request(
                    cx,
                    current,
                    move |api| api.search(&query, kind, page),
                    finish,
                );
            }
        }
    }

    pub(super) fn receive_search(
        &mut self,
        serial: u32,
        result: Option<SearchResponse>,
        cx: &mut Context<Self>,
    ) {
        let search = &mut self.search;
        if search.serial != serial || search.state != SearchState::Loading {
            return;
        }
        if let Some(response) = result {
            if response.state == SearchState::Loading {
                return;
            }
            search.state = response.state;
            if !search.in_collection() {
                search.more = response.more;
            }
            search.partial = response.partial;
            search.missing = response.missing;
            if let Some(mut album) = response.album {
                if let Some(ParentResults {
                    destination: Destination::Link { header, .. },
                    ..
                }) = search.parents.last_mut()
                {
                    request_art(&mut album, self.generation, cx, move |player| {
                        let parents = &player.search.parents;
                        let pos = if player.search.serial == serial {
                            parents.len()
                        } else {
                            parents.iter().position(|p| p.serial == serial)?
                        }
                        .checked_sub(1)?;
                        if let Destination::Link { header, .. } =
                            &mut player.search.parents.get_mut(pos)?.destination
                        {
                            Some(header.as_mut())
                        } else {
                            None
                        }
                    });
                    **header = album.clone();
                }
                search.update_collection(album);
            }
            if search.on_artist() {
                search.artist_songs_failed = response.songs_failed;
                search.alternate = response.releases;
            }
            search.tracks = response.tracks;
            search.focus_row = response.focus.filter(|&i| i < search.tracks.len());
            if let Some(index) = search.focus_row {
                search.scroll.center(index, None);
            }
        } else {
            search.state = SearchState::Failed;
        }
        cx.notify();
    }

    pub(super) fn play_result(&mut self, serial: u32, index: usize, cx: &mut Context<Self>) {
        if serial != self.search.serial || self.search.collections() {
            return;
        }
        let Some(item) = self.search.tracks.get(index) else {
            return;
        };
        let id = &item.track.id;
        if !self.search.in_collection()
            && self.playback.track.as_ref().and_then(|t| t.id.as_ref()) == Some(id)
        {
            self.send_control(Control::Toggle);
        } else if let Some(native) = &mut self.native {
            let title =
                self.search.parents.last().map_or("Результаты поиска", |p| {
                    p.item().track.title.as_str()
                });
            native
                .deck
                .start(&self.search.tracks, index, title, self.search.partial);
        }
        cx.notify();
    }

    // Keep paging separate from the category tabs so both fit at the minimum window width.
    pub(super) fn search_pages(&self, cx: &Context<Self>) -> Option<Div> {
        let search = &self.search;
        if search.in_collection() || search.state != SearchState::Ready {
            return None;
        }
        let colors = palette(cx);
        let count = search.tracks.len();
        let start = search.page as usize * 50;
        let range = if search.page > 0 || search.more {
            format!("{}–{}", start + 1, start + count)
        } else {
            format!("Найдено {count}")
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .when(search.page > 0, |row| {
                    row.child(
                        button(
                            "prev-search",
                            "",
                            Action::SearchPage(search.page - 1),
                            false,
                            cx,
                        )
                        .size(px(40.))
                        .px(px(0.))
                        .child(Icon::Back.render(19., colors.secondary))
                        .tooltip(|_, cx| {
                            cx.new(|_| transport::ControlHint("Предыдущая страница"))
                                .into()
                        }),
                    )
                })
                .when(count > 0, |row| {
                    row.child(
                        div()
                            .text_size(type_size::META)
                            .text_color(rgb(colors.muted))
                            .child(range),
                    )
                })
                .when(search.more, |row| {
                    row.child(
                        button(
                            "next-search",
                            "Дальше",
                            Action::SearchPage(search.page + 1),
                            false,
                            cx,
                        )
                        .child(Icon::Forward.render(19., colors.secondary))
                        .tooltip(|_, cx| {
                            cx.new(|_| transport::ControlHint("Следующая страница"))
                                .into()
                        }),
                    )
                }),
        )
    }

    pub(super) fn search_content(&self, window: &Window, cx: &Context<Self>) -> Div {
        let colors = crate::theme::palette(cx);
        let search = &self.search;
        let field = search.input.read(cx);
        let focused = field.focus.is_focused(window);
        let count = search.tracks.len();
        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .px(px(27.))
            .pb(px(16.));
        let body = if let Some(parent) = search.parents.last() {
            let item = parent.item();
            body.child(
                button(
                    "search-back",
                    if matches!(parent.destination, Destination::Link { .. }) {
                        match parent.page {
                            Page::NowPlaying if self.queue.is_some() => "К очереди",
                            Page::NowPlaying => "К плееру",
                            Page::Library => "К медиатеке",
                            _ => "Назад",
                        }
                    } else if search.parents.len() > 1 {
                        "К исполнителю"
                    } else {
                        "К результатам"
                    },
                    Action::SearchBack,
                    false,
                    cx,
                )
                .self_start()
                .h(px(36.)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(14.))
                    .py(px(14.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(64.))
                            .rounded(px(if item.is_artist { 32. } else { 11. }))
                            .overflow_hidden()
                            .bg(rgb(colors.tint))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(rgb(colors.mark))
                            .when_some(item.image.clone(), |el, image| {
                                el.child(
                                    img(image)
                                        .size_full()
                                        .object_fit(ObjectFit::Cover)
                                        .rounded(px(if item.is_artist { 32. } else { 11. })),
                                )
                            })
                            .when(item.image.is_none(), |el| {
                                el.child(cover_icon(item).render(32., colors.mark))
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(
                                div()
                                    .text_size(type_size::SECTION)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_ellipsis()
                                    .child(item.track.title.clone()),
                            )
                            .child(links::byline(item, None, cx)),
                    )
                    .when(search.state == SearchState::Ready, |row| {
                        row.child(
                            self.edits.decorate(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .id("search-subscribe")
                                    .animated(),
                                "search_header",
                                search.serial,
                                0,
                                item,
                                cx,
                            ),
                        )
                        .when(count > 0 && !search.collections(), |row| {
                            row.child(
                                button("play-search", "Слушать", Action::PlaySearch, true, cx)
                                    .h(px(36.)),
                            )
                        })
                    }),
            )
            .when(
                item.is_artist && search.state == SearchState::Ready,
                |body| {
                    let albums = search.artist_albums;
                    let other = search.alternate.len();
                    let (popular, releases) = if albums {
                        (other, count)
                    } else {
                        (count, other)
                    };
                    body.child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(7.))
                            .pb(px(10.))
                            .child(
                                pill(
                                    "artist-popular",
                                    "Популярные треки",
                                    Icon::Music,
                                    Action::ArtistAlbums(false),
                                    !albums,
                                    cx,
                                )
                                .h(px(36.))
                                .child(format!("  {popular}")),
                            )
                            .child(
                                pill(
                                    "artist-albums",
                                    "Альбомы",
                                    Icon::Album,
                                    Action::ArtistAlbums(true),
                                    albums,
                                    cx,
                                )
                                .h(px(36.))
                                .child(format!("  {releases}")),
                            ),
                    )
                },
            )
            .when(
                search.partial && (!item.is_artist || search.artist_albums),
                |body| {
                    body.child(div().pb(px(8.)).text_color(rgb(colors.muted)).child(
                        if item.is_artist {
                            "VK вернул только часть альбомов."
                        } else {
                            "VK вернул только часть треков."
                        },
                    ))
                },
            )
        } else {
            body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .flex_none()
                    .child(
                        input_frame(colors, &field.focus, window, false)
                            .flex_1()
                            .h(px(48.))
                            .pr(px(6.))
                            .child(
                                Icon::Search
                                    .render(21., if focused { colors.mark } else { colors.muted }),
                            )
                            .child(search.input.clone())
                            .when(!field.text.is_empty(), |row| {
                                row.child(
                                    button("clear-search", "", Action::ClearSearch, false, cx)
                                        .size(px(36.))
                                        .px(px(0.))
                                        .tooltip(|_, cx| {
                                            cx.new(|_| transport::ControlHint("Очистить поиск"))
                                                .into()
                                        }),
                                )
                            }),
                    )
                    .child(
                        button("submit-search", "Найти", Action::Find, true, cx)
                            .h(px(48.))
                            .w(px(108.))
                            .justify_center()
                            .rounded(px(tokens::R_XS)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(7.))
                    .mt(px(14.))
                    .mb(px(10.))
                    .children(
                        [
                            SearchKind::Tracks,
                            SearchKind::Artists,
                            SearchKind::Albums,
                            SearchKind::Playlists,
                        ]
                        .into_iter()
                        .map(|kind| {
                            pill(
                                kind.key(),
                                kind.name(),
                                match kind {
                                    SearchKind::Tracks => Icon::Music,
                                    SearchKind::Artists => Icon::Artist,
                                    SearchKind::Albums => Icon::Album,
                                    SearchKind::Playlists => Icon::Queue,
                                },
                                Action::SearchKind(kind),
                                kind == search.kind,
                                cx,
                            )
                        }),
                    ),
            )
        };
        if search.state != SearchState::Ready || count == 0 {
            let (icon, title, subtitle) = match search.state {
                SearchState::Idle => (
                    Icon::Search,
                    "Поиск музыки",
                    match search.kind {
                        SearchKind::Tracks => {
                            "Введи название трека или имя исполнителя и нажми Enter."
                        }
                        SearchKind::Albums => {
                            "Введи название альбома или имя исполнителя и нажми Enter."
                        }
                        SearchKind::Playlists => "Введи название плейлиста или тему и нажми Enter.",
                        SearchKind::Artists => {
                            "Введи имя исполнителя или название группы и нажми Enter."
                        }
                    },
                ),
                SearchState::Loading => (
                    Icon::Loading,
                    if search.on_artist() {
                        "Загружаем страницу исполнителя…"
                    } else if search.in_collection() {
                        "Загружаем треки…"
                    } else {
                        "Идёт поиск…"
                    },
                    "Получаем данные из VK.",
                ),
                SearchState::Ready if search.on_artist() && search.artist_albums => (
                    Icon::Album,
                    "Нет доступных альбомов",
                    "VK не вернул релизов этого исполнителя.",
                ),
                SearchState::Ready if search.on_artist() && search.artist_songs_failed => (
                    Icon::Warning,
                    "Не удалось загрузить популярные треки",
                    "Открой альбомы или зайди на страницу исполнителя ещё раз.",
                ),
                SearchState::Ready if search.in_collection() => (
                    Icon::Music,
                    "Нет доступных треков",
                    "Попробуй открыть другую подборку.",
                ),
                SearchState::Ready => (
                    Icon::Search,
                    "Ничего не найдено",
                    "Проверь написание или попробуй другой запрос.",
                ),
                SearchState::Failed if search.missing => (
                    Icon::Music,
                    if search.on_artist() {
                        "Карточка исполнителя недоступна"
                    } else {
                        "У трека нет альбома в VK"
                    },
                    "Нажми «Назад» или Esc, чтобы вернуться.",
                ),
                SearchState::Failed if search.in_collection() => (
                    Icon::Warning,
                    if search.on_artist() {
                        "Не удалось открыть исполнителя"
                    } else {
                        "Не удалось загрузить треки"
                    },
                    "Вернись к результатам и попробуй снова.",
                ),
                SearchState::Failed => (
                    Icon::Warning,
                    "Не удалось выполнить поиск",
                    "Проверь подключение и повтори запрос.",
                ),
            };
            return body.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .size(px(66.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(tokens::R_MD))
                            .bg(rgb(colors.tint))
                            .child(icon.render(32., colors.mark)),
                    )
                    .child(
                        div()
                            .mt(px(6.))
                            .text_size(type_size::SECTION)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(div().text_color(rgb(colors.muted)).child(subtitle)),
            );
        }
        body.child(
            gpui::uniform_list(
                "found-tracks",
                count,
                cx.processor(|player, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|index| player.search_row(index, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .smooth_scroll(&search.scroll)
            .flex_1()
            .min_h(px(0.))
            .w_full(),
        )
        .child(search.scroll.bar())
    }

    fn search_row(&mut self, index: usize, cx: &mut Context<Self>) -> Option<Animated> {
        let colors = crate::theme::palette(cx);
        let serial = self.search.serial;
        let collection = self.search.collections();
        let artist = self.search.on_artist();
        let albums = artist && self.search.artist_albums;
        let row = self.search.tracks.get_mut(index)?;
        request_art(row, self.generation, cx, move |player| {
            let search = &mut player.search;
            // Art may arrive after switching artist tabs or opening an album.
            if search.serial == serial {
                if artist && search.artist_albums != albums {
                    search.alternate.get_mut(index)
                } else {
                    search.tracks.get_mut(index)
                }
            } else {
                let parent = search.parents.iter_mut().find(|p| p.serial == serial)?;
                if artist && parent.artist_albums != albums {
                    parent.alternate.get_mut(index)
                } else {
                    parent.rows.get_mut(index)
                }
            }
        });
        let t = &row.track;
        let current =
            !collection && self.playback.track.as_ref().and_then(|t| t.id.as_ref()) == Some(&t.id);
        let icon = if collection {
            Icon::Open
        } else {
            Icon::playback(current && self.playback.playing)
        };
        Some(
            self.edits
                .decorate(
                    track_line(index, row, current, icon, !collection, cx).when(
                        !current && self.search.focus_row == Some(index),
                        |line| {
                            line.bg(rgb(colors.tint))
                                .border_1()
                                .border_color(rgb(colors.selection))
                        },
                    ),
                    if albums { "artist_albums" } else { "search" },
                    serial,
                    index,
                    row,
                    cx,
                )
                .on_click(cx.listener(move |player, _, window, cx| {
                    player.select_result(serial, index, window, cx)
                })),
        )
    }
}

// Only fetch visible thumbnails. The caller checks that the original list is still active.
pub(super) fn request_art(
    row: &mut SearchTrack,
    generation: u64,
    cx: &Context<Player>,
    locate: impl FnOnce(&mut Player) -> Option<&mut SearchTrack> + 'static,
) {
    // Keep the cover URL for a native queue even after the thumbnail has been requested.
    if std::mem::replace(&mut row.art_requested, true) {
        return;
    }
    let Some(url) = row.cover.as_deref().and_then(cover_url) else {
        return;
    };
    let task = cx.background_spawn(async move { load_cover(url) });
    cx.spawn(async move |entity, cx| {
        let Some(image) = task.await else { return };
        let _ = entity.update(cx, |player, cx| {
            if generation == player.generation
                && let Some(track) = locate(player)
            {
                track.image = Some(image);
                cx.notify();
            }
        });
    })
    .detach();
}

fn cover_icon(row: &SearchTrack) -> Icon {
    if row.is_artist {
        Icon::Artist
    } else if row.is_album {
        Icon::Album
    } else if row.save.is_none() {
        Icon::Queue
    } else {
        Icon::Music
    }
}

pub(super) fn track_line(
    index: usize,
    row: &SearchTrack,
    current: bool,
    icon: Icon,
    clickable: bool,
    cx: &Context<Player>,
) -> Animated {
    let colors = crate::theme::palette(cx);
    let t = &row.track;
    let id = clickable.then_some(t.id.as_str());
    let cover = div()
        .flex_none()
        .size(px(42.))
        .rounded(px(if row.is_artist { 21. } else { 9. }))
        .overflow_hidden()
        .bg(rgb(colors.elevated))
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(colors.mark));
    let cover = match &row.image {
        Some(image) => cover.child(
            img(image.clone())
                .size_full()
                .object_fit(ObjectFit::Cover)
                .rounded(px(if row.is_artist { 21. } else { 9. })),
        ),
        None => cover.child(cover_icon(row).render(22., colors.mark)),
    };
    div()
        .id(("found-track", index))
        .animated()
        .h(px(64.))
        .w_full()
        .px(px(12.))
        .rounded(px(tokens::R_XS))
        .flex()
        .items_center()
        .gap(px(14.))
        .cursor_pointer()
        .when(current, |el| el.bg(rgb(colors.tint)))
        .smooth_hover(|style| {
            style.bg(rgb(if current {
                colors.tint_hover
            } else {
                colors.hover
            }))
        })
        .child(
            div()
                .w(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .child(icon.render(
                    if matches!(icon, Icon::Play | Icon::Pause) {
                        17.
                    } else {
                        20.
                    },
                    if current { colors.mark } else { colors.muted },
                )),
        )
        .child(cover)
        .child(
            ui::track_labels()
                .flex_1()
                .child(links::title(
                    div()
                        .text_ellipsis()
                        .text_size(type_size::BODY)
                        .text_color(rgb(if current { colors.mark } else { colors.text }))
                        .font_weight(FontWeight::SEMIBOLD),
                    &t.title,
                    t.explicit,
                    id,
                    cx,
                ))
                .child(links::byline(row, id, cx)),
        )
        .child(
            ui::numeric_label()
                .text_color(rgb(colors.muted))
                .child(if row.missing_stream() {
                    "Нет потока".to_owned()
                } else if t.duration > 0. {
                    clock(t.duration)
                } else {
                    String::new()
                }),
        )
}
