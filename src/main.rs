#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod auth;
#[cfg(windows)]
mod brand;
#[cfg(windows)]
mod genius;
#[cfg(windows)]
mod lrclib;
#[cfg(windows)]
mod lyrics_match;
#[cfg(windows)]
mod media;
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
mod versions;
#[cfg(windows)]
mod vk;
#[cfg(windows)]
mod web_auth;

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    brand::register();
    player::run()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("Для запуска нужна Windows.");
    std::process::ExitCode::FAILURE
}
