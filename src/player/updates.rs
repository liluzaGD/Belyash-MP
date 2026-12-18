use super::*;
use crate::{
    search_input::SearchInput,
    updates::{self, CURRENT, CheckError, Package, Progress, Report, Repository},
};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy)]
pub(super) enum UpdateAction {
    Check,
    Install,
    Stop,
    Later,
    Edit,
    Save,
    Cancel,
}

struct Transfer {
    progress: Progress,
    cancel: Arc<AtomicBool>,
}

impl Transfer {
    fn can_cancel(&self) -> bool {
        matches!(self.progress, Progress::Download(_)) && !self.cancel.load(Ordering::Acquire)
    }

    fn label(&self) -> String {
        match self.progress {
            Progress::Download(_) if self.cancel.load(Ordering::Acquire) => {
                "Отменяем загрузку…".into()
            }
            Progress::Download(percent) => format!("Загрузка · {percent}%"),
            Progress::Verify => "Проверяем файл…".into(),
            Progress::Prepare => "Перезапускаем плеер…".into(),
        }
    }

    fn bar(&self, cx: &Context<Player>) -> Div {
        let c = palette(cx);
        let fraction = match self.progress {
            Progress::Download(percent) => percent as f32 / 100.,
            _ => 1.,
        };
        div()
            .w_full()
            .h(px(5.))
            .rounded_full()
            .bg(rgb(c.stroke))
            .child(
                div()
                    .h_full()
                    .w(relative(fraction))
                    .rounded_full()
                    .bg(rgb(c.mark)),
            )
    }
}

pub(super) struct UpdateView {
    repo: Option<Repository>,
    fixed: bool,
    pub field: gpui::Entity<SearchInput>,
    pub editing: bool,
    field_error: Option<&'static str>,
    checking: bool,
    result: Option<Result<Report, CheckError>>,
    deferred: Option<String>,
    transfer: Option<Transfer>,
    error: Option<&'static str>,
    updated: bool,
}

