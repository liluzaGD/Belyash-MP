//! Shared, frame-driven motion for player controls and scrollable views.
use super::*;
use gpui::{
    AnimationExt, Element, Hsla, InteractiveElement, Interactivity, ScrollHandle, SpringAnimation,
    SpringConfig, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, UniformList,
    UniformListScrollHandle,
};
use std::time::Instant;

mod scrollbar;

// Critically damped: no overshoot when the pointer rapidly crosses a list.
pub(super) const HOVER: SpringConfig = SpringConfig::new(1296., 72., 1.);
type Control = Stateful<Div>;
type Effect = Box<dyn FnOnce(Control, f32) -> Control>;

#[derive(Default)]
struct Colors {
    fill: Option<Hsla>,
    border: Option<Hsla>,
    text: Option<Hsla>,
}

impl Colors {
    fn from_style(style: &StyleRefinement) -> Self {
        Self {
            fill: style
                .background
                .as_ref()
                .and_then(|b| b.color()?.as_solid()),
            border: style.border_color,
            text: style.text.color,
        }
    }
}

/// Keep the normal GPUI builder API so hit testing, focus, tooltips and layout
/// belong to the original div. Only its paint properties change on hover.
#[derive(gpui::IntoElement)]
pub(super) struct Animated {
    control: Control,
    hover: Colors,
    effect: Option<Effect>,
}

pub(super) trait Animate {
    fn animated(self) -> Animated;
}

impl Animate for Control {
    fn animated(self) -> Animated {
        Animated {
            control: self,
            hover: Colors::default(),
            effect: None,
        }
    }
}

impl Styled for Animated {
    fn style(&mut self) -> &mut StyleRefinement {
        self.control.style()
    }
}
impl InteractiveElement for Animated {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.control.interactivity()
    }
}
impl StatefulInteractiveElement for Animated {}
impl gpui::ParentElement for Animated {
    fn extend(&mut self, children: impl IntoIterator<Item = gpui::AnyElement>) {
        self.control.extend(children);
    }
}

impl Animated {
    pub(super) fn smooth_hover(
        mut self,
        style: impl FnOnce(StyleRefinement) -> StyleRefinement,
    ) -> Self {
        self.hover = Colors::from_style(&style(StyleRefinement::default()));
        self
    }

    pub(super) fn hover_effect(
        mut self,
        effect: impl FnOnce(Control, f32) -> Control + 'static,
    ) -> Self {
        self.effect = Some(Box::new(effect));
        self
    }
}

fn mix(base: Option<Hsla>, color: Hsla, amount: f32) -> Hsla {
    match base {
        Some(base) => base.blend(color.opacity(amount)),
        None => color.opacity(amount),
    }
}

impl gpui::RenderOnce for Animated {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = Element::id(&self.control).expect("animated controls have an id");
        let state = window.use_keyed_state(id.clone(), cx, |_, _| false);
        let target = *state.read(cx);
        let mut base = Colors::from_style(self.control.style());
        base.text.get_or_insert(window.text_style().color);
        let hover = self.hover;
        self.control
            .on_hover(move |&over, _, cx| {
                state.update(cx, |value, cx| {
                    if *value != over {
                        *value = over;
                        cx.notify();
                    }
                });
            })
            .with_spring(
                id,
                SpringAnimation::new(HOVER)
                    .to(f32::from(target))
                    .with_epsilon(0.005),
                move |mut el, amount| {
                    if amount > 0. {
                        if let Some(fill) = hover.fill {
                            el = el.bg(mix(base.fill, fill, amount));
                        }
                        if let Some(border) = hover.border {
                            el = el.border_color(mix(base.border, border, amount));
                        }
                        if let Some(text) = hover.text {
                            el = el.text_color(mix(base.text, text, amount));
                        }
                    }
                    if let Some(effect) = self.effect {
                        effect(el, amount)
                    } else {
                        el
                    }
                },
            )
    }
}

#[derive(Clone, Copy)]
struct Glide {
    from: Pixels,
    to: Pixels,
    start: Instant,
}

impl Glide {
    fn at(self, now: Instant) -> Pixels {
        let t = (now.saturating_duration_since(self.start).as_secs_f32() / 0.18).min(1.);
        self.to + (self.from - self.to) * (1. - t).powi(3)
    }
}

