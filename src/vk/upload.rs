//! Only the VK API receives the session token. The upload host receives a
//! multipart file, and only the validated receipt goes back to audio.save.
use super::{Client, Error, Result, Value, agent, flag, json, positive, trusted_url};
use std::{
    fs::File,
    io::{self, Cursor, Read, Seek},
    os::windows::fs::OpenOptionsExt,
    path::Path,
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
    time::Duration,
};
use url::Url;

const LIMIT: u64 = 200 * 1024 * 1024;
type Transfer<T> = std::result::Result<T, &'static str>;

pub struct AudioFile {
    pub name: String,
    pub size: u64,
    file: File,
}

impl AudioFile {
    pub fn open(path: &Path) -> Transfer<Self> {
        if !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("mp3"))
        {
            return Err("Выбери файл в формате MP3.");
        }
        // Keep the selected file open, read-only, until submission or cancellation.
        let mut file = File::options()
            .read(true)
            .share_mode(1)
            .open(path)
            .map_err(|_| "Не удалось открыть файл. Проверь доступ к нему.")?;
        let meta = file
            .metadata()
            .map_err(|_| "Не удалось прочитать размер файла.")?;
        if !meta.is_file() || meta.len() < 4 {
            return Err("Файл пуст или повреждён. Выбери другой MP3.");
        }
        if meta.len() > LIMIT {
            return Err("Этот файл больше 200 МБ. Выбери MP3 меньшего размера.");
        }
        let mut header = [0; 4];
        file.read_exact(&mut header)
            .map_err(|_| "Не удалось прочитать файл.")?;
        let frame = header[0] == 0xff
            && header[1] & 0xe6 == 0xe2
            && header[1] & 0x18 != 0x08
            && header[2] & 0xf0 != 0xf0
            && header[2] & 0x0c != 0x0c;
        if !header.starts_with(b"ID3") && !frame {
            return Err("Не удалось распознать MP3. Проверь формат записи.");
        }
        Ok(Self {
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            size: meta.len(),
            file,
        })
    }

    pub fn labels(&self) -> (&str, &str) {
        let stem = self.name[..self.name.len() - 4].trim();
        [" - ", " — ", " – "]
            .into_iter()
            .find_map(|sep| stem.split_once(sep))
            .map(|(artist, title)| (artist.trim(), title.trim()))
            .unwrap_or(("", stem))
    }
}

#[derive(Default)]
pub struct Progress {
    percent: AtomicU8,
    cancelled: AtomicBool,
}

impl Progress {
    pub fn percent(&self) -> u8 {
        self.percent.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

struct Payload<'a> {
    file: &'a File,
    total: u64,
    sent: u64,
    progress: &'a Progress,
}

impl Read for Payload<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.progress.cancelled.load(Ordering::Acquire) {
            return Err(io::Error::other("upload cancelled"));
        }
        let n = self.file.read(buf)?;
        self.sent += n as u64;
        self.progress
            .percent
            .store((self.sent * 100 / self.total) as u8, Ordering::Relaxed);
        Ok(n)
    }
}

pub struct Endpoint(Url);
pub struct Receipt(Value);

impl Client {
    pub fn audio_upload_server(&self) -> Result<Endpoint> {
        let response = self.call("audio.getUploadServer", json!({}))?;
        let raw = response["upload_url"].as_str().ok_or(Error::Invalid)?;
        let url = trusted_url(
            raw,
            &[
                "vk.com",
                "vk.ru",
                "vkuseraudio.net",
                "vkuseraudio.com",
                "vkuseraudio.ru",
                "userapi.com",
            ],
        )
        .ok_or(Error::Invalid)?;
        Ok(Endpoint(url))
    }

    pub fn save_audio(&self, receipt: &Receipt, artist: &str, title: &str) -> Result<()> {
        let mut params = receipt.0.clone();
        for (key, text) in [("artist", artist), ("title", title)] {
            if !text.trim().is_empty() {
                params[key] = json!(text.trim());
            }
        }
        let result = self.call("audio.save", params)?;
        let item = result.as_array().and_then(|a| a.first()).unwrap_or(&result);
        if positive(&item["id"])
            .or_else(|| positive(&item["audio_id"]))
            .is_none()
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

impl Endpoint {
    pub fn send(self, audio: &AudioFile, progress: &Progress) -> Transfer<Receipt> {
        let boundary = format!("----BelyashMP{:032x}", fastrand::u128(..));
        let prefix = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"track.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\n"
        );
        let suffix = format!("\r\n--{boundary}--\r\n");
        let length = audio.size + (prefix.len() + suffix.len()) as u64;
        let mut file = &audio.file;
        file.rewind().map_err(|_| "Не удалось прочитать файл.")?;
        let payload = Payload {
            file,
            total: audio.size,
            sent: 0,
            progress,
        };
        let mut body = Cursor::new(prefix.into_bytes())
            .chain(payload)
            .chain(Cursor::new(suffix.into_bytes()));
        let mut response = agent()
            .post(self.0.as_str())
            .config()
            .timeout_global(Some(Duration::from_secs(600)))
            .build()
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .header("Content-Length", length.to_string())
            .send(ureq::SendBody::from_reader(&mut body))
            .map_err(|_| "Не удалось передать файл в VK. Проверь подключение и повтори попытку.")?;
        if !response.status().is_success() {
            return Err("Сервер VK отклонил файл.");
        }
        let data = response
            .body_mut()
            .with_config()
            .limit(256 * 1024)
            .read_to_vec()
            .map_err(|_| "Не удалось получить подтверждение загрузки от VK.")?;
        let value: Value =
            serde_json::from_slice(&data).map_err(|_| "Не удалось прочитать ответ VK.")?;
        receipt(&value)
    }
}

fn receipt(value: &Value) -> Transfer<Receipt> {
    let source = value.get("response").unwrap_or(value);
    if value
        .get("error")
        .is_some_and(|e| !e.is_null() && e != 0 && e != false && e != "")
        || flag(&source["error"])
        || source["error_code"].as_i64().is_some_and(|n| n != 0)
    {
        return Err("VK не принял запись. Проверь формат и права на загрузку.");
    }
    let valid = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
    if !(source["server"].is_number() || valid(&source["server"]))
        || !valid(&source["audio"])
        || !valid(&source["hash"])
    {
        return Err("VK не подтвердил загрузку MP3. Попробуй другой файл.");
    }
    Ok(Receipt(json!({
        "server": source["server"], "audio": source["audio"], "hash": source["hash"]
    })))
}

#[cfg(test)]
mod tests;
