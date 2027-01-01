//! VK HTTP session and audio API.
use crate::auth::{Session, Store};
use crate::playback::{
    ArtistCredit, QueueTrack, RowResult, SaveState, SearchResponse, SearchState, SearchTrack,
    trusted_url,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use ureq::tls::{TlsConfig, TlsProvider};
use url::Url;

const API: &str = "https://web.api.vk.com/method/";
const VERSION: &str = "5.293";

#[cfg(test)]
pub(crate) mod tests;

pub(crate) mod upload;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    Storage,
    TokenFormat,
    UserToken,
    Auth,
    Access,
    Network,
    Invalid,
    Busy,
}

impl Error {
    pub fn message(self) -> &'static str {
        match self {
            Self::Storage => {
                "Не удалось прочитать или сохранить сеанс Windows. Проверь доступ к папке приложения."
            }
            Self::TokenFormat => "VK вернул токен в неожиданном формате. Попробуй войти ещё раз.",
            Self::UserToken => "VK не подтвердил вход в обычный аккаунт. Войди через форму VK.",
            Self::Auth => "Сеанс VK недействителен. Войди заново.",
            Self::Access => "VK не разрешил доступ к музыке для этого аккаунта.",
            Self::Network => "Не удалось связаться с VK API. Проверь подключение.",
            Self::Invalid => "VK API вернул неожиданный ответ.",
            Self::Busy => "Слишком много запросов. Попробуй позже.",
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

// Deliberately omit Debug and serialization for session and media credentials.
#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    session: Arc<Mutex<Session>>,
    store: Option<Store>,
    closed: Arc<AtomicBool>,
    user: i64,
    #[cfg(test)]
    endpoint: Option<String>,
}

#[derive(Default)]
pub struct Source {
    pub stream: Option<Url>,
    key: String,
}

fn positive(v: &Value) -> Option<i64> {
    v.as_i64().filter(|n| *n > 0)
}

fn id(v: &Value) -> Option<String> {
    let owner = v["owner_id"].as_i64().filter(|n| *n != 0)?;
    let audio = positive(&v["id"]).or_else(|| positive(&v["playlist_id"]))?;
    Some(format!("{owner}_{audio}"))
}

pub(crate) fn split_id(value: &str) -> Result<(i64, i64)> {
    let (a, b) = value.split_once('_').ok_or(Error::Invalid)?;
    let owner = a
        .parse()
        .ok()
        .filter(|n: &i64| *n != 0)
        .ok_or(Error::Invalid)?;
    let item = b
        .parse()
        .ok()
        .filter(|n: &i64| *n > 0)
        .ok_or(Error::Invalid)?;
    Ok((owner, item))
}

fn flag(value: &Value) -> bool {
    value == true || value == 1
}

fn artist_id(value: &Value) -> Option<String> {
    let s = value
        .as_str()
        .map(str::to_owned)
        .or_else(|| positive(value).map(|id| id.to_string()))?;
    (!s.is_empty() && s.len() <= 128).then_some(s)
}

fn label(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_default()
        .trim()
        .chars()
        .take(400)
        .collect()
}

fn credits(v: &Value) -> Vec<ArtistCredit> {
    ["main_artists", "featured_artists"]
        .into_iter()
        .filter_map(|field| v[field].as_array())
        .flatten()
        .filter_map(|a| {
            Some(ArtistCredit {
                name: label(&a["name"]),
                id: artist_id(&a["id"])?,
            })
        })
        .filter(|a| !a.name.is_empty())
        .collect()
}

fn cover(v: &Value) -> Option<String> {
    [
        "photo_600",
        "photo_300",
        "photo_270",
        "photo_135",
        "photo_68",
    ]
    .into_iter()
    .find_map(|k| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_owned))
}

fn stream_url(v: &Value) -> Option<Url> {
    if flag(&v["is_restricted"]) || flag(&v["is_blocked"]) {
        return None;
    }
    let url = trusted_url(
        v["url"].as_str()?,
        &[
            "vkuseraudio.net",
            "vkuseraudio.com",
            "vkuseraudio.ru",
            "vkuser.net",
            "userapi.com",
            "vk-cdn.net",
            "vk-cdn.ru",
            "vk.com",
            "vk.ru",
            "mycdn.me",
            "okcdn.ru",
        ],
    )?;
    (!url.path().contains("audio_api_unavailable")).then_some(url)
}

