use std::{sync::Arc, time::Duration};

use gpui::{Image, ImageFormat};
use serde::Deserialize;
use ureq::tls::{TlsConfig, TlsProvider};
use url::Url;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Playback {
    #[serde(default)]
    pub signed_in: bool,
    pub track: Option<Track>,
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
    pub volume: Option<f64>,
    pub can_seek: bool,
    pub can_skip: bool,
    pub can_toggle: bool,
    pub shuffled: Option<bool>,
    pub repeat: Option<Repeat>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    None,
    Queue,
    Audio,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Track {
    pub id: Option<String>,
    pub library_id: Option<String>,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub credits: Vec<ArtistCredit>,
    pub cover: Option<String>,
    pub save: SaveState,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveState {
    Unavailable,
    Ready,
    Saving,
    Saved,
    SavedReadonly,
    Failed,
    Removing,
    Removed,
    RemovedReadonly,
    RemoveFailed,
    Restoring,
    RestoreFailed,
}

#[derive(Clone, Copy, PartialEq)]
pub enum LibraryAction {
    Add,
    Remove,
    Restore,
}

impl LibraryAction {
    pub fn script(self, id: &str) -> String {
        let method = match self {
            Self::Add => "saveTrack",
            Self::Remove => "removeTrack",
            Self::Restore => "restoreTrack",
        };
        let id = serde_json::Value::from(id);
        format!("window.belyashPlayer?.{method}({id})")
    }

    pub fn transition(self, state: SaveState) -> Option<(SaveState, SaveState)> {
        use SaveState::*;
        match (self, state) {
            (Self::Add, Ready | Failed) => Some((Saving, Failed)),
            (Self::Remove, Saved | RemoveFailed) => Some((Removing, RemoveFailed)),
            (Self::Restore, Removed | RestoreFailed) => Some((Restoring, RestoreFailed)),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
pub struct Queue {
    pub title: String,
    pub current: Option<String>,
    pub tracks: Vec<QueueTrack>,
    pub partial: bool,
    pub loading: bool,
    pub shuffled: bool,
    pub playlist_order: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ArtistCredit {
    pub name: String,
    pub id: String,
}

#[derive(Clone, Default, Deserialize)]
pub struct QueueTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub credits: Vec<ArtistCredit>,
    pub duration: f64,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchState {
    Idle,
    Loading,
    Ready,
    Login,
    Failed,
}

#[derive(Deserialize)]
pub struct SearchResponse {
    pub state: SearchState,
    #[serde(default)]
    pub missing: bool,
    pub focus: Option<usize>,
    pub tracks: Vec<SearchTrack>,
    #[serde(default)]
    pub releases: Vec<SearchTrack>,
    #[serde(default)]
    pub songs_failed: bool,
    pub album: Option<SearchTrack>,
    #[serde(default)]
    pub partial: bool,
    #[serde(default)]
    pub more: bool,
}

#[derive(Clone, Default, Deserialize)]
pub struct SearchTrack {
    #[serde(flatten)]
    pub track: QueueTrack,
    pub credit_note: Option<String>,
    pub cover: Option<String>,
    #[serde(default)]
    pub editable: bool,
    #[serde(default)]
    pub removable: bool,
    #[serde(default, rename = "album")]
    pub is_album: bool,
    #[serde(default)]
    pub is_artist: bool,
    #[serde(default)]
    pub followed: bool,
    #[serde(default)]
    pub my_tracks: bool,
    #[serde(default)]
    pub followable: bool,
    #[serde(default)]
    pub restricted: bool,
    pub library_id: Option<String>,
    pub save: Option<SaveState>,
    #[serde(skip)]
    pub image: Option<Arc<Image>>,
}

#[derive(Deserialize)]
pub struct RowResult {
    pub state: SearchState,
    pub save: Option<SaveState>,
    pub library_id: Option<String>,
    pub album: Option<SearchTrack>,
}

#[derive(Clone, Copy)]
pub enum Control {
    Toggle,
    Previous,
    Next,
    Shuffle,
    Repeat,
    Seek(f64),
    Volume(f64),
}

impl Control {
    pub fn script(self) -> String {
        let args = match self {
            Self::Toggle => "'toggle'".into(),
            Self::Previous => "'previous'".into(),
            Self::Next => "'next'".into(),
            Self::Shuffle => "'shuffle'".into(),
            Self::Repeat => "'repeat'".into(),
            Self::Seek(value) => format!("'seek', {}", value.clamp(0.0, 1.0)),
            Self::Volume(value) => format!("'volume', {}", value.clamp(0.0, 1.0)),
        };
        format!("window.belyashPlayer?.command({args}) ?? false")
    }
}

pub fn cover_url(input: &str) -> Option<Url> {
    let url = Url::parse(input).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    [
        "userapi.com",
        "vkuserphoto.ru",
        "vkuser.net",
        "vk-cdn.net",
        "vk.ru",
        "vk.com",
        "mycdn.me",
        "okcdn.ru",
    ]
    .iter()
    .any(|domain| {
        host == *domain
            || host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
    .then_some(url)
}

pub fn load_cover(url: Url) -> Option<Arc<Image>> {
    let config = ureq::Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .build(),
        )
        .timeout_global(Some(Duration::from_secs(8)))
        .max_redirects(0)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut response = agent.get(url.as_str()).call().ok()?;
    if !response.status().is_success() {
        return None;
    }
    let format = match response
        .headers()
        .get("content-type")?
        .to_str()
        .ok()?
        .split(';')
        .next()?
    {
        "image/jpeg" => ImageFormat::Jpeg,
        "image/png" => ImageFormat::Png,
        "image/webp" => ImageFormat::Webp,
        _ => return None,
    };
    let bytes = response
        .body_mut()
        .with_config()
        .limit(2 * 1024 * 1024)
        .read_to_vec()
        .ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

#[cfg(test)]
mod tests {
    use super::cover_url;

    #[test]
    fn downloads_only_https_artwork_from_vk_domains() {
        assert!(cover_url("https://sun9-1.vkuserphoto.ru/cover.jpg").is_some());
        assert!(cover_url("https://sun1.userapi.com/cover.jpg").is_some());
        for uri in [
            "http://sun1.userapi.com/cover.jpg",
            "https://vk.com.example.org/cover.jpg",
            "https://vk.ru@127.0.0.1/cover.jpg",
            "https://vk.ru:8443/cover.jpg",
        ] {
            assert!(cover_url(uri).is_none(), "allowed {uri}");
        }
    }
}
