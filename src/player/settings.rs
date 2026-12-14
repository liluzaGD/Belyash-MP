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
    Accent(u32),
    Custom,
    Filter,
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
    pub(super) fn change_preference(
        &mut self,
        change: Preference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match change {
            Preference::Light(light) => self.preferences.light = light,
            Preference::Accent(color) => self.preferences.accent = color,
            Preference::Custom => {
                let Some(value) = parse_hex(&self.settings.color.read(cx).text) else {
                    self.settings.invalid_color = true;
                    window.focus(&self.settings.color.read(cx).focus.clone(), cx);
                    return;
                };
                self.preferences.accent = value;
            }
            Preference::Filter => self.preferences.audio_filter = !self.preferences.audio_filter,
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
        if let Some(browser) = &self.browser {
            browser.apply_settings(self.preferences);
        }
        self.settings.save_failed = self.preferences.save().is_err();
        cx.refresh_windows();
    }

    pub(super) fn start_logout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.logout = Logout::Clearing;
        self.reset_session(window, cx);
        self.connect(window, cx);
    }

    pub(super) fn reset_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.access = Access::Checking;
        self.page = Page::NowPlaying;
        window.focus(&self.focus, cx);
        // Close the playing document before clearing the profile. Recreate
        // account-specific views so no cached results survive a new sign-in.
        self.browser = None;
        self.connection = Connection::Loading;
        self.can_go_back = false;
        self.playback = Playback::default();
        self.sample_pending = false;
        self.cover_task = None;
        self.cover = None;
        self.last_volume = 0.75;
        self.volume_drag = None;
        self.remove_confirmation = None;
        self.queue = None;
        self.queue_pending = None;
        self.queue_failed = false;
        self.queue_scroll = Default::default();
        self.search = Search::new(cx);
        self.catalog = Catalog::new(cx);
        self.edits = Default::default();
    }

    pub(super) fn finish_logout(&mut self, success: bool, window: &Window, cx: &mut Context<Self>) {
        if self.settings.logout != Logout::Clearing {
            return;
        }
        if !success {
            self.settings.logout = Logout::Failed;
            self.fail("Не удалось выйти из VK. Повтори попытку в настройках.", cx);
            return;
        }
        self.settings.logout = Logout::Idle;
        self.access = Access::Guest;
        self.connection = Connection::Ready;
        self.layout_catalog(window, cx);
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
                .rounded(px(15.))
                .px(px(20.))
                .border_1()
                .border_color(rgb(c.stroke))
                .bg(rgb(c.panel))
        };
        let row = || {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .py(px(16.))
        };
        let divider = || div().h(px(1.)).bg(rgb(c.stroke));
        let label = |title: &'static str, detail: SharedString| {
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(c.muted))
                        .child(detail),
                )
        };
        let toggle = |id, name, light| {
            button(
                id,
                name,
                Action::Preference(Preference::Light(light)),
                prefs.light == light,
                cx,
            )
            .h(px(34.))
            .w(px(100.))
            .justify_center()
        };
        let themes = div()
            .flex()
            .gap(px(4.))
            .p(px(4.))
            .rounded(px(12.))
            .bg(rgb(c.background))
            .child(toggle("dark", "Тёмная", false))
            .child(toggle("light", "Светлая", true));
        let swatches = div()
            .flex()
            .gap(px(6.))
            .children(SWATCHES.into_iter().enumerate().map(|(i, (value, name))| {
                let selected = prefs.accent == value;
                div()
                    .id(("accent", i))
                    .size(px(34.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(if selected { c.mark } else { c.panel }))
                    .hover(|style| style.border_color(rgb(c.text)))
                    .tooltip(move |_, cx| cx.new(|_| transport::ControlHint(name)).into())
                    .child(
                        div()
                            .size(px(24.))
                            .rounded_full()
                            .bg(rgb(value))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(selected, |dot| {
                                dot.font_family(CONTROL_FONT)
                                    .text_size(px(12.))
                                    .text_color(rgb(c.ink))
                                    .child("\u{e73e}")
                            }),
                    )
                    .on_click(cx.listener(move |player, _, window, cx| {
                        player.act(Action::Preference(Preference::Accent(value)), window, cx)
                    }))
            }));
        let focused = self.settings.color.read(cx).focus.is_focused(window);
        let field = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .w(px(130.))
                    .h(px(38.))
                    .px(px(10.))
                    .bg(rgb(c.background))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(rgb(if self.settings.invalid_color {
                        c.danger
                    } else if focused {
                        c.mark
                    } else {
                        c.stroke
                    }))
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
                .h(px(38.)),
            );
        let enabled = prefs.audio_filter;
        let filter = div()
            .id("audio-filter")
            .flex()
            .items_center()
            .gap(px(12.))
            .cursor_pointer()
            .child(div().text_color(rgb(c.muted)).child(if enabled {
                "Включён"
            } else {
                "Выключен"
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .w(px(48.))
                    .h(px(28.))
                    .p(px(4.))
                    .rounded_full()
                    .bg(rgb(if enabled { c.accent } else { c.stroke }))
                    .when(enabled, |pill| pill.justify_end())
                    .child(div().size(px(20.)).rounded_full().bg(rgb(if enabled {
                        c.ink
                    } else {
                        c.muted
                    }))),
            )
            .on_click(cx.listener(|player, _, window, cx| {
                player.act(Action::Preference(Preference::Filter), window, cx)
            }));
        let account = match self.settings.logout {
            Logout::Confirm => row()
                .child(label(
                    "Выйти из VK?",
                    "Музыка остановится. Выход только в плеере.".into(),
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
                    "Сеансы в браузере и на телефоне сохранятся".into(),
                ))
                .child(button(
                    "logout",
                    "Выйти из аккаунта",
                    Action::Preference(Preference::AskLogout),
                    false,
                    cx,
                )),
        };
        div().flex().flex_1().min_h(px(0.)).px(px(26.)).child(
            div()
                .id("settings-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .overflow_y_scroll()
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
                                                .text_size(px(15.))
                                                .child("Свой цвет"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .text_color(rgb(if self.settings.invalid_color {
                                                    c.danger
                                                } else {
                                                    c.muted
                                                }))
                                                .child(if self.settings.invalid_color {
                                                    "Нужны 6 знаков от 0 до 9 или A–F"
                                                } else {
                                                    "HEX-код, например #CBB7FF"
                                                }),
                                        ),
                                )
                                .child(field),
                        ),
                )
                .child(
                    card().child(
                        row()
                            .child(label(
                                "Аудиофильтр",
                                "Фильтровать запросы аудиорекламы".into(),
                            ))
                            .child(filter),
                    ),
                )
                .child(card().child(self.update_settings(window, cx)))
                .child(card().child(account))
                .when(self.settings.save_failed, |el| {
                    el.child(div().text_color(rgb(c.danger)).child(
                        "Не удалось сохранить настройки. Изменения действуют до закрытия плеера.",
                    ))
                }),
        )
    }
}
