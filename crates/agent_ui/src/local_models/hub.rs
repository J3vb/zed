use super::{Fit, HUB_RESULT_LIMIT, HUGGING_FACE_URL, Hardware};
use anyhow::{Context as _, Result};
use futures::AsyncReadExt as _;
use http_client::{AsyncBody, HttpClient};
use serde::Deserialize;
use url::Url;

const MAX_HUB_JSON_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub(crate) struct HubModel {
    pub id: String,
    #[serde(default)]
    pub gguf: Option<HubModelFacts>,
    #[serde(default)]
    pub downloads: Option<u64>,
    /// `false`, or how access is granted.
    #[serde(default)]
    pub(super) gated: Option<serde_json::Value>,
    #[serde(default)]
    pub(super) pipeline_tag: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub(crate) struct HubModelFacts {
    /// The number of parameters.
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub architecture: Option<String>,
    #[serde(default)]
    pub context_length: Option<u64>,
}

impl HubModel {
    pub fn is_gated(&self) -> bool {
        self.gated
            .as_ref()
            .is_some_and(|gated| !gated.is_null() && *gated != serde_json::Value::Bool(false))
    }

    pub(super) fn can_chat(&self) -> bool {
        self.pipeline_tag.as_deref().is_none_or(|tag| {
            matches!(
                tag,
                "text-generation"
                    | "image-text-to-text"
                    | "audio-text-to-text"
                    | "video-text-to-text"
                    | "any-to-any"
            )
        })
    }

    /// The approximate size at Q4_K_M, about 0.61 bytes per parameter.
    pub fn estimated_size(&self) -> Option<u64> {
        let parameters = self.gguf.as_ref()?.total?;
        Some(parameters / 100 * 61)
    }
}

/// One quantization of a model, possibly split over several files.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ModelVersion {
    pub tag: String,
    pub size: u64,
}

async fn get_json<T: for<'a> Deserialize<'a>>(client: &dyn HttpClient, url: &Url) -> Result<T> {
    let mut response = client
        .get(url.as_str(), AsyncBody::default(), true)
        .await
        .context("Couldn't reach Hugging Face")?;
    let mut body_bytes = Vec::new();
    response
        .body_mut()
        .take(MAX_HUB_JSON_BYTES + 1)
        .read_to_end(&mut body_bytes)
        .await?;
    anyhow::ensure!(
        body_bytes.len() as u64 <= MAX_HUB_JSON_BYTES,
        "Hugging Face response exceeded maximum allowed size"
    );
    anyhow::ensure!(
        response.status().is_success(),
        "Hugging Face answered with {}",
        response.status()
    );
    serde_json::from_slice(&body_bytes).context("Couldn't read the answer from Hugging Face")
}

pub(crate) async fn search_hub(client: &dyn HttpClient, query: &str) -> Result<Vec<HubModel>> {
    let mut url = Url::parse(HUGGING_FACE_URL)?.join("api/models")?;
    url.query_pairs_mut()
        .append_pair("filter", "gguf")
        .append_pair("sort", "trendingScore")
        .append_pair("limit", HUB_RESULT_LIMIT)
        .append_pair("expand[]", "gguf")
        .append_pair("expand[]", "downloads")
        .append_pair("expand[]", "gated")
        .append_pair("expand[]", "pipeline_tag");
    if !query.is_empty() {
        url.query_pairs_mut().append_pair("search", query);
    }
    let mut models = get_json::<Vec<HubModel>>(client, &url).await?;
    models.retain(HubModel::can_chat);
    Ok(models)
}

pub(crate) async fn fetch_versions(
    client: &dyn HttpClient,
    repository: &str,
) -> Result<Vec<ModelVersion>> {
    let Some((user, repo)) = repository
        .split_once('/')
        .filter(|_| is_hub_repository(repository))
    else {
        anyhow::bail!("The model has an invalid name");
    };
    let mut url = Url::parse(HUGGING_FACE_URL)?;
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid Hugging Face base URL"))?
        .extend(["api", "models", user, repo, "tree", "main"]);
    url.query_pairs_mut().append_pair("recursive", "true");
    Ok(versions_from_files(
        &get_json::<Vec<HubFile>>(client, &url).await?,
    ))
}

