use semver::Version;
use serde::{Deserialize, Serialize};
use std::{fs, time::Duration};
use ureq::tls::{TlsConfig, TlsProvider};

mod daily;
mod install;
pub use daily::Check;
pub use install::{Progress, cleanup, install};

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const SETUP: &str = "Belyash-MP-Setup.exe";
const MAX_SETUP: u64 = 128 * 1024 * 1024;
const USER_AGENT: &str = concat!("Belyash-MP/", env!("CARGO_PKG_VERSION"));

fn github(timeout: Duration) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .build(),
        )
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(timeout))
        .timeout_connect(Some(Duration::from_secs(12)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(config)
}

// GitHub uses v1.0 for a .0 patch release. Cargo and Windows keep 1.0.0.
pub fn display_version(version: &str) -> &str {
    version.strip_suffix(".0").unwrap_or(version)
}

fn release_version(tag: &str) -> Result<Version, CheckError> {
    let raw = tag.strip_prefix('v').unwrap_or(tag);
    if raw.matches('.').count() == 1 && raw.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        Version::parse(&format!("{raw}.0"))
    } else {
        Version::parse(raw)
    }
    .map_err(|_| CheckError::Malformed)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Repository(String);

impl Repository {
    pub fn parse(raw: &str) -> Option<Self> {
        let slug = raw.trim();
        let slug = slug
            .strip_prefix("https://github.com/")
            .unwrap_or(slug)
            .trim_end_matches('/');
        let slug = slug.strip_suffix(".git").unwrap_or(slug);
        let (owner, project) = slug.split_once('/')?;
        if owner.is_empty()
            || owner.len() > 39
            || owner.starts_with('-')
            || owner.ends_with('-')
            || !owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || project.is_empty()
            || project.len() > 100
            || project.starts_with('.')
            || project.contains("..")
            || !project
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return None;
        }
        Some(Self(slug.to_owned()))
    }

    pub fn slug(&self) -> &str {
        &self.0
    }

    pub fn bundled() -> Option<Self> {
        // Published binaries pin their own repository. An installer bound after
        // compilation can supply the same public slug next to a portable build.
        if let Some(repo) = option_env!("BELYASH_MP_REPOSITORY").and_then(Self::parse) {
            return Some(repo);
        }
        let path = std::env::current_exe()
            .ok()?
            .with_file_name("Belyash-MP.repository");
        Self::parse(&fs::read_to_string(path).ok()?)
    }

    pub fn local() -> Option<Self> {
        let path = crate::theme::app_dir().ok()?.join("updates.repository");
        Self::parse(&fs::read_to_string(path).ok()?)
    }

    pub fn save_local(&self) -> anyhow::Result<()> {
        let dir = crate::theme::app_dir()?;
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("updates.repository"), self.slug())?;
        Ok(())
    }

    fn latest(&self) -> Result<Release, CheckError> {
        let agent = github(Duration::from_secs(12));
        let url = format!(
            "https://api.github.com/repos/{}/releases/latest",
            self.slug()
        );
        let mut response = agent
            .get(&url)
            .header("User-Agent", USER_AGENT)
            .header("Accept", "application/vnd.github+json")
            .call()
            .map_err(|_| CheckError::Network)?;
        match response.status().as_u16() {
            200 => {}
            404 => return Err(CheckError::NoRelease),
            403 | 429 => return Err(CheckError::Limit),
            _ => return Err(CheckError::Network),
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(2 * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| CheckError::Network)?;
        serde_json::from_slice(&bytes).map_err(|_| CheckError::Malformed)
    }

    #[cfg(test)]
    pub(crate) fn compare(&self, bytes: &[u8], current: &str) -> Result<Report, CheckError> {
        let release: Release = serde_json::from_slice(bytes).map_err(|_| CheckError::Malformed)?;
        self.evaluate(&release, current)
    }

    fn evaluate(&self, release: &Release, current: &str) -> Result<Report, CheckError> {
        if release.draft || release.prerelease {
            return Ok(Report::Current);
        }
        let tag = release.tag_name.as_str();
        let version = release_version(tag)?;
        let installed = Version::parse(current).map_err(|_| CheckError::Malformed)?;
        if !version.pre.is_empty() || !version.cmp_precedence(&installed).is_gt() {
            return Ok(Report::Current);
        }
        let mut assets = release.assets.iter().filter(|a| a.name == SETUP);
        let asset = assets.next().ok_or(CheckError::NotReady)?;
        if assets.next().is_some()
            || asset.state != "uploaded"
            || !(1..=MAX_SETUP).contains(&asset.size)
        {
            return Err(CheckError::NotReady);
        }
        let digest = asset
            .digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or(CheckError::NotReady)?;
        // Use the configured repository and parsed tag, never URLs from the release body.
        Ok(Report::New(Package {
            version: display_version(&version.to_string()).to_owned(),
            url: format!(
                "https://github.com/{}/releases/download/{tag}/{SETUP}",
                self.slug()
            ),
            size: asset.size,
            digest: std::array::from_fn(|i| {
                u8::from_str_radix(&digest[2 * i..2 * i + 2], 16).expect("validated SHA-256")
            }),
        }))
    }
}

#[derive(Serialize, Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}
#[derive(Serialize, Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Package {
    pub version: String,
    url: String,
    size: u64,
    digest: [u8; 32],
}

#[derive(Debug, PartialEq)]
pub enum Report {
    Current,
    New(Package),
}

