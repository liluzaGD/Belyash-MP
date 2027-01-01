use super::*;
use crate::vk::upload::{AudioFile, Endpoint, Progress, Receipt};
use CatalogAction::{CancelAudio, ChooseAudio, SendAudio};

enum Phase {
    Idle,
    Picking,
    Review,
    Sending(Arc<Progress>),
    Saving,
}

pub(in crate::player) struct Upload {
    phase: Phase,
    serial: u64,
    file: Option<Arc<AudioFile>>,
    artist: Entity<SearchInput>,
    title: Entity<SearchInput>,
    error: Option<&'static str>,
}

impl Drop for Upload {
    fn drop(&mut self) {
        if let Phase::Sending(progress) = &self.phase {
            progress.cancel();
        }
    }
}

impl Upload {
    pub(super) fn new(cx: &mut Context<Player>) -> Self {
        Self {
            phase: Phase::Idle,
            serial: 0,
            file: None,
            artist: cx.new(|cx| SearchInput::with_placeholder("Из тегов MP3", cx)),
            title: cx.new(|cx| SearchInput::with_placeholder("Название трека", cx)),
            error: None,
        }
    }

    pub(in crate::player) fn visible(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    fn sending(&self, serial: u64) -> bool {
        self.serial == serial && matches!(self.phase, Phase::Sending(_))
    }

    fn failed(&mut self, message: &'static str) {
        self.error = Some(message);
        self.phase = Phase::Review;
    }

    pub(super) fn panel(&self, window: &Window, cx: &Context<Player>) -> Div {
        let c = palette(cx);
        let field = |name: &'static str, input: &Entity<SearchInput>| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .gap(px(5.))
                .child(
                    div()
                        .text_size(type_size::META)
                        .text_color(rgb(c.muted))
                        .child(name),
                )
                .child(input_frame(c, &input.read(cx).focus, window, false).child(input.clone()))
        };
        let mut card = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(13.))
            .rounded(px(tokens::R_MD))
            .bg(rgb(c.panel))
            .border_1()
            .border_color(rgb(c.stroke))
            .p(px(18.));
        if let Some(file) = &self.file {
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(Icon::Music.render(22., c.mark))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_ellipsis()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(file.name.clone()),
                    )
                    .child(
                        div()
                            .text_color(rgb(c.muted))
                            .text_size(type_size::META)
                            .child(format!("{:.2} МБ", file.size as f64 / 1048576.)),
                    ),
            );
        }
        let cancel = button(
            "upload-cancel",
            "Отмена",
            Action::Catalog(CancelAudio),
            false,
            cx,
        );
        let actions = div().flex().items_center().justify_end().gap(px(8.));
        match &self.phase {
            Phase::Review => {
                if self.file.is_some() {
                    card = card.child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(field("Исполнитель", &self.artist))
                            .child(field("Название", &self.title)),
                    );
                }
                card.child(
                    div()
                        .text_size(type_size::META)
                        .text_color(rgb(if self.error.is_some() {
                            c.danger
                        } else {
                            c.muted
                        }))
                        .child(self.error.unwrap_or(
                            "MP3 до 200 МБ. Загружай только записи, на которые у тебя есть права.",
                        )),
                )
                .child(
                    actions
                        .child(button(
                            "upload-replace",
                            "Выбрать файл",
                            Action::Catalog(ChooseAudio),
                            false,
                            cx,
                        ))
                        .child(cancel)
                        .when(self.file.is_some(), |row| {
                            row.child(button(
                                "upload-confirm",
                                "Загрузить в VK",
                                Action::Catalog(SendAudio),
                                true,
                                cx,
                            ))
                        }),
                )
            }
            Phase::Sending(progress) => {
                let percent = progress.percent();
                card.child(
                    div()
                        .text_color(rgb(c.mark))
                        .child(format!("Загрузка в VK · {percent}%")),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(5.))
                        .rounded_full()
                        .bg(rgb(c.stroke))
                        .child(
                            div()
                                .h_full()
                                .rounded_full()
                                .w(relative(percent as f32 / 100.))
                                .bg(rgb(c.progress)),
                        ),
                )
                .child(actions.child(cancel))
            }
            Phase::Saving => card.child("Сохраняем трек в «Моих треках»…"),
            Phase::Picking => card.child("Выбери MP3 до 200 МБ…"),
            Phase::Idle => card,
        }
    }
}

