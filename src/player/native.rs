use super::*;
use crate::{
    media::Deck,
    vk::{Client, Error},
};
use std::time::Instant;

#[derive(Default)]
struct Renewal {
    running: bool,
    next_check: Option<Instant>,
    retry_after: Option<(Instant, Error)>,
    waiters: Vec<async_channel::Sender<Result<(), Error>>>,
    interactive: bool,
}

impl Renewal {
    fn wait(&mut self) -> async_channel::Receiver<Result<(), Error>> {
        let (tx, rx) = async_channel::bounded(1);
        if self.interactive {
            let _ = tx.try_send(Err(Error::Auth));
        } else if let Some((at, error)) = self.retry_after
            && at > Instant::now()
        {
            let _ = tx.try_send(Err(error));
        } else {
            self.waiters.push(tx);
        }
        rx
    }

    fn due(&mut self, client: &Client) -> bool {
        let now = Instant::now();
        if self.running || self.interactive || self.retry_after.is_some_and(|(at, _)| now < at) {
            return false;
        }
        if self.waiters.is_empty() {
            if self.next_check.is_some_and(|at| now < at) {
                return false;
            }
            self.next_check = Some(now + Duration::from_secs(10));
            if !client.needs_renewal() {
                return false;
            }
        }
        self.running = true;
        true
    }

    fn finish(&mut self, result: Result<(), Error>) {
        self.running = false;
        let now = Instant::now();
        self.next_check = Some(now + Duration::from_secs(30));
        self.retry_after = result
            .err()
            .map(|error| (now + Duration::from_secs(15), error));
        // A failed early refresh must not log out a user whose token still works.
        if !self.waiters.is_empty() && matches!(result, Err(Error::Auth | Error::UserToken)) {
            self.interactive = true;
        }
        for waiter in self.waiters.drain(..) {
            let _ = waiter.try_send(result);
        }
    }
}

pub(super) struct Native {
    client: Client,
    generation: u64,
    refreshing: bool,
    renewal: Renewal,
    pub deck: Deck,
    pub error: Option<&'static str>,
}

impl Drop for Native {
    fn drop(&mut self) {
        self.deck.checkpoint(true);
        self.client.close();
    }
}

impl Native {
    pub fn needs_login(&self) -> bool {
        self.renewal.interactive
    }

    pub fn user_id(&self) -> i64 {
        self.client.user_id()
    }

    pub fn request<T: Send + 'static>(
        &self,
        cx: &mut Context<Player>,
        current: impl Fn(&Player) -> bool + 'static,
        work: impl FnOnce(Client) -> Result<T, Error> + Clone + Send + 'static,
        finish: impl FnOnce(&mut Player, Option<T>, &mut Context<Player>) + 'static,
    ) {
        let client = self.client.clone();
        let generation = self.generation;
        let executor = cx.background_executor().clone();
        let first = work.clone();
        let original = client.clone();
        // Do not send another request with credentials already rejected by VK.
        let rejected = self.renewal.interactive || !self.renewal.waiters.is_empty();
        let task = cx.background_spawn(async move {
            if rejected {
                Err(Error::Auth)
            } else {
                first(client)
            }
        });
        cx.spawn(async move |entity, cx| {
            let mut result = task.await;
            // Only a definitive auth failure can be replayed. A network error
            // may have happened after a write was already accepted by VK.
            if matches!(result, Err(Error::Auth)) {
                let Ok(Some(wait)) = entity.update(cx, |p, _| {
                    if p.generation != generation || !current(p) {
                        return None;
                    }
                    let n = p.native.as_mut()?;
                    Some(n.client.same_session(&original).then(|| n.renewal.wait()))
                }) else {
                    return;
                };
                let renewed = match wait {
                    Some(rx) => match rx.recv().await {
                        Ok(status) => status,
                        Err(_) => return, // logged out
                    },
                    None => Ok(()), // a newer session already replaced this one
                };
                result = match renewed {
                    Ok(()) => {
                        let Ok(Some(client)) = entity.update(cx, |p, _| {
                            if p.generation != generation || !current(p) {
                                return None;
                            }
                            Some(p.native.as_ref()?.client.clone())
                        }) else {
                            return;
                        };
                        executor.spawn(async move { work(client) }).await
                    }
                    Err(error) => Err(error),
                };
            }
            let _ = entity.update(cx, |p, cx| {
                if p.generation != generation || !current(p) {
                    return;
                }
                let Some(native) = &mut p.native else {
                    return;
                };
                if matches!(result, Err(Error::Auth | Error::UserToken)) {
                    native.renewal.interactive = true;
                }
                native.error = result.as_ref().err().map(|e| e.message());
                finish(p, result.ok(), cx);
                cx.notify();
            });
        })
        .detach();
    }
}

