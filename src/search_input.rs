use gpui::{
    Bounds, ClipboardItem, Context, CursorStyle, ElementInputHandler, EntityInputHandler,
    FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, Render,
    ShapedLine, SharedString, TextAlign, TextRun, UTF16Selection, Window, canvas, div, fill, point,
    prelude::*, px, rgb, size,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

// GPUI's Windows input service addresses text in UTF-16. Keep the editor's
// anchor and caret at UTF-8 boundaries, including during IME composition.
pub struct SearchInput {
    pub focus: FocusHandle,
    pub text: String,
    placeholder: &'static str,
    anchor: usize,
    caret: usize,
    marked: Option<Range<usize>>,
    layout: Option<(ShapedLine, Pixels)>,
    selecting: bool,
    scroll: Pixels,
}

fn byte_at(text: &str, units: usize) -> usize {
    let mut offset = 0;
    for (index, ch) in text.char_indices() {
        if offset >= units {
            return index;
        }
        offset += ch.len_utf16();
    }
    text.len()
}

fn utf8_range(text: &str, range: Range<usize>) -> Range<usize> {
    let start = byte_at(text, range.start);
    start..byte_at(text, range.end).max(start)
}

fn utf16_range(text: &str, range: Range<usize>) -> Range<usize> {
    let start = text[..range.start].encode_utf16().count();
    start..start + text[range].encode_utf16().count()
}

impl SearchInput {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::with_placeholder("Название, исполнитель или автор", cx)
    }

    pub fn with_placeholder(placeholder: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            placeholder,
            focus: cx.focus_handle(),
            text: String::new(),
            anchor: 0,
            caret: 0,
            marked: None,
            layout: None,
            selecting: false,
            scroll: px(0.),
        }
    }

    pub fn set_placeholder(&mut self, placeholder: &'static str) {
        self.placeholder = placeholder;
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_text("", window, cx);
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace(
            Some(0..self.text.encode_utf16().count()),
            text,
            None,
            false,
            window,
            cx,
        );
    }

    fn replace(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        selected: Option<Range<usize>>,
        composing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let span = range
            .map(|r| utf8_range(&self.text, r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection());
        let remaining = 200usize
            .saturating_sub(self.text.chars().count() - self.text[span.clone()].chars().count());
        let insertion: String = new_text
            .chars()
            .take(remaining)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let start = span.start;
        self.text.replace_range(span, &insertion);
        let cursor = selected
            .map(|r| utf8_range(&insertion, r))
            .unwrap_or(insertion.len()..insertion.len());
        self.anchor = start + cursor.start;
        self.caret = start + cursor.end;
        self.marked =
            (composing && !insertion.is_empty()).then_some(start..start + insertion.len());
        self.layout = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn move_caret(
        &mut self,
        offset: usize,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.caret = self.text.floor_char_boundary(offset);
        if !extend {
            self.anchor = self.caret;
        }
        self.marked = None;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.is_some() {
            return;
        }
        let k = &event.keystroke;
        let selection = self.selection();
        let prev = self.text[..self.caret]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i);
        let next = self.text[self.caret..]
            .graphemes(true)
            .next()
            .map_or(self.caret, |g| self.caret + g.len());
        match (k.modifiers.control, k.key.as_str()) {
            (true, "a" | "ф") => {
                self.anchor = 0;
                self.move_caret(self.text.len(), true, window, cx);
            }
            (true, "v" | "м") => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.replace_text_in_range(None, &text, window, cx);
                }
            }
            (true, "c" | "с" | "x" | "ч") => {
                if !selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.text[selection].to_owned(),
                    ));
                    if matches!(k.key.as_str(), "x" | "ч") {
                        self.replace_text_in_range(None, "", window, cx);
                    }
                }
            }
            (_, "backspace" | "delete") => {
                if selection.is_empty() {
                    self.anchor = if k.key == "backspace" { prev } else { next };
                }
                self.replace_text_in_range(None, "", window, cx);
            }
            (ctrl, "left" | "right" | "home" | "end") => {
                let collapse = !k.modifiers.shift && !selection.is_empty();
                let pos = match k.key.as_str() {
                    "home" => 0,
                    "end" => self.text.len(),
                    "left" if ctrl => 0,
                    "right" if ctrl => self.text.len(),
                    "left" => {
                        if collapse {
                            selection.start
                        } else {
                            prev
                        }
                    }
                    _ => {
                        if collapse {
                            selection.end
                        } else {
                            next
                        }
                    }
                };
                self.move_caret(pos, k.modifiers.shift, window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn hit(&self, x: Pixels) -> usize {
        self.layout.as_ref().map_or(0, |(line, left)| {
            line.closest_index_for_x(x - *left).min(self.text.len())
        })
    }
}

impl EntityInputHandler for SearchInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = utf8_range(&self.text, range);
        *actual = Some(utf16_range(&self.text, range.clone()));
        Some(self.text[range].to_owned())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: utf16_range(&self.text, self.selection()),
            reversed: self.anchor > self.caret,
        })
    }
    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = utf8_range(&self.text, range);
        self.anchor = range.start;
        self.move_caret(range.end, true, window, cx);
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text.encode_utf16().count())
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone().map(|r| utf16_range(&self.text, r))
    }
    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(range, text, None, false, window, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(range, text, selection, true, window, cx);
    }
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (line, left) = self.layout.as_ref()?;
        let r = utf8_range(&self.text, range);
        Some(Bounds::from_corners(
            point(*left + line.x_for_index(r.start), bounds.top()),
            point(*left + line.x_for_index(r.end), bounds.bottom()),
        ))
    }
    fn character_index_for_point(
        &mut self,
        pos: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.text[..self.hit(pos.x)].encode_utf16().count())
    }
}

