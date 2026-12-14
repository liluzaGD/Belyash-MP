use std::{cell::Cell, rc::Rc};

use anyhow::{Context, Result};
use url::Url;
use webview2_com::{
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
        ICoreWebView2_22,
    },
    WebResourceRequestedEventHandler, take_pwstr,
};
use windows_core::{Interface, PWSTR, w};
use wry::{WebView, WebViewExtWindows};

pub fn install(view: &WebView) -> Result<Rc<Cell<bool>>> {
    let enabled = Rc::new(Cell::new(true));
    let filter_enabled = enabled.clone();
    let core = view.webview();
    let filter_api: ICoreWebView2_22 = core
        .cast()
        .context("Обновите Microsoft Edge WebView2 для фильтра аудиорекламы.")?;
    let environment = view.environment();

    // These are the advertising hosts identified by VKify's media filter.
    // https://github.com/VKify/vkify-extension/blob/main/src/content/injected/utils/media-ad-kind.ts
    let patterns = [
        w!("*://ad.mail.ru/*"),
        w!("*://*.ad.mail.ru/*"),
        w!("*://mradx.net/*"),
        w!("*://*.mradx.net/*"),
    ];

    // Register before the first navigation. Unmatched URLs never enter the handler.
    unsafe {
        for pattern in patterns {
            filter_api.AddWebResourceRequestedFilterWithRequestSourceKinds(
                pattern,
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
            )?;
        }
        core.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args.filter(|_| filter_enabled.get()) {
                    let mut uri = PWSTR::null();
                    args.Request()?.Uri(&mut uri)?;
                    // WebView2's globs also match text in query strings.
                    if !is_ad_request(&take_pwstr(uri)) {
                        return Ok(());
                    }
                    let response = environment.CreateWebResourceResponse(
                        None,
                        204,
                        w!("No Content"),
                        w!("Access-Control-Allow-Origin: *\r\nCache-Control: no-store\r\n"),
                    )?;
                    args.SetResponse(&response)?;
                }
                Ok(())
            })),
            &mut 0,
        )?;
    }

    Ok(enabled)
}

fn is_ad_request(uri: &str) -> bool {
    Url::parse(uri).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some_and(|host| {
                matches!(host, "ad.mail.ru" | "mradx.net")
                    || host.ends_with(".ad.mail.ru")
                    || host.ends_with(".mradx.net")
            })
    })
}

#[cfg(test)]
mod tests {
    use super::is_ad_request;

    #[test]
    fn blocks_advertising_hosts() {
        assert!(is_ad_request(
            "https://ad.mail.ru/static/admanhtml/rbadman-html5.min.js"
        ));
        assert!(is_ad_request("https://r.mradx.net/audio/example.mp3"));
    }

    #[test]
    fn preserves_catalog_and_music_requests() {
        for uri in [
            "https://api.vk.ru/method/catalog.getAudio",
            "https://example.vkuseraudio.ru/track.m3u8",
            "https://vk.com/out?to=https://ad.mail.ru/example",
            "https://mradx.net.example.com/audio/example.mp3",
            "https://notmradx.net/audio/example.mp3",
        ] {
            assert!(!is_ad_request(uri), "blocked {uri}");
        }
    }
}
