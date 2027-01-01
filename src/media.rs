//! Windows playback for HTTPS media returned by VK.
use crate::playback::{Control, Playback, Queue, Repeat, SaveState, SearchTrack, Track};
use std::sync::atomic::Ordering;

mod audio;
mod resume;
use audio::{Command, ENDED, Engine, FAILED, Stream};

pub struct Deck {
    engine: Option<Engine>,
    stream: Option<Stream>,
    history: Option<resume::History>,
    position: f64,
    waiting: bool,
    refresh_needed: bool,
    rows: Vec<SearchTrack>,
    pub versions: crate::versions::Versions,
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
            engine: None,
            stream: None,
            history: None,
            position: 0.,
            waiting: false,
            refresh_needed: false,
            rows: vec![],
            versions: Default::default(),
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
        let Some(queue) = self.versions.prepare(rows, index) else {
            self.error = Some("VK не предоставил доступный поток для этого трека.");
            return false;
        };
        self.rows = queue.rows;
        self.order = (0..self.rows.len()).collect();
        self.cursor = queue.cursor;
        self.title = title.into();
        self.partial = partial || queue.partial;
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
        if self.engine.is_none() {
            self.engine = Engine::spawn(false).ok();
        }
        self.stream = self.engine.as_ref().and_then(|engine| {
            engine.open(
                url.as_str(),
                self.volume,
                self.position,
                self.order.len() > 1,
            )
        });
        if self.stream.is_none() {
            self.engine = None;
            self.error = Some("Не удалось запустить аудиоплеер Windows. Повтори попытку.");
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
                if let Some(stream) = &mut self.stream {
                    stream.send(Command::Volume(self.volume));
                }
            }
            Control::Next => self.skip_by(1),
            Control::Previous => self.skip_by(-1),
            Control::Toggle => {
                if self.waiting || self.stream.as_ref().is_some_and(|s| s.timeline.is_none()) {
                    self.waiting = false;
                    self.stream = None;
                } else if let Some(stream) = &mut self.stream {
                    stream.send(Command::Toggle);
                } else if let Some(&index) = self.order.get(self.cursor) {
                    self.open_current(index);
                }
            }
            Control::Seek(fraction) => {
                let fraction = fraction.clamp(0., 1.);
                let Some(row) = self.current() else { return };
                self.position = fraction * row.track.duration;
                if let Some(stream) = &mut self.stream {
                    stream.send(Command::Seek(fraction));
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
            let compatible = self.engine.as_ref().is_some_and(|e| e.compatible);
            let event = stream.poll();
            let timeout = stream.timed_out(compatible);
            match event {
                ENDED => {
                    self.stream = None;
                    self.position = 0.;
                    if let Some(cursor) = self.after_end() {
                        self.play(cursor);
                    }
                }
                audio::NO_MEDIA => {
                    self.stream = None;
                    self.engine = None;
                    self.error = Some(
                        "Не удалось запустить Media Foundation. Для Windows N установи Media Feature Pack.",
                    );
                }
                _ if (event == FAILED || timeout) && !compatible && stream.timeline.is_none() => {
                    // Retry just once, on a fresh MTA independent of the blocked
                    // MediaPlayer. Keep this worker for subsequent selections.
                    self.stream = None;
                    self.engine = Engine::spawn(true).ok();
                    if self.engine.is_some() {
                        self.open_current(self.order[self.cursor]);
                    } else {
                        self.error = Some("Не удалось запустить резервный аудиоплеер Windows.");
                    }
                }
                FAILED => {
                    if stream.timeline.is_none() {
                        self.engine = None;
                    }
                    self.stream_failed();
                }
                _ if timeout => {
                    // Let the next attempt use a fresh worker even if a Windows
                    // call is still blocked. Abandoned jobs cannot start playback.
                    self.stream = None;
                    self.engine = None;
                    self.error = Some(
                        "Windows не начала воспроизведение. Проверь устройство вывода звука и подключение к сети.",
                    );
                }
                _ => {}
            }
        }
        let mut state = Playback {
            playing: self.waiting || self.stream.is_some(),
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
                explicit: row.track.explicit,
                artist: row.track.artist.clone(),
                credits: row.track.credits.clone(),
                cover: row.cover.clone(),
                save: row.save.unwrap_or(SaveState::Unavailable),
            });
        }
        if let Some(stream) = &self.stream
            && let Some(timeline) = stream.timeline
        {
            state.playing = timeline.playing;
            state.position = stream.position().unwrap_or(self.position);
            if timeline.duration > 0. {
                state.duration = timeline.duration;
                state.can_seek = timeline.can_seek;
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
        sync::Arc,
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

    pub(super) fn silent_wav(seconds: u32) -> std::path::PathBuf {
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
    #[ignore = "plays only generated silent local WAVs using Windows MediaPlayer"]
    fn windows_plays_preferred_edition_and_can_switch_back() {
        let files = [silent_wav(8), silent_wav(10)];
        let rows: Vec<_> = files
            .iter()
            .enumerate()
            .map(|(i, file)| {
                let mut row = SearchTrack::default();
                row.track.id = format!("42_{}", i + 1);
                row.track.title = "Fixture".into();
                row.track.artist = "Test".into();
                row.track.explicit = i == 1;
                row.track.duration = 8. + 2. * i as f64;
                let mut source = crate::vk::Source::default();
                source.stream = Some(url::Url::from_file_path(file).unwrap());
                row.source = Some(Arc::new(source));
                row
            })
            .collect();
        let mut deck = Deck::default();
        deck.control(Control::Volume(0.));
        deck.versions.set_library(&rows[1..]);
        for enabled in [true, false] {
            deck.versions.enabled = enabled;
            assert!(deck.start(&rows[..1], 0, "Test", false));
            let start = Instant::now();
            loop {
                let state = deck.snapshot();
                if state.playing && state.can_seek && state.position > 0. {
                    let expected = &rows[usize::from(enabled)].track;
                    assert_eq!(state.track.as_ref().unwrap().explicit, enabled);
                    assert_eq!(deck.queue().current.as_ref(), Some(&expected.id));
                    assert!((state.duration - expected.duration).abs() < 0.1);
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(8), "{:?}", deck.error);
                thread::sleep(Duration::from_millis(30));
            }
        }
        drop(deck);
        for file in files {
            let _ = std::fs::remove_file(file);
        }
    }

    #[test]
    #[ignore = "holds a local audio response open and switches to silent WAV playback"]
    fn windows_switch_while_source_stalls() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let slow = format!("http://{}/waiting.wav", listener.local_addr().unwrap());
        let file = silent_wav(15);
        let fast = url::Url::from_file_path(&file).unwrap();
        let tracks: Vec<_> = [slow.parse().unwrap(), fast.clone(), fast]
            .into_iter()
            .enumerate()
            .map(|(i, url)| {
                let mut row = SearchTrack::default();
                row.track.id = format!("42_{i}");
                row.track.duration = 15.;
                let mut source = crate::vk::Source::default();
                source.stream = Some(url);
                row.source = Some(Arc::new(source));
                row
            })
            .collect();
        let mut deck = Deck::default();
        deck.control(Control::Volume(0.));
        let started = Instant::now();
        assert!(deck.start(&tracks, 0, "Test", false));
        let mut worst = started.elapsed();
        let connection = loop {
            if let Ok((socket, _)) = listener.accept() {
                break socket;
            }
            assert!(
                started.elapsed() < Duration::from_secs(8),
                "local request did not start"
            );
            thread::sleep(Duration::from_millis(10));
        };
        // Simulate a server that accepts the connection and then never replies.
        // Continue pumping the same functions used by the GPUI player for
        // longer than Windows' hung-window detection interval.
        for i in 0..110 {
            let tick = Instant::now();
            if i == 10 {
                deck.control(Control::Next);
                deck.control(Control::Previous);
                assert!(deck.select(2, "42_2"));
            }
            let state = deck.snapshot();
            if i >= 10 {
                assert_eq!(state.track.unwrap().id.as_deref(), Some("42_2"));
            }
            worst = worst.max(tick.elapsed());
            thread::sleep(Duration::from_millis(50));
        }
        drop(connection);
        drop(listener);
        eprintln!("Slowest start, switch or poll: {worst:?}");
        assert!(worst < Duration::from_millis(500));
        let after = Instant::now();
        loop {
            let state = deck.snapshot();
            if state.playing && state.can_seek && state.position > 0. {
                assert_eq!(state.track.unwrap().id.as_deref(), Some("42_2"));
                break;
            }
            assert!(
                after.elapsed() < Duration::from_secs(6),
                "last selection did not play: {:?}",
                deck.error
            );
            thread::sleep(Duration::from_millis(40));
        }
        drop(deck);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    #[ignore = "plays two silent local WAVs with Windows Media Foundation"]
    fn windows_automatic_and_manual_track_changes() {
        let files = [silent_wav(1), silent_wav(15)];
        let rows: Vec<_> = files
            .iter()
            .enumerate()
            .map(|(i, file)| {
                let mut row = SearchTrack::default();
                row.track.id = format!("42_{i}");
                row.track.duration = if i == 0 { 1. } else { 15. };
                let mut source = crate::vk::Source::default();
                source.stream = Some(url::Url::from_file_path(file).unwrap());
                row.source = Some(Arc::new(source));
                row
            })
            .collect();
        let mut deck = Deck::default();
        deck.control(Control::Volume(0.));
        assert!(deck.start(&rows, 0, "Test", false));
        let wait = |deck: &mut Deck, playing: bool| {
            let start = Instant::now();
            loop {
                let state = deck.snapshot();
                if deck.cursor == 1
                    && state.can_seek
                    && state.position > 0.
                    && state.playing == playing
                {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(8),
                    "state {state:?}, {:?}",
                    deck.error
                );
                thread::sleep(Duration::from_millis(30));
            }
        };
        wait(&mut deck, true);
        deck.control(Control::Toggle);
        wait(&mut deck, false);
        deck.control(Control::Toggle);
        wait(&mut deck, true);
        for _ in 0..50 {
            deck.control(Control::Previous);
            deck.control(Control::Next);
        }
        wait(&mut deck, true);
        assert!(deck.error.is_none());
        drop(deck);
        for file in files {
            let _ = std::fs::remove_file(file);
        }
    }

    #[test]
    #[ignore = "uses a private Windows media session and three silent tracks"]
    fn windows_system_media_keys() -> windows_core::Result<()> {
        use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager;
        use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
        use windows_core::{HSTRING, PCWSTR};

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
        let engine = Engine::spawn(false).unwrap();
        let result = engine.open(uri.as_str(), 0.0, 0., false).map(|stream| {
            let start = Instant::now();
            while !matches!(stream.event.load(Ordering::Acquire), ENDED | FAILED)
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
