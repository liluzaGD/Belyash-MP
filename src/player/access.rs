use super::*;
use crate::{
    auth::Session,
    vk::{Client, Error},
    web_auth::{AuthError, AuthEvent, AuthView, Token},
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
    fn login_top(&self) -> f32 {
        LOGIN_TOP + if self.snow.is_some() { 27. } else { 0. }
    }

    pub(super) fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        self.sign_in(window, cx, true, move || Client::restore(store));
    }

    // Keep the same player generation, queue and Windows media session throughout
    // renewal. Only this app's existing VK profile can authorize the same account.
    pub(super) fn renew_session(&mut self, user: i64, window: &mut Window, cx: &mut Context<Self>) {
        let generation = self.generation;
        let profile = self.profile.clone();
        let settings = self.preferences;
        let store = self.store.clone();
        let timer = cx.background_executor().clone();
        cx.spawn_in(window, async move |entity, cx| {
            let current = |p: &Player| {
                p.generation == generation
                    && match &p.native {
                        Some(n) => p.access == Access::Active && n.user_id() == user,
                        None => p.access == Access::Checking,
                    }
            };
            let Ok(Some(parent)) =
                entity.update_in(cx, |p, w, _| current(p).then(|| AuthView::parent(w)))
            else {
                return;
            };
            // Creating a WebView2 controller pumps Windows messages. Never hold
            // a GPUI entity borrow over creation, polling, or destruction.
            let (events, rx) = async_channel::unbounded();
            #[cfg(test)]
            if store.fixture.is_some() {
                let _ = events.try_send(AuthEvent::Token(Ok(Token {
                    access_token: crate::vk::tests::TOKEN.into(),
                    expires_at: None,
                })));
            }
            let view = if rx.is_empty() {
                parent
                    .and_then(|hwnd| {
                        AuthView::for_renewal(hwnd, settings, events, profile.as_deref())
                    })
                    .ok()
            } else {
                None
            };
            let started = std::time::Instant::now();
            let token = loop {
                if !entity.update_in(cx, |p, _, _| current(p)).unwrap_or(false) {
                    return;
                }
                match rx.try_recv() {
                    Ok(AuthEvent::Token(Ok(token))) => break Ok(token),
                    Ok(AuthEvent::Token(Err(AuthError::Network | AuthError::Format))) => {
                        break Err(Error::Network);
                    }
                    Ok(AuthEvent::Token(Err(_))) => break Err(Error::Auth),
                    Ok(AuthEvent::LoadFailed { id, .. })
                        if view.as_ref().is_some_and(|v| v.current_navigation(id)) =>
                    {
                        break Err(Error::Network);
                    }
                    _ => {}
                }
                let Some(view) = &view else {
                    break Err(Error::Network);
                };
                if started.elapsed() > Duration::from_secs(12) {
                    break Err(if view.needs_interaction() {
                        Error::Auth
                    } else {
                        Error::Network
                    });
                }
                view.poll_renewal();
                timer.timer(Duration::from_millis(200)).await;
            };
            drop(view);
            let candidate = timer
                .spawn(async move {
                    let token = token?;
                    let session = Session::web(&token.access_token, token.expires_at)?;
                    Client::renew(session, user, &store)
                })
                .await;
            let _ = entity.update_in(cx, |p, w, cx| {
                // In particular, never persist a late response after logout.
                if current(p) {
                    p.finish_renewal(candidate, w, cx);
                }
            });
        })
        .detach();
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
        if matches!(action, AccessAction::Login)
            && self.native.as_ref().is_some_and(|n| n.needs_login())
        {
            self.reset_session(cx);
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

    // WebView2 creates its controller in a nested Windows message loop. While
    // that runs, timers and UI callbacks must be able to access GPUI normally.
    // Keep creation on the UI thread, outside any entity/window update.
    fn create_webview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        ready: impl FnOnce(
            &mut Player,
            Result<AuthView>,
            async_channel::Receiver<AuthEvent>,
            &mut Window,
            &mut Context<Self>,
        ) + 'static,
    ) {
        self.generation += 1;
        let generation = self.generation;
        let settings = self.preferences;
        let profile = self.profile.clone();
        cx.notify();
        cx.spawn_in(window, async move |entity, cx| {
            let Ok(Some(parent)) = entity.update_in(cx, |p, w, _| {
                (p.generation == generation).then(|| AuthView::parent(w))
            }) else {
                return;
            };
            let (sender, receiver) = async_channel::unbounded();
            let view = parent
                .and_then(|parent| AuthView::new(parent, settings, sender, profile.as_deref()));
            let _ = entity.update_in(cx, |p, window, cx| {
                if p.generation == generation {
                    ready(p, view, receiver, window, cx);
                }
            });
        })
        .detach();
    }

    fn start_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.login_error = None;
        self.settings.logout = Logout::Idle;
        self.access = Access::Authorizing;
        self.create_webview(window, cx, Self::open_login);
    }

    fn open_login(
        &mut self,
        view: Result<AuthView>,
        receiver: async_channel::Receiver<AuthEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bounds = crate::web_auth::bounds(window, self.login_top(), LOGIN_BOTTOM, 560., 720.);
        let view = match view {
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
        if view.open_login(bounds).is_err() {
            drop(view);
            self.access = Access::Guest;
            self.login_error =
                Some("WebView2 не смог показать окно входа. Перезапусти плеер и обнови WebView2.");
            cx.notify();
            return;
        }
        self.login_view = Some(view);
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
                            AuthEvent::Token(result) if player.access == Access::Authorizing => {
                                player.finish_token(result, window, cx);
                            }
                            AuthEvent::LoadFailed { id, reason }
                                if player.access == Access::Authorizing =>
                            {
                                if let Some(message) = player
                                    .login_view
                                    .as_ref()
                                    .and_then(|view| view.login_failure(id, reason))
                                {
                                    player.cancel_login(window, cx);
                                    player.login_error = Some(message);
                                    return false;
                                }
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
                self.sign_in(window, cx, false, move || {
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
        restoring: bool,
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
                    Err(Error::Auth) if restoring => {
                        // Only a previously verified identity may be restored silently.
                        if let Ok(Some(session)) = p.store.load()
                            && let Some(user) = session.user_id()
                        {
                            p.access = Access::Checking;
                            p.renew_session(user, window, cx);
                        } else {
                            p.login_error = Some(Error::Auth.message());
                        }
                    }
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
            let bounds =
                crate::web_auth::bounds(window, self.login_top(), LOGIN_BOTTOM, 560., 720.);
            let _ = view.set_bounds(bounds);
        }
    }

    pub(super) fn start_profile_clear(
        &mut self,
        kind: ClearKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.logout = Logout::Clearing;
        self.create_webview(window, cx, move |p, view, receiver, window, cx| {
            p.clear_profile(kind, view, receiver, window, cx);
        });
    }

    fn clear_profile(
        &mut self,
        kind: ClearKind,
        view: Result<AuthView>,
        receiver: async_channel::Receiver<AuthEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.generation;
        let view = match view {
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

    pub(super) fn access_screen(&self, window: &Window, cx: &Context<Self>) -> Div {
        use AccessAction::*;
        let c = palette(cx);
        if self.access == Access::Authorizing {
            return div()
                .size_full()
                .relative()
                .flex()
                .flex_col()
                .bg(rgb(c.background))
                .text_color(rgb(c.text))
                .font_family(FONT_FAMILY)
                .text_size(type_size::BODY)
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
                        .h(px(self.login_top()))
                        .pt(px(self.login_top() - LOGIN_TOP))
                        .px(px(23.))
                        .child(div().w(px(180.)).flex().child(button(
                            "cancel-login",
                            "Назад",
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
                                .child(self.app_logo(34.))
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(type_size::BODY)
                                        .child("Вход через VK"),
                                ),
                        )
                        .child(
                            div()
                                .w(px(180.))
                                .flex()
                                .justify_end()
                                .text_size(type_size::META)
                                .text_color(rgb(c.muted))
                                .child("Официальная форма VK"),
                        ),
                )
                .child(div().flex_1().min_h(px(0.)))
                .when(self.snow.is_some(), |v| v.child(winter::lights()));
        }

        let guest = self.access == Access::Guest;
        let clearing = self.settings.logout == Logout::Clearing;
        let login = guest && !clearing && !self.updates.busy();
        let compact =
            window.viewport_size().width < px(960.) || window.viewport_size().height < px(640.);
        let edge = if compact { 248. } else { 318. };
        let detail = if self.access == Access::Checking {
            "Проверяем вход в VK…"
        } else if clearing {
            "Удаляем данные входа VK…"
        } else if self.updates.busy() {
            "Обновляем плеер…"
        } else {
            "Слушай любимые треки из VK, собирай плейлисты и открывай новых исполнителей."
        };
        let mut content = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .gap(px(14.))
            .child(
                div()
                    .text_size(type_size::DISPLAY)
                    .line_height(px(50.))
                    .font_weight(FontWeight::BOLD)
                    .child(SHORT_NAME),
            )
            .child(
                div()
                    .text_size(type_size::LEAD)
                    .line_height(px(25.))
                    .text_color(rgb(c.secondary))
                    .child(detail),
            )
            .when_some(
                self.login_error.filter(|_| !self.updates.busy()),
                |v, message| {
                    v.child(
                        div()
                            .px(px(14.))
                            .py(px(10.))
                            .rounded(px(tokens::R_XS))
                            .bg(rgb(c.warning))
                            .text_color(rgb(c.danger))
                            .child(message),
                    )
                },
            );
        if login {
            let enter = button("login", "Войти через VK", Action::Access(Login), true, cx)
                .w_full()
                .h(px(50.))
                .mt(px(10.))
                .text_size(type_size::LEAD)
                .gap(px(12.))
                .child(Icon::Forward.render(20., c.on_action));
            // Measure the actual target, independent of status messages and card layout.
            #[cfg(test)]
            let enter = div()
                .w_full()
                .child(enter)
                .on_children_prepainted(|bounds, _, _| {
                    if let Some(b) = bounds.first() {
                        TEST_LOGIN_CENTER.with(|point| point.set(Some(b.center())));
                    }
                });
            content = content.child(enter);
            if self.store.exists() {
                content = content.child(
                    div()
                        .w_full()
                        .flex()
                        .gap(px(8.))
                        .child(
                            button(
                                "retry-login",
                                "Повторить вход",
                                Action::Access(Retry),
                                false,
                                cx,
                            )
                            .flex_1(),
                        )
                        .child(
                            button(
                                "forget-login",
                                "Забыть сеанс",
                                Action::Access(Forget),
                                false,
                                cx,
                            )
                            .flex_1(),
                        ),
                );
            }
            content = content.child(div().flex().items_start().gap(px(9.)).text_color(rgb(c.muted))
                .child(Icon::Lock.render(16., c.muted).mt(px(2.)))
                .child(div().flex_1().min_w(px(0.)).text_size(type_size::META).line_height(px(21.))
                    .child("Вход через официальную форму VK.\nСеанс сохранится на этом компьютере.")));
        }
        if guest && !clearing {
            content = content.children(self.guest_updates(cx));
        }
        let card = div()
            .flex()
            .flex_none()
            .items_center()
            .w_full()
            .max_w(px(if compact { 740. } else { 896. }))
            .px(px(if compact { 36. } else { 56. }))
            .py(px(if compact { 32. } else { 54. }))
            .gap(px(if compact { 40. } else { 68. }))
            .rounded(px(tokens::R_XL))
            .bg(rgb(c.panel))
            .child(
                vinyl(edge, self.app_logo(edge * 0.21))
                    .rounded_full()
                    .shadow(vec![
                        gpui::BoxShadow::new(px(0.), px(0.), rgba(0x0f98d92e).into())
                            .blur_radius(px(48.)),
                        gpui::BoxShadow::new(px(0.), px(12.), rgba(0x00000077).into())
                            .blur_radius(px(24.)),
                    ]),
            )
            .child(content);
        div()
            .size_full()
            .relative()
            .bg(rgb(c.background))
            .text_color(rgb(c.text))
            .font_family(FONT_FAMILY)
            .text_size(type_size::BODY)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(move |p, event: &gpui::KeyDownEvent, w, cx| {
                if login
                    && !event.is_held
                    && matches!(event.keystroke.key.as_str(), "enter" | "return")
                {
                    p.act(Action::Access(Login), w, cx);
                    cx.stop_propagation();
                }
            }))
            .when_some(self.snow.as_ref(), |v, snow| v.child(snow.clone()))
            .child(
                div()
                    .id("login-scroll")
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .smooth_scroll(&self.login_scroll)
                    .px(px(30.))
                    .py(px(38.))
                    .child(div().flex_1())
                    .child(card.with_animation("login-card", motion::entrance(), motion::reveal))
                    .child(div().flex_1()),
            )
            .child(self.login_scroll.inset_bar())
            .when(self.snow.is_some(), |v| v.child(winter::lights()))
    }
}

#[cfg(test)]
thread_local! {
    static TEST_LOGIN_CENTER: Cell<Option<gpui::Point<Pixels>>> = const { Cell::new(None) };
}
#[cfg(test)]
#[test]
#[ignore = "waits for the live VK form and reopens it using an isolated WebView2 profile"]
fn login_open_cancel_reopen() {
    // Go through the actual Win32 mouse-up handler: a direct call to act()
    // would bypass the nested message loop that originally triggered the crash.
    fn post_login_click(window: &Window, pt: gpui::Point<Pixels>) {
        use windows::Win32::{
            Foundation::{HWND, LPARAM, WPARAM},
            UI::WindowsAndMessaging::{PostMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE},
        };
        let target = HWND(AuthView::parent(window).unwrap().hwnd.get() as _);
        let x = (f32::from(pt.x) * window.scale_factor()).round() as isize;
        let y = (f32::from(pt.y) * window.scale_factor()).round() as isize;
        for (event, key) in [(WM_MOUSEMOVE, 0), (WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
            unsafe { PostMessageW(Some(target), event, WPARAM(key), LPARAM((y << 16) | x)) }
                .unwrap();
        }
    }

    let dir = std::env::temp_dir().join(format!("belyash-signin-{:016x}", fastrand::u64(..)));
    std::fs::create_dir(&dir).unwrap();
    let store = crate::auth::Store::at(dir.join("session.bin"));
    let profile = dir.join("WebView2");
    let success = Rc::new(Cell::new(false));
    let passed = success.clone();
    application().run(move |cx| {
        let opening = cx.open_window(
            WindowOptions {
                show: true,
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1000.), px(670.)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Belyash · Login Test".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let mut player = Player::with_store(window, cx, store);
                    player.profile = Some(profile);
                    player
                })
            },
        );
        let timer = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            let handle = opening.await.unwrap();
            cx.update(|cx| cx.activate(true));
            let _ = handle.update(cx, |_, w, cx| {
                w.activate_window();
                cx.notify();
            });
            timer.timer(Duration::from_millis(850)).await;
            let mut opens = 0;
            let mut waiting = false;
            let visible = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut consecutive = 0;
            for _ in 0..270 {
                timer.timer(Duration::from_millis(120)).await;
                let Ok(stop) = handle.update(cx, |p, w, cx| {
                    if !waiting && p.access == Access::Guest {
                        if p.snow.is_none() {
                            // Exercise the animated login screen in every season.
                            p.snow = Some(cx.new(|_| winter::Snow::new()));
                            cx.notify();
                            return false;
                        }
                        let Some(pt) = TEST_LOGIN_CENTER.with(Cell::take) else {
                            return false;
                        };
                        post_login_click(w, pt);
                        waiting = true;
                    } else if waiting && p.access == Access::Authorizing && p.login_view.is_some() {
                        p.layout_login(w);
                        // First wait for visible controls on a stable page. The old
                        // test closed the view before the initial redirect failed.
                        // On the second attempt, exercise immediate cancellation.
                        if opens == 0 {
                            if visible.swap(false, std::sync::atomic::Ordering::Relaxed) {
                                consecutive += 1;
                            } else {
                                consecutive = 0;
                            }
                            if consecutive < 8 {
                                p.login_view
                                    .as_ref()
                                    .unwrap()
                                    .check_login_form(visible.clone());
                                return false;
                            }
                        }
                        p.act(Action::Access(AccessAction::Cancel), w, cx);
                        if p.access != Access::Guest || p.login_view.is_some() {
                            return true;
                        }
                        opens += 1;
                        waiting = false;
                        if opens == 2 {
                            passed.set(true);
                            return true;
                        }
                    } else if waiting && p.access == Access::Guest && p.login_error.is_some() {
                        eprintln!("Login view returned an error: {:?}", p.login_error);
                        return true;
                    }
                    false
                }) else {
                    break;
                };
                if stop {
                    break;
                }
            }
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        })
        .detach();
    });
    for _ in 0..40 {
        if std::fs::remove_dir_all(&dir).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        success.get(),
        "could not display the VK sign-in controls and reopen the login view"
    );
}
