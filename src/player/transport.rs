use super::*;

// Reserve equal space on both sides so the play button stays centered.
const SIDE_MIN: Pixels = px(224.);
pub(super) const VOLUME_LABEL_WIDTH: Pixels = px(42.);

pub(super) struct ControlHint(pub(super) &'static str);

impl Render for ControlHint {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = crate::theme::palette(cx);
        div()
            .bg(rgb(colors.stroke))
            .rounded(px(tokens::R_XS))
            .px(px(10.))
            .py(px(6.))
            .font_family(FONT_FAMILY)
            .text_size(type_size::META)
            .text_color(rgb(colors.text))
            .child(self.0)
    }
}

fn library_shortcut(state: SaveState) -> (Icon, &'static str, Option<Action>) {
    use SaveState::*;
    match state {
        Ready | Failed => (
            Icon::Add,
            "Добавить в мою музыку",
            Some(Action::Library(LibraryAction::Add)),
        ),
        Saved | RemoveFailed => (
            Icon::Saved,
            "Удалить из моей музыки",
            Some(Action::AskRemove(LibrarySlot::Transport)),
        ),
        Removed | RestoreFailed => (
            Icon::Restore,
            "Восстановить в моей музыке",
            Some(Action::Library(LibraryAction::Restore)),
        ),
        Saving => (Icon::Pending, "Добавляем…", None),
        Removing => (Icon::Pending, "Удаляем…", None),
        Restoring => (Icon::Pending, "Восстанавливаем…", None),
        SavedReadonly => (Icon::Saved, "В моей музыке · удаление недоступно", None),
        Unavailable => (Icon::Add, "Добавление недоступно", None),
    }
}

fn repeat_icon(mode: Option<Repeat>) -> (Icon, &'static str) {
    match mode {
        Some(Repeat::None) => (Icon::Repeat, "Включить повтор плейлиста"),
        Some(Repeat::Queue) => (Icon::Repeat, "Повтор плейлиста · переключить на один трек"),
        Some(Repeat::Audio) => (Icon::RepeatOne, "Повтор трека · выключить повтор"),
        None => (Icon::Repeat, "Повтор недоступен"),
    }
}

#[cfg(test)]
#[test]
fn transport_buttons_use_the_current_library_state() {
    use SaveState::*;
    assert_eq!(library_shortcut(Ready).0, Icon::Add);
    assert_eq!(library_shortcut(Saved).0, Icon::Saved);
    assert_eq!(library_shortcut(Removed).0, Icon::Restore);
    assert_eq!(library_shortcut(Saving).0, Icon::Pending);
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
}

#[test]
fn transport_icons_reflect_playback() {
    assert_eq!(Icon::playback(true), Icon::Pause);
    assert_eq!(Icon::playback(false), Icon::Play);
    assert_eq!(repeat_icon(Some(Repeat::Audio)).0, Icon::RepeatOne);
    assert_eq!(repeat_icon(Some(Repeat::Queue)).0, Icon::Repeat);
    assert_eq!(speaker(0.), Icon::Muted);
    assert_eq!(speaker(0.1), Icon::VolumeQuiet);
    assert_eq!(speaker(0.5), Icon::VolumeLow);
    assert_eq!(speaker(1.), Icon::VolumeHigh);
}

fn bar_icon(
    id: &'static str,
    icon: Icon,
    hint: &'static str,
    action: Option<Action>,
    active: bool,
    cx: &Context<Player>,
) -> Animated {
    let colors = palette(cx);
    let color = match icon {
        Icon::Saved => colors.mark,
        _ if action.is_none() => colors.disabled,
        Icon::Add | Icon::Restore => colors.mark,
        _ if active => colors.mark,
        _ => colors.muted,
    };
    div()
        .id(id)
        .animated()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(36.))
        .rounded(px(10.))
        .when(active, |el| el.bg(rgb(colors.tint)))
        .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
        .when_some(action, |el, action| {
            el.cursor_pointer()
                .smooth_hover(move |style| {
                    style.bg(rgb(if active {
                        colors.tint_hover
                    } else {
                        colors.stroke
                    }))
                })
                .on_click(cx.listener(move |player, _, window, cx| player.act(action, window, cx)))
        })
        .child(icon.render(22., color))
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

fn speaker(volume: f64) -> Icon {
    if volume <= 0. {
        Icon::Muted
    } else if volume < 0.34 {
        Icon::VolumeQuiet
    } else if volume < 0.67 {
        Icon::VolumeLow
    } else {
        Icon::VolumeHigh
    }
}

