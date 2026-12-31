//! Public Genius search and lyrics fetched over HTTPS. No WebView, VK session,
//! identifier or stream URL is used here.
use crate::lyrics_match::{base, first_artist, normalize};
use anyhow::{Result, bail, ensure};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use url::Url;

const USER_AGENT: &str = concat!(
    "Belyash-MP/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/liluzaGD/Belyash-MP)"
);
const MAX_PAGE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_JSON_BYTES: u64 = 1024 * 1024;
const MAX_LYRICS_BYTES: usize = 128 * 1024;
const MAX_LINES: usize = 1500;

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

    pub fn load(&self) -> Result<Option<String>> {
        let agent = agent();
        let mut song = best_match(self, self.hits(&agent)?);
        let shorter = self.short();
        if song.is_none()
            && shorter != *self
            && !shorter.artist.is_empty()
            && !shorter.title.is_empty()
        {
            song = best_match(self, shorter.hits(&agent)?);
        }
        let Some(song) = song else {
            return Ok(None);
        };
        let url = Url::parse(&song.url)?;
        let page = fetch(&agent, url, Resource::Song)?;
        let html = String::from_utf8_lossy(&page);
        let text = limit_text(&extract_lyrics(&html));
        Ok((!text.is_empty()).then_some(text))
    }

    fn hits(&self, agent: &ureq::Agent) -> Result<Vec<Hit>> {
        let body = fetch(agent, self.search_url(), Resource::Search)?;
        let response: SearchResponse = serde_json::from_slice(&body)?;
        Ok(response.response.into_hits())
    }

    fn short(&self) -> Self {
        Self {
            title: base(&self.title).to_owned(),
            artist: first_artist(&self.artist).to_owned(),
        }
    }
}

#[derive(Deserialize)]
struct SearchResponse {
    response: SearchBody,
}

#[derive(Deserialize, Default)]
struct SearchBody {
    #[serde(default)]
    sections: Option<Vec<Section>>,
    #[serde(default)]
    hits: Option<Vec<SearchHit>>,
}

impl SearchBody {
    fn into_hits(self) -> Vec<Hit> {
        let mut hits = Vec::new();
        let mut push = |list: Option<Vec<SearchHit>>| {
            for hit in list.unwrap_or_default() {
                if hit.kind.as_deref().is_none_or(|kind| kind == "song")
                    && let Some(result) = hit.result
                {
                    hits.push(result);
                }
            }
        };
        if let Some(direct) = self.hits.filter(|list| !list.is_empty()) {
            push(Some(direct));
        } else {
            for section in self.sections.unwrap_or_default() {
                push(section.hits);
            }
        }
        hits
    }
}

#[derive(Deserialize)]
struct Section {
    #[serde(default)]
    hits: Option<Vec<SearchHit>>,
}

#[derive(Deserialize)]
struct SearchHit {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    result: Option<Hit>,
}

#[derive(Deserialize)]
struct Hit {
    #[serde(default)]
    title: String,
    #[serde(default, rename = "artist_names")]
    artists: String,
    #[serde(default)]
    primary_artist: Option<Artist>,
    #[serde(default)]
    url: String,
}

#[derive(Deserialize)]
struct Artist {
    #[serde(default)]
    name: String,
}

impl Hit {
    fn primary(&self) -> &str {
        self.primary_artist
            .as_ref()
            .map_or("", |artist| artist.name.as_str())
    }
}

// Use a dedicated TLS provider for Genius only. No global process settings change.
fn agent() -> ureq::Agent {
    #[expect(
        deprecated,
        reason = "rustls 0.23.49 marks its ring provider as legacy"
    )]
    let crypto = Arc::new(rustls::crypto::ring::default_provider());
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::Rustls)
                    .root_certs(RootCerts::WebPki)
                    .unversioned_rustls_crypto_provider(crypto)
                    .build(),
            )
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(10)))
            .build(),
    )
}

#[derive(Clone, Copy)]
enum Resource {
    Search,
    Song,
}

impl Resource {
    // A redirect must stay on the same origin and resource type.
    fn allows(self, url: &Url) -> bool {
        if url.scheme() != "https"
            || url.host_str() != Some("genius.com")
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return false;
        }
        let path = url.path().trim_end_matches('/');
        match self {
            Self::Search => path == "/api/search/song",
            Self::Song => path
                .strip_prefix('/')
                .and_then(|p| p.strip_suffix("-lyrics"))
                .is_some_and(|slug| !slug.is_empty() && !slug.contains('/')),
        }
    }
}

