//! Model files in Basalt's own format.

use std::{path::PathBuf, sync::Arc};

use anyhow::{Context as _, Result, ensure};
use futures::AsyncReadExt as _;
use http_client::{AsyncBody, HttpClient};
use serde::Deserialize;

use crate::{
    OtherEngine,
    download::{Download, Progress},
    install::engine_dir,
    make_private,
};

const HUB: &str = "https://huggingface.co";
const MAX_LIST_BYTES: u64 = 16 * 1024 * 1024;

/// A model that Basalt can run on one graphics card.
#[derive(Debug, PartialEq, Eq)]
pub struct Pack {
    /// The name of the model, without how it was compressed.
    pub model: &'static str,
    pub repository: &'static str,
    pub file: &'static str,
    /// Rounded, until the download tells it.
    pub gigabytes: u64,
    pub compression: &'static str,
    pub max_context: u64,
}

/// From Basalt's own list of models, for version 0.12.0.
pub const PACKS: [Pack; 1] = [Pack {
    model: "Qwen4-35B-A3B",
    repository: "jesdga/Qwen4-35B-A3B-Basalt",
    file: "Qwen4-35B-A3B-NVFP4.basalt",
    gigabytes: 34,
    compression: "NVFP4",
    max_context: 1_048_576,
}];

/// The file that holds the same model as this one of llama.cpp. A changed version of
/// the model, such as "Uncensored", is another model.
pub fn pack_for(model: &str) -> Option<&'static Pack> {
    let name = model.rsplit(['/', '\\']).next().unwrap_or(model);
    let name = name.split(':').next().unwrap_or(name);
    let name = name.to_ascii_lowercase();
    PACKS.iter().find(|pack| {
        name.strip_prefix(&pack.model.to_ascii_lowercase())
            .is_some_and(|rest| {
                rest.trim_end_matches(".gguf")
                    .split(['-', '_', '.'])
                    .filter(|word| !word.is_empty())
                    .all(is_compression)
            })
    })
}

fn is_compression(word: &str) -> bool {
    let digits_after = |prefix: &str| {
        word.strip_prefix(prefix).is_some_and(|rest| {
            !rest.is_empty() && rest.chars().all(|character| character.is_ascii_digit())
        })
    };
    matches!(
        word,
        "ud" | "gguf" | "imat" | "k" | "s" | "m" | "l" | "xl" | "xs" | "xxs" | "0" | "1"
    ) || ["q", "iq", "f", "bf"].into_iter().any(digits_after)
}

impl Pack {
    pub fn path(&self) -> PathBuf {
        engine_dir(OtherEngine::Basalt)
            .join("models")
            .join(self.file)
    }

    pub fn is_downloaded(&self) -> bool {
        self.path().is_file()
    }

    /// Gets the file from Hugging Face, and goes on where an earlier try stopped.
    pub async fn download(
        &self,
        http_client: Arc<dyn HttpClient>,
        progress: Arc<Progress>,
    ) -> Result<()> {
        progress.start("Looking up the model…", 0);
        let path = self.path();
        let folder = path.parent().context("the file has no folder")?;
        async_fs::create_dir_all(folder).await?;
        make_private(folder);
        let (revision, size, sha256) = self.look_up(HUB, http_client.as_ref()).await?;
        progress.start("Downloading the model", size);
        Download {
            url: &format!("{HUB}/{}/resolve/{revision}/{}", self.repository, self.file),
            size,
            sha256: &sha256,
        }
        .save(&path, &http_client, &progress)
        .await
    }

    /// The version, the size and the checksum of the file.
    async fn look_up(
        &self,
        hub: &str,
        http_client: &dyn HttpClient,
    ) -> Result<(String, u64, String)> {
        #[derive(Deserialize)]
        struct Repository {
            sha: String,
            siblings: Vec<Sibling>,
        }
        #[derive(Deserialize)]
        struct Sibling {
            rfilename: String,
            #[serde(default)]
            lfs: Option<Lfs>,
        }
        #[derive(Deserialize)]
        struct Lfs {
            size: u64,
            sha256: String,
        }

        let mut response = http_client
            .get(
                &format!("{hub}/api/models/{}?blobs=true", self.repository),
                AsyncBody::empty(),
                true,
            )
            .await
            .context("Couldn't reach Hugging Face")?;
        ensure!(
            response.status().is_success(),
            "Hugging Face answered {}",
            response.status()
        );
        let mut text = String::new();
        response
            .body_mut()
            .take(MAX_LIST_BYTES)
            .read_to_string(&mut text)
            .await?;
        let repository: Repository = serde_json::from_str(&text)?;
        let is_hex = |text: &str| text.bytes().all(|byte| byte.is_ascii_hexdigit());
        let file = repository
            .siblings
            .into_iter()
            .find(|sibling| sibling.rfilename == self.file)
            .and_then(|sibling| sibling.lfs)
            .filter(|lfs| lfs.sha256.len() == 64 && is_hex(&lfs.sha256))
            .with_context(|| format!("{} is not on Hugging Face anymore", self.file))?;
        ensure!(
            is_hex(&repository.sha),
            "Hugging Face gave a strange version"
        );
        Ok((repository.sha, file.size, file.sha256.to_ascii_lowercase()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_client::{FakeHttpClient, Response};

    #[test]
    fn only_the_same_model_has_a_pack() {
        for model in [
            "Qwen4-35B-A3B-UD-Q6_K_XL",
            "unsloth/Qwen4-35B-A3B-GGUF:Q6_K_XL",
            "qwen4-35b-a3b-IQ4_XS.gguf",
            "Qwen4-35B-A3B",
        ] {
            assert!(pack_for(model).is_some(), "{model}");
        }
        for model in [
            "Qwen4-35B-A3B-Uncensored-Q6_K",
            "someone/Qwen4-35B-A3B-Coder-GGUF:Q4_K_M",
            "Qwen4-35B",
            "NemoChonk-Nano-95B-Q4_K_M",
        ] {
            assert!(pack_for(model).is_none(), "{model}");
        }
    }

    #[test]
    fn looks_up_the_checksum() {
        let http_client = FakeHttpClient::create(|_| async {
            let list = serde_json::json!({
                "sha": "abc123",
                "siblings": [
                    { "rfilename": "README.md" },
                    { "rfilename": PACKS[0].file, "lfs": { "size": 5, "sha256": "A".repeat(64) } }
                ]
            });
            Ok(Response::new(list.to_string().into()))
        });
        let found = smol::block_on(PACKS[0].look_up("http://hub", http_client.as_ref())).unwrap();
        assert_eq!(found, ("abc123".to_string(), 5, "a".repeat(64)));
    }
}
