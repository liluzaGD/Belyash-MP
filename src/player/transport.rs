use super::*;

pub(super) struct ControlHint(pub(super) &'static str);

impl Render for ControlHint {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = crate::theme::palette(cx);
        div()
            .bg(rgb(colors.stroke))
            .rounded(px(7.))
            .px(px(10.))
            .py(px(6.))
            .font_family("Segoe UI")
            .text_size(px(13.))
            .text_color(rgb(colors.text))
            .child(self.0)
    }
}

fn library_shortcut(state: SaveState) -> (&'static str, &'static str, Option<Action>) {
    use SaveState::*;
    match state {
        Ready | Failed => (
            "+",
            "Добавить в мою музыку",
            Some(Action::Library(LibraryAction::Add)),
        ),
        Saved | RemoveFailed => (
            "−",
            "Удалить из моей музыки",
            Some(Action::AskRemove(LibrarySlot::Transport)),
        ),
        Removed | RestoreFailed => (
            "↶",
            "Восстановить в моей музыке",
            Some(Action::Library(LibraryAction::Restore)),
        ),
        Saving => ("…", "Добавляем…", None),
        Removing => ("…", "Удаляем…", None),
        Restoring => ("…", "Восстанавливаем…", None),
        SavedReadonly => ("✓", "В моей музыке · удаление недоступно", None),
        Unavailable => ("+", "Добавление недоступно", None),
    }
}

fn repeat_icon(mode: Option<Repeat>) -> (&'static str, &'static str) {
    match mode {
        Some(Repeat::None) => ("\u{e8ee}", "Включить повтор плейлиста"),
        Some(Repeat::Queue) => ("\u{e8ee}", "Повтор плейлиста · переключить на один трек"),
        Some(Repeat::Audio) => ("\u{e8ed}", "Повтор трека · выключить повтор"),
        None => ("\u{e8ee}", "Повтор недоступен"),
    }
}

#[cfg(test)]
#[test]
fn transport_buttons_use_the_current_library_state() {
    use SaveState::*;
    assert!(matches!(
        library_shortcut(Ready).2,
        Some(Action::Library(LibraryAction::Add))
    ));
    assert!(matches!(
        library_shortcut(Saved).2,
        Some(Action::AskRemove(LibrarySlot::Transport))
    ));
    assert!(matches!(
        library_shortcut(Removed).2,
        Some(Action::Library(LibraryAction::Restore))
    ));
    for state in [Saving, Removing, Restoring, SavedReadonly, Unavailable] {
        assert!(library_shortcut(state).2.is_none());
    }
    assert_ne!(
        repeat_icon(Some(Repeat::Audio)).0,
        repeat_icon(Some(Repeat::Queue)).0
    );
}

fn bar_icon(
    id: &'static str,
    glyph: &'static str,
    hint: &'static str,
    action: Option<Action>,
    active: bool,
    cx: &Context<Player>,
) -> gpui::Stateful<Div> {
    let colors = crate::theme::palette(cx);
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(36.))
        .rounded_full()
        .font_family(CONTROL_FONT)
        .text_size(px(18.))
        .text_color(rgb(if action.is_some() {
            colors.muted
        } else {
            colors.disabled
        }))
        .when(active, |el| {
            el.bg(rgb(colors.tint)).text_color(rgb(colors.mark))
        })
        .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
        .when_some(action, |el, action| {
            el.cursor_pointer()
                .hover(move |style| {
                    style
                        .bg(rgb(if active {
                            colors.tint_hover
                        } else {
                            colors.stroke
                        }))
                        .text_color(rgb(colors.text))
                })
                .on_click(cx.listener(move |player, _, window, cx| player.act(action, window, cx)))
        })
        .child(if matches!(glyph, "+" | "−") {
            sign(
                glyph == "+",
                if action.is_some() {
                    colors.mark
                } else {
                    colors.muted
                },
            )
            .into_any_element()
        } else {
            glyph.into_any_element()
        })
}

