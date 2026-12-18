use super::*;
use crate::{
    genius::{Genius, Query},
    web_auth::AuthView,
};

#[derive(Default)]
pub(super) struct Lyrics {
    pub open: bool,
    query: Option<Query>,
    state: State,
    scroll: gpui::ScrollHandle,
    previous_focus: Option<FocusHandle>,
    task: Option<Task<()>>,
}

#[derive(Default)]
enum State {
    #[default]
    Loading,
    Ready(Vec<Verse>),
    Missing,
    Failed,
}

struct Verse {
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
                    heading: false,
                    text: lines.join("\n").into(),
                });
                lines.clear();
            }
            if heading {
                result.push(Verse {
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

impl Lyrics {
    pub fn scroll_key(&self, key: &str) -> bool {
        let mut offset = self.scroll.offset();
        let page = self.scroll.bounds().size.height * 0.85;
        let bottom = -self.scroll.max_offset().y;
        offset.y = match key {
            "up" => offset.y + px(56.),
            "down" => offset.y - px(56.),
            "pageup" => offset.y + page,
            "pagedown" => offset.y - page,
            "home" => px(0.),
            "end" => bottom,
            _ => return false,
        }
        .max(bottom)
        .min(px(0.));
        self.scroll.set_offset(offset);
        true
    }

    pub fn close(&mut self) {
        self.open = false;
        self.task = None;
        self.previous_focus = None;
    }
}

impl Player {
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
            if !matches!(self.lyrics.state, State::Ready(_)) {
                self.load_lyrics(window, cx);
            }
        }
    }

    pub(super) fn load_lyrics(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(track) = self.playback.track.as_ref().filter(|_| self.lyrics.open) else {
            self.lyrics = Lyrics::default();
            return;
        };
        let query = Query {
            title: track.title.trim().chars().take(240).collect(),
            artist: track.artist.trim().chars().take(240).collect(),
        };
        self.lyrics.task = None;
        self.lyrics.query = Some(query.clone());
        self.lyrics.scroll = Default::default();
        if query.title.is_empty() || query.artist.is_empty() {
            self.lyrics.state = State::Missing;
            return;
        }
        self.lyrics.state = State::Loading;
        let generation = self.generation;
        let timer = cx.background_executor().clone();
        let dir = self
            .profile
            .clone()
            .or_else(|| crate::theme::app_dir().ok())
            .map(|p| p.join("Genius"));
        self.lyrics.task = Some(cx.spawn_in(window, async move |entity, cx| {
            // Like VK login, WebView2 creation pumps messages. Never create it
            // inside an entity/window update, or borrow the player across it.
            timer.timer(Duration::from_millis(180)).await;
            let current = |p: &Player| {
                p.generation == generation
                    && p.lyrics.open
                    && p.lyrics.query.as_ref() == Some(&query)
            };
            let Ok(Some(parent)) =
                entity.update_in(cx, |p, w, _| current(p).then(|| AuthView::parent(w)))
            else {
                return;
            };
            let web = parent.and_then(|parent| {
                let dir = dir.ok_or_else(|| anyhow::anyhow!("No local data folder"))?;
                Genius::new(parent, &dir)
            });
            let state = match web {
                Ok(web) => match web.load(&query, &timer).await {
                    Ok(Some(text)) => State::Ready(verses(&text)),
                    Ok(None) => State::Missing,
                    Err(_) => State::Failed,
                },
                Err(_) => State::Failed,
            };
            let _ = entity.update_in(cx, |p, _, cx| {
                if current(p) {
                    p.lyrics.state = state;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn lyrics_content(&self, window: &Window, cx: &Context<Self>) -> Div {
        let colors = palette(cx);
        let Some(track) = &self.playback.track else {
            return div();
        };
        let viewport = window.viewport_size();
        let edge = ((f32::from(viewport.width) - SIDEBAR) * 0.275)
            .min(f32::from(viewport.height) - HEADER - TRANSPORT - 194.)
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
                    .text_size(px(22.))
                    .line_height(px(27.))
                    .line_clamp(2)
                    .child(track.title.clone()),
            )
            .child(
                div()
                    .text_size(px(15.))
                    .text_color(rgb(colors.muted))
                    .line_clamp(2)
                    .child(track.artist.clone()),
            )
            .child(
                div()
                    .mt(px(9.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(13.))
                    .text_color(rgb(colors.mark))
                    .child(div().font_family(CONTROL_FONT).child("\u{e720}"))
                    .child("Genius"),
            );
        let mut body = div().flex().flex_1().min_w(px(0.)).h_full();
        if let State::Ready(verses) = &self.lyrics.state {
            body = body.child(
                div()
                    .id("lyrics-scroll")
                    .track_scroll(&self.lyrics.scroll)
                    .h_full()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .pb(px(50.))
                    .pr(px(10.))
                    .children(verses.iter().enumerate().map(|(i, v)| {
                        let block = div().flex_none().w_full().child(v.text.clone());
                        if v.heading {
                            block
                                .mt(px(if i == 0 { 0. } else { 22. }))
                                .mb(px(6.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(colors.mark))
                                .text_size(px(15.))
                                .line_height(px(23.))
                        } else {
                            block
                                .mt(px(if i > 0 && !verses[i - 1].heading {
                                    16.
                                } else {
                                    0.
                                }))
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(if edge < 185. { 18. } else { 21. }))
                                .line_height(px(if edge < 185. { 28. } else { 33. }))
                        }
                    })),
            );
        } else {
            let message = match self.lyrics.state {
                State::Loading => "Ищем текст на Genius…",
                State::Missing => "На Genius не нашлось текста для этой песни.",
                _ => "Не удалось загрузить текст с Genius.",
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
                .when(!matches!(self.lyrics.state, State::Loading), |el| {
                    el.child(button(
                        "lyrics-retry",
                        "Попробовать ещё раз",
                        Action::RetryLyrics,
                        true,
                        cx,
                    ))
                });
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
                    .child(body),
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

#[cfg(test)]
#[test]
#[ignore = "opens a hidden GPUI player and queries two real songs on Genius"]
fn genius_live_search() {
    fn song(id: &str, artist: &str, title: &str) -> Playback {
        Playback {
            track: Some(Track {
                id: Some(id.into()),
                title: title.into(),
                artist: artist.into(),
                cover: None,
                credits: vec![],
                library_id: None,
                save: SaveState::Ready,
            }),
            ..Default::default()
        }
    }
    let dir = std::env::temp_dir().join(format!("belyash-genius-{:016x}", fastrand::u64(..)));
    let data = dir.clone();
    let passed = Rc::new(Cell::new(false));
    let ok = passed.clone();
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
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
                        let mut p = Player::with_store(
                            w,
                            cx,
                            crate::auth::Store::at(data.join("test.bin")),
                        );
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
                                State::Loading => return false,
                                State::Ready(parts) => {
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
                                    assert!(p.lyrics.scroll_key("pagedown"));
                                    assert!(p.lyrics.scroll.offset().y < px(0.));
                                    assert!(p.lyrics.scroll_key("home"));
                                    assert_eq!(p.lyrics.scroll.offset().y, px(0.));
                                    let size = parts.iter().map(|v| v.text.len()).sum::<usize>();
                                    println!(
                                        "Genius result {step}, {} blocks, {size} bytes",
                                        parts.len()
                                    );
                                    if size < 70
                                        || parts.iter().any(|v| {
                                            v.text.contains("Contributors")
                                                || v.text.contains("Read More")
                                        })
                                    {
                                        return true;
                                    }
                                }
                                State::Failed => {
                                    println!("Genius unavailable in step {step}");
                                    return true;
                                }
                                State::Missing => {
                                    println!("No match in step {step}");
                                    return true;
                                }
                            }
                            if step == 1 {
                                p.act(Action::ToggleLyrics, w, cx);
                                assert!(p.page == Page::Library && !p.lyrics.open);
                                p.act(Action::Show(Page::NowPlaying), w, cx);
                                p.act(Action::ToggleLyrics, w, cx);
                                assert!(matches!(p.lyrics.state, State::Ready(_)));
                                p.update_playback(song("1_2", "MAYOT", "High"), w, cx);
                                assert!(matches!(p.lyrics.state, State::Loading));
                                step = 2;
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
