use super::*;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
};

pub(crate) const TOKEN: &str = "vk1.synthetic-test-value-never-sent-to-vk";

pub(crate) type Requests = thread::JoinHandle<Vec<(String, HashMap<String, String>)>>;

// Exercise the real HTTP transport, including form encoding. Only test builds can override the host.
pub(crate) fn server(replies: Vec<Value>) -> (Client, Requests) {
    let (endpoint, handle) = form_server(replies);
    let mut client = Client::new(TOKEN).unwrap();
    client.endpoint = Some(format!("{endpoint}/method/"));
    client.user = 42;
    (client, handle)
}

pub(crate) fn form_server(replies: Vec<Value>) -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let mut requests = Vec::new();
        for reply in replies {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("POST /method/") && !line.contains('?'));
            let method = line
                .split_whitespace()
                .nth(1)
                .unwrap()
                .trim_start_matches("/method/")
                .to_owned();
            let mut len = 0;
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(size) = line.to_lowercase().strip_prefix("content-length:") {
                    len = size.trim().parse().unwrap();
                }
            }
            let mut bytes = vec![0; len];
            reader.read_exact(&mut bytes).unwrap();
            let form: HashMap<_, _> = url::form_urlencoded::parse(&bytes).into_owned().collect();
            assert_eq!(form["v"], VERSION);
            assert_eq!(form["access_token"], TOKEN);
            for key in ["app_id", "client_id", "client_secret", "service_token"] {
                assert!(!form.contains_key(key));
            }
            requests.push((method, form));
            let body = reply.to_string();
            write!(socket, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        }
        requests
    });
    (endpoint, handle)
}

pub(crate) fn empty_fixture(replies: Vec<Value>) -> (Store, Requests) {
    let (api, requests) = server(replies);
    let path = std::env::temp_dir().join(format!("belyash-session-{:016x}.bin", fastrand::u64(..)));
    let mut store = Store::at(path);
    store.fixture = api.endpoint;
    (store, requests)
}

pub(crate) fn saved_fixture(replies: Vec<Value>) -> (Store, Requests) {
    let (store, requests) = empty_fixture(replies);
    store.save(&Session::web(TOKEN, None).unwrap()).unwrap();
    (store, requests)
}

#[test]
fn uses_the_official_web_api() {
    assert_eq!(API, "https://web.api.vk.com/method/");
    assert_eq!(VERSION, "5.293");
}

#[test]
fn only_a_personal_account_can_load_audio() {
    for reply in [
        json!({"response":{"id":-5}}),
        json!({"response":{"id":44, "is_service_account":true}}),
        json!({"response":{}}),
        json!({"error":{"error_code":27}}),
        json!({"error":{"error_code":28}}),
    ] {
        let (api, requests) = server(vec![reply]);
        assert!(matches!(api.check_access(), Err(Error::UserToken)));
        let calls = requests.join().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "account.getProfileInfo");
        assert_eq!(calls[0].1.len(), 2);
    }
}

#[test]
fn personal_token_is_bound_to_the_verified_account() {
    let (api, requests) = server(vec![
        json!({"response":{"id":76}}),
        json!({"response":{"count":0,"items":[]}}),
        json!({"response":{"id":77}}),
    ]);
    let path = std::env::temp_dir().join(format!("belyash-account-{:016x}.bin", fastrand::u64(..)));
    let mut store = Store::at(path);
    store.fixture = api.endpoint.clone();
    let mut client = api.check_access().unwrap();
    assert_eq!(client.user_id(), 76);
    client.remember(store.clone()).unwrap();
    assert!(!store.load().unwrap().unwrap().matches_user(77));
    assert!(matches!(Client::restore(store.clone()), Err(Error::Auth)));
    store.clear().unwrap();
    let calls = requests.join().unwrap();
    assert_eq!(calls[1].0, "audio.get");
    assert_eq!(calls[1].1["owner_id"], "76");
    assert_eq!(calls.len(), 3);
}

