//! Reads the shareable preferences of this PC as one JSON value, and writes
//! changes back without touching the rest of the user's files.
//!
//! The value has the shape
//! `{ settings, keymap: { context: { bindings, unbind } }, themes, snippets }`.

use std::{collections::BTreeSet, fs, io::ErrorKind, path::PathBuf};

use anyhow::{Context as _, Result};
use second_brain::{ScanOptions, scan_text};
use serde_json::{Map, Value, json};
use settings_json::{
    append_top_level_array_value_in_json_text, infer_json_indent_size, parse_json_with_comments,
    replace_top_level_array_value_in_json_text, replace_value_in_json_text,
};

use crate::filter;

const MAX_FILE_BYTES: u64 = 1024 * 1024;
const KEYMAP_KINDS: [&str; 2] = ["unbind", "bindings"];

pub(crate) type Change = (Vec<String>, Option<Value>);

#[derive(Clone)]
pub(crate) struct LocalFiles {
    pub(crate) settings: PathBuf,
    pub(crate) keymap: PathBuf,
    pub(crate) themes: PathBuf,
    pub(crate) snippets: PathBuf,
}

#[derive(Default)]
pub(crate) struct LocalPreferences {
    pub(crate) value: Value,
    /// Shortcuts and files that stay on this PC, to show to the user.
    pub(crate) skipped: Vec<String>,
}

fn is_whole(path: &[String]) -> bool {
    match path.first().map(String::as_str) {
        Some("settings") => {
            path.len() == 2 && matches!(path[1].as_str(), "theme" | "icon_theme" | "whitespace_map")
        }
        Some("keymap") => path.len() == 4,
        Some("themes" | "snippets") => path.len() == 2,
        _ => false,
    }
}

fn children<'a>(value: Option<&'a Value>, path: &[String]) -> Option<&'a Map<String, Value>> {
    if is_whole(path) {
        return None;
    }
    value.and_then(Value::as_object)
}

fn combine(
    path: &mut Vec<String>,
    values: [Option<&Value>; 3],
    choose: &impl Fn([Option<&Value>; 3]) -> Option<Value>,
) -> Option<Value> {
    let maps = values.map(|value| children(value, path));
    let mixed = values
        .iter()
        .zip(&maps)
        .any(|(value, map)| value.is_some() && map.is_none());
    if mixed || maps.iter().all(Option::is_none) {
        return choose(values);
    }
    // Keeps the order of this PC, because later shortcuts win from earlier ones.
    let mut keys = Vec::new();
    for key in maps.iter().skip(1).flatten().flat_map(|map| map.keys()) {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let mut result = Map::new();
    for key in keys {
        path.push(key.clone());
        let value = combine(
            path,
            maps.map(|map| map.and_then(|map| map.get(key))),
            choose,
        );
        path.pop();
        if let Some(value) = value {
            result.insert(key.clone(), value);
        }
    }
    (!result.is_empty()).then_some(Value::Object(result))
}

/// Takes the shared value, except where this PC changed something since `base`.
pub(crate) fn merge(base: &Value, local: &Value, shared: &Value) -> Value {
    combine(
        &mut Vec::new(),
        [Some(base), Some(local), Some(shared)],
        &|[base, local, shared]| if local == base { shared } else { local }.cloned(),
    )
    .unwrap_or_else(|| json!({}))
}

/// Takes the shared value wherever there is one.
pub(crate) fn overlay(local: &Value, shared: &Value) -> Value {
    combine(&mut Vec::new(), [None, Some(local), Some(shared)], &|[
        _,
        local,
        shared,
    ]| {
        shared.or(local).cloned()
    })
    .unwrap_or_else(|| json!({}))
}

pub(crate) fn changes(from: &Value, to: &Value) -> Vec<Change> {
    fn collect(
        path: &mut Vec<String>,
        from: Option<&Value>,
        to: Option<&Value>,
        changes: &mut Vec<Change>,
    ) {
        if from == to {
            return;
        }
        let from_map = children(from, path);
        let to_map = children(to, path);
        if (from.is_some() && from_map.is_none())
            || (to.is_some() && to_map.is_none())
            || (from_map.is_none() && to_map.is_none())
        {
            changes.push((path.clone(), to.cloned()));
            return;
        }
        let mut keys = Vec::new();
        for key in [from_map, to_map].into_iter().flatten().flat_map(Map::keys) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        for key in keys {
            path.push(key.clone());
            collect(
                path,
                from_map.and_then(|map| map.get(key)),
                to_map.and_then(|map| map.get(key)),
                changes,
            );
            path.pop();
        }
    }
    let mut result = Vec::new();
    collect(&mut Vec::new(), Some(from), Some(to), &mut result);
    result
}

/// Applied to what this PC sends, and again to what it receives.
pub(crate) fn sanitize(value: &Value) -> Value {
    let mut keymap = Map::new();
    for (context, section) in value["keymap"].as_object().into_iter().flatten() {
        let mut kept_section = Map::new();
        for kind in KEYMAP_KINDS {
            let kept: Map<String, Value> = section[kind]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, action)| filter::is_shared_action(action))
                .map(|(keystrokes, action)| (keystrokes.clone(), action.clone()))
                .collect();
            if !kept.is_empty() {
                kept_section.insert(kind.to_string(), Value::Object(kept));
            }
        }
        if !kept_section.is_empty() {
            keymap.insert(context.clone(), Value::Object(kept_section));
        }
    }
    let files = |kind: &str| -> Map<String, Value> {
        value[kind]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(name, content)| filter::is_shared_file_name(name) && content.is_object())
            .map(|(name, content)| (name.clone(), content.clone()))
            .collect()
    };
    json!({
        "settings": filter::settings(&value["settings"]),
        "keymap": keymap,
        "themes": files("themes"),
        "snippets": files("snippets"),
    })
}

