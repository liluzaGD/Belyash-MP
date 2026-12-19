use super::*;
use crate::{
    media::Deck,
    vk::{Client, Error},
};

pub(super) struct Native {
    client: Client,
    generation: u64,
    refreshing: bool,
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
    pub fn user_id(&self) -> i64 {
        self.client.user_id()
    }

    pub fn request<T: Send + 'static>(
        &self,
        cx: &mut Context<Player>,
        current: impl FnOnce(&Player) -> bool + 'static,
        work: impl FnOnce(Client) -> Result<T, Error> + Send + 'static,
        finish: impl FnOnce(&mut Player, Option<T>, &mut Context<Player>) + 'static,
    ) {
        let client = self.client.clone();
        let generation = self.generation;
        let task = cx.background_spawn(async move { work(client) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |p, cx| {
                if p.generation != generation || !current(p) {
                    return;
                }
                if matches!(result, Err(Error::Auth)) {
                    p.reset_session(cx);
                    p.login_error = Some(Error::Auth.message());
                    return;
                }
                let Some(native) = &mut p.native else {
                    return;
                };
                native.error = result.as_ref().err().map(|e| e.message());
                finish(p, result.ok(), cx);
                cx.notify();
            });
        })
        .detach();
    }
}

impl Player {
    pub(super) fn start_api(
        &mut self,
        client: Client,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.generation;
        let mut deck = Deck::with_modes(self.preferences.shuffle, self.preferences.repeat);
        deck.control(Control::Volume(self.preferences.volume_level()));
        deck.restore(client.user_id(), self.store.queue_path(client.user_id()));
        self.update_playback(deck.snapshot(), window, cx);
        self.native = Some(Native {
            client,
            generation,
            refreshing: false,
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
                        if !native.refreshing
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
