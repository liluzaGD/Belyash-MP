use super::transport::ControlHint;
use super::*;
use crate::playback::{RowResult, SearchState, SearchTrack};

#[derive(Clone, PartialEq)]
struct Target {
    source: &'static str,
    serial: u32,
    index: usize,
    id: String,
    op: &'static str,
}

#[derive(Default)]
pub(super) struct RowEdits {
    confirm: Option<Target>,
    pending: Option<Target>,
    failed: Option<Target>,
    token: u32,
}

impl RowEdits {
    pub(super) fn cancel(&mut self) -> bool {
        self.confirm.take().is_some()
    }

    pub(super) fn decorate(
        &self,
        line: Animated,
        source: &'static str,
        serial: u32,
        index: usize,
        item: &SearchTrack,
        cx: &Context<Player>,
    ) -> Animated {
        let colors = crate::theme::palette(cx);
        use SaveState::*;
        let (op, label, tip) = match item.save {
            Some(Ready | Failed) => ("add", "", "Добавить в мою музыку"),
            Some(Saved | RemoveFailed) => ("remove", "", "Удалить из моей музыки"),
            Some(Removed | RestoreFailed) => ("restore", "", "Восстановить в моей музыке"),
            Some(Saving | Removing | Restoring) => {
                return line.child(Icon::Pending.render(20., colors.muted));
            }
            Some(SavedReadonly) => return line.child(Icon::Saved.render(20., colors.mark)),
            None if item.is_artist && !matches!(source, "search_header" | "library") => {
                return line;
            }
            None if item.is_artist && item.followed => (
                "unsubscribe",
                "Отписаться",
                "Отписаться от исполнителя в VK",
            ),
            None if item.is_artist && item.followable => (
                "subscribe",
                "Подписаться",
                "Подписаться на исполнителя в VK",
            ),
            None if item.is_artist => {
                return line.child(
                    div()
                        .flex_none()
                        .text_size(type_size::META)
                        .text_color(rgb(colors.muted))
                        .child("Подписка недоступна"),
                );
            }
            None if item.restricted => {
                return line.child(
                    div()
                        .text_size(type_size::META)
                        .text_color(rgb(colors.muted))
                        .child("Только слушать"),
                );
            }
            None if item.followable => (
                "follow",
                if source == "album" {
                    "Альбом в мою музыку"
                } else {
                    "Добавить"
                },
                if item.is_album {
                    "Добавить альбом в мою музыку"
                } else {
                    "Добавить плейлист в мою музыку"
                },
            ),
            None if matches!(source, "search" | "search_header" | "artist_albums") => {
                return line.child(
                    div()
                        .flex_none()
                        .text_size(type_size::META)
                        .text_color(rgb(colors.mark))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(Icon::Check.render(16., colors.mark))
                        .child("В моей музыке"),
                );
            }
            None if item.removable && item.editable => {
                ("discard", "Удалить", "Удалить свой плейлист")
            }
            None if item.removable && item.is_album => (
                "discard",
                if source == "album" {
                    "Убрать альбом"
                } else {
                    "Убрать"
                },
                "Убрать альбом из моей музыки",
            ),
            None if item.is_album => return line.child("В моей музыке"),
            None if item.removable => ("discard", "Убрать", "Убрать плейлист из моей музыки"),
            _ => return line,
        };
        let target = Target {
            source,
            serial,
            index,
            id: item.track.id.clone(),
            op,
        };
        let busy = self.pending.as_ref().is_some_and(|t| t == &target);
        let failed = self.failed.as_ref() == Some(&target);
        let confirming = self.confirm.as_ref() == Some(&target);
        let base = |name| {
            div()
                .id((name, index))
                .animated()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .h(px(32.))
                .rounded(px(10.))
                .text_size(type_size::CONTROL)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(colors.muted))
                .cursor_pointer()
        };
        let line = line.when(failed, |l| {
            l.child(
                div()
                    .text_size(type_size::META)
                    .text_color(rgb(colors.danger))
                    .child("Ошибка VK"),
            )
        });
        if busy {
            return line.child(
                base("row-busy")
                    .w(px(32.))
                    .child(Icon::Pending.render(20., colors.muted))
                    .on_click(|_, _, cx| cx.stop_propagation()),
            );
        }
        if confirming {
            let question = if op == "unsubscribe" {
                "Отписаться?"
            } else if op == "remove" {
                "Удалить трек?"
            } else if item.editable {
                "Удалить плейлист?"
            } else if item.is_album {
                "Убрать альбом?"
            } else {
                "Убрать плейлист?"
            };
            return line.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .flex_none()
                    .child(div().text_size(type_size::CONTROL).child(question))
                    .child(
                        base("row-yes")
                            .px(px(10.))
                            .bg(rgb(colors.warning))
                            .text_color(rgb(colors.danger))
                            .smooth_hover(|style| style.bg(rgb(colors.stroke)))
                            .child("Да")
                            .on_click(cx.listener(move |p, _, _, cx| {
                                cx.stop_propagation();
                                if p.edits.confirm.as_ref() == Some(&target) {
                                    p.edit_row(target.clone(), cx);
                                }
                            })),
                    )
                    .child(
                        base("row-no")
                            .px(px(8.))
                            .smooth_hover(|style| {
                                style.bg(rgb(colors.stroke)).text_color(rgb(colors.text))
                            })
                            .child("Отмена")
                            .on_click(cx.listener(|p, _, _, cx| {
                                cx.stop_propagation();
                                p.edits.cancel();
                                cx.notify();
                            })),
                    )
                    .id(("confirmation", index))
                    .on_click(|_, _, cx| cx.stop_propagation()),
            );
        }
        let button = base("row-library")
            .tooltip(move |_, cx| cx.new(|_| ControlHint(tip)).into())
            .smooth_hover(|style| {
                style
                    .bg(rgb(colors.tint_hover))
                    .text_color(rgb(colors.text))
            })
            .on_click(cx.listener(move |p, _, window, cx| {
                cx.stop_propagation();
                if p.edits.pending.is_some() {
                    return;
                }
                p.remove_confirmation = None;
                if matches!(op, "discard" | "remove" | "unsubscribe") {
                    p.edits.confirm = Some(target.clone());
                    window.focus(&p.focus, cx);
                } else {
                    p.edit_row(target.clone(), cx);
                }
                cx.notify();
            }));
        line.child(match op {
            "add" => button
                .w(px(32.))
                .child(Icon::Add.render(21., colors.secondary)),
            "remove" => button
                .w(px(32.))
                .child(Icon::Saved.render(20., colors.mark)),
            "restore" => button
                .w(px(32.))
                .bg(rgb(colors.tint))
                .child(Icon::Restore.render(20., colors.mark)),
            "follow" | "subscribe" => button
                .px(px(12.))
                .bg(rgb(colors.tonal))
                .text_color(rgb(colors.on_tonal))
                .when(op == "follow", |v| {
                    v.gap(px(6.)).child(Icon::Plus.render(16., colors.on_tonal))
                })
                .child(label),
            _ => button.px(px(10.)).bg(rgb(colors.elevated)).child(label),
        })
    }
}

