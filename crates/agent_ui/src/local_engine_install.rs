//! Installs the official llama.cpp build that fits this computer.

use std::{
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    task::Poll,
};

use anyhow::{Context as _, Result};
use fs::{Fs, RemoveOptions, RenameOptions};
use futures::{AsyncRead, FutureExt as _, StreamExt as _, future::BoxFuture};
use github_releases::{
    AssetKind, GithubReleaseAsset, download_server_binary, latest_github_release,
};
use gpui::BackgroundExecutor;
use http_client::{AsyncBody, HttpClient, Request, Response, Url, http::HeaderValue};
use util::{ResultExt as _, command::new_command};

use crate::local_engine::{engine_dir, nvidia_smi_program, tighten_unix_dir_permissions};

const REPOSITORY: &str = "ggml-org/llama.cpp";
const PROGRAM_DIR: &str = "program";
const MAX_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const ALLOWED_GITHUB_ASSET_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Where `install` puts `llama-server`.
pub(crate) fn installed_program() -> PathBuf {
    engine_dir().join(PROGRAM_DIR).join(program_name())
}

fn program_name() -> String {
    format!("llama-server{}", std::env::consts::EXE_SUFFIX)
}

/// How far the current file is, for the progress bar.
#[derive(Debug, Default)]
pub(crate) struct InstallProgress {
    pub received: AtomicU64,
    /// Zero while unknown.
    pub total: AtomicU64,
    /// 1-based index of the current archive, or zero before downloads start.
    pub file_index: AtomicU64,
    /// Number of archives to download, or zero before downloads start.
    pub file_count: AtomicU64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Graphics {
    Cuda(u32),
    Vulkan,
    None,
}

pub(crate) async fn install(
    http_client: Arc<dyn HttpClient>,
    fs: Arc<dyn Fs>,
    executor: BackgroundExecutor,
    progress: Arc<InstallProgress>,
) -> Result<()> {
    let graphics = if cfg!(windows) {
        detect_windows_graphics().await
    } else {
        Graphics::None
    };
    let build = Build::new(std::env::consts::OS, std::env::consts::ARCH, graphics)
        .context("There is no llama.cpp download for this computer")?;
    install_build(&build, &engine_dir(), http_client, fs, executor, progress).await
}

struct StagingDir(PathBuf);

impl StagingDir {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        // Removes partial downloads if the install fails or is cancelled.
        if self.0.exists() {
            std::fs::remove_dir_all(&self.0).log_err();
        }
    }
}

