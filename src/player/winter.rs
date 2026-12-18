use super::*;
use gpui::{Entity, ImageFormat, PathBuilder, canvas, fill, point};
use std::{sync::OnceLock, time::Instant};
use windows::Win32::System::SystemInformation::GetLocalTime;

fn in_season(enabled: bool, month: u16, day: u16) -> bool {
    enabled && matches!((month, day), (12, 15..=31) | (1, 1..=15))
}

fn active(enabled: bool) -> bool {
    let now = unsafe { GetLocalTime() };
    in_season(enabled, now.wMonth, now.wDay)
}

impl Player {
    pub(super) fn schedule_winter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_winter(window, cx);
        let timer = cx.background_executor().clone();
        cx.spawn_in(window, async move |player, cx| {
            loop {
                // Check local time again after sleep or a time zone change. At midnight
                // wake on the date boundary, even if the player has been open for days.
                let now = unsafe { GetLocalTime() };
                let ms = (60 - now.wSecond as u64) * 1000 - now.wMilliseconds as u64;
                timer.timer(Duration::from_millis(ms.max(100))).await;
                if player
                    .update_in(cx, |p, window, cx| p.refresh_winter(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn refresh_winter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let enabled = active(self.preferences.winter);
        if enabled != self.snow.is_some() {
            self.snow = enabled.then(|| cx.new(|_| Snow::new()));
            brand::install_icons(window, enabled);
            self.layout_login(window);
            cx.notify();
        }
    }

    pub(super) fn app_logo(&self, edge: f32) -> Div {
        let slot = div().relative().flex_none().size(px(edge));
        if self.snow.is_none() {
            return slot.child(logo(edge));
        }
        static WINTER: OnceLock<Arc<Image>> = OnceLock::new();
        let image = WINTER.get_or_init(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../../assets/winter.png").to_vec(),
            ))
        });
        // Align the pastry with the regular icon and let the hat use the padding.
        slot.child(
            img(image.clone())
                .absolute()
                .top(px(-0.37 * edge))
                .left(px(-0.14 * edge))
                .size(px(1.40 * edge))
                .object_fit(ObjectFit::Contain),
        )
    }
}

fn art(cache: &'static OnceLock<Arc<Image>>, bytes: &'static [u8]) -> Arc<Image> {
    cache
        .get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Svg, bytes.to_vec())))
        .clone()
}

const SAG: f32 = 12.;
const EDGE: f32 = 1.5;

fn bulb_layout(width: f32) -> impl Iterator<Item = (f32, f32)> {
    // All bulbs hang from the same quadratic curve, even across the sidebar.
    let count = (width / 29.).round().max(1.) as usize;
    (0..count).map(move |i| {
        let t = (i as f32 + 0.5) / count as f32;
        (width * t, EDGE + 4. * SAG * t * (1. - t))
    })
}

pub(super) fn lights() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            let width = f32::from(bounds.size.width);
            let at = |x, y| bounds.origin + point(px(x), px(y));
            let mut wire = PathBuilder::stroke(px(1.45));
            wire.move_to(at(0., EDGE));
            wire.curve_to(at(width, EDGE), at(width * 0.5, EDGE + 2. * SAG));
            if let Ok(path) = wire.build() {
                window.paint_path(path, rgb(0x334450));
            }
            let colors = [
                tokens::BRAND_BLUE,
                tokens::BRAND_BLUE_SOFT,
                tokens::BRAND_BLUE_LIGHT,
                tokens::FG_PRIMARY,
            ];
            for (i, (x, y)) in bulb_layout(width).enumerate() {
                let color = colors[i % colors.len()];
                let bulb = Bounds::new(at(x - 3., y + 3.5), size(px(6.), px(8.)));
                window.paint_drop_shadows(
                    bulb,
                    px(3.5).into(),
                    &[
                        gpui::BoxShadow::new(px(0.), px(0.), rgba((color << 8) | 0x68).into())
                            .blur_radius(px(13.))
                            .spread_radius(px(2.)),
                    ],
                );
                window.paint_quad(
                    fill(
                        Bounds::new(at(x - 2., y - 0.8), size(px(4.), px(6.))),
                        rgb(0x47586d),
                    )
                    .corner_radii(px(1.)),
                );
                window.paint_quad(fill(bulb, rgb(color)).corner_radii(px(3.5)));
                window.paint_quad(
                    fill(
                        Bounds::new(at(x - 1.8, y + 5.), size(px(2.), px(4.5))),
                        rgba(0xffffffda),
                    )
                    .corner_radii(px(1.)),
                );
            }
        },
    )
    .absolute()
    .top(px(0.))
    .left(px(0.))
    .w_full()
    .h(px(32.))
}