impl Player {
    pub(super) fn choose_audio(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let upload = &mut self.catalog.upload;
        if self.catalog.section != Section::Mine
            || !matches!(upload.phase, Phase::Idle | Phase::Review)
        {
            return;
        }
        window.focus(&self.focus, cx);
        upload.phase = Phase::Picking;
        upload.serial += 1;
        let serial = upload.serial;
        let generation = self.generation;
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Выбрать MP3".into()),
        });
        cx.spawn_in(window, async move |entity, cx| {
            let selected = match picker.await {
                Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                    let path = paths.remove(0);
                    Some(
                        cx.background_executor()
                            .spawn(async move { AudioFile::open(&path) })
                            .await,
                    )
                }
                Ok(Ok(_)) => None,
                _ => Some(Err("Не удалось открыть окно выбора файла.")),
            };
            let _ = entity.update_in(cx, |p, window, cx| {
                let upload = &mut p.catalog.upload;
                if p.generation != generation || upload.serial != serial {
                    return;
                }
                match selected {
                    None => {
                        upload.phase = if upload.file.is_some() {
                            Phase::Review
                        } else {
                            Phase::Idle
                        }
                    }
                    Some(Err(error)) => {
                        upload.file = None;
                        upload.failed(error);
                    }
                    Some(Ok(file)) => {
                        let (artist, title) = file.labels();
                        upload
                            .artist
                            .update(cx, |field, cx| field.set_text(artist, window, cx));
                        upload
                            .title
                            .update(cx, |field, cx| field.set_text(title, window, cx));
                        upload.file = Some(Arc::new(file));
                        upload.error = None;
                        upload.phase = Phase::Review;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::player) fn cancel_audio(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let upload = &mut self.catalog.upload;
        if matches!(upload.phase, Phase::Saving) {
            return;
        }
        if let Phase::Sending(progress) = &upload.phase {
            progress.cancel();
        }
        upload.serial += 1;
        upload.phase = Phase::Idle;
        upload.file = None;
        upload.error = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn send_audio(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let upload = &mut self.catalog.upload;
        if self.catalog.section != Section::Mine
            || !matches!(upload.phase, Phase::Review)
            || upload.file.is_none()
        {
            return;
        }
        let Some(native) = &self.native else { return };
        window.focus(&self.focus, cx);
        upload.error = None;
        upload.phase = Phase::Sending(Arc::default());
        upload.serial += 1;
        let serial = upload.serial;
        self.catalog
            .filter
            .update(cx, |field, cx| field.clear(window, cx));
        native.request(
            cx,
            move |p| p.catalog.upload.sending(serial),
            |client| client.audio_upload_server(),
            move |p, endpoint, cx| {
                if let Some(endpoint) = endpoint {
                    p.transfer_audio(serial, endpoint, cx);
                } else {
                    p.catalog
                        .upload
                        .failed("VK не выдал адрес для загрузки. Проверь доступ к аккаунту.");
                }
            },
        );
        cx.notify();
    }

    fn transfer_audio(&mut self, serial: u64, endpoint: Endpoint, cx: &mut Context<Self>) {
        let upload = &self.catalog.upload;
        let (Some(file), Phase::Sending(progress)) = (upload.file.clone(), &upload.phase) else {
            return;
        };
        let progress = progress.clone();
        let generation = self.generation;
        let timer = cx.background_executor().clone();
        let task = cx.background_spawn(async move { endpoint.send(&file, &progress) });
        cx.spawn(async move |entity, cx| {
            loop {
                timer.timer(Duration::from_millis(150)).await;
                let active = entity.update(cx, |p, cx| {
                    let active = p.generation == generation && p.catalog.upload.sending(serial);
                    if active {
                        cx.notify();
                    }
                    active
                });
                if !matches!(active, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |p, cx| {
                if p.generation != generation || !p.catalog.upload.sending(serial) {
                    return;
                }
                match result {
                    Ok(receipt) => p.finish_audio(serial, receipt, cx),
                    Err(msg) => p.catalog.upload.failed(msg),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn finish_audio(&mut self, serial: u64, receipt: Receipt, cx: &mut Context<Self>) {
        let Some(native) = &self.native else { return };
        let upload = &mut self.catalog.upload;
        upload.phase = Phase::Saving;
        let artist = upload.artist.read(cx).text.clone();
        let title = upload.title.read(cx).text.clone();
        let receipt = Arc::new(receipt);
        native.request(
            cx,
            move |p| {
                p.catalog.upload.serial == serial
                    && matches!(p.catalog.upload.phase, Phase::Saving)
            },
            move |client| client.save_audio(&receipt, &artist, &title),
            |p, result, cx| {
                let upload = &mut p.catalog.upload;
                if result.is_some() {
                    upload.file = None;
                    upload.phase = Phase::Idle;
                    if p.catalog.section == Section::Mine {
                        p.catalog_changed(cx);
                        p.catalog.notice = Some("Трек загружен в VK");
                    }
                } else {
                    upload.failed("VK не подтвердил сохранение. Проверь «Мои треки» перед повторной загрузкой.");
                }
            },
        );
    }
}
