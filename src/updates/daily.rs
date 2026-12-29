//! Background-only. Never deserialize an installer URL or Package from disk.
//! Reapply all version, asset and SHA-256 checks to the saved GitHub metadata.
use super::{CURRENT, CheckError, Release, Report, Repository};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const DAY: u64 = 24 * 60 * 60;
const FILE: &str = "update-check.json";

#[derive(Serialize, Deserialize)]
struct Record {
    repository: String,
    installed: String,
    checked: u64,
    release: Result<Release, CheckError>,
    deferred: bool,
}

pub struct Check {
    pub result: Result<Report, CheckError>,
    pub next: Duration,
    pub deferred: bool,
}

impl Record {
    fn read(path: &Path) -> Option<Self> {
        if fs::metadata(path).ok()?.len() > 2 * 1024 * 1024 {
            return None;
        }
        serde_json::from_slice(&fs::read(path).ok()?).ok()
    }

    fn write(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(path, serde_json::to_vec(self)?)
    }

    fn matches(&self, repo: &Repository) -> bool {
        self.repository == repo.slug() && self.installed == CURRENT
    }

    fn result(&self, repo: &Repository) -> Result<Report, CheckError> {
        repo.evaluate(self.release.as_ref().map_err(|e| *e)?, CURRENT)
    }
}

impl Repository {
    pub fn check(&self, manual: bool) -> Check {
        let path = crate::theme::app_dir().ok().map(|dir| dir.join(FILE));
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.check_at(path.as_deref(), now, manual, || self.latest())
    }

    fn check_at(
        &self,
        path: Option<&Path>,
        now: u64,
        manual: bool,
        fetch: impl FnOnce() -> Result<Release, CheckError>,
    ) -> Check {
        if !manual
            && let Some(record) = path.and_then(Record::read)
            && record.matches(self)
            && let Some(age) = now.checked_sub(record.checked)
            && age < DAY
        {
            return Check {
                result: record.result(self),
                next: Duration::from_secs(DAY - age),
                deferred: record.deferred,
            };
        }
        let record = Record {
            repository: self.slug().to_owned(),
            installed: CURRENT.to_owned(),
            checked: now,
            release: fetch(),
            deferred: false,
        };
        let result = record.result(self);
        // Keep a known offer across a failed manual refresh. Automatic checks
        // (including offline starts) run at most once per 24 hours.
        if (!manual || result.is_ok())
            && let Some(path) = path
        {
            let _ = record.write(path);
        }
        Check {
            result,
            next: Duration::from_secs(DAY),
            deferred: false,
        }
    }

    pub fn defer_offer(&self, version: &str) {
        if let Ok(dir) = crate::theme::app_dir()
            && let path = dir.join(FILE)
            && let Some(mut record) = Record::read(&path)
            && record.matches(self)
            && let Ok(Report::New(package)) = record.result(self)
            && package.version == version
        {
            record.deferred = true;
            let _ = record.write(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer() -> Result<Release, CheckError> {
        Ok(Release {
            tag_name: "v99.1".into(),
            draft: false,
            prerelease: false,
            assets: vec![super::super::Asset {
                name: super::super::SETUP.into(),
                state: "uploaded".into(),
                size: 23,
                digest: Some(format!("sha256:{}", "ab".repeat(32))),
            }],
        })
    }

    #[test]
    fn daily_check_survives_restarts_and_manual_checks_bypass_it() {
        let path = std::env::temp_dir().join(format!("daily-{}.json", fastrand::u64(..)));
        let repo = Repository::parse("owner/desktop").unwrap();
        let now = 123456;
        let first = repo.check_at(Some(&path), now, false, offer);
        assert!(matches!(first.result, Ok(Report::New(_))));
        let mut record = Record::read(&path).unwrap();
        record.deferred = true;
        record.write(&path).unwrap();
        let cached = repo.check_at(Some(&path), now + DAY - 1, false, || {
            panic!("unexpected network")
        });
        assert!(cached.deferred && cached.next == Duration::from_secs(1));
        assert_eq!(cached.result, first.result);
        let due = repo.check_at(Some(&path), now + DAY, false, || Err(CheckError::Network));
        assert_eq!(due.result, Err(CheckError::Network));
        assert!(!due.deferred);
        let offline = repo.check_at(Some(&path), now + DAY, false, || {
            panic!("unexpected network")
        });
        assert_eq!(offline.result, due.result);
        let manual = repo.check_at(Some(&path), now + DAY, true, offer);
        assert_eq!(manual.result, first.result);
        assert!(!manual.deferred);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn cache_does_not_cross_installations_repositories_or_clock_changes() {
        let path = std::env::temp_dir().join(format!("daily-{}.json", fastrand::u64(..)));
        let repo = Repository::parse("owner/desktop").unwrap();
        fs::write(&path, b"incomplete").unwrap();
        let first = repo.check_at(Some(&path), 200, false, offer);
        assert!(matches!(first.result, Ok(Report::New(_))));
        let mut saved = Record::read(&path).unwrap();
        saved.installed = "0.1.1".into();
        saved.write(&path).unwrap();
        assert_eq!(
            repo.check_at(Some(&path), 201, false, || Err(CheckError::Limit))
                .result,
            Err(CheckError::Limit)
        );
        let other = Repository::parse("other/desktop").unwrap();
        assert!(matches!(
            other.check_at(Some(&path), 202, false, offer).result,
            Ok(Report::New(_))
        ));
        assert_eq!(
            other
                .check_at(Some(&path), 199, false, || Err(CheckError::Network))
                .result,
            Err(CheckError::Network)
        );
        fs::remove_file(path).unwrap();
    }
}
