//! The files in which Claude and Codex keep their own chats.

use std::{
    ffi::OsStr,
    fs, io,
    path::{Component, Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, bail};
use collections::HashMap;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

/// The side files of a chat (what subagents did) only go along up to this size.
const MAX_SIDE_FILES: usize = 40 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileAgent {
    Claude,
    Codex,
}

impl FileAgent {
    pub fn from_agent_id(agent_id: &str) -> Option<Self> {
        match agent_id {
            agent_servers::CLAUDE_AGENT_ID => Some(Self::Claude),
            agent_servers::CODEX_ID => Some(Self::Codex),
            _ => None,
        }
    }

    /// Whether a line of the file is part of the conversation. Agents also add
    /// lines of their own, for example each time a chat is opened.
    fn is_message(self, line: &serde_json::Value) -> bool {
        let kind = line.get("type").and_then(|kind| kind.as_str());
        match self {
            Self::Claude => matches!(kind, Some("user" | "assistant")),
            Self::Codex => matches!(kind, Some("response_item" | "compacted")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextFile {
    /// Relative, with forward slashes.
    pub path: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionContent {
    pub agent: FileAgent,
    pub main: TextFile,
    pub side: Vec<TextFile>,
}

#[derive(Clone, Debug)]
pub struct SessionFile {
    path: PathBuf,
    pub stamp: String,
}

pub type SessionFileMap = HashMap<(FileAgent, String), SessionFile>;

#[derive(Clone, Debug)]
pub struct SessionFiles {
    claude: PathBuf,
    codex: PathBuf,
}

impl SessionFiles {
    pub fn new(claude_home: &Path, codex_home: &Path) -> Self {
        Self {
            claude: claude_home.join("projects"),
            codex: codex_home.join("sessions"),
        }
    }

    pub fn of_this_pc() -> Self {
        let home = |variable: &str, folder: &str| {
            std::env::var_os(variable)
                .filter(|path| !path.is_empty())
                .map_or_else(|| util::paths::home_dir().join(folder), PathBuf::from)
        };
        Self::new(
            &home("CLAUDE_CONFIG_DIR", ".claude"),
            &home("CODEX_HOME", ".codex"),
        )
    }

    pub fn scan(&self) -> SessionFileMap {
        let claude = WalkDir::new(&self.claude)
            .min_depth(2)
            .max_depth(2)
            .into_iter()
            .map(|entry| (FileAgent::Claude, entry));
        let codex = WalkDir::new(&self.codex)
            .min_depth(1)
            .max_depth(4)
            .into_iter()
            .map(|entry| (FileAgent::Codex, entry));
        claude
            .chain(codex)
            .filter_map(|(agent, entry)| {
                let entry = entry.ok()?;
                let name = entry.file_name().to_str()?.strip_suffix(".jsonl")?;
                let session = match agent {
                    FileAgent::Claude => name,
                    FileAgent::Codex => {
                        let start = name.len().checked_sub(36)?;
                        name.strip_prefix("rollout-")?;
                        name.get(start..)?
                    }
                };
                let session = session.to_string();
                let metadata = entry.metadata().ok()?;
                if !metadata.is_file() {
                    return None;
                }
                let changed = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
                let file = SessionFile {
                    stamp: format!("{}-{}", metadata.len(), changed.as_nanos()),
                    path: entry.into_path(),
                };
                Some(((agent, session), file))
            })
            .collect()
    }

    pub fn read(
        &self,
        agent: FileAgent,
        session: &str,
        file: &SessionFile,
    ) -> Result<SessionContent> {
        let folder = match agent {
            FileAgent::Claude => file.path.parent().context("the chat has no folder")?,
            FileAgent::Codex => &self.codex,
        };
        let main = TextFile {
            path: relative(folder, &file.path)?,
            text: fs::read_to_string(&file.path)
                .with_context(|| format!("reading {}", file.path.display()))?,
        };
        let mut side = Vec::new();
        if agent == FileAgent::Claude {
            let mut size = 0;
            for entry in WalkDir::new(folder.join(session))
                .sort_by_file_name()
                .into_iter()
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.file_type().is_file())
            {
                // Anything that is not text is left out.
                let Ok(text) = fs::read_to_string(entry.path()) else {
                    continue;
                };
                size += text.len();
                if size > MAX_SIDE_FILES {
                    log::warn!("my pcs: chat {session} goes without its subagent files");
                    side.clear();
                    break;
                }
                side.push(TextFile {
                    path: relative(folder, entry.path())?,
                    text,
                });
            }
        }
        Ok(SessionContent { agent, main, side })
    }

    /// `project` is the folder of the chat on this PC, `existing` the file that
    /// this PC already has for it.
    pub fn write(
        &self,
        session: &str,
        content: &SessionContent,
        project: &Path,
        existing: Option<&SessionFile>,
    ) -> Result<()> {
        if session.is_empty()
            || !session
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '-')
        {
            bail!("a chat with a strange id");
        }
        let (folder, main) = match (content.agent, existing) {
            (FileAgent::Claude, Some(existing)) => (
                existing
                    .path
                    .parent()
                    .context("the chat has no folder")?
                    .to_path_buf(),
                existing.path.clone(),
            ),
            (FileAgent::Claude, None) => {
                let folder = self.claude.join(claude_folder_name(project));
                let main = folder.join(format!("{session}.jsonl"));
                (folder, main)
            }
            (FileAgent::Codex, Some(existing)) => (self.codex.clone(), existing.path.clone()),
            (FileAgent::Codex, None) => {
                anyhow::ensure!(
                    content.main.path.ends_with(&format!("-{session}.jsonl")),
                    "a Codex chat with a strange file name"
                );
                (
                    self.codex.clone(),
                    self.codex.join(safe_path(&content.main.path)?),
                )
            }
        };
        for file in &content.side {
            let path = safe_path(&file.path)?;
            anyhow::ensure!(path.starts_with(session), "a file outside its chat");
            replace_file(&folder.join(path), &file.text)?;
        }
        replace_file(&main, &content.main.text)
    }
}

impl SessionContent {
    pub fn message_hashes(&self) -> Vec<String> {
        self.main
            .text
            .lines()
            .filter(|line| {
                serde_json::from_str(line).is_ok_and(|line| self.agent.is_message(&line))
            })
            .map(crate::record::hash_text)
            .collect()
    }

    pub fn with_new_session(mut self, old: &str, new: &str) -> Self {
        for file in std::iter::once(&mut self.main).chain(&mut self.side) {
            file.path = file.path.replace(old, new);
            file.text = file.text.replace(old, new);
        }
        self
    }
}

/// The folder in which Claude keeps the chats of a project.
fn claude_folder_name(project: &Path) -> String {
    let project = fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    let project = util::paths::SanitizedPath::new(&project)
        .as_path()
        .to_string_lossy()
        .into_owned();
    project
        .encode_utf16()
        .map(|unit| match u8::try_from(unit) {
            Ok(byte) if byte.is_ascii_alphanumeric() => byte as char,
            _ => '-',
        })
        .collect()
}

fn relative(folder: &Path, path: &Path) -> Result<String> {
    let parts = path
        .strip_prefix(folder)?
        .components()
        .map(|part| part.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()
        .context("a file name that is not text")?;
    Ok(parts.join("/"))
}

fn safe_path(path: &str) -> Result<PathBuf> {
    anyhow::ensure!(!path.contains(['\\', ':']), "a file name that is not safe");
    let path = PathBuf::from(path);
    anyhow::ensure!(
        path.components()
            .all(|part| matches!(part, Component::Normal(_)))
            && path.extension() != Some(OsStr::new("")),
        "a file name that is not safe"
    );
    Ok(path)
}

fn replace_file(path: &Path, text: &str) -> Result<()> {
    let folder = path.parent().context("a file without a folder")?;
    fs::create_dir_all(folder)?;
    let mut name = path
        .file_name()
        .context("a file without a name")?
        .to_owned();
    name.push(".zed-new");
    let new = folder.join(name);
    fs::write(&new, text)?;
    // On Windows this fails for a moment while the agent still closes the file.
    let mut result: io::Result<()> = Ok(());
    for _ in 0..15 {
        result = fs::rename(&new, path);
        if result.is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    fs::remove_file(&new).ok();
    result.with_context(|| format!("writing {}", path.display()))
}
