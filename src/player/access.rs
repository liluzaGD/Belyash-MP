use super::*;
use crate::browser::LOGIN_URL;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Access {
    Checking,
    Guest,
    Login,
    Active,
}

#[derive(Clone, Copy)]
pub(super) enum AccessAction {
    Login,
    Check,
    Cancel,
}

const LOGIN_TOP: f32 = 74.;
const LOGIN_BOTTOM: f32 = 24.;

impl Player {
    pub(super) fn browser_bounds(&self, window: &Window) -> Rect {
        if self.access != Access::Login {
            return web_bounds(window, self.page);
        }
        let viewport = window.viewport_size();
        let width = f32::from(viewport.width);
        let height = f32::from(viewport.height);
        let w = (width - 48.).clamp(320., 480.);
        let h = (height - LOGIN_TOP - LOGIN_BOTTOM).clamp(320., 680.);
        Rect {
            position: LogicalPosition::new(
                ((width - w) * 0.5).round(),
                LOGIN_TOP
                    + ((height - LOGIN_TOP - LOGIN_BOTTOM - h) * 0.5)
                        .max(0.)
                        .round(),
            )
            .into(),
            size: LogicalSize::new(w, h).into(),
        }
    }

    pub(super) fn access_action(
        &mut self,
        action: AccessAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.access == Access::Active || self.settings.logout == Logout::Clearing {
            return;
        }
        if self.settings.logout == Logout::Failed {
            self.start_logout(window, cx);
            return;
        }
        window.focus(&self.focus, cx);
        self.sample_pending = false;
        self.access_started = Instant::now();
        if let Some(browser) = &self.browser {
            let _ = browser.view.set_visible(false);
            let _ = browser.view.focus_parent();
        }
        if matches!(action, AccessAction::Cancel) {
            self.access = Access::Guest;
            self.connection = Connection::Ready;
            self.layout_catalog(window, cx);
            cx.notify();
            return;
        }
        self.connection = Connection::Loading;
        let url = if matches!(action, AccessAction::Login) {
            self.access = Access::Login;
            LOGIN_URL
        } else {
            self.access = Access::Checking;
            MUSIC_URL
        };
        self.layout_catalog(window, cx);
        if let Some(browser) = &self.browser {
            if let Err(error) = browser.view.load_url(url) {
                self.fail(format!("Не удалось открыть VK. {error}"), cx);
            }
        } else {
            self.access = Access::Checking;
            self.connect(window, cx);
        }
        cx.notify();
    }

    pub(super) fn check_access_timeout(&mut self, cx: &mut Context<Self>) {
        let waiting = self.access == Access::Checking
            || (self.access == Access::Login && matches!(self.connection, Connection::Loading));
        if waiting
            && !matches!(self.connection, Connection::Failed(_))
            && self.access_started.elapsed() > Duration::from_secs(35)
        {
            if self.settings.logout == Logout::Clearing {
                self.settings.logout = Logout::Failed;
            }
            self.fail("VK долго не отвечает. Проверь подключение к интернету.", cx);
        }
    }