#[test]
fn auto_login_checks_the_saved_user_and_audio_rights_and_handles_expiration() {
    let (store, requests) = saved_fixture(vec![
        json!({"response":{"id":42}}),
        json!({"response":{"count":0, "items":[]}}),
        json!({"error":{"error_code":5}}),
    ]);
    let mut api = Client::restore(store.clone()).unwrap().unwrap();
    assert_eq!(api.user, 42);
    api.remember(store.clone()).unwrap();
    assert!(!store.load().unwrap().unwrap().matches_user(99));
    assert!(matches!(Client::restore(store.clone()), Err(Error::Auth)));
    store.clear().unwrap();
    assert!(Client::restore(store).unwrap().is_none());
    assert_eq!(requests.join().unwrap().len(), 3);
}

#[test]
fn login_checks_audio_rights_and_handles_expired_tokens() {
    let (api, requests) = server(vec![
        json!({"response":{"id":99}}),
        json!({"error":{"error_code":15, "error_msg":"private data"}}),
    ]);
    assert!(matches!(api.check_access(), Err(Error::Access)));
    let requests = requests.join().unwrap();
    assert_eq!(requests[0].0, "account.getProfileInfo");
    assert_eq!(requests[1].0, "audio.get");
    assert_eq!(requests[1].1["owner_id"], "99");
    assert_eq!(decode(br#"{"error":{"error_code":5}}"#), Err(Error::Auth));
    assert_eq!(decode(br#"{"error":{"error_code":6}}"#), Err(Error::Busy));
    assert_eq!(decode(br#"{"response":null}"#), Err(Error::Invalid));
    assert_eq!(decode(b"<!doctype html>"), Err(Error::Invalid));
    assert!(Client::new("not a token").is_err());
    assert!(Client::new("https://example.org/#access_token=x").is_err());
}

#[test]
fn renewal_requires_the_same_user_and_audio_access_before_replacing_storage() {
    for (profile, expected) in [(99, Error::Auth), (42, Error::Access)] {
        let mut replies = vec![json!({"response":{"id":profile}})];
        if profile == 42 {
            replies.push(json!({"error":{"error_code":15}}));
        }
        let (store, requests) = empty_fixture(replies);
        let mut initial = Session::web(TOKEN, Some(1)).unwrap();
        initial.bind_user(42).unwrap();
        store.save(&initial).unwrap();
        let result = Client::renew(Session::web(TOKEN, None).unwrap(), 42, &store);
        assert_eq!(result.err(), Some(expected));
        let saved = store.load().unwrap().unwrap();
        assert_eq!(saved.user_id(), Some(42));
        assert!(saved.token().is_err());
        store.clear().unwrap();
        assert_eq!(
            requests.join().unwrap().len(),
            if profile == 42 { 2 } else { 1 }
        );
    }
}

#[test]
fn session_close_cancels_subsequent_requests_in_background_jobs() {
    let api = Client::new(TOKEN).unwrap();
    let worker = api.clone();
    api.close();
    assert!(matches!(
        worker.search("song", "tracks", 0),
        Err(Error::Auth)
    ));
}

#[test]
fn track_search_paginates_and_maps_the_api_shape() {
    let (api, requests) = server(vec![json!({"response":{"count":112, "items":[{
        "owner_id":-2, "id":4, "title":"Песня", "artist":"А", "duration":167,
        "url":"https://psv4.vkuseraudio.net/a/master.m3u8?extra=abc",
        "album":{"thumb":{"photo_300":"https://x.userapi.com/cover.jpg"}},
        "main_artists":[{"id":"abc","name":"А"}],"featured_artists":[{"id":33,"name":"Б"}]
    }]}})]);
    let page = api.search("А & Б + 1", "tracks", 1).unwrap();
    let (name, form) = requests.join().unwrap().pop().unwrap();
    assert_eq!(name, "audio.search");
    assert_eq!(form["q"], "А & Б + 1");
    assert_eq!(form["offset"], "50");
    assert!(page.more);
    let row = &page.tracks[0];
    assert_eq!(row.track.id, "-2_4");
    assert_eq!(row.track.credits[1].id, "33");
    assert_eq!(
        row.cover.as_deref(),
        Some("https://x.userapi.com/cover.jpg")
    );
    assert_eq!(row.save, Some(SaveState::Ready));
    assert!(row.source.as_ref().unwrap().stream.is_some());
}

#[test]
fn library_deduplicates_and_stops_on_repeated_page() {
    let page = json!({"response":{"count":4,"items":[{"owner_id":42,"id":2,"title":"Track"}]}});
    let (api, requests) = server(vec![page.clone(), page]);
    let result = api.library("mine", &SearchTrack::default()).unwrap();
    assert_eq!(result.tracks.len(), 1);
    assert_eq!(result.tracks[0].save, Some(SaveState::Saved));
    assert!(result.partial);
    assert_eq!(requests.join().unwrap()[1].1["offset"], "1");
}

#[test]
fn playlist_paging_and_opening_use_the_original_and_its_access_key() {
    let (api, requests) = server(vec![
        json!({"response":{"count":2,"next_from":"cursor","items":[{"id":5,"owner_id":42,
            "original":{"owner_id":-11,"playlist_id":13,"access_key":"example"}}]}}),
        json!({"response":{"count":2,"items":[{"id":9,"owner_id":42}]}}),
        json!({"response":{"count":0,"items":[]}}),
        json!({"response":1}),
    ]);
    let mut page = api.library("lists", &SearchTrack::default()).unwrap();
    assert_eq!(page.tracks.len(), 2);
    let row = page.tracks.remove(0);
    assert!(!row.editable);
    api.library("album", &row).unwrap();
    api.edit(row, "discard").unwrap();
    let requests = requests.join().unwrap();
    assert_eq!(requests[0].0, "audio.getPlaylists");
    assert_eq!(requests[1].1["start_from"], "cursor");
    assert!(!requests[1].1.contains_key("offset"));
    assert_eq!(requests[2].1["owner_id"], "-11");
    assert_eq!(requests[2].1["playlist_id"], "13");
    assert_eq!(requests[2].1["access_key"], "example");
    assert_eq!(requests[3].0, "audio.deletePlaylist");
    assert_eq!(requests[3].1["owner_id"], "42");
    assert_eq!(requests[3].1["playlist_id"], "5");
}

#[test]
fn edits_require_confirmation_and_use_the_viewers_copy() {
    let (api, requests) = server(vec![
        json!({"response":{"items":[{"new_audio_id":33, "new_owner_id":42}]}}),
        json!({"response":{"audio_ids":["42_33"]}}),
        json!({"response":{"owner_id":42, "id":33}}),
    ]);
    let mut row = song(&json!({"owner_id":-7,"id":2}), 42).unwrap();
    for op in ["add", "remove", "restore"] {
        let change = api.edit(row.clone(), op).unwrap();
        row.library_id = change.library_id;
        row.save = change.save;
        assert_eq!(row.library_id.as_deref(), Some("42_33"));
    }
    let requests = requests.join().unwrap();
    assert_eq!(requests[0].1["owner_id"], "-7");
    assert_eq!(requests[1].1["owner_id"], "42");
    assert_eq!(requests[2].1["audio_id"], "33");
    assert_eq!(row.save, Some(SaveState::Saved));
    row.library_id = Some("-7_2".into());
    assert!(matches!(api.edit(row, "remove"), Err(Error::Access)));
    assert_eq!(
        added_id(&json!({"items":[{"new_audio_id":1,"new_owner_id":15}]}), 42),
        None
    );
    assert_eq!(
        added_id(
            &json!({"items":[{"new_audio_id":1,"new_owner_id":42}],"errors_count":1}),
            42
        ),
        None
    );
}

#[test]
fn artist_page_respects_block_order_and_page_identity() {
    let client = Client::new(TOKEN).unwrap();
    let data = json!({"artists":[{"id":"a","name":"Artist"}],
        "catalog":{"sections":[{"blocks":[{"audios_ids":["42_5","42_4"]}]}]},
        "audios":[{"owner_id":42,"id":4},{"owner_id":42,"id":5}]});
    let page = client.artist_page(&data, "a").unwrap();
    assert_eq!(page.tracks[0].track.id, "42_5");
    assert_eq!(page.album.unwrap().track.id, "artist:a");
    assert!(client.artist_page(&data, "b").is_err());
}

#[test]
fn explicit_flag_and_edition_labels_are_separate_from_song_names() {
    let mut value = json!({"owner_id":42,"id":5,"title":"Clean","is_explicit":1});
    let row = song(&value, 42).unwrap();
    assert!(row.track.explicit);
    assert_eq!(row.track.title, "Clean");
    value["subtitle"] = json!("Clean Version");
    assert!(!song(&value, 42).unwrap().track.explicit);
    value["is_explicit"] = json!(false);
    value["subtitle"] = json!("Без цензуры");
    assert!(song(&value, 42).unwrap().track.explicit);
    value["subtitle"] = Value::Null;
    value["title"] = json!("Трек [Explicit]");
    assert!(song(&value, 42).unwrap().track.explicit);
    value["title"] = json!("Clean");
    assert!(!song(&value, 42).unwrap().track.explicit);
}

#[test]
fn refuses_non_media_urls_and_restricted_tracks() {
    for s in [
        "file:///C:/sample.mp3",
        "http://vkuseraudio.net/song",
        "https://vkuseraudio.net.invalid/a",
        "https://example.org@vk.ru/media",
        "https://vk.com/audio_api_unavailable.mp3?extra=fake",
        "https://127.0.0.1/song",
    ] {
        assert!(stream_url(&json!({"url":s})).is_none());
    }
    assert!(
        stream_url(&json!({"url":"https://vkuseraudio.ru/a.mp3", "is_restricted":true})).is_none()
    );
}

#[test]
fn discovery_supports_both_list_formats() {
    let (api, requests) = server(vec![
        json!({"response":{"count":1,"items":[{"owner_id":-2,"id":1}]}}),
        json!({"response":{
            "audios":[
                {"owner_id":-2,"id":5,"title":"Track","url":"https://psv4.vkuseraudio.net/a.mp3"},
                {"owner_id":-2,"id":6,"title":"Extra"}
            ],
            "catalog":{"sections":[{"blocks":[
                {"data_type":"music_playlists","playlists_ids":["-2_1"]},
                {"data_type":"music_audios","audios_ids":["-2_5"]}
            ]}]}
        }}),
    ]);
    let first = api.library("general", &SearchTrack::default()).unwrap();
    let second = api.library("explore", &SearchTrack::default()).unwrap();
    assert_eq!(first.tracks[0].track.id, "-2_1");
    assert_eq!(second.tracks.len(), 1);
    assert_eq!(second.tracks[0].track.id, "-2_5");
    assert!(second.tracks[0].source.as_ref().unwrap().stream.is_some());
    assert!(second.partial);
    let requests = requests.join().unwrap();
    assert_eq!(requests[0].0, "audio.getRecommendations");
    assert_eq!(requests[1].0, "catalog.getAudio");
    assert_eq!(requests[1].1["url"], "https://vk.com/audio?section=explore");
    assert_eq!(requests[1].1["need_blocks"], "1");
}

#[test]
fn playlist_creation_and_addition_check_the_confirmed_owner_and_count() {
    let (api, requests) = server(vec![
        json!({"response":{"id":12,"owner_id":42,"title":"Новый"}}),
        json!({"response":[{"audio_id":9}]}),
        json!({"response":[]}),
    ]);
    let created = api
        .save_playlist(
            None,
            "Новый".into(),
            "".into(),
            vec!["42_1".into(), "42_2".into()],
        )
        .unwrap();
    let row = created.tracks[0].clone();
    assert!(row.editable);
    api.save_playlist(Some(row.clone()), "".into(), "".into(), vec!["42_9".into()])
        .unwrap();
    assert!(matches!(
        api.save_playlist(Some(row), "".into(), "".into(), vec!["42_8".into()]),
        Err(Error::Invalid)
    ));
    let requests = requests.join().unwrap();
    assert_eq!(requests[0].1["audio_ids"], "42_2,42_1");
    assert_eq!(requests[1].0, "audio.addToPlaylist");
    assert_eq!(requests[1].1["playlist_id"], "12");
}
