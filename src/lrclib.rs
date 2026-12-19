//! Fetch lyrics only on demand. No VK session, identifier or stream URL is used here.
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use url::Url;

const USER_AGENT: &str = concat!(
    "Belyash-MP/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/liluzaGD/Belyash-MP)"
);
const MAX_LINES: usize = 1500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub title: String,
    pub artist: String,
    pub duration: u32,
}

pub enum Lyrics {
    Synced(Vec<Cue>),
    Plain(String),
    Instrumental,
}

#[derive(Debug, PartialEq)]
pub struct Cue {
    pub start_ms: u32,
    pub end_ms: u32,
    pub text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    track_name: String,
    artist_name: String,
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
    synced_lyrics: Option<String>,
    plain_lyrics: Option<String>,
}

impl Query {
    fn url(&self) -> Url {
        let mut url = Url::parse("https://lrclib.net/api/search").unwrap();
        url.query_pairs_mut()
            .append_pair("track_name", &self.title)
            .append_pair("artist_name", &self.artist);
        url
    }

    pub fn load(&self) -> Result<Option<Lyrics>> {
        let agent = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .tls_config(
                    TlsConfig::builder()
                        .provider(TlsProvider::NativeTls)
                        .root_certs(RootCerts::PlatformVerifier)
                        .build(),
                )
                .https_only(true)
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(10)))
                .build(),
        );
        let result = self.best_match(request(&agent, self.url())?);
        if result.is_some() {
            return Ok(result);
        }
        // VK may append featured artists or a production credit to the title.
        let short = Self {
            title: base(&self.title).to_owned(),
            artist: first_artist(&self.artist).to_owned(),
            duration: self.duration,
        };
        if *self == short || short.title.is_empty() || short.artist.is_empty() {
            return Ok(None);
        }
        Ok(self.best_match(request(&agent, short.url())?))
    }

    fn best_match(&self, records: Vec<Record>) -> Option<Lyrics> {
        let title = normalize(&self.title);
        let artist = normalize(&self.artist);
        let song = normalize(base(&self.title));
        let main = normalize(first_artist(&self.artist));
        if title.is_empty() || main.is_empty() {
            return None;
        }
        let mut best = None;
        for r in records {
            let exact = normalize(&r.track_name) == title;
            let same_artist = normalize(&r.artist_name) == artist;
            if (!same_artist && normalize(first_artist(&r.artist_name)) != main)
                || (!exact && (song.is_empty() || normalize(base(&r.track_name)) != song))
            {
                continue;
            }
            let diff = r
                .duration
                .filter(|&s| s > 0. && self.duration > 0)
                .map(|s| (s - self.duration as f64).abs());
            // Avoid using timings from a longer edit or a different performance.
            if diff.is_some_and(|s| s > 10.) || (!exact && diff.is_none_or(|s| s > 2.)) {
                continue;
            }
            let cues = r
                .synced_lyrics
                .as_deref()
                .map(parse_lrc)
                .unwrap_or_default();
            let lyrics = if !cues.is_empty() && diff.is_none_or(|s| s <= 3.) {
                Lyrics::Synced(cues)
            } else if let Some(plain) = r.plain_lyrics.filter(|s| {
                !s.trim().is_empty()
                    && s.lines().take(MAX_LINES + 1).count() <= MAX_LINES
                    && s.len() <= 128 * 1024
            }) {
                Lyrics::Plain(plain)
            } else if r.instrumental {
                Lyrics::Instrumental
            } else {
                continue;
            };
            let rank = (
                exact,
                matches!(lyrics, Lyrics::Synced(_)),
                std::cmp::Reverse((diff.unwrap_or(11.) * 1000.) as u32),
                same_artist,
                !matches!(lyrics, Lyrics::Instrumental),
            );
            if best.as_ref().is_none_or(|(score, _)| rank > *score) {
                best = Some((rank, lyrics));
            }
        }
        best.map(|(_, lyrics)| lyrics)
    }
}