fn read_optional(path: &std::path::Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
    }
}

fn parse(text: &str, empty: Value) -> Result<Value> {
    if text.trim().is_empty() {
        return Ok(empty);
    }
    parse_json_with_comments(text)
}

pub(crate) fn settings_from_text(text: &str) -> Result<Value> {
    let settings = parse(text, json!({})).context("settings.json has an error")?;
    Ok(Value::Object(filter::settings(&settings)))
}

fn keymap_from_text(text: &str, skipped: &mut Vec<String>) -> Result<Value> {
    let sections = parse(text, json!([])).context("keymap.json has an error")?;
    let mut keymap = Map::new();
    for section in sections.as_array().into_iter().flatten() {
        let context = section["context"].as_str().unwrap_or_default();
        for kind in KEYMAP_KINDS {
            for (keystrokes, action) in section[kind].as_object().into_iter().flatten() {
                if !filter::is_shared_action(action) {
                    skipped.push(format!("Shortcut {keystrokes}"));
                    continue;
                }
                let kinds = keymap
                    .entry(context)
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .context("a keymap section is not an object")?;
                kinds
                    .entry(kind)
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .context("keymap bindings are not an object")?
                    .insert(keystrokes.clone(), action.clone());
            }
        }
    }
    Ok(Value::Object(keymap))
}

impl LocalFiles {
    pub(crate) fn read(&self) -> Result<LocalPreferences> {
        let mut skipped = Vec::new();
        let settings = settings_from_text(&read_optional(&self.settings)?.unwrap_or_default())?;
        let keymap = keymap_from_text(
            &read_optional(&self.keymap)?.unwrap_or_default(),
            &mut skipped,
        )?;
        let themes = read_folder(&self.themes, "Theme", &mut skipped)?;
        let snippets = read_folder(&self.snippets, "Snippets", &mut skipped)?;
        Ok(LocalPreferences {
            value: json!({
                "settings": settings,
                "keymap": keymap,
                "themes": themes,
                "snippets": snippets,
            }),
            skipped,
        })
    }

    /// Writes everything but `settings.json`, which has its own queue in Zed.
    pub(crate) fn write(&self, changes: &[Change]) -> Result<()> {
        let keymap_changes: Vec<_> = changes
            .iter()
            .filter(|(path, _)| path.first().is_some_and(|part| part == "keymap"))
            .collect();
        if !keymap_changes.is_empty() {
            let mut text = read_optional(&self.keymap)?.unwrap_or_default();
            for (path, action) in keymap_changes {
                if let [_, context, kind, keystrokes] = path.as_slice() {
                    text = edit_keymap(text, context, kind, keystrokes, action.as_ref())?;
                }
            }
            second_brain::storage::atomic_write_file(&resolve(&self.keymap), text.as_bytes())?;
        }
        for (path, content) in changes {
            let (folder, name) = match path.as_slice() {
                [kind, name] if kind == "themes" => (&self.themes, name),
                [kind, name] if kind == "snippets" => (&self.snippets, name),
                _ => continue,
            };
            let file = folder.join(name);
            match content {
                Some(content) => {
                    let text = serde_json::to_string_pretty(content)?;
                    second_brain::storage::atomic_write_file(&resolve(&file), text.as_bytes())?;
                }
                None => match fs::remove_file(&file) {
                    Err(error) if error.kind() != ErrorKind::NotFound => {
                        return Err(error)
                            .with_context(|| format!("could not remove {}", file.display()));
                    }
                    _ => {}
                },
            }
        }
        Ok(())
    }