impl Player {
    pub(super) fn edit_current(
        &mut self,
        id: String,
        action: LibraryAction,
        cx: &mut Context<Self>,
    ) {
        let op = match action {
            LibraryAction::Add => "add",
            LibraryAction::Remove => "remove",
            LibraryAction::Restore => "restore",
        };
        self.edit_row(
            Target {
                source: "current",
                serial: 0,
                index: 0,
                id,
                op,
            },
            cx,
        );
    }

    fn edit_row(&mut self, target: Target, cx: &mut Context<Self>) {
        let e = &mut self.edits;
        if e.pending.is_some() {
            return;
        }
        e.confirm = None;
        e.failed = None;
        e.token = e.token.wrapping_add(1);
        if let Some(native) = &self.native {
            let row = match target.source {
                "current" => native.deck.current(),
                "library" if self.catalog.serial == target.serial => {
                    self.catalog.tracks.get(target.index)
                }
                "album" if self.catalog.serial == target.serial => Some(&self.catalog.album),
                "search_header" if self.search.serial == target.serial => self.search.header(),
                "search" | "artist_albums" if self.search.serial == target.serial => {
                    self.search.tracks.get(target.index)
                }
                _ => None,
            };
            let Some(row) = row.filter(|r| r.track.id == target.id).cloned() else {
                return;
            };
            let token = e.token;
            let op = target.op;
            e.pending = Some(target);
            native.request(
                cx,
                move |p| p.edits.token == token,
                move |api| api.edit(row, op),
                move |p, result, cx| p.receive_edit(token, result, cx),
            );
        }
        cx.notify();
    }

    pub(super) fn receive_edit(
        &mut self,
        token: u32,
        result: Option<RowResult>,
        cx: &mut Context<Self>,
    ) {
        if token != self.edits.token || matches!(&result,Some(r) if r.state==SearchState::Loading) {
            return;
        }
        let Some(target) = self.edits.pending.take() else {
            return;
        };
        if let Some(r) = result
            && r.state == SearchState::Ready
        {
            if matches!(target.op, "subscribe" | "unsubscribe") {
                if let Some(item) = r.album {
                    self.artist_changed(&item, cx);
                    self.search.update_collection(item);
                }
            } else if matches!(target.op, "discard" | "follow") {
                if matches!(target.source, "search" | "search_header" | "artist_albums") {
                    if let Some(item) = r.album {
                        self.collection_changed(&item, cx);
                        self.search.update_collection(item);
                    }
                } else if self.catalog.serial == target.serial {
                    self.update_album(r.album, true, cx);
                }
            } else if let Some(save) = r.save {
                if target.source == "library"
                    && r.album.is_some()
                    && self.catalog.serial == target.serial
                {
                    self.update_album(r.album, false, cx);
                }
                self.sync_rows(&target.id, r.library_id.as_deref(), save);
                if let Some(t) = &mut self.playback.track
                    && t.id.as_ref() == Some(&target.id)
                {
                    t.save = save;
                    t.library_id = r.library_id.clone();
                }
                if matches!(target.source, "search" | "current") {
                    self.catalog_changed(cx);
                }
            }
        } else {
            self.edits.failed = Some(target);
        }
        cx.notify();
    }

    pub(super) fn sync_rows(&mut self, id: &str, library_id: Option<&str>, save: SaveState) {
        let mut saved = None;
        let queue = self
            .native
            .iter_mut()
            .flat_map(|native| native.deck.rows_mut());
        for row in self
            .search
            .all_rows()
            .chain(&mut self.catalog.tracks)
            .chain(queue)
        {
            if row.save.is_some()
                && (row.track.id == id
                    || row.library_id.as_deref().unwrap_or(&row.track.id)
                        == library_id.unwrap_or(id))
            {
                row.save = Some(save);
                if row.track.id == id && library_id.is_some() {
                    row.library_id = library_id.map(str::to_owned);
                }
                if row.track.explicit && row.track.id == id && save == SaveState::Saved {
                    saved = Some(row.clone());
                }
            }
        }
        if let Some(native) = &mut self.native {
            native
                .deck
                .versions
                .sync_saved(id, library_id, saved.as_ref());
        }
    }
}
