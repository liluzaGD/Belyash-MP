//! Windows playback for HTTPS media returned by VK.
use crate::playback::{Control, Playback, Queue, Repeat, SaveState, SearchTrack, Track};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler, Uri},
    Media::{
        Core::MediaSource,
        Playback::{MediaPlaybackState, MediaPlayer},
    },
};
use windows_core::HSTRING;

const ENDED: u8 = 1;
const FAILED: u8 = 2;
const TICKS: f64 = 10_000_000.0;

struct Stream {
    player: MediaPlayer,
    event: Arc<AtomicU8>,
}

impl Stream {
    fn open(url: &str, volume: f64) -> windows_core::Result<Self> {
        let uri = Uri::CreateUri(&HSTRING::from(url))?;
        let source = MediaSource::CreateFromUri(&uri)?;
        let stream = Self {
            player: MediaPlayer::new()?,
            event: Arc::default(),
        };
        stream.player.SetVolume(volume)?;
        // Each stream has its own event slot, so a late callback cannot advance a new queue.
        let ended = stream.event.clone();
        stream
            .player
            .MediaEnded(&TypedEventHandler::new(move |_, _| {
                ended.store(ENDED, Ordering::Release);
                Ok(())
            }))?;
        let failed = stream.event.clone();
        stream
            .player
            .MediaFailed(&TypedEventHandler::new(move |_, _| {
                failed.store(FAILED, Ordering::Release);
                Ok(())
            }))?;
        stream.player.SetSource(&source)?;
        stream.player.Play()?;
        Ok(stream)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.player.Pause();
        let _ = self.player.Close();
    }
}

pub struct Deck {
    stream: Option<Stream>,
    rows: Vec<SearchTrack>,
    order: Vec<usize>,
    cursor: usize,
    title: String,
    partial: bool,
    shuffled: bool,
    repeat: Repeat,
    volume: f64,
    pub error: Option<&'static str>,
}

impl Default for Deck {
    fn default() -> Self {
        Self {
            stream: None,
            rows: vec![],
            order: vec![],
            cursor: 0,
            title: String::new(),
            partial: false,
            shuffled: false,
            repeat: Repeat::None,
            volume: 0.75,
            error: None,
        }
    }
}

impl Deck {
    pub fn current(&self) -> Option<&SearchTrack> {
        self.rows.get(*self.order.get(self.cursor)?)
    }

    pub fn rows_mut(&mut self) -> impl Iterator<Item = &mut SearchTrack> {
        self.rows.iter_mut()
    }

    pub fn start(
        &mut self,
        rows: &[SearchTrack],
        index: usize,
        title: &str,
        partial: bool,
    ) -> bool {
        let playable = |row: &SearchTrack| row.source.as_ref().is_some_and(|s| s.stream.is_some());
        if !rows.get(index).is_some_and(playable) {
            self.error = Some("VK не предоставил доступный поток для этого трека.");
            return false;
        }
        let cursor = rows[..index].iter().filter(|row| playable(row)).count();
        self.rows = rows
            .iter()
            .filter(|row| playable(row))
            .cloned()
            .map(|mut row| {
                row.image = None;
                row
            })
            .collect();
        self.order = (0..self.rows.len()).collect();
        self.cursor = cursor;
        self.title = title.into();
        self.partial = partial || self.rows.len() < rows.len();
        if self.shuffled {
            self.reorder();
        }
        self.play(self.cursor)
    }

    fn reorder(&mut self) {
        if self.order.is_empty() {
            return;
        }
        let current = self.order[self.cursor];
        if self.shuffled {
            self.order.swap(0, self.cursor);
            fastrand::shuffle(&mut self.order[1..]);
            self.cursor = 0;
        } else {
            self.order.sort_unstable();
            self.cursor = current;
        }
    }

    fn play(&mut self, cursor: usize) -> bool {
        let Some(&index) = self.order.get(cursor) else {
            return false;
        };
        let Some(url) = self.rows[index]
            .source
            .as_ref()
            .and_then(|s| s.stream.as_ref())
        else {
            return false;
        };
        self.stream = None;
        self.cursor = cursor;
        self.stream = Stream::open(url.as_str(), self.volume).ok();
        self.error = self
            .stream
            .is_none()
            .then_some("Windows не удалось открыть поток VK.");
        self.stream.is_some()
    }

    pub fn select(&mut self, index: usize, id: &str) -> bool {
        self.order
            .get(index)
            .is_some_and(|&i| self.rows[i].track.id == id)
            && self.play(index)
    }

    fn next(&self, auto: bool) -> Option<usize> {
        if self.order.is_empty() {
            return None;
        }
        if auto && self.repeat == Repeat::Audio {
            return Some(self.cursor);
        }
        if self.cursor + 1 < self.order.len() {
            return Some(self.cursor + 1);
        }
        (!auto || self.repeat == Repeat::Queue).then_some(0)
    }

