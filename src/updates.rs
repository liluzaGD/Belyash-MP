use semver::Version;
use serde::Deserialize;
use std::{fs, time::Duration};
use ureq::tls::{TlsConfig, TlsProvider};

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const SETUP: &str = "Belyash-MP-Setup.exe";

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

    pub fn check(&self) -> Result<Report, CheckError> {
        let config = ureq::Agent::config_builder()
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .build(),
            )
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(12)))
            .http_status_as_error(false)
            .build();
        let agent = ureq::Agent::new_with_config(config);
        let url = format!(
            "https://api.github.com/repos/{}/releases/latest",
            self.slug()
        );
        let mut response = agent
            .get(&url)
            .header(
                "User-Agent",
                concat!("Belyash-MP/", env!("CARGO_PKG_VERSION")),
            )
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
        self.compare(&bytes, CURRENT)
    }

    fn compare(&self, bytes: &[u8], current: &str) -> Result<Report, CheckError> {
        let release: Release = serde_json::from_slice(bytes).map_err(|_| CheckError::Malformed)?;
        if release.draft || release.prerelease {
            return Ok(Report::Current);
        }
        let tag = release.tag_name.as_str();
        let version = release_version(tag)?;
        let installed = Version::parse(current).map_err(|_| CheckError::Malformed)?;
        if !version.pre.is_empty() || !version.cmp_precedence(&installed).is_gt() {
            return Ok(Report::Current);
        }
        let installer = release
            .assets
            .iter()
            .any(|a| a.name == SETUP && a.state == "uploaded" && a.size > 0);
        // Never open a URL taken from free-form release metadata.
        let url = if installer {
            format!(
                "https://github.com/{}/releases/download/{tag}/{SETUP}",
                self.slug()
            )
        } else {
            format!("https://github.com/{}/releases/tag/{tag}", self.slug())
        };
        Ok(Report::New {
            version: display_version(&version.to_string()).to_owned(),
            url,
            installer,
        })
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
}

#[derive(Debug, PartialEq)]
pub enum Report {
    Current,
    New {
        version: String,
        url: String,
        installer: bool,
    },
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum CheckError {
    Network,
    Limit,
    Malformed,
    NoRelease,
}

impl CheckError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Network => "Не удалось связаться с GitHub",
            Self::Limit => "Лимит GitHub. Повтори проверку позже",
            Self::Malformed => "Не удалось определить версию релиза",
            Self::NoRelease => "Нет открытых релизов. Возможно, репозиторий приватный",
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
        let report = project.check().expect("public GitHub release");
        if let Report::New { url, installer, .. } = report {
            assert!(!installer);
            assert!(url.starts_with("https://github.com/actions/checkout/releases/tag/"));
        }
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

    #[test]
    fn minor_release_updates_previous_installations_once() {
        let release = serde_json::json!({
            "tag_name": "v1.1", "draft": false, "prerelease": false,
            "assets": [{"name": SETUP, "state": "uploaded", "size": 1}]
        });
        let bytes = serde_json::to_vec(&release).unwrap();
        assert_eq!(
            repo().compare(&bytes, "1.0.0"),
            Ok(Report::New {
                version: "1.1".into(),
                url: "https://github.com/owner/Belyash-MP/releases/download/v1.1/Belyash-MP-Setup.exe".into(),
                installer: true,
            })
        );
        for installed in ["1.1.0", "1.1.1", "1.10.0"] {
            assert_eq!(repo().compare(&bytes, installed), Ok(Report::Current));
        }
    }

    #[test]
    fn one_installer_is_enough_for_short_or_full_tags() {
        let mut reply = serde_json::json!({"tag_name":"v1.0","draft":false,"prerelease":false,"assets":[
            {"name":SETUP,"state":"uploaded","size":0,"browser_download_url":"https://example.org/wrong"}]});
        assert_eq!(
            repo().compare(reply.to_string().as_bytes(), "0.9.9"),
            Ok(Report::New {
                version: "1.0".into(),
                url: "https://github.com/owner/Belyash-MP/releases/tag/v1.0".into(),
                installer: false
            })
        );
        reply["assets"][0]["size"] = 10.into();
        assert_eq!(
            repo().compare(reply.to_string().as_bytes(), "0.9.9"),
            Ok(Report::New {
                version: "1.0".into(),
                url: "https://github.com/owner/Belyash-MP/releases/download/v1.0/Belyash-MP-Setup.exe".into(),
                installer: true
            })
        );
        assert_eq!(
            repo().compare(reply.to_string().as_bytes(), "1.0.0"),
            Ok(Report::Current)
        );
        reply["tag_name"] = "v1.0.1".into();
        assert!(
            matches!(repo().compare(reply.to_string().as_bytes(), "1.0.0"),
            Ok(Report::New { version, installer: true, .. }) if version == "1.0.1")
        );
        reply["tag_name"] = "../x".into();
        assert_eq!(
            repo().compare(reply.to_string().as_bytes(), "0.9.9"),
            Err(CheckError::Malformed)
        );
    }
}
