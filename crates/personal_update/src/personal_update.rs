//! Finds and verifies updates of Zed Personal in the fork's own GitHub releases.

use anyhow::{Context as _, Result};
use futures_lite::StreamExt as _;
use github_releases::latest_github_release;
use http_client::{HttpClient, Url};
use semver::{BuildMetadata, Version};
use sha2::{Digest as _, Sha256};
use smol::{fs, io::AsyncReadExt as _};
use std::{
    env::consts::ARCH,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};

const REPOSITORY: Option<&str> = option_env!("ZED_PERSONAL_UPDATE_REPOSITORY");
const TAG_PREFIX: &str = "personal-";
const INSTALLER_PREFIX: &str = "Zed-Personal-Setup-";

/// Whether this build gets its updates from the fork instead of from zed.dev.
pub fn is_personal_build() -> bool {
    REPOSITORY.is_some_and(|repository| !repository.is_empty())
}

pub fn releases_url() -> Option<String> {
    REPOSITORY
        .filter(|repository| !repository.is_empty())
        .map(|repository| format!("https://github.com/{repository}/releases"))
}

/// The copy of Zed Personal that an update replaces.
#[derive(Clone, Debug)]
pub struct Installation {
    pub repository: String,
    pub architecture: &'static str,
    pub executable: PathBuf,
    pub downloads: PathBuf,
}

impl Installation {
    /// Fails when this copy can't be updated, with a reason to show to the user.
    pub fn current(version: &Version) -> Result<Self> {
        let repository = REPOSITORY
            .filter(|repository| !repository.is_empty())
            .context("This is not a build of Zed Personal.")?;
        anyhow::ensure!(
            cfg!(target_os = "windows"),
            "Zed Personal only updates itself on Windows."
        );
        anyhow::ensure!(
            build_number(version).is_some(),
            "This copy was built on a PC. Only builds from GitHub can update themselves."
        );
        let executable = std::env::current_exe()?;
        // The installer puts its uninstaller here. Without it, an update would install a second copy.
        anyhow::ensure!(
            executable.with_file_name("unins000.exe").exists(),
            "This is the portable copy. Install Zed Personal with the installer to get updates."
        );
        Ok(Self {
            repository: repository.to_string(),
            architecture: release_architecture(ARCH)?,
            executable,
            downloads: paths::data_dir().join("updates"),
        })
    }

    pub async fn latest_release(&self, http_client: Arc<dyn HttpClient>) -> Result<Release> {
        let release = latest_github_release(&self.repository, true, false, http_client)
            .await
            .context("Couldn't look up the latest Zed Personal")?;
        let version = parse_tag(&release.tag_name)?;
        let name = format!("{INSTALLER_PREFIX}{}.exe", self.architecture);
        let asset = release
            .assets
            .into_iter()
            .find(|asset| asset.name == name)
            .with_context(|| format!("{} has no {name}", release.tag_name))?;
        let sha256 = asset
            .digest
            .filter(|digest| {
                digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .with_context(|| format!("GitHub didn't provide a SHA-256 checksum for {name}"))?;
        let url = Url::parse(&asset.browser_download_url)?;
        let expected_path = format!("/{}/releases/download/", self.repository);
        anyhow::ensure!(
            url.scheme() == "https"
                && url.host_str() == Some("github.com")
                && url.path().starts_with(&expected_path),
            "Refusing to download an update from outside {}",
            self.repository
        );
        Ok(Release {
            installer: self.downloads.join(format!(
                "{INSTALLER_PREFIX}{}-{}.exe",
                self.architecture, version.build
            )),
            version,
            url: url.into(),
            sha256,
        })
    }

    pub fn installer_arguments(&self) -> Result<Vec<OsString>> {
        let directory = self
            .executable
            .parent()
            .context("Zed Personal has no installation folder")?;
        let with_path = |name: &str, path: &Path| {
            let mut argument = OsString::from(name);
            argument.push(path);
            argument
        };
        Ok(vec![
            "/SILENT".into(),
            "/SUPPRESSMSGBOXES".into(),
            "/NORESTART".into(),
            with_path("/DIR=", directory),
            with_path("/RELAUNCH=", &self.executable),
        ])
    }
}

#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    pub url: String,
    pub installer: PathBuf,
    sha256: String,
}

impl Release {
    pub fn is_newer_than(&self, installed: &Version) -> bool {
        build_number(&self.version) > build_number(installed)
    }

