//! Prefer an already playable explicit edition. No catalogue requests, media
//! downloads, or edits to the user's playlists are needed to prepare a queue.
use crate::playback::{QueueTrack, SaveState, SearchTrack};
use std::collections::HashMap;

fn normalized(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn tag(text: &str) -> Option<bool> {
    match text.trim().to_lowercase().as_str() {
        "explicit"
        | "explicit version"
        | "uncensored"
        | "uncensored version"
        | "без цензуры"
        | "версия без цензуры" => Some(true),
        "clean"
        | "clean version"
        | "clean edit"
        | "censored"
        | "censored version"
        | "с цензурой"
        | "версия с цензурой" => Some(false),
        _ => None,
    }
}

// Only strip a standalone edition tag. Keep "live", "remix", featured
// artists, and the rest of the title intact, including songs named "Clean".
fn split_tag(text: &str) -> (&str, Option<bool>) {
    let pair = if let Some(inner) = text.strip_suffix(')') {
        inner.rsplit_once('(')
    } else if let Some(inner) = text.strip_suffix(']') {
        inner.rsplit_once('[')
    } else {
        [" - ", " — ", " – "]
            .into_iter()
            .find_map(|sep| text.rsplit_once(sep))
    };
    if let Some((name, suffix)) = pair
        && let Some(explicit) = tag(suffix)
    {
        return (name.trim_end(), Some(explicit));
    }
    (text, None)
}

pub(crate) fn is_explicit(title: &str, subtitle: &str, flagged: bool) -> bool {
    let subtitle = normalized(subtitle);
    let labels = [
        split_tag(&normalized(title)).1,
        tag(&subtitle).or_else(|| split_tag(&subtitle).1),
    ];
    !labels.contains(&Some(false)) && (flagged || labels.contains(&Some(true)))
}

#[derive(Hash, Eq, PartialEq)]
struct Key {
    artist: String,
    title: String,
    subtitle: String,
}

impl Key {
    fn new(track: &QueueTrack) -> Option<Self> {
        if !track.duration.is_finite() || track.duration <= 0. {
            return None;
        }
        let artist = normalized(&track.artist);
        let mut title = normalized(&track.title);
        title.truncate(split_tag(&title).0.len());
        if title.is_empty() || artist.is_empty() {
            return None;
        }
        let mut subtitle = normalized(&track.subtitle);
        if tag(&subtitle).is_some() {
            subtitle.clear();
        } else {
            subtitle.truncate(split_tag(&subtitle).0.len());
        }
        Some(Self {
            artist,
            title,
            subtitle,
        })
    }
}

fn playable(row: &SearchTrack) -> bool {
    row.source.as_ref().is_some_and(|s| s.stream.is_some())
}

fn candidate(row: &SearchTrack) -> bool {
    row.track.explicit && playable(row) && row.save != Some(SaveState::Removed)
}

fn without_image(row: &SearchTrack) -> SearchTrack {
    let mut copy = row.clone();
    copy.image = None;
    copy
}

type Index<'a> = HashMap<Key, Vec<&'a SearchTrack>>;

fn alternative<'a>(index: &Index<'a>, track: &QueueTrack) -> Option<&'a SearchTrack> {
    if track.explicit || index.is_empty() {
        return None;
    }
    let candidates = index.get(&Key::new(track)?)?;
    let mut matches = candidates.iter().copied().filter(|row| {
        let other = &row.track;
        other.id != track.id
            && (other.duration - track.duration).abs() <= 3.
            && (track.credits.is_empty()
                || other.credits.is_empty()
                || track
                    .credits
                    .iter()
                    .map(|a| &a.id)
                    .eq(other.credits.iter().map(|a| &a.id)))
    });
    let matched = matches.next()?;
    // The same song can be present in both the current list and My Music.
    matches
        .all(|row| row.track.id == matched.track.id)
        .then_some(matched)
}

#[derive(Default)]
pub(crate) struct Versions {
    pub enabled: bool,
    // This cache belongs to one signed-in Deck and is never serialized.
    library: Vec<SearchTrack>,
}

pub(crate) struct Prepared {
    pub rows: Vec<SearchTrack>,
    pub cursor: usize,
    pub partial: bool,
}

impl Versions {
    pub fn set_library(&mut self, rows: &[SearchTrack]) {
        self.library = rows
            .iter()
            .filter(|r| candidate(r))
            .map(without_image)
            .collect();
    }

    pub fn sync_saved(&mut self, id: &str, library_id: Option<&str>, row: Option<&SearchTrack>) {
        self.library.retain(|r| {
            r.track.id != id
                && r.library_id.as_deref().unwrap_or(&r.track.id) != library_id.unwrap_or(id)
        });
        if let Some(row) = row.filter(|r| candidate(r) && r.save == Some(SaveState::Saved)) {
            self.library.push(without_image(row));
        }
    }

