use super::*;
use crate::{
    genius,
    lrclib::{Lyrics as Text, Query},
};

#[derive(Default)]
pub(super) struct Lyrics {
    pub open: bool,
    query: Option<Query>,
    // None keeps automatic LRCLIB -> Genius lookup. A manual selection is
    // session-local, while the two cached texts belong only to this track.
    selected: Option<Source>,
    cache: [Option<State>; 2],
    request: u64,
    state: State,
    scroll: motion::Scroll,
    previous_focus: Option<FocusHandle>,
    task: Option<Task<()>>,
}

#[derive(Clone, Default)]
enum State {
    #[default]
    Loading,
    LoadingGenius {
        lrclib_failed: bool,
    },
    Ready {
        verses: Rc<[Verse]>,
        source: Source,
    },
    Instrumental,
    Missing,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Source {
    Lrclib,
    Genius,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Self::Lrclib => "LRCLIB",
            Self::Genius => "Genius",
        }
    }
}

struct Verse {
    timing: Option<(u32, u32)>,
    heading: bool,
    text: SharedString,
}

fn verses(text: &str) -> Vec<Verse> {
    let mut result = Vec::new();
    let mut lines = Vec::new();
    for line in text.lines().chain(std::iter::once("")) {
        let line = line.trim();
        let heading = line.starts_with('[') && line.ends_with(']');
        if heading || line.is_empty() {
            if !lines.is_empty() {
                result.push(Verse {
                    timing: None,
                    heading: false,
                    text: lines.join("\n").into(),
                });
                lines.clear();
            }
            if heading {
                result.push(Verse {
                    timing: None,
                    heading: true,
                    text: line[1..line.len() - 1].to_owned().into(),
                });
            }
        } else {
            lines.push(line);
        }
    }
    result
}

impl State {
    fn after_lrclib(result: anyhow::Result<Option<Text>>, automatic: bool) -> Self {
        match result {
            Ok(Some(text)) => Self::from_text(text, Source::Lrclib),
            Ok(None) if !automatic => Self::Missing,
            Err(_) if !automatic => Self::Failed,
            other => Self::LoadingGenius {
                lrclib_failed: other.is_err(),
            },
        }
    }

    fn finish_genius(&mut self, result: anyhow::Result<Option<String>>) {
        let Self::LoadingGenius { lrclib_failed } = self else {
            return;
        };
        *self = match result {
            Ok(Some(text)) => Self::from_text(Text::Plain(text), Source::Genius),
            Ok(None) if !*lrclib_failed => Self::Missing,
            _ => Self::Failed,
        };
    }

    fn from_text(text: Text, source: Source) -> Self {
        match text {
            Text::Synced(cues) => Self::Ready {
                verses: cues
                    .into_iter()
                    .map(|cue| Verse {
                        timing: Some((cue.start_ms, cue.end_ms)),
                        heading: false,
                        text: cue.text.into(),
                    })
                    .collect(),
                source,
            },
            Text::Plain(text) => Self::Ready {
                verses: verses(&text).into(),
                source,
            },
            Text::Instrumental => Self::Instrumental,
        }
    }

    fn synced(&self) -> bool {
        matches!(
            self,
            Self::Ready { verses, .. }
                if verses.first().is_some_and(|line| line.timing.is_some())
        )
    }

    // Always use the media position, even on pause, drag, repeat and backward seeks.
    // In a break, keep the last line in view without highlighting it.
    fn cursor(&self, position: f64) -> Option<(usize, bool)> {
        let Self::Ready { verses: lines, .. } = self else {
            return None;
        };
        if !self.synced() {
            return None;
        }
        let ms = (position * 1000.).round() as u32;
        let next = lines.partition_point(|line| line.timing.is_some_and(|(start, _)| start <= ms));
        let index = next.saturating_sub(1);
        let active = next > 0 && lines[index].timing.is_some_and(|(_, end)| ms < end);
        Some((index, active))
    }
}

impl Lyrics {
    pub(super) fn reset_track(&mut self) {
        self.task = None;
        self.query = None;
        self.cache = Default::default();
        self.state = State::Loading;
        self.scroll = Default::default();
    }