fn song(v: &Value, user: i64) -> Option<SearchTrack> {
    let id = id(v)?;
    let title = label(&v["title"]);
    let subtitle = label(&v["subtitle"]);
    let explicit = crate::versions::is_explicit(&title, &subtitle, flag(&v["is_explicit"]));
    let owned = v["owner_id"] == user;
    let save = if owned {
        SaveState::Saved
    } else if flag(&v["is_added"]) {
        SaveState::SavedReadonly
    } else {
        SaveState::Ready
    };
    Some(SearchTrack {
        library_id: owned.then(|| id.clone()),
        track: QueueTrack {
            id,
            title,
            subtitle,
            explicit,
            artist: label(&v["artist"]),
            credits: credits(v),
            duration: v["duration"].as_f64().unwrap_or_default().max(0.0),
        },
        cover: cover(&v["album"]["thumb"]).or_else(|| cover(&v["thumb"])),
        save: Some(save),
        source: Some(Arc::new(Source {
            stream: stream_url(v),
            key: label(&v["access_key"]),
        })),
        ..Default::default()
    })
}

fn artist(v: &Value) -> Option<SearchTrack> {
    let id = artist_id(&v["id"])?;
    let title = label(&v["name"]);
    if title.is_empty() {
        return None;
    }
    Some(SearchTrack {
        track: QueueTrack {
            id: format!("artist:{id}"),
            title,
            artist: v["domain"]
                .as_str()
                .map(|s| format!("@{s}"))
                .unwrap_or_else(|| "Исполнитель".into()),
            ..Default::default()
        },
        is_artist: true,
        followed: flag(&v["is_followed"]),
        followable: !flag(&v["is_followed"]) && flag(&v["can_follow"]),
        cover: v["photo"]
            .as_array()
            .and_then(|photos| photos.last())
            .and_then(|p| p["url"].as_str())
            .map(str::to_owned),
        ..Default::default()
    })
}

fn playlist(v: &Value, album: bool, user: i64) -> Option<SearchTrack> {
    let source = if id(&v["original"]).is_some() {
        &v["original"]
    } else {
        v
    };
    let is_album = album || v["type"] == 1 || v["type"] == "album" || v["type"] == "official";
    let credits = credits(v);
    let artist = credits
        .iter()
        .map(|a| a.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let owned = v["owner_id"] == user && v["original"].is_null() && !flag(&v["is_following"]);
    let copy = if v["owner_id"] == user {
        id(v)
    } else if v["followed"]["owner_id"] == user {
        id(&v["followed"])
    } else {
        None
    };
    let saved = copy.is_some() || flag(&v["is_following"]);
    Some(SearchTrack {
        track: QueueTrack {
            id: id(source)?,
            title: label(&v["title"]),
            artist,
            credits,
            ..Default::default()
        },
        cover: cover(&v["photo"]).or_else(|| cover(&v["thumb"])),
        source: Some(Arc::new(Source {
            stream: None,
            key: label(&source["access_key"]),
        })),
        editable: owned && !is_album && v["permissions"]["edit"] != false,
        followable: !saved && v["permissions"]["follow"] != false,
        restricted: !saved && v["permissions"]["follow"] == false,
        removable: copy.is_some() && v["permissions"]["delete"] != false,
        library_id: copy,
        is_album,
        ..Default::default()
    })
}

fn ready(tracks: Vec<SearchTrack>) -> SearchResponse {
    SearchResponse {
        state: SearchState::Ready,
        tracks,
        album: None,
        more: false,
        partial: false,
        missing: false,
        focus: None,
        releases: Vec::new(),
        songs_failed: false,
    }
}

fn decode(bytes: &[u8]) -> Result<Value> {
    let mut envelope: Value = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
    if let Some(error) = envelope.get("error") {
        return Err(match error["error_code"].as_i64() {
            Some(5) => Error::Auth,
            Some(27 | 28) => Error::UserToken,
            Some(7 | 15 | 20 | 21 | 23 | 200 | 201) => Error::Access,
            Some(6 | 9 | 29) => Error::Busy,
            _ => Error::Invalid,
        });
    }
    envelope
        .get_mut("response")
        .filter(|v| !v.is_null())
        .map(Value::take)
        .ok_or(Error::Invalid)
}

pub(crate) fn agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .build(),
        )
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(14)))
        .build();
    ureq::Agent::new_with_config(config)
}

