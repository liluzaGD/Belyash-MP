use super::*;
use crate::vk::tests::server;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::PathBuf,
    thread,
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("belyash-upload-{:016x}", fastrand::u64(..)));
        fs::create_dir(&dir).unwrap();
        Self(dir.join("Тест — Запись.MP3"))
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        let _ = fs::remove_dir(self.0.parent().unwrap());
    }
}

#[test]
fn rejects_empty_wrong_and_oversized_files_and_cancels_the_reader() {
    let path = Fixture::new();
    assert!(AudioFile::open(&path.0.with_extension("wav")).is_err());
    fs::write(&path.0, []).unwrap();
    assert!(AudioFile::open(&path.0).is_err());
    fs::write(&path.0, b"wrong type").unwrap();
    assert!(AudioFile::open(&path.0).is_err());
    File::create(&path.0).unwrap().set_len(LIMIT + 1).unwrap();
    assert!(AudioFile::open(&path.0).err().unwrap().contains("200"));
    fs::write(&path.0, [0xff, 0xfb, 0x90, 0x64, 0, 0, 0, 0]).unwrap();
    let file = AudioFile::open(&path.0).unwrap();
    let p = Progress::default();
    let mut body = Payload {
        file: &file.file,
        total: file.size,
        sent: 0,
        progress: &p,
    };
    p.cancel();
    assert!(body.read(&mut [0; 16]).is_err());
    assert_eq!(p.percent(), 0);
}

#[test]
fn rejects_non_vk_endpoints_and_failed_or_incomplete_upload_receipts() {
    for url in [
        "http://vk.com/upload",
        "https://vk.com.invalid/upload",
        "https://evil@vk.com/upload",
    ] {
        let (api, calls) = server(vec![json!({"response":{"upload_url":url}})]);
        assert!(api.audio_upload_server().is_err());
        assert_eq!(calls.join().unwrap()[0].0, "audio.getUploadServer");
    }
    assert!(receipt(&json!({"server":5,"audio":"value"})).is_err());
    assert!(receipt(&json!({"server":5,"audio":"value","hash":"x","error":"bad"})).is_err());
    let (api, calls) = server(vec![json!({"response":[]})]);
    let upload = receipt(&json!({"server":5,"audio":"value","hash":"x"})).unwrap();
    assert!(api.save_audio(&upload, "", "").is_err());
    let calls = calls.join().unwrap();
    assert!(!calls[0].1.contains_key("artist"));
    assert!(!calls[0].1.contains_key("title"));
}

#[test]
fn streams_only_the_selected_bytes_then_saves_only_validated_fields() {
    let path = Fixture::new();
    let mut bytes = vec![0xff, 0xfb, 0x90, 0x64];
    bytes.resize(256 * 1024, 0);
    fs::write(&path.0, &bytes).unwrap();
    let file = AudioFile::open(&path.0).unwrap();
    assert_eq!(file.labels(), ("Тест", "Запись"));
    let (api, calls) = server(vec![
        json!({"response":{"upload_url":"https://pu.vk.com/upload"}}),
        json!({"response":[{"id":74,"owner_id":42}]}),
    ]);
    let mut endpoint = api.audio_upload_server().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    endpoint.0 = Url::parse(&format!("http://{}/upload", listener.local_addr().unwrap())).unwrap();
    let receiver = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
        }
        let lower = headers.to_ascii_lowercase();
        assert!(lower.starts_with("post /upload "));
        assert!(!lower.contains("authorization:"));
        assert!(!lower.contains("access_token"));
        assert!(!lower.contains("transfer-encoding:"));
        let len = lower
            .lines()
            .find_map(|s| s.strip_prefix("content-length: "))
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let boundary = headers
            .lines()
            .find_map(|s| s.split_once("boundary="))
            .unwrap()
            .1;
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();
        let beginning = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"track.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\n"
        );
        let ending = format!("\r\n--{boundary}--\r\n");
        assert!(body.starts_with(beginning.as_bytes()));
        assert!(body.ends_with(ending.as_bytes()));
        assert_eq!(&body[beginning.len()..len - ending.len()], &bytes);
        let response = json!({"server":9,"audio":"uploaded","hash":"confirm","extra":"ignored","access_token":"not-a-token"}).to_string();
        write!(reader.get_mut(),"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response).unwrap();
    });
    let progress = Progress::default();
    let result = endpoint.send(&file, &progress).unwrap();
    receiver.join().unwrap();
    assert_eq!(progress.percent(), 100);
    api.save_audio(&result, " Группа ", "Запись №1").unwrap();
    let calls = calls.join().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].0, "audio.save");
    let form = &calls[1].1;
    assert_eq!(form["server"], "9");
    assert_eq!(form["audio"], "uploaded");
    assert_eq!(form["hash"], "confirm");
    assert_eq!(form["artist"], "Группа");
    assert_eq!(form["title"], "Запись №1");
    assert!(!form.contains_key("extra"));
}