impl Player {
    // Save once per drag, including if focus is lost before mouse-up.
    pub(super) fn finish_drag(&mut self) -> Option<SliderDrag> {
        let drag = self.slider_drag.take();
        if matches!(drag, Some(SliderDrag::Volume(_)))
            && let Some(level) = self.playback.volume
        {
            let previous = self.preferences;
            self.preferences.remember_volume(level);
            if previous != self.preferences {
                self.save_preferences();
            }
        }
        drag
    }

    pub(super) fn release_slider(&mut self, x: Pixels, cx: &mut Context<Self>) {
        self.drag_slider(x, cx);
        if let Some(SliderDrag::Seek(_, fraction)) = self.finish_drag() {
            let current = self.native.as_ref().and_then(|n| n.deck.current());
            let shown = self.playback.track.as_ref().and_then(|t| t.id.as_ref());
            if current.is_some_and(|r| Some(&r.track.id) == shown) && self.playback.can_seek {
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
            self.playback.volume = Some(level);
            self.send_control(Control::Volume(level));
            cx.notify();
        }
    }

    fn transport_track(&self, cx: &Context<Self>) -> Div {
        let colors = crate::theme::palette(cx);
        let left = div().flex_1().min_w(SIDE_MIN).flex().overflow_hidden();
        let Some(track) = &self.playback.track else {
            return left
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .size(px(50.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(rgb(colors.elevated))
                        .rounded(px(tokens::R_XS))
                        .text_color(rgb(colors.muted))
                        .child(Icon::Music.render(24., colors.muted)),
                )
                .child(
                    div()
                        .text_size(type_size::BODY)
                        .text_color(rgb(colors.muted))
                        .child("Трек не выбран"),
                );
        };
        let title = links::title(
            div()
                .text_ellipsis()
                .text_size(type_size::BODY)
                .font_weight(FontWeight::SEMIBOLD),
            &track.title,
            track.explicit,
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
                        .h(px(32.))
                        .px(px(8.)),
                    )
                    .child(
                        button(
                            "bar-cancel-remove",
                            "Отмена",
                            Action::CancelRemove,
                            false,
                            cx,
                        )
                        .h(px(32.))
                        .px(px(8.)),
                    ),
            );
        }
        let error = match track.save {
            SaveState::Failed => Some("Не добавлено"),
            SaveState::RemoveFailed => Some("Не удалено"),
            SaveState::RestoreFailed => Some("Не восстановлено"),
            _ => None,
        };
        let (icon, hint, action) = library_shortcut(track.save);
        let action = action.filter(|_| track.id.is_some());
        left.items_center()
            .gap(px(10.))
            .child(
                album_cover(self.cover.clone(), 54., colors)
                    .id("bar-cover")
                    .animated()
                    .hover_effect(|el, t| el.opacity(1. - 0.2 * t))
                    .cursor_pointer()
                    .tooltip(|_, cx| cx.new(|_| ControlHint("Сейчас играет")).into())
                    .on_click(
                        cx.listener(|p, _, w, cx| p.act(Action::Show(Page::NowPlaying), w, cx)),
                    ),
            )
            .child(
                ui::track_labels()
                    .max_w(px(264.))
                    .child(title)
                    .child(links::artists(
                        div()
                            .text_size(type_size::META)
                            .text_color(rgb(if error.is_some() {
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
            .child(bar_icon("bar-library", icon, hint, action, false, cx))
    }

    pub(super) fn display_position(&self) -> f64 {
        match self.slider_drag {
            Some(SliderDrag::Seek(_, value)) => value * self.playback.duration,
            _ => self.playback.position,
        }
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
        let position = self.display_position();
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
            .items_center()
            .px(px(20.))
            .rounded(px(tokens::R_LG))
            .bg(rgb(colors.panel))
            .gap(px(12.))
            .child(self.transport_track(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(3.))
                    .w(relative(0.39))
                    .max_w(px(600.))
                    .min_w(px(246.))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(7.))
                            .child(bar_icon(
                                "shuffle",
                                Icon::Shuffle,
                                shuffle_hint,
                                playback
                                    .shuffled
                                    .map(|_| Action::Playback(Control::Shuffle)),
                                playback.shuffled == Some(true),
                                cx,
                            ))
                            .child(transport_button(
                                "previous",
                                Icon::Previous,
                                Control::Previous,
                                playback.can_skip,
                                false,
                                cx,
                            ))
                            .child(transport_button(
                                "play",
                                Icon::playback(playback.playing),
                                Control::Toggle,
                                playback.can_toggle,
                                true,
                                cx,
                            ))
                            .child(transport_button(
                                "next",
                                Icon::Next,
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
                        ui::numeric_label()
                            .flex()
                            .items_center()
                            .w_full()
                            .gap(px(8.))
                            .text_color(rgb(colors.muted))
                            .child(div().min_w(px(44.)).flex_none().child(elapsed))
                            .child(
                                level_bar(
                                    "seek",
                                    position / playback.duration.max(0.001),
                                    playback.can_seek,
                                    cx,
                                )
                                .flex_1(),
                            )
                            .child(
                                div()
                                    .min_w(px(44.))
                                    .flex_none()
                                    .text_right()
                                    .child(duration),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(SIDE_MIN)
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        bar_icon(
                            "bar-lyrics",
                            Icon::Lyrics,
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
                    .child(
                        bar_icon(
                            "bar-queue",
                            Icon::Queue,
                            if self.queue.is_some()
                                && self.page == Page::NowPlaying
                                && !self.lyrics.open
                            {
                                "Закрыть очередь"
                            } else {
                                "Открыть очередь"
                            },
                            playback.track.as_ref().map(|_| Action::ToggleQueue),
                            self.page == Page::NowPlaying
                                && self.queue.is_some()
                                && !self.lyrics.open,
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
                    .child(level_bar("volume", volume, playback.volume.is_some(), cx).w(px(66.)))
                    .child(
                        ui::numeric_label()
                            .w(VOLUME_LABEL_WIDTH)
                            .flex_none()
                            .text_right()
                            .text_color(rgb(colors.muted))
                            .child(playback.volume.map_or_else(
                                || "—".into(),
                                |value| format!("{}%", (value * 100.).round() as u32),
                            )),
                    ),
            )
    }
}

fn transport_button(
    id: &'static str,
    icon: Icon,
    control: Control,
    enabled: bool,
    primary: bool,
    cx: &Context<Player>,
) -> Animated {
    let colors = crate::theme::palette(cx);
    let color = if enabled && primary {
        colors.on_action
    } else if enabled {
        colors.text
    } else {
        colors.disabled
    };
    div()
        .id(id)
        .animated()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .size(px(if primary { 46. } else { 38. }))
        .when(primary, |element| {
            element.bg(rgb(if enabled {
                colors.action
            } else {
                colors.stroke
            }))
        })
        .tooltip(move |_, cx| {
            cx.new(|_| {
                ControlHint(match control {
                    Control::Previous => "Предыдущий трек",
                    Control::Next => "Следующий трек",
                    _ if icon == Icon::Pause => "Пауза  ·  Пробел",
                    _ => "Воспроизвести  ·  Пробел",
                })
            })
            .into()
        })
        .when(enabled, |element| {
            element
                .cursor_pointer()
                .smooth_hover(move |style| {
                    style.bg(rgb(if primary {
                        colors.action_hover
                    } else {
                        colors.stroke
                    }))
                })
                .on_click(cx.listener(move |player, _, window, cx| {
                    player.act(Action::Playback(control), window, cx)
                }))
        })
        .hover_effect(move |el, t| {
            let edge = if primary { 25. } else { 23. };
            el.child(icon.render(edge + if enabled { 2. * t } else { 0. }, color))
        })
}

fn level_bar(id: &'static str, value: f64, enabled: bool, cx: &Context<Player>) -> Animated {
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
        .id(id)
        .animated()
        .hover_effect(move |el, hover| {
            let t = if enabled { hover } else { 0. };
            let height = 6. + t * 2.;
            let thumb = 10. + t * 4.;
            let ratio = relative(value.clamp(0., 1.) as f32);
            el.child(
                div()
                    .w_full()
                    .h(px(height))
                    .rounded_full()
                    .bg(rgb(colors.stroke))
                    .relative()
                    .child(
                        div()
                            .w(ratio)
                            .h_full()
                            .rounded_full()
                            .bg(rgb(colors.progress)),
                    )
                    .when(enabled, |bar| {
                        bar.child(
                            div()
                                .absolute()
                                .left(ratio)
                                .ml(px(-thumb / 2.))
                                .top(px((height - thumb) / 2.))
                                .size(px(thumb))
                                .rounded_full()
                                .bg(rgb(colors.progress)),
                        )
                    }),
            )
        })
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