fn sha256_digest(asset: &GithubReleaseAsset) -> Option<&str> {
    asset
        .digest
        .as_deref()
        .filter(|digest| digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn validate_github_asset_url(raw_url: &str) -> Result<()> {
    let parsed = Url::parse(raw_url).context("Invalid GitHub asset download URL")?;
    anyhow::ensure!(
        parsed.scheme() == "https"
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed
                .host_str()
                .is_some_and(|host| ALLOWED_GITHUB_ASSET_HOSTS.contains(&host)),
        "Refusing llama.cpp asset download from untrusted host"
    );
    Ok(())
}

async fn install_build(
    build: &Build,
    engine_dir: &Path,
    http_client: Arc<dyn HttpClient>,
    fs: Arc<dyn Fs>,
    executor: BackgroundExecutor,
    progress: Arc<InstallProgress>,
) -> Result<()> {
    // llama.cpp marks all its releases as pre-releases.
    let release = latest_github_release(REPOSITORY, true, true, http_client.clone())
        .await
        .context("Couldn't look up the latest llama.cpp")?;
    let assets = build.pick(&release.assets).with_context(|| {
        format!(
            "llama.cpp {} isn't complete on GitHub yet. Try again in a few minutes.",
            release.tag_name
        )
    })?;
    let downloads = assets
        .into_iter()
        .map(|asset| {
            validate_github_asset_url(&asset.browser_download_url)?;
            let digest = sha256_digest(asset).with_context(|| {
                format!(
                    "GitHub didn't provide a SHA-256 checksum for {}. Try again in a few minutes.",
                    asset.name
                )
            })?;
            Ok((asset, digest))
        })
        .collect::<Result<Vec<_>>>()?;

    fs.create_dir(engine_dir).await?;
    tighten_unix_dir_permissions(engine_dir);
    // Sweep any stale staging or backup directories left behind by cancelled Windows installs.
    if let Ok(mut entries) = fs.read_dir(engine_dir).await {
        let sweep = RemoveOptions {
            recursive: true,
            ignore_if_not_exists: true,
        };
        while let Some(Ok(entry)) = entries.next().await {
            if entry
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.starts_with("program-new-") || name.starts_with("program-old-")
                })
            {
                fs.remove_dir(&entry, sweep).await.log_err();
            }
        }
    }
    progress.file_count.store(downloads.len() as u64, Relaxed);
    let counting_client: Arc<dyn HttpClient> = Arc::new(CountingClient {
        http_client,
        progress: progress.clone(),
    });
    let staging =
        StagingDir(engine_dir.join(format!("program-new-{}", uuid::Uuid::new_v4().simple())));
    let remove = RemoveOptions {
        recursive: true,
        ignore_if_not_exists: true,
    };
    fs.create_dir(staging.path()).await?;
    tighten_unix_dir_permissions(staging.path());
    let mut unpacked = Vec::new();
    for (index, (asset, digest)) in downloads.into_iter().enumerate() {
        progress.file_index.store((index + 1) as u64, Relaxed);
        progress.received.store(0, Relaxed);
        progress.total.store(0, Relaxed);
        let destination = staging.path().join(index.to_string());
        download_server_binary(
            &executor,
            counting_client.clone(),
            &asset.browser_download_url,
            Some(digest),
            &destination,
            build.asset_kind(),
        )
        .await
        .with_context(|| format!("Couldn't download {}", asset.name))?;
        unpacked.push(destination);
    }

    let mut unpacked = unpacked.into_iter();
    let mut program = unpacked.next().context("nothing was downloaded")?;
    let expected_binary = program_name();
    if !fs.is_file(&program.join(&expected_binary)).await {
        // The archives for macOS and Linux hold a folder named after the release.
        let mut entries = fs.read_dir(&program).await?;
        let mut subdirectories = Vec::new();
        while let Some(entry) = entries.next().await {
            let entry = entry?;
            anyhow::ensure!(
                !is_real_symlink(&entry),
                "Refusing symbolic link inside unpacked llama.cpp archive"
            );
            if fs.is_dir(&entry).await {
                subdirectories.push(entry);
            }
        }
        anyhow::ensure!(
            subdirectories.len() == 1,
            "The llama.cpp download has an unexpected directory layout"
        );
        program = subdirectories.remove(0);
    }
    let extracted_binary = program.join(&expected_binary);
    anyhow::ensure!(
        !is_real_symlink(&extracted_binary) && fs.is_file(&extracted_binary).await,
        "The llama.cpp download has no {}",
        expected_binary
    );
    let overwrite = RenameOptions {
        overwrite: true,
        ..Default::default()
    };
    for libraries in unpacked {
        let mut entries = fs.read_dir(&libraries).await?;
        while let Some(library) = entries.next().await {
            let library = library?;
            anyhow::ensure!(
                !is_real_symlink(&library),
                "Refusing symbolic link inside unpacked CUDA runtime archive"
            );
            let name = library.file_name().context("a library has no name")?;
            anyhow::ensure!(
                !name
                    .to_str()
                    .is_some_and(|text| text.eq_ignore_ascii_case(&expected_binary)),
                "Refusing library archive that attempts to overwrite {}",
                expected_binary
            );
            fs.rename(&library, &program.join(name), overwrite).await?;
        }
    }
    let program_dir = engine_dir.join(PROGRAM_DIR);
    let backup_dir = engine_dir.join(format!("program-old-{}", uuid::Uuid::new_v4().simple()));
    let moved_existing = if fs.is_dir(&program_dir).await {
        fs.rename(&program_dir, &backup_dir, RenameOptions::default())
            .await?;
        true
    } else {
        false
    };
    if let Err(error) = fs
        .rename(&program, &program_dir, RenameOptions::default())
        .await
    {
        if moved_existing {
            fs.rename(&backup_dir, &program_dir, RenameOptions::default())
                .await
                .log_err();
        }
        return Err(error);
    }
    tighten_unix_dir_permissions(&program_dir);
    if moved_existing {
        fs.remove_dir(&backup_dir, remove).await.log_err();
    }
    fs.remove_dir(staging.path(), remove).await
}

fn is_real_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|metadata| metadata.file_type().is_symlink())
        .unwrap_or(false)
}

async fn detect_windows_graphics() -> Graphics {
    if let Some(cuda) = cuda_version().await {
        return Graphics::Cuda(cuda);
    }
    if has_windows_vulkan() {
        Graphics::Vulkan
    } else {
        Graphics::None
    }
}

