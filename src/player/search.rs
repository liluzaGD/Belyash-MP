use super::*;
use crate::{
    playback::{SearchResponse, SearchState, SearchTrack},
    search_input::SearchInput,
};
use gpui::{Entity, UniformListScrollHandle};
use std::time::Instant;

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
    started: Option<Instant>,
    partial: bool,
    rows: Vec<SearchTrack>,
    scroll: UniformListScrollHandle,
    alternate: Vec<SearchTrack>,
    alternate_scroll: UniformListScrollHandle,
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
    alternate_scroll: UniformListScrollHandle,
    query: String,
    pub(super) tracks: Vec<SearchTrack>,
    state: SearchState,
    scroll: UniformListScrollHandle,
    started: Option<Instant>,
    pending_play: Option<(usize, Instant)>,
    play_failed: bool,
}

impl Search {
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
            started: None,
            pending_play: None,
            play_failed: false,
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
        self.started = None;
        self.pending_play = None;
        self.play_failed = false;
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

    pub(super) fn from_library(&self) -> bool {
        self.parents.iter().any(|p| p.page == Page::Library)
    }

    fn push(&mut self, destination: Destination, page: Page) {
        self.parents.push(ParentResults {
            destination,
            page,
            serial: self.serial,
            state: self.state,
            started: self.started.take(),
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
        self.pending_play = None;
        self.play_failed = false;
    }

    fn pop(&mut self, browser: Option<&MusicBrowser>) -> Option<Page> {
        let parent = self.parents.pop()?;
        if let Some(browser) = browser {
            browser.close_detail(self.serial);
        }
        self.tracks = parent.rows;
        self.scroll = parent.scroll;
        self.serial = parent.serial;
        self.state = parent.state;
        self.started = parent.started;
        self.partial = parent.partial;
        self.alternate = parent.alternate;
        self.alternate_scroll = parent.alternate_scroll;
        self.artist_albums = parent.artist_albums;
        self.artist_songs_failed = parent.artist_songs_failed;
        self.focus_row = parent.focus_row;
        self.missing = parent.missing;
        self.pending_play = None;
        self.play_failed = false;
        Some(parent.page)
    }

    pub(super) fn leave_links(&mut self, browser: Option<&MusicBrowser>) {
        if let Some(depth) = self
            .parents
            .iter()
            .position(|p| matches!(p.destination, Destination::Link { .. }))
        {
            while self.parents.len() > depth {
                self.pop(browser);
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
        if self.search.in_collection() || !self.search.collections() || self.search.query.is_empty()
        {
            return;
        }
        self.edits.cancel();
        let query = self.search.query.clone();
        self.search.reset();
        self.search.query = query;
        self.search.page = page;
        self.search.state = SearchState::Loading;
        self.poll_search(cx);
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
        search.pending_play = None;
        search.play_failed = false;
        cx.notify();
    }

    pub(super) fn search_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edits.cancel();
        let search = &mut self.search;
        let Some(page) = search.pop(self.browser.as_ref()) else {
            return;
        };
        self.page = page;
        if page != Page::Search || search.in_collection() {
            window.focus(&self.focus, cx);
        } else {
            window.focus(&search.input.read(cx).focus.clone(), cx);
        }
        if page == Page::Library {
            self.open_catalog(false, cx);
        }
        self.layout_catalog(window, cx);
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
            self.search
                .scroll
                .scroll_to_item_strict(index, gpui::ScrollStrategy::Center);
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
        let mut header = SearchTrack::default();
        header.is_artist = artist_id.is_some();
        header.track.title = name.to_owned();
        self.search.push(
            Destination::Link {
                track_id: id.to_owned(),
                artist_id: artist_id.map(str::to_owned),
                header: Box::new(header),
            },
            self.page,
        );
        self.page = Page::Search;
        self.layout_catalog(window, cx);
        window.focus(&self.focus, cx);
        self.poll_search(cx);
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
        self.poll_search(cx);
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
        self.poll_search(cx);
    }

    pub(super) fn poll_search(&mut self, cx: &mut Context<Self>) {
        let search = &mut self.search;
        if let Some((index, start)) = search.pending_play {
            let current = self.playback.track.as_ref().and_then(|t| t.id.as_deref());
            if search
                .tracks
                .get(index)
                .is_some_and(|t| Some(t.track.id.as_str()) == current)
            {
                search.pending_play = None;
                cx.notify();
            } else if start.elapsed() > Duration::from_secs(12) {
                search.pending_play = None;
                search.play_failed = true;
                cx.notify();
            }
        }
        if search.state != SearchState::Loading || !matches!(self.connection, Connection::Ready) {
            return;
        }
        let Some(browser) = self.browser.as_ref() else {
            return;
        };
        let ok = if let Some(start) = search.started {
            start.elapsed() < Duration::from_secs(if search.in_collection() { 50 } else { 30 })
                && browser.read_search(search.serial).is_ok()
        } else {
            search.started = Some(Instant::now());
            if let Some(parent) = search.parents.last() {
                match &parent.destination {
                    Destination::Row(index) => browser.open_search(
                        search.serial,
                        parent.serial,
                        *index,
                        &parent.item().track.id,
                    ),
                    Destination::Link {
                        track_id,
                        artist_id,
                        ..
                    } => browser.open_track_link(search.serial, track_id, artist_id.as_deref()),
                }
                .is_ok()
            } else {
                browser
                    .search(search.serial, &search.query, search.kind.key(), search.page)
                    .is_ok()
            }
        };
        if !ok {
            search.state = SearchState::Failed;
            cx.notify();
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
                search
                    .scroll
                    .scroll_to_item_strict(index, gpui::ScrollStrategy::Center);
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
        self.search.play_failed = false;
        if !self.search.in_collection()
            && self.playback.track.as_ref().and_then(|t| t.id.as_ref()) == Some(id)
        {
            self.send_control(Control::Toggle);
            self.search.pending_play = None;
        } else if self
            .browser
            .as_ref()
            .is_some_and(|browser| browser.play_result(serial, index, id).is_ok())
        {
            self.search.pending_play = Some((index, Instant::now()));
        } else {
            self.search.play_failed = true;
        }
        cx.notify();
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
                            Page::NowPlaying if self.queue.is_some() => "←  К очереди",
                            Page::NowPlaying => "←  К плееру",
                            Page::Library => "←  К медиатеке",
                            _ => "←  Назад",
                        }
                    } else if search.parents.len() > 1 {
                        "←  К исполнителю"
                    } else {
                        "←  К результатам"
                    },
                    Action::SearchBack,
                    false,
                    cx,
                )
                .self_start()
                .h(px(32.))
                .text_size(px(13.)),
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
                            .when(item.image.is_none(), |el| el.child(logo(40.))),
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
                                    .text_size(px(20.))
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
                                    .id("search-subscribe"),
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
                                    .h(px(36.))
                                    .text_size(px(13.)),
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
                                button(
                                    "artist-popular",
                                    "Популярные треки",
                                    Action::ArtistAlbums(false),
                                    !albums,
                                    cx,
                                )
                                .h(px(34.))
                                .text_size(px(13.))
                                .child(format!("  {popular}")),
                            )
                            .child(
                                button(
                                    "artist-albums",
                                    "Альбомы",
                                    Action::ArtistAlbums(true),
                                    albums,
                                    cx,
                                )
                                .h(px(34.))
                                .text_size(px(13.))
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
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .items_center()
                            .h(px(50.))
                            .gap(px(12.))
                            .pl(px(16.))
                            .pr(px(6.))
                            .bg(rgb(colors.panel))
                            .rounded(px(13.))
                            .border_1()
                            .border_color(rgb(if focused { colors.mark } else { colors.stroke }))
                            .child(
                                div()
                                    .font_family(CONTROL_FONT)
                                    .text_size(px(17.))
                                    .text_color(rgb(if focused {
                                        colors.mark
                                    } else {
                                        colors.muted
                                    }))
                                    .child("\u{e721}"),
                            )
                            .child(search.input.clone())
                            .when(!field.text.is_empty(), |row| {
                                row.child(
                                    button("clear-search", "×", Action::ClearSearch, false, cx)
                                        .text_size(px(20.)),
                                )
                            }),
                    )
                    .child(
                        button("submit-search", "Найти", Action::Find, true, cx)
                            .h(px(50.))
                            .w(px(108.))
                            .justify_center()
                            .rounded(px(13.)),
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
                            button(
                                kind.key(),
                                kind.name(),
                                Action::SearchKind(kind),
                                kind == search.kind,
                                cx,
                            )
                            .h(px(34.))
                            .text_size(px(13.))
                        }),
                    )
                    .child(div().flex_1())
                    .when(search.state == SearchState::Ready && search.page > 0, |r| {
                        r.child(
                            button(
                                "prev-search",
                                "←",
                                Action::SearchPage(search.page - 1),
                                false,
                                cx,
                            )
                            .h(px(32.)),
                        )
                    })
                    .when(search.state == SearchState::Ready && count > 0, |r| {
                        let start = search.page as usize * 50;
                        let range = if search.page > 0 || search.more {
                            format!("{}–{}", start + 1, start + count)
                        } else {
                            count.to_string()
                        };
                        r.child(
                            div()
                                .text_size(px(13.))
                                .text_color(rgb(colors.muted))
                                .child(range),
                        )
                    })
                    .when(search.state == SearchState::Ready && search.more, |r| {
                        r.child(
                            button(
                                "next-search",
                                "Дальше  →",
                                Action::SearchPage(search.page + 1),
                                false,
                                cx,
                            )
                            .h(px(32.))
                            .text_size(px(13.)),
                        )
                    }),
            )
        };
        if search.state != SearchState::Ready || count == 0 {
            let (icon, title, subtitle) = match search.state {
                SearchState::Idle => (
                    "\u{e721}",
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
                    "\u{e895}",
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
                    "\u{e8d6}",
                    "Нет доступных альбомов",
                    "VK не вернул релизов этого исполнителя.",
                ),
                SearchState::Ready if search.on_artist() && search.artist_songs_failed => (
                    "\u{e711}",
                    "Не удалось загрузить популярные треки",
                    "Открой альбомы или зайди на страницу исполнителя ещё раз.",
                ),
                SearchState::Ready if search.in_collection() => (
                    "\u{e8d6}",
                    "Нет доступных треков",
                    "Попробуй открыть другую подборку.",
                ),
                SearchState::Ready => (
                    "\u{e8d6}",
                    "Ничего не найдено",
                    "Проверь написание или попробуй другой запрос.",
                ),
                SearchState::Login => (
                    "\u{e77b}",
                    "Войди в VK",
                    "Для поиска музыки нужно войти в аккаунт VK.",
                ),
                SearchState::Failed if search.missing => (
                    "\u{e8d6}",
                    if search.on_artist() {
                        "Карточка исполнителя недоступна"
                    } else {
                        "У трека нет альбома в VK"
                    },
                    "Нажми «Назад» или Esc, чтобы вернуться.",
                ),
                SearchState::Failed if search.in_collection() => (
                    "\u{e711}",
                    if search.on_artist() {
                        "Не удалось открыть исполнителя"
                    } else {
                        "Не удалось загрузить треки"
                    },
                    "Вернись к результатам и попробуй снова.",
                ),
                SearchState::Failed => (
                    "\u{e711}",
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
                            .rounded(px(21.))
                            .bg(rgb(colors.tint))
                            .text_color(rgb(colors.mark))
                            .font_family(CONTROL_FONT)
                            .text_size(px(28.))
                            .child(icon),
                    )
                    .child(
                        div()
                            .mt(px(6.))
                            .text_size(px(23.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(div().text_color(rgb(colors.muted)).child(subtitle))
                    .when(search.state == SearchState::Login, |view| {
                        view.child(
                            button(
                                "search-login",
                                "Войти в VK",
                                Action::Show(Page::Vk),
                                true,
                                cx,
                            )
                            .mt(px(8.)),
                        )
                    }),
            );
        }
        body.when(search.play_failed, |view| {
            view.child(
                div()
                    .text_color(rgb(colors.danger))
                    .pb(px(10.))
                    .child("VK не запустил трек. Попробуй другую запись или повтори поиск."),
            )
        })
        .child(
            gpui::uniform_list(
                "found-tracks",
                count,
                cx.processor(|player, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|index| player.search_row(index, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&search.scroll)
            .flex_1()
            .min_h(px(0.))
            .w_full(),
        )
    }

    fn search_row(&mut self, index: usize, cx: &mut Context<Self>) -> Option<gpui::Stateful<Div>> {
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
        let pending = self.search.pending_play.is_some_and(|(i, _)| i == index);
        let icon = if collection {
            "\u{e76c}"
        } else if pending {
            "\u{e895}"
        } else if current && self.playback.playing {
            "\u{e769}"
        } else {
            "\u{e768}"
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
    let Some(url) = row.cover.take().as_deref().and_then(cover_url) else {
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

pub(super) fn track_line(
    index: usize,
    row: &SearchTrack,
    current: bool,
    icon: &'static str,
    clickable: bool,
    cx: &Context<Player>,
) -> gpui::Stateful<Div> {
    let colors = crate::theme::palette(cx);
    let t = &row.track;
    let id = clickable.then_some(t.id.as_str());
    let cover = div()
        .flex_none()
        .size(px(42.))
        .rounded(px(if row.is_artist { 21. } else { 9. }))
        .overflow_hidden()
        .bg(rgb(colors.tint))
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
        None => cover.child(logo(27.)),
    };
    div()
        .id(("found-track", index))
        .h(px(62.))
        .w_full()
        .px(px(12.))
        .rounded(px(10.))
        .flex()
        .items_center()
        .gap(px(14.))
        .cursor_pointer()
        .when(current, |el| el.bg(rgb(colors.tint)))
        .hover(|style| style.bg(rgb(colors.hover)))
        .child(
            div()
                .w(px(22.))
                .font_family(CONTROL_FONT)
                .text_size(px(15.))
                .text_color(rgb(if current { colors.mark } else { colors.muted }))
                .child(icon),
        )
        .child(cover)
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(links::title(
                    div()
                        .text_ellipsis()
                        .text_color(rgb(if current { colors.mark } else { colors.text }))
                        .font_weight(FontWeight::SEMIBOLD),
                    &t.title,
                    id,
                    cx,
                ))
                .child(links::byline(row, id, cx)),
        )
        .child(
            div()
                .text_color(rgb(colors.muted))
                .text_size(px(13.))
                .child(if t.duration > 0. {
                    clock(t.duration)
                } else {
                    String::new()
                }),
        )
}

#[cfg(test)]
#[test]
#[ignore = "opens a GPUI window and needs a signed-in VK WebView2 profile"]
fn live_search() {
    use gpui::EntityInputHandler;
    let found = Rc::new(Cell::new(false));
    let passed = found.clone();
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            let opening = cx.open_window(
                WindowOptions {
                    focus: false,
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(1160.), px(770.)),
                        cx,
                    ))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Проверка поиска".into()),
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
                handle
                    .update(cx, |player, window, cx| {
                        player.act(Action::Show(Page::Search), window, cx);
                        player.search.input.update(cx, |input, cx| {
                            input.replace_text_in_range(None, "Кино Группа крови", window, cx);
                        });
                        player.act(Action::Find, window, cx);
                    })
                    .unwrap();
                for _ in 0..60 {
                    timer.timer(Duration::from_millis(500)).await;
                    let finished = handle
                        .update(cx, |player, _, _| {
                            !matches!(player.search.state, SearchState::Loading)
                                || matches!(player.connection, Connection::Failed(_))
                        })
                        .unwrap_or(true);
                    if finished {
                        break;
                    }
                }
                // Let the virtual list paint and populate the first visible covers.
                timer.timer(Duration::from_secs(3)).await;
                passed.set(
                    handle
                        .update(cx, |player, window, cx| {
                            let tracks = &player.search.tracks;
                            eprintln!(
                                "Search: {} tracks, {} loaded covers, signed out: {}, failed: {}",
                                tracks.len(),
                                tracks.iter().filter(|t| t.image.is_some()).count(),
                                player.search.state == SearchState::Login,
                                player.search.state == SearchState::Failed
                            );
                            let relevant = tracks
                                .iter()
                                .any(|t| t.track.title.to_lowercase().contains("группа крови"));
                            player.act(Action::Show(Page::NowPlaying), window, cx);
                            player.act(Action::Show(Page::Search), window, cx);
                            relevant
                                && player.search.state == SearchState::Ready
                                && !player.search.tracks.is_empty()
                        })
                        .unwrap_or(false),
                );
                let link = handle.update(cx,|p,_,_|p.search.tracks.iter()
                    .find(|row|!row.track.credits.is_empty()).map(|row|row.track.clone())).unwrap();
                if let Some(track) = link {
                    for artist in [false,true] {
                        let credit = &track.credits[0];
                        handle.update(cx,|p,w,cx| {
                            p.open_track_link(&track.id,artist.then_some(credit.id.as_str()),
                                if artist { &credit.name } else { &track.title },w,cx);
                        }).unwrap();
                        for _ in 0..105 {
                            timer.timer(Duration::from_millis(500)).await;
                            if handle.update(cx,|p,_,_|p.search.state != SearchState::Loading).unwrap_or(true){break;}
                        }
                        let ok = handle.update(cx,|p,w,cx| {
                            let s = &p.search;
                            let ready = s.state == SearchState::Ready && s.on_artist() == artist;
                            eprintln!("Track link artist={artist} ready={ready} songs={} focused={:?}",s.tracks.len(),s.focus_row);
                            let matched = if artist {
                                s.parents.last().is_some_and(|p|p.item().track.id == format!("artist:{}",credit.id))
                            } else {s.focus_row.is_some()};
                            p.search_back(w,cx);
                            matched && ready && !p.search.in_collection() && p.search.tracks.iter().any(|r|r.track.id == track.id)
                        }).unwrap_or(false);
                        if !ok {passed.set(false);}
                    }
                } else {passed.set(false);}
                for kind in [SearchKind::Artists, SearchKind::Albums, SearchKind::Playlists] {
                    handle.update(cx, |p,w,cx| {
                        p.search.input.update(cx, |input,cx| {
                            let len = input.text.encode_utf16().count();
                            input.replace_text_in_range(Some(0..len), "Noize MC", w, cx);
                        });
                        p.act(Action::SearchKind(kind),w,cx);
                    }).unwrap();
                    for detail in [false,true] {
                        for _ in 0..106 {
                            timer.timer(Duration::from_millis(500)).await;
                            if handle.update(cx,|p,_,_|p.search.state != SearchState::Loading).unwrap_or(true){break;}
                        }
                        let ok = handle.update(cx, |p,w,cx| {
                            let s = &p.search;
                            let rows = s.tracks.len();
                            let available = s.tracks.iter().filter(|r| r.followable).count();
                            eprintln!("{kind:?} detail={detail} rows={rows} followable={available} more={} partial={}",s.more,s.partial);
                            if s.state != SearchState::Ready || s.in_collection()!=detail || rows==0 {return false;}
                            if !detail {
                                if kind == SearchKind::Artists {
                                    if !s.tracks[0].is_artist {return false;}
                                } else if available == 0 {return false;}
                                p.select_result(s.serial,0,w,cx);
                                true
                            } else {
                                let title = s.parents.last().unwrap().rows[0].track.title.clone();
                                let songs = s.tracks.iter().all(|r| r.save.is_some());
                                if kind == SearchKind::Artists {
                                    let artist = &s.parents[0].rows[0];
                                    eprintln!("releases={} subscription_available={}",s.alternate.len(),artist.followable || artist.followed);
                                    if !s.on_artist() || s.alternate.is_empty() || !(artist.followable || artist.followed) {return false;}
                                    p.act(Action::ArtistAlbums(true),w,cx);
                                    if !p.search.tracks.iter().all(|r|r.is_album) {return false;}
                                    p.act(Action::ArtistAlbums(false),w,cx);
                                }
                                p.act(Action::SearchBack,w,cx);
                                songs && p.search.tracks[0].track.title == title && p.search.query == "Noize MC"
                            }
                        }).unwrap_or(false);
                        if !ok {passed.set(false);break;}
                    }
                }
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            })
            .detach();
        });
    assert!(found.get(), "Search or collection did not load");
}
