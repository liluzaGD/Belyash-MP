use super::*;
use crate::{
    auth::Session,
    vk::{Client, Error},
    web_auth::{AuthError, AuthEvent, AuthView, LOGIN_URL, Token},
};

const LOGIN_TOP: f32 = 68.;
const LOGIN_BOTTOM: f32 = 20.;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Access {
    Checking,
    Guest,
    Authorizing,
    Active,
}

#[derive(Clone, Copy)]
pub(super) enum AccessAction {
    Login,
    Retry,
    Forget,
    Cancel,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum ClearKind {
    Logout,
    Forget,
}

impl Player {
    pub(super) fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        self.sign_in(window, cx, move || Client::restore(store));
    }

    pub(super) fn access_action(
        &mut self,
        action: AccessAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.access == Access::Authorizing && matches!(action, AccessAction::Cancel) {
            self.cancel_login(window, cx);
            return;
        }
        if self.access != Access::Guest || self.settings.logout == Logout::Clearing {
            return;
        }
        match action {
            AccessAction::Login => self.start_login(window, cx),
            AccessAction::Retry => self.restore_session(window, cx),
            AccessAction::Forget => {
                if let Err(error) = self.store.clear() {
                    self.login_error = Some(error.message());
                    cx.notify();
                    return;
                }
                self.login_error = None;
                self.start_profile_clear(ClearKind::Forget, window, cx);
                cx.notify();
            }
            AccessAction::Cancel => {}
        }
    }

    fn start_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        self.login_error = None;
        self.settings.logout = Logout::Idle;
        let (sender, receiver) = async_channel::unbounded();
        let bounds = crate::web_auth::bounds(window, LOGIN_TOP, LOGIN_BOTTOM, 560., 720.);
        let view = match AuthView::new(
            window,
            bounds,
            self.preferences,
            sender,
            self.profile.as_deref(),
        ) {
            Ok(view) => view,
            Err(_) => {
                self.access = Access::Guest;
                self.login_error = Some(
                    "Не удалось открыть официальную форму VK. Проверь, установлен ли Microsoft Edge WebView2.",
                );
                cx.notify();
                return;
            }
        };
        if view.open(LOGIN_URL, bounds).is_err() {
            drop(view);
            self.access = Access::Guest;
            self.login_error =
                Some("Не удалось открыть форму VK. Проверь подключение и попробуй ещё раз.");
            cx.notify();
            return;
        }
        self.login_view = Some(view);
        self.access = Access::Authorizing;
        let generation = self.generation;
        cx.notify();

