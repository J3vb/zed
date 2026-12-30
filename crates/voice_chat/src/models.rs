//! The speech models: which files they are, and downloading them once.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context as _, Result};
use github_releases::{AssetKind, ServerAsset, download_server_asset};
use gpui::BackgroundExecutor;
use http_client::HttpClient;

/// Total size of the downloads, for showing progress.
pub const DOWNLOAD_BYTES: u64 = LISTENING.bytes + SPEAKING.bytes + TURN_DETECTION.bytes;

struct Download {
    /// Folder inside the voice folder. Changing a model needs a new name.
    folder: &'static str,
    url: &'static str,
    sha256: &'static str,
    bytes: u64,
    file_name: Option<&'static str>,
    /// Archives hold one folder with this name.
    inner_folder: &'static str,
    required_files: &'static [&'static str],
}

const LISTENING: Download = Download {
    folder: "parakeet-tdt-0.6b-v3-int8",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
    sha256: "45894326b0394a80b928be7f80dad937e94275acd0ebbd8de356c95f4d539f9d",
    bytes: 488_140_948,
    file_name: None,
    inner_folder: "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8",
    required_files: &[
        "encoder.int8.onnx",
        "encoder.int8.weights",
        "decoder.int8.onnx",
        "joiner.int8.onnx",
        "tokens.txt",
    ],
};

const SPEAKING: Download = Download {
    folder: "supertonic-3-int8",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/sherpa-onnx-supertonic-3-tts-int8-2026-05-11.tar.bz2",
    sha256: "82fa96f91c4ef8abaae3a14a3f4153facf88bed821d1f7331cec2700f432c427",
    bytes: 128_774_318,
    file_name: None,
    inner_folder: "sherpa-onnx-supertonic-3-tts-int8-2026-05-11",
    required_files: &[
        "duration_predictor.int8.onnx",
        "text_encoder.int8.onnx",
        "vector_estimator.int8.onnx",
        "vocoder.int8.onnx",
        "tts.json",
        "unicode_indexer.bin",
        "voice.bin",
    ],
};

const TURN_DETECTION: Download = Download {
    folder: "silero-vad",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx",
    sha256: "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6",
    bytes: 643_854,
    file_name: Some("silero_vad.onnx"),
    inner_folder: "",
    required_files: &["silero_vad.onnx"],
};

const DOWNLOADS: [&Download; 3] = [&TURN_DETECTION, &SPEAKING, &LISTENING];

impl Download {
    fn directory(&self, root: &Path) -> PathBuf {
        root.join(self.folder).join(self.inner_folder)
    }

    fn is_installed(&self, root: &Path) -> bool {
        let directory = self.directory(root);
        self.required_files
            .iter()
            .all(|file| directory.join(file).is_file())
    }
}

#[derive(Clone, Debug)]
pub struct VoiceModels {
    root: PathBuf,
}

impl VoiceModels {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn in_data_dir() -> Self {
        Self::new(paths::data_dir().join("voice"))
    }

    pub fn is_installed(&self) -> bool {
        DOWNLOADS
            .iter()
            .all(|download| download.is_installed(&self.root))
    }

    /// Download size of the models that are already here.
    pub fn installed_bytes(&self) -> u64 {
        DOWNLOADS
            .iter()
            .filter(|download| download.is_installed(&self.root))
            .map(|download| download.bytes)
            .sum()
    }

    pub async fn install(
        &self,
        http_client: Arc<dyn HttpClient>,
        executor: BackgroundExecutor,
    ) -> Result<()> {
        let root = self.root.clone();
        executor
            .spawn(async move {
                std::fs::create_dir_all(&root).with_context(|| format!("creating {root:?}"))
            })
            .await?;
        for download in DOWNLOADS {
            if download.is_installed(&self.root) {
                continue;
            }
            let asset = match download.file_name {
                Some(file_name) => ServerAsset::RawBinary(file_name.into()),
                None => ServerAsset::Archive(AssetKind::TarBz2),
            };
            download_server_asset(
                &executor,
                http_client.clone(),
                download.url,
                Some(download.sha256),
                &self.root.join(download.folder),
                asset,
            )
            .await
            .context("Couldn't download the speech models")?;
            anyhow::ensure!(
                download.is_installed(&self.root),
                "The speech model download is incomplete"
            );
        }
        Ok(())
    }

    pub fn remove(&self) -> Result<()> {
        if !self.root.exists() {
            return Ok(());
        }
        std::fs::remove_dir_all(&self.root)
            .with_context(|| format!("Couldn't remove {}", self.root.display()))
    }

    pub(crate) fn listening(&self, file: &str) -> Option<String> {
        path_string(LISTENING.directory(&self.root).join(file))
    }

    pub(crate) fn speaking(&self, file: &str) -> Option<String> {
        path_string(SPEAKING.directory(&self.root).join(file))
    }

    pub(crate) fn turn_detection(&self) -> Option<String> {
        path_string(TURN_DETECTION.directory(&self.root).join("silero_vad.onnx"))
    }
}

fn path_string(path: PathBuf) -> Option<String> {
    path.into_os_string().into_string().ok()
}
