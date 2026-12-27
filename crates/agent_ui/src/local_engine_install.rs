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
use util::command::new_command;

use crate::local_engine::engine_dir;

const REPOSITORY: &str = "ggml-org/llama.cpp";

const PROGRAM_DIR: &str = "program";

/// Where `install` puts `llama-server`.
pub(crate) fn installed_program() -> PathBuf {
    engine_dir().join(PROGRAM_DIR).join(program_name())
}

fn program_name() -> String {
    format!("llama-server{}", std::env::consts::EXE_SUFFIX)
}

/// How far the current file is, for the progress bar.
#[derive(Default)]
pub(crate) struct InstallProgress {
    pub received: AtomicU64,
    /// Zero while unknown.
    pub total: AtomicU64,
}

pub(crate) async fn install(
    http_client: Arc<dyn HttpClient>,
    fs: Arc<dyn Fs>,
    executor: BackgroundExecutor,
    progress: Arc<InstallProgress>,
) -> Result<()> {
    let cuda = match cfg!(windows) {
        true => cuda_version().await,
        false => None,
    };
    let build = Build::new(std::env::consts::OS, std::env::consts::ARCH, cuda)
        .context("There is no llama.cpp download for this computer")?;
    install_build(&build, &engine_dir(), http_client, fs, executor, progress).await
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

    fs.create_dir(engine_dir).await?;
    let http_client: Arc<dyn HttpClient> = Arc::new(CountingClient {
        http_client,
        progress,
    });
    let staging = engine_dir.join("program-new");
    let remove = RemoveOptions {
        recursive: true,
        ignore_if_not_exists: true,
    };
    fs.remove_dir(&staging, remove).await?;
    fs.create_dir(&staging).await?;
    let mut unpacked = Vec::new();
    for (index, asset) in assets.into_iter().enumerate() {
        let destination = staging.join(index.to_string());
        download_server_binary(
            &executor,
            http_client.clone(),
            &asset.browser_download_url,
            asset.digest.as_deref(),
            &destination,
            build.asset_kind(),
        )
        .await
        .context("Couldn't download llama.cpp")?;
        unpacked.push(destination);
    }

    let mut unpacked = unpacked.into_iter();
    let mut program = unpacked.next().context("nothing was downloaded")?;
    if !fs.is_file(&program.join(program_name())).await {
        // The archives for macOS and Linux hold a folder named after the release.
        let mut entries = fs.read_dir(&program).await?;
        program = entries.next().await.context("the download is empty")??;
        anyhow::ensure!(
            fs.is_file(&program.join(program_name())).await,
            "The llama.cpp download has no {}",
            program_name()
        );
    }
    for libraries in unpacked {
        let mut entries = fs.read_dir(&libraries).await?;
        while let Some(library) = entries.next().await {
            let library = library?;
            let name = library.file_name().context("a library has no name")?;
            fs.rename(&library, &program.join(name), RenameOptions::default())
                .await?;
        }
    }
    let program_dir = engine_dir.join(PROGRAM_DIR);
    fs.remove_dir(&program_dir, remove).await?;
    fs.rename(&program, &program_dir, RenameOptions::default())
        .await?;
    fs.remove_dir(&staging, remove).await
}

/// The major CUDA version that both the GPU and its driver can use.
async fn cuda_version() -> Option<u32> {
    let output = new_command("nvidia-smi")
        .args([
            "--query-gpu=driver_version,compute_cap",
            "--format=csv,noheader",
        ])
        .kill_on_drop(true)
        .output()
        .await
        // Computers without an NVIDIA GPU don't have this tool.
        .ok()?;
    parse_cuda_version(&String::from_utf8_lossy(&output.stdout))
}

