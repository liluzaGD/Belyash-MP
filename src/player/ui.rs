//! Shared GPUI controls for the player.
use super::*;
use std::sync::{LazyLock, OnceLock};

// Keep the clock and percentage stable as the digits change.
pub(super) static TABULAR: LazyLock<gpui::FontFeatures> =
    LazyLock::new(|| gpui::FontFeatures(Arc::new(vec![("tnum".into(), 1)])));

pub(super) fn numeric_label() -> Div {
    div()
        .font_features(TABULAR.clone())
        .text_size(type_size::META)
        .whitespace_nowrap()
}

pub(super) fn track_labels() -> Div {
    div()
        .flex()
        .flex_col()
        .min_w(px(0.))
        .line_height(px(21.))
        .gap(px(2.))
}

pub(super) fn vinyl(edge: f32, label: impl IntoElement) -> Div {
    static DISC: OnceLock<Arc<Image>> = OnceLock::new();
    let disc = DISC.get_or_init(|| {
        Arc::new(Image::from_bytes(
            gpui::ImageFormat::Svg,
            include_bytes!("../../assets/vinyl.svg").to_vec(),
        ))
    });
    div()
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(edge))
        .child(img(disc.clone()).absolute().top_0().left_0().size_full())
        .child(label)
}

pub(super) fn input_frame(
    c: Palette,
    focus: &FocusHandle,
    window: &Window,
    invalid: bool,
) -> Animated {
    let focused = focus.is_focused(window);
    let focus = focus.clone();
    div()
        .id(&focus)
        .animated()
        .flex()
        .min_w(px(0.))
        .items_center()
        .gap(px(10.))
        .h(px(42.))
        .cursor(gpui::CursorStyle::IBeam)
        .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx);
        })
        .px(px(14.))
        .rounded(px(tokens::R_XS))
        .border_1()
        .bg(rgb(if focused { c.hover } else { c.elevated }))
        .border_color(rgb(if invalid {
            c.danger
        } else if focused {
            c.progress
        } else {
            c.elevated
        }))
        .when(!focused && !invalid, |v| {
            v.smooth_hover(|s| s.bg(rgb(c.hover)).border_color(rgb(c.tint_hover)))
        })
}

pub(super) fn pill(
    id: &'static str,
    label: &'static str,
    icon: Icon,
    action: Action,
    active: bool,
    cx: &Context<Player>,
) -> Animated {
    let c = palette(cx);
    div()
        .id(id)
        .animated()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(px(35.))
        .px(px(11.))
        .rounded_full()
        .border_1()
        .whitespace_nowrap()
        .text_size(type_size::CONTROL)
        .font_weight(FontWeight::MEDIUM)
        .bg(rgb(if active { c.active_bg } else { c.elevated }))
        .border_color(rgb(if active { c.active_border } else { c.elevated }))
        .text_color(rgb(if active { c.mark } else { c.muted }))
        .when(!active, |v| {
            v.cursor_pointer()
                .smooth_hover(|s| {
                    s.bg(rgb(c.hover))
                        .border_color(rgb(c.tint_hover))
                        .text_color(rgb(c.text))
                })
                .on_click(cx.listener(move |p, _, w, cx| p.act(action, w, cx)))
        })
        .child(icon.render(18., if active { c.mark } else { c.muted }))
        .child(label)
}

pub(super) fn button(
    id: &'static str,
    label: &'static str,
    action: Action,
    selected: bool,
    cx: &Context<Player>,
) -> Animated {
    button_face(id, label, action, selected, palette(cx))
        .on_click(cx.listener(move |player, _, window, cx| player.act(action, window, cx)))
}

pub(super) fn button_face(
    id: &'static str,
    label: &'static str,
    action: Action,
    selected: bool,
    colors: Palette,
) -> Animated {
    let face = div()
        .id(id)
        .animated()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(40.))
        .px(px(15.))
        .gap(px(8.))
        .rounded(px(tokens::R_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(type_size::CONTROL)
        .whitespace_nowrap()
        .cursor_pointer();
    let leading = match action {
        Action::Catalog(CatalogAction::ChooseAudio) => Some((Icon::Music, colors.on_tonal)),
        Action::Catalog(CatalogAction::Play) | Action::PlaySearch => {
            Some((Icon::Play, colors.on_action))
        }
        Action::Catalog(CatalogAction::Show(library::Section::Create)) => {
            Some((Icon::Plus, colors.on_tonal))
        }
        Action::Library(LibraryAction::Add)
        | Action::Catalog(CatalogAction::Show(library::Section::Add)) => {
            Some((Icon::Plus, colors.on_action))
        }
        Action::Library(LibraryAction::Restore) => Some((Icon::Restore, colors.on_action)),
        Action::AskRemove(_) => Some((Icon::Check, colors.mark)),
        Action::Access(AccessAction::Cancel)
        | Action::SearchBack
        | Action::Catalog(CatalogAction::Show(
            library::Section::Albums | library::Section::Lists | library::Section::Album,
        )) => Some((Icon::Back, colors.secondary)),
        Action::ToggleLyrics => Some((Icon::Lyrics, colors.secondary)),
        Action::ToggleQueue => Some((Icon::Queue, colors.secondary)),
        Action::ClearSearch | Action::Catalog(CatalogAction::Clear) if label.is_empty() => {
            Some((Icon::Close, colors.secondary))
        }
        _ => None,
    };
    let face = face.when_some(leading, |v, (icon, color)| v.child(icon.render(18., color)));
    let face = face.when(!label.is_empty(), |v| v.child(label));
    match action {
        Action::AskRemove(_) => face
            .bg(rgb(colors.active_bg))
            .text_color(rgb(colors.mark))
            .smooth_hover(|style| style.bg(rgb(colors.hover))),
        Action::Preference(Preference::AskLogout) | Action::Access(AccessAction::Forget) => face
            .bg(rgb(colors.warning))
            .text_color(rgb(colors.danger))
            .smooth_hover(|style| {
                style
                    .bg(rgb(tokens::DANGER_BG))
                    .text_color(rgb(tokens::DANGER_FG))
            }),
        Action::Library(LibraryAction::Remove) | Action::Preference(Preference::Logout) => face
            .bg(rgb(tokens::DANGER_BG))
            .text_color(rgb(tokens::DANGER_FG))
            .smooth_hover(|style| style.text_color(rgb(tokens::FG_PRIMARY))),
        Action::Catalog(CatalogAction::Show(library::Section::Create)) => face
            .bg(rgb(colors.tonal))
            .text_color(rgb(colors.on_tonal))
            .smooth_hover(|s| s.bg(rgb(colors.tint_hover)).text_color(rgb(colors.mark))),
        _ if selected => face
            .bg(rgb(colors.action))
            .text_color(rgb(colors.on_action))
            .smooth_hover(|s| s.bg(rgb(colors.action_hover))),
        _ => face
            .bg(rgb(colors.elevated))
            .text_color(rgb(colors.secondary))
            .smooth_hover(|s| s.bg(rgb(colors.stroke)).text_color(rgb(colors.text))),
    }
}