#[derive(Debug, PartialEq, Clone, Copy, Serialize, Deserialize)]
pub enum CheckError {
    Network,
    Limit,
    Malformed,
    NoRelease,
    NotReady,
}

impl CheckError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Network => "Не удалось связаться с GitHub",
            Self::Limit => "Лимит GitHub. Повтори проверку позже",
            Self::Malformed => "Не удалось определить версию релиза",
            Self::NoRelease => "Нет открытых релизов. Возможно, репозиторий приватный",
            Self::NotReady => "Установщик или его SHA-256 ещё недоступен. Проверь позже.",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn repo() -> Repository {
        Repository::parse("https://github.com/owner/Belyash-MP.git").unwrap()
    }

    #[test]
    fn only_a_github_project_is_accepted() {
        assert_eq!(repo().slug(), "owner/Belyash-MP");
        for bad in [
            "https://example.org/a/b",
            "./b",
            "a/..",
            "a/b/c",
            "a/b#other",
            "a/b?x",
            "a@b/c",
            "a/b%2ftag",
            "/",
        ] {
            assert!(Repository::parse(bad).is_none());
        }
    }

    #[test]
    #[ignore = "read-only connectivity check against a public GitHub repository"]
    fn public_github_api() {
        let project = Repository::parse("actions/checkout").unwrap();
        assert!(matches!(
            project.latest().and_then(|r| project.evaluate(&r, CURRENT)),
            Ok(Report::Current) | Err(CheckError::NotReady)
        ));
    }

    #[test]
    fn updates_compare_numbers_and_skip_previews() {
        for tag in ["v0.9.9", "v0.10.0", "0.10.0+build2", "v0.11.0-rc.2"] {
            let reply = serde_json::json!({"tag_name":tag,"draft":false,"prerelease":false});
            assert_eq!(
                repo().compare(reply.to_string().as_bytes(), "0.10.0"),
                Ok(Report::Current)
            );
        }
        for (draft, prerelease) in [(true, false), (false, true)] {
            let reply =
                serde_json::json!({"tag_name":"v9.0.0","draft":draft,"prerelease":prerelease});
            assert_eq!(
                repo().compare(reply.to_string().as_bytes(), "0.1.0"),
                Ok(Report::Current)
            );
        }
    }

    fn release() -> serde_json::Value {
        serde_json::json!({
            "tag_name":"v1.3", "draft":false, "prerelease":false,
            "assets":[{"name":SETUP, "state":"uploaded", "size":12345,
                "digest":format!("sha256:{}", "ab".repeat(32)),
                "browser_download_url":"https://example.org/wrong"}]
        })
    }

    #[test]
    fn short_v14_tag_upgrades_v132_without_reoffering_to_v140() {
        let mut reply = release();
        reply["tag_name"] = "v1.4".into();
        let bytes = serde_json::to_vec(&reply).unwrap();
        let Ok(Report::New(package)) = repo().compare(&bytes, "1.3.2") else {
            panic!()
        };
        assert_eq!(package.version, "1.4");
        assert!(
            package
                .url
                .ends_with("/releases/download/v1.4/Belyash-MP-Setup.exe")
        );
        assert_eq!(repo().compare(&bytes, "1.4.0"), Ok(Report::Current));
    }

    #[test]
    fn stable_update_uses_only_the_configured_github_download() {
        let mut reply = release();
        for (tag, version) in [("v1.3", "1.3"), ("v1.3.0", "1.3"), ("1.3.1", "1.3.1")] {
            reply["tag_name"] = tag.into();
            let bytes = serde_json::to_vec(&reply).unwrap();
            let Ok(Report::New(package)) = repo().compare(&bytes, "1.2.0") else {
                panic!()
            };
            assert_eq!(package.version, version);
            assert_eq!(package.size, 12345);
            assert_eq!(package.digest, [0xab; 32]);
            assert_eq!(
                package.url,
                format!("https://github.com/owner/Belyash-MP/releases/download/{tag}/{SETUP}")
            );
            for installed in ["1.3.1", "1.10.0"] {
                assert_eq!(repo().compare(&bytes, installed), Ok(Report::Current));
            }
        }
        reply["tag_name"] = "../x".into();
        assert_eq!(
            repo().compare(reply.to_string().as_bytes(), "1.2.0"),
            Err(CheckError::Malformed)
        );
    }

    #[test]
    fn incomplete_or_ambiguous_installer_is_never_offered() {
        let check = |reply: serde_json::Value| {
            assert_eq!(
                repo().compare(reply.to_string().as_bytes(), "1.2.0"),
                Err(CheckError::NotReady)
            );
        };
        let mut empty = release();
        empty["assets"] = serde_json::json!([]);
        check(empty);
        let mut multiple = release();
        multiple["assets"]
            .as_array_mut()
            .unwrap()
            .push(release()["assets"][0].clone());
        check(multiple);
        for (k, v) in [
            ("size", 0.into()),
            ("size", (MAX_SETUP + 1).into()),
            ("state", "open".into()),
            ("digest", serde_json::Value::Null),
            ("digest", "sha256:abc".into()),
            ("digest", format!("sha256:{}", "x".repeat(64)).into()),
            ("digest", format!("sha512:{}", "a".repeat(64)).into()),
            ("name", "other.exe".into()),
        ] {
            let mut bad = release();
            bad["assets"][0][k] = v;
            check(bad);
        }
    }
}
