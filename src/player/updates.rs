use super::*;
use crate::{
    search_input::SearchInput,
    updates::{CURRENT, CheckError, Report, Repository},
};

#[derive(Clone, Copy)]
pub(super) enum UpdateAction {
    Check,
    Open,
    Later,
    Edit,
    Save,
    Cancel,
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
}

impl UpdateView {
    pub fn new(cx: &mut Context<Player>) -> Self {
        let bundled = Repository::bundled();
        let fixed = bundled.is_some();
        let repo = bundled.or_else(Repository::local);
        let field = cx.new(|cx| SearchInput::with_placeholder("Логин/репозиторий", cx));
        Self {
            repo,
            fixed,
            field,
            editing: false,
            field_error: None,
            checking: false,
            result: None,
            deferred: None,
        }
    }

    fn available(&self) -> Option<(&str, &str, &'static str)> {
        if let Some(Ok(Report::New {
            version,
            url,
            installer,
        })) = &self.result
        {
            Some((
                version,
                url,
                if *installer {
                    "Скачать"
                } else {
                    "К релизу"
                },
            ))
        } else {
            None
        }
    }
}

impl Player {
    pub(super) fn schedule_updates(&mut self, cx: &mut Context<Self>) {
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
        if self.updates.checking {
            return;
        }
        self.updates.checking = true;
        if manual {
            self.updates.deferred = None;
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
            UpdateAction::Open => {
                if let Some((_, url, _)) = state.available() {
                    cx.open_url(url);
                }
            }
            UpdateAction::Later => state.deferred = state.available().map(|(v, _, _)| v.to_owned()),
            UpdateAction::Check => self.check_for_updates(true, cx),
            _ if state.fixed || self.page != Page::Settings || state.checking => return,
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
        let (version, _, label) = self.updates.available()?;
        if self.updates.deferred.as_deref() == Some(version) || self.page == Page::Settings {
            return None;
        }
        let c = palette(cx);
        Some(
            div()
                .flex()
                .flex_none()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .mb(px(10.))
                .p(px(9.))
                .rounded(px(12.))
                .bg(rgb(c.tint))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(c.mark))
                        .child(format!("Доступна версия {version}")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            button(
                                "update-get",
                                label,
                                Action::Update(UpdateAction::Open),
                                true,
                                cx,
                            )
                            .h(px(32.))
                            .px(px(9.)),
                        )
                        .child(
                            button(
                                "update-later",
                                "Позже",
                                Action::Update(UpdateAction::Later),
                                false,
                                cx,
                            )
                            .h(px(32.))
                            .px(px(9.)),
                        ),
                ),
        )
    }

    pub(super) fn update_settings(&self, window: &Window, cx: &Context<Self>) -> Div {
        let state = &self.updates;
        let c = palette(cx);
        let status = if state.checking {
            "Проверяем GitHub…".to_string()
        } else if state.repo.is_none() {
            "Укажи репозиторий GitHub для обновлений".into()
        } else {
            match &state.result {
                Some(Ok(Report::Current)) => "Установлена последняя версия".into(),
                Some(Ok(Report::New { version, .. })) => format!("Доступна версия {version}"),
                Some(Err(error)) => error.message().into(),
                None => "Проверка обновлений на GitHub".into(),
            }
        };
        let mut actions = div().flex().items_center().gap(px(5.));
        if !state.checking && !state.editing {
            if let Some((_, _, label)) = state.available() {
                actions = actions.child(button(
                    "settings-get",
                    label,
                    Action::Update(UpdateAction::Open),
                    true,
                    cx,
                ));
            }
            if state.repo.is_some() {
                actions = actions.child(button(
                    "check-update",
                    "Проверить обновления",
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
                                    "{SHORT_NAME} {}",
                                    crate::updates::display_version(CURRENT)
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(rgb(c.muted))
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
