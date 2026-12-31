//! Chat templates for models whose own file has one without tools.
//!
//! llama.cpp decides from the template inside a GGUF file whether a model can use
//! tools. Some converted files only carry a small template for plain text, which
//! turns tools off for a model that was trained to use them.

use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail, ensure};
use collections::BTreeMap;
use util::ResultExt as _;

/// Longer than any real key or template, so that a damaged file can't use up memory.
const MAX_STRING_LENGTH: u64 = 4 * 1024 * 1024;

#[derive(Debug, PartialEq)]
pub(crate) struct ChatTemplate {
    architecture: &'static str,
    pub file_name: &'static str,
    pub content: &'static str,
    /// Text that every template with tools for this architecture contains.
    tool_marker: &'static str,
}

/// Files that llama.cpp loads next to a model instead of as a model.
const COMPANION_PREFIXES: &[&str] = &["mtp-", "dspark-", "dflash-"];

const TEMPLATES: &[ChatTemplate] = &[ChatTemplate {
    architecture: "nemochonk",
    file_name: "nemochonk.jinja",
    content: include_str!("../chat_templates/nemochonk.jinja"),
    tool_marker: "[TOOL_CALLS]",
}];

/// The models in `models_dir` that need another template, by the name that
/// llama.cpp gives them.
pub(crate) fn templates_for_models_in(
    models_dir: &Path,
) -> Result<BTreeMap<String, &'static ChatTemplate>> {
    let mut templates = BTreeMap::default();
    for entry in std::fs::read_dir(models_dir)? {
        let Some((name, file)) = entry
            .map_err(Into::into)
            .and_then(|entry| model_file(&entry.path()))
            .log_err()
            .flatten()
        else {
            continue;
        };
        let template = replacement_template(&file)
            .with_context(|| format!("Couldn't read the chat template of {}", file.display()))
            .log_err()
            .flatten();
        if let Some(template) = template {
            templates.insert(name, template);
        }
    }
    Ok(templates)
}

/// Finds a model the way llama.cpp does: a loose file, or a folder with one model.
fn model_file(path: &Path) -> Result<Option<(String, PathBuf)>> {
    if !path.is_dir() {
        let name = model_file_name(path).and_then(|name| name.strip_suffix(".gguf"));
        return Ok(name.map(|name| (name.to_string(), path.to_path_buf())));
    }
    let Some(folder_name) = path.file_name().and_then(|name| name.to_str()) else {
        return Ok(None);
    };
    let mut model = None;
    for entry in std::fs::read_dir(path)? {
        let file = entry?.path();
        let Some(name) = model_file_name(&file) else {
            continue;
        };
        let is_first_part = name.contains("-00001-of-");
        if is_first_part || model.is_none() && !name.contains("-of-") {
            model = Some(file);
        }
        if is_first_part {
            break;
        }
    }
    Ok(model.map(|file| (folder_name.to_string(), file)))
}

fn model_file_name(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let is_companion = name.contains("mmproj")
        || COMPANION_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix));
    (name.ends_with(".gguf") && !is_companion && path.is_file()).then_some(name)
}

fn replacement_template(path: &Path) -> Result<Option<&'static ChatTemplate>> {
    let metadata = read_metadata(BufReader::new(File::open(path)?))?;
    Ok(TEMPLATES.iter().find(|template| {
        metadata.architecture.as_deref() == Some(template.architecture)
            && !metadata
                .chat_template
                .as_deref()
                .is_some_and(|own| own.contains(template.tool_marker))
    }))
}

#[derive(Debug, Default, PartialEq)]
struct Metadata {
    architecture: Option<String>,
    chat_template: Option<String>,
}

/// Reads the start of a GGUF file: <https://github.com/ggml-org/ggml/blob/master/docs/gguf.md>.
fn read_metadata(mut reader: impl BufRead + Seek) -> Result<Metadata> {
    let mut magic = [0; 4];
    reader.read_exact(&mut magic)?;
    ensure!(&magic == b"GGUF", "This is not a GGUF file");
    let version = read_u32(&mut reader)?;
    ensure!(
        matches!(version, 2 | 3),
        "GGUF version {version} is unknown"
    );
    let _tensor_count = read_u64(&mut reader)?;
    let entry_count = read_u64(&mut reader)?;

    let mut metadata = Metadata::default();
    for _ in 0..entry_count {
        let key = read_string(&mut reader)?;
        let value_type = read_u32(&mut reader)?;
        match (key.as_str(), value_type) {
            ("general.architecture", STRING) => {
                let architecture = read_string(&mut reader)?;
                let has_template = TEMPLATES
                    .iter()
                    .any(|template| template.architecture == architecture);
                metadata.architecture = Some(architecture);
                if !has_template {
                    break;
                }
            }
            ("tokenizer.chat_template", STRING) => {
                metadata.chat_template = Some(read_string(&mut reader)?);
            }
            _ => skip_value(&mut reader, value_type)?,
        }
        if metadata.architecture.is_some() && metadata.chat_template.is_some() {
            break;
        }
    }
    Ok(metadata)
}

const STRING: u32 = 8;
const ARRAY: u32 = 9;