    pub fn control(&mut self, control: Control) {
        match control {
            Control::Shuffle => {
                self.shuffled = !self.shuffled;
                self.reorder();
            }
            Control::Repeat => {
                self.repeat = match self.repeat {
                    Repeat::None => Repeat::Queue,
                    Repeat::Queue => Repeat::Audio,
                    Repeat::Audio => Repeat::None,
                }
            }
            Control::Volume(value) => {
                self.volume = value.clamp(0.0, 1.0);
                if let Some(stream) = &self.stream {
                    let _ = stream.player.SetVolume(self.volume);
                }
            }
            Control::Next => {
                if let Some(cursor) = self.next(false) {
                    self.play(cursor);
                }
            }
            Control::Previous => {
                if !self.order.is_empty() {
                    self.play((self.cursor + self.order.len() - 1) % self.order.len());
                }
            }
            Control::Toggle => {
                if let Some(stream) = &self.stream {
                    let playing = stream
                        .player
                        .PlaybackSession()
                        .and_then(|s| s.PlaybackState())
                        .ok()
                        == Some(MediaPlaybackState::Playing);
                    let result = if playing {
                        stream.player.Pause()
                    } else {
                        stream.player.Play()
                    };
                    if result.is_err() {
                        self.error = Some("Ошибка воспроизведения Windows.");
                    }
                } else {
                    self.play(self.cursor);
                }
            }
            Control::Seek(fraction) => {
                if let Some(stream) = &self.stream
                    && let Ok(session) = stream.player.PlaybackSession()
                    && let Ok(duration) = session.NaturalDuration()
                {
                    let _ = session.SetPosition(TimeSpan {
                        Duration: (duration.Duration as f64 * fraction.clamp(0., 1.)) as i64,
                    });
                }
            }
        }
    }

    pub fn queue(&self) -> Queue {
        Queue {
            title: self.title.clone(),
            current: self.current().map(|r| r.track.id.clone()),
            tracks: self
                .order
                .iter()
                .map(|&i| self.rows[i].track.clone())
                .collect(),
            partial: self.partial,
            shuffled: self.shuffled,
        }
    }

    pub fn snapshot(&mut self) -> Playback {
        if let Some(stream) = &self.stream {
            match stream.event.swap(0, Ordering::AcqRel) {
                ENDED => {
                    self.stream = None;
                    if let Some(cursor) = self.next(true) {
                        self.play(cursor);
                    }
                }
                FAILED => {
                    self.stream = None;
                    self.error = Some("Windows не удалось воспроизвести поток VK. Обнови список.");
                }
                _ => {}
            }
        }
        let mut state = Playback {
            volume: Some(self.volume),
            can_skip: self.order.len() > 1,
            can_toggle: !self.order.is_empty(),
            shuffled: Some(self.shuffled),
            repeat: Some(self.repeat),
            ..Default::default()
        };
        if let Some(row) = self.current() {
            state.duration = row.track.duration;
            state.track = Some(Track {
                id: Some(row.track.id.clone()),
                library_id: row.library_id.clone(),
                title: row.track.title.clone(),
                artist: row.track.artist.clone(),
                credits: row.track.credits.clone(),
                cover: row.cover.clone(),
                save: row.save.unwrap_or(SaveState::Unavailable),
            });
        }
        if let Some(stream) = &self.stream
            && let Ok(session) = stream.player.PlaybackSession()
        {
            state.playing = session.PlaybackState().ok() == Some(MediaPlaybackState::Playing);
            state.position = session
                .Position()
                .map_or(0.0, |v| v.Duration as f64 / TICKS);
            if let Ok(value) = session.NaturalDuration()
                && value.Duration > 0
            {
                state.duration = value.Duration as f64 / TICKS;
                state.can_seek = session.CanSeek().unwrap_or(false);
            }
        }
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn shuffle_preserves_current_and_restores_original_order() {
        let mut deck = Deck {
            order: (0..10).collect(),
            cursor: 6,
            ..Default::default()
        };
        deck.control(Control::Shuffle);
        assert!(deck.shuffled);
        assert_eq!(deck.order[deck.cursor], 6);
        deck.control(Control::Shuffle);
        assert_eq!(deck.cursor, 6);
        assert_eq!(deck.order, (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn repeat_one_does_not_override_manual_skip() {
        let mut deck = Deck {
            order: vec![0, 1, 2],
            cursor: 2,
            ..Default::default()
        };
        assert_eq!(deck.next(true), None);
        deck.control(Control::Repeat);
        assert_eq!(deck.next(true), Some(0));
        deck.control(Control::Repeat);
        assert_eq!(deck.next(true), Some(2));
        assert_eq!(deck.next(false), Some(0));
    }

    #[test]
    fn unavailable_selection_keeps_the_old_queue() {
        let mut deck = Deck {
            order: vec![0],
            rows: vec![SearchTrack::default()],
            ..Default::default()
        };
        assert!(!deck.start(&[SearchTrack::default()], 0, "Test", false));
        assert!(deck.error.is_some());
        assert_eq!(deck.queue().tracks.len(), 1);
    }

    #[test]
    #[ignore = "requires Windows Media Foundation and an audio output"]
    fn windows_plays_silent_wav_to_completion() {
        let file = std::env::temp_dir().join(format!("belyash-audio-{}.wav", fastrand::u64(..)));
        // One second of 8 kHz, mono 16-bit silence, with the player muted as well.
        let mut wav = b"RIFF".to_vec();
        wav.extend(16036_u32.to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(8000_u32.to_le_bytes());
        wav.extend(16000_u32.to_le_bytes());
        wav.extend(2_u16.to_le_bytes());
        wav.extend(16_u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(16000_u32.to_le_bytes());
        wav.resize(16044, 0);
        std::fs::write(&file, wav).unwrap();
        let uri = url::Url::from_file_path(&file).unwrap();
        let result = Stream::open(uri.as_str(), 0.0).map(|stream| {
            let start = Instant::now();
            while stream.event.load(Ordering::Acquire) == 0
                && start.elapsed() < Duration::from_secs(8)
            {
                thread::sleep(Duration::from_millis(40));
            }
            stream.event.load(Ordering::Acquire)
        });
        let _ = std::fs::remove_file(file);
        assert_eq!(result.unwrap(), ENDED);
    }
}
