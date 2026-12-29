//! The UI owns queue metadata. Only this worker creates, queries and closes
//! Windows media objects. No UI operation waits for a driver or network call.
use async_channel::{Receiver, Sender};
use std::{
    sync::{
        Arc,
        atomic::{AtomicIsize, AtomicU8, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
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

pub(super) const ENDED: u8 = 1;
pub(super) const FAILED: u8 = 2;
pub(super) const NO_MEDIA: u8 = 3;
const PRIMARY_START: Duration = Duration::from_secs(7);
mod compat;
const TICKS: f64 = 10_000_000.0;
const TIMEOUT: Duration = Duration::from_secs(20);

pub(super) struct Engine {
    jobs: Sender<Job>,
    pub compatible: bool,
}

struct Job {
    url: String,
    volume: f64,
    seconds: f64,
    can_skip: bool,
    commands: mpsc::Receiver<Command>,
    updates: Sender<Timeline>,
    event: Arc<AtomicU8>,
    skips: Arc<AtomicIsize>,
}

pub(super) enum Command {
    Toggle,
    Volume(f64),
    Seek(f64),
}

#[derive(Clone, Copy)]
pub(super) struct Timeline {
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
    pub can_seek: bool,
    seeks: u64,
}

// Every selection gets its own channels and event slots. Dropping this handle
// cancels pending work without touching a MediaPlayer or joining its thread.
pub(super) struct Stream {
    commands: mpsc::Sender<Command>,
    updates: Receiver<Timeline>,
    pub event: Arc<AtomicU8>,
    pub skips: Arc<AtomicIsize>,
    pub timeline: Option<Timeline>,
    last_response: Instant,
    seeks: u64,
}

impl Engine {
    pub fn spawn(compatible: bool) -> std::io::Result<Self> {
        // At most one track waits behind an opening or closing player.
        let (jobs, requests) = async_channel::bounded::<Job>(1);
        thread::Builder::new()
            .name("belyash-audio".into())
            .spawn(move || {
                // SAFETY: this is a fresh, dedicated MTA thread. All WinRT objects
                // are dropped on this thread before the matching RoUninitialize.
                if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                    return;
                }
                while let Ok(job) = requests.recv_blocking() {
                    if !job.updates.is_closed() && job.run(compatible).is_err() {
                        let _ = job.event.compare_exchange(
                            0,
                            FAILED,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        );
                    }
                }
                unsafe { RoUninitialize() };
            })?;
        Ok(Self { jobs, compatible })
    }

    pub fn open(&self, url: &str, volume: f64, seconds: f64, can_skip: bool) -> Option<Stream> {
        let (commands, rx) = mpsc::channel();
        let (tx, updates) = async_channel::bounded(1);
        let stream = Stream {
            commands,
            updates,
            event: Arc::default(),
            skips: Arc::default(),
            timeline: None,
            last_response: Instant::now(),
            seeks: 0,
        };
        self.jobs
            .force_send(Job {
                url: url.to_owned(),
                volume,
                seconds,
                can_skip,
                commands: rx,
                updates: tx,
                event: stream.event.clone(),
                skips: stream.skips.clone(),
            })
            .ok()?;
        Some(stream)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.updates.close();
    }
}

impl Stream {
    pub fn send(&mut self, command: Command) {
        if matches!(command, Command::Seek(_)) {
            self.seeks += 1;
        }
        let _ = self.commands.send(command);
    }

    pub fn poll(&mut self) -> u8 {
        if let Ok(timeline) = self.updates.try_recv() {
            self.last_response = Instant::now();
            self.timeline = Some(timeline);
        }
        let closed = self.updates.is_closed();
        let event = self.event.load(Ordering::Acquire);
        if closed && event == 0 { FAILED } else { event }
    }

    pub fn position(&self) -> Option<f64> {
        // A report produced just before a seek must not move the thumb back.
        self.timeline
            .filter(|t| t.seeks == self.seeks)
            .map(|t| t.position)
    }

    pub fn timed_out(&self, compatible: bool) -> bool {
        let limit = if !compatible && self.timeline.is_none() {
            PRIMARY_START
        } else {
            TIMEOUT
        };
        self.last_response.elapsed() >= limit
    }
}

trait Output {
    fn snapshot(&self) -> windows_core::Result<Timeline>;
    fn set_playing(&self, play: bool) -> windows_core::Result<()>;
    fn volume(&self, level: f64) -> windows_core::Result<()>;
    fn seek(&self, seconds: f64) -> windows_core::Result<()>;
}

impl Job {
    fn run(&self, compatible: bool) -> windows_core::Result<()> {
        if compatible {
            self.drive(compat::MediaEngine::open(self)?)
        } else {
            self.drive(Primary::open(self)?)
        }
    }

    fn drive(&self, output: impl Output) -> windows_core::Result<()> {
        // Request playback immediately. Some Windows installations never
        // signal MediaOpened before Play. Both outputs start at zero volume
        // until the new selection is ready and its bookmark has been applied.
        if self.updates.is_closed() {
            return Ok(());
        }
        output.set_playing(true)?;
        let mut started = false;
        let mut seeks = 0;
        let mut seek = None;
        let mut volume = Some(self.volume);
        let mut next = None;
        loop {
            let mut toggle = false;
            for command in next.take().into_iter().chain(self.commands.try_iter()) {
                match command {
                    Command::Toggle => toggle = !toggle,
                    Command::Volume(level) => volume = Some(level),
                    Command::Seek(fraction) => {
                        seeks += 1;
                        seek = Some(fraction);
                    }
                }
            }
            if self.updates.is_closed() || self.event.load(Ordering::Acquire) != 0 {
                return Ok(());
            }
            let mut state = output.snapshot()?;
            let mut delay = Duration::from_millis(40);
            if started || state.playing {
                if state.can_seek {
                    let seconds = seek
                        .take()
                        .map(|fraction| state.duration * fraction)
                        .or_else(|| (!started && self.seconds > 0.).then_some(self.seconds));
                    if let Some(seconds) = seconds {
                        let target = seconds.min((state.duration - 0.001).max(0.));
                        output.seek(target)?;
                        state.position = target;
                    }
                }
                if toggle {
                    output.set_playing(!state.playing)?;
                    state.playing = !state.playing;
                }
                if !state.playing {
                    delay = Duration::from_millis(200);
                }
                state.seeks = seeks;
                if self.updates.force_send(state).is_err() {
                    return Ok(());
                }
                if let Some(level) = volume.take() {
                    if self.updates.is_closed() {
                        return Ok(());
                    }
                    output.volume(level)?;
                }
                started = true;
            }
            match self.commands.recv_timeout(delay) {
                Ok(command) => next = Some(command),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

struct Primary {
    player: MediaPlayer,
}

impl Primary {
    fn open(job: &Job) -> windows_core::Result<Self> {
        let uri = Uri::CreateUri(&HSTRING::from(job.url.as_str()))?;
        let source = MediaSource::CreateFromUri(&uri)?;
        let stream = Self {
            player: MediaPlayer::new()?,
        };
        stream.player.SetVolume(0.)?;
        let ended = job.event.clone();
        stream
            .player
            .MediaEnded(&TypedEventHandler::new(move |_, _| {
                ended.store(ENDED, Ordering::Release);
                Ok(())
            }))?;
        let failed = job.event.clone();
        stream
            .player
            .MediaFailed(&TypedEventHandler::new(move |_, _| {
                failed.store(FAILED, Ordering::Release);
                Ok(())
            }))?;
        stream.player.SetAutoPlay(false)?;
        stream.player.SetSource(&source)?;
        if job.can_skip {
            let _ = stream.enable_skips(&job.skips);
        }
        Ok(stream)
    }

    // Windows sees one MediaSource, while the actual playlist lives in Deck.
    // Keep the default play/pause integration. Only override Next and Previous.
    // WinRT callbacks never touch GPUI or close the player on the event thread.
    fn enable_skips(&self, skips: &Arc<AtomicIsize>) -> windows_core::Result<()> {
        let commands = self.player.CommandManager()?;
        let next = skips.clone();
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
        let previous = skips.clone();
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
}

impl Output for Primary {
    fn snapshot(&self) -> windows_core::Result<Timeline> {
        let session = self.player.PlaybackSession()?;
        let duration = session.NaturalDuration()?.Duration as f64 / TICKS;
        Ok(Timeline {
            playing: session.PlaybackState()? == MediaPlaybackState::Playing,
            position: session.Position()?.Duration as f64 / TICKS,
            duration,
            can_seek: duration > 0. && session.CanSeek()?,
            seeks: 0,
        })
    }

    fn set_playing(&self, play: bool) -> windows_core::Result<()> {
        if play {
            self.player.Play()
        } else {
            self.player.Pause()
        }
    }

    fn volume(&self, level: f64) -> windows_core::Result<()> {
        self.player.SetVolume(level)
    }

    fn seek(&self, seconds: f64) -> windows_core::Result<()> {
        self.player.PlaybackSession()?.SetPosition(TimeSpan {
            Duration: (seconds * TICKS) as i64,
        })
    }
}

impl Drop for Primary {
    fn drop(&mut self) {
        let _ = self.player.Pause();
        let _ = self.player.Close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        media::Deck,
        playback::{Control, SearchTrack},
    };

    fn tracks() -> Vec<SearchTrack> {
        (0..3)
            .map(|id| {
                let mut row = SearchTrack::default();
                row.track.id = format!("42_{id}");
                row.track.duration = 90.;
                let mut source = crate::vk::Source::default();
                source.stream = Some(format!("https://test.invalid/{id}").parse().unwrap());
                row.source = Some(Arc::new(source));
                row
            })
            .collect()
    }

    fn stalled() -> (Deck, Receiver<Job>) {
        // Keep the receiver in the test. No worker can take another request,
        // just as when Windows is stuck inside SetSource, Play or Close.
        let (jobs, pending) = async_channel::bounded(1);
        let mut deck = Deck {
            engine: Some(Engine {
                jobs,
                compatible: false,
            }),
            ..Deck::default()
        };
        assert!(deck.start(&tracks(), 0, "Test", false));
        (deck, pending)
    }

    #[test]
    fn blocked_output_keeps_only_the_last_selection_and_ignores_late_events() {
        let (mut deck, pending) = stalled();
        let first = pending.try_recv().unwrap();
        for _ in 0..100 {
            deck.control(Control::Next);
            deck.control(Control::Previous);
        }
        assert!(deck.select(2, "42_2"));
        let last = pending.try_recv().unwrap();
        assert!(pending.is_empty() && first.updates.is_closed());
        assert_eq!(last.url, "https://test.invalid/2");
        first.skips.store(1, Ordering::Release);
        first.event.store(FAILED, Ordering::Release);
        let state = deck.snapshot();
        assert_eq!(state.track.unwrap().id.as_deref(), Some("42_2"));
        assert!(state.playing && deck.error.is_none());
        deck.control(Control::Toggle);
        assert!(last.updates.is_closed() && !deck.snapshot().playing);
    }

    #[test]
    fn late_position_before_seek_cannot_overwrite_the_new_bookmark() {
        let (mut deck, pending) = stalled();
        let job = pending.try_recv().unwrap();
        let before = Timeline {
            playing: true,
            position: 2.,
            duration: 90.,
            can_seek: true,
            seeks: 0,
        };
        job.updates.force_send(before).unwrap();
        deck.control(Control::Seek(0.5));
        assert_eq!(deck.snapshot().position, 45.);
        job.updates
            .force_send(Timeline {
                position: 45.5,
                seeks: 1,
                ..before
            })
            .unwrap();
        assert_eq!(deck.snapshot().position, 45.5);
        job.event.store(ENDED, Ordering::Release);
        assert_eq!(deck.snapshot().track.unwrap().id.as_deref(), Some("42_1"));
        assert!(job.updates.is_closed());
    }

    #[test]
    #[ignore = "opens generated silent WAV files with the Windows compatibility engine"]
    fn windows_compatibility_after_blocked_open() {
        let file = super::super::tests::silent_wav(8);
        let mut rows = tracks();
        for row in &mut rows {
            row.track.duration = 8.;
            let source = Arc::get_mut(row.source.as_mut().unwrap()).unwrap();
            source.stream = Some(url::Url::from_file_path(&file).unwrap());
        }
        let (mut deck, pending) = stalled();
        deck.control(Control::Volume(0.));
        assert!(deck.start(&rows, 1, "Recovery", false));
        let abandoned = pending.try_recv().unwrap();
        deck.control(Control::Seek(0.375));
        deck.stream.as_mut().unwrap().last_response -= PRIMARY_START;
        assert!(deck.snapshot().playing);
        assert!(abandoned.updates.is_closed() && pending.is_closed());
        abandoned.event.store(ENDED, Ordering::Release);
        let wait_for = |deck: &mut Deck, id: &str, playing: bool, at: f64| {
            let start = Instant::now();
            loop {
                let state = deck.snapshot();
                assert!(deck.error.is_none(), "{:?}", deck.error);
                assert!(deck.engine.as_ref().unwrap().compatible);
                assert_eq!(state.volume, Some(0.));
                if state.track.unwrap().id.as_deref() == Some(id)
                    && state.can_seek
                    && state.playing == playing
                    && state.position > at
                {
                    return;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(8),
                    "waiting for {id} near {at}, cursor {}, position {}, seek {}, playing {}",
                    deck.cursor,
                    state.position,
                    state.can_seek,
                    state.playing
                );
                thread::sleep(Duration::from_millis(30));
            }
        };
        wait_for(&mut deck, "42_1", true, 3.1);
        deck.control(Control::Toggle);
        wait_for(&mut deck, "42_1", false, 3.);
        deck.control(Control::Seek(0.90));
        deck.control(Control::Toggle);
        wait_for(&mut deck, "42_1", true, 7.);
        wait_for(&mut deck, "42_2", true, 0.1);
        deck.control(Control::Previous);
        wait_for(&mut deck, "42_1", true, 0.1);
        drop(deck);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn stalled_windows_call_releases_the_queue_for_retry() {
        let (mut deck, pending) = stalled();
        let job = pending.try_recv().unwrap();
        deck.engine.as_mut().unwrap().compatible = true;
        deck.stream.as_mut().unwrap().last_response -= TIMEOUT;
        let state = deck.snapshot();
        assert!(!state.playing && state.can_toggle && state.can_skip);
        assert!(deck.engine.is_none() && deck.error.is_some());
        assert!(job.updates.is_closed() && pending.is_closed());
        assert_eq!(deck.queue().tracks.len(), 3);
    }
}
