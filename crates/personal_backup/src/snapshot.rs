use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, Read, Seek as _},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail, ensure};
use sha2::{Digest, Sha256};
use sqlez::connection::Connection;

use crate::{BackupPlan, FileInfo, Inventory};
mod sources;
use sources::{Kind, Layout};

pub const EXCLUSIONS: &[&str] = &[
    "Caches, downloaded models, node_modules and target",
    "Credentials, keychains, access rules, devices, sessions, approvals and command records",
    "Symbolic links, junctions, special files, SQLite sidecars and the Second Brain search index",
    "Backups, temporary files and unconfirmed drafts on other devices",
];

#[derive(Debug, thiserror::Error)]
#[error("The source changed during backup. Retry when file and database writes settle")]
pub(super) struct Changed;

pub(super) fn read_error(error: io::Error) -> anyhow::Error {
    match error.kind() {
        io::ErrorKind::UnexpectedEof | io::ErrorKind::NotFound => Changed.into(),
        _ => error.into(),
    }
}

pub(super) fn private_directory<'a>() -> tempfile::Builder<'a, 'a> {
    let builder = tempfile::Builder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::PermissionsExt as _;
        let mut builder = builder;
        builder.permissions(fs::Permissions::from_mode(0o700));
        builder
    };
    builder
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

pub(super) fn check_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir() && !is_link(&metadata),
        "Expected an ordinary directory without links"
    );
    Ok(())
}

pub(super) fn open_regular(path: &Path) -> Result<File> {
    let metadata = fs::symlink_metadata(path).map_err(read_error)?;
    ensure!(
        metadata.is_file() && !is_link(&metadata),
        "Expected an ordinary file without links"
    );
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(read_error)?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file() && !is_link(&metadata), Changed);
    Ok(file)
}

pub(super) fn check_name(name: &str) -> Result<()> {
    for component in name.split('/') {
        ensure!(
            !component.is_empty()
                && !component.ends_with([' ', '.'])
                && !component.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
                && !component.chars().any(char::is_control),
            "Unsafe or non-portable backup path"
        );
        let stem = component
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        ensure!(
            !matches!(
                stem.as_str(),
                "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
            ) && !stem
                .strip_prefix("COM")
                .or_else(|| stem.strip_prefix("LPT"))
                .is_some_and(|number| matches!(
                    number,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )),
            "Reserved Windows device path"
        );
    }
    Ok(())
}

fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .context("A path cannot be represented as UTF-8")
}

fn file_info(mut file: File, sqlite_user_version: Option<i64>) -> Result<FileInfo> {
    let mut digest = Sha256::new();
    let bytes = io::copy(&mut file, &mut digest)?;
    Ok(FileInfo {
        bytes,
        sha256: hex::encode(digest.finalize()),
        sqlite_user_version,
    })
}

pub(super) fn verify_output(path: &Path, info: &FileInfo) -> Result<()> {
    ensure!(
        file_info(open_regular(path)?, info.sqlite_user_version)? == *info,
        "Staged file verification failed"
    );
    if let Some(version) = info.sqlite_user_version {
        ensure!(
            database_version(&Connection::open_read_only(utf8(path)?)?)? == version,
            "Restored database version mismatch"
        );
    }
    Ok(())
}

struct Database {
    connection: Connection,
    data_version: i64,
    copy: PathBuf,
}

pub(super) struct Snapshot<'a> {
    plan: &'a BackupPlan,
    layout: Layout,
    databases: BTreeMap<String, Database>,
    pub inventory: Inventory,
}

impl Snapshot<'_> {
    pub fn open(&self, name: &str) -> Result<File> {
        if let Some(database) = self.databases.get(name) {
            open_regular(&database.copy)
        } else {
            open_regular(
                &self
                    .layout
                    .files
                    .get(name)
                    .context("Unknown source file")?
                    .path,
            )
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(Layout::scan(self.plan)? == self.layout, Changed);
        for database in self.databases.values() {
            ensure!(
                data_version(&database.connection)? == database.data_version,
                Changed
            );
        }
        Ok(())
    }
}

pub(super) fn capture<T>(
    plan: &BackupPlan,
    mut action: impl FnMut(&Snapshot) -> Result<T>,
) -> Result<T> {
    for _attempt in 0..3 {
        let scratch = private_directory().tempdir()?;
        let result = collect(plan, scratch.path()).and_then(|snapshot| action(&snapshot));
        scratch
            .close()
            .context("Could not remove temporary database copies")?;
        match result {
            Err(error) if error.is::<Changed>() => continue,
            result => return result,
        }
    }
    Err(Changed.into())
}