// Center both strokes geometrically, independent of the text baseline.
pub(super) fn sign(plus: bool, color: u32) -> Div {
    div()
        .relative()
        .flex_none()
        .size(px(14.))
        .child(
            div()
                .absolute()
                .left(px(0.))
                .top(px(6.))
                .w(px(14.))
                .h(px(2.))
                .rounded_full()
                .bg(rgb(color)),
        )
        .when(plus, |el| {
            el.child(
                div()
                    .absolute()
                    .left(px(6.))
                    .top(px(0.))
                    .w(px(2.))
                    .h(px(14.))
                    .rounded_full()
                    .bg(rgb(color)),
            )
        })
}

fn slider_at(bar: Bounds<Pixels>, x: Pixels) -> f64 {
    let ratio = f32::from(x - bar.left()) / f32::from(bar.size.width).max(1.);
    f64::from(ratio.clamp(0., 1.))
}

fn volume_at(bar: Bounds<Pixels>, x: Pixels) -> f64 {
    (slider_at(bar, x) * 100.).round() / 100.
}

#[test]
fn seek_is_precise_even_for_long_tracks_and_clamps_at_both_ends() {
    let bar = Bounds::new(gpui::point(px(10.), px(4.)), gpui::size(px(800.), px(4.)));
    assert_eq!(slider_at(bar, px(-10.)), 0.);
    assert!((slider_at(bar, px(411.)) * 800. - 401.).abs() < 0.001);
    assert_eq!(slider_at(bar, px(950.)), 1.);
}

#[test]
fn drag_volume_rounds_to_percent_and_clamps_outside_the_slider() {
    let bar = Bounds::new(gpui::point(px(10.), px(4.)), gpui::size(px(80.), px(4.)));
    assert_eq!(volume_at(bar, px(-20.)), 0.);
    assert_eq!(volume_at(bar, px(10.)), 0.);
    assert_eq!(volume_at(bar, px(19.)), 0.11);
    assert_eq!(volume_at(bar, px(50.)), 0.5);
    assert_eq!(volume_at(bar, px(95.)), 1.);
}

fn speaker(volume: f64) -> &'static str {
    if volume <= 0. {
        "\u{e74f}"
    } else if volume < 0.34 {
        "\u{e993}"
    } else if volume < 0.67 {
        "\u{e994}"
    } else {
        "\u{e995}"
    }
}

impl Player {
    pub(super) fn release_slider(&mut self, x: Pixels, cx: &mut Context<Self>) {
        self.drag_slider(x, cx);
        if let Some(SliderDrag::Seek(_, fraction)) = self.slider_drag.take() {
            let current = self.native.as_ref().and_then(|n| n.deck.current());
            let shown = self.playback.track.as_ref().and_then(|t| t.id.as_ref());
            if current.is_some_and(|r| Some(&r.track.id) == shown) && self.playback.can_seek {
                self.playback.position = fraction * self.playback.duration;
                self.send_control(Control::Seek(fraction));
            }
            cx.notify();
        }
    }

    pub(super) fn drag_slider(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if let Some(SliderDrag::Seek(bar, value)) = &mut self.slider_drag {
            *value = slider_at(*bar, x);
            cx.notify();
            return;
        }
        let Some(SliderDrag::Volume(bar)) = self.slider_drag else {
            return;
        };
        let level = volume_at(bar, x);
        if self.playback.volume != Some(level) {
            if level > 0. {
                self.last_volume = level;
            }
            self.playback.volume = Some(level);
            self.send_control(Control::Volume(level));
            cx.notify();
        }
    }

