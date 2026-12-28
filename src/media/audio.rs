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
const OPENED: u8 = 3;
const TICKS: f64 = 10_000_000.0;
const TIMEOUT: Duration = Duration::from_secs(20);

pub(super) struct Engine {
    jobs: Sender<Job>,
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
    pub fn spawn() -> std::io::Result<Self> {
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
                    if !job.updates.is_closed() && job.run().is_err() {
                        job.event.store(FAILED, Ordering::Release);
                    }
                }
                unsafe { RoUninitialize() };
            })?;
        Ok(Self { jobs })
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
        if closed && event != ENDED {
            FAILED
        } else {
            event
        }
    }

    pub fn position(&self) -> Option<f64> {
        // A report produced just before a seek must not move the thumb back.
        self.timeline
            .filter(|t| t.seeks == self.seeks)
            .map(|t| t.position)
    }

    pub fn timed_out(&self) -> bool {
        self.last_response.elapsed() >= TIMEOUT
    }
}

impl Job {
    fn run(&self) -> windows_core::Result<()> {
        let output = Output::open(self)?;
        let mut started = false;
        let mut seeks = 0;
        let mut seek = None;
        let mut next = None;
        loop {
            // Coalesce slider motion during slow Windows calls. Apply any mute
            // or seek received while opening before the first sample plays.
            let mut toggle = false;
            let mut volume = None;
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
            let event = self.event.load(Ordering::Acquire);
            if self.updates.is_closed() || matches!(event, ENDED | FAILED) {
                return Ok(());
            }
            if let Some(level) = volume {
                output.player.SetVolume(level)?;
            }
            let mut delay = Duration::from_millis(40);
            if event == OPENED {
                let session = output.player.PlaybackSession()?;
                let duration = session.NaturalDuration()?.Duration;
                let can_seek = duration > 0 && session.CanSeek()?;
                if can_seek {
                    let ticks = seek
                        .take()
                        .map(|fraction| (duration as f64 * fraction) as i64)
                        .or_else(|| {
                            (!started && self.seconds > 0.)
                                .then(|| ((self.seconds * TICKS) as i64).min(duration - 1))
                        });
                    if let Some(ticks) = ticks {
                        session.SetPosition(TimeSpan { Duration: ticks })?;
                    }
                }
                if self.updates.is_closed() {
                    return Ok(());
                }
                if !started {
                    output.player.Play()?;
                    started = true;
                } else if toggle {
                    if session.PlaybackState()? == MediaPlaybackState::Playing {
                        output.player.Pause()?;
                    } else {
                        output.player.Play()?;
                    }
                }
                let state = session.PlaybackState()?;
                if state == MediaPlaybackState::Paused {
                    delay = Duration::from_millis(200);
                }
                let timeline = Timeline {
                    playing: state == MediaPlaybackState::Playing,
                    position: session.Position()?.Duration as f64 / TICKS,
                    duration: duration as f64 / TICKS,
                    can_seek,
                    seeks,
                };
                if self.updates.force_send(timeline).is_err() {
                    return Ok(());
                }
            }
            match self.commands.recv_timeout(delay) {
                Ok(command) => next = Some(command),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

struct Output {
    player: MediaPlayer,
}

impl Output {
    fn open(job: &Job) -> windows_core::Result<Self> {
        let uri = Uri::CreateUri(&HSTRING::from(job.url.as_str()))?;
        let source = MediaSource::CreateFromUri(&uri)?;
        let stream = Self {
            player: MediaPlayer::new()?,
        };
        stream.player.SetVolume(job.volume)?;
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
        let opened = job.event.clone();
        stream
            .player
            .MediaOpened(&TypedEventHandler::new(move |_, _| {
                let _ = opened.compare_exchange(0, OPENED, Ordering::AcqRel, Ordering::Acquire);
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

impl Drop for Output {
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
            engine: Some(Engine { jobs }),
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
    fn stalled_windows_call_releases_the_queue_for_retry() {
        let (mut deck, pending) = stalled();
        let job = pending.try_recv().unwrap();
        deck.stream.as_mut().unwrap().last_response -= TIMEOUT;
        let state = deck.snapshot();
        assert!(!state.playing && state.can_toggle && state.can_skip);
        assert!(deck.engine.is_none() && deck.error.is_some());
        assert!(job.updates.is_closed() && pending.is_closed());
        assert_eq!(deck.queue().tracks.len(), 3);
    }
}