// A stale keep-alive connection may close during the next GET. Retry that
// read once. HTTP errors, timeouts, certificate failures and limits propagate.
fn retry_disconnect<T>(mut get: impl FnMut() -> Result<T>) -> Result<T> {
    let result = get();
    if let Err(error) = &result
        && let Some(ureq::Error::Io(io)) = error.downcast_ref::<ureq::Error>()
        && matches!(
            io.kind(),
            std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
        )
    {
        return get();
    }
    result
}

fn fetch(agent: &ureq::Agent, url: Url, kind: Resource) -> Result<Vec<u8>> {
    retry_disconnect(|| fetch_once(agent, url.clone(), kind))
}

fn fetch_once(agent: &ureq::Agent, mut url: Url, kind: Resource) -> Result<Vec<u8>> {
    let (accept, max_bytes) = match kind {
        Resource::Search => ("application/json", MAX_JSON_BYTES),
        Resource::Song => ("text/html", MAX_PAGE_BYTES),
    };
    for _ in 0..4 {
        ensure!(kind.allows(&url), "Unexpected Genius URL");
        let mut response = agent
            .get(url.as_str())
            .header("User-Agent", USER_AGENT)
            .header("Accept", accept)
            .call()?;
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| anyhow::anyhow!("Genius redirect without location"))?;
            url = url.join(location)?;
            continue;
        }
        ensure!(status == 200, "Genius returned {status}");
        return Ok(response
            .body_mut()
            .with_config()
            .limit(max_bytes)
            .read_to_vec()?);
    }
    bail!("Too many Genius redirects")
}

fn limit_text(text: &str) -> String {
    let mut end = text.len().min(MAX_LYRICS_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end]
        .lines()
        .take(MAX_LINES)
        .collect::<Vec<_>>()
        .join("\n")
}

// A transliterated title or a featured artist may appear in parentheses.
// Explicit versions are different songs for matching purposes.
fn versioned(title: &str) -> bool {
    let extra = &title.trim()[base(title).len()..];
    normalize(extra).split_whitespace().any(|word| {
        matches!(
            word,
            "remix"
                | "ремикс"
                | "mix"
                | "микс"
                | "live"
                | "лайв"
                | "acoustic"
                | "акустика"
                | "demo"
                | "демо"
                | "edit"
                | "cover"
                | "кавер"
                | "instrumental"
                | "slowed"
                | "sped"
                | "версия"
                | "version"
        )
    })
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
        if !Url::parse(&hit.url).is_ok_and(|url| Resource::Song.allows(&url)) {
            continue;
        }
        let exact_title = normalize(&hit.title) == title;
        let exact_artist = normalize(hit.primary()) == artist || normalize(&hit.artists) == artist;
        if !exact_title
            && (song.is_empty()
                || normalize(base(&hit.title)) != song
                || versioned(&query.title)
                || versioned(&hit.title))
        {
            continue;
        }
        if !exact_artist
            && normalize(first_artist(hit.primary())) != main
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

// Genius embeds lyrics as HTML containers marked data-lyrics-container="true".
// Extract text and line breaks only, skipping credits and UI controls.
fn extract_lyrics(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut parts = Vec::new();
    let mut container: Option<String> = None;
    let mut container_depth = 0usize;
    let mut skip_depth = 0usize;
    let mut text = String::new();
    let mut i = 0usize;

    while i < html.len() {
        if bytes[i] != b'<' {
            let end = html[i..].find('<').map_or(html.len(), |offset| i + offset);
            if container.is_some() && skip_depth == 0 {
                text.push_str(&decode_entities(&html[i..end]));
            }
            i = end;
            continue;
        }
        if html[i..].starts_with("<!--") {
            i = html[i + 4..]
                .find("-->")
                .map_or(html.len(), |offset| i + 4 + offset + 3);
            continue;
        }
        let closing = html[i..].starts_with("</");
        let name_start = i + if closing { 2 } else { 1 };
        if !html
            .as_bytes()
            .get(name_start)
            .is_some_and(u8::is_ascii_alphabetic)
        {
            if html.as_bytes().get(name_start) == Some(&b'!')
                || html.as_bytes().get(name_start) == Some(&b'?')
            {
                i = html[i..]
                    .find('>')
                    .map_or(html.len(), |offset| i + offset + 1);
                continue;
            }
            if container.is_some() && skip_depth == 0 {
                text.push('<');
            }
            i += 1;
            continue;
        }
        let Some(tag_end) = find_tag_end(html, name_start) else {
            break;
        };
        let raw = &html[name_start..tag_end];
        let self_closing = raw.trim_end().ends_with('/');
        let body = raw.trim_end().trim_end_matches('/');
        let name_len = body
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(body.len());
        let tag = body[..name_len].to_ascii_lowercase();
        let attrs = parse_attrs(&body[name_len..]);
        i = tag_end + 1;

        if !closing && RAW_TEXT_TAGS.contains(&tag.as_str()) {
            if let Some(next) = find_raw_close(html, i, &tag) {
                i = next;
            } else {
                break;
            }
            continue;
        }

        if closing {
            if let Some(open) = container.as_deref() {
                if tag == open {
                    container_depth = container_depth.saturating_sub(1);
                    if container_depth == 0 {
                        let part = text.trim();
                        if !part.is_empty() {
                            parts.push(part.to_owned());
                        }
                        text.clear();
                        container = None;
                        skip_depth = 0;
                    }
                }
                if skip_depth > 0 {
                    skip_depth -= 1;
                }
            }
            continue;
        }

        if container.is_none() {
            if attr_is_true(&attrs, "data-lyrics-container") && !self_closing {
                container = Some(tag);
                container_depth = 1;
                skip_depth = 0;
                text.clear();
            }
            continue;
        }

        let void = VOID_TAGS.contains(&tag.as_str()) || self_closing;
        if tag == container.as_deref().unwrap() && !void {
            container_depth += 1;
        }
        let excluded = !void && is_excluded(&tag, &attrs);
        if skip_depth > 0 {
            if !void {
                skip_depth += 1;
            }
        } else if excluded {
            skip_depth = 1;
        } else if tag == "br" {
            text.push('\n');
        } else if !void && matches!(tag.as_str(), "p" | "li") {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
        }
    }

    parts.join("\n")
}

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];
const RAW_TEXT_TAGS: &[&str] = &["script", "style", "noscript", "textarea", "title"];