    fn begin(&mut self, query: Query) -> Option<Source> {
        self.task = None;
        self.request = self.request.wrapping_add(1);
        self.scroll = Default::default();
        let empty = query.title.is_empty() || query.artist.is_empty();
        self.query = Some(query);
        if empty {
            self.state = State::Missing;
            return None;
        }
        let source = self.selected.unwrap_or(Source::Lrclib);
        if let Some(state) = self.cache[source as usize].clone() {
            self.state = state;
            return None;
        }
        self.state = match source {
            Source::Lrclib => State::Loading,
            Source::Genius => State::LoadingGenius {
                lrclib_failed: false,
            },
        };
        Some(source)
    }

    fn remember(&mut self) {
        let source = match &self.state {
            State::Ready { source, .. } => *source,
            State::Instrumental => Source::Lrclib,
            _ => return, // Missing and failed results must remain retryable.
        };
        self.cache[source as usize] = Some(self.state.clone());
    }

    fn accept_lrclib(&mut self, result: anyhow::Result<Option<Text>>) -> bool {
        self.state = State::after_lrclib(result, self.selected.is_none());
        if matches!(self.state, State::LoadingGenius { .. }) {
            if let Some(cached) = self.cache[Source::Genius as usize].clone() {
                self.state = cached;
            } else {
                return true;
            }
        }
        self.remember();
        false
    }

    fn is_current(&self, request: u64, query: &Query) -> bool {
        self.open && self.request == request && self.query.as_ref() == Some(query)
    }

    // Sample the real playback clock at the next line or break when it is
    // closer than the normal polling interval. Never advance on a timer alone.
    pub fn poll_delay(&self, playback: &Playback) -> Duration {
        const NORMAL: Duration = Duration::from_millis(250);
        if !self.open || !playback.playing || !self.state.synced() {
            return NORMAL;
        }
        let State::Ready { verses: lines, .. } = &self.state else {
            return NORMAL;
        };
        let ms = (playback.position * 1000.).round() as u32;
        let i = lines.partition_point(|v| v.timing.is_some_and(|(_, end)| end <= ms));
        let Some((start, end)) = lines.get(i).and_then(|v| v.timing) else {
            return NORMAL;
        };
        let boundary = if ms < start { start } else { end };
        Duration::from_millis(u64::from((boundary - ms).max(16))).min(NORMAL)
    }

    pub fn detached(&self) -> bool {
        self.state.synced() && self.scroll.manual()
    }

    pub fn follow(&self) {
        self.scroll.resume();
    }

    pub fn scroll_key(&self, key: &str, window: &mut Window, cx: &App) -> bool {
        let page = self.scroll.bounds().size.height * 0.85;
        let delta = match key {
            "up" => px(56.),
            "down" => px(-56.),
            "pageup" => page,
            "pagedown" => -page,
            "home" => -self.scroll.destination(),
            "end" => -self.scroll.max_offset().y - self.scroll.destination(),
            _ => return false,
        };
        if delta != px(0.) && self.scroll.max_offset().y > px(0.) {
            self.scroll.by(delta, window, cx);
        }
        true
    }

    pub fn close(&mut self) {
        self.open = false;
        self.task = None;
        self.previous_focus = None;
    }
}

impl Player {
    pub(super) fn select_lyrics_source(
        &mut self,
        source: Option<Source>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.lyrics.open && self.lyrics.selected != source {
            self.lyrics.selected = source;
            self.load_lyrics(window, cx);
        }
    }