impl Player {
    pub(super) fn finish_renewal(
        &mut self,
        result: Result<Client, Error>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = result.and_then(|mut client| {
            if self
                .native
                .as_ref()
                .is_some_and(|n| n.user_id() != client.user_id())
            {
                return Err(Error::Auth);
            }
            client.remember(self.store.clone())?;
            Ok(client)
        });
        if let Some(native) = self.native.as_mut() {
            let status = result.map(|client| {
                native.client.close();
                native.client = client;
            });
            native.renewal.finish(status);
        } else {
            match result {
                Ok(client) => self.start_api(client, window, cx),
                Err(error) => {
                    self.access = Access::Guest;
                    self.login_error = Some(error.message());
                }
            }
        }
        cx.notify();
    }

    pub(super) fn start_api(
        &mut self,
        client: Client,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.generation;
        let mut deck = Deck::with_modes(self.preferences.shuffle, self.preferences.repeat);
        deck.versions.enabled = self.preferences.prefer_explicit;
        deck.control(Control::Volume(self.preferences.volume_level()));
        deck.restore(client.user_id(), self.store.queue_path(client.user_id()));
        self.update_playback(deck.snapshot(), window, cx);
        self.native = Some(Native {
            client,
            generation,
            refreshing: false,
            renewal: Renewal::default(),
            deck,
            error: None,
        });
        self.access = Access::Active;
        self.act(Action::Show(Page::Library), window, cx);
        let timer = cx.background_executor().clone();
        cx.spawn_in(window, async move |entity, cx| {
            let mut delay = Duration::from_millis(250);
            loop {
                timer.timer(delay).await;
                if !entity
                    .update_in(cx, |p, window, cx| {
                        let Some(native) = &mut p.native else {
                            return false;
                        };
                        if p.generation != generation {
                            return false;
                        }
                        let previous = native.deck.error;
                        let snapshot = native.deck.snapshot();
                        // Leave the pending stream refresh on the deck until a
                        // usable session is available. refresh_ids consumes it.
                        if !native.refreshing
                            && !native.renewal.running
                            && !native.renewal.interactive
                            && native.renewal.waiters.is_empty()
                            && let Some(ids) = native.deck.refresh_ids()
                        {
                            native.refreshing = true;
                            let requested = ids.clone();
                            native.request(
                                cx,
                                |_| true,
                                move |client| client.queue_tracks(&requested),
                                move |p, result, _| {
                                    if let Some(native) = &mut p.native {
                                        native.refreshing = false;
                                        native.deck.finish_refresh(
                                            &ids,
                                            result.as_deref().unwrap_or_default(),
                                        );
                                    }
                                },
                            );
                        }
                        if previous != native.deck.error {
                            cx.notify();
                        }
                        if native.renewal.due(&native.client) {
                            let user = native.user_id();
                            p.renew_session(user, window, cx);
                        }
                        p.update_playback(snapshot, window, cx);
                        delay = p.lyrics.poll_delay(&p.playback);
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
#[test]
fn renewal_starts_before_expiry_and_stops_on_an_explicit_login_challenge() {
    use crate::{
        auth::Session,
        vk::tests::{TOKEN, empty_fixture},
    };
    use serde_json::json;
    let (store, requests) = empty_fixture(vec![
        json!({"response":{"id":42}}),
        json!({"response":{"count":0,"items":[]}}),
    ]);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let candidate = Session::web(TOKEN, Some(now + 95)).unwrap();
    let client = Client::renew(candidate, 42, &store).unwrap();
    let mut renewal = Renewal::default();
    assert!(renewal.due(&client));
    assert!(!renewal.due(&client));
    let pending = renewal.wait();
    renewal.finish(Err(Error::Auth));
    assert_eq!(pending.try_recv().unwrap(), Err(Error::Auth));
    assert!(renewal.interactive);
    assert!(!renewal.due(&client));
    assert!(!store.exists());
    assert_eq!(requests.join().unwrap().len(), 2);
}

#[cfg(test)]
#[test]
fn renewed_client_is_shared_and_network_failures_do_not_require_login() {
    let (api, requests) = crate::vk::tests::server(vec![]);
    let mut renewal = Renewal::default();
    assert!(!renewal.due(&api));
    let a = renewal.wait();
    assert!(renewal.due(&api));
    let b = renewal.wait();
    assert!(!renewal.due(&api));
    renewal.finish(Ok(()));
    assert_eq!(a.try_recv().unwrap(), Ok(()));
    assert_eq!(b.try_recv().unwrap(), Ok(()));
    let c = renewal.wait();
    assert!(renewal.due(&api));
    renewal.finish(Err(Error::Network));
    assert_eq!(c.try_recv().unwrap(), Err(Error::Network));
    assert!(!renewal.interactive);
    assert!(!renewal.due(&api));
    assert_eq!(renewal.wait().try_recv().unwrap(), Err(Error::Network));
    assert!(requests.join().unwrap().is_empty());
}

#[cfg(test)]
#[test]
#[ignore = "uses a hidden GPUI player and an isolated VK fixture to renew twice"]
fn expired_session_renews_on_start_and_during_playback() {
    use crate::{
        auth::Session,
        vk::tests::{TOKEN, empty_fixture},
    };
    use serde_json::json;
    let profile = json!({"response":{"id":42}});
    let audio = json!({"response":{"count":0,"items":[]}});
    let (store, requests) = empty_fixture(vec![
        profile.clone(),
        audio.clone(),                     // restore a previously bound expired session
        json!({"error":{"error_code":5}}), // first library request after sign-in
        profile,
        audio, // renew in place
        json!({"response":{"count":1,"items":[{"owner_id":42,"id":67,"title":"Track","artist":"Artist","duration":120,"url":"https://vkuseraudio.net/test"}]}}),
    ]);
    let mut expired = Session::web(TOKEN, Some(1)).unwrap();
    expired.bind_user(42).unwrap();
    store.save(&expired).unwrap();
    let path = store.queue_path(42).unwrap();
    std::fs::write(
        &path,
        json!({
            "user":42,"title":"Preserved","shuffled":false,"partial":false,
            "order":[0],"initial":{"revision":1,"cursor":0,"seconds":37.0},
            "rows":[{"id":"42_67","title":"Track","artist":"Artist","credits":[],"duration":120.0}]
        })
        .to_string(),
    )
    .unwrap();
    let cleanup = store.clone();
    let success = Rc::new(Cell::new(false));
    let passed = success.clone();
    application().run(move |cx| {
        let opening = cx.open_window(
            WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            },
            move |w, cx| cx.new(|cx| Player::with_store(w, cx, store)),
        );
        let timer = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            let handle = opening.await.unwrap();
            let mut initial = None;
            for attempt in 0..100 {
                timer.timer(Duration::from_millis(40)).await;
                let done = handle
                    .update(cx, |p, _, _| {
                        let Some(n) = &p.native else {
                            if let Some(message) = p.login_error {
                                eprintln!("Unexpected login error: {message}");
                            }
                            return p.access == Access::Guest;
                        };
                        if attempt == 99 || n.needs_login() {
                            eprintln!(
                                "Renewing={}, waiting={}, API error={:?}, library size={}",
                                n.renewal.running,
                                n.renewal.waiters.len(),
                                n.error,
                                p.catalog.tracks.len()
                            );
                        }
                        let generation = *initial.get_or_insert(p.generation);
                        if n.needs_login() {
                            return true;
                        }
                        if p.catalog.tracks.is_empty() {
                            return false;
                        }
                        passed.set(
                            p.access == Access::Active
                                && generation == p.generation
                                && n.user_id() == 42
                                && p.login_view.is_none()
                                && p.page == Page::Library
                                && p.playback.position == 37.
                                && n.deck.queue().title == "Preserved"
                                && n.error.is_none()
                                && p.catalog.tracks[0].track.id == "42_67",
                        );
                        true
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        })
        .detach();
    });
    let saved = cleanup.load().unwrap().unwrap();
    cleanup.clear().unwrap();
    let _ = std::fs::remove_file(path.with_extension("position.json"));
    let _ = std::fs::remove_file(path);
    assert!(success.get());
    assert_eq!(saved.user_id(), Some(42));
    assert!(saved.token().is_ok());
    let calls = requests.join().unwrap();
    assert_eq!(calls.len(), 6);
    assert_eq!(calls[2], calls[5]);
    assert_eq!(calls[3].0, "account.getProfileInfo");
}

#[cfg(test)]
#[test]
#[ignore = "opens a hidden GPUI window with an isolated session and loopback VK fixture"]
fn automatic_login_library_and_logout() {
    use serde_json::json;
    let (store, requests) = crate::vk::tests::saved_fixture(vec![
        json!({"response":{"id":42}}),
        json!({"response":{"count":0,"items":[]}}),
        json!({"response":{"count":1,"items":[{"owner_id":42,"id":67,"title":"Test","artist":"Artist","duration":120,"url":"https://vkuseraudio.net/test"}]}}),
    ]);
    let path = store.queue_path(42).unwrap();
    let queue = json!({
        "user":42, "title":"Saved", "shuffled":false, "partial":false,
        "order":[0], "initial":{"revision":1,"cursor":0,"seconds":26.0},
        "rows":[{"id":"42_67","title":"Test","artist":"Artist","credits":[],"duration":120.0}]
    });
    std::fs::write(&path, queue.to_string()).unwrap();
    let dir = std::env::temp_dir().join(format!("belyash-test-profile-{:016x}", fastrand::u64(..)));
    std::fs::create_dir_all(&dir).unwrap();
    let cleanup_store = store.clone();
    let cleanup_dir = dir.clone();
    let success = Rc::new(Cell::new(false));
    let passed = success.clone();
    application().run(move |cx| {
        let opening = cx.open_window(
            WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let mut player = Player::with_store(window, cx, store);
                    player.profile = Some(dir);
                    player
                })
            },
        );
        let timer = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            let handle = opening.await.unwrap();
            let mut logout_started = false;
            for _ in 0..100 {
                timer.timer(Duration::from_millis(100)).await;
                let Ok(done) = handle.update(cx, |p, w, cx| {
                    if !logout_started {
                        let ready = p.access == Access::Active
                            && p.native.as_ref().is_some_and(|n| n.user_id() == 42)
                            && p.page == Page::Library
                            && p.catalog
                                .tracks
                                .first()
                                .is_some_and(|r| r.track.id == "42_67");
                        if !ready {
                            return false;
                        }
                        p.act(Action::ToggleQueue, w, cx);
                        assert!(p.page == Page::NowPlaying && p.queue.is_some());
                        p.act(Action::ToggleQueue, w, cx);
                        assert!(p.page == Page::Library && p.queue.is_none());
                        p.act(Action::Show(Page::Search), w, cx);
                        p.act(Action::ToggleQueue, w, cx);
                        p.act(Action::ToggleQueue, w, cx);
                        assert!(p.page == Page::Search);
                        assert!(p.search.input.read(cx).focus.is_focused(w));
                        assert_eq!(p.playback.position, 26.);
                        assert!(p.playback.can_seek && !p.playback.playing);
                        assert_eq!(p.native.as_ref().unwrap().deck.queue().title, "Saved");
                        let bar = Bounds::new(gpui::point(px(10.), px(0.)), size(px(400.), px(4.)));
                        p.slider_drag = Some(SliderDrag::Seek(bar, 0.));
                        p.drag_slider(px(210.), cx);
                        assert!(matches!(p.slider_drag, Some(SliderDrag::Seek(_, 0.5))));
                        assert_eq!(p.native.as_mut().unwrap().deck.snapshot().position, 26.);
                        p.release_slider(px(310.), cx);
                        assert_eq!(p.native.as_mut().unwrap().deck.snapshot().position, 90.);
                        p.act(Action::Show(Page::Settings), w, cx);
                        p.act(Action::Preference(Preference::AskLogout), w, cx);
                        p.act(Action::Preference(Preference::Logout), w, cx);
                        logout_started = true;
                        return false;
                    }
                    p.access == Access::Guest
                        && p.native.is_none()
                        && !p.store.exists()
                        && p.catalog.tracks.is_empty()
                }) else {
                    break;
                };
                if done {
                    passed.set(true);
                    break;
                }
            }
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        })
        .detach();
    });
    for _ in 0..50 {
        if std::fs::remove_dir_all(&cleanup_dir).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    cleanup_store.clear().unwrap();
    let progress = path.with_extension("position.json");
    let mut deck = Deck::default();
    deck.restore(42, Some(path.clone()));
    assert_eq!(deck.snapshot().position, 90.);
    drop(deck);
    std::fs::remove_file(progress).unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(success.get());
    let requests = requests.join().unwrap();
    assert_eq!(requests[0].0, "account.getProfileInfo");
    assert_eq!(requests[2].0, "audio.get");
}