    /// Copies the files that `changes` will touch.
    pub(crate) fn back_up(&self, changes: &[Change], folder: &std::path::Path) -> Result<()> {
        let mut files = BTreeSet::new();
        for (path, _) in changes {
            match path.as_slice() {
                [kind, ..] if kind == "settings" => {
                    files.insert((self.settings.clone(), PathBuf::from("settings.json")));
                }
                [kind, ..] if kind == "keymap" => {
                    files.insert((self.keymap.clone(), PathBuf::from("keymap.json")));
                }
                [kind, name] if kind == "themes" => {
                    files.insert((self.themes.join(name), PathBuf::from("themes").join(name)));
                }
                [kind, name] if kind == "snippets" => {
                    files.insert((
                        self.snippets.join(name),
                        PathBuf::from("snippets").join(name),
                    ));
                }
                _ => {}
            }
        }
        for (file, name) in files {
            if let Some(text) = read_optional(&file)? {
                second_brain::storage::atomic_write_file(&folder.join(name), text.as_bytes())
                    .context("could not make a backup of the current settings")?;
            }
        }
        Ok(())
    }
}

/// People keep these files in a dotfiles folder and link to them.
fn resolve(path: &std::path::Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn read_folder(
    folder: &std::path::Path,
    label: &str,
    skipped: &mut Vec<String>,
) -> Result<Map<String, Value>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", folder.display()));
        }
    };
    let mut files = Map::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.to_ascii_lowercase().ends_with(".json") || !entry.path().is_file() {
            continue;
        }
        let content = (filter::is_shared_file_name(&name)
            && fs::metadata(entry.path())?.len() <= MAX_FILE_BYTES)
            .then(|| fs::read_to_string(entry.path()).ok())
            .flatten()
            .filter(|text| {
                let options = ScanOptions {
                    allow_inline_override: false,
                };
                scan_text(text, options).is_empty()
            })
            .and_then(|text| parse_json_with_comments::<Value>(&text).ok())
            .filter(Value::is_object);
        match content {
            Some(content) => {
                files.insert(name, content);
            }
            None => skipped.push(format!("{label} {name}")),
        }
    }
    files.sort_keys();
    Ok(files)
}

pub(crate) fn edit_settings(mut text: String, changes: &[Change]) -> String {
    if text.trim().is_empty() {
        text = "{}".to_string();
    }
    let tab_size = infer_json_indent_size(&text);
    for (path, value) in changes {
        if let [kind, path @ ..] = path.as_slice()
            && kind == "settings"
        {
            let (range, replacement) =
                replace_value_in_json_text(&text, path, tab_size, value.as_ref(), None);
            text.replace_range(range, &replacement);
        }
    }
    text
}

fn edit_keymap(
    mut text: String,
    context: &str,
    kind: &str,
    keystrokes: &str,
    action: Option<&Value>,
) -> Result<String> {
    if text.trim().is_empty() {
        text = "[]".to_string();
    }
    let sections = parse(&text, json!([]))?;
    let sections = sections.as_array().context("keymap.json is not a list")?;
    let in_context: Vec<usize> = (0..sections.len())
        .filter(|&index| sections[index]["context"].as_str().unwrap_or_default() == context)
        .collect();
    let holding: Vec<usize> = in_context
        .iter()
        .copied()
        .filter(|&index| sections[index][kind].get(keystrokes).is_some())
        .collect();
    let tab_size = infer_json_indent_size(&text);
    let path = [kind, keystrokes];

    let Some(action) = action else {
        // From the back, so that a removed section does not shift the others.
        for index in holding.into_iter().rev() {
            let (range, replacement) = replace_top_level_array_value_in_json_text(
                &text, &path, None, None, index, tab_size,
            );
            text.replace_range(range, &replacement);
        }
        return Ok(text);
    };
    let (range, replacement) = if let Some(&index) = holding.last().or(in_context.last()) {
        replace_top_level_array_value_in_json_text(
            &text,
            &path,
            Some(action),
            None,
            index,
            tab_size,
        )
    } else {
        let mut section = Map::new();
        if !context.is_empty() {
            section.insert("context".into(), context.into());
        }
        section.insert(kind.into(), json!({ keystrokes: action }));
        append_top_level_array_value_in_json_text(&text, &Value::Object(section), tab_size)
    };
    text.replace_range(range, &replacement);
    Ok(text)
}
