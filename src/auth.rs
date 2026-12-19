//! Credentials belong to the current Windows user and are separate from settings.
use crate::vk::Error;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Read},
    path::PathBuf,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use windows::Win32::{
    Foundation::{HLOCAL, LocalFree},
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};
use windows_core::PCWSTR;

type Result<T> = std::result::Result<T, Error>;
static SESSION_IO: Mutex<()> = Mutex::new(());

pub fn valid_token(token: &str) -> bool {
    (16..=4096).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._~+/=-".contains(&b))
}

#[derive(Serialize, Deserialize)]
pub struct Session {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<u64>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Session {
    pub fn web(token: &str, expires_at: Option<u64>) -> Result<Self> {
        let token = token.trim();
        if !valid_token(token) {
            return Err(Error::TokenFormat);
        }
        Ok(Self {
            access_token: token.into(),
            user_id: None,
            expires_at: expires_at.filter(|expires| *expires > 0),
        })
    }

    pub fn user_id(&self) -> Option<i64> {
        self.user_id.filter(|&id| id > 0)
    }

    // Older builds stored the timestamp verbatim. VK responses can express
    // absolute times in either seconds or milliseconds.
    fn seconds_left(&self, at: u64) -> Option<u64> {
        let expiry = self.expires_at?;
        let expiry = if expiry >= 1_000_000_000_000 {
            expiry / 1000
        } else {
            expiry
        };
        Some(expiry.saturating_sub(at))
    }

    pub fn needs_renewal(&self) -> bool {
        self.seconds_left(now())
            .is_some_and(|remaining| remaining <= 120)
    }

    pub fn matches_user(&self, user: i64) -> bool {
        user > 0 && self.user_id.is_none_or(|id| id == user)
    }

    pub fn bind_user(&mut self, user: i64) -> Result<bool> {
        if !self.matches_user(user) {
            return Err(Error::Auth);
        }
        if self.user_id == Some(user) {
            return Ok(false);
        }
        self.user_id = Some(user);
        Ok(true)
    }

    pub fn token(&self) -> Result<&str> {
        // A proactive renewal must not invalidate an otherwise usable session.
        if self.seconds_left(now()) == Some(0) {
            return Err(Error::Auth);
        }
        Ok(&self.access_token)
    }
}

#[derive(Clone)]
pub struct Store {
    path: Option<PathBuf>,
    #[cfg(test)]
    pub(crate) fixture: Option<String>,
}

impl Store {
    pub fn local() -> Self {
        Self {
            path: crate::theme::app_dir()
                .ok()
                .map(|dir| dir.join("vk-session.bin")),
            #[cfg(test)]
            fixture: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn at(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            fixture: None,
        }
    }

    pub fn queue_path(&self, user: i64) -> Option<PathBuf> {
        Some(
            self.path
                .as_ref()?
                .with_extension(format!("queue-{user}.json")),
        )
    }

    pub fn exists(&self) -> bool {
        self.path.as_ref().is_some_and(|path| path.is_file())
    }

    pub fn load(&self) -> Result<Option<Session>> {
        let path = self.path.as_ref().ok_or(Error::Storage)?;
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Error::Storage),
        };
        let mut data = Vec::new();
        file.take(65537)
            .read_to_end(&mut data)
            .map_err(|_| Error::Storage)?;
        if data.is_empty() || data.len() > 65536 {
            return Err(Error::Storage);
        }
        let mut bytes = dpapi(&data, false)?;
        let decoded = serde_json::from_slice(&bytes);
        bytes.fill(0);
        decoded.map(Some).map_err(|_| Error::Storage)
    }

