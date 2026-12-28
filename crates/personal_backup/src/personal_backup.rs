use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod archive;
mod snapshot;

pub use archive::{RecoveryCode, stage_restore, stage_reviewed_restore, verify};
pub use snapshot::EXCLUSIONS;

#[derive(Clone, Debug)]
pub enum Source {
    Project {
        id: String,
        root: PathBuf,
    },
    LinkedProject {
        id: String,
        root: PathBuf,
        common_git_dir: PathBuf,
    },
    Threads(PathBuf),
    Workspaces(PathBuf),
    Drafts(PathBuf),
    SecondBrain {
        root: PathBuf,
        agent_writes: Option<PathBuf>,
    },
}

impl Source {
    pub fn project(id: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        Self::Project {
            id: id.into(),
            root: root.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BackupReason {
    Hourly,
    Manual,
    BeforeSwitch,
    BeforeMigration,
    BeforeRestore,
}

#[derive(Clone, Debug)]
pub struct BackupPlan {
    pub destination: PathBuf,
    pub sources: Vec<Source>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupPoint {
    pub path: PathBuf,
    pub created_at: u64,
    pub verified_at: u64,
    pub bytes: u64,
    pub reason: BackupReason,
    pub files: usize,
}

#[derive(Clone, Debug, Default)]
pub struct BackupIndex {
    pub points: Vec<BackupPoint>,
    pub unreadable: Vec<(PathBuf, String)>,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInfo {
    pub bytes: u64,
    pub sha256: String,
    pub sqlite_user_version: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inventory {
    pub projects: BTreeMap<String, String>,
    pub directories: BTreeSet<String>,
    pub files: BTreeMap<String, FileInfo>,
    pub threads: BTreeMap<String, String>,
    pub drafts: BTreeSet<String>,
    pub excluded: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Difference {
    OnlyHere,
    OnlyThere,
    Conflict,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Differences {
    pub files: BTreeMap<String, Difference>,
    pub threads: BTreeMap<String, Difference>,
}

impl Inventory {
    pub fn differences(&self, other: &Self) -> Differences {
        fn compare<T: Eq>(
            here: &BTreeMap<String, T>,
            there: &BTreeMap<String, T>,
        ) -> BTreeMap<String, Difference> {
            let mut differences = BTreeMap::new();
            for (name, value) in here {
                let difference = match there.get(name) {
                    None => Difference::OnlyHere,
                    Some(other) if value != other => Difference::Conflict,
                    Some(_) => continue,
                };
                differences.insert(name.clone(), difference);
            }
            for name in there.keys() {
                if !here.contains_key(name) {
                    differences.insert(name.clone(), Difference::OnlyThere);
                }
            }
            differences
        }
        Differences {
            files: compare(&self.files, &other.files),
            threads: compare(&self.threads, &other.threads),
        }
    }
}

#[derive(Clone, Debug)]
pub struct StagedRestore {
    pub directory: PathBuf,
    pub inventory: Inventory,
    pub notes_root: Option<PathBuf>,
    pub agent_writes: Option<PathBuf>,
}

impl StagedRestore {
    pub fn agent_writes_for(&self, state_dir: &Path, notes_root: &Path) -> Result<Option<PathBuf>> {
        if self.agent_writes.is_none() {
            return Ok(None);
        }
        Ok(Some(state_dir.join(agent_writes_name(notes_root)?)))
    }
}

fn agent_writes_name(notes_root: &Path) -> Result<String> {
    // Second Brain keys the separate log by the canonical path on this machine.
    let root = dunce::canonicalize(notes_root)?;
    let digest = Sha256::digest(root.to_string_lossy().as_bytes());
    Ok(format!("agent_writes_{}.json", hex::encode(&digest[..8])))
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    id: uuid::Uuid,
    reason: BackupReason,
    created_at: u64,
    inventory: Inventory,
}

fn unix_time() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

impl BackupPlan {
    pub fn new(destination: impl Into<PathBuf>) -> Self {
        Self {
            destination: destination.into(),
            sources: Vec::new(),
        }
    }

    pub fn inventory(&self) -> Result<Inventory> {
        snapshot::capture(self, |snapshot| Ok(snapshot.inventory.clone()))
    }

    /// Authenticates inventories and verification times without reading all file contents.
    pub fn index(&self, code: &RecoveryCode) -> Result<BackupIndex> {
        self.read_index(code, false)
    }

    pub fn checked_index(&self, code: &RecoveryCode) -> Result<BackupIndex> {
        self.read_index(code, true)
    }

    fn read_index(&self, code: &RecoveryCode, check_contents: bool) -> Result<BackupIndex> {
        let mut index = BackupIndex::default();
        for entry in fs::read_dir(&self.destination).context("Backup destination is unavailable")? {
            let entry = entry?;
            let path = entry.path();
            if path
                .extension()
                .is_none_or(|extension| extension != "zedbackup")
                || !entry.file_type()?.is_file()
            {
                continue;
            }
            index.bytes = index
                .bytes
                .checked_add(entry.metadata()?.len())
                .context("Backup size overflow")?;
            match archive::point(&path, code, check_contents) {
                Ok(point) => index.points.push(point),
                Err(error) => index.unreadable.push((path, format!("{error:#}"))),
            }
        }
        index
            .points
            .sort_by_key(|point| std::cmp::Reverse((point.created_at, point.verified_at)));
        Ok(index)
    }

    pub fn create(&self, code: &RecoveryCode, reason: BackupReason) -> Result<BackupPoint> {
        let _lock = self.lock()?;
        self.save(code, reason, None)?
            .context("No recovery point was created")
    }

    pub fn replicate(
        &self,
        point: &BackupPoint,
        code: &RecoveryCode,
        destination: &Path,
    ) -> Result<()> {
        ensure!(
            destination.is_absolute(),
            "Choose an absolute second backup path"
        );
        ensure!(
            point.path.parent() == Some(&self.destination) && archive::owns(&point.path, code)?,
            "Choose a recovery point created in the primary backup folder"
        );
        let _primary_lock = self.lock()?;
        ensure!(
            dunce::canonicalize(&self.destination)? != dunce::canonicalize(destination)?,
            "Choose a different second backup folder"
        );
        let second = Self {
            destination: destination.to_owned(),
            sources: self.sources.clone(),
        };
        let _second_lock = second.lock()?;
        let name = point
            .path
            .file_name()
            .context("Missing recovery point name")?;
        let path = destination.join(name);
        if path.try_exists()? {
            return archive::verify_replica(&path, code, point)
                .context("Check the existing second copy before retrying");
        }
        // Copy the encrypted snapshot once. Reading live files again could produce a different point.
        let mut original = snapshot::open_regular(&point.path)?;
        let mut temporary = tempfile::NamedTempFile::new_in(destination)?;
        ensure!(
            std::io::copy(&mut original, &mut temporary)? == point.bytes,
            "Incomplete second copy"
        );
        temporary.as_file().sync_all()?;
        archive::verify_replica(temporary.path(), code, point)?;
        temporary
            .persist_noclobber(&path)
            .map_err(|error| error.error)?;
        #[cfg(unix)]
        File::open(destination)?.sync_all()?;
        second.prune(
            code,
            &BackupPoint {
                path,
                ..point.clone()
            },
        )
    }

    pub fn run_if_due(&self, code: &RecoveryCode) -> Result<Option<BackupPoint>> {
        self.run_at(code, unix_time()?)
    }

    fn run_at(&self, code: &RecoveryCode, now: u64) -> Result<Option<BackupPoint>> {
        let _lock = self.lock()?;
        let index = self.index(code)?;
        let latest = index.points.first();
        if !is_due(latest.map(|point| point.created_at), now) {
            return Ok(None);
        }
        self.save(code, BackupReason::Hourly, latest)
    }

    fn lock(&self) -> Result<File> {
        snapshot::check_directory(&self.destination)
            .context("Backup destination is unavailable")?;
        let destination = dunce::canonicalize(&self.destination)?;
        for source in &self.sources {
            let path = match source {
                Source::LinkedProject {
                    root,
                    common_git_dir,
                    ..
                } => {
                    ensure!(
                        !destination.starts_with(dunce::canonicalize(common_git_dir)?),
                        "Choose a backup destination outside the Git data directory"
                    );
                    root
                }
                Source::Project { root, .. } | Source::SecondBrain { root, .. } => root,
                Source::Threads(path) | Source::Workspaces(path) | Source::Drafts(path) => path,
            };
            ensure!(
                !destination.starts_with(dunce::canonicalize(path)?),
                "Choose a backup destination outside the selected source folders"
            );
        }
        let lock_path = destination.join(".zed-backup.lock");
        let file = match File::create_new(&lock_path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                snapshot::open_regular(&lock_path)?
            }
            Err(error) => return Err(error).context("Cannot write to backup destination"),
        };
        file.try_lock().context("Cannot lock backup destination")?;
        Ok(file)
    }

    fn save(
        &self,
        code: &RecoveryCode,
        reason: BackupReason,
        latest: Option<&BackupPoint>,
    ) -> Result<Option<BackupPoint>> {
        let point = snapshot::capture(self, |snapshot| {
            if let Some(previous) = latest
                && archive::unchanged(&previous.path, code, &snapshot.inventory)?
            {
                return Ok(None);
            }
            let manifest = Manifest {
                id: uuid::Uuid::new_v4(),
                created_at: unix_time()?,
                reason,
                inventory: snapshot.inventory.clone(),
            };
            archive::publish(&self.destination, code, &manifest, snapshot).map(Some)
        })?;
        if let Some(newest) = &point {
            self.prune(code, newest)
                .context("Backup verified, but retention cleanup failed")?;
        }
        Ok(point)
    }

    fn prune(&self, code: &RecoveryCode, newest: &BackupPoint) -> Result<()> {
        let index = self.index(code)?;
        ensure!(
            index.points.contains(newest),
            "New backup cannot be read from destination"
        );
        if !index.unreadable.is_empty() {
            return Ok(());
        }
        for point in expired(&index.points) {
            if point.path != newest.path && archive::owns(&point.path, code)? {
                fs::remove_file(&point.path)?;
            }
        }
        Ok(())
    }
}

pub fn is_due(last_success: Option<u64>, now: u64) -> bool {
    last_success.is_none_or(|last| now < last || now - last >= 3600)
}

fn expired(points: &[BackupPoint]) -> Vec<&BackupPoint> {
    let mut hours = BTreeSet::new();
    let mut days = BTreeSet::new();
    let mut weeks = BTreeSet::new();
    let mut expired = Vec::new();
    for point in points {
        if point.reason != BackupReason::Hourly {
            continue;
        }
        let hour = point.created_at / 3600;
        let day = hour / 24;
        let week = (day + 3) / 7;
        if (hours.len() < 24 && hours.insert(hour))
            || (days.len() < 7 && days.insert(day))
            || (weeks.len() < 4 && weeks.insert(week))
        {
            continue;
        }
        expired.push(point);
    }
    expired
}

#[cfg(test)]
mod tests;