    fn transport_track(&self, cx: &Context<Self>) -> Div {
        let colors = crate::theme::palette(cx);
        let left = div().flex_1().min_w(px(0.)).flex().overflow_hidden();
        let Some(track) = &self.playback.track else {
            return left;
        };
        let title = links::title(
            div()
                .text_ellipsis()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD),
            &track.title,
            track.id.as_deref(),
            cx,
        );
        if self.confirming_removal(track, LibrarySlot::Transport) {
            return left.flex_col().gap(px(3.)).child(title).child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        button(
                            "bar-confirm-remove",
                            "Удалить",
                            Action::Library(LibraryAction::Remove),
                            true,
                            cx,
                        )
                        .h(px(26.))
                        .px(px(8.))
                        .text_size(px(12.)),
                    )
                    .child(
                        button(
                            "bar-cancel-remove",
                            "Отмена",
                            Action::CancelRemove,
                            false,
                            cx,
                        )
                        .h(px(26.))
                        .px(px(8.))
                        .text_size(px(12.)),
                    ),
            );
        }
        let error = match track.save {
            SaveState::Failed => Some("Не добавлено"),
            SaveState::RemoveFailed => Some("Не удалено"),
            SaveState::RestoreFailed => Some("Не восстановлено"),
            _ => None,
        };
        let (glyph, hint, action) = library_shortcut(track.save);
        let action = action.filter(|_| track.id.is_some());
        left.items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .max_w(px(165.))
                    .child(title)
                    .child(links::artists(
                        div().text_size(px(12.)).text_color(rgb(if error.is_some() {
                            colors.danger
                        } else {
                            colors.muted
                        })),
                        error.unwrap_or(&track.artist),
                        &track.credits,
                        track.id.as_deref().filter(|_| error.is_none()),
                        cx,
                    )),
            )
            .child(
                bar_icon("bar-library", glyph, hint, action, action.is_some(), cx)
                    .font_family("Segoe UI")
                    .text_size(px(22.)),
            )
    }

    pub(super) fn transport(&self, cx: &Context<Self>) -> Div {
        let colors = crate::theme::palette(cx);
        let playback = &self.playback;
        let shuffle_hint = match playback.shuffled {
            Some(false) => "Перемешать",
            Some(true) => "Выключить перемешивание",
            None => "Перемешивание недоступно",
        };
        let (repeat, repeat_hint) = repeat_icon(playback.repeat);
        let position = match self.slider_drag {
            Some(SliderDrag::Seek(_, value)) => value * playback.duration,
            _ => playback.position,
        };
        let elapsed = clock(position);
        let duration = if playback.duration > 0.0 {
            clock(playback.duration).into()
        } else {
            SharedString::from("–:––")
        };
        let volume = playback.volume.unwrap_or(0.0);

        div()
            .h(px(TRANSPORT))
            .flex_none()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(7.))
            .px(px(25.))
            .border_t_1()
            .border_color(rgb(colors.stroke))
            .bg(rgb(colors.panel))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .text_size(px(12.))
                    .text_color(rgb(colors.muted))
                    .child(div().w(px(42.)).child(elapsed))
                    .child(
                        level_bar(
                            "seek",
                            position / playback.duration.max(0.001),
                            playback.can_seek,
                            cx,
                        )
                        .flex_1(),
                    )
                    .child(div().w(px(42.)).text_right().child(duration)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(self.transport_track(cx))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(7.))
                            .child(bar_icon(
                                "shuffle",
                                "\u{e8b1}",
                                shuffle_hint,
                                playback
                                    .shuffled
                                    .map(|_| Action::Playback(Control::Shuffle)),
                                playback.shuffled == Some(true),
                                cx,
                            ))
                            .child(transport_button(
                                "previous",
                                "\u{e892}",
                                Control::Previous,
                                playback.can_skip,
                                false,
                                cx,
                            ))
                            .child(transport_button(
                                "play",
                                if playback.playing {
                                    "\u{e769}"
                                } else {
                                    "\u{e768}"
                                },
                                Control::Toggle,
                                playback.can_toggle,
                                true,
                                cx,
                            ))
                            .child(transport_button(
                                "next",
                                "\u{e893}",
                                Control::Next,
                                playback.can_skip,
                                false,
                                cx,
                            ))
                            .child(bar_icon(
                                "repeat",
                                repeat,
                                repeat_hint,
                                playback.repeat.map(|_| Action::Playback(Control::Repeat)),
                                matches!(playback.repeat, Some(Repeat::Queue | Repeat::Audio)),
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(184.))
                            .flex()
                            .justify_end()
                            .items_center()
                            .gap(px(7.))
                            .child(
                                bar_icon(
                                    "bar-lyrics",
                                    "\u{e720}",
                                    if self.lyrics.open {
                                        "Закрыть текст"
                                    } else {
                                        "Текст песни"
                                    },
                                    playback.track.as_ref().map(|_| Action::ToggleLyrics),
                                    self.lyrics.open,
                                    cx,
                                )
                                .size(px(32.)),
                            )
                            .children(playback.volume.map(|_| {
                                bar_icon(
                                    "mute",
                                    speaker(volume),
                                    if volume > 0. {
                                        "Выключить звук"
                                    } else {
                                        "Включить звук"
                                    },
                                    Some(Action::Mute),
                                    false,
                                    cx,
                                )
                                .size(px(32.))
                            }))
                            .child(
                                level_bar("volume", volume, playback.volume.is_some(), cx)
                                    .w(px(66.)),
                            )
                            .child(
                                div()
                                    .w(px(33.))
                                    .text_right()
                                    .text_size(px(11.))
                                    .text_color(rgb(colors.muted))
                                    .child(playback.volume.map_or_else(
                                        || "—".into(),
                                        |value| format!("{}%", (value * 100.).round() as u32),
                                    )),
                            ),
                    ),
            )
    }
}