    pub fn save(&self, session: &Session) -> Result<()> {
        let _lock = SESSION_IO.lock().map_err(|_| Error::Storage)?;
        let path = self.path.as_ref().ok_or(Error::Storage)?;
        let mut bytes = serde_json::to_vec(session).map_err(|_| Error::Storage)?;
        let result = dpapi(&bytes, true);
        bytes.fill(0);
        let protected = result?;
        fs::create_dir_all(path.parent().ok_or(Error::Storage)?).map_err(|_| Error::Storage)?;
        let tmp = path.with_extension(format!("{:016x}.tmp", fastrand::u64(..)));
        if fs::write(&tmp, protected)
            .and_then(|_| fs::rename(&tmp, path))
            .is_err()
        {
            let _ = fs::remove_file(tmp);
            return Err(Error::Storage);
        }
        Ok(())
    }

    pub fn clear(&self) -> Result<()> {
        let _lock = SESSION_IO.lock().map_err(|_| Error::Storage)?;
        let Some(path) = &self.path else {
            return Ok(());
        };
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(_) => Err(Error::Storage),
        }
    }
}

fn dpapi(input: &[u8], protect: bool) -> Result<Vec<u8>> {
    let source = CRYPT_INTEGER_BLOB {
        cbData: input.len().try_into().map_err(|_| Error::Storage)?,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: DPAPI reads source synchronously and allocates output with LocalAlloc.
    // The returned slice is copied before LocalFree. Never use CRYPTPROTECT_LOCAL_MACHINE.
    unsafe {
        if protect {
            CryptProtectData(
                &source,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &source,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
        .map_err(|_| Error::Storage)?;
        if output.pbData.is_null() {
            return Err(Error::Storage);
        }
        let buf = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let bytes = buf.to_vec();
        buf.fill(0);
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_session_survives_restart_but_not_logout() {
        let path =
            std::env::temp_dir().join(format!("belyash-test-{:016x}.bin", fastrand::u64(..)));
        let store = Store::at(path.clone());
        let token = "vk1.synthetic-test-value-never-sent-to-vk";
        let session = Session::web(token, Some(now() + 3600)).unwrap();
        assert!(store.load().unwrap().is_none());
        store.save(&session).unwrap();
        let blob = fs::read(&path).unwrap();
        assert!(!blob.windows(token.len()).any(|w| w == token.as_bytes()));
        let loaded = Store::at(path.clone()).load().unwrap().unwrap();
        assert_eq!(loaded.access_token, token);
        assert_eq!(loaded.token().unwrap(), token);
        let mut bound = Store::at(path.clone()).load().unwrap().unwrap();
        assert!(bound.bind_user(42).unwrap());
        assert!(!bound.bind_user(42).unwrap());
        assert!(bound.bind_user(43).is_err());
        let mut broken = blob;
        *broken.last_mut().unwrap() ^= 1;
        fs::write(&path, broken).unwrap();
        assert!(store.load().is_err());
        store.clear().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn renewal_window_does_not_invalidate_a_live_session() {
        let time = now();
        let sample = "vk1.synthetic-test-value-never-sent-to-vk";
        for expiry in [time + 50, (time + 50) * 1000] {
            let session = Session::web(sample, Some(expiry)).unwrap();
            assert!(session.needs_renewal());
            assert_eq!(session.token().unwrap(), sample);
            assert_eq!(session.seconds_left(time + 50), Some(0));
        }
        assert!(
            !Session::web(sample, Some(time + 1800))
                .unwrap()
                .needs_renewal()
        );
        assert!(!Session::web(sample, None).unwrap().needs_renewal());
    }

    #[test]
    fn rejects_malformed_and_expired_sessions() {
        assert!(Session::web("short", None).is_err());
        assert!(Session::web("not a token.........", None).is_err());
        assert!(Session::web("https://example.org/token#fragment", None).is_err());
        let expired = Session::web("vk1.synthetic-test-value-never-sent-to-vk", Some(1)).unwrap();
        assert!(matches!(expired.token(), Err(Error::Auth)));
        let valid = Session::web("vk1.synthetic-test-value-never-sent-to-vk", None).unwrap();
        assert_eq!(
            valid.token().unwrap(),
            "vk1.synthetic-test-value-never-sent-to-vk"
        );
    }
}