fn parse_cuda_version(output: &str) -> Option<u32> {
    let number = |text: &str| text.trim().parse::<u32>().ok();
    let (driver, capability) = output.lines().next()?.split_once(',')?;
    let driver = number(driver.split('.').next()?)?;
    let (major, minor) = capability.split_once('.')?;
    let capability = (number(major)?, number(minor)?);
    if driver >= 580 && capability >= (7, 5) {
        Some(13)
    } else if driver >= 528 {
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
    fn new(os: &str, arch: &str, cuda: Option<u32>) -> Option<Self> {
        let arch = match arch {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            _ => return None,
        };
        let (name, extension) = match (os, cuda) {
            // There is no CUDA 12 build for ARM.
            ("windows", Some(cuda)) if arch == "x64" || cuda >= 13 => {
                (format!("-bin-win-cuda-{cuda}."), "zip")
            }
            ("windows", _) => ("-bin-win-vulkan-".into(), "zip"),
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
            let total = parts
                .headers
                .get("content-length")
                .and_then(|length| length.to_str().ok()?.parse().ok())
                .unwrap_or(0);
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
            self.progress.received.fetch_add(*count as u64, Relaxed);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picked(os: &str, arch: &str, cuda: Option<u32>) -> Vec<String> {
        // As published for b12939.
        let assets = [
            "cudart-llama-b12939-bin-ubuntu-cuda-13.5-x64.tar.gz",
            "cudart-llama-bin-win-cuda-12.4-x64.zip",
            "cudart-llama-bin-win-cuda-13.5-arm64.zip",
            "cudart-llama-bin-win-cuda-13.5-x64.zip",
            "llama-b12939-bin-macos-arm64.tar.gz",
            "llama-b12939-bin-macos-x64.tar.gz",
            "llama-b12939-bin-ubuntu-arm64.tar.gz",
            "llama-b12939-bin-ubuntu-vulkan-arm64.tar.gz",
            "llama-b12939-bin-ubuntu-vulkan-x64.tar.gz",
            "llama-b12939-bin-ubuntu-x64.tar.gz",
            "llama-b12939-bin-win-cpu-x64.zip",
            "llama-b12939-bin-win-cuda-12.4-x64.zip",
            "llama-b12939-bin-win-cuda-13.5-arm64.zip",
            "llama-b12939-bin-win-cuda-13.5-x64.zip",
            "llama-b12939-bin-win-vulkan-arm64.zip",
            "llama-b12939-bin-win-vulkan-x64.zip",
        ]
        .map(|name| GithubReleaseAsset {
            name: name.into(),
            browser_download_url: String::new(),
            digest: None,
        });
        Build::new(os, arch, cuda)
            .and_then(|build| build.pick(&assets))
            .unwrap_or_default()
            .into_iter()
            .map(|asset| asset.name.clone())
            .collect()
    }

    #[test]
    fn picks_the_build_for_this_computer() {
        assert_eq!(
            picked("windows", "x86_64", Some(13)),
            [
                "llama-b12939-bin-win-cuda-13.5-x64.zip",
                "cudart-llama-bin-win-cuda-13.5-x64.zip"
            ]
        );
        assert_eq!(
            picked("windows", "x86_64", Some(12)),
            [
                "llama-b12939-bin-win-cuda-12.4-x64.zip",
                "cudart-llama-bin-win-cuda-12.4-x64.zip"
            ]
        );
        assert_eq!(
            picked("windows", "aarch64", Some(13)),
            [
                "llama-b12939-bin-win-cuda-13.5-arm64.zip",
                "cudart-llama-bin-win-cuda-13.5-arm64.zip"
            ]
        );
        for (os, arch, cuda, name) in [
            ("windows", "aarch64", Some(12), "win-vulkan-arm64.zip"),
            ("windows", "x86_64", None, "win-vulkan-x64.zip"),
            ("linux", "x86_64", None, "ubuntu-vulkan-x64.tar.gz"),
            ("macos", "aarch64", None, "macos-arm64.tar.gz"),
        ] {
            assert_eq!(picked(os, arch, cuda), [format!("llama-b12939-bin-{name}")]);
        }
        assert!(picked("freebsd", "x86_64", None).is_empty());
    }

    #[test]
    fn cuda_depends_on_the_driver_and_the_gpu() {
        assert_eq!(parse_cuda_version("591.44, 8.9\n"), Some(13));
        assert_eq!(parse_cuda_version("581.10, 6.1\n"), Some(12));
        assert_eq!(parse_cuda_version("566.36, 8.9\n"), Some(12));
        assert_eq!(parse_cuda_version("472.12, 7.5\n"), None);
        assert_eq!(parse_cuda_version("no devices were found"), None);
    }

    const PROGRAM_TAR: &str = "H4sIAKQFMWsC/+3NMQrCQBQE0H8ULyBmxeh5Vki3NhsTPL6fVGItgvheM8M001q91f21HNpW5qmvU4/PGtJlHLdM75nKS8+9lPPpGLshvmCZ77XnffynRwAAAAAAAAAAAPCLngwZbQEAKAAA";
    const PROGRAM_ZIP: &str = "UEsDBBQAAAAAAAAAIVyDFtyMAQAAAAEAAAAMAAAAbGxhbWEtc2VydmVyeFBLAQIUAxQAAAAAAAAAIVyDFtyMAQAAAAEAAAAMAAAAAAAAAAAAAACAAQAAAABsbGFtYS1zZXJ2ZXJQSwUGAAAAAAEAAQA6AAAAKwAAAAAA";
    const LIBRARY_ZIP: &str = "UEsDBBQAAAAAAAAAIVyDFtyMAQAAAAEAAAAPAAAAY3VkYXJ0NjRfMTMuZGxseFBLAQIUAxQAAAAAAAAAIVyDFtyMAQAAAAEAAAAPAAAAAAAAAAAAAACAAQAAAABjdWRhcnQ2NF8xMy5kbGxQSwUGAAAAAAEAAQA9AAAALgAAAAAA";

    async fn install_from(
        build: Build,
        files: &[(&'static str, &'static str)],
        directory: &Path,
        cx: &mut gpui::TestAppContext,
    ) -> Result<()> {
        cx.executor().allow_parking();
        let files = files.to_vec();
        let http_client = http_client::FakeHttpClient::create(move |request| {
            let uri = request.uri().to_string();
            let body = if uri.starts_with("https://api.github.com/") {
                let assets = files
                    .iter()
                    .map(|(name, _)| {
                        serde_json::json!({
                            "name": name,
                            "browser_download_url": format!("https://github.com/{name}"),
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
                    .find(|(name, _)| uri.ends_with(name))
                    .map(|(_, file)| {
                        base64::Engine::decode(&base64::prelude::BASE64_STANDARD, file)
                            .expect("base64")
                    })
                    .expect("asset")
            };
            async move { Ok(Response::builder().status(200).body(body.into())?) }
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
        assert!(progress.received.load(Relaxed) > 0);
        Ok(())
    }

    #[cfg(unix)]
    #[gpui::test]
    async fn installs_an_archive_with_a_folder(cx: &mut gpui::TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        // The second time replaces the first.
        for _ in 0..2 {
            let build = Build::new("linux", "x86_64", None).unwrap();
            let files = [("llama-b1-bin-ubuntu-vulkan-x64.tar.gz", PROGRAM_TAR)];
            install_from(build, &files, directory.path(), cx)
                .await
                .unwrap();
            assert!(directory.path().join("program/llama-server").is_file());
            assert!(!directory.path().join("program-new").exists());
        }
    }

    #[cfg(unix)]
    #[gpui::test]
    async fn puts_the_libraries_next_to_the_program(cx: &mut gpui::TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let program = ("llama-b1-bin-win-cuda-13.5-x64.zip", PROGRAM_ZIP);
        let libraries = ("cudart-llama-bin-win-cuda-13.5-x64.zip", LIBRARY_ZIP);
        let build = || Build::new("windows", "x86_64", Some(13)).unwrap();
        let error = install_from(build(), &[program], directory.path(), cx)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("isn't complete"), "{error}");
        install_from(build(), &[program, libraries], directory.path(), cx)
            .await
            .unwrap();
        for file in ["llama-server", "cudart64_13.dll"] {
            assert!(directory.path().join("program").join(file).is_file());
        }
    }
}