    /// Where to save the download until [`Release::finish_download`] has verified it.
    pub fn partial_download(&self) -> PathBuf {
        self.installer.with_extension("part")
    }

    /// Whether an earlier run already downloaded this installer completely.
    pub async fn is_downloaded(&self) -> bool {
        self.installer.exists() && self.verify(&self.installer).await.is_ok()
    }

    pub async fn prepare_download(&self) -> Result<()> {
        let directory = self.installer.parent().context("no download folder")?;
        fs::create_dir_all(directory)
            .await
            .with_context(|| format!("creating {directory:?}"))
    }

    pub async fn finish_download(&self) -> Result<()> {
        let partial_download = self.partial_download();
        if let Err(error) = self.verify(&partial_download).await {
            fs::remove_file(&partial_download).await?;
            return Err(error);
        }
        fs::rename(&partial_download, &self.installer)
            .await
            .with_context(|| format!("saving {:?}", self.installer))
    }

    pub async fn remove_other_downloads(&self) -> Result<()> {
        let directory = self.installer.parent().context("no download folder")?;
        let mut entries = fs::read_dir(directory).await?;
        while let Some(entry) = entries.next().await {
            let path = entry?.path();
            let is_download = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(INSTALLER_PREFIX));
            if is_download
                && path != self.installer
                && let Err(error) = fs::remove_file(&path).await
            {
                log::warn!("couldn't remove the old update {path:?}: {error}");
            }
        }
        Ok(())
    }

    async fn verify(&self, path: &Path) -> Result<()> {
        let mut file = fs::File::open(path).await?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 1024 * 1024];
        loop {
            let length = file.read(&mut buffer).await?;
            if length == 0 {
                break;
            }
            hasher.update(buffer.get(..length).unwrap_or_default());
        }
        let actual = format!("{:x}", hasher.finalize());
        anyhow::ensure!(
            actual.eq_ignore_ascii_case(&self.sha256),
            "The downloaded update is damaged: expected SHA-256 {}, got {actual}",
            self.sha256
        );
        Ok(())
    }
}

fn release_architecture(architecture: &str) -> Result<&'static str> {
    match architecture {
        "x86_64" => Ok("x64"),
        "aarch64" => Ok("arm64"),
        other => anyhow::bail!("There are no builds of Zed Personal for {other}."),
    }
}

/// Zed's own version stays the same between our builds, so only the number of the GitHub build
/// tells them apart. It is the first number in the build metadata, as in `1.2.3+dev.57.<commit>`.
fn build_number(version: &Version) -> Option<u64> {
    version
        .build
        .as_str()
        .split('.')
        .find_map(|part| part.parse().ok())
}

