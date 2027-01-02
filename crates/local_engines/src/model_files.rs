//! Finds the files of the models that llama.cpp knows.

use std::path::{Path, PathBuf};

use llama_cpp::ModelEntry;

/// The file that llama.cpp would load for this model.
pub fn model_file(entry: &ModelEntry) -> Option<PathBuf> {
    let arguments = &entry.status.as_ref()?.args;
    let value_of = |name: &str| {
        let position = arguments.iter().position(|argument| argument == name)?;
        arguments.get(position + 1)
    };
    if let Some(path) = value_of("--model") {
        return Some(PathBuf::from(path));
    }
    let (repository, tag) = value_of("--hf-repo")?.rsplit_once(':')?;
    hub_folders()
        .iter()
        .find_map(|folder| file_in_hub(folder, repository, tag))
}

/// The folder that llama.cpp downloads models to.
pub fn download_folder() -> Option<PathBuf> {
    hub_folders().into_iter().next()
}

/// The places where llama.cpp keeps what it downloads, in its own order.
fn hub_folders() -> Vec<PathBuf> {
    let variable = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    [
        variable("LLAMA_CACHE"),
        variable("HF_HUB_CACHE"),
        variable("HUGGINGFACE_HUB_CACHE"),
        variable("HF_HOME").map(|home| home.join("hub")),
        variable("XDG_CACHE_HOME").map(|cache| cache.join("huggingface").join("hub")),
        Some(
            paths::home_dir()
                .join(".cache")
                .join("huggingface")
                .join("hub"),
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn file_in_hub(hub: &Path, repository: &str, tag: &str) -> Option<PathBuf> {
    let folder = hub.join(format!("models--{}", repository.replace('/', "--")));
    let revision = std::fs::read_to_string(folder.join("refs").join("main")).ok()?;
    let mut folders = vec![folder.join("snapshots").join(revision.trim())];
    let mut files = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if has_tag(&path, tag) {
                files.push(path);
            }
        }
    }
    // The first part of a split model.
    files.sort();
    files.into_iter().next()
}

fn has_tag(path: &Path, tag: &str) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let Some(stem) = name.strip_suffix(".gguf") else {
        return false;
    };
    let is_add_on = ["mmproj", "imatrix", "mtp-", "dflash-", "eagle3-", "dspark-"]
        .iter()
        .any(|add_on| stem.contains(add_on));
    let stem = match is_split(path).then(|| stem.rsplitn(4, '-').nth(3)) {
        Some(Some(model)) => model,
        _ => stem,
    };
    !is_add_on
        && stem
            .rsplit(['-', '.'])
            .next()
            .is_some_and(|found| found.eq_ignore_ascii_case(tag))
}

/// Whether the model is divided over files like `model-00001-of-00003.gguf`.
pub(crate) fn is_split(path: &Path) -> bool {
    let is_number = |part: Option<&str>| {
        part.is_some_and(|part| {
            part.len() == 5 && part.chars().all(|character| character.is_ascii_digit())
        })
    };
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| {
            let mut parts = stem.rsplit('-');
            is_number(parts.next()) && parts.next() == Some("of") && is_number(parts.next())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_downloaded_models() {
        let hub = tempfile::tempdir().unwrap();
        let folder = hub.path().join("models--acme--Tiny-GGUF");
        let snapshot = folder.join("snapshots").join("abc");
        std::fs::create_dir_all(snapshot.join("big")).unwrap();
        std::fs::create_dir_all(folder.join("refs")).unwrap();
        std::fs::write(folder.join("refs").join("main"), "abc").unwrap();
        for name in [
            "Tiny-Q8_0.gguf",
            "mmproj-Q8_0.gguf",
            "big/Tiny-BF16-00001-of-00002.gguf",
            "big/Tiny-BF16-00002-of-00002.gguf",
        ] {
            std::fs::write(snapshot.join(name), "").unwrap();
        }
        let find = |tag| file_in_hub(hub.path(), "acme/Tiny-GGUF", tag);
        assert_eq!(find("q8_0"), Some(snapshot.join("Tiny-Q8_0.gguf")));
        let split = find("BF16").unwrap();
        assert!(split.ends_with("Tiny-BF16-00001-of-00002.gguf"));
        assert!(is_split(&split));
        assert_eq!(find("Q4_K_M"), None);
    }
}
