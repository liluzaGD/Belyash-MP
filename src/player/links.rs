use super::*;
use crate::playback::ArtistCredit;

// Keep the hit area on the text. The rest of the row still starts playback.
fn link(
    label: Div,
    text: &str,
    track: &str,
    artist: Option<&str>,
    index: usize,
    cx: &Context<Player>,
) -> Animated {
    let colors = crate::theme::palette(cx);
    let track = track.to_owned();
    let artist = artist.map(str::to_owned);
    let text = text.to_owned();
    let (key, hint) = if artist.is_some() {
        ("track-artist", "Открыть исполнителя")
    } else {
        ("track-title", "Открыть альбом")
    };
    label
        .id((key, index))
        .animated()
        .max_w_full()
        .min_w(px(0.))
        .cursor_pointer()
        .smooth_hover(|style| style.text_color(rgb(colors.mark)))
        .hover_effect(move |mut label, t| {
            if t > 0. {
                label.text_style().underline = Some(gpui::UnderlineStyle {
                    thickness: px(1.),
                    color: Some(rgb(colors.mark).opacity(t).into()),
                    ..Default::default()
                });
            }
            label
        })
        .tooltip(move |_, cx| cx.new(|_| transport::ControlHint(hint)).into())
        .child(text.clone())
        .on_click(cx.listener(move |player, _, window, cx| {
            cx.stop_propagation();
            player.open_track_link(&track, artist.as_deref(), &text, window, cx);
        }))
}

pub(super) fn title(
    label: Div,
    text: &str,
    explicit: bool,
    track: Option<&str>,
    cx: &Context<Player>,
) -> gpui::AnyElement {
    let title = match track {
        Some(track) => link(label.self_start(), text, track, None, 0, cx).into_any_element(),
        None => label.child(text.to_owned()).into_any_element(),
    };
    if !explicit {
        return title;
    }
    let colors = palette(cx);
    div()
        .flex()
        .items_center()
        .self_start()
        .max_w_full()
        .min_w(px(0.))
        .gap(px(6.))
        .child(title)
        .child(
            div()
                .id("explicit-badge")
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(16.))
                .rounded(px(4.))
                .bg(rgb(colors.tint))
                .text_color(rgb(colors.mark))
                .text_size(px(11.))
                .line_height(px(14.))
                .font_weight(FontWeight::BOLD)
                .tooltip(|_, cx| {
                    cx.new(|_| transport::ControlHint("Без цензуры · Explicit"))
                        .into()
                })
                .child("E"),
        )
        .into_any_element()
}

pub(super) fn artists(
    label: Div,
    text: &str,
    credits: &[ArtistCredit],
    track: Option<&str>,
    cx: &Context<Player>,
) -> Div {
    let Some(track) = track else {
        return label.text_ellipsis().child(text.to_owned());
    };
    let mut line = label
        .flex()
        .items_center()
        .self_start()
        .max_w_full()
        .min_w(px(0.))
        .overflow_hidden();
    if credits.is_empty() {
        return line.child(link(div().text_ellipsis(), text, track, Some(""), 0, cx));
    }
    for (i, artist) in credits.iter().enumerate() {
        if i > 0 {
            line = line.child(div().flex_none().child(", "));
        }
        line = line.child(link(
            div().text_ellipsis(),
            &artist.name,
            track,
            Some(&artist.id),
            i,
            cx,
        ));
    }
    line
}

pub(super) fn byline(
    row: &crate::playback::SearchTrack,
    track: Option<&str>,
    cx: &Context<Player>,
) -> Div {
    let colors = crate::theme::palette(cx);
    let t = &row.track;
    let style = div()
        .text_size(type_size::META)
        .text_color(rgb(colors.muted));
    if let Some(note) = &row.credit_note {
        return artists(style, &t.artist, &t.credits, Some(&t.id), cx)
            .child(div().flex_none().child(format!(" · {note}")));
    }
    artists(style, &t.artist, &t.credits, track, cx)
}