fn request(agent: &ureq::Agent, url: Url) -> Result<Vec<Record>> {
    // All callers run on the background executor. Serialize requests, including
    // those still finishing after the user switches tracks.
    static NEXT: Mutex<Option<Instant>> = Mutex::new(None);
    let mut next = NEXT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(wait) = next.and_then(|t| t.checked_duration_since(Instant::now())) {
        ensure!(wait <= Duration::from_millis(300), "LRCLIB rate limited");
        std::thread::sleep(wait);
    }
    let response = agent
        .get(url.as_str())
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/json")
        .call();
    *next = Some(Instant::now() + Duration::from_millis(300));
    let mut response = response?;
    if response.status().as_u16() == 429 {
        let delay = response
            .headers()
            .get("retry-after")
            .and_then(|h| h.to_str().ok()?.parse::<u64>().ok())
            .unwrap_or(60);
        let wait = Duration::from_secs(delay) + Duration::from_millis(fastrand::u64(200..800));
        *next = Instant::now().checked_add(wait);
    }
    ensure!(
        response.status().as_u16() == 200,
        "LRCLIB returned {}",
        response.status()
    );
    let bytes = response
        .body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_to_vec()?;
    *next = Some(Instant::now() + Duration::from_millis(300));
    Ok(serde_json::from_slice(&bytes)?)
}

fn normalize(value: &str) -> String {
    let mut out = String::new();
    for c in value.to_lowercase().chars() {
        match c {
            '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}' => {}
            'ё' => out.push('е'),
            c if c.is_alphanumeric() => out.push(c),
            _ if !out.is_empty() && !out.ends_with(' ') => out.push(' '),
            _ => {}
        }
    }
    out.trim_end().to_owned()
}

fn base(value: &str) -> &str {
    let mut s = value.trim();
    for sep in [
        " (", " [", " feat.", " ft.", " Feat.", " FT.", " feat ", " prod.",
    ] {
        if let Some((head, _)) = s.split_once(sep)
            && !head.is_empty()
        {
            s = head.trim_end();
        }
    }
    s
}

fn first_artist(value: &str) -> &str {
    let mut s = base(value);
    for sep in [",", " & ", " x ", " × ", ";"] {
        if let Some((head, _)) = s.split_once(sep)
            && !head.is_empty()
        {
            s = head.trim_end();
        }
    }
    s
}