fn collect<'a>(plan: &'a BackupPlan, scratch: &Path) -> Result<Snapshot<'a>> {
    let layout = Layout::scan(plan)?;
    let mut inventory = Inventory {
        projects: layout.projects.clone(),
        directories: layout.directories.clone(),
        excluded: layout.excluded.clone(),
        ..Inventory::default()
    };
    let mut databases = BTreeMap::new();
    for (name, input) in &layout.files {
        let mut file = open_regular(&input.path)?;
        let mut kind = input.kind;
        if kind == Kind::File && input.size >= 16 {
            let mut header = [0; 16];
            file.read_exact(&mut header).map_err(read_error)?;
            file.rewind()?;
            if &header == b"SQLite format 3\0" {
                kind = Kind::Database;
            }
        }
        let info = if kind == Kind::File {
            let info = file_info(file, None)?;
            ensure!(info.bytes == input.size, Changed);
            info
        } else {
            let connection = Connection::open_read_only(utf8(&input.path)?)?;
            let data_version = data_version(&connection)?;
            let copy = scratch.join(format!("{}.sqlite", databases.len()));
            let target = Connection::try_open_file(utf8(&copy)?)?;
            connection.backup_main(&target)?;
            target.exec("PRAGMA trusted_schema = OFF; PRAGMA journal_mode = DELETE")?()?;
            if kind == Kind::Database {
                let tables = target
                    .select::<String>("SELECT name FROM sqlite_schema WHERE type='table'")?(
                )?;
                let contains =
                    |table: &str| tables.iter().any(|name| name.eq_ignore_ascii_case(table));
                ensure!(
                    !(contains("devices") && contains("commands") && contains("server")),
                    "Server access records cannot be included"
                );
                if contains("trusted_worktrees") && contains("workspaces") {
                    kind = Kind::Workspaces;
                } else if contains("threads") && target.select_row::<i64>("SELECT count(*) FROM pragma_table_info('threads') WHERE name IN ('id', 'data', 'data_type')")?()? == Some(3) {
                    kind = Kind::Threads;
                }
            }
            if matches!(kind, Kind::Threads | Kind::Workspaces) {
                sanitize(&target, kind, &mut inventory)?;
            }
            let version = database_version(&target)?;
            drop(target);
            let info = file_info(open_regular(&copy)?, Some(version))?;
            databases.insert(
                name.clone(),
                Database {
                    connection,
                    data_version,
                    copy,
                },
            );
            info
        };
        inventory.files.insert(name.clone(), info);
    }
    let snapshot = Snapshot {
        plan,
        layout,
        databases,
        inventory,
    };
    snapshot.validate()?;
    Ok(snapshot)
}

fn data_version(connection: &Connection) -> Result<i64> {
    connection.select_row("PRAGMA data_version")?()?.context("Missing SQLite change counter")
}

fn database_version(connection: &Connection) -> Result<i64> {
    let result = connection.select_row::<String>("PRAGMA quick_check(1)")?()?;
    ensure!(
        result.as_deref() == Some("ok"),
        "SQLite backup integrity check failed"
    );
    connection.select_row("PRAGMA user_version")?()?.context("Missing SQLite user version")
}

fn sanitize(connection: &Connection, kind: Kind, inventory: &mut Inventory) -> Result<()> {
    let allowed: &[&str] = if kind == Kind::Threads {
        &["threads"]
    } else {
        &[
            "migrations",
            "workspaces",
            "pane_groups",
            "panes",
            "center_panes",
            "items",
            "editors",
            "editor_selections",
            "editor_folds",
            "file_folds",
            "bookmarks",
            "breakpoints",
            "recent_navigation_history",
            "remote_connections",
            "sidebar_threads",
            "archived_git_worktrees",
            "thread_archived_worktrees",
        ]
    };
    let tables = connection.select::<String>(
        "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT GLOB 'sqlite_*'",
    )?()?;
    ensure!(
        connection.select_row::<i64>("SELECT count(*) FROM sqlite_schema WHERE type='trigger'")?()?
            == Some(0),
        "Cannot safely filter a Zed database with triggers"
    );
    connection.exec("PRAGMA foreign_keys = OFF; PRAGMA secure_delete = ON; BEGIN")?()?;
    for table in &tables {
        if !allowed.contains(&table.as_str()) {
            let table = table.replace('"', "\"\"");
            connection.exec(&format!("DELETE FROM \"{table}\""))?()?;
        }
    }
    if kind == Kind::Threads {
        sanitize_threads(connection, inventory)?;
    } else {
        ensure!(
            tables.iter().any(|name| name == "workspaces"),
            "Missing Zed workspace table"
        );
        let columns =
            connection.select::<String>("SELECT name FROM pragma_table_info('workspaces')")?()?;
        if columns.iter().any(|column| column == "session_id") {
            connection.exec("UPDATE workspaces SET session_id = NULL")?()?;
        }
    }
    connection.exec("COMMIT")?()?;
    // Remove old cell contents and free pages so excluded data is not recoverable from the copy.
    connection.exec("VACUUM")?()?;
    Ok(())
}

fn sanitize_threads(connection: &Connection, inventory: &mut Inventory) -> Result<()> {
    let ids = connection.select::<String>("SELECT id FROM threads")?()?;
    let mut read = connection.select_row_bound::<&str, (String, Vec<u8>)>(
        "SELECT data_type, data FROM threads WHERE id = ?",
    )?;
    let mut write =
        connection.exec_bound::<(Vec<u8>, &str)>("UPDATE threads SET data = ? WHERE id = ?")?;
    for id in &ids {
        let (encoding, bytes) = read(id)?.context("Missing thread in database snapshot")?;
        let json = match encoding.as_str() {
            "json" => bytes,
            "zstd" => zstd::decode_all(bytes.as_slice())?,
            _ => bail!("Unsupported Zed thread encoding"),
        };
        let mut thread: serde_json::Value = serde_json::from_slice(&json)?;
        let object = thread.as_object_mut().context("Invalid Zed thread")?;
        object.remove("sandbox_grants");
        object.remove("sandboxed_terminal_temp_dir");
        if object
            .get("draft_prompt")
            .is_some_and(|draft| !draft.is_null())
        {
            inventory.drafts.insert(id.clone());
        }
        let bytes = serde_json::to_vec(&thread)?;
        let digest = hex::encode(Sha256::digest(&bytes));
        if let Some(previous) = inventory.threads.insert(id.clone(), digest.clone()) {
            ensure!(
                digest == previous,
                "Conflicting versions of a thread in the selected databases"
            );
        }
        let bytes = if encoding == "zstd" {
            zstd::encode_all(bytes.as_slice(), 3)?
        } else {
            bytes
        };
        write((bytes, id))?;
    }
    Ok(())
}
