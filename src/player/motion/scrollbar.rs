//! The bar is a sibling of the clipped content. It must not be a scrollable
//! child: lyrics use exact child indices and uniform lists only paint visible rows.
use super::{ListScroll, Scroll, ScrollState, set_y, wheel};
use crate::theme::palette;
use gpui::{
    Bounds, CursorStyle, DispatchPhase, HitboxBehavior, Hsla, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, ScrollEvent, ScrollHandle, Styled,
    Window, canvas, fill, point, px, rgb, size,
};
use std::rc::Rc;

impl Scroll {
    pub(in crate::player) fn bar(&self) -> impl IntoElement + use<> {
        bar(self.handle.clone(), self.glide.clone(), false)
    }

    pub(in crate::player) fn inset_bar(&self) -> impl IntoElement + use<> {
        bar(self.handle.clone(), self.glide.clone(), true)
    }
}

impl ListScroll {
    pub(in crate::player) fn bar(&self) -> impl IntoElement + use<> {
        let handle = self.handle.0.borrow().base_handle.clone();
        bar(handle, self.glide.clone(), false)
    }
}

#[derive(Clone, Copy)]
struct Rail {
    bounds: Bounds<Pixels>,
    maximum: Pixels,
    thumb: Pixels,
    travel: Pixels,
    top: Pixels,
}

impl Rail {
    fn new(view: Bounds<Pixels>, maximum: Pixels, offset: Pixels, inset: bool) -> Option<Self> {
        let height = view.size.height;
        if maximum <= px(0.) || height <= px(12.) || view.size.width <= px(0.) {
            return None;
        }
        // Lists, settings and lyrics have a free outer margin. Navigation
        // and the login view extend to the edge and have internal padding.
        let (x, width) = if inset {
            (view.right() - px(12.), px(12.))
        } else {
            (view.right() + px(3.), px(16.))
        };
        let length = height - px(8.);
        let bounds = Bounds::new(point(x, view.top() + px(4.)), size(width, length));
        let thumb = (length * (height / (height + maximum)))
            .max(px(28.))
            .min(length * 0.9);
        let travel = length - thumb;
        let top = bounds.top() + travel * (-offset / maximum).clamp(0., 1.);
        Some(Self {
            bounds,
            maximum,
            thumb,
            travel,
            top,
        })
    }

    fn grab(&self, y: Pixels) -> Pixels {
        if (self.top..=self.top + self.thumb).contains(&y) {
            y - self.top
        } else {
            self.thumb * 0.5
        }
    }

    fn offset(&self, y: Pixels, grab: Pixels) -> Pixels {
        -self.maximum * ((y - self.bounds.top() - grab) / self.travel).clamp(0., 1.)
    }

    fn strip(&self, top: Pixels, width: Pixels, height: Pixels) -> Bounds<Pixels> {
        Bounds::new(
            point(self.bounds.center().x - width * 0.5, top),
            size(width, height),
        )
    }
}

fn dragging(state: &ScrollState, window: &Window) -> Option<Pixels> {
    let (capture, grab) = state.drag.get()?;
    // GPUI releases capture on mouse-up, even if the view was hidden.
    if window.captured_hitbox() != Some(capture) {
        state.drag.set(None);
        return None;
    }
    Some(grab)
}