fn timestamp(s: &str) -> Option<u32> {
    let (minutes, rest) = s.split_once(':')?;
    let (seconds, fraction) = rest.split_once('.').unwrap_or((rest, ""));
    if seconds.len() != 2
        || fraction.len() > 3
        || ![minutes, seconds, fraction]
            .iter()
            .all(|s| s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let minutes = minutes.parse::<u32>().ok()?;
    let seconds = seconds.parse::<u32>().ok()?;
    if seconds >= 60 || minutes > 24 * 60 {
        return None;
    }
    let millis = fraction.parse::<u32>().unwrap_or(0) * 10u32.pow(3 - fraction.len() as u32);
    Some((minutes * 60 + seconds) * 1000 + millis)
}

// Empty timestamped rows end a phrase, so instrumental breaks aren't highlighted.
// Multiple timestamps on one line repeat it, simultaneous voices share one row.
fn parse_lrc(lrc: &str) -> Vec<Cue> {
    if lrc.len() > 128 * 1024 {
        return vec![];
    }
    let mut entries = Vec::new();
    let mut offset = 0i32;
    let mut bytes = 0;
    for raw in lrc.trim_start_matches('\u{feff}').lines() {
        let mut line = raw.trim();
        if let Some(value) = line
            .strip_prefix("[offset:")
            .and_then(|s| s.strip_suffix(']'))
        {
            offset = value.trim().parse().unwrap_or(0);
            continue;
        }
        let mut times = Vec::new();
        while let Some((tag, rest)) = line.strip_prefix('[').and_then(|s| s.split_once(']'))
            && let Some(ms) = timestamp(tag)
        {
            times.push(ms);
            line = rest.trim_start();
        }
        bytes += times.len() * line.len();
        if entries.len() + times.len() > MAX_LINES || bytes > 128 * 1024 {
            return vec![];
        }
        entries.extend(times.into_iter().map(|ms| (ms, line)));
    }
    entries.sort_by_key(|e| e.0);
    let mut cues: Vec<Cue> = Vec::new();
    for (ms, line) in entries {
        let ms = ms.saturating_add_signed(offset.saturating_neg());
        if let Some(last) = cues.last_mut() {
            if last.start_ms == ms {
                if !line.is_empty() && last.text != line {
                    last.text.push('\n');
                    last.text.push_str(line);
                }
                continue;
            }
            last.end_ms = last.end_ms.min(ms);
        }
        if !line.is_empty() {
            cues.push(Cue {
                start_ms: ms,
                end_ms: u32::MAX,
                text: line.to_owned(),
            });
        }
    }
    cues
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn query() -> Query {
        Query {
            title: "Звёзды?".into(),
            artist: "Группа".into(),
            duration: 180,
        }
    }

    #[test]
    fn search_url_sends_only_title_and_artist() {
        let q = Query {
            title: "№1 & 2 + #тест?".into(),
            artist: "А & Б".into(),
            duration: 123,
        };
        let url = q.url();
        assert_eq!(url.host_str(), Some("lrclib.net"));
        let pairs = url.query_pairs().collect::<Vec<_>>();
        assert_eq!(
            pairs,
            [
                ("track_name".into(), q.title.into()),
                ("artist_name".into(), q.artist.into())
            ]
        );
    }

    #[test]
    fn parses_repeated_tags_blank_breaks_metadata_and_offsets() {
        let cues = parse_lrc(
            "\u{feff}[ar:Artist]\r\n[00:02.30][01:02.345] Два \r\n[00:01.5]Раз\n[00:03.00]\n[01:02.345]Хор\n[99:65]wrong\n[offset:+100]",
        );
        assert_eq!(cues.len(), 3);
        assert_eq!((cues[0].start_ms, cues[0].end_ms), (1400, 2200));
        assert_eq!((cues[1].start_ms, cues[1].end_ms), (2200, 2900));
        assert_eq!(cues[2].start_ms, 62245);
        assert_eq!(cues[2].text, "Два\nХор");
        assert_eq!(parse_lrc("[offset:-20]\n[00:00]Hi")[0].start_ms, 20);
        for bad in [
            "[00:99]",
            "[123456789:00]!",
            "[00:04.x]!",
            "просто текст",
            "[00:01.01]",
        ] {
            assert!(parse_lrc(bad).is_empty());
        }
    }

    #[test]
    fn selects_synced_version_nearest_in_duration_and_rejects_other_songs() {
        let record = |artist: &str, title: &str, seconds, text: &str| {
            json!({
                "artistName": artist, "trackName": title, "duration":seconds,
                "plainLyrics":"слова", "syncedLyrics":text
            })
        };
        let q = query();
        let data = json!([
            record("Другая", "Звёзды?", 180, "[00:01]X"),
            record("Группа", "Звёзды ремикс", 180, "[00:01]X"),
            record("Группа", "Звёзды?", 215, "[00:01]X"),
            record("Группа", "Звёзды?", 180, ""),
            record("Группа", "Звёзды?", 182, "[00:01]Y"),
            record("Группа", "Звезды", 179, "[00:01]Z")
        ]);
        let items: Vec<Record> = serde_json::from_value(data.clone()).unwrap();
        let Some(Lyrics::Synced(cues)) = q.best_match(items) else {
            panic!()
        };
        assert_eq!(cues[0].text, "Z");
        let bad = data.as_array().unwrap()[..3].to_vec();
        assert!(
            q.best_match(serde_json::from_value(json!(bad)).unwrap())
                .is_none()
        );
    }

    #[test]
    fn falls_back_to_plain_or_instrumental_without_inventing_timestamps() {
        let choose = |synced: &str, plain: &str, instrumental| {
            query().best_match(
                serde_json::from_value(json!([{"artistName":"Группа","trackName":"Звёзды?",
                "duration":186,"plainLyrics":plain, "syncedLyrics":synced,
                "instrumental":instrumental}]))
                .unwrap(),
            )
        };
        assert!(matches!(
            choose("[00:05]wrong edit", "слова", false),
            Some(Lyrics::Plain(_))
        ));
        assert!(matches!(choose("", "слова", false), Some(Lyrics::Plain(_))));
        assert!(matches!(choose("", "", true), Some(Lyrics::Instrumental)));
        assert!(choose("", "", false).is_none());
    }
}