impl UpdateView {
    pub fn new(cx: &mut Context<Player>) -> Self {
        let bundled = Repository::bundled();
        let fixed = bundled.is_some();
        let repo = bundled.or_else(Repository::local);
        let field = cx.new(|cx| SearchInput::with_placeholder("Логин/репозиторий", cx));
        let flag = std::env::args_os().nth(1);
        Self {
            repo,
            fixed,
            field,
            editing: false,
            field_error: None,
            checking: false,
            result: None,
            deferred: None,
            transfer: None,
            error: flag
                .as_deref()
                .is_some_and(|v| v == "--belyash-update-failed")
                .then_some("Установка не удалась. Закрой другие копии плеера и повтори."),
            updated: flag.as_deref().is_some_and(|v| v == "--belyash-updated"),
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.transfer.is_some()
    }

    fn available(&self) -> Option<&Package> {
        match &self.result {
            Some(Ok(Report::New(package))) => Some(package),
            _ => None,
        }
    }

    fn status(&self) -> String {
        if let Some(transfer) = &self.transfer {
            transfer.label()
        } else if let Some(error) = self.error {
            error.into()
        } else if self.checking {
            "Проверяем GitHub…".into()
        } else if self.repo.is_none() {
            "Укажи репозиторий GitHub для обновлений".into()
        } else {
            match &self.result {
                Some(Ok(Report::Current)) if self.updated => "Обновление установлено".into(),
                Some(Ok(Report::Current)) => "Установлена последняя версия".into(),
                Some(Ok(Report::New(package))) => {
                    format!("Доступна v{} · с перезапуском", package.version)
                }
                Some(Err(error)) => error.message().into(),
                None => "Проверка обновлений на GitHub".into(),
            }
        }
    }
}

impl Player {
    fn start_update(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.updates;
        if state.busy() || state.checking || state.editing {
            return;
        }
        let Some(package) = state.available().cloned() else {
            return;
        };
        state.deferred = None;
        state.error = None;
        let cancel = Arc::new(AtomicBool::new(false));
        state.transfer = Some(Transfer {
            progress: Progress::Download(0),
            cancel: cancel.clone(),
        });
        let (tx, rx) = async_channel::unbounded();
        let task = cx.background_spawn(async move {
            updates::install(package, &cancel, |progress| {
                let _ = tx.try_send(progress);
            })
        });
        cx.spawn(async move |entity, cx| {
            while let Ok(progress) = rx.recv().await {
                if entity
                    .update(cx, |p, cx| {
                        if let Some(transfer) = &mut p.updates.transfer {
                            transfer.progress = progress;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
            let result = task.await;
            let _ = entity.update(cx, |p, cx| {
                if let Err(message) = result {
                    let transfer = p.updates.transfer.take();
                    if !transfer.is_some_and(|t| t.cancel.load(Ordering::Acquire)) {
                        p.updates.error = Some(message);
                    }
                    cx.notify();
                } else {
                    cx.quit();
                }
            });
        })
        .detach();
    }

    pub(super) fn schedule_updates(&mut self, cx: &mut Context<Self>) {
        cx.background_spawn(async { updates::cleanup() }).detach();
        self.check_for_updates(false, cx);
        let timer = cx.background_executor().clone();
        cx.spawn(async move |player, cx| {
            loop {
                timer.timer(Duration::from_secs(6 * 3600)).await;
                if player
                    .update(cx, |p, cx| p.check_for_updates(false, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn check_for_updates(&mut self, manual: bool, cx: &mut Context<Self>) {
        let Some(repo) = self.updates.repo.clone() else {
            return;
        };
        if self.updates.checking || self.updates.busy() || self.updates.editing {
            return;
        }
        self.updates.checking = true;
        if manual {
            self.updates.deferred = None;
            self.updates.error = None;
            self.updates.updated = false;
        }
        let task = cx.background_spawn(async move { repo.check() });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |p, cx| {
                p.updates.checking = false;
                // Keep a known upgrade available during transient connectivity failures.
                if manual || result.is_ok() || p.updates.available().is_none() {
                    p.updates.result = Some(result);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn update_action(
        &mut self,
        action: UpdateAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.updates;
        match action {
            UpdateAction::Stop => {
                if let Some(t) = &state.transfer
                    && t.can_cancel()
                {
                    t.cancel.store(true, Ordering::Release);
                }
            }
            _ if state.busy() => (),
            UpdateAction::Install => self.start_update(cx),
            UpdateAction::Later => {
                state.deferred = state.available().map(|p| p.version.clone());
                state.error = None;
            }
            UpdateAction::Check => self.check_for_updates(true, cx),
            _ if state.fixed || self.page != Page::Settings || state.checking => (),
            UpdateAction::Edit => {
                state.field_error = None;
                state.editing = true;
                window.focus(&state.field.read(cx).focus.clone(), cx);
            }
            UpdateAction::Cancel => {
                state.editing = false;
                state.field_error = None;
                window.focus(&self.focus, cx);
            }
            UpdateAction::Save => {
                let Some(repo) = Repository::parse(&state.field.read(cx).text) else {
                    state.field_error = Some("Укажи GitHub в формате логин/Belyash-MP");
                    return;
                };
                if repo.save_local().is_err() {
                    state.field_error = Some("Не удалось сохранить адрес");
                    return;
                }
                state.repo = Some(repo);
                state.editing = false;
                state.field_error = None;
                state.result = None;
                window.focus(&self.focus, cx);
                self.check_for_updates(true, cx);
            }
        }
    }

    pub(super) fn update_prompt(&self, cx: &Context<Self>) -> Option<Div> {
        let state = &self.updates;
        if self.page == Page::Settings && self.access == Access::Active {
            return None;
        }
        let c = palette(cx);
        let panel = div()
            .flex()
            .flex_none()
            .flex_col()
            .items_center()
            .gap(px(7.))
            .mb(px(10.))
            .p(px(9.))
            .rounded(px(12.))
            .bg(rgb(c.tint))
            .text_size(px(13.))
            .text_center()
            .text_color(rgb(c.mark));
        let small = |id, label, action, selected| {
            button(id, label, Action::Update(action), selected, cx)
                .text_size(px(13.))
                .h(px(32.))
                .px(px(8.))
        };
        if let Some(t) = &state.transfer {
            return Some(
                panel
                    .child(t.label())
                    .child(t.bar(cx))
                    .when(t.can_cancel(), |v| {
                        v.child(small("update-stop", "Отменить", UpdateAction::Stop, false))
                    }),
            );
        }
        let Some(package) = state.available() else {
            return state.error.map(|message| {
                panel.text_color(rgb(c.danger)).child(message).child(small(
                    "update-dismiss",
                    "Понятно",
                    UpdateAction::Later,
                    false,
                ))
            });
        };
        if state.deferred.as_deref() == Some(&package.version) || state.checking {
            return None;
        }
        Some(
            panel
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Доступна v{}", package.version)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(if state.error.is_some() {
                            c.danger
                        } else {
                            c.muted
                        }))
                        .child(state.error.unwrap_or("Плеер перезапустится")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(small(
                            "update-get",
                            if state.error.is_some() {
                                "Повторить"
                            } else {
                                "Обновить"
                            },
                            UpdateAction::Install,
                            true,
                        ))
                        .child(small("update-later", "Позже", UpdateAction::Later, false)),
                ),
        )
    }

    pub(super) fn update_settings(&self, window: &Window, cx: &Context<Self>) -> Div {
        let state = &self.updates;
        let c = palette(cx);
        let status = state.status();
        let mut actions = div().flex().items_center().flex_none().gap(px(5.));
        if let Some(t) = &state.transfer {
            if t.can_cancel() {
                actions = actions.child(button(
                    "settings-stop",
                    "Отменить",
                    Action::Update(UpdateAction::Stop),
                    false,
                    cx,
                ));
            }
        } else if !state.checking && !state.editing {
            if state.available().is_some() {
                actions = actions.child(button(
                    "settings-get",
                    if state.error.is_some() {
                        "Повторить"
                    } else {
                        "Обновить"
                    },
                    Action::Update(UpdateAction::Install),
                    true,
                    cx,
                ));
            }
            if state.repo.is_some() {
                actions = actions.child(button(
                    "check-update",
                    if state.available().is_some() {
                        "Проверить"
                    } else {
                        "Проверить обновления"
                    },
                    Action::Update(UpdateAction::Check),
                    false,
                    cx,
                ));
            }
            if !state.fixed {
                actions = actions.child(button(
                    "update-source",
                    "Источник",
                    Action::Update(UpdateAction::Edit),
                    state.repo.is_none(),
                    cx,
                ));
            }
        }
        let mut block = div().flex().flex_col().gap(px(10.)).py(px(16.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .min_w(px(0.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(15.))
                                .child(format!(
                                    "{SHORT_NAME} v{}",
                                    crate::updates::display_version(CURRENT)
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(rgb(if state.error.is_some() {
                                    c.danger
                                } else {
                                    c.muted
                                }))
                                .child(status),
                        )
                        .children(state.repo.as_ref().map(|repo| {
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(c.muted))
                                .text_ellipsis()
                                .child(format!("github.com/{}", repo.slug()))
                        })),
                )
                .child(actions),
        );
        if let Some(transfer) = &state.transfer {
            block = block.child(transfer.bar(cx));
        }
        if state.editing {
            block = block
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w(px(0.))
                                .items_center()
                                .rounded(px(9.))
                                .border_1()
                                .border_color(rgb(
                                    if state.field.read(cx).focus.is_focused(window) {
                                        c.mark
                                    } else {
                                        c.stroke
                                    },
                                ))
                                .bg(rgb(c.background))
                                .h(px(38.))
                                .px(px(10.))
                                .child(state.field.clone()),
                        )
                        .child(button(
                            "update-cancel",
                            "Отмена",
                            Action::Update(UpdateAction::Cancel),
                            false,
                            cx,
                        ))
                        .child(button(
                            "update-save",
                            "Сохранить",
                            Action::Update(UpdateAction::Save),
                            true,
                            cx,
                        )),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(if state.field_error.is_some() {
                            c.danger
                        } else {
                            c.muted
                        }))
                        .child(state.field_error.unwrap_or(
                            "Выбирай только свой или доверенный репозиторий Belyash MP.",
                        )),
                );
        }
        block
    }
}