    pub fn prepare(&self, rows: &[SearchTrack], selected: usize) -> Option<Prepared> {
        if !playable(rows.get(selected)?) {
            return None;
        }
        let mut index = Index::new();
        if self.enabled {
            for row in rows.iter().chain(&self.library).filter(|r| candidate(r)) {
                if let Some(key) = Key::new(&row.track) {
                    index.entry(key).or_default().push(row);
                }
            }
        }

        let mut result = Prepared {
            rows: Vec::with_capacity(rows.len()),
            cursor: 0,
            partial: false,
        };
        let mut positions = HashMap::new();
        for (i, row) in rows.iter().enumerate() {
            if !playable(row) {
                result.partial = true;
                continue;
            }
            let chosen = alternative(&index, &row.track).unwrap_or(row);
            let replaced = chosen.track.id != row.track.id;
            let position = result.rows.len();
            // Collapse only duplicates introduced by a substitution. A click
            // on either edition must still start the correct queue item.
            if self.enabled && chosen.track.explicit {
                if let Some(&(earlier, swapped)) = positions.get(&chosen.track.id)
                    && (swapped || replaced)
                {
                    if i == selected {
                        result.cursor = earlier;
                    }
                    continue;
                }
                positions.insert(&chosen.track.id, (position, replaced));
            }
            if i == selected {
                result.cursor = position;
            }
            result.rows.push(without_image(chosen));
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::ArtistCredit;
    use std::sync::Arc;

    fn row(id: u32, title: &str, explicit: bool) -> SearchTrack {
        let mut source = crate::vk::Source::default();
        source.stream = Some(url::Url::parse("https://example.invalid/test").unwrap());
        SearchTrack {
            track: QueueTrack {
                id: format!("42_{id}"),
                title: title.into(),
                artist: "Группа".into(),
                duration: 180.,
                explicit,
                ..Default::default()
            },
            source: Some(Arc::new(source)),
            save: Some(SaveState::Saved),
            ..Default::default()
        }
    }

    #[test]
    fn strips_only_standalone_edition_tags() {
        assert_eq!(
            split_tag("Ночь (Live) [Clean]"),
            ("Ночь (Live)", Some(false))
        );
        assert_eq!(split_tag("Ночь — Без цензуры"), ("Ночь", Some(true)));
        assert_eq!(split_tag("Clean"), ("Clean", None));
    }

    #[test]
    fn either_edition_selects_the_same_queue_entry_without_duplicating_it() {
        let mut versions = Versions {
            enabled: true,
            ..Default::default()
        };
        let mut rows = vec![
            row(1, "Ночь (Clean)", false),
            row(2, "День", false),
            row(3, "НОЧЬ", true),
        ];
        rows[2].track.duration += 2.;
        versions.set_library(&rows);
        for selected in [0, 2] {
            let prepared = versions.prepare(&rows, selected).unwrap();
            assert_eq!(prepared.cursor, 0);
            assert_eq!(prepared.rows.len(), 2);
            assert_eq!(prepared.rows[0].track.id, "42_3");
            assert_eq!(prepared.rows[1].track.id, "42_2");
            assert!(!prepared.partial);
        }
        rows.reverse();
        assert_eq!(versions.prepare(&rows, 2).unwrap().cursor, 0);
        versions.enabled = false;
        let prepared = versions.prepare(&rows, 2).unwrap();
        assert_eq!(prepared.rows.len(), 3);
        assert_eq!(prepared.rows[prepared.cursor].track.id, "42_1");
    }

    #[test]
    fn saved_version_applies_across_playlists_and_respects_removal() {
        let mut versions = Versions {
            enabled: true,
            ..Default::default()
        };
        let mut alt = row(9, "Полет", true);
        alt.track.subtitle = "Explicit".into();
        let rows = [row(1, "Полет", false)];
        versions.sync_saved("42_9", None, Some(&alt));
        assert_eq!(versions.prepare(&rows, 0).unwrap().rows[0].track.id, "42_9");
        versions.sync_saved("42_9", None, None);
        assert_eq!(versions.prepare(&rows, 0).unwrap().rows[0].track.id, "42_1");
    }

    #[test]
    fn skips_ambiguous_mismatched_and_unavailable_versions() {
        let mut versions = Versions {
            enabled: true,
            ..Default::default()
        };
        let credit = |id: &str| ArtistCredit {
            id: id.into(),
            name: "Группа".into(),
        };
        let mut track = row(1, "Полет", false);
        track.track.credits.push(credit("1"));
        let rows = [track];
        let r = || row(2, "Полет", true);
        let mut remix = r();
        remix.track.subtitle = "Remix".into();
        let mut other = r();
        other.track.credits.push(credit("2"));
        let mut wrong_artist = r();
        wrong_artist.track.artist = "Другая группа".into();
        let mut longer = r();
        longer.track.duration += 10.;
        let mut blocked = r();
        blocked.source = None;
        for alternatives in [
            vec![r(), row(3, "Полет", true)],
            vec![wrong_artist],
            vec![other],
            vec![remix],
            vec![longer],
            vec![blocked.clone()],
            vec![row(8, "Полет", false)],
        ] {
            versions.set_library(&alternatives);
            assert_eq!(versions.prepare(&rows, 0).unwrap().rows[0].track.id, "42_1");
        }
        versions.set_library(&[r()]);
        assert!(versions.prepare(&[blocked], 0).is_none());
    }
}
