use super::{Package, SETUP, USER_AGENT, github};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use url::Url;

const READY: &str = "belyash.ready";
const NETWORK: &str = "Загрузка прервалась. Проверь подключение и повтори.";
const DISK: &str = "Не удалось записать обновление. Проверь место на диске.";
const INVALID: &str = "Файл не прошёл проверку. Установка отменена.";
const START: &str = "Не удалось начать установку. Закрой другие копии плеера и повтори.";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    Download(u8),
    Verify,
    Prepare,
}

// Do not forward VK credentials or follow arbitrary release redirects.
fn asset_host(location: &str) -> bool {
    Url::parse(location).is_ok_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && matches!(
                url.host_str(),
                Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
            )
    })
}

fn download(package: &Package) -> Result<ureq::Body> {
    let agent = github(Duration::from_secs(15 * 60));
    let get = |url: &str| {
        agent
            .get(url)
            .header("User-Agent", USER_AGENT)
            .call()
            .map_err(|_| NETWORK)
    };
    let mut response = get(&package.url)?;
    if response.status().is_redirection() {
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .filter(|url| asset_host(url))
            .ok_or(INVALID)?;
        response = get(location)?;
    }
    if response.status() != 200 {
        return Err(NETWORK);
    }
    if let Some(size) = response.headers().get("content-length")
        && size.to_str().ok().and_then(|n| n.parse().ok()) != Some(package.size)
    {
        return Err(INVALID);
    }
    Ok(response.into_body())
}

struct Stage {
    _lock: File,
    dir: PathBuf,
    handed_off: bool,
}

impl Stage {
    fn open(dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&dir).map_err(|_| DISK)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("update.lock"))
            .map_err(|_| DISK)?;
        lock.try_lock()
            .map_err(|_| "Обновление уже запущено в другом окне.")?;
        let stage = Self {
            _lock: lock,
            dir,
            handed_off: false,
        };
        stage.clear()?;
        Ok(stage)
    }

    fn clear(&self) -> Result<()> {
        for name in [READY, SETUP] {
            if let Err(e) = fs::remove_file(self.dir.join(name))
                && e.kind() != io::ErrorKind::NotFound
            {
                return Err(START);
            }
        }
        Ok(())
    }

    fn save(
        &self,
        package: &Package,
        mut input: impl Read,
        cancel: &AtomicBool,
        mut progress: impl FnMut(Progress),
    ) -> Result<File> {
        let path = self.dir.join(SETUP);
        let mut file = File::create_new(&path).map_err(|_| DISK)?;
        let mut buf = [0u8; 64 * 1024];
        let mut written = 0u64;
        let mut previous = 0;
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err("Загрузка отменена");
            }
            let n = input.read(&mut buf).map_err(|_| NETWORK)?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > package.size {
                return Err(INVALID);
            }
            file.write_all(&buf[..n]).map_err(|_| DISK)?;
            let percent = (100 * written / package.size) as u8;
            if percent != previous {
                progress(Progress::Download(percent));
                previous = percent;
            }
        }
        if written != package.size {
            return Err(INVALID);
        }
        progress(Progress::Verify);
        file.sync_all().map_err(|_| DISK)?;
        drop(file);
        // Verify bytes on disk with writes and replacement denied until setup starts.
        let mut locked = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(path)
            .map_err(|_| DISK)?;
        let mut hash = Sha256::new();
        loop {
            let n = locked.read(&mut buf).map_err(|_| DISK)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        if hash.finalize().as_slice() != package.digest {
            return Err(INVALID);
        }
        Ok(locked)
    }

    fn launch(mut self, player: &Path, _verified: File) -> Result<()> {
        let dir = player.parent().ok_or(START)?;
        let mut destination = std::ffi::OsString::from("/DIR=");
        destination.push(dir);
        let mut child = Command::new(self.dir.join(SETUP))
            .current_dir(&self.dir)
            .args([
                "/VERYSILENT",
                "/SP-",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/NOCLOSEAPPLICATIONS",
                "/NORESTARTAPPLICATIONS",
            ])
            .arg(destination)
            .arg(format!("/BELYASHUPDATE={}", std::process::id()))
            .spawn()
            .map_err(|_| START)?;
        let start = Instant::now();
        // Setup checks prerequisites and acquires a handle to THIS process first.
        // An early exit or a blocked installer must not shut down the player.
        while start.elapsed() < Duration::from_secs(60) {
            if child.try_wait().map_err(|_| START)?.is_some() {
                return Err(START);
            }
            if self.dir.join(READY).is_file() {
                self.handed_off = true;
                return Ok(());
            }
            thread::sleep(Duration::from_millis(100));
        }
        Err(START)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if !self.handed_off {
            let _ = self.clear();
        }
    }
}

