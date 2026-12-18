//! Public Genius song search, isolated from the VK profile. The WebView is
//! used only to load Genius. Lyrics are rendered by GPUI as plain text.
use anyhow::Result;
use raw_window_handle::{RawWindowHandle, Win32WindowHandle, WindowHandle};
use serde::Deserialize;
use std::{
    path::Path,
    time::{Duration, Instant},
};
use url::Url;
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};

pub struct Genius {
    view: WebView,
    _profile: WebContext,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub title: String,
    pub artist: String,
}

impl Query {
    fn search_url(&self) -> Url {
        let mut url = Url::parse("https://genius.com/api/search/song").unwrap();
        url.query_pairs_mut()
            .append_pair("q", &format!("{} {}", self.artist, self.title));
        url
    }
}

fn genius_url(s: &str) -> bool {
    Url::parse(s).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("genius.com")
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

impl Genius {
    pub fn new(parent: Win32WindowHandle, dir: &Path) -> Result<Self> {
        // SAFETY: the live GPUI parent HWND is obtained on this thread
        // immediately before construction. WebView2 copies it synchronously.
        let window = unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(parent)) };
        std::fs::create_dir_all(dir)?;
        let mut profile = WebContext::new(Some(dir.to_owned()));
        let view = WebViewBuilder::new_with_web_context(&mut profile)
            .with_visible(false)
            .with_focused(false)
            .with_incognito(true)
            .with_autoplay(false)
            .with_download_started_handler(|_, _| false)
            .with_navigation_handler(|s| genius_url(&s))
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .build_as_child(&window)?;
        Ok(Self {
            view,
            _profile: profile,
        })
    }

    pub async fn load(
        &self,
        query: &Query,
        timer: &gpui::BackgroundExecutor,
    ) -> Result<Option<String>> {
        let start = Instant::now();
        let hits = self.hits(query, timer, start).await?;
        let shorter = query.short();
        let mut song = best_match(query, hits);
        if song.is_none()
            && shorter != *query
            && !shorter.artist.is_empty()
            && !shorter.title.is_empty()
        {
            song = best_match(query, self.hits(&shorter, timer, start).await?);
        }
        let Some(song) = song else { return Ok(None) };
        let url = Url::parse(&song.url)?;
        let reply = self.read(&url, timer, start).await?;
        let text = reply
            .text
            .ok_or_else(|| anyhow::anyhow!("Missing lyrics container"))?;
        Ok((!text.trim().is_empty()).then_some(text))
    }

    async fn hits(
        &self,
        query: &Query,
        timer: &gpui::BackgroundExecutor,
        start: Instant,
    ) -> Result<Vec<Hit>> {
        let reply = self.read(&query.search_url(), timer, start).await?;
        reply
            .hits
            .ok_or_else(|| anyhow::anyhow!("Missing Genius search response"))
    }

    async fn read(
        &self,
        url: &Url,
        timer: &gpui::BackgroundExecutor,
        start: Instant,
    ) -> Result<Reply> {
        self.view.load_url(url.as_str())?;
        let (tx, rx) = async_channel::bounded(1);
        // Callbacks must not access the GPUI window. Ignore results from the
        // old page while WebView2 is navigating to the next URL.
        while start.elapsed() < Duration::from_secs(22) {
            let tx = tx.clone();
            self.view
                .evaluate_script_with_callback(READ_PAGE, move |value| {
                    if value.len() <= 256 * 1024
                        && let Ok(reply) = serde_json::from_str::<Reply>(&value)
                    {
                        let _ = tx.try_send(reply);
                    }
                })?;
            timer.timer(Duration::from_millis(220)).await;
            if let Ok(reply) = rx.try_recv()
                && reply.path == url.path()
                && reply.query == url.query().unwrap_or_default()
            {
                return Ok(reply);
            }
        }
        anyhow::bail!("Genius timeout")
    }
}