impl Render for SearchInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = crate::theme::palette(cx);
        let input = cx.entity();
        div()
            .flex_1()
            .min_w(px(0.))
            .h(px(26.))
            .overflow_hidden()
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.selecting = true;
                    this.move_caret(this.hit(e.position.x), e.modifiers.shift, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                if this.selecting {
                    this.move_caret(this.hit(e.position.x), true, window, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.selecting = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.selecting = false),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let field = input.read(cx);
                        let focused = field.focus.is_focused(window);
                        let blank = field.text.is_empty();
                        let text: SharedString = if blank {
                            field.placeholder.into()
                        } else {
                            field.text.clone().into()
                        };
                        let run = TextRun {
                            len: text.len(),
                            font: window.text_style().font(),
                            color: rgb(if blank { colors.muted } else { colors.text }).into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line = window.text_system().shape_line(
                            text,
                            crate::theme::type_size::BODY,
                            &[run],
                            None,
                        );
                        let caret_x = line.x_for_index(field.caret);
                        let width = (bounds.size.width - px(3.)).max(px(0.));
                        let scroll = field
                            .scroll
                            .min(caret_x)
                            .max(caret_x - width)
                            .min((line.width - width).max(px(0.)));
                        let x = bounds.left() - scroll;
                        let selection = field.selection();
                        let focus = field.focus.clone();
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, input.clone()),
                            cx,
                        );
                        if focused {
                            let start = line.x_for_index(selection.start);
                            let end = line.x_for_index(selection.end);
                            let (span, color) = if selection.is_empty() {
                                (px(1.5), colors.mark)
                            } else {
                                ((end - start).abs(), colors.selection)
                            };
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(x + start.min(end), bounds.top() + px(2.)),
                                    size(span, px(22.)),
                                ),
                                rgb(color),
                            ));
                        }
                        let _ = line.paint(
                            point(x, bounds.top()),
                            bounds.size.height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        input.update(cx, |this, _| {
                            this.layout = Some((line, x));
                            this.scroll = scroll;
                        });
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn russian_and_non_bmp_selection_round_trip() {
        let query = "Звук 🎵 2026";
        let span = utf8_range(query, 5..7);
        assert_eq!(&query[span.clone()], "🎵");
        assert_eq!(utf16_range(query, span), 5..7);
        assert_eq!(byte_at(query, 999), query.len());
    }
}