/// A cloned handle keeps its pending wheel distance, just like its scroll offset.
/// A new search or filter gets a fresh handle and cannot inherit an old animation.
#[derive(Default, Clone)]
pub(super) struct Scroll<T = ScrollHandle> {
    handle: T,
    glide: Rc<ScrollState>,
}

#[derive(Default)]
struct ScrollState {
    motion: Cell<Option<Glide>>,
    scheduled: Cell<bool>,
    manual: Cell<bool>,
    drag: Cell<Option<(gpui::HitboxId, Pixels)>>,
}

pub(super) type ListScroll = Scroll<UniformListScrollHandle>;

impl Scroll {
    pub(super) fn by(&self, delta: Pixels, window: &mut Window, cx: &App) {
        self.glide.manual.set(true);
        advance(self, &self.glide, delta, cx.reduce_motion(), window);
    }

    pub(super) fn manual(&self) -> bool {
        self.glide.manual.get()
    }

    pub(super) fn resume(&self) {
        self.glide.manual.set(false);
    }

    // Called after layout. Wrapped lines have variable heights, including
    // after resizing the window. Child bounds do not include the scroll offset.
    pub(super) fn follow(&self, index: usize, window: &mut Window, cx: &App) {
        if self.manual() {
            return;
        }
        let Some(row) = self.bounds_for_item(index) else {
            return;
        };
        let viewport = self.bounds();
        let target = (viewport.center().y - row.center().y).clamp(-self.max_offset().y, px(0.));
        if (target - self.destination()).abs() < px(0.5) {
            return;
        }
        self.glide.motion.set(None);
        let delta = target - self.offset().y;
        if cx.reduce_motion() || delta.abs() > viewport.size.height {
            set_y(self, target);
            window.on_next_frame(|w, _| w.refresh());
        } else {
            advance(self, &self.glide, delta, false, window);
        }
    }

    pub(super) fn destination(&self) -> Pixels {
        self.glide
            .motion
            .get()
            .map_or_else(|| self.offset().y, |g| g.to)
    }
}

impl ListScroll {
    // When the list has not been measured yet, let GPUI center the item
    // during first layout rather than scrolling through an entire library.
    pub(super) fn center(&self, index: usize, view: Option<(&mut Window, &App)>) {
        self.glide.motion.set(None);
        if let Some((window, cx)) = view {
            let state = self.handle.0.borrow();
            let handle = &state.base_handle;
            if let Some(size) = state.last_item_size {
                let top =
                    size.item.height * (index as f32 + 0.5) - handle.bounds().size.height * 0.5;
                let delta = -top - handle.offset().y;
                if delta.abs() < handle.bounds().size.height * 2. {
                    advance(handle, &self.glide, delta, cx.reduce_motion(), window);
                    return;
                }
            }
        }
        self.handle
            .scroll_to_item_strict(index, gpui::ScrollStrategy::Center);
    }
}

impl<T> std::ops::Deref for Scroll<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.handle
    }
}

fn wheel_target(current: Pixels, pending: Option<Pixels>, delta: Pixels, max: Pixels) -> Pixels {
    // Drop the unfinished distance immediately when the user reverses direction.
    let origin = pending
        .filter(|&p| (p > current) == (delta > px(0.)))
        .unwrap_or(current);
    (origin + delta).clamp(-max, px(0.))
}

fn set_y(handle: &ScrollHandle, y: Pixels) {
    let mut offset = handle.offset();
    offset.y = y.clamp(-handle.max_offset().y, px(0.));
    handle.set_offset(offset);
}

fn next_frame(handle: ScrollHandle, state: &Rc<ScrollState>, window: &Window) {
    if state.scheduled.replace(true) {
        return;
    }
    let weak = Rc::downgrade(state);
    window.on_next_frame(move |window, cx| {
        let Some(state) = weak.upgrade() else { return };
        state.scheduled.set(false);
        let Some(glide) = state.motion.get() else {
            return;
        };
        let y = glide.at(Instant::now());
        let done = cx.reduce_motion() || (glide.to - y).abs() < px(0.25);
        set_y(&handle, if done { glide.to } else { y });
        if done || handle.offset().y != y {
            state.motion.set(None);
        } else {
            next_frame(handle, &state, window);
        }
        window.refresh();
    });
}