fn skip_value(reader: &mut (impl BufRead + Seek), value_type: u32) -> Result<()> {
    match value_type {
        STRING => skip_string(reader),
        ARRAY => {
            let item_type = read_u32(reader)?;
            let count = read_u64(reader)?;
            if item_type == STRING {
                for _ in 0..count {
                    skip_string(reader)?;
                }
                Ok(())
            } else {
                let length = count
                    .checked_mul(scalar_size(item_type)?)
                    .context("A list in the GGUF file is too long")?;
                skip(reader, length)
            }
        }
        scalar => skip(reader, scalar_size(scalar)?),
    }
}

fn scalar_size(value_type: u32) -> Result<u64> {
    Ok(match value_type {
        0 | 1 | 7 => 1,
        2 | 3 => 2,
        4..=6 => 4,
        10..=12 => 8,
        _ => bail!("GGUF value type {value_type} is unknown"),
    })
}

fn skip_string(reader: &mut (impl BufRead + Seek)) -> Result<()> {
    let length = read_u64(reader)?;
    skip(reader, length)
}

fn skip(reader: &mut (impl BufRead + Seek), length: u64) -> Result<()> {
    // Unlike `seek`, this keeps what is already buffered.
    reader.seek_relative(i64::try_from(length)?)?;
    Ok(())
}

fn read_string(reader: &mut impl Read) -> Result<String> {
    let length = read_u64(reader)?;
    ensure!(
        length <= MAX_STRING_LENGTH,
        "A text in the GGUF file is too long"
    );
    let mut bytes = Vec::new();
    reader.take(length).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == length,
        "The GGUF file stops in the middle of a text"
    );
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_u32(reader: &mut impl Read) -> Result<u32> {
    let mut bytes = [0; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64(reader: &mut impl Read) -> Result<u64> {
    let mut bytes = [0; 8];
    reader.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const PLAIN_TEMPLATE: &str = "[SYSTEM_PROMPT]{{ messages }}[INST]";

    fn text(value: &str) -> Vec<u8> {
        let mut bytes = (value.len() as u64).to_le_bytes().to_vec();
        bytes.extend(value.as_bytes());
        bytes
    }

    pub(crate) fn gguf(architecture: &str, chat_template: Option<&str>) -> Vec<u8> {
        let mut entries = vec![
            [
                text("general.architecture"),
                STRING.to_le_bytes().to_vec(),
                text(architecture),
            ]
            .concat(),
            [
                text("general.file_type"),
                4u32.to_le_bytes().to_vec(),
                15u32.to_le_bytes().to_vec(),
            ]
            .concat(),
            [
                text("tokenizer.ggml.tokens"),
                ARRAY.to_le_bytes().to_vec(),
                STRING.to_le_bytes().to_vec(),
                2u64.to_le_bytes().to_vec(),
                text("<s>"),
                text("</s>"),
            ]
            .concat(),
            [
                text("tokenizer.ggml.scores"),
                ARRAY.to_le_bytes().to_vec(),
                6u32.to_le_bytes().to_vec(),
                3u64.to_le_bytes().to_vec(),
                vec![0; 12],
            ]
            .concat(),
        ];
        if let Some(chat_template) = chat_template {
            entries.push(
                [
                    text("tokenizer.chat_template"),
                    STRING.to_le_bytes().to_vec(),
                    text(chat_template),
                ]
                .concat(),
            );
        }
        let mut file = b"GGUF".to_vec();
        file.extend(3u32.to_le_bytes());
        file.extend(0u64.to_le_bytes());
        file.extend((entries.len() as u64).to_le_bytes());
        file.extend(entries.concat());
        file
    }

    #[test]
    fn finds_models_whose_template_has_no_tools() {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, content: Vec<u8>| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write("split/mmproj-BF16.gguf", b"not a model".to_vec());
        write("split/model-00002-of-00002.gguf", gguf("nemochonk", None));
        write(
            "split/model-00001-of-00002.gguf",
            gguf("nemochonk", Some(PLAIN_TEMPLATE)),
        );
        write("loose.gguf", gguf("nemochonk", None));
        write(
            "complete/model.gguf",
            gguf("nemochonk", Some("[TOOL_CALLS]{{ call }}")),
        );
        write("complete/mtp-model.gguf", gguf("nemochonk", None));
        write("other/model.gguf", gguf("llama", Some(PLAIN_TEMPLATE)));
        write("broken/model.gguf", b"GGUF\x03\0".to_vec());
        write("empty/readme.txt", Vec::new());

        let templates = templates_for_models_in(dir.path()).unwrap();
        assert_eq!(templates.keys().collect::<Vec<_>>(), ["loose", "split"]);
    }

    #[test]
    fn reads_past_other_values() {
        let read = |file: Vec<u8>| read_metadata(std::io::Cursor::new(file));
        assert_eq!(
            read(gguf("nemochonk", Some(PLAIN_TEMPLATE))).unwrap(),
            Metadata {
                architecture: Some("nemochonk".into()),
                chat_template: Some(PLAIN_TEMPLATE.into()),
            }
        );
        assert!(read(b"PK\x03\x04".to_vec()).is_err());
        let mut damaged = gguf("nemochonk", None);
        damaged.truncate(40);
        assert!(read(damaged).is_err());
    }

    #[test]
    fn replacement_templates_have_tools() {
        for template in TEMPLATES {
            assert!(template.content.contains(template.tool_marker));
            assert!(template.content.contains("tools"));
        }
    }
}