    pub(super) fn receive_session(
        &mut self,
        snapshot: Option<Playback>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.connection, Connection::Ready)
            || !matches!(self.access, Access::Checking | Access::Active)
        {
            return;
        }
        let missing = snapshot.is_none();
        if let Some(snapshot) = snapshot
            && snapshot.signed_in
        {
            if self.access == Access::Checking {
                self.access = Access::Active;
                self.page = Page::NowPlaying;
                self.layout_catalog(window, cx);
                cx.notify();
            }
            self.update_playback(snapshot, window, cx);
            return;
        }
        if self.access == Access::Active {
            // A navigation can cancel a playback sample. Only an explicit guest
            // snapshot should end an active session.
            if missing {
                return;
            }
            self.settings.logout = Logout::Idle;
            self.reset_session(window, cx);
            self.connect(window, cx);
            cx.notify();
            return;
        }
        // VK can finish an intermediate guest document while restoring the session.
        if self.access_started.elapsed() < Duration::from_millis(1500) {
            return;
        }
        self.access = Access::Guest;
        self.layout_catalog(window, cx);
        cx.notify();
    }

    pub(super) fn access_screen(&self, window: &Window, cx: &Context<Self>) -> Div {
        let c = palette(cx);
        let base = div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .bg(rgb(c.background))
            .text_color(rgb(c.text))
            .font_family("Segoe UI")
            .text_size(px(14.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|player, e: &gpui::KeyDownEvent, window, cx| {
                if e.is_held {
                    return;
                }
                let action = match e.keystroke.key.as_str() {
                    "escape" if player.access == Access::Login => AccessAction::Cancel,
                    "enter" | "return" if matches!(player.connection, Connection::Failed(_)) => {
                        AccessAction::Check
                    }
                    "enter" | "return" if player.access == Access::Guest => AccessAction::Login,
                    _ => return,
                };
                player.act(Action::Access(action), window, cx);
                cx.stop_propagation();
            }));
        let failed = matches!(self.connection, Connection::Failed(_));
        if self.access == Access::Login && !failed {
            // The input surface belongs entirely to VK ID. Only the surrounding
            // navigation is rendered by GPUI.
            let header = div()
                .flex()
                .items_center()
                .w_full()
                .h(px(LOGIN_TOP))
                .px(px(23.))
                .child(div().w(px(180.)).flex().child(button(
                    "login-back",
                    "←  Назад",
                    Action::Access(AccessAction::Cancel),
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
                                .child("Вход через VK ID"),
                        ),
                )
                .child(div().w(px(180.)).flex().justify_end().child(button(
                    "login-check",
                    "Проверить вход",
                    Action::Access(AccessAction::Check),
                    false,
                    cx,
                )));
            return base.child(header).child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .pb(px(LOGIN_BOTTOM))
                    .when(matches!(self.connection, Connection::Loading), |view| {
                        view.text_color(rgb(c.muted)).child("Открываем VK ID…")
                    }),
            );
        }

        let short = f32::from(window.viewport_size().height) < 600.;
        let error = if let Connection::Failed(message) = &self.connection {
            Some(message.clone())
        } else {
            None
        };
        let (title, detail, action) = if let Some(message) = error {
            (
                if self.settings.logout == Logout::Failed {
                    "Не удалось выйти из VK"
                } else {
                    "Нет подключения к VK"
                },
                message,
                Some(("Повторить", AccessAction::Check)),
            )
        } else if self.settings.logout == Logout::Clearing {
            (TITLE, "Выходим из аккаунта…".into(), None)
        } else if self.access == Access::Checking {
            (TITLE, "Проверяем вход в VK…".into(), None)
        } else {
            (
                TITLE,
                "Войди, чтобы слушать свои треки,\nальбомы и плейлисты.".into(),
                Some(("Войти через VK ID", AccessAction::Login)),
            )
        };
        let card = div()
            .flex()
            .flex_col()
            .items_center()
            .w(px(434.))
            .max_w_full()
            .px(px(38.))
            .py(px(if short { 30. } else { 42. }))
            .rounded(px(24.))
            .border_1()
            .border_color(rgb(c.stroke))
            .bg(rgb(c.panel))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(15.))
                    .mb(px(22.))
                    .child(wave(c, false))
                    .child(logo(84.))
                    .child(wave(c, true)),
            )
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(if failed { 24. } else { 30. }))
                    .child(title),
            )
            .child(
                div()
                    .mt(px(10.))
                    .text_center()
                    .text_color(rgb(c.muted))
                    .text_size(px(16.))
                    .child(detail),
            )
            .when_some(action, |card, (label, action)| {
                card.child(
                    button("login-action", label, Action::Access(action), true, cx)
                        .justify_center()
                        .mt(px(28.))
                        .w_full()
                        .h(px(48.))
                        .rounded(px(13.))
                        .text_size(px(16.)),
                )
            })
            .when(self.access == Access::Guest && !failed, |card| {
                card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .mt(px(17.))
                        .text_size(px(13.))
                        .text_color(rgb(c.muted))
                        .child(div().font_family(CONTROL_FONT).child("\u{e72e}"))
                        .child("Пароль и коды вводятся только в VK"),
                )
            });
        base.justify_center()
            .px(px(20.))
            .bg(linear_gradient(
                150.,
                linear_color_stop(rgb(c.tint), 0.),
                linear_color_stop(rgb(c.background), 0.72),
            ))
            .child(card)
            .when(self.access == Access::Guest, |view| {
                view.children(self.update_prompt(cx).map(|p| p.mt(px(12.))))
            })
    }
}