fn is_excluded(tag: &str, attrs: &[(String, Option<String>)]) -> bool {
    matches!(
        tag,
        "script" | "style" | "noscript" | "svg" | "button" | "iframe" | "textarea"
    ) || attrs.iter().any(|(name, value)| match name.as_str() {
        "data-exclude-from-selection" | "hidden" => true,
        "aria-hidden" => value.as_deref() == Some("true"),
        _ => false,
    })
}

fn attr_is_true(attrs: &[(String, Option<String>)], name: &str) -> bool {
    attrs.iter().any(|(key, value)| {
        key == name
            && value
                .as_deref()
                .is_none_or(|v| v.eq_ignore_ascii_case("true"))
    })
}

fn find_tag_end(html: &str, from: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut quote = None;
    for (offset, &byte) in bytes[from..].iter().enumerate() {
        match quote {
            Some(q) if byte == q => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'>' => return Some(from + offset),
            None => {}
        }
    }
    None
}

fn find_raw_close(html: &str, from: usize, tag: &str) -> Option<usize> {
    let mut search = from;
    while let Some(offset) = html[search..].find("</") {
        let pos = search + offset;
        let after = pos + 2;
        if html
            .as_bytes()
            .get(after..)
            .and_then(|rest| rest.get(..tag.len()))
            .is_some_and(|name| name.eq_ignore_ascii_case(tag.as_bytes()))
            && html
                .as_bytes()
                .get(after + tag.len())
                .is_some_and(|byte| byte.is_ascii_whitespace() || *byte == b'>')
        {
            return find_tag_end(html, after).map(|end| end + 1);
        }
        search = after;
    }
    None
}