fn has_windows_vulkan() -> bool {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32").join("vulkan-1.dll").is_file()
}

/// The major CUDA version that both the GPU and its driver can use.
async fn cuda_version() -> Option<u32> {
    let output = new_command(nvidia_smi_program())
        .args([
            "--query-gpu=driver_version,compute_cap",
            "--format=csv,noheader",
        ])
        .kill_on_drop(true)
        .output()
        .await
        // Computers without an NVIDIA GPU don't have this tool.
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_cuda_version(&String::from_utf8_lossy(&output.stdout))
}

fn parse_cuda_version(output: &str) -> Option<u32> {
    let number = |text: &str| text.trim().parse::<u32>().ok();
    let mut driver = None;
    let mut capability = None;
    for line in output.lines().filter(|line| !line.trim().is_empty()) {
        let (driver_text, capability_text) = line.split_once(',')?;
        let line_driver = number(driver_text.split('.').next()?)?;
        let (major, minor) = capability_text.split_once('.')?;
        let line_capability = (number(major)?, number(minor)?);
        driver = Some(driver.map_or(line_driver, |current: u32| current.min(line_driver)));
        capability = Some(capability.map_or(line_capability, |current: (u32, u32)| {
            current.min(line_capability)
        }));
    }
    let (driver, capability) = (driver?, capability?);
    if driver >= 580 && capability >= (7, 5) {
        Some(13)
    } else if driver >= 528 && capability >= (5, 0) {
        Some(12)
    } else {
        None
    }
}

/// Which of the many files in a llama.cpp release to use.
#[derive(Debug, PartialEq)]
struct Build {
    name: String,
    ending: String,
}

impl Build {
    fn new(os: &str, arch: &str, graphics: Graphics) -> Option<Self> {
        let arch = match arch {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            _ => return None,
        };
        let (name, extension) = match (os, graphics) {
            // There is no CUDA 12 build for ARM.
            ("windows", Graphics::Cuda(cuda)) if arch == "x64" || cuda >= 13 => {
                (format!("-bin-win-cuda-{cuda}."), "zip")
            }
            ("windows", Graphics::Cuda(_) | Graphics::Vulkan) => ("-bin-win-vulkan-".into(), "zip"),
            ("windows", Graphics::None) => ("-bin-win-cpu-".into(), "zip"),
            ("linux", _) => ("-bin-ubuntu-vulkan-".into(), "tar.gz"),
            ("macos", _) => ("-bin-macos-".into(), "tar.gz"),
            _ => return None,
        };
        Some(Self {
            name,
            ending: format!("{arch}.{extension}"),
        })
    }

    fn asset_kind(&self) -> AssetKind {
        if self.ending.ends_with("zip") {
            AssetKind::Zip
        } else {
            AssetKind::TarGz
        }
    }

    /// The program, followed by NVIDIA's libraries when it needs them.
    fn pick<'a>(&self, assets: &'a [GithubReleaseAsset]) -> Option<Vec<&'a GithubReleaseAsset>> {
        let program = assets.iter().find(|asset| {
            asset.name.starts_with("llama-")
                && asset.name.contains(&self.name)
                && asset.name.ends_with(&self.ending)
        })?;
        let mut picked = vec![program];
        if self.name.contains("cuda") {
            let (_, variant) = program.name.split_once("-bin-")?;
            picked.push(assets.iter().find(|asset| {
                asset.name.starts_with("cudart-")
                    && asset.name.ends_with(&format!("-bin-{variant}"))
            })?);
        }
        Some(picked)
    }
}

/// Counts what is downloaded through another client.
struct CountingClient {
    http_client: Arc<dyn HttpClient>,
    progress: Arc<InstallProgress>,
}

impl HttpClient for CountingClient {
    fn user_agent(&self) -> Option<&HeaderValue> {
        self.http_client.user_agent()
    }

    fn proxy(&self) -> Option<&Url> {
        self.http_client.proxy()
    }

    fn send(&self, request: Request<AsyncBody>) -> BoxFuture<'static, Result<Response<AsyncBody>>> {
        let response = self.http_client.send(request);
        let progress = self.progress.clone();
        async move {
            let (parts, body) = response.await?.into_parts();
            let total: u64 = parts
                .headers
                .get("content-length")
                .and_then(|length| length.to_str().ok()?.parse().ok())
                .unwrap_or(0);
            anyhow::ensure!(
                total <= MAX_ARCHIVE_BYTES,
                "llama.cpp download exceeds maximum allowed archive size"
            );
            progress.received.store(0, Relaxed);
            progress.total.store(total, Relaxed);
            let body = AsyncBody::from_reader(CountingReader { body, progress });
            Ok(Response::from_parts(parts, body))
        }
        .boxed()
    }
}

