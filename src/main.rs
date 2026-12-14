#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod audio_ads;
#[cfg(windows)]
mod brand;
#[cfg(windows)]
mod browser;
#[cfg(windows)]
mod playback;
#[cfg(windows)]
mod player;
#[cfg(windows)]
mod search_input;
#[cfg(windows)]
mod theme;
#[cfg(windows)]
mod updates;

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    brand::register();
    player::run()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("Для запуска нужны Windows и Microsoft Edge WebView2.");
    std::process::ExitCode::FAILURE
}