        cx.spawn_in(window, async move |entity, cx| {
            while let Ok(event) = receiver.recv().await {
                if !entity
                    .update_in(cx, |player, window, cx| {
                        if player.generation != generation {
                            return false;
                        }
                        match event {
                            AuthEvent::Token(result)
                                if player.access == Access::Authorizing =>
                            {
                                player.finish_token(result, window, cx);
                            }
                            AuthEvent::LoadFailed if player.access == Access::Authorizing => {
                                player.login_view = None;
                                player.generation += 1;
                                player.access = Access::Guest;
                                player.login_error = Some(
                                    "Не удалось открыть форму VK. Проверь подключение и попробуй ещё раз.",
                                );
                                let focus = player.focus.clone();
                                window.focus(&focus, cx);
                                cx.notify();
                            }
                            _ => {}
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();

        let timer = cx.background_executor().clone();
        cx.spawn_in(window, async move |entity, cx| {
            loop {
                timer.timer(Duration::from_millis(200)).await;
                let alive = entity
                    .update_in(cx, |player, _, _| {
                        if player.generation != generation || player.access != Access::Authorizing {
                            return false;
                        }
                        let Some(view) = &player.login_view else {
                            return false;
                        };
                        view.poll_token();
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    fn cancel_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.login_view = None;
        self.generation += 1;
        self.access = Access::Guest;
        self.login_error = None;
        let focus = self.focus.clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    fn finish_token(
        &mut self,
        result: std::result::Result<Token, AuthError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.login_view = None;
        let focus = self.focus.clone();
        window.focus(&focus, cx);
        match result {
            Ok(token) => {
                self.access = Access::Checking;
                self.login_error = None;
                cx.notify();
                self.sign_in(window, cx, move || {
                    let session = Session::web(&token.access_token, token.expires_at)?;
                    Client::login(session).map(Some)
                });
            }
            Err(error) => {
                self.generation += 1;
                self.access = Access::Guest;
                self.login_error = Some(error.message());
                cx.notify();
            }
        }
    }

    fn sign_in(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        job: impl FnOnce() -> Result<Option<Client>, Error> + Send + 'static,
    ) {
        self.generation += 1;
        let generation = self.generation;
        self.login_error = None;
        self.access = Access::Checking;
        cx.notify();
        let task = cx.background_spawn(async move { job() });
        cx.spawn_in(window, async move |entity, cx| {
            let result = task.await;
            let _ = entity.update_in(cx, |p, window, cx| {
                if p.generation != generation {
                    return;
                }
                p.access = Access::Guest;
                match result {
                    Ok(Some(mut client)) => {
                        // Only the most recent, verified login can replace the stored account.
                        if let Err(error) = client.remember(p.store.clone()) {
                            p.login_error = Some(error.message());
                        } else {
                            p.start_api(client, window, cx);
                        }
                    }
                    Ok(None) => {}
                    Err(Error::Access) => {
                        p.login_error = Some("VK не разрешил этому аккаунту доступ к музыке.");
                    }
                    Err(error) => p.login_error = Some(error.message()),
                }
                let focus = p.focus.clone();
                window.focus(&focus, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn layout_login(&self, window: &Window) {
        if self.access == Access::Authorizing
            && let Some(view) = &self.login_view
        {
            let bounds = crate::web_auth::bounds(window, LOGIN_TOP, LOGIN_BOTTOM, 560., 720.);
            let _ = view.set_bounds(bounds);
        }
    }

    pub(super) fn start_profile_clear(
        &mut self,
        kind: ClearKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.generation += 1;
        let generation = self.generation;
        let (sender, receiver) = async_channel::unbounded();
        let view = match AuthView::hidden(window, self.preferences, sender, self.profile.as_deref())
        {
            Ok(view) => view,
            Err(_) => {
                self.profile_clear_failed(kind, window, cx);
                return;
            }
        };
        if view.clear_session().is_err() {
            drop(view);
            self.profile_clear_failed(kind, window, cx);
            return;
        }
        self.login_view = Some(view);
        self.settings.logout = Logout::Clearing;
        cx.notify();
        cx.spawn_in(window, async move |entity, cx| {
            while let Ok(event) = receiver.recv().await {
                let AuthEvent::Cleared(ok) = event else {
                    continue;
                };
                let _ = entity.update_in(cx, |player, window, cx| {
                    if player.generation != generation {
                        return;
                    }
                    player.login_view = None;
                    player.finish_profile_clear(kind, ok, window, cx);
                });
                break;
            }
        })
        .detach();
    }

    fn profile_clear_failed(
        &mut self,
        kind: ClearKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match kind {
            ClearKind::Logout => self.settings.logout = Logout::Failed,
            ClearKind::Forget => {
                self.settings.logout = Logout::Idle;
                self.access = Access::Guest;
                self.login_error = Some("Не удалось удалить данные входа VK. Попробуй ещё раз.");
                let focus = self.focus.clone();
                window.focus(&focus, cx);
            }
        }
        cx.notify();
    }

    fn finish_profile_clear(
        &mut self,
        kind: ClearKind,
        success: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match kind {
            ClearKind::Logout => {
                if !success {
                    self.settings.logout = Logout::Failed;
                    cx.notify();
                    return;
                }
                self.settings.logout = Logout::Idle;
                self.reset_session(cx);
                let focus = self.focus.clone();
                window.focus(&focus, cx);
            }
            ClearKind::Forget => {
                self.settings.logout = Logout::Idle;
                self.access = Access::Guest;
                self.login_error =
                    (!success).then_some("Не удалось удалить данные входа VK. Попробуй ещё раз.");
                let focus = self.focus.clone();
                window.focus(&focus, cx);
                cx.notify();
            }
        }
    }

    pub(super) fn access_screen(&self, _: &Window, cx: &Context<Self>) -> Div {
        use AccessAction::*;
        let c = palette(cx);
        if self.access == Access::Authorizing {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .bg(linear_gradient(
                    150.,
                    linear_color_stop(rgb(c.tint), 0.),
                    linear_color_stop(rgb(c.background), 0.72),
                ))
                .text_color(rgb(c.text))
                .font_family("Segoe UI")
                .text_size(px(14.))
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|p, event: &gpui::KeyDownEvent, window, cx| {
                    if !event.is_held
                        && event.keystroke.key == "escape"
                        && p.access == Access::Authorizing
                    {
                        p.act(Action::Access(Cancel), window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_none()
                        .h(px(LOGIN_TOP))
                        .px(px(23.))
                        .child(div().w(px(180.)).flex().child(button(
                            "cancel-login",
                            "←  Назад",
                            Action::Access(Cancel),
                            false,
                            cx,
                        )))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .items_center()
                                .justify_center()
                                .gap(px(10.))
                                .child(logo(34.))
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(px(16.))
                                        .child("Вход через VK"),
                                ),
                        )
                        .child(
                            div()
                                .w(px(180.))
                                .flex()
                                .justify_end()
                                .text_size(px(13.))
                                .text_color(rgb(c.muted))
                                .child("Официальная форма VK"),
                        ),
                )
                .child(div().flex_1().min_h(px(0.)));
        }

        let guest = self.access == Access::Guest;
        let clearing = self.settings.logout == Logout::Clearing;
        let detail = if self.access == Access::Checking {
            "Проверяем вход в VK…"
        } else if clearing {
            "Удаляем данные входа VK…"
        } else {
            "Войди через VK, чтобы открыть свою музыку и плейлисты. Плеер сохранит сеанс на этом компьютере."
        };
        let action = |id, label, action, selected| {
            button(id, label, Action::Access(action), selected, cx)
                .h(px(40.))
                .justify_center()
        };
        let mut card = div()
            .w(px(466.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.))
            .px(px(30.))
            .py(px(24.))
            .rounded(px(24.))
            .bg(rgb(c.panel))
            .border_1()
            .border_color(rgb(c.stroke))
            .child(logo(60.))
            .child(
                div()
                    .text_size(px(24.))
                    .font_weight(FontWeight::BOLD)
                    .child(TITLE),
            )
            .child(
                div()
                    .text_center()
                    .w_full()
                    .text_color(rgb(c.muted))
                    .child(detail),
            )
            .when_some(self.login_error, |v, message| {
                v.child(
                    div()
                        .text_center()
                        .w_full()
                        .text_color(rgb(c.danger))
                        .child(message),
                )
            });

        if guest && !clearing {
            card = card
                .child(action("login", "Войти через VK", Login, true).w_full())
                .child(
                    div()
                        .text_size(px(13.))
                        .text_center()
                        .w_full()
                        .text_color(rgb(c.muted))
                        .child("Пароль и коды вводятся только на официальной форме VK."),
                );
            if self.store.exists() {
                card = card.child(
                    div()
                        .w_full()
                        .flex()
                        .gap(px(8.))
                        .child(action("retry-login", "Повторить вход", Retry, false).flex_1())
                        .child(action("forget-login", "Забыть сеанс", Forget, false).flex_1()),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .bg(linear_gradient(
                150.,
                linear_color_stop(rgb(c.tint), 0.),
                linear_color_stop(rgb(c.background), 0.72),
            ))
            .text_color(rgb(c.text))
            .font_family("Segoe UI")
            .text_size(px(14.))
            .track_focus(&self.focus)
            .child(card)
    }
}
