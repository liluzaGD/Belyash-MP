//! A single WebView2 can have overlapping top-level VK navigations.
use std::{cell::Cell, rc::Rc};

use async_channel::Sender;
use webview2_com::{
    Microsoft::Web::WebView2::Win32::*, NavigationCompletedEventHandler,
    NavigationStartingEventHandler,
};
use windows_core::Interface;

use super::AuthEvent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Dns,
    Connection,
    Timeout,
    Offline,
    Certificate,
    Proxy,
    Denied,
    RateLimit,
    Service,
}

impl Failure {
    pub fn message(self) -> &'static str {
        match self {
            Self::Dns => "Не удалось найти сайт VK (DNS). Проверь, открывается ли vk.ru в Edge.",
            Self::Connection => "Соединение с VK прервалось. Проверь, открывается ли vk.ru в Edge.",
            Self::Timeout => "VK долго не отвечает. Проверь подключение и повтори вход.",
            Self::Offline => "Нет подключения к интернету. Подключись к сети и повтори вход.",
            Self::Certificate => {
                "Не удалось проверить сертификат VK. Проверь дату и время в Windows."
            }
            Self::Proxy => "Прокси требует входа. Проверь настройки прокси в Windows.",
            Self::Denied => "VK отклонил запрос на вход. Проверь доступ к vk.ru в Edge.",
            Self::RateLimit => "VK временно ограничил число запросов. Повтори вход позже.",
            Self::Service => "Сервис входа VK временно недоступен. Повтори попытку позже.",
        }
    }

    fn can_retry(self) -> bool {
        matches!(
            self,
            Self::Dns | Self::Connection | Self::Timeout | Self::Service
        )
    }
}

fn classify(status: COREWEBVIEW2_WEB_ERROR_STATUS, http: i32) -> Option<Failure> {
    use Failure::*;
    Some(match status {
        COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED => return None,
        // VK can stop a document that already got HTTP 200 while switching
        // to the next page. This isn't a failed connection to the login form.
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED if (200..300).contains(&http) => {
            return None;
        }
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS => Certificate,
        COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED => Proxy,
        COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED => Denied,
        COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED => Dns,
        COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT => Timeout,
        COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED => Offline,
        _ => match http {
            407 => Proxy,
            429 => RateLimit,
            400..=499 => Denied,
            500..=599 => Service,
            _ => Connection,
        },
    })
}

#[derive(Default)]
pub(super) struct Navigation {
    current: Cell<Option<u64>>,
    engaged: Cell<bool>,
    retried: Cell<bool>,
}

impl Navigation {
    pub(super) fn watch(
        core: &ICoreWebView2,
        events: Sender<AuthEvent>,
    ) -> windows_core::Result<Rc<Self>> {
        let state = Rc::new(Self::default());
        let starting = state.clone();
        let completed = state.clone();
        // Wry registered the HTTPS/domain filter first. A blocked URL must
        // never replace the active ID. The callbacks run on the UI thread.
        unsafe {
            core.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut cancelled = false.into();
                        args.Cancel(&mut cancelled)?;
                        if !cancelled.as_bool() {
                            let mut id = 0;
                            args.NavigationId(&mut id)?;
                            let mut user = false.into();
                            args.IsUserInitiated(&mut user)?;
                            starting.start(id, user.as_bool());
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            core.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut id = 0;
                    args.NavigationId(&mut id)?;
                    if !completed.is_current(id) {
                        return Ok(());
                    }
                    let mut success = false.into();
                    args.IsSuccess(&mut success)?;
                    if success.as_bool() {
                        completed.engaged.set(true);
                        return Ok(());
                    }
                    let mut status = Default::default();
                    args.WebErrorStatus(&mut status)?;
                    let mut http = 0;
                    if let Ok(details) = args.cast::<ICoreWebView2NavigationCompletedEventArgs2>() {
                        let _ = details.HttpStatusCode(&mut http);
                    }
                    #[cfg(test)]
                    eprintln!("Login navigation {id}, WebView2 {}, HTTP {http}", status.0);
                    if let Some(reason) = classify(status, http) {
                        let _ = events.try_send(AuthEvent::LoadFailed { id, reason });
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
        }
        Ok(state)
    }

    fn start(&self, id: u64, user: bool) {
        // Navigate() itself can count as user initiated, as can an HTTP
        // redirect sharing its ID. Only a new user navigation leaves startup.
        let last = self.current.replace(Some(id));
        if user && last.is_some_and(|previous| previous != id) {
            self.engaged.set(true);
        }
    }

    pub(super) fn is_current(&self, id: u64) -> bool {
        self.current.get() == Some(id)
    }

    pub(super) fn retry_initial(&self, reason: Failure) -> bool {
        if self.engaged.get() || !reason.can_retry() || self.retried.replace(true) {
            return false;
        }
        self.current.set(None);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vk_redirect_does_not_close_the_login_form() {
        let nav = Navigation::default();
        nav.start(2, true);
        nav.start(5, false);
        assert!(!nav.is_current(2));
        assert!(nav.is_current(5));
        assert_eq!(
            classify(COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED, 200),
            None
        );
        assert_eq!(
            classify(COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, 0),
            None
        );
        assert_eq!(
            classify(COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED, 0),
            Some(Failure::Connection)
        );
    }

    #[test]
    fn only_a_failed_initial_load_can_switch_domains_once() {
        let nav = Navigation::default();
        nav.start(1, true);
        nav.start(1, true);
        let dns = classify(COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED, 0).unwrap();
        assert_eq!(dns, Failure::Dns);
        assert!(nav.retry_initial(dns));
        assert!(!nav.is_current(1));
        nav.start(2, false);
        assert!(!nav.retry_initial(Failure::Timeout));
        let signed_in = Navigation::default();
        signed_in.start(1, false);
        signed_in.start(2, true);
        assert!(!signed_in.retry_initial(dns));
    }

    #[test]
    fn security_and_rate_limit_errors_do_not_retry() {
        for (status, http, reason) in [
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED,
                0,
                Failure::Certificate,
            ),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED,
                0,
                Failure::Proxy,
            ),
            (COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN, 403, Failure::Denied),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN,
                429,
                Failure::RateLimit,
            ),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED,
                0,
                Failure::Offline,
            ),
        ] {
            assert_eq!(classify(status, http), Some(reason));
            assert!(!Navigation::default().retry_initial(reason));
        }
    }
}
