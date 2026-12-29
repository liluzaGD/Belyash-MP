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
            .h(px(6.))
            .rounded_full()
            .bg(rgb(c.stroke))
            .child(
                div()
                    .h_full()
                    .rounded_full()
                    .bg(rgb(c.progress))
                    .with_spring(
                        "download-progress",
                        gpui::SpringAnimation::new(motion::HOVER).to(fraction),
                        |v, t| v.w(relative(t)),
                    ),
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
    next_check: Option<Task<()>>,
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
            next_check: None,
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
    }

    fn schedule_next_check(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(delay);
        self.updates.next_check = Some(cx.spawn(async move |player, cx| {
            timer.await;
            let _ = player.update(cx, |p, cx| p.check_for_updates(false, cx));
        }));
    }

    fn check_for_updates(&mut self, manual: bool, cx: &mut Context<Self>) {
        let Some(repo) = self.updates.repo.clone() else {
            return;
        };
        if self.updates.checking || self.updates.busy() || self.updates.editing {
            if !manual {
                self.schedule_next_check(Duration::from_secs(300), cx);
            }
            return;
        }
        self.updates.checking = true;
        if manual {
            self.updates.deferred = None;
            self.updates.error = None;
            self.updates.updated = false;
        }
        let task = cx.background_spawn(async move { repo.check(manual) });
        cx.spawn(async move |entity, cx| {
            let updates::Check {
                result,
                next,
                deferred,
            } = task.await;
            let _ = entity.update(cx, |p, cx| {
                p.schedule_next_check(next, cx);
                p.updates.checking = false;
                // Keep a known upgrade available during transient connectivity failures.
                if result.is_ok() || p.updates.available().is_none() {
                    p.updates.result = Some(result);
                    p.updates.deferred = if deferred {
                        p.updates.available().map(|pkg| pkg.version.clone())
                    } else {
                        None
                    };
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
                if let (Some(repo), Some(version)) = (state.repo.clone(), state.deferred.clone()) {
                    cx.background_spawn(async move { repo.defer_offer(&version) })
                        .detach();
                }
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

    // Keep a manual check on the login card even when the automatic check
    // found nothing, failed, or the user dismissed a previously offered update.
    pub(super) fn guest_updates(&self, cx: &Context<Self>) -> Option<Div> {
        let state = &self.updates;
        if self.show_update_prompt() {
            return None;
        }
        state.repo.as_ref()?;
        let c = palette(cx);
        let version = updates::display_version(CURRENT);
        let mut footer = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .border_t_1()
            .border_color(rgb(c.stroke))
            .pt(px(12.))
            .text_size(type_size::META)
            .text_color(rgb(c.muted));
        let row = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(px(6.));
        if state.checking {
            return Some(
                footer.child(
                    row.h(px(34.))
                        .child(format!("v{version}"))
                        .child("Проверяем обновления…"),
                ),
            );
        }
        let (caption, label, action) = if let Some(package) = state.available() {
            // "Later" hides the large prompt. Keep the download one click away.
            (
                format!("Доступна v{}", package.version),
                "Скачать и обновить",
                UpdateAction::Install,
            )
        } else {
            let caption = match state.result {
                Some(Ok(Report::Current)) if state.updated => format!("v{version} · Обновлено"),
                Some(Ok(Report::Current)) => format!("v{version} · Актуальна"),
                _ => format!("v{version}"),
            };
            (caption, "Проверить обновления", UpdateAction::Check)
        };
        let control = button("guest-update", label, Action::Update(action), false, cx)
            .h(px(34.))
            .px(px(11.))
            .text_size(type_size::META)
            .child(Icon::Refresh.render(15., c.secondary));
        footer = footer.child(row.child(caption).child(control));
        if state.error.is_some() || matches!(state.result, Some(Err(_))) {
            footer = footer.child(div().text_color(rgb(c.danger)).child(state.status()));
        }
        Some(footer)
    }

    fn show_update_prompt(&self) -> bool {
        let state = &self.updates;
        self.access != Access::Authorizing
            && !state.checking
            && !state.editing
            && (state.busy()
                || state.error.is_some()
                || state
                    .available()
                    .is_some_and(|p| state.deferred.as_deref() != Some(p.version.as_str())))
    }

    pub(super) fn with_update_prompt(&self, root: Div, cx: &Context<Self>) -> Div {
        let Some(prompt) = self.update_prompt(cx) else {
            return root;
        };
        root.capture_key_down(cx.listener(|p, event: &gpui::KeyDownEvent, w, cx| {
            if !event.is_held && event.keystroke.key == "escape" && !p.updates.busy() {
                p.act(Action::Update(UpdateAction::Later), w, cx);
            }
            cx.stop_propagation();
        }))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .bg(rgba(0x00000088))
                .flex()
                .items_center()
                .justify_center()
                .child(prompt),
        )
    }

    fn update_prompt(&self, cx: &Context<Self>) -> Option<Div> {
        if !self.show_update_prompt() {
            return None;
        }
        let state = &self.updates;
        let c = palette(cx);
        let mut panel = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.))
            .w(px(416.))
            .max_w_full()
            .p(px(28.))
            .rounded(px(tokens::R_SM))
            .bg(rgb(c.panel))
            .border_1()
            .border_color(rgb(c.stroke))
            .text_size(type_size::BODY)
            .text_center()
            .text_color(rgb(c.text))
            .child(self.app_logo(52.));
        let title = state.available().map_or_else(
            || "Обновление плеера".to_owned(),
            |package| format!("Доступна {SHORT_NAME} v{}", package.version),
        );
        panel = panel.child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(type_size::SECTION)
                .child(title),
        );
        if let Some(t) = &state.transfer {
            return Some(
                panel
                    .child(t.label())
                    .child(t.bar(cx))
                    .when(t.can_cancel(), |v| {
                        v.child(button(
                            "update-stop",
                            "Отменить",
                            Action::Update(UpdateAction::Stop),
                            false,
                            cx,
                        ))
                    }),
            );
        }
        let has_update = state.available().is_some();
        let explanation = state.error.unwrap_or(
            "Плеер скачает и проверит обновление, затем перезапустится. Воспроизведение остановится.");
        let mut actions = div()
            .flex()
            .justify_center()
            .gap(px(10.))
            .mt(px(6.))
            .child(button(
                "update-later",
                if has_update {
                    "Позже"
                } else {
                    "Понятно"
                },
                Action::Update(UpdateAction::Later),
                false,
                cx,
            ));
        if has_update {
            actions = actions.child(button(
                "update-get",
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
        Some(
            panel
                .child(
                    div()
                        .text_color(rgb(if state.error.is_some() {
                            c.danger
                        } else {
                            c.secondary
                        }))
                        .line_height(px(23.))
                        .child(explanation),
                )
                .child(actions),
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
                                .text_size(type_size::BODY)
                                .child(format!(
                                    "{SHORT_NAME} v{}",
                                    crate::updates::display_version(CURRENT)
                                )),
                        )
                        .child(
                            div()
                                .text_size(type_size::META)
                                .text_color(rgb(if state.error.is_some() {
                                    c.danger
                                } else {
                                    c.muted
                                }))
                                .child(status),
                        )
                        .children(state.repo.as_ref().map(|repo| {
                            div()
                                .text_size(type_size::META)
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
                            input_frame(
                                c,
                                &state.field.read(cx).focus,
                                window,
                                state.field_error.is_some(),
                            )
                            .flex_1()
                            .h(px(40.))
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
                        .text_size(type_size::META)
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

#[cfg(test)]
#[test]
#[ignore = "opens a guest GPUI window and checks the public release without a VK session"]
fn guest_update_before_login() {
    // The test executable cannot launch the installer. Exercise the same
    // actions as the login card, including a retry after a failed check.
    assert!(
        !std::env::current_exe()
            .unwrap()
            .file_name()
            .unwrap()
            .eq_ignore_ascii_case(std::ffi::OsStr::new("Belyash MP.exe"))
    );
    let success = Rc::new(Cell::new(false));
    let passed = success.clone();
    application().run(move |cx| {
        let opening = cx.open_window(
            WindowOptions {
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(900.), px(600.)),
                    cx,
                ))),
                ..Default::default()
            },
            move |w, cx| {
                cx.new(|cx| {
                    let path = std::env::temp_dir()
                        .join(format!("belyash-guest-{:016x}.bin", fastrand::u64(..)));
                    let mut player = Player::with_store(w, cx, crate::auth::Store::at(path));
                    player.updates.repo = None; // suppress the scheduled check for this fixture
                    player
                })
            },
        );
        let timer = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            let handle = opening.await.unwrap();
            let mut requested = false;
            let mut shown = false;
            for _ in 0..180 {
                timer.timer(Duration::from_millis(100)).await;
                let done = handle
                    .update(cx, |p, w, cx| {
                        if p.access != Access::Guest || p.updates.checking {
                            return false;
                        }
                        let repo = Repository::parse("liluzaGD/Belyash-MP").unwrap();
                        if !requested {
                            p.updates.repo = Some(repo);
                            p.login_error = Some("VK недоступен");
                            p.updates.result = Some(Err(CheckError::Network));
                            assert!(p.guest_updates(cx).is_some());
                            p.act(Action::Update(UpdateAction::Check), w, cx);
                            requested = p.updates.checking;
                            return false;
                        }
                        assert!(matches!(p.updates.result, Some(Ok(_))));
                        assert!(p.updates.next_check.is_some());
                        let release = serde_json::json!({
                            "tag_name":"v1.3", "draft":false, "prerelease":false,
                            "assets":[{"name":"Belyash-MP-Setup.exe","state":"uploaded","size":10,
                                       "digest":format!("sha256:{}", "ab".repeat(32))}]
                        });
                        p.updates.result =
                            Some(repo.compare(release.to_string().as_bytes(), "1.2.1"));
                        assert!(p.update_prompt(cx).is_some());
                        if !shown {
                            shown = true;
                            cx.notify();
                            return false; // render a frame with the automatic prompt
                        }
                        p.access = Access::Active;
                        assert!(p.update_prompt(cx).is_some());
                        p.access = Access::Authorizing;
                        assert!(p.update_prompt(cx).is_none());
                        p.access = Access::Guest;
                        p.act(Action::Update(UpdateAction::Later), w, cx);
                        assert!(p.update_prompt(cx).is_none() && p.guest_updates(cx).is_some());
                        p.act(Action::Update(UpdateAction::Install), w, cx);
                        assert!(p.updates.busy() && p.update_prompt(cx).is_some());
                        p.act(Action::Access(AccessAction::Login), w, cx);
                        assert!(
                            p.access == Access::Guest
                                && p.login_view.is_none()
                                && !p.store.exists()
                        );
                        p.act(Action::Update(UpdateAction::Stop), w, cx);
                        passed.set(
                            p.updates
                                .transfer
                                .as_ref()
                                .unwrap()
                                .cancel
                                .load(Ordering::Acquire),
                        );
                        true
                    })
                    .unwrap();
                if done {
                    break;
                }
            }
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        })
        .detach();
    });
    assert!(
        success.get(),
        "guest update check, install or cancellation failed"
    );
}