fn parse_attrs(mut input: &str) -> Vec<(String, Option<String>)> {
    let mut attrs = Vec::new();
    loop {
        input = input.trim_start();
        if input.is_empty() {
            break;
        }
        if input.starts_with('/') {
            input = &input[1..];
            continue;
        }
        let name_end = input
            .find(|c: char| c.is_ascii_whitespace() || c == '=' || c == '/')
            .unwrap_or(input.len());
        if name_end == 0 {
            input = &input[1..];
            continue;
        }
        let name = input[..name_end].to_ascii_lowercase();
        input = input[name_end..].trim_start();
        let value = if let Some(rest) = input.strip_prefix('=') {
            let rest = rest.trim_start();
            if let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
                let after = &rest[1..];
                if let Some(end) = after.find(quote) {
                    input = &after[end + 1..];
                    Some(decode_entities(&after[..end]))
                } else {
                    input = "";
                    Some(decode_entities(after))
                }
            } else {
                let end = rest
                    .find(|c: char| c.is_ascii_whitespace())
                    .unwrap_or(rest.len());
                input = &rest[end..];
                Some(decode_entities(&rest[..end]))
            }
        } else {
            None
        };
        attrs.push((name, value));
    }
    attrs
}

fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos + 1..];
        // Bound each scan even if a large page contains many bare ampersands.
        let Some(end) = tail
            .as_bytes()
            .iter()
            .take(13)
            .position(|&b| b == b';')
            .filter(|&end| end > 0)
        else {
            out.push('&');
            rest = tail;
            continue;
        };
        let entity = &tail[..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "ndash" => Some('–'),
            "mdash" => Some('—'),
            "hellip" => Some('…'),
            "lsquo" => Some('‘'),
            "rsquo" => Some('’'),
            "ldquo" => Some('“'),
            "rdquo" => Some('”'),
            "laquo" => Some('«'),
            "raquo" => Some('»'),
            "copy" => Some('©'),
            "reg" => Some('®'),
            "deg" => Some('°'),
            "middot" => Some('·'),
            "bull" => Some('•'),
            "times" => Some('×'),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    entity
                        .strip_prefix('#')
                        .and_then(|dec| dec.parse::<u32>().ok())
                })
                .and_then(char::from_u32)
                .filter(|c| *c != '\0'),
        };
        if let Some(c) = decoded {
            out.push(c);
            rest = &tail[end + 1..];
        } else {
            out.push('&');
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hit(artist: &str, title: &str) -> Hit {
        Hit {
            title: title.into(),
            artists: artist.into(),
            primary_artist: Some(Artist {
                name: artist.into(),
            }),
            url: "https://genius.com/Test-song-lyrics".into(),
        }
    }

    fn hits(value: serde_json::Value) -> Vec<Hit> {
        let response: SearchResponse = serde_json::from_value(value).unwrap();
        response.response.into_hits()
    }

    #[test]
    fn retries_only_one_interrupted_read() {
        use std::io::ErrorKind;
        for (kind, expected) in [
            (ErrorKind::UnexpectedEof, 2),
            (ErrorKind::ConnectionReset, 2),
            (ErrorKind::TimedOut, 1),
            (ErrorKind::InvalidData, 1),
        ] {
            let mut attempts = 0;
            let result: Result<()> = retry_disconnect(|| {
                attempts += 1;
                Err(ureq::Error::Io(kind.into()).into())
            });
            assert!(result.is_err());
            assert_eq!(attempts, expected);
        }
    }

    #[test]
    fn search_encodes_title_and_artist_as_one_parameter() {
        let q = Query {
            title: "№1 + 2".into(),
            artist: "A & B".into(),
        };
        let url = q.search_url();
        assert_eq!(url.host_str(), Some("genius.com"));
        assert_eq!(url.query_pairs().count(), 1);
        assert_eq!(url.query_pairs().next().unwrap().1, "A & B №1 + 2");
    }

    #[test]
    fn parses_search_hits_from_sections_and_direct_hits() {
        let item = json!({
            "type": "song",
            "result": {
                "title": "High",
                "artist_names": "MAYOT",
                "primary_artist": {"name": "MAYOT"},
                "url": "https://genius.com/Mayot-high-lyrics"
            }
        });
        let sections = hits(json!({"response": {"sections": [{"type": "song", "hits": [item]}]}}));
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].primary(), "MAYOT");
        let direct = hits(json!({"response": {"hits": [item]}}));
        assert_eq!(direct.len(), 1);
        let mixed = hits(json!({"response": {"hits": null, "sections": [
            {"type": "song", "hits": [item, {"type": "artist", "result": {"title": "X"}}]}
        ]}}));
        assert_eq!(mixed.len(), 1);
        assert!(hits(json!({"response": {"sections": null, "hits": null}})).is_empty());
    }

    #[test]
    fn matches_aliases_featuring_artists_and_punctuation() {
        let q = Query {
            artist: "Noize MC, Ёлка".into(),
            title: "Вселенная бесконечна?".into(),
        };
        let found = best_match(
            &q,
            vec![
                hit("Елка", "Вселенная бесконечна?"),
                hit(
                    "Noize\u{a0}MC",
                    "Вселенная бесконечна? (Is the Universe Infinite?)",
                ),
            ],
        )
        .unwrap();
        assert_eq!(found.primary(), "Noize\u{a0}MC");
        let q = Query {
            artist: "Серега Пират".into(),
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
        assert!(best_match(&q, vec![hit("Mayot", "High (Remix)")]).is_none());
        let live = Query {
            title: "High (Live)".into(),
            ..q
        };
        assert!(best_match(&live, vec![hit("Mayot", "High")]).is_none());
    }

    #[test]
    fn redirects_stay_on_the_expected_genius_resource() {
        for raw in [
            "http://genius.com/Test-lyrics",
            "https://genius.com@host.invalid/Test-lyrics",
            "file:///C:/Windows",
            "https://genius.com:8443/Test-lyrics",
            "https://genius.com/account?q=Test-lyrics",
            "https://genius.com/path/Test-lyrics",
        ] {
            assert!(!Resource::Song.allows(&Url::parse(raw).unwrap()));
        }
        let valid = Url::parse("https://genius.com/Test-lyrics?source=test").unwrap();
        let search = Url::parse("https://genius.com/api/search/song?q=test").unwrap();
        assert!(Resource::Song.allows(&valid) && !Resource::Search.allows(&valid));
        assert!(Resource::Search.allows(&search) && !Resource::Song.allows(&search));
    }

    #[test]
    fn extracts_lyrics_from_nested_containers_and_skips_credits() {
        let html = concat!(
            r#"<div data-lyrics-container="true"><div data-exclude-from-selection="true">"#,
            r#"<button>28 Contributors</button><svg><path d="M0 0"/></svg>"#,
            r#"</div>[Куплет 1]<br/>Первая &amp; строка<br/><br/>Вторая<br/>"#,
            r#"<a href="/x"><span>ссылка</span></a><br/>Третья</div>"#,
            r#"<div data-lyrics-container="true"></div>"#,
            r#"<div data-lyrics-container='true'>[Припев]<br>Финал &#x27;да&#39;</div>"#,
            r#"<div class="wrong">не текст</div>"#,
        );
        let text = extract_lyrics(html);
        assert_eq!(
            text,
            "[Куплет 1]\nПервая & строка\n\nВторая\nссылка\nТретья\n[Припев]\nФинал 'да'"
        );
    }

    #[test]
    fn ignores_hidden_raw_nodes_and_unclosed_tags() {
        let html = r#"
            <div data-lyrics-container="true">
                <div hidden><div>Скрыто</div></div>
                <span aria-hidden="true">Тоже скрыто</span>
                <script>const x = "<div>bad</div>";</script>
                Видно<br/>тоже &unknown; видно &lt;3
            </div>
        "#;
        assert_eq!(extract_lyrics(html), "Видно\nтоже &unknown; видно <3");
        assert_eq!(extract_lyrics("<div data-lyrics-container=\"true\">"), "");
    }

    #[test]
    #[ignore = "checks live Russian metadata search without requesting a song page"]
    fn genius_live_search() {
        let query = Query {
            artist: "Noize MC".into(),
            title: "Вселенная бесконечна?".into(),
        };
        let hits = query.hits(&agent()).expect("Genius search failed");
        assert!(best_match(&query, hits).is_some());
    }

    #[test]
    #[ignore = "checks live Genius text extraction using an eighteenth-century hymn"]
    fn genius_live_text() {
        let query = Query {
            artist: "John Newton".into(),
            title: "Amazing Grace".into(),
        };
        let text = query
            .load()
            .expect("Genius request failed")
            .expect("no match");
        println!("Genius lyrics: {} bytes", text.len());
        assert!(text.lines().count() > 5);
        assert!(text.len() > 200);
        assert!(!text.contains("Contributors"));
        assert!(!text.contains("Read More"));
    }
}