fn parse_tag(tag: &str) -> Result<Version> {
    let parse = || {
        let (version, build) = tag.strip_prefix(TAG_PREFIX)?.rsplit_once('-')?;
        build.parse::<u64>().ok()?;
        let mut version = version.parse::<Version>().ok()?;
        version.build = BuildMetadata::new(build).ok()?;
        Some(version)
    };
    parse().with_context(|| format!("{tag} is not a release of Zed Personal"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_client::{FakeHttpClient, Response};
    use serde_json::json;

    fn installation(downloads: &Path) -> Installation {
        Installation {
            repository: "owner/zed".into(),
            architecture: "x64",
            executable: Path::new("Zed Personal").join("ZedPersonal.exe"),
            downloads: downloads.to_path_buf(),
        }
    }

    fn release_with(url: &str, digest: Option<String>) -> Result<Release> {
        let body = json!([{
            "tag_name": "personal-1.33.0-57",
            "prerelease": false,
            "tarball_url": "",
            "zipball_url": "",
            "assets": [
                {
                    "name": "Zed-Personal-Setup-arm64.exe",
                    "browser_download_url": "https://github.com/owner/zed/releases/download/a/arm64.exe",
                    "digest": digest,
                },
                {
                    "name": "Zed-Personal-Setup-x64.exe",
                    "browser_download_url": url,
                    "digest": digest,
                },
            ],
        }])
        .to_string();
        let http_client = FakeHttpClient::create(move |request| {
            assert_eq!(
                request.uri().to_string(),
                "https://api.github.com/repos/owner/zed/releases"
            );
            let body = body.clone();
            async move { Ok(Response::builder().status(200).body(body.into())?) }
        });
        smol::block_on(installation(Path::new("updates")).latest_release(http_client))
    }

    const URL: &str = "https://github.com/owner/zed/releases/download/personal-1.33.0-57/x64.exe";

    #[test]
    fn finds_the_installer_for_this_architecture() {
        let release = release_with(URL, Some(format!("sha256:{}", "a".repeat(64)))).unwrap();
        assert_eq!(release.version.to_string(), "1.33.0+57");
        assert_eq!(release.url, URL);
        assert_eq!(
            release.installer,
            Path::new("updates").join("Zed-Personal-Setup-x64-57.exe")
        );
    }

    #[test]
    fn refuses_a_release_that_cannot_be_verified() {
        assert!(release_with(URL, None).is_err());
        assert!(release_with(URL, Some("sha256:abc".into())).is_err());
        let digest = Some(format!("sha256:{}", "a".repeat(64)));
        for url in [
            "http://github.com/owner/zed/releases/download/a/x64.exe",
            "https://example.com/owner/zed/releases/download/a/x64.exe",
            "https://github.com/other/zed/releases/download/a/x64.exe",
        ] {
            assert!(release_with(url, digest.clone()).is_err(), "{url}");
        }
    }

    #[test]
    fn compares_only_build_numbers() {
        let release = release_with(URL, Some("a".repeat(64))).unwrap();
        let is_newer_than = |version: &str| release.is_newer_than(&version.parse().unwrap());
        let commit = "14d9a4189f058d8736339b06ff2340101eaea5af";
        assert!(is_newer_than(&format!("1.33.0+dev.9.{commit}")));
        assert!(is_newer_than(&format!("1.34.0+dev.56.{commit}")));
        assert!(!is_newer_than(&format!("1.33.0+dev.57.{commit}")));
        assert!(!is_newer_than(&format!("1.32.0+dev.58.{commit}")));
        assert!(!is_newer_than("1.33.0+57"));
        assert_eq!(
            build_number(&format!("1.33.0+dev.{commit}").parse().unwrap()),
            None
        );
    }

    #[test]
    fn rejects_other_tags() {
        for tag in [
            "v1.33.0",
            "personal-1.33.0",
            "personal-57",
            "personal-1.33.0-x",
        ] {
            assert!(parse_tag(tag).is_err(), "{tag}");
        }
    }

    #[test]
    fn keeps_only_a_verified_download() {
        smol::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let mut release = release_with(URL, Some("a".repeat(64))).unwrap();
            release.sha256 = format!("{:X}", Sha256::digest(b"installer"));
            release.installer = directory.path().join("Zed-Personal-Setup-x64-57.exe");
            let old = directory.path().join("Zed-Personal-Setup-x64-56.exe");
            std::fs::write(&old, "old").unwrap();

            std::fs::write(release.partial_download(), "damaged").unwrap();
            assert!(release.finish_download().await.is_err());
            assert!(!release.partial_download().exists());
            assert!(!release.is_downloaded().await);

            std::fs::write(release.partial_download(), "installer").unwrap();
            release.finish_download().await.unwrap();
            assert!(release.is_downloaded().await);

            release.remove_other_downloads().await.unwrap();
            assert!(!old.exists());
            assert!(release.installer.exists());
        });
    }

    #[test]
    fn installer_updates_and_reopens_this_copy() {
        let arguments = installation(Path::new("updates"))
            .installer_arguments()
            .unwrap();
        let executable = Path::new("Zed Personal").join("ZedPersonal.exe");
        assert!(arguments.contains(&"/DIR=Zed Personal".into()));
        assert!(arguments.contains(&format!("/RELAUNCH={}", executable.display()).into()));
    }
}