impl Client {
    #[cfg(test)]
    fn new(token: &str) -> Result<Self> {
        Ok(Self::from_session(Session::web(token, None)?, None))
    }

    fn from_session(session: Session, store: Option<Store>) -> Self {
        Self {
            agent: agent(),
            session: Arc::new(Mutex::new(session)),
            #[cfg(test)]
            endpoint: store.as_ref().and_then(|s| s.fixture.clone()),
            store,
            closed: Arc::default(),
            user: 0,
        }
    }

    pub fn login(session: Session) -> Result<Self> {
        Self::from_session(session, None).check_access()
    }

    // Verify a replacement exactly as for login, but never silently switch
    // accounts. Saving is deferred until the UI confirms the generation.
    pub fn renew(mut session: Session, expected: i64, _store: &Store) -> Result<Self> {
        session.bind_user(expected)?;
        let candidate = Self::from_session(session, None);
        #[cfg(test)]
        let candidate = Self {
            endpoint: _store.fixture.clone(),
            ..candidate
        };
        candidate.check_access()
    }

    pub fn needs_renewal(&self) -> bool {
        self.session
            .lock()
            .is_ok_and(|session| session.needs_renewal())
    }

    pub fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.session, &other.session)
    }

    pub fn restore(store: Store) -> Result<Option<Self>> {
        let Some(session) = store.load()? else {
            return Ok(None);
        };
        Self::from_session(session, Some(store))
            .check_access()
            .map(Some)
    }

    pub fn remember(&mut self, store: Store) -> Result<()> {
        let mut session = self.session.lock().map_err(|_| Error::Storage)?;
        let bound = session.bind_user(self.user)?;
        if let Some(previous) = &self.store {
            if bound {
                previous.save(&session)?;
            }
            return Ok(());
        }
        store.save(&session)?;
        self.store = Some(store);
        Ok(())
    }

    pub fn user_id(&self) -> i64 {
        self.user
    }

    fn check_access(mut self) -> Result<Self> {
        // This method accepts only a user access token. The API determines the
        // current account without a caller-supplied user ID.
        let profile = self.call("account.getProfileInfo", json!({}))?;
        if flag(&profile["is_service_account"]) {
            return Err(Error::UserToken);
        }
        self.user = positive(&profile["id"]).ok_or(Error::UserToken)?;
        if !self
            .session
            .lock()
            .map_err(|_| Error::Auth)?
            .matches_user(self.user)
        {
            return Err(Error::Auth);
        }
        // Confirm audio permission separately before persisting a new session.
        let page = self.call(
            "audio.get",
            json!({"owner_id":self.user, "count":1, "offset":0}),
        )?;
        page["items"].as_array().ok_or(Error::Invalid)?;
        Ok(self)
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    fn call(&self, method: &'static str, params: Value) -> Result<Value> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::Auth);
        }
        let token = {
            let session = self.session.lock().map_err(|_| Error::Storage)?;
            session.token()?.to_owned()
        };
        self.post(method, &params, &token)
    }

    fn post(&self, method: &'static str, params: &Value, token: &str) -> Result<Value> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::Auth);
        }
        let base = API;
        #[cfg(test)]
        let base = self.endpoint.as_deref().unwrap_or(base);
        let mut form = Vec::new();
        for (key, value) in params.as_object().ok_or(Error::Invalid)? {
            let text = match value {
                Value::Number(n) => n.to_string(),
                Value::String(s) => s.clone(),
                _ => return Err(Error::Invalid),
            };
            form.push((key.as_str(), text));
        }
        form.push(("v", VERSION.into()));
        form.push(("access_token", token.to_owned()));
        let mut response = self
            .agent
            .post(format!("{base}{method}"))
            .send_form(form)
            .map_err(|_| Error::Network)?;
        if !response.status().is_success() {
            return Err(Error::Network);
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(8 * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| Error::Network)?;
        decode(&bytes)
    }

    pub fn search(&self, query: &str, kind: &str, page: u32) -> Result<SearchResponse> {
        let method = match kind {
            "tracks" => "audio.search",
            "playlists" => "audio.searchPlaylists",
            "artists" => "audio.searchArtists",
            "albums" => "audio.searchAlbums",
            _ => return Err(Error::Invalid),
        };
        let offset = u64::from(page) * 50;
        let data = self.call(method, json!({"q":query, "count":50, "offset":offset}))?;
        let items = data["items"].as_array().ok_or(Error::Invalid)?;
        let mut result = ready(
            items
                .iter()
                .filter_map(|v| match kind {
                    "tracks" => song(v, self.user),
                    "artists" => artist(v),
                    _ => playlist(v, kind == "albums", self.user),
                })
                .collect(),
        );
        result.more = !items.is_empty()
            && offset + (items.len() as u64) < data["count"].as_u64().unwrap_or_default();
        result.partial = result.tracks.len() != items.len();
        Ok(result)
    }

    pub fn library(&self, kind: &str, album: &SearchTrack) -> Result<SearchResponse> {
        if kind == "general" {
            let data = self.call(
                "audio.getRecommendations",
                json!({"user_id":self.user, "count":100, "offset":0}),
            )?;
            return self.selection(data);
        }
        if kind == "explore" {
            let data = self.call(
                "catalog.getAudio",
                json!({
                    "url":"https://vk.com/audio?section=explore",
                    "need_blocks":1,
                    "count":100,
                    "offset":0
                }),
            )?;
            return self.catalog_audios(data);
        }
        let (method, mut args, count) = match kind {
            "mine" => ("audio.get", json!({"owner_id":self.user}), 500),
            "album" => {
                let (owner, playlist) = split_id(&album.track.id)?;
                let mut args = json!({"owner_id":owner,"playlist_id":playlist});
                add_key(&mut args, album);
                ("audio.get", args, 500)
            }
            "lists" | "albums" => (
                "audio.getPlaylists",
                json!({
                    "owner_id":self.user, "extended":1,
                    "filters": if kind == "albums" { "albums" } else { "owned,followed" }
                }),
                100,
            ),
            "artists" => ("audio.getFollowedArtists", json!({}), 100),
            _ => return Err(Error::Invalid),
        };
        args["count"] = json!(count);
        let mut offset = 0;
        let mut result = ready(Vec::new());
        let mut seen = HashSet::new();
        let start = std::time::Instant::now();
        loop {
            if args.get("start_from").is_none() {
                args["offset"] = json!(offset);
            }
            let data = match self.call(method, args.clone()) {
                Ok(data) => data,
                Err(e) if result.tracks.is_empty() || e == Error::Auth => return Err(e),
                Err(_) => {
                    result.partial = true;
                    break;
                }
            };
            let field = if kind == "artists" {
                "artists"
            } else {
                "items"
            };
            let items = data[field].as_array().ok_or(Error::Invalid)?;
            let previous = result.tracks.len();
            for item in items {
                let row = match kind {
                    "lists" | "albums" => playlist(item, kind == "albums", self.user),
                    "artists" => artist(item),
                    _ => song(item, self.user),
                };
                if let Some(mut row) = row {
                    if kind == "artists" {
                        row.followed = true;
                        row.followable = false;
                    }
                    if seen.insert(row.track.id.clone()) {
                        result.tracks.push(row);
                    }
                } else {
                    result.partial = true;
                }
            }
            offset += items.len();
            let cursor = data["next_from"].as_str().filter(|s| !s.is_empty());
            let more = data["count"].as_u64().is_some_and(|n| n > offset as u64)
                || flag(&data["has_next"])
                || cursor.is_some();
            if !more {
                break;
            }
            if previous == result.tracks.len()
                || offset >= 50_000
                || start.elapsed() > Duration::from_secs(30)
            {
                result.partial = true;
                break;
            }
            if let Some(cursor) = cursor {
                args.as_object_mut().unwrap().remove("offset");
                args["start_from"] = json!(cursor);
            } else {
                args.as_object_mut().unwrap().remove("start_from");
            }
        }
        Ok(result)
    }
}
fn add_key(params: &mut Value, row: &SearchTrack) {
    if let Some(source) = &row.source
        && !source.key.is_empty()
    {
        params["access_key"] = json!(source.key);
    }
}