fn wave(c: Palette, reverse: bool) -> Div {
    let bars = [8., 16., 10., 24., 16., 38., 24., 52., 30., 17.];
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .children((0..bars.len()).map(|i| {
            let index = if reverse { bars.len() - 1 - i } else { i };
            div()
                .rounded_full()
                .w(px(4.))
                .h(px(bars[index]))
                .bg(rgb(c.mark))
                .opacity(0.23 + index as f32 * 0.07)
        }))
}
#[cfg(test)]
pub(super) async fn wait_for_access(
    handle: &gpui::WindowHandle<Player>,
    cx: &mut gpui::AsyncApp,
    expected: Access,
) -> bool {
    for _ in 0..160 {
        let Ok((access, failed, ready)) = handle.update(cx, |player, _, _| {
            (
                player.access,
                matches!(player.connection, Connection::Failed(_)),
                matches!(player.connection, Connection::Ready),
            )
        }) else {
            return false;
        };
        if access == Access::Guest && expected == Access::Active {
            eprintln!("VK reported a guest session. A signed-in profile is required.");
            return false;
        }
        if failed {
            return false;
        }
        if access == expected && ready {
            return true;
        }
        cx.background_executor()
            .timer(Duration::from_millis(250))
            .await;
    }
    false
}

#[cfg(test)]
#[test]
#[ignore = "uses a new temporary WebView2 profile without signing in"]
fn isolated_guest() {
    let dir = std::env::temp_dir().join(format!("belyash-mp-guest-test-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let profile = dir.clone();
    let success = Rc::new(Cell::new(false));
    let passed = success.clone();
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            let opening=cx.open_window(WindowOptions{
                show:false,focus:false,
                window_bounds:Some(WindowBounds::Windowed(Bounds::centered(None,size(px(820.),px(550.)),cx))),
                titlebar:Some(TitlebarOptions{title:Some("Проверка экрана входа".into()),..Default::default()}),
                ..Default::default()
            }, move |window,cx|cx.new(|cx|{
                let mut player=Player::new(window,cx);
                player.profile=Some(profile);
                player
            }));
            cx.spawn(async move |cx| {
                let handle=opening.await.unwrap();
                let guest=wait_for_access(&handle,cx,Access::Guest).await;
                let locked=handle.update(cx,|p,w,cx|{
                    p.act(Action::Show(Page::Library),w,cx);
                    let locked=p.page==Page::NowPlaying && p.playback.track.is_none() && p.access==Access::Guest;
                    if locked {p.act(Action::Access(AccessAction::Login),w,cx);}
                    locked
                }).unwrap();
                let login=locked && wait_for_access(&handle,cx,Access::Login).await;
                let back=handle.update(cx,|p,w,cx|{
                    let official=p.browser.as_ref().is_some_and(MusicBrowser::on_identity_page);
                    p.act(Action::Access(AccessAction::Cancel),w,cx);
                    official && p.access==Access::Guest && !p.playback.signed_in
                }).unwrap();
                eprintln!("guest={guest}, navigation blocked={locked}, login={login}, official VK ID and back={back}");
                // Exercise both transitions without logging into a real account.
                let restored=handle.update(cx,|p,w,cx|{
                    if !back || p.profile.is_none() {return false;}
                    p.access=Access::Checking;
                    p.receive_session(Some(Playback{signed_in:true,..Default::default()}),w,cx);
                    if p.access!=Access::Active || p.page!=Page::NowPlaying {return false;}
                    p.act(Action::Show(Page::Settings),w,cx);
                    p.act(Action::Preference(Preference::AskLogout),w,cx);
                    p.act(Action::Preference(Preference::CancelLogout),w,cx);
                    if p.access!=Access::Active || p.settings.logout!=Logout::Idle {return false;}
                    p.act(Action::Preference(Preference::AskLogout),w,cx);
                    p.act(Action::Preference(Preference::Logout),w,cx);
                    p.settings.logout==Logout::Clearing && !p.playback.signed_in
                }).unwrap();
                let cleared=restored && wait_for_access(&handle,cx,Access::Guest).await;
                eprintln!("simulated sign-in={restored}, returned to guest on logout={cleared}");
                passed.set(guest && locked && login && back && cleared);
                let _=handle.update(cx,|_,w,_|w.remove_window());
            }).detach();
        });
    for _ in 0..40 {
        if std::fs::remove_dir_all(&dir).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(success.get(), "guest access check failed");
}