fn directory() -> Result<PathBuf> {
    Ok(crate::theme::app_dir().map_err(|_| DISK)?.join("Updates"))
}

pub fn cleanup() {
    // At restart Inno may still hold the installer open for a moment.
    let Ok(dir) = directory() else { return };
    for _ in 0..20 {
        if !dir.is_dir() || Stage::open(dir.clone()).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }
}

pub fn install(
    package: Package,
    cancel: &AtomicBool,
    mut progress: impl FnMut(Progress),
) -> Result<()> {
    let player = env::current_exe().map_err(|_| START)?;
    if !player
        .file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("Belyash MP.exe"))
    {
        return Err("Запусти установленную копию Belyash MP для обновления.");
    }
    let stage = Stage::open(directory()?)?;
    let mut body = download(&package)?;
    let input = body.with_config().limit(package.size + 1).reader();
    let verified = stage.save(&package, input, cancel, &mut progress)?;
    if cancel.load(Ordering::Acquire) {
        return Err("Загрузка отменена");
    }
    progress(Progress::Prepare);
    stage.launch(&player, verified)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::{Report, Repository};

    fn sample() -> Package {
        Package {
            version: "1.3".into(),
            url: String::new(),
            size: 3,
            digest: Sha256::digest(b"abc").into(),
        }
    }

    fn directory() -> PathBuf {
        env::temp_dir().join(format!("belyash-update-test-{:016x}", fastrand::u64(..)))
    }

    #[test]
    fn only_https_github_asset_redirects_are_allowed() {
        assert!(asset_host(
            "https://release-assets.githubusercontent.com/github-production-release-asset/1?sig=test"
        ));
        for bad in [
            "http://release-assets.githubusercontent.com/a",
            "https://objects.githubusercontent.com:88/a",
            "https://release-assets.githubusercontent.com.example.org/a",
            "https://github.com@evil.org/a",
            "https://user@objects.githubusercontent.com/a",
            "file:///C:/other.exe",
            "/other.exe",
        ] {
            assert!(!asset_host(bad));
        }
    }

    #[test]
    fn verifies_on_disk_locks_and_cleans_only_update_files() {
        let dir = directory();
        let stage = Stage::open(dir.clone()).unwrap();
        fs::write(dir.join("keep.txt"), b"keep").unwrap();
        let mut events = vec![];
        let file = stage
            .save(&sample(), &b"abc"[..], &AtomicBool::new(false), |p| {
                events.push(p)
            })
            .unwrap();
        assert_eq!(events, vec![Progress::Download(100), Progress::Verify]);
        assert!(Stage::open(dir.clone()).is_err());
        assert!(fs::write(dir.join(SETUP), b"xyz").is_err());
        assert_eq!(fs::read(dir.join(SETUP)).unwrap(), b"abc");
        drop(file);
        drop(stage);
        assert!(!dir.join(SETUP).exists());
        assert_eq!(fs::read(dir.join("keep.txt")).unwrap(), b"keep");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn corrupt_truncated_oversized_and_cancelled_downloads_are_discarded() {
        let dir = directory();
        for (input, cancel) in [
            ("abd", false),
            ("ab", false),
            ("abcd", false),
            ("abc", true),
        ] {
            let stage = Stage::open(dir.clone()).unwrap();
            assert!(
                stage
                    .save(
                        &sample(),
                        input.as_bytes(),
                        &AtomicBool::new(cancel),
                        |_| {}
                    )
                    .is_err()
            );
            drop(stage);
            assert!(!dir.join(SETUP).exists());
            assert!(!dir.join(READY).exists());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "downloads the public v1.1 installer, verifies and deletes it without running it"]
    fn public_installer_download() {
        let repo = Repository::parse("liluzaGD/Belyash-MP").unwrap();
        let mut response = github(Duration::from_secs(30))
            .get("https://api.github.com/repos/liluzaGD/Belyash-MP/releases/tags/v1.1")
            .header("User-Agent", USER_AGENT)
            .call()
            .unwrap();
        let reply = response.body_mut().read_to_vec().unwrap();
        let Ok(Report::New(package)) = repo.compare(&reply, "1.0.0") else {
            panic!("release")
        };
        let dir = directory();
        let stage = Stage::open(dir.clone()).unwrap();
        let mut body = download(&package).unwrap();
        let input = body.with_config().limit(package.size + 1).reader();
        let checked = stage
            .save(&package, input, &AtomicBool::new(false), |_| {})
            .unwrap();
        assert_eq!(checked.metadata().unwrap().len(), package.size);
        drop(checked);
        drop(stage);
        fs::remove_dir_all(dir).unwrap();
    }
}