pub(super) fn landscape(snow: &Entity<Snow>, compact: bool) -> Div {
    static VILLAGE: OnceLock<Arc<Image>> = OnceLock::new();
    div()
        .absolute()
        .top(px(5.))
        .bottom(px(0.))
        .left(px(-12.))
        .right(px(-12.))
        .overflow_hidden()
        .child(
            img(art(
                &VILLAGE,
                include_bytes!("../../assets/winter-village.svg"),
            ))
            .absolute()
            .bottom(px(0.))
            .left(px(0.))
            .w_full()
            .h(px(if compact { 60. } else { 118. }))
            .object_fit(ObjectFit::Contain),
        )
        .child(snow.clone())
}

pub(super) struct Snow {
    start: Instant,
    next_frame: Option<Task<()>>,
}

impl Snow {
    pub(super) fn new() -> Self {
        Self {
            start: Instant::now(),
            next_frame: None,
        }
    }
}

impl Render for Snow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.next_frame.is_none() && window.is_window_active() && !cx.reduce_motion() {
            let timer = cx.background_executor().clone();
            self.next_frame = Some(cx.spawn(async move |entity, cx| {
                timer.timer(Duration::from_millis(50)).await;
                let _ = entity.update(cx, |snow, cx| {
                    snow.next_frame = None;
                    cx.notify();
                });
            }));
        }
        let seconds = if cx.reduce_motion() {
            0.
        } else {
            self.start.elapsed().as_secs_f32()
        };
        let light = palette(cx).background == 0xffffff;
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let width = f32::from(bounds.size.width);
                let height = f32::from(bounds.size.height);
                if height < 1. || width < 1. {
                    return;
                }
                let count = (width * height / 2450.).clamp(8., 155.) as usize;
                let tint = if light { 0x729bd600 } else { 0xdeeeff00 };
                for i in 0..count {
                    let index = i as f32;
                    let depth = (index * 0.618 + 0.17).fract();
                    let phase = index * 2.4;
                    let x = width * (index * 0.75488 + 0.13).fract()
                        + (seconds * 0.43 + phase).sin() * (4. + depth * 7.);
                    let y = (height * (index * 0.56984).fract() + seconds * (9. + depth * 15.))
                        .rem_euclid(height);
                    let fade = (y.min(height - y) / 22.).clamp(0., 1.);
                    let color = rgba(tint | ((60. + depth * 128.) * fade) as u32);
                    let center = bounds.origin + point(px(x), px(y));
                    if i % 11 == 0 {
                        let mut star = PathBuilder::stroke(px(1.15));
                        let radius = px(3.4 + depth * 2.);
                        for j in 0..3 {
                            let angle =
                                j as f32 * std::f32::consts::FRAC_PI_3 + phase + seconds * 0.19;
                            let ray = point(radius * angle.cos(), radius * angle.sin());
                            star.move_to(center - ray);
                            star.line_to(center + ray);
                        }
                        if let Ok(path) = star.build() {
                            window.paint_path(path, color);
                        }
                    } else {
                        let d = px(1.6 + depth * 2.0);
                        let bounds = Bounds::new(center - point(d * 0.5, d * 0.5), size(d, d));
                        window.paint_quad(fill(bounds, color).corner_radii(d * 0.5));
                    }
                }
            },
        )
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_continuous_strand_spans_the_window_at_any_size() {
        for width in [820., 1000., 1160., 1920., 3440.] {
            let bulbs = bulb_layout(width).collect::<Vec<_>>();
            assert!(bulbs[0].0 < 16.);
            assert!(bulbs.last().unwrap().0 > width - 16.);
            for pair in bulbs.windows(2) {
                let ((x, y), (next_x, next_y)) = (pair[0], pair[1]);
                assert!((27.0..31.0).contains(&(next_x - x)));
                if next_x <= width * 0.5 {
                    assert!(next_y > y);
                }
                if x >= width * 0.5 {
                    assert!(next_y < y);
                }
            }
        }
    }

    #[test]
    fn annual_event_includes_both_boundary_days_and_respects_opt_out() {
        for month in 1..=12 {
            for day in 1..=31 {
                let date = month * 100 + day;
                assert_eq!(in_season(true, month, day), date >= 1215 || date <= 115);
                assert!(!in_season(false, month, day));
            }
        }
        assert!(!active(false));
    }
}