fn bar(handle: ScrollHandle, state: Rc<ScrollState>, inset: bool) -> impl IntoElement {
    let measured = handle.clone();
    let prepaint = state.clone();
    canvas(
        move |_, window, _| {
            let Some(rail) = Rail::new(
                measured.bounds(),
                measured.max_offset().y,
                measured.offset().y,
                inset,
            ) else {
                if dragging(&prepaint, window).is_some() {
                    prepaint.drag.set(None);
                    window.release_pointer();
                }
                return None;
            };
            let hit = window.insert_hitbox(rail.bounds, HitboxBehavior::BlockMouse);
            Some((rail, hit))
        },
        move |_, measured, window, cx| {
            let Some((rail, hit)) = measured else { return };
            let colors = palette(cx);
            let held = dragging(&state, window).is_some();
            let hovered = hit.is_hovered(window);
            let expanded = hovered || held;
            let width = px(if expanded { 7. } else { 5. });
            let tint = Hsla::from(rgb(colors.progress));
            window.paint_quad(
                fill(
                    rail.strip(rail.bounds.top(), px(4.), rail.bounds.size.height),
                    Hsla::from(rgb(colors.muted)).opacity(if expanded { 0.24 } else { 0.13 }),
                )
                .corner_radii(px(2.)),
            );
            window.paint_quad(
                fill(
                    rail.strip(rail.top, width, rail.thumb),
                    tint.opacity(if expanded { 1. } else { 0.76 }),
                )
                .corner_radii(width * 0.5),
            );
            window.set_cursor_style(CursorStyle::PointingHand, &hit);

            let down_state = state.clone();
            let down_handle = handle.clone();
            let id = hit.id;
            window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble
                    || e.button != MouseButton::Left
                    || !id.is_hovered(window)
                {
                    return;
                }
                let grab = rail.grab(e.position.y);
                down_state.motion.set(None);
                down_state.manual.set(true);
                down_state.drag.set(Some((id, grab)));
                window.capture_pointer(id);
                set_y(&down_handle, rail.offset(e.position.y, grab));
                window.refresh();
                cx.stop_propagation();
            });
            let moving = state.clone();
            let move_handle = handle.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                if let Some(grab) = dragging(&moving, window) {
                    if e.dragging() {
                        set_y(&move_handle, rail.offset(e.position.y, grab));
                    } else {
                        moving.drag.set(None);
                        window.release_pointer();
                    }
                    window.refresh();
                    cx.stop_propagation();
                } else if hovered != id.is_hovered(window) {
                    window.refresh();
                }
            });
            let up_state = state.clone();
            let up_handle = handle.clone();
            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && e.button == MouseButton::Left
                    && let Some(grab) = dragging(&up_state, window)
                {
                    set_y(&up_handle, rail.offset(e.position.y, grab));
                    up_state.drag.set(None);
                    window.release_pointer();
                    window.refresh();
                    cx.stop_propagation();
                }
            });
            window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hit.should_handle_scroll(window) {
                    wheel(&handle, &state, e, window, cx);
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::super::SmoothScroll;
    use super::*;
    use gpui::{Context, PlatformInput, Render, WindowBounds, WindowOptions, div, prelude::*};
    use std::cell::Cell;

    fn view() -> Bounds<Pixels> {
        Bounds::new(point(px(30.), px(55.)), size(px(300.), px(408.)))
    }

    #[derive(Default, Clone)]
    struct Fixture {
        column: Scroll,
        list: ListScroll,
    }

    impl Render for Fixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .gap(px(16.))
                .p(px(26.))
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .w(px(160.))
                        .h_full()
                        .child(
                            div()
                                .id("test-column")
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_h(px(0.))
                                .w_full()
                                .smooth_scroll(&self.column)
                                .children((0..40).map(|_| div().w_full().h(px(30.)).flex_none())),
                        )
                        .child(self.column.inset_bar()),
                )
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .h_full()
                        .child(
                            gpui::uniform_list("test-list", 2000, |range, _, _| {
                                range
                                    .map(|_| div().w_full().h(px(50.)).flex_none())
                                    .collect()
                            })
                            .smooth_scroll(&self.list)
                            .flex_1()
                            .min_h(px(0.))
                            .w_full(),
                        )
                        .child(self.list.bar()),
                )
        }
    }

    #[test]
    #[ignore = "dispatches pointer events inside a hidden Windows GPUI window"]
    fn windows_scrollbars_handle_drag_track_click_and_wheel() {
        let passed = Rc::new(Cell::new(false));
        let result = passed.clone();
        crate::player::application().run(move |cx| {
            cx.set_global(crate::theme::Settings::default().palette());
            let fixture = Fixture::default();
            let data = fixture.clone();
            let opening = cx.open_window(
                WindowOptions {
                    show: false,
                    focus: false,
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(800.), px(570.)),
                        cx,
                    ))),
                    ..Default::default()
                },
                move |_, cx| cx.new(|_| data),
            );
            let timer = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opening.await.unwrap();
                // A hidden window initially has no client area on Windows.
                handle
                    .update(cx, |_, w, _| w.resize(size(px(820.), px(580.))))
                    .unwrap();
                timer.timer(std::time::Duration::from_millis(120)).await;
                cx.update_window(handle.into(), |_, w, cx| {
                    w.draw(cx).clear(cx);
                    let list = fixture.list.0.borrow().base_handle.clone();
                    for (scroller, inset) in [(&fixture.column.handle, true), (&list, false)] {
                        let max = scroller.max_offset().y;
                        let rail = Rail::new(scroller.bounds(), max, scroller.offset().y, inset)
                            .expect("fixture should overflow");
                        let x = rail.bounds.center().x;
                        let start = point(x, rail.top + px(5.));
                        let mut send = |event| {
                            w.dispatch_event(event, cx);
                            w.draw(cx).clear(cx);
                        };
                        let down = |position| {
                            PlatformInput::MouseDown(MouseDownEvent {
                                button: MouseButton::Left,
                                position,
                                click_count: 1,
                                ..Default::default()
                            })
                        };
                        let up = |position| {
                            PlatformInput::MouseUp(MouseUpEvent {
                                button: MouseButton::Left,
                                position,
                                click_count: 1,
                                ..Default::default()
                            })
                        };
                        let motion = |position, pressed_button| {
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position,
                                pressed_button,
                                modifiers: Default::default(),
                            })
                        };
                        send(motion(start, None));
                        send(down(start));
                        let end = point(x - px(35.), rail.bounds.bottom());
                        send(motion(end, Some(MouseButton::Left)));
                        send(up(end));
                        assert!(
                            (scroller.offset().y + max).abs() < px(1.),
                            "drag failed, inset={inset}"
                        );
                        let middle = rail.bounds.center();
                        send(motion(middle, None));
                        send(down(middle));
                        send(up(middle));
                        assert!(
                            (scroller.offset().y + max * 0.5).abs() < px(1.),
                            "click failed, inset={inset}"
                        );
                        let before = scroller.offset().y;
                        send(PlatformInput::Scroll(ScrollEvent {
                            position: middle,
                            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(18.))),
                            ..Default::default()
                        }));
                        assert!((scroller.offset().y - before - px(18.)).abs() < px(1.));
                        send(PlatformInput::Scroll(ScrollEvent {
                            position: scroller.bounds().center(),
                            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-18.))),
                            ..Default::default()
                        }));
                        assert!((scroller.offset().y - before).abs() < px(1.));
                    }
                    assert!(fixture.column.manual());
                    assert!(w.captured_hitbox().is_none());
                    result.set(true);
                    w.remove_window();
                })
                .unwrap();
            })
            .detach();
        });
        assert!(passed.get());
    }

    #[test]
    fn hidden_without_overflow_and_size_tracks_the_visible_fraction() {
        assert!(Rail::new(view(), px(0.), px(0.), false).is_none());
        let rail = Rail::new(view(), px(408.), px(0.), false).unwrap();
        assert_eq!(rail.thumb, px(200.));
        assert!(rail.bounds.left() > view().right());
        let inset = Rail::new(view(), px(100_000.), px(0.), true).unwrap();
        assert_eq!(inset.thumb, px(28.));
        assert_eq!(inset.bounds.right(), view().right());
    }

    #[test]
    fn dragging_keeps_grab_point_and_clicks_center_and_clamp() {
        let rail = Rail::new(view(), px(1000.), px(-500.), false).unwrap();
        let pointer = rail.top + px(6.);
        assert_eq!(rail.grab(pointer), px(6.));
        assert!((rail.offset(pointer, rail.grab(pointer)) - px(-500.)).abs() < px(0.01));
        assert_eq!(rail.offset(px(-100.), px(6.)), px(0.));
        assert_eq!(rail.offset(px(900.), px(6.)), px(-1000.));
        let start = Rail::new(view(), px(1000.), px(0.), false).unwrap();
        let center = start.bounds.center().y;
        assert!((start.offset(center, start.grab(center)) - px(-500.)).abs() < px(0.01));
    }
}