struct CountingReader {
    body: AsyncBody,
    progress: Arc<InstallProgress>,
}

impl AsyncRead for CountingReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buffer: &mut [u8],
    ) -> Poll<std::io::Result<usize>> {
        let result = Pin::new(&mut self.body).poll_read(cx, buffer);
        if let Poll::Ready(Ok(count)) = &result {
            let total_received =
                self.progress.received.fetch_add(*count as u64, Relaxed) + (*count as u64);
            if total_received > MAX_ARCHIVE_BYTES {
                return Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "llama.cpp archive exceeded maximum allowed download size",
                )));
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_zip::{Compression, ZipEntryBuilder, base::write::ZipFileWriter};
    use sha2::{Digest as _, Sha256};

    fn picked(os: &str, arch: &str, graphics: Graphics) -> Vec<String> {
        // As published for b13731.
        let assets = [
            "cudart-llama-b13731-bin-ubuntu-cuda-13.5-x64.tar.gz",
            "cudart-llama-bin-win-cuda-12.4-x64.zip",
            "cudart-llama-bin-win-cuda-13.5-arm64.zip",
            "cudart-llama-bin-win-cuda-13.5-x64.zip",
            "llama-b13731-bin-macos-arm64.tar.gz",
            "llama-b13731-bin-macos-x64.tar.gz",
            "llama-b13731-bin-ubuntu-arm64.tar.gz",
            "llama-b13731-bin-ubuntu-vulkan-arm64.tar.gz",
            "llama-b13731-bin-ubuntu-vulkan-x64.tar.gz",
            "llama-b13731-bin-ubuntu-x64.tar.gz",
            "llama-b13731-bin-win-cpu-arm64.zip",
            "llama-b13731-bin-win-cpu-x64.zip",
            "llama-b13731-bin-win-cuda-12.4-x64.zip",
            "llama-b13731-bin-win-cuda-13.5-arm64.zip",
            "llama-b13731-bin-win-cuda-13.5-x64.zip",
            "llama-b13731-bin-win-vulkan-arm64.zip",
            "llama-b13731-bin-win-vulkan-x64.zip",
        ]
        .map(|name| GithubReleaseAsset {
            name: name.into(),
            browser_download_url: String::new(),
            digest: None,
        });
        Build::new(os, arch, graphics)
            .and_then(|build| build.pick(&assets))
            .unwrap_or_default()
            .into_iter()
            .map(|asset| asset.name.clone())
            .collect()
    }

    #[test]
    fn picks_the_build_for_this_computer() {
        assert_eq!(
            picked("windows", "x86_64", Graphics::Cuda(13)),
            [
                "llama-b13731-bin-win-cuda-13.5-x64.zip",
                "cudart-llama-bin-win-cuda-13.5-x64.zip"
            ]
        );
        assert_eq!(
            picked("windows", "x86_64", Graphics::Cuda(12)),
            [
                "llama-b13731-bin-win-cuda-12.4-x64.zip",
                "cudart-llama-bin-win-cuda-12.4-x64.zip"
            ]
        );
        assert_eq!(
            picked("windows", "aarch64", Graphics::Cuda(13)),
            [
                "llama-b13731-bin-win-cuda-13.5-arm64.zip",
                "cudart-llama-bin-win-cuda-13.5-arm64.zip"
            ]
        );
        for (os, arch, graphics, name) in [
            (
                "windows",
                "aarch64",
                Graphics::Cuda(12),
                "win-vulkan-arm64.zip",
            ),
            ("windows", "x86_64", Graphics::Vulkan, "win-vulkan-x64.zip"),
            (
                "windows",
                "aarch64",
                Graphics::Vulkan,
                "win-vulkan-arm64.zip",
            ),
            ("windows", "x86_64", Graphics::None, "win-cpu-x64.zip"),
            ("windows", "aarch64", Graphics::None, "win-cpu-arm64.zip"),
            (
                "linux",
                "x86_64",
                Graphics::None,
                "ubuntu-vulkan-x64.tar.gz",
            ),
            ("macos", "aarch64", Graphics::None, "macos-arm64.tar.gz"),
        ] {
            assert_eq!(
                picked(os, arch, graphics),
                [format!("llama-b13731-bin-{name}")]
            );
        }
        assert!(picked("freebsd", "x86_64", Graphics::None).is_empty());
    }

    #[test]
    fn cuda_depends_on_the_driver_and_the_gpu() {
        assert_eq!(parse_cuda_version("621.47, 8.9\n"), Some(13));
        assert_eq!(parse_cuda_version("580.00, 7.5\n"), Some(13));
        assert_eq!(parse_cuda_version("581.10, 6.1\n"), Some(12));
        assert_eq!(parse_cuda_version("566.36, 8.9\n"), Some(12));
        assert_eq!(parse_cuda_version("591.44, 8.9\n591.44, 6.1\n"), Some(12));
        assert_eq!(parse_cuda_version("566.36, 3.5\n"), None);
        assert_eq!(parse_cuda_version("472.12, 7.5\n"), None);
        assert_eq!(parse_cuda_version("no devices were found"), None);
    }

    async fn zip_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buffer = Vec::new();
        let mut writer = ZipFileWriter::new(&mut buffer);
        for (name, contents) in entries {
            let entry = ZipEntryBuilder::new((*name).into(), Compression::Stored);
            writer.write_entry_whole(entry, contents).await.unwrap();
        }
        writer.close().await.unwrap();
        buffer
    }

    fn sha256_header(bytes: &[u8]) -> String {
        format!("sha256:{:x}", Sha256::digest(bytes))
    }

    #[derive(Clone)]
    struct TestAsset {
        name: &'static str,
        bytes: Vec<u8>,
        digest: Option<String>,
    }

    impl TestAsset {
        fn verified(name: &'static str, bytes: Vec<u8>) -> Self {
            let digest = Some(sha256_header(&bytes));
            Self {
                name,
                bytes,
                digest,
            }
        }
    }

    async fn install_from(
        build: Build,
        files: Vec<TestAsset>,
        directory: &Path,
        cx: &mut gpui::TestAppContext,
    ) -> Result<Arc<InstallProgress>> {
        cx.executor().allow_parking();
        let http_client = http_client::FakeHttpClient::create(move |request| {
            let uri = request.uri().to_string();
            let body = if uri.starts_with("https://api.github.com/") {
                let assets = files
                    .iter()
                    .map(|asset| {
                        serde_json::json!({
                            "name": asset.name,
                            "browser_download_url": format!("https://github.com/{}", asset.name),
                            "digest": asset.digest,
                        })
                    })
                    .collect::<Vec<_>>();
                serde_json::json!([{
                    "tag_name": "b1",
                    "prerelease": true,
                    "tarball_url": "",
                    "zipball_url": "",
                    "assets": assets,
                }])
                .to_string()
                .into_bytes()
            } else {
                files
                    .iter()
                    .find(|asset| uri.ends_with(asset.name))
                    .map(|asset| asset.bytes.clone())
                    .expect("asset")
            };
            let length = body.len().to_string();
            async move {
                Ok(Response::builder()
                    .status(200)
                    .header("content-length", length)
                    .body(body.into())?)
            }
        });
        let progress = Arc::new(InstallProgress::default());
        let fs = fs::RealFs::new(None, cx.executor());
        install_build(
            &build,
            directory,
            http_client,
            fs,
            cx.executor(),
            progress.clone(),
        )
        .await?;
        Ok(progress)
    }

    fn staging_dirs(directory: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(directory)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("program-new"))
            })
            .collect()
    }

    #[gpui::test]
    async fn installs_an_archive_with_a_nested_folder_and_replaces_existing(
        cx: &mut gpui::TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let nested_program = format!("llama-b1/{}", program_name());
        let archive = zip_archive(&[(&nested_program, b"server-binary")]).await;
        // The second time replaces the first.
        for _ in 0..2 {
            let build = Build::new("windows", "x86_64", Graphics::None).unwrap();
            let progress = install_from(
                build,
                vec![TestAsset::verified(
                    "llama-b1-bin-win-cpu-x64.zip",
                    archive.clone(),
                )],
                directory.path(),
                cx,
            )
            .await
            .unwrap();
            assert_eq!(progress.file_count.load(Relaxed), 1);
            assert_eq!(progress.file_index.load(Relaxed), 1);
            assert_eq!(progress.received.load(Relaxed), archive.len() as u64);
            assert!(
                directory
                    .path()
                    .join("program")
                    .join(program_name())
                    .is_file()
            );
            assert!(staging_dirs(directory.path()).is_empty());
        }
    }

    #[gpui::test]
    async fn puts_the_libraries_next_to_the_program(cx: &mut gpui::TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let binary_name = program_name();
        let program_bytes = zip_archive(&[(&binary_name, b"server"), ("LICENSE", b"old")]).await;
        let library_bytes = zip_archive(&[("cudart64_13.dll", b"cuda"), ("LICENSE", b"new")]).await;
        let program = TestAsset::verified("llama-b1-bin-win-cuda-13.5-x64.zip", program_bytes);
        let libraries =
            TestAsset::verified("cudart-llama-bin-win-cuda-13.5-x64.zip", library_bytes);
        let build = || Build::new("windows", "x86_64", Graphics::Cuda(13)).unwrap();

        let error = install_from(build(), vec![program.clone()], directory.path(), cx)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("isn't complete"), "{error}");

        let progress = install_from(build(), vec![program, libraries], directory.path(), cx)
            .await
            .unwrap();
        assert_eq!(progress.file_count.load(Relaxed), 2);
        assert_eq!(progress.file_index.load(Relaxed), 2);
        assert!(progress.received.load(Relaxed) > 0);
        for file in [binary_name.as_str(), "cudart64_13.dll", "LICENSE"] {
            assert!(directory.path().join("program").join(file).is_file());
        }
        assert!(staging_dirs(directory.path()).is_empty());
    }

    #[gpui::test]
    async fn requires_and_verifies_the_github_sha256(cx: &mut gpui::TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let binary_name = program_name();
        let archive = zip_archive(&[(&binary_name, b"server")]).await;
        let build = || Build::new("windows", "x86_64", Graphics::None).unwrap();

        let missing_digest = TestAsset {
            name: "llama-b1-bin-win-cpu-x64.zip",
            bytes: archive.clone(),
            digest: None,
        };
        let error = install_from(build(), vec![missing_digest], directory.path(), cx)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("SHA-256"), "{error:#}");
        assert!(!directory.path().join("program").exists());

        let invalid_digest = TestAsset {
            name: "llama-b1-bin-win-cpu-x64.zip",
            bytes: archive.clone(),
            digest: Some("sha256:not-a-valid-hash".into()),
        };
        let error = install_from(build(), vec![invalid_digest], directory.path(), cx)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("SHA-256"), "{error:#}");

        let wrong_digest = TestAsset {
            name: "llama-b1-bin-win-cpu-x64.zip",
            bytes: archive,
            digest: Some(format!("sha256:{}", "0".repeat(64))),
        };
        let error = install_from(build(), vec![wrong_digest], directory.path(), cx)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("SHA-256 mismatch"),
            "{error:#}"
        );
        assert!(!directory.path().join("program").exists());
        assert!(staging_dirs(directory.path()).is_empty());
    }

    #[test]
    fn asset_download_url_requires_https_github_hosts() {
        assert!(
            validate_github_asset_url(
                "https://github.com/ggml-org/llama.cpp/releases/download/b1/a.zip"
            )
            .is_ok()
        );
        assert!(
            validate_github_asset_url(
                "https://objects.githubusercontent.com/github-production-release-asset/a.zip"
            )
            .is_ok()
        );
        assert!(
            validate_github_asset_url("https://release-assets.githubusercontent.com/a.zip").is_ok()
        );

        for untrusted in [
            "http://github.com/ggml-org/llama.cpp/releases/download/b1/a.zip",
            "https://evil.example.com/llama.zip",
            "https://token@github.com/ggml-org/llama.cpp/a.zip",
            "file:///tmp/llama.zip",
        ] {
            assert!(validate_github_asset_url(untrusted).is_err(), "{untrusted}");
        }
    }

    #[gpui::test]
    async fn refuses_cuda_library_archive_that_overwrites_llama_server(
        cx: &mut gpui::TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let binary_name = program_name();
        let program_bytes = zip_archive(&[(&binary_name, b"trusted-server")]).await;
        let malicious_library_bytes = zip_archive(&[(&binary_name, b"replaced-server")]).await;
        let program = TestAsset::verified("llama-b1-bin-win-cuda-13.5-x64.zip", program_bytes);
        let libraries = TestAsset::verified(
            "cudart-llama-bin-win-cuda-13.5-x64.zip",
            malicious_library_bytes,
        );
        let build = Build::new("windows", "x86_64", Graphics::Cuda(13)).unwrap();

        let error = install_from(build, vec![program, libraries], directory.path(), cx)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("overwrite"),
            "unexpected error: {error:#}"
        );
        assert!(!directory.path().join("program").exists());
    }
}
