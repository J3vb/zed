use anyhow::{Context as _, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    time::SystemTime,
};
use walkdir::WalkDir;

use super::{check_directory, check_name, is_link, open_regular, read_error, utf8};
use crate::{BackupPlan, Source};

fn excluded(name: &str, directory: bool, git: bool) -> bool {
    let name = name.to_ascii_lowercase();
    if git {
        return name.ends_with(".lock")
            || matches!(name.as_str(), "fsmonitor--daemon.ipc" | "credential-cache");
    }
    if directory
        && matches!(
            name.as_str(),
            "target"
                | "node_modules"
                | ".cache"
                | "cache"
                | "caches"
                | "__pycache__"
                | ".venv"
                | "downloaded_models"
                | "downloaded-models"
                | ".ollama"
                | ".lmstudio"
                | ".ssh"
                | ".gnupg"
                | ".aws"
                | ".azure"
                | ".keychain"
                | "keychains"
                | "personal_network"
                | "personal-network"
                | "sessions"
                | "permissions"
                | "approvals"
        )
    {
        return true;
    }
    let sensitive = match name.rsplit_once('.') {
        Some((stem, "json" | "db" | "sqlite" | "sqlite3" | "toml" | "jsonl" | "bin")) => stem,
        Some(_) => "",
        None => &name,
    };
    matches!(
        sensitive,
        "credentials"
            | "development_credentials"
            | "keychain"
            | "secrets"
            | "token"
            | "sessions"
            | "session"
            | "permissions"
            | "approvals"
            | "grants"
            | "devices"
            | "access"
            | "trusted_devices"
            | "blocked_devices"
            | "revocations"
            | "blocklist"
            | "commands"
            | "command_registry"
            | "command_ledger"
            | "personal_network"
            | "personal-network"
    ) || matches!(
        name.as_str(),
        "control.sqlite"
            | "connections.sqlite"
            | "host.lock"
            | "second_brain.token"
            | "index.sqlite"
            | ".git-credentials"
            | ".netrc"
            | ".zed-backup.lock"
            | ".env"
            | "id_rsa"
            | "id_ed25519"
    ) || (name.starts_with(".env.") && !name.ends_with(".example"))
        || name.starts_with("agent_writes_")
        || [
            ".zedbackup",
            ".tmp",
            ".gguf",
            ".safetensors",
            ".onnx",
            ".keychain-db",
            ".pem",
            ".key",
            "-wal",
            "-shm",
            "-journal",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    File,
    Threads,
    Workspaces,
    Database,
}

#[derive(PartialEq, Eq)]
pub(super) struct Input {
    pub(super) path: PathBuf,
    pub(super) kind: Kind,
    pub(super) size: u64,
    modified: SystemTime,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tree {
    Folder,
    Linked,
    SharedGit,
    PrivateGit,
}

impl Tree {
    fn exclude(self, relative: &str) -> bool {
        match self {
            Self::Folder => relative == ".git/worktrees",
            Self::Linked => relative == ".git",
            Self::SharedGit => {
                let top = relative.split('/').next().unwrap_or_default();
                !matches!(
                    top,
                    "config"
                        | "description"
                        | "info"
                        | "lfs"
                        | "logs"
                        | "objects"
                        | "packed-refs"
                        | "refs"
                        | "reftable"
                        | "shallow"
                ) || relative == "logs/HEAD"
            }
            Self::PrivateGit => matches!(relative, "gitdir" | "commondir" | "locked"),
        }
    }
}

fn linked_git_dir(root: &Path, common_git_dir: &Path) -> Result<PathBuf> {
    fn pointer(path: &Path) -> Result<String> {
        let mut contents = String::new();
        open_regular(path)?
            .take(16_385)
            .read_to_string(&mut contents)?;
        ensure!(
            contents.len() <= 16_384,
            "Git worktree pointer is too large"
        );
        Ok(contents.trim_end().to_owned())
    }
    check_directory(root)?;
    check_directory(common_git_dir)?;
    let git_file = root.join(".git");
    let common = dunce::canonicalize(common_git_dir)?;
    let contents = pointer(&git_file)?;
    let git_dir = contents
        .strip_prefix("gitdir: ")
        .context("Invalid Git worktree pointer")?;
    let git_dir = root.join(git_dir);
    let worktrees = common.join("worktrees");
    // A project-controlled .git pointer cannot authorize copying arbitrary external paths.
    let parent = git_dir.parent().context("Missing shared Git directory")?;
    ensure!(
        parent == worktrees || parent == common_git_dir.join("worktrees"),
        "Select this worktree's shared Git directory explicitly"
    );
    let name = git_dir.file_name().context("Invalid Git worktree name")?;
    check_name(utf8(Path::new(name))?)?;
    let git_dir = worktrees.join(name);
    check_directory(&worktrees)?;
    check_directory(&git_dir)?;
    let backlink = PathBuf::from(pointer(&git_dir.join("gitdir"))?);
    ensure!(
        pointer(&git_dir.join("commondir"))?.replace('\\', "/") == "../.."
            && (backlink == git_file || backlink == dunce::canonicalize(git_file)?),
        "Git metadata does not belong to this worktree"
    );
    ensure!(
        git_dir.join("HEAD").is_file() && common.join("objects").is_dir(),
        "Git history is incomplete"
    );
    Ok(git_dir)
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct Layout {
    pub(super) directories: BTreeSet<String>,
    pub(super) files: BTreeMap<String, Input>,
    pub(super) projects: BTreeMap<String, String>,
    pub(super) excluded: Vec<String>,
}

impl Layout {
    pub(super) fn scan(plan: &BackupPlan) -> Result<Self> {
        ensure!(
            !plan.sources.is_empty(),
            "Choose at least one source for backup"
        );
        let mut layout = Layout::default();
        let mut roots = BTreeSet::new();
        for source in &plan.sources {
            match source {
                Source::Project { id, root } | Source::LinkedProject { id, root, .. } => {
                    ensure!(!id.is_empty(), "A project needs an ID");
                    let prefix = format!("projects/{}", hex::encode(Sha256::digest(id.as_bytes())));
                    ensure!(
                        layout.projects.insert(id.clone(), prefix.clone()).is_none(),
                        "Duplicate project ID"
                    );
                    if let Source::LinkedProject { common_git_dir, .. } = source {
                        let private = linked_git_dir(root, common_git_dir)?;
                        let git = format!("{prefix}/.git");
                        layout.tree(root, &prefix, &plan.destination, Tree::Linked)?;
                        layout.tree(common_git_dir, &git, &plan.destination, Tree::SharedGit)?;
                        layout.tree(&private, &git, &plan.destination, Tree::PrivateGit)?;
                    } else {
                        layout.tree(root, &prefix, &plan.destination, Tree::Folder)?;
                    }
                }
                Source::Threads(path) => layout.add("threads/threads.db", path, Kind::Threads)?,
                Source::Workspaces(path) => {
                    layout.add("workspaces/db.sqlite", path, Kind::Workspaces)?
                }
                Source::Drafts(path) => {
                    ensure!(roots.insert("drafts"), "Duplicate drafts source");
                    if path.is_dir() {
                        layout.tree(path, "drafts", &plan.destination, Tree::Folder)?;
                    } else {
                        layout.add("drafts/confirmed.json", path, Kind::File)?;
                    }
                }
                Source::SecondBrain { root, agent_writes } => {
                    ensure!(
                        roots.insert("second_brain"),
                        "Duplicate Second Brain source"
                    );
                    layout.tree(root, "second_brain", &plan.destination, Tree::Folder)?;
                    if let Some(log) = agent_writes {
                        layout.add("state/agent_writes.json", log, Kind::File)?;
                    }
                }
            }
        }
        layout.excluded.sort();
        ensure!(
            !layout.files.is_empty(),
            "No eligible backup files were found"
        );
        Ok(layout)
    }

    fn tree(&mut self, root: &Path, prefix: &str, destination: &Path, tree: Tree) -> Result<()> {
        check_directory(root)?;
        let root = dunce::canonicalize(root)?;
        if destination.try_exists()? {
            ensure!(
                !dunce::canonicalize(destination)?.starts_with(&root),
                "Choose a backup destination outside the selected source folders"
            );
        }
        self.directories.insert(prefix.to_owned());
        let mut entries = WalkDir::new(&root)
            .min_depth(1)
            .follow_links(false)
            .into_iter();
        while let Some(entry) = entries.next() {
            let entry = entry?;
            let relative = entry.path().strip_prefix(&root)?;
            let relative = utf8(relative)?;
            #[cfg(unix)]
            ensure!(
                !relative.contains('\\'),
                "Unsupported backslash in file name"
            );
            let relative = relative.replace(std::path::MAIN_SEPARATOR, "/");
            let name = format!("{prefix}/{relative}");
            let metadata = fs::symlink_metadata(entry.path()).map_err(read_error)?;
            let git = matches!(tree, Tree::SharedGit | Tree::PrivateGit)
                || Path::new(&relative)
                    .components()
                    .any(|component| component.as_os_str().eq_ignore_ascii_case(".git"));
            let filename = entry
                .file_name()
                .to_str()
                .context("Unsupported file name encoding")?;
            ensure!(
                !git || !is_link(&metadata),
                "Git links require a self-contained checkout"
            );
            if tree.exclude(&relative)
                || is_link(&metadata)
                || !(metadata.is_dir() || metadata.is_file())
                || excluded(filename, metadata.is_dir(), git)
            {
                if entry.file_type().is_dir() {
                    entries.skip_current_dir();
                }
                self.excluded.push(name);
                continue;
            }
            if metadata.is_dir() {
                check_name(&name)?;
                self.directories.insert(name);
            } else {
                ensure!(
                    !filename.eq_ignore_ascii_case(".git")
                        && !name.ends_with("/.git/objects/info/alternates"),
                    "Git history is external. Select the shared Git directory or a self-contained checkout"
                );
                self.add(&name, entry.path(), Kind::File)?;
            }
        }
        Ok(())
    }

    fn add(&mut self, name: &str, path: &Path, kind: Kind) -> Result<()> {
        check_name(name)?;
        let metadata = fs::symlink_metadata(path).map_err(read_error)?;
        ensure!(
            metadata.is_file() && !is_link(&metadata),
            "Invalid backup source"
        );
        if let Some(filename) = path.file_name().and_then(|name| name.to_str()) {
            ensure!(
                !matches!(
                    filename.to_ascii_lowercase().as_str(),
                    "control.sqlite"
                        | "connections.sqlite"
                        | "development_credentials"
                        | "second_brain.token"
                ),
                "Access, credentials and session state cannot be included"
            );
        }
        let input = Input {
            path: path.to_path_buf(),
            kind,
            size: metadata.len(),
            modified: metadata.modified()?,
        };
        ensure!(
            self.files.insert(name.to_owned(), input).is_none(),
            "Duplicate backup source"
        );
        Ok(())
    }
}