fn transport_button(
    id: &'static str,
    label: &'static str,
    control: Control,
    enabled: bool,
    primary: bool,
    cx: &Context<Player>,
) -> gpui::Stateful<Div> {
    let colors = crate::theme::palette(cx);
    let color = if enabled && primary {
        colors.ink
    } else if enabled {
        colors.text
    } else {
        colors.disabled
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .size(px(if primary { 49. } else { 40. }))
        .font_family(CONTROL_FONT)
        .text_size(px(20.))
        .text_color(rgb(color))
        .when(primary, |element| {
            element.bg(rgb(if enabled {
                colors.accent
            } else {
                colors.stroke
            }))
        })
        .when(enabled, |element| {
            element
                .cursor_pointer()
                .hover(move |style| {
                    style.bg(rgb(if primary {
                        colors.accent_hover
                    } else {
                        colors.stroke
                    }))
                })
                .on_click(cx.listener(move |player, _, window, cx| {
                    player.act(Action::Playback(control), window, cx)
                }))
        })
        .child(label)
}

fn level_bar(
    id: &'static str,
    value: f64,
    enabled: bool,
    cx: &Context<Player>,
) -> gpui::Stateful<Div> {
    let colors = crate::theme::palette(cx);
    let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let bar_bounds = bounds.clone();
    let volume = id == "volume";
    div()
        .flex()
        .items_center()
        .h(px(19.))
        .min_w(px(0.))
        .on_children_prepainted(move |children, _, _| {
            if let Some(child) = children.first() {
                bar_bounds.set(*child);
            }
        })
        .child(
            div()
                .w_full()
                .h(px(4.))
                .rounded_full()
                .bg(rgb(colors.stroke))
                .relative()
                .child(
                    div()
                        .w(relative(value.clamp(0., 1.) as f32))
                        .h_full()
                        .rounded_full()
                        .bg(rgb(colors.mark)),
                )
                .when(enabled, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left(relative(value.clamp(0., 1.) as f32))
                            .ml(px(-5.))
                            .top(px(-3.))
                            .size(px(10.))
                            .rounded_full()
                            .bg(rgb(colors.mark)),
                    )
                }),
        )
        .id(id)
        .when(enabled, |element| {
            element.cursor_pointer().on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |player, event: &gpui::MouseDownEvent, _, cx| {
                    let bar = bounds.get();
                    if bar.size.width > px(0.) {
                        player.slider_drag = Some(if volume {
                            SliderDrag::Volume(bar)
                        } else {
                            SliderDrag::Seek(bar, value)
                        });
                        player.drag_slider(event.position.x, cx);
                    }
                }),
            )
        })
}