#[derive(Debug, Deserialize)]
pub(super) struct HubFile {
    pub(super) path: String,
    #[serde(default)]
    pub(super) size: u64,
}

/// Groups a repository's files the way llama.cpp resolves `user/repo:TAG`: the
/// tag is the last part of the file name, and add-on files are not models.
pub(super) fn versions_from_files(files: &[HubFile]) -> Vec<ModelVersion> {
    let mut versions = Vec::<(String, ModelVersion)>::new();
    for file in files {
        let Some(stem) = file.path.strip_suffix(".gguf") else {
            continue;
        };
        let name = stem.rsplit('/').next().unwrap_or(stem);
        if ["imatrix", "mmproj", "mtp-", "dflash-", "eagle3-", "dspark-"]
            .iter()
            .any(|add_on| name.contains(add_on))
        {
            continue;
        }
        let model = strip_shard_suffix(stem);
        let Some((_, tag)) = model.rsplit_once(['-', '.']) else {
            continue;
        };
        if tag.is_empty()
            || !tag
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_')
        {
            continue;
        }
        let tag = tag.to_ascii_uppercase();
        match versions.iter_mut().find(|(_, version)| version.tag == tag) {
            Some((existing_model, version)) if existing_model == model => {
                version.size = version.size.saturating_add(file.size);
            }
            // llama.cpp picks the first model with a tag, so others can't be chosen.
            Some(_) => {}
            None => versions.push((
                model.to_string(),
                ModelVersion {
                    tag,
                    size: file.size,
                },
            )),
        }
    }
    let mut versions = versions
        .into_iter()
        .map(|(_, version)| version)
        .collect::<Vec<_>>();
    versions.sort_by_key(|version| version.size);
    versions
}

/// Removes the `-00001-of-00003` that marks one file of a split model.
fn strip_shard_suffix(stem: &str) -> &str {
    let is_number = |part: &str| part.len() == 5 && part.bytes().all(|byte| byte.is_ascii_digit());
    stem.rsplit_once("-of-")
        .filter(|(_, count)| is_number(count))
        .and_then(|(rest, _)| rest.rsplit_once('-'))
        .filter(|(_, index)| is_number(index))
        .map_or(stem, |(model, _)| model)
}

/// Picks Q4_K_M when it runs here, else the closest version that does.
pub(crate) fn default_version<'a>(
    versions: &'a [ModelVersion],
    hardware: Option<&Hardware>,
) -> Option<&'a ModelVersion> {
    let runnable = versions
        .iter()
        .filter(|version| hardware.is_none_or(|hardware| hardware.fit(version.size) != Fit::TooBig))
        .collect::<Vec<_>>();
    runnable
        .iter()
        .find(|version| version.tag == "Q4_K_M")
        .or_else(|| {
            runnable
                .iter()
                .find(|version| version.tag.starts_with("Q4"))
        })
        .or_else(|| {
            runnable
                .iter()
                .min_by_key(|version| quantization_bits(&version.tag).abs_diff(4))
        })
        .copied()
        .or_else(|| versions.first())
}

fn quantization_bits(tag: &str) -> u32 {
    tag.chars()
        .find_map(|character| character.to_digit(10))
        .unwrap_or(16)
}

pub(crate) fn is_hub_repository(name: &str) -> bool {
    name.split_once('/').is_some_and(|(user, repository)| {
        !user.is_empty()
            && user.len() <= 64
            && !repository.is_empty()
            && repository.len() <= 96
            && !repository.contains('/')
            && !repository.ends_with(".gguf")
            && !user.starts_with('.')
            && !user.ends_with('.')
            && !repository.starts_with('.')
            && !repository.ends_with('.')
            && !name.contains("..")
            && name.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '/' | '-' | '_' | '.')
            })
    })
}

pub(crate) fn is_valid_hub_download_id(model: &str) -> bool {
    model.rsplit_once(':').is_some_and(|(repository, tag)| {
        is_hub_repository(repository)
            && !tag.is_empty()
            && tag.len() <= 48
            && !tag.starts_with('.')
            && !tag.contains("..")
            && tag.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.')
            })
    })
}