impl Client {
    pub fn detail(
        &self,
        mut item: SearchTrack,
        link: Option<(String, Option<String>)>,
    ) -> Result<SearchResponse> {
        let mut focus = None;
        if let Some((track, artist)) = link {
            if let Some(artist) = artist {
                let key = if artist.is_empty() {
                    let found = self.search(&item.track.title, "artists", 0)?;
                    found
                        .tracks
                        .into_iter()
                        .find(|row| row.track.title.eq_ignore_ascii_case(&item.track.title))
                        .ok_or(Error::Invalid)?
                        .track
                        .id
                } else {
                    format!("artist:{artist}")
                };
                item.track.id = key;
            } else {
                split_id(&track)?;
                let response = self.call("audio.getById", json!({"audios":track, "extended":1}))?;
                let record = response["items"]
                    .as_array()
                    .or_else(|| response.as_array())
                    .and_then(|items| items.iter().find(|v| id(v).as_ref() == Some(&track)))
                    .ok_or(Error::Invalid)?;
                let Some(album) = playlist(&record["album"], true, self.user) else {
                    return Ok(SearchResponse {
                        state: SearchState::Failed,
                        missing: true,
                        ..ready(vec![])
                    });
                };
                item = album;
                focus = Some(track);
            }
        }
        let mut result = if let Some(key) = item.track.id.strip_prefix("artist:") {
            let data = self.call(
                "catalog.getAudioArtist",
                json!({"artist_id":key,"need_blocks":1,"extended":1}),
            )?;
            let mut page = self.artist_page(&data, key)?;
            if page.tracks.is_empty() {
                let songs = self
                    .call(
                        "audio.getAudiosByArtist",
                        json!({"artist_id":key,"count":100,"offset":0}),
                    )
                    .and_then(|data| self.selection(data));
                match songs {
                    Ok(songs) => {
                        page.songs_failed = false;
                        page.tracks = songs.tracks;
                    }
                    Err(_) => page.songs_failed = true,
                }
            }
            page
        } else {
            let mut page = self.library("album", &item)?;
            page.album = Some(item);
            page
        };
        result.focus = focus.and_then(|id| result.tracks.iter().position(|row| row.track.id == id));
        Ok(result)
    }