fn advance(
    handle: &ScrollHandle,
    state: &Rc<ScrollState>,
    delta: Pixels,
    direct: bool,
    window: &mut Window,
) {
    let from = handle.offset().y;
    let pending = state.motion.get().map(|g| g.to);
    let to = wheel_target(
        from,
        if direct { None } else { pending },
        delta,
        handle.max_offset().y,
    );
    if direct || to == from {
        state.motion.set(None);
        set_y(handle, to);
        if from != to {
            window.refresh();
        }
    } else {
        state.motion.set(Some(Glide {
            from,
            to,
            start: Instant::now(),
        }));
        next_frame(handle.clone(), state, window);
    }
}

// Use the tracked offset with clipping, but handle the wheel ourselves. Leaving
// Overflow::Scroll enabled would also apply GPUI's immediate wheel delta.
fn bind<E: Styled + InteractiveElement>(
    element: E,
    handle: ScrollHandle,
    state: Rc<ScrollState>,
) -> E {
    element
        .overflow_hidden()
        .on_scroll(move |event, window, cx| {
            wheel(&handle, &state, event, window, cx);
        })
}

fn wheel(
    handle: &ScrollHandle,
    state: &Rc<ScrollState>,
    event: &gpui::ScrollEvent,
    window: &mut Window,
    cx: &mut App,
) {
    let delta = event.delta.pixel_delta(px(22.)).y;
    if delta == px(0.) || handle.max_offset().y <= px(0.) {
        return;
    }
    if state.drag.get().is_none() {
        state.manual.set(true);
        // Touchpads already include precise motion and inertia from Windows.
        advance(
            handle,
            state,
            delta,
            event.delta.precise() || cx.reduce_motion(),
            window,
        );
    }
    cx.stop_propagation();
}

pub(super) trait SmoothScroll: Sized {
    type Handle;
    fn smooth_scroll(self, scroll: &Scroll<Self::Handle>) -> Self;
}

impl SmoothScroll for Control {
    type Handle = ScrollHandle;
    fn smooth_scroll(self, scroll: &Scroll) -> Self {
        bind(
            self.track_scroll(scroll),
            scroll.handle.clone(),
            scroll.glide.clone(),
        )
    }
}

impl SmoothScroll for UniformList {
    type Handle = UniformListScrollHandle;
    fn smooth_scroll(self, scroll: &ListScroll) -> Self {
        let handle = scroll.handle.0.borrow().base_handle.clone();
        bind(self.track_scroll(scroll), handle, scroll.glide.clone())
    }
}

pub(super) fn entrance() -> gpui::Animation {
    gpui::Animation::new(Duration::from_millis(185)).with_easing(|t| 1. - (1. - t).powi(3))
}

pub(super) fn reveal(el: Div, t: f32) -> Div {
    el.opacity(0.30 + 0.70 * t)
        .relative()
        .top(px(6. * (1. - t)))
}

pub(super) fn sync_preferences(cx: &mut App) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let mut enabled = 1i32;
    // SPI_GETCLIENTAREAANIMATION writes one Windows BOOL to the supplied pointer.
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(std::ptr::from_mut(&mut enabled).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if result.is_ok() && cx.reduce_motion() != (enabled == 0) {
        cx.set_reduce_motion(enabled == 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_accumulates_until_direction_changes() {
        let max = px(320.);
        let first = wheel_target(px(0.), None, px(-66.), max);
        assert_eq!(first, px(-66.));
        let next = wheel_target(px(-22.), Some(first), px(-66.), max);
        assert_eq!(next, px(-132.));
        assert_eq!(wheel_target(px(-30.), Some(next), px(10.), max), px(-20.));
        assert_eq!(
            wheel_target(px(-30.), Some(px(-20.)), px(-10.), max),
            px(-40.)
        );
    }

    #[test]
    fn wheel_stays_within_the_visible_range() {
        assert_eq!(wheel_target(px(-20.), None, px(66.), px(100.)), px(0.));
        assert_eq!(wheel_target(px(-80.), None, px(-66.), px(100.)), px(-100.));
        assert_eq!(wheel_target(px(0.), None, px(-66.), px(0.)), px(0.));
    }

    #[test]
    fn glide_eases_out_and_stops_at_the_target() {
        let start = Instant::now();
        let glide = Glide {
            from: px(0.),
            to: px(-100.),
            start,
        };
        let at = |ms| glide.at(start + Duration::from_millis(ms));
        assert_eq!(at(0), glide.from);
        assert_eq!(at(90), px(-87.5));
        assert_eq!(at(180), glide.to);
        assert_eq!(at(500), glide.to);
    }
}
