//! Only queue metadata goes to disk. VK stream URLs, access keys and images stay in memory.
use super::{Deck, SearchTrack};
use crate::playback::QueueTrack;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
struct Bookmark {
    revision: u64,
    cursor: usize,
    seconds: f64,
}

#[derive(Serialize, Deserialize)]
struct SavedQueue {
    user: i64,
    title: String,
    partial: bool,
    shuffled: bool,
    rows: Vec<QueueTrack>,
    order: Vec<usize>,
    initial: Bookmark,
}

impl SavedQueue {
    fn valid(&self, user: i64) -> bool {
        let n = self.rows.len();
        if self.user != user
            || n == 0
            || n > 100_000
            || self.order.len() != n
            || self.initial.cursor >= n
            || self.rows.iter().any(|r| {
                crate::vk::split_id(&r.id).is_err() || !r.duration.is_finite() || r.duration < 0.
            })
        {
            return false;
        }
        let mut seen = vec![false; n];
        self.order.iter().enumerate().all(|(i, &index)| {
            index < n && (self.shuffled || i == index) && !std::mem::replace(&mut seen[index], true)
        })
    }
}

fn read<T: DeserializeOwned>(path: &Path, max: u64) -> Option<T> {
    if fs::metadata(path).ok()?.len() > max {
        return None;
    }
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let tmp = path.with_extension(format!("{:016x}.tmp", fastrand::u64(..)));
    let data = serde_json::to_vec(value)?;
    let result = fs::write(&tmp, data).and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

enum Save {
    Queue(SavedQueue),
    Position(Bookmark),
}

// Keep full-queue serialization and disk writes off the GPUI thread. A single
// writer keeps rapid track changes in order and drains before the user switches.
pub(super) struct History {
    user: i64,
    sender: Option<mpsc::Sender<Save>>,
    worker: Option<thread::JoinHandle<()>>,
    last: Option<Bookmark>,
    recorded: Instant,
}

impl Drop for History {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Deck {
    pub fn restore(&mut self, user: i64, path: Option<PathBuf>) {
        let Some(path) = path else { return };
        let progress = path.with_extension("position.json");
        let saved = read::<SavedQueue>(&path, 64 * 1024 * 1024).filter(|q| q.valid(user));
        let mut last = None;
        let mut reorder = false;
        if let Some(queue) = saved {
            // A crash between the two file replacements must not pair a new
            // list with the previous list's cursor.
            let mark = read::<Bookmark>(&progress, 1024)
                .filter(|m| m.revision == queue.initial.revision && m.cursor < queue.rows.len())
                .unwrap_or(queue.initial);
            self.rows = queue
                .rows
                .into_iter()
                .map(|track| SearchTrack {
                    track,
                    ..Default::default()
                })
                .collect();
            self.order = queue.order;
            self.title = queue.title;
            self.partial = queue.partial;
            self.cursor = mark.cursor;
            self.position = mark
                .seconds
                .clamp(0., self.rows[self.order[self.cursor]].track.duration);
            self.refresh_needed = true;
            reorder = queue.shuffled != self.shuffled;
            last = Some(mark);
        }
        let (sender, receiver) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("queue-save".into())
            .spawn(move || {
                for message in receiver {
                    let result = match message {
                        Save::Queue(queue) => write(&path, &queue),
                        Save::Position(mark) => write(&progress, &mark),
                    };
                    if result.is_err() {
                        break;
                    }
                }
            })
            .ok();
        self.history = Some(History {
            user,
            sender: Some(sender),
            worker,
            last,
            recorded: Instant::now(),
        });
        if reorder {
            self.reorder();
            self.save_queue();
        }
    }

    pub(super) fn save_queue(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        let Some(history) = &mut self.history else {
            return;
        };
        let initial = Bookmark {
            revision: fastrand::u64(..),
            cursor: self.cursor,
            seconds: self.position,
        };
        let queue = SavedQueue {
            user: history.user,
            title: self.title.clone(),
            partial: self.partial,
            shuffled: self.shuffled,
            rows: self.rows.iter().map(|r| r.track.clone()).collect(),
            order: self.order.clone(),
            initial,
        };
        history.store(initial, Save::Queue(queue), &mut self.error);
    }

    pub fn checkpoint(&mut self, force: bool) {
        let Some(history) = &mut self.history else {
            return;
        };
        let Some(last) = history.last else { return };
        let mark = Bookmark {
            cursor: self.cursor,
            seconds: self.position,
            ..last
        };
        if mark == last
            || (!force
                && mark.cursor == last.cursor
                && history.recorded.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        history.store(mark, Save::Position(mark), &mut self.error);
    }
}

impl History {
    fn store(&mut self, mark: Bookmark, message: Save, error: &mut Option<&'static str>) {
        if self
            .sender
            .as_ref()
            .is_some_and(|tx| tx.send(message).is_ok())
        {
            self.last = Some(mark);
            self.recorded = Instant::now();
        } else {
            *error = Some("Не удалось сохранить очередь. Проверь доступ к папке приложения.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        playback::{Control, Repeat},
        vk,
    };
    use serde_json::json;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            Self(
                std::env::temp_dir().join(format!("belyash-queue-{:016x}.json", fastrand::u64(..))),
            )
        }

        fn open(&self, user: i64, shuffle: bool) -> Deck {
            let mut deck = Deck::with_modes(shuffle, Repeat::Queue);
            deck.restore(user, Some(self.0.clone()));
            deck
        }

        fn seed(&self) {
            let mut deck = self.open(42, true);
            deck.title = "Подборка".into();
            deck.partial = true;
            deck.order = vec![2, 0, 1];
            deck.rows = (1..=3)
                .map(|id| SearchTrack {
                    track: QueueTrack {
                        id: format!("-10_{id}"),
                        title: format!("Трек {id}"),
                        duration: 200.,
                        ..Default::default()
                    },
                    cover: Some("https://cdn.invalid/private".into()),
                    ..Default::default()
                })
                .collect();
            deck.save_queue();
            assert!(deck.select(1, "-10_1"));
            deck.control(Control::Seek(0.325));
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
            let _ = fs::remove_file(self.0.with_extension("position.json"));
        }
    }

    #[test]
    fn paused_restore_preserves_queue_cursor_and_the_original_order() {
        let file = Fixture::new();
        file.seed();
        let mut deck = file.open(42, true);
        let state = deck.snapshot();
        assert_eq!(state.position, 65.);
        assert!(state.can_seek && !state.playing && state.can_skip);
        assert_eq!(state.track.unwrap().title, "Трек 1");
        assert!(deck.queue().partial);
        assert_eq!(deck.queue().title, "Подборка");
        assert_eq!(deck.order, [2, 0, 1]);
        assert_eq!(deck.next(false), Some(2));
        deck.control(Control::Seek(0.875));
        assert_eq!(deck.snapshot().position, 175.);
        deck.control(Control::Shuffle);
        assert_eq!(deck.order, [0, 1, 2]);
        assert_eq!(deck.cursor, 0);
        drop(deck);
        let mut deck = file.open(42, false);
        assert_eq!(deck.snapshot().position, 175.);
        deck.control(Control::Next);
        let next = deck.snapshot();
        assert_eq!(next.track.unwrap().title, "Трек 2");
        assert_eq!(next.position, 0.);
        deck.control(Control::Previous);
        assert_eq!(deck.current().unwrap().track.id, "-10_1");
    }

    #[test]
    fn rejects_other_accounts_damaged_order_and_stale_progress() {
        let file = Fixture::new();
        file.seed();
        assert!(file.open(43, true).current().is_none());
        let mut queue = read::<SavedQueue>(&file.0, 65536).unwrap();
        queue.initial.revision ^= 1;
        write(&file.0, &queue).unwrap();
        let mut deck = file.open(42, true);
        assert_eq!(deck.cursor, 0);
        assert_eq!(deck.snapshot().position, 0.);
        drop(deck);
        for order in [vec![0, 0, 1], vec![0, 1, 3], vec![]] {
            queue.order = order;
            write(&file.0, &queue).unwrap();
            assert!(file.open(42, true).current().is_none());
        }
        fs::write(&file.0, b"{").unwrap();
        assert!(file.open(42, true).current().is_none());
    }

    #[test]
    fn refresh_by_id_retries_after_failure_does_not_autoplay_or_store_urls() {
        let file = Fixture::new();
        file.seed();
        let mut deck = file.open(42, true);
        let ids = deck.refresh_ids().unwrap();
        assert_eq!(ids, ["-10_1", "-10_2", "-10_3"]);
        deck.control(Control::Toggle);
        deck.finish_refresh(&ids, &[]);
        assert!(deck.error.is_some() && !deck.snapshot().playing);
        assert!(deck.refresh_ids().is_none());
        deck.control(Control::Toggle);
        assert_eq!(deck.refresh_ids().unwrap(), ids);
        deck.control(Control::Toggle); // Cancel while the request is in flight.
        let (client, requests) = vk::tests::server(vec![json!({"response": {"items": [
            {"owner_id":-10,"id":2,"title":"Second","duration":200,"url":"https://vkuseraudio.net/other"},
            {"owner_id":-10,"id":1,"title":"First","duration":200,"url":"https://vkuseraudio.net/private","access_key":"secret"}
        ]}})]);
        let rows = client.queue_tracks(&ids).unwrap();
        let request = &requests.join().unwrap()[0];
        assert_eq!(request.0, "audio.getById");
        assert_eq!(request.1["audios"], "-10_1,-10_2,-10_3");
        deck.finish_refresh(&ids, &rows);
        assert_eq!(deck.current().unwrap().track.title, "First");
        assert!(deck.current().unwrap().source.is_some());
        assert_eq!(deck.order, [2, 0, 1]);
        assert_eq!(deck.snapshot().position, 65.);
        assert!(deck.stream.is_none() && !deck.snapshot().playing);
        deck.save_queue();
        drop(deck);
        let json = fs::read_to_string(&file.0).unwrap();
        for forbidden in [
            "https:",
            "secret",
            "private",
            "access_key",
            "stream",
            "cover",
        ] {
            assert!(!json.contains(forbidden));
        }
    }
}