    pub fn queue_tracks(&self, ids: &[String]) -> Result<Vec<SearchTrack>> {
        if ids.is_empty() || ids.len() > 50 {
            return Err(Error::Invalid);
        }
        for id in ids {
            split_id(id)?;
        }
        let data = self.call(
            "audio.getById",
            json!({"audios": ids.join(","), "extended": 1}),
        )?;
        Ok(self.selection(data)?.tracks)
    }

    fn selection(&self, data: Value) -> Result<SearchResponse> {
        let items = data["items"]
            .as_array()
            .or_else(|| data.as_array())
            .ok_or(Error::Invalid)?;
        let mut page = ready(items.iter().filter_map(|v| song(v, self.user)).collect());
        page.partial = page.tracks.len() < items.len();
        Ok(page)
    }

    fn catalog_audios(&self, data: Value) -> Result<SearchResponse> {
        if data.get("audios").and_then(Value::as_array).is_none() {
            return self.selection(data);
        }
        let audios = data["audios"].as_array().ok_or(Error::Invalid)?;
        let mut map = HashMap::new();
        for audio in audios {
            if let Some(key) = id(audio) {
                map.entry(key).or_insert(audio);
            }
        }
        let mut keys = Vec::new();
        let mut seen = HashSet::new();
        if let Some(sections) = data.pointer("/catalog/sections").and_then(Value::as_array) {
            for section in sections {
                for block in section["blocks"].as_array().into_iter().flatten() {
                    if block["data_type"].as_str() != Some("music_audios") {
                        continue;
                    }
                    for key in block["audios_ids"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        if seen.insert(key.to_owned()) {
                            keys.push(key.to_owned());
                        }
                    }
                }
            }
        }
        if keys.is_empty() {
            for audio in audios {
                if let Some(key) = id(audio)
                    && seen.insert(key.clone())
                {
                    keys.push(key);
                }
            }
        }
        let rows = keys
            .iter()
            .filter_map(|key| map.get(key).copied())
            .filter_map(|audio| song(audio, self.user))
            .collect::<Vec<_>>();
        let mut page = ready(rows);
        page.partial = page.tracks.len() < audios.len();
        Ok(page)
    }