    pub(super) fn toggle_lyrics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lyrics.open {
            let focus = self.lyrics.previous_focus.take();
            self.lyrics.close();
            window.focus(focus.as_ref().unwrap_or(&self.focus), cx);
        } else if self.playback.track.is_some() {
            self.remove_confirmation = None;
            self.lyrics.previous_focus = window.focused(cx);
            window.focus(&self.focus, cx);
            self.lyrics.open = true;
            self.lyrics.follow();
            if !matches!(self.lyrics.state, State::Ready { .. } | State::Instrumental) {
                self.load_lyrics(window, cx);
            }
        }
    }

    pub(super) fn load_lyrics(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(track) = self.playback.track.as_ref().filter(|_| self.lyrics.open) else {
            self.lyrics.reset_track();
            return;
        };
        let query = Query {
            title: track.title.trim().chars().take(240).collect(),
            artist: track.artist.trim().chars().take(240).collect(),
            duration: self.playback.duration.round() as u32,
        };
        let Some(source) = self.lyrics.begin(query.clone()) else {
            return;
        };
        let request = self.lyrics.request;
        let generation = self.generation;
        let timer = cx.background_executor().clone();
        self.lyrics.task = Some(cx.spawn_in(window, async move |entity, cx| {
            // Debounce quick skips. The network request and LRC parsing stay off the UI thread.
            timer.timer(Duration::from_millis(320)).await;
            let current =
                |p: &Player| p.generation == generation && p.lyrics.is_current(request, &query);
            if source == Source::Lrclib {
                let track = query.clone();
                let primary = timer.spawn(async move { track.load() }).await;
                let fallback = entity.update_in(cx, |p, _, cx| {
                    if !current(p) {
                        return false;
                    }
                    let fallback = p.lyrics.accept_lrclib(primary);
                    cx.notify();
                    fallback
                });
                if !matches!(fallback, Ok(true)) {
                    return;
                }
            }
            let alternate = genius::Query {
                title: query.title.clone(),
                artist: query.artist.clone(),
            };
            let result = timer.spawn(async move { alternate.load() }).await;
            let _ = entity.update_in(cx, |p, _, cx| {
                if current(p) {
                    p.lyrics.state.finish_genius(result);
                    p.lyrics.remember();
                    cx.notify();
                }
            });
        }));
    }

    fn lyrics_sources(&self, cx: &Context<Self>) -> Div {
        let colors = palette(cx);
        let options = [
            ("lyrics-auto", "Авто", None),
            ("lyrics-lrclib", "LRCLIB", Some(Source::Lrclib)),
            ("lyrics-genius", "Genius", Some(Source::Genius)),
        ];
        div().flex().flex_none().items_center().child(
            div()
                .flex()
                .items_center()
                .p(px(3.))
                .gap(px(2.))
                .rounded_full()
                .bg(rgb(colors.elevated))
                .children(options.into_iter().map(|(id, label, choice)| {
                    button(
                        id,
                        label,
                        Action::LyricsSource(choice),
                        self.lyrics.selected == choice,
                        cx,
                    )
                    .rounded_full()
                    .h(px(32.))
                    .px(px(13.))
                    .text_size(type_size::META)
                })),
        )
    }

    pub(super) fn lyrics_content(&self, window: &Window, cx: &Context<Self>) -> Div {
        let colors = palette(cx);
        let Some(track) = &self.playback.track else {
            return div();
        };
        let viewport = window.viewport_size();
        let edge = ((f32::from(viewport.width) - sidebar_width(window)) * 0.275)
            .min(f32::from(viewport.height) - HEADER - TRANSPORT - 240.)
            .clamp(124., 268.);
        let details = div()
            .flex_none()
            .w(px(edge))
            .flex()
            .flex_col()
            .gap(px(7.))
            .child(album_cover(self.cover.clone(), edge, colors))
            .child(
                div()
                    .mt(px(10.))
                    .font_weight(FontWeight::BOLD)
                    .text_size(type_size::SECTION)
                    .line_height(px(27.))
                    .text_ellipsis()
                    .line_clamp(2)
                    .child(track.title.clone()),
            )
            .child(
                div()
                    .text_size(type_size::BODY)
                    .text_color(rgb(colors.muted))
                    .text_ellipsis()
                    .line_clamp(2)
                    .child(track.artist.clone()),
            )
            .child(
                div()
                    .mt(px(9.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(type_size::META)
                    .text_color(rgb(colors.mark))
                    .child(Icon::Lyrics.render(17., colors.mark))
                    .child(match &self.lyrics.state {
                        State::Ready { source, .. } => source.label(),
                        State::Loading | State::Instrumental => "LRCLIB",
                        State::LoadingGenius { .. } => "Genius",
                        _ => self.lyrics.selected.map_or("Авто", Source::label),
                    }),
            )
            .when(
                matches!(self.lyrics.state, State::Ready { .. }) && !self.lyrics.state.synced(),
                |el| {
                    el.child(
                        div()
                            .text_size(type_size::META)
                            .text_color(rgb(colors.muted))
                            .child("Без таймкодов"),
                    )
                },
            );
        let mut body = div().flex().flex_1().min_w(px(0.)).min_h(px(0.));
        if let State::Ready { verses, .. } = &self.lyrics.state {
            let cursor = self.lyrics.state.cursor(self.display_position());
            if let Some((index, _)) = cursor {
                let scroll = self.lyrics.scroll.clone();
                body = body.on_children_prepainted(move |_, w, cx| scroll.follow(index, w, cx));
            }
            let duration = self.playback.duration;
            let can_seek = self.playback.can_seek && duration > 0.;
            body = body
                .child(
                    div()
                        .id("lyrics-scroll")
                        .smooth_scroll(&self.lyrics.scroll)
                        .h_full()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .pb(px(50.))
                        .pr(px(10.))
                        .children(verses.iter().enumerate().map(|(i, v)| {
                            let block = div().flex_none().w_full().child(v.text.clone());
                            if let Some((start, _)) = v.timing {
                                let active = cursor == Some((i, true));
                                let seconds = f64::from(start) / 1000.;
                                return block
                                    .id(("lyric-line", i))
                                    .rounded(px(tokens::R_XS))
                                    .px(px(12.))
                                    .py(px(if edge < 185. { 6. } else { 9. }))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(if edge < 185. {
                                        type_size::LEAD
                                    } else {
                                        type_size::SECTION
                                    })
                                    .line_height(px(if edge < 185. { 26. } else { 31. }))
                                    .text_color(rgb(if active {
                                        colors.mark
                                    } else {
                                        colors.secondary
                                    }))
                                    .when(active, |el| el.bg(rgb(colors.active_bg)))
                                    .when(can_seek && seconds < duration, |el| {
                                        el.cursor_pointer()
                                            .when(!active, |el| {
                                                el.hover(|s| {
                                                    s.bg(rgb(colors.hover))
                                                        .text_color(rgb(colors.text))
                                                })
                                            })
                                            .on_click(cx.listener(move |p, _, w, cx| {
                                                p.act(
                                                    Action::Playback(Control::Seek(
                                                        seconds / duration,
                                                    )),
                                                    w,
                                                    cx,
                                                );
                                            }))
                                    })
                                    .into_any_element();
                            }
                            if v.heading {
                                block
                                    .mt(px(if i == 0 { 0. } else { 22. }))
                                    .mb(px(6.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(colors.mark))
                                    .text_size(type_size::BODY)
                                    .line_height(px(23.))
                            } else {
                                block
                                    .mt(px(if i > 0 && !verses[i - 1].heading {
                                        16.
                                    } else {
                                        0.
                                    }))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(if edge < 185. {
                                        type_size::LEAD
                                    } else {
                                        type_size::SECTION
                                    })
                                    .line_height(px(if edge < 185. { 28. } else { 33. }))
                            }
                            .into_any_element()
                        })),
                )
                .child(self.lyrics.scroll.bar());
        } else {
            let message = match self.lyrics.state {
                State::Loading => "Ищем текст в LRCLIB…",
                State::LoadingGenius { .. } => "Ищем текст в Genius…",
                State::Instrumental => "Инструментальная композиция",
                State::Missing => match self.lyrics.selected {
                    Some(Source::Lrclib) => "В LRCLIB нет текста этой песни. Попробуй Genius.",
                    Some(Source::Genius) => "В Genius нет текста этой песни. Попробуй LRCLIB.",
                    None => "В LRCLIB и Genius пока нет текста для этой песни.",
                },
                State::Failed if self.lyrics.selected == Some(Source::Lrclib) => {
                    "Не удалось загрузить текст из LRCLIB. Попробуй Genius или повтори запрос."
                }
                State::Failed if self.lyrics.selected == Some(Source::Genius) => {
                    "Не удалось загрузить текст из Genius. Попробуй LRCLIB или повтори запрос."
                }
                _ => "Не удалось загрузить текст. Проверь подключение к интернету.",
            };
            body = body
                .flex_col()
                .justify_center()
                .items_center()
                .gap(px(16.))
                .child(
                    div()
                        .text_center()
                        .text_color(rgb(colors.muted))
                        .child(message),
                )
                .when(
                    matches!(self.lyrics.state, State::Missing | State::Failed),
                    |el| {
                        el.child(button(
                            "lyrics-retry",
                            "Попробовать ещё раз",
                            Action::RetryLyrics,
                            true,
                            cx,
                        ))
                    },
                );
        }
        div()
            .flex()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .justify_center()
            .px(px(27.))
            .pt(px(12.))
            .pb(px(16.))
            .child(
                div()
                    .w_full()
                    .h_full()
                    .max_w(px(980.))
                    .flex()
                    .items_center()
                    .gap(px(if edge < 185. { 25. } else { 44. }))
                    .child(details)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .h_full()
                            .gap(px(12.))
                            .child(self.lyrics_sources(cx))
                            .child(body),
                    ),
            )
    }
}

#[test]
fn verses_preserve_sections_line_breaks_and_blank_lines() {
    let v =
        verses("\n[Куплет 1]\r\n Первая строка\nВторая строка\n\nДругая часть\n[Припев]\nФинал");
    assert_eq!(v.len(), 5);
    assert!(v[0].heading && v[3].heading);
    assert_eq!(v[0].text.as_ref(), "Куплет 1");
    assert_eq!(v[1].text.as_ref(), "Первая строка\nВторая строка");
    assert_eq!(v[4].text.as_ref(), "Финал");
}

#[test]
fn both_lyrics_can_be_selected_and_restored_for_the_same_track() {
    let query = Query {
        title: "Трек".into(),
        artist: "Группа".into(),
        duration: 125,
    };
    let mut lyrics = Lyrics {
        open: true,
        ..Default::default()
    };
    assert_eq!(lyrics.begin(query.clone()), Some(Source::Lrclib));
    let original_request = lyrics.request;
    assert!(
        !lyrics.accept_lrclib(Ok(Some(Text::Synced(vec![crate::lrclib::Cue {
            start_ms: 100,
            end_ms: 2100,
            text: "Синхронный текст".into(),
        }]))))
    );
    assert!(lyrics.state.synced());

    lyrics.selected = Some(Source::Genius);
    assert_eq!(lyrics.begin(query.clone()), Some(Source::Genius));
    assert!(!lyrics.is_current(original_request, &query));
    let genius_request = lyrics.request;
    lyrics
        .state
        .finish_genius(Ok(Some("[Припев]\nДругой текст".into())));
    lyrics.remember();
    assert!(!lyrics.state.synced());

    for selected in [Some(Source::Lrclib), Some(Source::Genius), None] {
        lyrics.selected = selected;
        assert_eq!(lyrics.begin(query.clone()), None, "cached response");
        assert!(!lyrics.is_current(genius_request, &query));
        let expected = selected.unwrap_or(Source::Lrclib);
        assert!(matches!(lyrics.state, State::Ready { source, .. } if source == expected));
        assert_eq!(
            lyrics.state.cursor(1.),
            (expected == Source::Lrclib).then_some((0, true))
        );
    }

    lyrics.selected = Some(Source::Genius);
    lyrics.reset_track();
    assert!(lyrics.cache.iter().all(Option::is_none));
    assert_eq!(lyrics.begin(query), Some(Source::Genius));
}

#[test]
fn manual_source_does_not_fall_back_on_errors_or_misses() {
    let query = Query {
        title: "Трек".into(),
        artist: "Группа".into(),
        duration: 125,
    };
    let mut lyrics = Lyrics {
        open: true,
        selected: Some(Source::Lrclib),
        ..Default::default()
    };
    for failed in [false, true] {
        assert_eq!(lyrics.begin(query.clone()), Some(Source::Lrclib));
        assert!(!lyrics.accept_lrclib(if failed {
            Err(anyhow::anyhow!("timeout"))
        } else {
            Ok(None)
        }));
        assert!(matches!(
            (&lyrics.state, failed),
            (State::Failed, true) | (State::Missing, false)
        ));
    }
    lyrics.selected = Some(Source::Genius);
    assert_eq!(lyrics.begin(query.clone()), Some(Source::Genius));
    lyrics.state.finish_genius(Ok(None));
    lyrics.remember();
    assert!(matches!(lyrics.state, State::Missing));
    assert_eq!(lyrics.begin(query.clone()), Some(Source::Genius));
    let pending = lyrics.request;
    lyrics.close();
    assert!(!lyrics.is_current(pending, &query));
}

#[test]
fn auto_reuses_genius_only_after_checking_lrclib() {
    let query = Query {
        title: "Трек".into(),
        artist: "Группа".into(),
        duration: 125,
    };
    let mut lyrics = Lyrics {
        open: true,
        selected: Some(Source::Genius),
        ..Default::default()
    };
    lyrics.begin(query.clone());
    lyrics.state.finish_genius(Ok(Some("Пример".into())));
    lyrics.remember();
    lyrics.selected = None;
    assert_eq!(lyrics.begin(query), Some(Source::Lrclib));
    assert!(!lyrics.accept_lrclib(Ok(None)));
    assert!(matches!(
        lyrics.state,
        State::Ready {
            source: Source::Genius,
            ..
        }
    ));
}

#[test]
fn primary_text_and_instrumentals_never_request_genius() {
    let mut plain = State::after_lrclib(Ok(Some(Text::Plain("Пример".into()))), true);
    plain.finish_genius(Ok(Some("Запоздалый результат".into())));
    assert!(
        matches!(plain, State::Ready { source: Source::Lrclib, verses }
        if verses[0].text.as_ref() == "Пример")
    );
    let synced = State::after_lrclib(
        Ok(Some(Text::Synced(vec![crate::lrclib::Cue {
            start_ms: 10,
            end_ms: 350,
            text: "Пример".into(),
        }]))),
        true,
    );
    assert!(synced.synced() && synced.cursor(0.1) == Some((0, true)));
    assert!(matches!(
        State::after_lrclib(Ok(Some(Text::Instrumental)), true),
        State::Instrumental
    ));
}

#[test]
fn genius_fills_misses_and_failures_as_plain_text_with_sections() {
    for primary in [Ok(None), Err(anyhow::anyhow!("timeout"))] {
        let mut state = State::after_lrclib(primary, true);
        assert!(matches!(state, State::LoadingGenius { .. }));
        state.finish_genius(Ok(Some("[Куплет 1]\nПример\n[Припев]\nТест".into())));
        assert!(!state.synced() && state.cursor(1.).is_none());
        assert!(
            matches!(state, State::Ready { source: Source::Genius, verses }
            if verses.len() == 4 && verses[0].heading && verses[2].heading)
        );
    }
}

#[test]
fn missing_requires_two_successful_lookups_without_matches() {
    let mut state = State::after_lrclib(Ok(None), true);
    state.finish_genius(Ok(None));
    assert!(matches!(state, State::Missing));
    let mut state = State::after_lrclib(Err(anyhow::anyhow!("offline")), true);
    state.finish_genius(Ok(None));
    assert!(matches!(state, State::Failed));
    let mut state = State::after_lrclib(Ok(None), true);
    state.finish_genius(Err(anyhow::anyhow!("offline")));
    assert!(matches!(state, State::Failed));
}

#[test]
fn active_line_tracks_position_boundaries_silence_and_backward_seeks() {
    use crate::lrclib::Cue;
    let state = State::from_text(
        Text::Synced(vec![
            Cue {
                start_ms: 2200,
                end_ms: 3150,
                text: "A".into(),
            },
            Cue {
                start_ms: 3150,
                end_ms: 5100,
                text: "B".into(),
            },
            Cue {
                start_ms: 7250,
                end_ms: u32::MAX,
                text: "C".into(),
            },
        ]),
        Source::Lrclib,
    );
    assert_eq!(state.cursor(0.), Some((0, false)));
    assert_eq!(state.cursor(2.2), Some((0, true)));
    assert_eq!(state.cursor(3.149), Some((0, true)));
    assert_eq!(state.cursor(3.15), Some((1, true)));
    assert_eq!(state.cursor(5.1), Some((1, false)));
    assert_eq!(state.cursor(7.25), Some((2, true)));
    assert_eq!(state.cursor(2.2), Some((0, true)));
    assert_eq!(
        State::from_text(Text::Plain("A\nB".into()), Source::Genius).cursor(3.),
        None
    );
    assert_eq!(State::Instrumental.cursor(0.), None);

    let mut lyrics = Lyrics {
        state,
        open: true,
        ..Default::default()
    };
    let mut playback = Playback {
        position: 2.1,
        playing: true,
        ..Default::default()
    };
    assert_eq!(lyrics.poll_delay(&playback), Duration::from_millis(100));
    playback.position = 5.05;
    assert_eq!(lyrics.poll_delay(&playback), Duration::from_millis(50));
    playback.position = 7.18;
    assert_eq!(lyrics.poll_delay(&playback), Duration::from_millis(70));
    playback.playing = false;
    assert_eq!(lyrics.poll_delay(&playback), Duration::from_millis(250));
    playback.playing = true;
    lyrics.close();
    assert_eq!(lyrics.poll_delay(&playback), Duration::from_millis(250));
}

#[cfg(test)]
#[test]
#[ignore = "opens a hidden GPUI player and queries two real songs on LRCLIB"]
fn lrclib_live_search() {
    fn song(id: &str, artist: &str, title: &str) -> Playback {
        Playback {
            track: Some(Track {
                id: Some(id.into()),
                title: title.into(),
                explicit: false,
                artist: artist.into(),
                cover: None,
                credits: vec![],
                library_id: None,
                save: SaveState::Ready,
            }),
            can_seek: true,
            duration: if id == "1_1" { 261. } else { 145. },
            ..Default::default()
        }
    }
    let dir = std::env::temp_dir().join(format!("belyash-lrclib-{:016x}", fastrand::u64(..)));
    let data = dir.clone();
    let passed = Rc::new(Cell::new(false));
    let ok = passed.clone();
    application().run(move |cx| {
        let opening = cx.open_window(
            WindowOptions {
                show: false,
                focus: false,
                window_min_size: Some(size(px(820.), px(550.))),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(820.), px(550.)),
                    cx,
                ))),
                ..Default::default()
            },
            move |w, cx| {
                cx.new(|cx| {
                    let mut p =
                        Player::with_store(w, cx, crate::auth::Store::at(data.join("test.bin")));
                    p.profile = Some(data);
                    p
                })
            },
        );
        let timer = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            let handle = opening.await.unwrap();
            handle
                .update(cx, |_, w, _| w.resize(size(px(840.), px(580.))))
                .unwrap();
            let mut step = 0;
            for _ in 0..510 {
                timer.timer(Duration::from_millis(100)).await;
                // Hidden Windows test windows do not get normal paint callbacks.
                cx.update_window(handle.into(), |_, w, cx| w.draw(cx).clear(cx))
                    .unwrap();
                let done = handle
                    .update(cx, |p, w, cx| {
                        if step == 0 {
                            if p.access != Access::Guest {
                                return false;
                            }
                            p.access = Access::Active;
                            p.page = Page::Library;
                            p.update_playback(
                                song("1_1", "Noize MC", "Вселенная бесконечна?"),
                                w,
                                cx,
                            );
                            p.act(Action::ToggleLyrics, w, cx);
                            step = 1;
                            return false;
                        }
                        if !p.lyrics.open {
                            return true;
                        }
                        match &p.lyrics.state {
                            State::Loading | State::LoadingGenius { .. } => return false,
                            State::Ready { verses: parts, .. } => {
                                if p.lyrics.scroll.bounds().size.height < px(160.)
                                    || p.lyrics.scroll.bounds().size.width < px(250.)
                                {
                                    println!(
                                        "Empty lyrics area {:?} in window {:?}",
                                        p.lyrics.scroll.bounds(),
                                        w.viewport_size()
                                    );
                                    return true;
                                }
                                println!(
                                    "Window {:?}, lyrics viewport {:?}, scroll {:?}",
                                    w.viewport_size(),
                                    p.lyrics.scroll.bounds().size,
                                    p.lyrics.scroll.max_offset()
                                );
                                assert!(p.lyrics.state.synced());
                                assert!(parts.len() > 15);
                                let middle = parts.len() / 2;
                                let seconds = f64::from(parts[middle].timing.unwrap().0) / 1000.;
                                let fraction = seconds / p.playback.duration;
                                if step == 1 {
                                    p.act(Action::Playback(Control::Seek(fraction)), w, cx);
                                    assert_eq!(
                                        p.lyrics.state.cursor(p.display_position()),
                                        Some((middle, true))
                                    );
                                    step = 2;
                                    return false;
                                }
                                if step == 2 {
                                    assert!(p.lyrics.scroll.destination() < px(0.));
                                    let line = p.lyrics.scroll.bounds_for_item(middle).unwrap();
                                    let center = line.center().y + p.lyrics.scroll.destination();
                                    assert!(
                                        (center - p.lyrics.scroll.bounds().center().y).abs()
                                            < px(1.)
                                    );
                                    assert!(p.lyrics.scroll_key("home", w, cx));
                                    assert!(p.lyrics.detached());
                                    assert_eq!(p.lyrics.scroll.destination(), px(0.));
                                    step = 3;
                                    return false;
                                }
                                if step == 3 {
                                    assert!(p.lyrics.detached());
                                    assert_eq!(p.lyrics.scroll.destination(), px(0.));
                                    p.act(Action::FollowLyrics, w, cx);
                                    step = 4;
                                    return false;
                                }
                                assert!(!p.lyrics.detached());
                                if step == 4 {
                                    assert!(p.lyrics.scroll.destination() < px(0.));
                                    p.slider_drag = Some(SliderDrag::Seek(Bounds::default(), 0.));
                                    assert_eq!(p.display_position(), 0.);
                                    p.slider_drag = None;
                                    assert_eq!(
                                        p.lyrics.state.cursor(p.display_position()),
                                        Some((middle, true))
                                    );
                                }
                                assert!(p.lyrics.scroll_key("pagedown", w, cx));
                                assert!(p.lyrics.scroll.destination() < px(0.));
                                assert!(p.lyrics.scroll_key("home", w, cx));
                                assert_eq!(p.lyrics.scroll.destination(), px(0.));
                            }
                            State::Failed | State::Instrumental => {
                                println!("LRCLIB unavailable or instrumental in step {step}");
                                return true;
                            }
                            State::Missing => {
                                println!("No match in step {step}");
                                return true;
                            }
                        }
                        if step == 4 {
                            p.act(Action::ToggleLyrics, w, cx);
                            assert!(p.page == Page::Library && !p.lyrics.open);
                            p.act(Action::Show(Page::NowPlaying), w, cx);
                            p.act(Action::ToggleLyrics, w, cx);
                            assert!(matches!(p.lyrics.state, State::Ready { .. }));
                            assert!(!p.lyrics.detached());
                            // Skip a song before its debounce expires. No stale request
                            // or old scroll position should survive the second switch.
                            p.update_playback(song("1_3", "Серега Пират", "Маша"), w, cx);
                            p.update_playback(song("1_2", "MAYOT", "High"), w, cx);
                            assert!(matches!(p.lyrics.state, State::Loading));
                            assert_eq!(p.lyrics.scroll.destination(), px(0.));
                            assert_eq!(p.lyrics.query.as_ref().unwrap().title, "High");
                            step = 5;
                            return false;
                        }
                        p.act(Action::ToggleLyrics, w, cx);
                        ok.set(!p.lyrics.open && p.page == Page::NowPlaying);
                        true
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        })
        .detach();
    });
    for _ in 0..40 {
        if std::fs::remove_dir_all(&dir).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(passed.get());
}