// Read the public website's search API first. The API provides the song URL,
// so the second step reads just the marked lyric blocks from that page.
// No track strings are interpolated into this script.
const READ_PAGE: &str = r#"
(() => {
    if (location.origin !== "https://genius.com" || document.readyState === "loading") return null;
    const where = {path: location.pathname, query: location.search.slice(1)};
    if (where.path === "/api/search/song") {
        const pre = document.querySelector("pre");
        if (!pre) return null;
        let data;
        try { data = JSON.parse(pre.textContent).response; } catch { return null; }
        const items = data?.hits ?? data?.sections?.flatMap(s => s.hits || []);
        if (!Array.isArray(items)) return null;
        const hits = items.filter(h => h.result && (!h.type || h.type === "song"))
            .slice(0, 12).map(({result:r}) => ({
                title: r.title || "", primary: r.primary_artist?.name || "",
                artists: r.artist_names || "", url: r.url || ""
            }));
        return {...where, hits};
    }
    const parts = Array.from(document.querySelectorAll('[data-lyrics-container="true"]'));
    if (!parts.length) return null;
    const text = parts.map(part => {
        const copy = part.cloneNode(true);
        copy.querySelectorAll('script,style,noscript,svg,button,iframe,[hidden],[aria-hidden="true"],[data-exclude-from-selection="true"]').forEach(el => el.remove());
        copy.querySelectorAll("br").forEach(el => el.replaceWith("\n"));
        return copy.textContent.trim();
    }).filter(Boolean).join("\n");
    return {...where, text: text.slice(0, 60000)};
})()
"#;

#[derive(Deserialize)]
struct Reply {
    path: String,
    query: String,
    hits: Option<Vec<Hit>>,
    text: Option<String>,
}

#[derive(Deserialize)]
struct Hit {
    title: String,
    primary: String,
    artists: String,
    url: String,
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

impl Query {
    fn short(&self) -> Self {
        Self {
            title: base(&self.title).to_owned(),
            artist: first_artist(&self.artist).to_owned(),
        }
    }
}

fn best_match(query: &Query, hits: Vec<Hit>) -> Option<Hit> {
    let title = normalize(&query.title);
    let artist = normalize(&query.artist);
    let short = query.short();
    let main = normalize(&short.artist);
    let song = normalize(&short.title);
    if title.is_empty() || main.is_empty() {
        return None;
    }
    let mut best = None;
    let mut score = 0;
    for hit in hits {
        if !genius_url(&hit.url) || !hit.url.ends_with("-lyrics") {
            continue;
        }
        let exact_title = normalize(&hit.title) == title;
        let exact_artist = normalize(&hit.primary) == artist || normalize(&hit.artists) == artist;
        if !exact_title && (song.is_empty() || normalize(base(&hit.title)) != song) {
            continue;
        }
        if !exact_artist
            && normalize(first_artist(&hit.primary)) != main
            && normalize(first_artist(&hit.artists)) != main
        {
            continue;
        }
        let rank = 1 + 2 * u8::from(exact_title) + u8::from(exact_artist);
        if rank > score {
            score = rank;
            best = Some(hit);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(artist: &str, title: &str) -> Hit {
        Hit {
            title: title.into(),
            primary: artist.into(),
            artists: artist.into(),
            url: "https://genius.com/Test-song-lyrics".into(),
        }
    }

    #[test]
    fn search_encodes_title_and_artist_as_one_parameter() {
        let q = Query {
            title: "Знак? #1 + 2".into(),
            artist: "A & B".into(),
        };
        let url = q.search_url();
        assert_eq!(url.query_pairs().count(), 1);
        assert_eq!(url.query_pairs().next().unwrap().1, "A & B Знак? #1 + 2");
    }

    #[test]
    fn matches_aliases_featuring_artists_and_punctuation() {
        let q = Query {
            artist: "Noize MC, Друг".into(),
            title: "Вселенная бесконечна?".into(),
        };
        let found = best_match(
            &q,
            vec![
                hit("Друг", "Вселенная бесконечна?"),
                hit(
                    "Noize\u{a0}MC",
                    "Вселенная бесконечна? (Is the Universe Infinite?)",
                ),
            ],
        )
        .unwrap();
        assert_eq!(found.primary, "Noize\u{a0}MC");
        let q = Query {
            artist: "СЕРЁГА ПИРАТ".into(),
            title: "Маша (feat. X)".into(),
        };
        assert!(best_match(&q, vec![hit("Серега Пират (Seryoga Pirat)", "Маша")]).is_some());
    }

    #[test]
    fn rejects_wrong_artist_title_and_external_links_and_prefers_exact_version() {
        let q = Query {
            artist: "MAYOT".into(),
            title: "High".into(),
        };
        let mut external = hit("MAYOT", "High");
        external.url = "https://genius.com.example.org/Test-song-lyrics".into();
        assert!(
            best_match(
                &q,
                vec![external, hit("Another", "High"), hit("MAYOT", "Higher")]
            )
            .is_none()
        );
        let chosen =
            best_match(&q, vec![hit("Mayot", "High (Remix)"), hit("Mayot", "High")]).unwrap();
        assert_eq!(chosen.title, "High");
        assert!(!genius_url("http://genius.com/"));
        assert!(!genius_url("https://genius.com@host.invalid/"));
        assert!(!genius_url("file:///C:/Windows"));
    }
}
