//! Windows playback for HTTPS media returned by VK.
use crate::playback::{Control, Playback, Queue, Repeat, SaveState, SearchTrack, Track};
use std::sync::{
    Arc,
    atomic::{AtomicIsize, AtomicU8, Ordering},
};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler, Uri},
    Media::{
        Core::MediaSource,
        Playback::{
            MediaCommandEnablingRule, MediaPlaybackCommandManagerNextReceivedEventArgs,
            MediaPlaybackCommandManagerPreviousReceivedEventArgs, MediaPlaybackState, MediaPlayer,
        },
    },
};
use windows_core::HSTRING;

mod resume;

const ENDED: u8 = 1;
const FAILED: u8 = 2;
const OPENED: u8 = 3;
const TICKS: f64 = 10_000_000.0;

struct Stream {
    player: MediaPlayer,
    event: Arc<AtomicU8>,
    skips: Arc<AtomicIsize>,
    resume_at: Option<f64>,
}

impl Stream {
    fn open(url: &str, volume: f64, seconds: f64, can_skip: bool) -> windows_core::Result<Self> {
        let uri = Uri::CreateUri(&HSTRING::from(url))?;
        let source = MediaSource::CreateFromUri(&uri)?;
        let stream = Self {
            player: MediaPlayer::new()?,
            event: Arc::default(),
            skips: Arc::default(),
            resume_at: (seconds > 0.).then_some(seconds),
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
        if stream.resume_at.is_some() {
            let opened = stream.event.clone();
            stream
                .player
                .MediaOpened(&TypedEventHandler::new(move |_, _| {
                    let _ = opened.compare_exchange(0, OPENED, Ordering::AcqRel, Ordering::Acquire);
                    Ok(())
                }))?;
        }
        stream.player.SetAutoPlay(false)?;
        stream.player.SetSource(&source)?;
        if can_skip {
            // Older Windows installations may not expose the command manager.
            // Missing media keys must never prevent audio playback.
            let _ = stream.enable_skips();
        }
        if stream.resume_at.is_none() {
            stream.player.Play()?;
        }
        Ok(stream)
    }

    // Windows sees one MediaSource, while the actual playlist lives in Deck.
    // Keep the default play/pause integration. Only override Next and Previous.
    // WinRT callbacks never touch GPUI or close the player on the event thread.
    fn enable_skips(&self) -> windows_core::Result<()> {
        let commands = self.player.CommandManager()?;
        let next = self.skips.clone();
        commands.NextReceived(&TypedEventHandler::<
            _,
            MediaPlaybackCommandManagerNextReceivedEventArgs,
        >::new(move |_, args| {
            let args = args.ok()?;
            if !args.Handled()? {
                args.SetHandled(true)?;
                next.fetch_add(1, Ordering::Release);
            }
            Ok(())
        }))?;
        let previous = self.skips.clone();
        commands.PreviousReceived(&TypedEventHandler::<
            _,
            MediaPlaybackCommandManagerPreviousReceivedEventArgs,
        >::new(move |_, args| {
            let args = args.ok()?;
            if !args.Handled()? {
                args.SetHandled(true)?;
                previous.fetch_sub(1, Ordering::Release);
            }
            Ok(())
        }))?;
        commands
            .NextBehavior()?
            .SetEnablingRule(MediaCommandEnablingRule::Always)?;
        commands
            .PreviousBehavior()?
            .SetEnablingRule(MediaCommandEnablingRule::Always)
    }

    // MediaPlayer opens the source asynchronously. Wait for the timeline
    // before seeking so no audio from the start leaks through on resume.
    fn resume_opened(&mut self) -> windows_core::Result<()> {
        let Some(seconds) = self.resume_at else {
            return Ok(());
        };
        let session = self.player.PlaybackSession()?;
        let duration = session.NaturalDuration()?.Duration;
        if duration > 0 && session.CanSeek()? {
            session.SetPosition(TimeSpan {
                Duration: ((seconds * TICKS) as i64).min(duration.saturating_sub(1)),
            })?;
        }
        self.player.Play()?;
        self.resume_at = None;
        Ok(())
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
    history: Option<resume::History>,
    position: f64,
    waiting: bool,
    refresh_needed: bool,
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
            history: None,
            position: 0.,
            waiting: false,
            refresh_needed: false,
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
    pub fn with_modes(shuffled: bool, repeat: Repeat) -> Self {
        Self {
            shuffled,
            repeat,
            ..Default::default()
        }
    }

    pub fn modes(&self) -> (bool, Repeat) {
        (self.shuffled, self.repeat)
    }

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
        let started = self.play(self.cursor);
        self.save_queue();
        started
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
        self.cursor = cursor;
        self.position = 0.;
        self.open_current(index)
    }

    fn open_current(&mut self, index: usize) -> bool {
        self.stream = None;
        self.error = None;
        let url = self.rows[index]
            .source
            .as_ref()
            .and_then(|s| s.stream.as_ref());
        self.waiting = url.is_none();
        self.refresh_needed = self.waiting;
        let Some(url) = url else {
            // Restored tracks have metadata but need a fresh VK stream.
            return true;
        };
        self.stream = Stream::open(
            url.as_str(),
            self.volume,
            self.position,
            self.order.len() > 1,
        )
        .ok();
        if self.stream.is_none() {
            self.stream_failed();
        }
        self.stream.is_some()
    }

    fn stream_failed(&mut self) {
        self.stream = None;
        // Signed VK stream URLs can expire while the player is paused. Let a
        // manual retry resolve the ID again without losing the queue or time.
        self.rows[self.order[self.cursor]].source = None;
        self.error =
            Some("Не удалось открыть поток VK. Нажми «Воспроизвести», чтобы запросить его заново.");
    }

    pub fn refresh_ids(&mut self) -> Option<Vec<String>> {
        if !std::mem::take(&mut self.refresh_needed) || self.current()?.source.is_some() {
            return None;
        }
        // Fetch a small window in playback order, even for a very large library.
        let mut ids = Vec::new();
        for &i in self.order[self.cursor..]
            .iter()
            .take(12)
            .chain(self.order[..self.cursor].iter().rev().take(2))
        {
            let row = &self.rows[i];
            if row.source.is_none() && !ids.contains(&row.track.id) {
                ids.push(row.track.id.clone());
            }
        }
        Some(ids)
    }

    pub fn refresh_rows(&mut self, tracks: &[SearchTrack]) {
        if self.rows.is_empty() || tracks.is_empty() {
            return;
        }
        let fresh: std::collections::HashMap<_, _> = tracks
            .iter()
            .filter(|r| r.source.as_ref().is_some_and(|s| s.stream.is_some()))
            .map(|r| (&r.track.id, r))
            .collect();
        for row in &mut self.rows {
            if row.source.is_none()
                && let Some(&track) = fresh.get(&row.track.id)
            {
                *row = track.clone();
                row.image = None;
            }
        }
        if self.waiting && self.current().is_some_and(|r| r.source.is_some()) {
            self.open_current(self.order[self.cursor]);
        }
    }

    pub fn finish_refresh(&mut self, ids: &[String], tracks: &[SearchTrack]) {
        self.refresh_rows(tracks);
        if self
            .current()
            .is_some_and(|r| r.source.is_none() && ids.contains(&r.track.id))
        {
            self.refresh_needed = false;
            if self.waiting {
                self.waiting = false;
                self.error = Some(
                    "Трек пока недоступен. Нажми «Воспроизвести» для повтора или выбери другой трек.",
                );
            }
        }
    }

    pub fn select(&mut self, index: usize, id: &str) -> bool {
        self.order
            .get(index)
            .is_some_and(|&i| self.rows[i].track.id == id)
            && self.play(index)
    }

    fn after_end(&self) -> Option<usize> {
        if self.order.is_empty() {
            return None;
        }
        if self.repeat == Repeat::Audio {
            return Some(self.cursor);
        }
        if self.cursor + 1 < self.order.len() {
            return Some(self.cursor + 1);
        }
        (self.repeat == Repeat::Queue).then_some(0)
    }

    // Both the player buttons and system media keys follow the current shuffle
    // order, wrap at either end and override repeat-one.
    fn skip_by(&mut self, steps: isize) {
        let len = self.order.len();
        if len > 1 {
            let offset = steps.rem_euclid(len as isize) as usize;
            self.play((self.cursor + offset) % len);
        }
    }

    pub fn control(&mut self, control: Control) {
        match control {
            Control::Shuffle => {
                self.shuffled = !self.shuffled;
                self.reorder();
                self.save_queue();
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
            Control::Next => self.skip_by(1),
            Control::Previous => self.skip_by(-1),
            Control::Toggle => {
                if self.waiting || self.stream.as_ref().is_some_and(|s| s.resume_at.is_some()) {
                    self.waiting = false;
                    self.stream = None;
                } else if let Some(stream) = &self.stream {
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
                } else if let Some(&index) = self.order.get(self.cursor) {
                    self.open_current(index);
                }
            }
            Control::Seek(fraction) => {
                let fraction = fraction.clamp(0., 1.);
                let Some(row) = self.current() else { return };
                let seconds = fraction * row.track.duration;
                if let Some(stream) = &mut self.stream {
                    if stream.resume_at.is_some() {
                        stream.resume_at = Some(seconds);
                        self.position = seconds;
                    } else if let Ok(session) = stream.player.PlaybackSession()
                        && let Ok(duration) = session.NaturalDuration()
                        && duration.Duration > 0
                    {
                        let ticks = (duration.Duration as f64 * fraction) as i64;
                        if session.SetPosition(TimeSpan { Duration: ticks }).is_ok() {
                            self.position = ticks as f64 / TICKS;
                        }
                    }
                } else {
                    self.position = seconds;
                }
                self.checkpoint(true);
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
        let skips = self
            .stream
            .as_ref()
            .map_or(0, |s| s.skips.swap(0, Ordering::AcqRel));
        if skips != 0 && self.order.len() > 1 {
            // A manual skip wins over a simultaneous MediaEnded, even on repeat-one.
            // Combine rapid presses so intermediate tracks do not briefly play.
            self.skip_by(skips);
        } else if let Some(stream) = &mut self.stream {
            match stream.event.swap(0, Ordering::AcqRel) {
                ENDED => {
                    self.stream = None;
                    self.position = 0.;
                    if let Some(cursor) = self.after_end() {
                        self.play(cursor);
                    }
                }
                FAILED => self.stream_failed(),
                OPENED if stream.resume_opened().is_err() => self.stream_failed(),
                _ => {}
            }
        }
        let mut state = Playback {
            playing: self.waiting || self.stream.as_ref().is_some_and(|s| s.resume_at.is_some()),
            position: self.position,
            volume: Some(self.volume),
            can_skip: self.order.len() > 1,
            can_toggle: !self.order.is_empty(),
            shuffled: Some(self.shuffled),
            repeat: Some(self.repeat),
            ..Default::default()
        };
        if let Some(row) = self.current() {
            state.duration = row.track.duration;
            state.can_seek = state.duration > 0. && self.stream.is_none();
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
            && stream.resume_at.is_none()
            && let Ok(session) = stream.player.PlaybackSession()
        {
            state.playing = session.PlaybackState().ok() == Some(MediaPlaybackState::Playing);
            state.position = session
                .Position()
                .map_or(self.position, |v| v.Duration as f64 / TICKS);
            if let Ok(value) = session.NaturalDuration()
                && value.Duration > 0
            {
                state.duration = value.Duration as f64 / TICKS;
                state.can_seek = session.CanSeek().unwrap_or(false);
            }
        }
        self.position = state.position;
        self.checkpoint(!state.playing);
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
    fn modes_survive_reopening_the_player_and_can_be_switched_off() {
        let mut deck = Deck::default();
        for expected in [Repeat::Queue, Repeat::Audio, Repeat::None] {
            deck.control(Control::Shuffle);
            deck.control(Control::Repeat);
            let (shuffle, repeat) = deck.modes();
            let prefs = crate::theme::Settings {
                shuffle,
                repeat,
                ..Default::default()
            };
            let saved = serde_json::to_vec(&prefs).unwrap();
            let loaded: crate::theme::Settings = serde_json::from_slice(&saved).unwrap();
            deck = Deck::with_modes(loaded.shuffle, loaded.repeat);
            let status = deck.snapshot();
            assert_eq!(status.shuffled, Some(expected != Repeat::Audio));
            assert_eq!(status.repeat, Some(expected));
            assert!(status.track.is_none());
            deck.order = vec![0, 1, 2];
            deck.cursor = 2;
            assert_eq!(
                deck.after_end(),
                match expected {
                    Repeat::None => None,
                    Repeat::Queue => Some(0),
                    Repeat::Audio => Some(2),
                }
            );
        }
    }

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
    fn manual_skip_follows_the_queue_and_ignores_a_single_track() {
        let mut deck = Deck {
            rows: vec![SearchTrack::default(); 3],
            order: vec![2, 0, 1],
            shuffled: true,
            ..Default::default()
        };
        deck.rows[1].track.id = "second".into();
        deck.skip_by(2);
        assert_eq!(deck.current().unwrap().track.id, "second");
        deck.skip_by(-2);
        assert_eq!(deck.cursor, 0);
        deck.order.truncate(1);
        deck.position = 12.;
        deck.control(Control::Next);
        deck.control(Control::Previous);
        assert_eq!(deck.position, 12.);
    }

    #[test]
    fn repeat_one_does_not_override_manual_skip() {
        let mut deck = Deck {
            rows: vec![SearchTrack::default(); 3],
            order: vec![2, 0, 1],
            cursor: 2,
            ..Default::default()
        };
        assert_eq!(deck.after_end(), None);
        deck.control(Control::Repeat);
        assert_eq!(deck.after_end(), Some(0));
        deck.control(Control::Repeat);
        assert_eq!(deck.after_end(), Some(2));
        deck.control(Control::Next);
        assert_eq!(deck.cursor, 0);
        deck.control(Control::Previous);
        assert_eq!(deck.cursor, 2);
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

    fn silent_wav(seconds: u32) -> std::path::PathBuf {
        let file = std::env::temp_dir().join(format!("belyash-audio-{}.wav", fastrand::u64(..)));
        // 8 kHz, mono 16-bit silence.
        let len = 16000_u32 * seconds;
        let mut wav = b"RIFF".to_vec();
        wav.extend((len + 36).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(8000_u32.to_le_bytes());
        wav.extend(16000_u32.to_le_bytes());
        wav.extend(2_u16.to_le_bytes());
        wav.extend(16_u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(len.to_le_bytes());
        wav.resize(44 + len as usize, 0);
        std::fs::write(&file, wav).unwrap();
        file
    }

    #[test]
    #[ignore = "uses a private Windows media session and three silent tracks"]
    fn windows_system_media_keys() -> windows_core::Result<()> {
        use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager;
        use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
        use windows_core::PCWSTR;

        // Never send keys to the foreground app or to another audio session.
        let id = HSTRING::from(format!("Belyash.MediaKeyTest.P{}", std::process::id()));
        unsafe {
            SetCurrentProcessExplicitAppUserModelID(PCWSTR(id.as_ptr()))?;
        }
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_name().unwrap().to_string_lossy();
        let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.join()?;
        let own_session = || {
            let sessions = manager.GetSessions().ok()?;
            (0..sessions.Size().ok()?).find_map(|index| {
                let session = sessions.GetAt(index).ok()?;
                let app = session.SourceAppUserModelId().ok()?;
                let file = app.to_string_lossy();
                (app == id || file.rsplit('\\').next()?.eq_ignore_ascii_case(&name))
                    .then_some(session)
            })
        };
        assert!(own_session().is_none());
        let file = silent_wav(25);
        let mut source = crate::vk::Source::default();
        source.stream = Some(url::Url::from_file_path(&file).unwrap());
        let row = SearchTrack {
            source: Some(Arc::new(source)),
            ..Default::default()
        };
        let mut tracks = vec![row; 3];
        for (i, track) in tracks.iter_mut().enumerate() {
            track.track.id = format!("42_{i}");
            track.track.duration = 25.;
        }
        let mut deck = Deck::with_modes(false, Repeat::Audio);
        deck.control(Control::Volume(0.));
        assert!(deck.start(&tracks, 0, "Test", false));
        let ready = |deck: &mut Deck, index: usize, playing: bool| {
            let started = Instant::now();
            loop {
                let state = deck.snapshot();
                if deck.cursor == index
                    && state.playing == playing
                    && state.can_seek
                    && let Some(session) = own_session()
                    && let Ok(controls) = session.GetPlaybackInfo().and_then(|info| info.Controls())
                    && controls.IsNextEnabled().unwrap_or(false)
                    && controls.IsPreviousEnabled().unwrap_or(false)
                {
                    return session;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "Expected track {index}, playing={playing}. Actual track {}, playing={}, session={}",
                    deck.cursor,
                    state.playing,
                    own_session().is_some()
                );
                thread::sleep(Duration::from_millis(40));
            }
        };
        assert!(ready(&mut deck, 0, true).TrySkipNextAsync()?.join()?);
        assert!(ready(&mut deck, 1, true).TryPauseAsync()?.join()?);
        assert!(ready(&mut deck, 1, false).TryPlayAsync()?.join()?);
        assert!(ready(&mut deck, 1, true).TrySkipPreviousAsync()?.join()?);
        assert!(ready(&mut deck, 0, true).TrySkipPreviousAsync()?.join()?);
        assert!(ready(&mut deck, 2, true).TrySkipNextAsync()?.join()?);
        ready(&mut deck, 0, true);
        drop(deck);
        std::fs::remove_file(file).unwrap();
        Ok(())
    }

    #[test]
    #[ignore = "requires Windows Media Foundation and an audio output"]
    fn windows_queue_resumes_at_saved_time_and_seeks() {
        let file = silent_wav(10);
        let path = file.with_extension("json");
        let mut source = crate::vk::Source::default();
        source.stream = Some(url::Url::from_file_path(&file).unwrap());
        let row = SearchTrack {
            track: crate::playback::QueueTrack {
                id: "42_1".into(),
                duration: 10.,
                ..Default::default()
            },
            source: Some(Arc::new(source)),
            ..Default::default()
        };
        let mut deck = Deck::default();
        deck.restore(42, Some(path.clone()));
        deck.control(Control::Volume(0.));
        assert!(deck.start(std::slice::from_ref(&row), 0, "Test", false));
        let wait_for = |deck: &mut Deck, min: f64, max: f64| {
            let start = Instant::now();
            loop {
                let state = deck.snapshot();
                if state.playing && state.can_seek && (min..max).contains(&state.position) {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(4),
                    "Expected {min}..{max}, got {state:?}, error {:?}",
                    deck.error
                );
                thread::sleep(Duration::from_millis(40));
            }
        };
        wait_for(&mut deck, 0., 2.);
        deck.control(Control::Seek(0.6));
        wait_for(&mut deck, 5.9, 7.);
        deck.control(Control::Toggle);
        deck.checkpoint(true);
        drop(deck);

        let mut restored = Deck::default();
        restored.restore(42, Some(path.clone()));
        restored.control(Control::Volume(0.));
        let paused = restored.snapshot();
        assert!(!paused.playing && paused.can_seek && (5.9..7.).contains(&paused.position));
        restored.control(Control::Toggle);
        let ids = restored.refresh_ids().unwrap();
        restored.finish_refresh(&ids, &[row]);
        wait_for(&mut restored, 5.9, 7.5);
        restored.control(Control::Seek(0.25));
        wait_for(&mut restored, 2.4, 3.5);
        restored
            .stream
            .as_ref()
            .unwrap()
            .event
            .store(FAILED, Ordering::Release);
        let failed = restored.snapshot();
        assert!(!failed.playing && restored.refresh_ids().is_none());
        restored.control(Control::Toggle);
        assert_eq!(restored.refresh_ids().unwrap(), ["42_1"]);
        assert_eq!(restored.snapshot().position, failed.position);
        drop(restored);
        for f in [file, path.with_extension("position.json"), path] {
            let _ = std::fs::remove_file(f);
        }
    }

    #[test]
    #[ignore = "requires Windows Media Foundation and an audio output"]
    fn windows_plays_silent_wav_to_completion() {
        let file = silent_wav(1);
        let uri = url::Url::from_file_path(&file).unwrap();
        let result = Stream::open(uri.as_str(), 0.0, 0., false).map(|stream| {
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
