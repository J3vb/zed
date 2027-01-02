//! Downloads large files, and goes on where an earlier try stopped.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

use anyhow::{Context as _, Result, ensure};
use futures::{AsyncReadExt as _, AsyncWriteExt as _};
use http_client::{AsyncBody, HttpClient, HttpRequestExt as _, Request, StatusCode};
use parking_lot::Mutex;
use sha2::{Digest as _, Sha256};

/// How far an installation is, for the progress bar.
#[derive(Default)]
pub struct Progress {
    pub received: AtomicU64,
    /// Zero when there is nothing to count.
    pub total: AtomicU64,
    step: Mutex<&'static str>,
}

impl Progress {
    pub fn step(&self) -> &'static str {
        *self.step.lock()
    }

    pub(crate) fn start(&self, step: &'static str, total: u64) {
        *self.step.lock() = step;
        self.received.store(0, Relaxed);
        self.total.store(total, Relaxed);
    }
}

pub(crate) struct Download<'a> {
    pub url: &'a str,
    pub size: u64,
    pub sha256: &'a str,
}

impl Download<'_> {
    /// Saves the file under this path once all of it is there and right.
    pub async fn save(
        &self,
        path: &Path,
        http_client: &Arc<dyn HttpClient>,
        progress: &Progress,
    ) -> Result<()> {
        // Named after its content, so that parts of two versions never mix.
        let mut part = path.as_os_str().to_owned();
        part.push(format!(
            ".{}.part",
            self.sha256.get(..12).unwrap_or(self.sha256)
        ));
        let part = std::path::PathBuf::from(part);
        let mut hasher = Sha256::new();
        let mut received = 0u64;
        let mut buffer = vec![0; 1024 * 1024];
        if let Ok(mut existing) = async_fs::File::open(&part).await {
            loop {
                let count = existing.read(&mut buffer).await?;
                if count == 0 {
                    break;
                }
                hasher.update(buffer.get(..count).unwrap_or_default());
                received += count as u64;
                progress.received.store(received, Relaxed);
            }
        }
        if received > self.size {
            async_fs::remove_file(&part).await?;
            hasher = Sha256::new();
            received = 0;
        }
        if received < self.size {
            let request = Request::builder()
                .uri(self.url)
                .follow_redirects(http_client::RedirectPolicy::FollowAll)
                .header("Range", format!("bytes={received}-"))
                .body(AsyncBody::empty())?;
            let mut response = http_client
                .send(request)
                .await
                .context("Couldn't start the download")?;
            let goes_on = response.status() == StatusCode::PARTIAL_CONTENT;
            ensure!(
                goes_on || response.status().is_success(),
                "The download failed with {}",
                response.status()
            );
            if !goes_on {
                hasher = Sha256::new();
                received = 0;
            }
            let mut options = async_fs::OpenOptions::new();
            if goes_on {
                options.create(true).append(true);
            } else {
                options.create(true).write(true).truncate(true);
            }
            let mut file = options.open(&part).await?;
            loop {
                let count = response
                    .body_mut()
                    .read(&mut buffer)
                    .await
                    .context("The download stopped. Try again to go on with it.")?;
                if count == 0 {
                    break;
                }
                let bytes = buffer.get(..count).unwrap_or_default();
                received += count as u64;
                ensure!(
                    received <= self.size,
                    "The download is longer than expected"
                );
                hasher.update(bytes);
                file.write_all(bytes)
                    .await
                    .context("Couldn't save the download")?;
                progress.received.store(received, Relaxed);
            }
            file.flush().await?;
            file.sync_all().await?;
        }
        ensure!(
            received == self.size,
            "The download stopped halfway. Try again to go on with it."
        );
        if format!("{:x}", hasher.finalize()) != self.sha256 {
            async_fs::remove_file(&part).await?;
            anyhow::bail!("The download was damaged. Try again.");
        }
        async_fs::rename(&part, path).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_client::{FakeHttpClient, Response};

    fn server(content: &'static [u8]) -> Arc<dyn HttpClient> {
        FakeHttpClient::create(move |request| async move {
            let start = request
                .headers()
                .get("range")
                .and_then(|range| range.to_str().ok())
                .and_then(|range| range.strip_prefix("bytes=")?.strip_suffix('-'))
                .and_then(|start| start.parse::<usize>().ok())
                .unwrap_or(0);
            Ok(Response::builder()
                .status(206)
                .body(AsyncBody::from(content[start..].to_vec()))?)
        })
    }

    #[test]
    fn a_download_goes_on_and_is_checked() {
        smol::block_on(async {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("model.basalt");
            let content = b"all of the model";
            let sha256 = format!("{:x}", Sha256::digest(content));
            let part = folder
                .path()
                .join(format!("model.basalt.{}.part", &sha256[..12]));
            std::fs::write(&part, &content[..6]).unwrap();
            let progress = Progress::default();
            let download = Download {
                url: "http://files/model",
                size: content.len() as u64,
                sha256: &sha256,
            };
            download
                .save(&path, &server(content), &progress)
                .await
                .unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), content);
            assert!(!part.exists());
            assert_eq!(progress.received.load(Relaxed), content.len() as u64);

            let other = folder.path().join("other.basalt");
            let wrong = "0".repeat(64);
            let download = Download {
                sha256: &wrong,
                ..download
            };
            let error = download
                .save(&other, &server(content), &progress)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("damaged"), "{error}");
            assert!(!other.exists());
        });
    }
}
