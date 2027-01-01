use super::access::ClearKind;
use super::*;
use crate::{
    search_input::SearchInput,
    theme::{SWATCHES, parse_hex},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Logout {
    Idle,
    Confirm,
    Clearing,
    Failed,
}

#[derive(Clone, Copy)]
pub(super) enum Preference {
    Light(bool),
    Winter(bool),
    PreferExplicit(bool),
    Accent(u32),
    Custom,
    AskLogout,
    CancelLogout,
    Logout,
}

pub(super) struct SettingsView {
    pub color: gpui::Entity<SearchInput>,
    pub logout: Logout,
    invalid_color: bool,
    save_failed: bool,
}

impl SettingsView {
    pub fn new(cx: &mut Context<Player>) -> Self {
        let color = cx.new(|cx| SearchInput::with_placeholder("#RRGGBB", cx));
        cx.observe(&color, |player, _, cx| {
            player.settings.invalid_color = false;
            cx.notify();
        })
        .detach();
        Self {
            color,
            logout: Logout::Idle,
            invalid_color: false,
            save_failed: false,
        }
    }
}

impl Player {
    pub(super) fn save_preferences(&mut self) {
        self.settings.save_failed = self.preferences.save().is_err();
    }

    pub(super) fn change_preference(
        &mut self,
        change: Preference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.logout == Logout::Clearing {
            return;
        }
        match change {
            Preference::Light(light) => self.preferences.light = light,
            Preference::PreferExplicit(enabled) => {
                self.preferences.prefer_explicit = enabled;
                if let Some(native) = &mut self.native {
                    native.deck.versions.enabled = enabled;
                }
            }
            Preference::Winter(enabled) => {
                self.preferences.winter = enabled;
                self.refresh_winter(window, cx);
            }
            Preference::Accent(color) => self.preferences.accent = color,
            Preference::Custom => {
                let Some(value) = parse_hex(&self.settings.color.read(cx).text) else {
                    self.settings.invalid_color = true;
                    window.focus(&self.settings.color.read(cx).focus.clone(), cx);
                    return;
                };
                self.preferences.accent = value;
            }
            Preference::AskLogout => {
                self.settings.logout = Logout::Confirm;
                window.focus(&self.focus, cx);
                return;
            }
            Preference::CancelLogout => {
                if self.settings.logout == Logout::Confirm {
                    self.settings.logout = Logout::Idle;
                }
                return;
            }
            Preference::Logout => {
                if self.page == Page::Settings
                    && matches!(self.settings.logout, Logout::Confirm | Logout::Failed)
                {
                    self.start_logout(window, cx);
                }
                return;
            }
        }
        if matches!(change, Preference::Accent(_) | Preference::Custom) {
            self.settings.invalid_color = false;
            self.settings
                .color
                .update(cx, |field, cx| field.clear(window, cx));
            window.focus(&self.focus, cx);
        }
        cx.set_global(self.preferences.palette());
        if matches!(change, Preference::Light(_)) {
            brand::update_caption(window, self.preferences);
        }
        self.save_preferences();
        cx.refresh_windows();
    }

    fn start_logout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.clear().is_err() {
            self.settings.logout = Logout::Failed;
            cx.notify();
            return;
        }
        // Stop native playback immediately, then clear the private WebView2
        // profile that stores the official VK login cookies.
        self.cancel_audio(window, cx);
        self.finish_drag();
        self.generation += 1;
        self.native = None;
        self.lyrics = Default::default();
        self.playback = Playback::default();
        self.cover_task = None;
        self.cover = None;
        self.remove_confirmation = None;
        self.queue = None;
        self.queue_origin = None;
        self.queue_failed = false;
        self.start_profile_clear(ClearKind::Logout, window, cx);
    }

    pub(super) fn reset_session(&mut self, cx: &mut Context<Self>) {
        self.finish_drag();
        self.generation += 1;
        self.login_view = None;
        self.login_error = None;
        self.settings.logout = Logout::Idle;
        self.access = Access::Guest;
        self.page = Page::NowPlaying;
        self.native = None;
        self.lyrics = Default::default();
        self.playback = Playback::default();
        self.cover_task = None;
        self.cover = None;
        self.remove_confirmation = None;
        self.queue = None;
        self.queue_origin = None;
        self.queue_failed = false;
        self.queue_scroll = Default::default();
        self.search = Search::new(cx);
        self.catalog = Catalog::new(cx);
        self.edits = Default::default();
        cx.notify();
    }

    pub(super) fn settings_content(&self, window: &Window, cx: &Context<Self>) -> Div {
        let c = palette(cx);
        let prefs = self.preferences;
        let card = || {
            div()
                .flex()
                .flex_none()
                .flex_col()
                .w_full()
                .rounded(px(tokens::R_MD))
                .px(px(22.))
                .border_1()
                .border_color(rgb(c.elevated))
        };
        let row = || {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .py(px(16.))
        };
        let divider = || div().h(px(1.)).bg(rgb(c.elevated));
        let label = |title: &'static str, detail: SharedString| {
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(type_size::BODY)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(type_size::META)
                        .text_color(rgb(c.muted))
                        .child(detail),
                )
        };
        let toggle = |id, name, light| {
            pill(
                id,
                name,
                if light { Icon::Light } else { Icon::Dark },
                Action::Preference(Preference::Light(light)),
                prefs.light == light,
                cx,
            )
            .h(px(34.))
            .w(px(108.))
            .justify_center()
        };
        let themes = div()
            .flex()
            .gap(px(8.))
            .child(toggle("dark", "Тёмная", false))
            .child(toggle("light", "Светлая", true));
        let switch = |id: &'static str, enabled: bool, on: &'static str, change: Preference| {
            div()
                .id(id)
                .animated()
                .smooth_hover(|s| s.text_color(rgb(c.text)))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .cursor_pointer()
                .text_size(type_size::META)
                .text_color(rgb(c.muted))
                .child(if enabled { on } else { "Выкл." })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .w(px(48.))
                        .h(px(26.))
                        .p(px(3.))
                        .rounded_full()
                        .with_spring(
                            "slider",
                            gpui::SpringAnimation::new(motion::HOVER).to(f32::from(enabled)),
                            move |switch, t| {
                                switch
                                    .bg(rgb(c.elevated).blend(rgb(c.progress).opacity(t)))
                                    .child(
                                        div()
                                            .rounded_full()
                                            .size(px(20.))
                                            .ml(px(22. * t))
                                            .bg(rgb(c.text)
                                                .blend(rgb(tokens::FG_PRIMARY).opacity(t))),
                                    )
                            },
                        ),
                )
                .on_click(cx.listener(move |player, _, window, cx| {
                    player.act(Action::Preference(change), window, cx);
                }))
        };
        let swatches = div()
            .flex()
            .gap(px(if window.viewport_size().width < px(960.) {
                2.
            } else {
                6.
            }))
            .children(SWATCHES.into_iter().enumerate().map(|(i, (value, name))| {
                let selected = c.accent == value;
                div()
                    .id(("accent", i))
                    .animated()
                    .size(px(34.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(if selected { c.mark } else { c.panel }))
                    .smooth_hover(|style| style.border_color(rgb(c.text)))
                    .tooltip(move |_, cx| cx.new(|_| transport::ControlHint(name)).into())
                    .child(
                        div()
                            .size(px(24.))
                            .rounded_full()
                            .bg(rgb(value))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(selected, |dot| dot.child(Icon::Check.render(16., c.ink))),
                    )
                    .on_click(cx.listener(move |player, _, window, cx| {
                        player.act(Action::Preference(Preference::Accent(value)), window, cx)
                    }))
            }));
        let field = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                input_frame(
                    c,
                    &self.settings.color.read(cx).focus,
                    window,
                    self.settings.invalid_color,
                )
                .w(px(140.))
                .h(px(40.))
                .child(self.settings.color.clone()),
            )
            .child(
                button(
                    "apply-color",
                    "Применить",
                    Action::Preference(Preference::Custom),
                    true,
                    cx,
                )
                .h(px(40.)),
            );
        let account = match self.settings.logout {
            Logout::Confirm => row()
                .child(label(
                    "Выйти из VK?",
                    "Музыка остановится, плеер удалит сохранённый сеанс и данные входа.".into(),
                ))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(button(
                            "cancel-logout",
                            "Отмена",
                            Action::Preference(Preference::CancelLogout),
                            false,
                            cx,
                        ))
                        .child(button(
                            "confirm-logout",
                            "Выйти",
                            Action::Preference(Preference::Logout),
                            false,
                            cx,
                        )),
                ),
            Logout::Clearing => row().child("Выходим из VK…"),
            Logout::Failed => row().child("Не удалось выйти из аккаунта").child(button(
                "retry-logout",
                "Повторить",
                Action::Preference(Preference::Logout),
                false,
                cx,
            )),
            Logout::Idle => row()
                .child(label(
                    "Аккаунт VK",
                    self.native.as_ref().map_or_else(
                        || "Сеанс завершён".into(),
                        |native| {
                            format!(
                                "id{} · Сеансы в обычном браузере сохранятся",
                                native.user_id()
                            )
                            .into()
                        },
                    ),
                ))
                .child(button(
                    "logout",
                    "Выйти из аккаунта",
                    Action::Preference(Preference::AskLogout),
                    false,
                    cx,
                )),
        };
        div()
            .flex()
            .flex_1()
            .min_h(px(0.))
            .px(px(26.))
            .child(
                div()
                    .id("settings-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .smooth_scroll(&self.settings_scroll)
                    .pb(px(20.))
                    .gap(px(15.))
                    .child(
                        card()
                            .child(
                                row()
                                    .child(label("Тема", "Оформление плеера".into()))
                                    .child(themes),
                            )
                            .child(divider())
                            .child(
                                row()
                                    .child(label(
                                        "Цвет акцента",
                                        format!("#{:06X}", prefs.accent).into(),
                                    ))
                                    .child(swatches),
                            )
                            .child(divider())
                            .child(
                                row()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(3.))
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_size(type_size::BODY)
                                                    .child("Свой цвет"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(type_size::META)
                                                    .text_color(rgb(
                                                        if self.settings.invalid_color {
                                                            c.danger
                                                        } else {
                                                            c.muted
                                                        },
                                                    ))
                                                    .child(if self.settings.invalid_color {
                                                        "Нужны 6 знаков от 0 до 9 или A–F"
                                                    } else {
                                                        "HEX-код, например #0F98D9"
                                                    }),
                                            ),
                                    )
                                    .child(field),
                            )
                            .child(divider())
                            .child(
                                row()
                                    .child(label(
                                        "Зимнее оформление",
                                        "С 15 декабря по 15 января включительно".into(),
                                    ))
                                    .child(switch("winter-event", prefs.winter, "Авто", Preference::Winter(!prefs.winter))),
                            ),
                    )
                    .child(card().child(
                        row()
                            .child(label(
                                "Предпочитать версии без цензуры",
                                "Для новой очереди выбираем треки с меткой E из списка или «Моих треков».".into(),
                            ).flex_1().min_w(px(0.)))
                            .child(switch("prefer-explicit", prefs.prefer_explicit, "Вкл.", Preference::PreferExplicit(!prefs.prefer_explicit))),
                    ))
                    .child(card().child(self.update_settings(window, cx)))
                    .child(card().child(account))
                    .when(self.settings.save_failed, |el| {
                        el.child(div().text_color(rgb(c.danger)).child(
                        "Не удалось сохранить настройки. Изменения действуют до закрытия плеера.",
                    ))
                    }),
            )
            .child(self.settings_scroll.bar())
    }
}