    fn artist_page(&self, data: &Value, key: &str) -> Result<SearchResponse> {
        let info = data["artists"]
            .as_array()
            .and_then(|artists| {
                artists
                    .iter()
                    .find(|a| artist_id(&a["id"]).as_deref() == Some(key))
            })
            .ok_or(Error::Invalid)?;
        let mut result = ready(vec![]);
        result.album = artist(info);
        let catalog = &data["catalog"];
        let sections = catalog["sections"].as_array().ok_or(Error::Invalid)?;
        let blocks = sections
            .iter()
            .find(|s| s["id"] == catalog["default_section"])
            .or_else(|| sections.first())
            .and_then(|s| s["blocks"].as_array())
            .ok_or(Error::Invalid)?;
        let block = |field: &str| {
            blocks
                .iter()
                .find(|b| b[field].as_array().is_some_and(|ids| !ids.is_empty()))
        };
        if let Some(b) = block("audios_ids") {
            let ids = b["audios_ids"].as_array().ok_or(Error::Invalid)?;
            let objects = data["audios"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            for key in ids.iter().filter_map(Value::as_str) {
                if let Some(row) = objects
                    .iter()
                    .find(|v| id(v).as_deref() == Some(key))
                    .and_then(|v| song(v, self.user))
                {
                    result.tracks.push(row);
                }
            }
            result.songs_failed = result.tracks.is_empty();
            result.partial = result.tracks.len() < ids.len() || b["next_from"].is_string();
        }
        if let Some(b) = block("playlists_ids") {
            let objects = data["playlists"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            for album_id in b["playlists_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if let Some(row) = objects
                    .iter()
                    .find(|v| id(v).as_deref() == Some(album_id))
                    .and_then(|v| playlist(v, true, self.user))
                    && row.track.credits.iter().any(|a| a.id == key)
                {
                    result.releases.push(row);
                }
            }
            result.partial |= b["next_from"].is_string();
        }
        Ok(result)
    }

    pub fn save_playlist(
        &self,
        existing: Option<SearchTrack>,
        name: String,
        description: String,
        ids: Vec<String>,
    ) -> Result<SearchResponse> {
        for id in &ids {
            split_id(id)?;
        }
        let mut params = json!({"owner_id":self.user});
        let count = ids.len();
        if count > 0 {
            params["audio_ids"] = json!(ids.into_iter().rev().collect::<Vec<_>>().join(","));
        }
        let saved = if let Some(album) = existing {
            let (owner, key) = split_id(&album.track.id)?;
            if owner != self.user || !album.editable || count == 0 {
                return Err(Error::Access);
            }
            params["playlist_id"] = json!(key);
            let response = self.call("audio.addToPlaylist", params)?;
            let items = response.as_array().ok_or(Error::Invalid)?;
            if items.len() != count || items.iter().any(|v| positive(&v["audio_id"]).is_none()) {
                return Err(Error::Invalid);
            }
            album
        } else {
            if name.trim().is_empty() {
                return Err(Error::Invalid);
            }
            params["title"] = json!(name);
            params["description"] = json!(description);
            let response = self.call("audio.createPlaylist", params)?;
            if response["owner_id"] != self.user {
                return Err(Error::Invalid);
            }
            playlist(&response, false, self.user).ok_or(Error::Invalid)?
        };
        Ok(ready(vec![saved]))
    }

    pub fn edit(&self, mut row: SearchTrack, op: &str) -> Result<RowResult> {
        let mut result = RowResult {
            state: SearchState::Ready,
            save: None,
            library_id: None,
            album: None,
        };
        match op {
            "add" if row.save == Some(SaveState::Ready) => {
                let (owner, audio) = split_id(&row.track.id)?;
                let mut params = json!({"owner_id":owner,"audio_id":audio});
                add_key(&mut params, &row);
                let reply = self.call("audio.add", params)?;
                let copy = added_id(&reply, self.user).ok_or(Error::Invalid)?;
                result.library_id = Some(format!("{}_{copy}", self.user));
                result.save = Some(SaveState::Saved);
            }
            "remove" | "restore" => {
                let restore = op == "restore";
                let expected = if restore {
                    SaveState::Removed
                } else {
                    SaveState::Saved
                };
                if row.save != Some(expected) {
                    return Err(Error::Invalid);
                }
                let copy = row.library_id.as_deref().ok_or(Error::Invalid)?;
                let (owner, audio) = split_id(copy)?;
                if owner != self.user {
                    return Err(Error::Access);
                }
                let method = if restore {
                    "audio.restore"
                } else {
                    "audio.delete"
                };
                let response = self.call(method, json!({"owner_id":owner,"audio_id":audio}))?;
                let confirmed = if restore {
                    id(&response).as_deref() == Some(copy) || response == 1
                } else {
                    response == 1
                        || response["audio_ids"]
                            .as_array()
                            .is_some_and(|ids| ids.iter().any(|v| v == copy))
                };
                if !confirmed {
                    return Err(Error::Invalid);
                }
                result.library_id = row.library_id;
                result.save = Some(if restore {
                    SaveState::Saved
                } else {
                    SaveState::Removed
                });
            }
            "subscribe" | "unsubscribe" if row.is_artist => {
                let follow = op == "subscribe";
                if row.followed == follow || (follow && !row.followable) {
                    return Err(Error::Invalid);
                }
                let artist = row.track.id.strip_prefix("artist:").ok_or(Error::Invalid)?;
                let method = if follow {
                    "audio.followArtist"
                } else {
                    "audio.unfollowArtist"
                };
                let response = self.call(method, json!({"artist_id":artist}))?;
                if !flag(&response)
                    && !(artist_id(&response["id"]).as_deref() == Some(artist)
                        && !response["is_followed"].is_null()
                        && flag(&response["is_followed"]) == follow)
                {
                    return Err(Error::Invalid);
                }
                row.followed = follow;
                row.followable = !follow;
                result.album = Some(row);
            }
            "follow" if row.followable => {
                let (owner, playlist) = split_id(&row.track.id)?;
                if owner == self.user {
                    return Err(Error::Invalid);
                }
                let mut params = json!({"owner_id":owner,"playlist_id":playlist});
                add_key(&mut params, &row);
                let response = self.call("audio.followPlaylist", params)?;
                if response["owner_id"] != self.user {
                    return Err(Error::Invalid);
                }
                row.library_id = Some(id(&response).ok_or(Error::Invalid)?);
                row.followable = false;
                result.album = Some(row);
            }
            "discard" if row.removable => {
                let (owner, playlist) = split_id(row.library_id.as_deref().ok_or(Error::Access)?)?;
                if owner != self.user {
                    return Err(Error::Access);
                }
                let reply = self.call(
                    "audio.deletePlaylist",
                    json!({"owner_id":owner,"playlist_id":playlist}),
                )?;
                if reply != 1 {
                    return Err(Error::Invalid);
                }
                if row.is_album && split_id(&row.track.id)?.0 != self.user {
                    row.library_id = None;
                    row.removable = false;
                    row.followable = true;
                    result.album = Some(row);
                }
            }
            _ => return Err(Error::Invalid),
        }
        Ok(result)
    }
}

fn added_id(reply: &Value, user: i64) -> Option<i64> {
    if let Some(id) = positive(reply) {
        return Some(id);
    }
    let items = reply["items"].as_array()?;
    if items.len() != 1
        || items[0]["new_owner_id"] != user
        || positive(&reply["errors_count"]).is_some()
        || reply["errors"].as_array().is_some_and(|a| !a.is_empty())
    {
        return None;
    }
    positive(&items[0]["new_audio_id"])
}
