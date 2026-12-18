use crate::theme::Settings;
use gpui::{Image, ImageFormat, ObjectFit, Window, img, prelude::*, px};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::{Arc, OnceLock};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    Graphics::Dwm::{
        DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        Shell::SetCurrentProcessExplicitAppUserModelID,
        WindowsAndMessaging::{
            ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED, LoadImageW, SM_CXICON, SM_CXSMICON,
            SendMessageW, WM_SETICON,
        },
    },
};
use windows_core::{PCWSTR, w};

pub const TITLE: &str = env!("CARGO_PKG_DESCRIPTION");
pub const SHORT_NAME: &str = "Belyash MP";

pub fn logo(edge: f32) -> impl IntoElement {
    static LOGO: OnceLock<Arc<Image>> = OnceLock::new();
    let logo = LOGO.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../assets/belyash-mp.png").to_vec(),
        ))
    });
    img(logo.clone())
        .flex_none()
        .size(px(edge))
        .object_fit(ObjectFit::Contain)
}

pub fn register() {
    // Separate taskbar grouping from other GPUI applications.
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(w!("Belyash.MusicPlayer"));
    }
}

fn handle(window: &Window) -> Option<HWND> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(raw) => Some(HWND(raw.hwnd.get() as _)),
        _ => None,
    }
}

pub fn install_icons(window: &Window, winter: bool) {
    let Some(hwnd) = handle(window) else {
        return;
    };
    // Resource 1 is also the default class icon. Use the actual monitor DPI for
    // both the taskbar and title bar instead of scaling a single bitmap.
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let dpi = GetDpiForWindow(hwnd);
        for (kind, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
            let size = GetSystemMetricsForDpi(metric, dpi);
            if let Ok(icon) = LoadImageW(
                Some(module.into()),
                PCWSTR(if winter { 2 as _ } else { 1 as _ }),
                IMAGE_ICON,
                size,
                size,
                LR_SHARED,
            ) {
                // LR_SHARED icons remain owned by Windows.
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(kind as usize)),
                    Some(LPARAM(icon.0 as isize)),
                );
            }
        }
    }
}

fn color_ref(rgb: u32) -> u32 {
    // DWM expects COLORREF (0x00BBGGRR).
    rgb.swap_bytes() >> 8
}

pub fn update_caption(window: &Window, settings: Settings) {
    let Some(hwnd) = handle(window) else {
        return;
    };
    let _ = set_caption(hwnd, settings);
}

fn set_caption(hwnd: HWND, settings: Settings) -> windows_core::Result<()> {
    let palette = settings.palette();
    // Windows 10 can honor the dark-mode flag even without custom caption colors.
    for (attribute, value) in [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(!settings.light)),
        (DWMWA_CAPTION_COLOR, color_ref(palette.background)),
        (DWMWA_TEXT_COLOR, color_ref(palette.text)),
    ] {
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute,
                (&value as *const u32).cast(),
                size_of::<u32>() as u32,
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{EmptyView, QuitMode, WindowOptions};
    use std::{cell::Cell, rc::Rc};
    use windows::Win32::UI::WindowsAndMessaging::WM_GETICON;

    #[test]
    fn color_ref_uses_bgr_order() {
        assert_eq!(color_ref(0x1020fe), 0xfe2010);
    }

    #[test]
    #[ignore = "creates a hidden native window and requires Windows 11"]
    fn native_branding() {
        let passed = Rc::new(Cell::new(false));
        let result = passed.clone();
        gpui_platform::application()
            .with_quit_mode(QuitMode::LastWindowClosed)
            .run(move |cx| {
                let opening = cx.open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| EmptyView),
                );
                cx.spawn(async move |cx| {
                    let handle = opening.await.unwrap();
                    handle
                        .update(cx, |_, window, _| {
                            let hwnd = super::handle(window).unwrap();
                            let mut ok = true;
                            let icons = |winter| {
                                super::install_icons(window, winter);
                                [ICON_SMALL, ICON_BIG].map(|kind| unsafe {
                                    SendMessageW(
                                        hwnd,
                                        WM_GETICON,
                                        Some(WPARAM(kind as usize)),
                                        None,
                                    )
                                    .0
                                })
                            };
                            let regular = icons(false);
                            let festive = icons(true);
                            for i in 0..2 {
                                ok &=
                                    regular[i] != 0 && festive[i] != 0 && regular[i] != festive[i];
                            }
                            ok &= icons(false) == regular;
                            for light in [true, false] {
                                let settings = Settings {
                                    light,
                                    ..Default::default()
                                };
                                let applied = super::set_caption(hwnd, settings);
                                eprintln!(
                                    "light={light}, caption={:06x}, Windows={applied:?}",
                                    settings.palette().background
                                );
                                ok &= applied.is_ok();
                            }
                            result.set(ok);
                            window.remove_window();
                        })
                        .unwrap();
                })
                .detach();
            });
        assert!(passed.get());
    }
}
