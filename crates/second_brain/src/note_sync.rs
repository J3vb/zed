//! Keeps the notes of two PCs the same over a direct connection.
//!
//! The client runs [`NoteSync::sync`] and the server only answers it through
//! [`NoteSync::answer`]. This file does not know how messages travel.

use crate::SecondBrain;
use crate::project::ProjectsRegistryFile;
use crate::secrets::{ALLOW_NONSECRET_MARKER, ScanOptions, scan_text};
use crate::storage::{
    NoteFrontmatter, atomic_write_file, create_private_dir_all, now_rfc3339, parse_markdown_note,
    parse_relative_note_path, read_bounded_note_bytes, render_markdown_note, sha256_hex,
    slugify_title, title_fallback_from_path, validate_note_path,
};
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

/// The file that links repositories to projects. It travels with the notes.
pub const PROJECTS_FILE: &str = "_meta/projects.yaml";
/// Tells a folder that was emptied or swapped from one where the notes were deleted.
const MARKER_FILE: &str = ".second-brain-folder";
const KEEP_SECONDS: i64 = 30 * 24 * 60 * 60;
const BATCH_BYTES: usize = 8 * 1024 * 1024;
const MAX_ROUNDS: usize = 5;

type Hash = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pc {
    Laptop,
    Desktop,
}

impl Pc {
    pub fn other(self) -> Self {
        match self {
            Self::Laptop => Self::Desktop,
            Self::Desktop => Self::Laptop,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Laptop => "laptop",
            Self::Desktop => "desktop",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Request {
    List,
    Get {
        folder: String,
        paths: Vec<String>,
    },
    Put {
        folder: String,
        changes: Vec<FileChange>,
    },
    /// Both versions of one note, for the `conflicts` of `Finish`.
    Conflict {
        folder: String,
        texts: Box<ConflictTexts>,
    },
    Finish {
        folder: String,
        /// The folder of the PC that sends this.
        client_folder: String,
        agreed: BTreeMap<String, Hash>,
        conflicts: BTreeMap<String, Conflict>,
        /// The `chosen_over` of the listing that this sync worked with.
        used_choices: BTreeMap<String, Hash>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Response {
    /// This PC does not sync its notes (yet), or its folder was just changed.
    Off,
    Listing(Listing),
    Files(Vec<(String, String)>),
    Changed(Vec<ChangeOutcome>),
    Stored,
    Finished,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Listing {
    folder: String,
    files: BTreeMap<String, Hash>,
    /// Notes that stay where they are for now.
    held: BTreeSet<String>,
    /// The version of the client that was looked at when a version was chosen on the server.
    chosen_over: BTreeMap<String, Hash>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileChange {
    path: String,
    expected: Option<Hash>,
    text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ChangeOutcome {
    Done,
    ChangedMeanwhile,
    Failed(String),
}

/// Both versions of a note that was changed on both PCs in the same place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictTexts {
    pub path: String,
    pub before: Option<String>,
    pub laptop: String,
    pub desktop: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Laptop,
    Desktop,
    Combine,
    KeepBoth,
}

/// Why a note stays on this PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeldNote {
    /// `body_line` is the line as the note shows it, without the block on top.
    PossibleSecret {
        line: usize,
        body_line: Option<usize>,
    },
    Unreadable(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overview {
    pub is_on: bool,
    pub note_count: usize,
    pub waiting: BTreeSet<String>,
    pub conflicts: BTreeSet<String>,
    pub held: BTreeMap<String, HeldNote>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncOutcome {
    Done,
    /// The other PC is not set up for this yet.
    OtherIsOff,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FirstLook {
    pub notes_on_other: usize,
    pub notes_only_here: usize,
}

/// A version that sync replaced or removed, kept for 30 days.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptVersion {
    pub path: String,
    pub hash: String,
    pub kept_at: i64,
}

/// A note as it goes into a backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteForBackup {
    pub path: String,
    pub title: String,
    pub hash: String,
    /// `None` for a note that has to stay on this PC.
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    before: Option<Hash>,
    laptop: Hash,
    desktop: Hash,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MadeChoice {
    conflict: Conflict,
    created: Option<(String, Hash)>,
    made_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    is_on: bool,
    folder: String,
    other_folder: String,
    /// What both PCs had when they last agreed. Changes are measured from here.
    agreed: BTreeMap<String, Hash>,
    /// The version of the other PC for each choice that it does not know about yet.
    chosen_over: BTreeMap<String, Hash>,
    conflicts: BTreeMap<String, Conflict>,
    /// Choices that were undone and wait for a new one.
    reopened: BTreeMap<String, Conflict>,
    choices: BTreeMap<String, MadeChoice>,
    kept: Vec<KeptVersion>,
}

impl Conflict {
    fn version_of(&self, pc: Pc) -> &Hash {
        match pc {
            Pc::Laptop => &self.laptop,
            Pc::Desktop => &self.desktop,
        }
    }
}

struct Snapshot {
    files: BTreeMap<String, Hash>,
    held: BTreeMap<String, HeldNote>,
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Agree,
    Take,
    Give,
    Merge,
}

struct PendingPut {
    change: FileChange,
    /// The text to write here as well, once the other PC has it.
    local: Option<(Hash, String)>,
}

pub struct NoteSync {
    brain: Arc<SecondBrain>,
    pc: Mutex<Pc>,
    directory: PathBuf,
    state: Mutex<State>,
    failed: Mutex<BTreeMap<String, String>>,
    scanned: Mutex<HashMap<Hash, Option<usize>>>,
    running: smol::lock::Mutex<()>,
    /// Held while a stored text is not in the state yet, so that it is not removed.
    texts_in_use: RwLock<()>,
}

impl NoteSync {
    pub fn open(brain: Arc<SecondBrain>, state_dir: &Path, pc: Pc) -> Result<Self> {
        let root = dunce::canonicalize(brain.root_dir())
            .unwrap_or_else(|_| brain.root_dir().to_path_buf());
        let name = sha256_hex(root.to_string_lossy().as_bytes());
        let directory = state_dir.join("second_brain_sync").join(&name[..16]);
        create_private_dir_all(&directory.join("texts"))?;

        let state_path = directory.join("state.json");
        let state = match fs::read(&state_path) {
            Ok(bytes) => serde_json::from_slice::<State>(&bytes).unwrap_or_else(|error| {
                log::error!("The sync state of the notes is damaged, starting over: {error}");
                State::default()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(error) => return Err(error).context("reading the sync state of the notes"),
        };

        let this = Self {
            brain,
            pc: Mutex::new(pc),
            directory,
            state: Mutex::new(state),
            failed: Mutex::default(),
            scanned: Mutex::default(),
            running: smol::lock::Mutex::new(()),
            texts_in_use: RwLock::new(()),
        };
        if this.is_on() {
            this.check_folder()?;
            this.brain.set_this_pc(Some(pc.name().to_string()));
        }
        Ok(this)
    }

    pub fn pc(&self) -> Pc {
        *self.pc.lock()
    }

    pub fn set_pc(&self, pc: Pc) {
        *self.pc.lock() = pc;
        if self.is_on() {
            self.brain.set_this_pc(Some(pc.name().to_string()));
        }
    }

    pub fn is_on(&self) -> bool {
        self.state.lock().is_on
    }

    /// Copies the notes to a safe place and starts syncing them.
    pub fn turn_on(&self) -> Result<PathBuf> {
        let backup = self.back_up()?;
        self.change_state(|state| state.is_on = true)?;
        self.check_folder()?;
        self.brain.set_this_pc(Some(self.pc().name().to_string()));
        Ok(backup)
    }

    fn back_up(&self) -> Result<PathBuf> {
        let target = self
            .directory
            .join(format!("before-{}", now_rfc3339().replace(':', "-")));
        create_private_dir_all(&target)?;
        for path in self.list_files()? {
            let bytes = fs::read(self.absolute_path(&path))
                .with_context(|| format!("making a backup of {path}"))?;
            atomic_write_file(&target.join(&path), &bytes)?;
        }
        Ok(target)
    }

    /// Without its marker this is not the folder that was synced before. Nothing
    /// missing from it may then be taken for a deleted note.
    fn check_folder(&self) -> Result<()> {
        let marker_path = self.brain.root_dir().join(MARKER_FILE);
        let marker = match fs::read_to_string(&marker_path) {
            Ok(text) => Some(text.trim().to_string()).filter(|text| !text.is_empty()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error).context("reading the folder of the notes"),
        };
        if marker.is_some() && marker.as_deref() == Some(self.state.lock().folder.as_str()) {
            return Ok(());
        }
        let folder = Uuid::new_v4().simple().to_string();
        atomic_write_file(&marker_path, folder.as_bytes())?;
        self.change_state(|state| {
            state.folder = folder;
            forget_other_side(state);
        })
    }

    fn change_state<T>(&self, change: impl FnOnce(&mut State) -> T) -> Result<T> {
        let mut state = self.state.lock();
        let before = state.clone();
        let result = change(&mut state);
        if *state != before {
            let bytes = serde_json::to_vec(&*state)?;
            if let Err(error) = atomic_write_file(&self.directory.join("state.json"), &bytes) {
                *state = before;
                return Err(error).context("saving the sync state of the notes");
            }
        }
        Ok(result)
    }

    fn text_path(&self, hash: &str) -> PathBuf {
        self.directory.join("texts").join(hash)
    }

    fn store_text(&self, text: &str) -> Result<Hash> {
        let hash = sha256_hex(text.as_bytes());
        let path = self.text_path(&hash);
        if !path.exists() {
            atomic_write_file(&path, text.as_bytes())?;
        }
        Ok(hash)
    }

    fn stored_text(&self, hash: &str) -> Option<String> {
        let text = fs::read_to_string(self.text_path(hash)).ok()?;
        (sha256_hex(text.as_bytes()) == hash).then_some(text)
    }

    pub fn kept_versions(&self) -> Vec<KeptVersion> {
        self.state.lock().kept.clone()
    }

    pub fn kept_text(&self, version: &KeptVersion) -> Option<String> {
        self.stored_text(&version.hash)
    }

    pub fn notes_for_backup(&self) -> Result<Vec<NoteForBackup>> {
        let snapshot = self.snapshot()?;
        let mut notes = Vec::new();
        let paths: BTreeSet<_> = snapshot.files.keys().chain(snapshot.held.keys()).collect();
        for path in paths {
            let mut note = NoteForBackup {
                title: title_fallback_from_path(path),
                path: path.clone(),
                hash: String::new(),
                text: None,
            };
            if !snapshot.held.contains_key(path) {
                let Some(text) = self.read(path)? else {
                    continue;
                };
                note.title = title_of(path, &text);
                note.hash = sha256_hex(text.as_bytes());
                // It may have changed after it was checked for secrets.
                if snapshot.files.get(path) == Some(&note.hash) {
                    note.text = Some(text);
                }
            }
            notes.push(note);
        }
        Ok(notes)
    }

    /// Puts an older text back, and keeps the text that is there now.
    pub fn restore(&self, path: &str, text: &str) -> Result<()> {
        self.check_path(path)?;
        let current = self.read(path)?;
        if current.as_deref() == Some(text) {
            return Ok(());
        }
        if let Some(current) = &current {
            self.keep(path, current)?;
        }
        let expected = current.map(|current| sha256_hex(current.as_bytes()));
        ensure!(
            self.replace(path, expected.as_deref(), Some(text))?,
            "This note was just changed. Try again."
        );
        Ok(())
    }

    fn keep(&self, path: &str, text: &str) -> Result<()> {
        let _in_use = self.texts_in_use.read_recursive();
        let hash = self.store_text(text)?;
        let version = KeptVersion {
            path: path.to_string(),
            hash,
            kept_at: now(),
        };
        self.change_state(|state| state.kept.push(version))
    }

    fn clean_up(&self) -> Result<()> {
        let _nothing_in_use = self.texts_in_use.write();
        let oldest = now() - KEEP_SECONDS;
        let used = self.change_state(|state| {
            state.kept.retain(|version| version.kept_at >= oldest);
            state.choices.retain(|_, choice| choice.made_at >= oldest);
            let mut used = BTreeSet::new();
            used.extend(state.agreed.values().cloned());
            used.extend(state.chosen_over.values().cloned());
            used.extend(state.kept.iter().map(|version| version.hash.clone()));
            for conflict in state
                .conflicts
                .values()
                .chain(state.reopened.values())
                .chain(state.choices.values().map(|choice| &choice.conflict))
            {
                used.extend(conflict.before.clone());
                used.insert(conflict.laptop.clone());
                used.insert(conflict.desktop.clone());
            }
            used
        })?;
        for entry in fs::read_dir(self.directory.join("texts"))? {
            let entry = entry?;
            if !used.contains(entry.file_name().to_string_lossy().as_ref()) {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    fn check_path(&self, path: &str) -> Result<()> {
        if path != PROJECTS_FILE {
            validate_note_path(self.brain.notes_dir(), path)?;
        }
        Ok(())
    }

    fn absolute_path(&self, path: &str) -> PathBuf {
        if path == PROJECTS_FILE {
            self.brain.root_dir().join(PROJECTS_FILE)
        } else {
            self.brain.notes_dir().join(path)
        }
    }

    fn list_files(&self) -> Result<Vec<String>> {
        list_files(self.brain.root_dir())
    }

    fn read(&self, path: &str) -> Result<Option<String>> {
        let absolute = self.absolute_path(path);
        if !absolute.try_exists()? {
            return Ok(None);
        }
        let text = String::from_utf8(read_bounded_note_bytes(&absolute)?)
            .context("this file is not plain text")?;
        if path == PROJECTS_FILE {
            parse_projects(&text)?;
        }
        Ok(Some(text))
    }

    fn read_version(&self, path: &str, hash: &str) -> Result<Option<String>> {
        Ok(self
            .read(path)?
            .filter(|text| sha256_hex(text.as_bytes()) == hash))
    }

    fn replace(&self, path: &str, expected: Option<&str>, text: Option<&str>) -> Result<bool> {
        if text.is_none()
            && let Some(expected) = expected
            && let Some(old_text) = self.read_version(path, expected)?
        {
            self.keep(path, &old_text)?;
        }
        let replaced = if path == PROJECTS_FILE {
            if let Some(text) = text {
                parse_projects(text)?;
            }
            self.brain
                .replace_outside_notes(&self.absolute_path(path), expected, text)?
        } else {
            self.brain.replace_file(path, expected, text)?
        };
        Ok(replaced)
    }

    fn secret_line(&self, hash: &str, text: &str) -> Option<usize> {
        *self
            .scanned
            .lock()
            .entry(hash.to_string())
            .or_insert_with(|| {
                scan_text(
                    text,
                    ScanOptions {
                        allow_inline_override: true,
                    },
                )
                .iter()
                .map(|finding| finding.line)
                .min()
            })
    }

    fn snapshot(&self) -> Result<Snapshot> {
        let agreed = self.state.lock().agreed.clone();
        let mut snapshot = Snapshot {
            files: BTreeMap::new(),
            held: BTreeMap::new(),
        };
        for path in self.list_files()? {
            let text = match self.read(&path) {
                Ok(Some(text)) => text,
                Ok(None) => continue,
                Err(error) => {
                    snapshot
                        .held
                        .insert(path, HeldNote::Unreadable(format!("{error:#}")));
                    continue;
                }
            };
            let hash = sha256_hex(text.as_bytes());
            // What is already on both PCs can not be held back anymore.
            if agreed.get(&path) != Some(&hash)
                && let Some(line) = self.secret_line(&hash, &text)
            {
                snapshot.held.insert(
                    path.clone(),
                    HeldNote::PossibleSecret {
                        line,
                        body_line: body_line(&text, line),
                    },
                );
            }
            snapshot.files.insert(path, hash);
        }
        Ok(snapshot)
    }

    pub fn overview(&self) -> Result<Overview> {
        let snapshot = self.snapshot()?;
        let state = self.state.lock().clone();
        let mut held = snapshot.held;
        for (path, message) in self.failed.lock().iter() {
            held.entry(path.clone())
                .or_insert_with(|| HeldNote::Unreadable(message.clone()));
        }
        let conflicts = state
            .conflicts
            .keys()
            .filter(|path| snapshot.files.contains_key(*path))
            .chain(state.reopened.keys())
            .cloned()
            .collect::<BTreeSet<_>>();
        let waiting = snapshot
            .files
            .keys()
            .chain(state.agreed.keys())
            .filter(|path| {
                snapshot.files.get(*path) != state.agreed.get(*path)
                    && !held.contains_key(*path)
                    && !conflicts.contains(*path)
            })
            .cloned()
            .collect();
        Ok(Overview {
            is_on: state.is_on,
            note_count: count_notes(snapshot.files.keys()),
            waiting,
            conflicts,
            held,
        })
    }

    /// What the server says to a question of the client.
    pub fn answer(&self, request: Request) -> Result<Response> {
        if !self.is_on() {
            return Ok(Response::Off);
        }
        self.check_folder()?;
        let own_folder = self.state.lock().folder.clone();
        match request {
            Request::List => {
                let snapshot = self.snapshot()?;
                let state = self.state.lock();
                Ok(Response::Listing(Listing {
                    folder: own_folder,
                    files: snapshot.files,
                    held: snapshot
                        .held
                        .into_keys()
                        .chain(state.reopened.keys().cloned())
                        .collect(),
                    chosen_over: state.chosen_over.clone(),
                }))
            }
            Request::Get { folder, .. }
            | Request::Put { folder, .. }
            | Request::Conflict { folder, .. }
            | Request::Finish { folder, .. }
                if folder != own_folder =>
            {
                Ok(Response::Off)
            }
            Request::Get { paths, .. } => {
                let mut files = Vec::new();
                let mut size = 0;
                for path in paths {
                    self.check_path(&path)?;
                    let Some(text) = self.read(&path)? else {
                        continue;
                    };
                    size += text.len();
                    if size > BATCH_BYTES && !files.is_empty() {
                        break;
                    }
                    files.push((path, text));
                }
                Ok(Response::Files(files))
            }
            Request::Put { changes, .. } => Ok(Response::Changed(
                changes
                    .into_iter()
                    .map(|change| {
                        match self.replace(
                            &change.path,
                            change.expected.as_deref(),
                            change.text.as_deref(),
                        ) {
                            Ok(true) => ChangeOutcome::Done,
                            Ok(false) => ChangeOutcome::ChangedMeanwhile,
                            Err(error) => ChangeOutcome::Failed(format!("{error:#}")),
                        }
                    })
                    .collect(),
            )),
            Request::Conflict { texts, .. } => {
                self.store_conflict(&texts)?;
                Ok(Response::Stored)
            }
            Request::Finish {
                client_folder,
                agreed,
                conflicts: mut stored,
                used_choices,
                ..
            } => {
                for (path, conflict) in &stored {
                    self.check_path(path)?;
                    ensure!(
                        self.conflict_texts(path, conflict).is_some(),
                        "The client did not send both versions of a note"
                    );
                }
                // This PC needs them to combine changes once it is the client.
                self.store_texts(&agreed)?;
                let client = self.pc().other();
                self.change_state(|state| {
                    state
                        .chosen_over
                        .retain(|path, version| used_choices.get(path) != Some(version));
                    // A version may have been chosen here while the client was busy.
                    stored.retain(|path, conflict| {
                        state.chosen_over.get(path) != Some(conflict.version_of(client))
                    });
                    state.conflicts = stored;
                    state.agreed = agreed;
                    state.other_folder = client_folder;
                })?;
                self.clean_up()?;
                Ok(Response::Finished)
            }
        }
    }

    /// Brings the notes of both PCs together. Runs on the client.
    pub async fn sync<Ask, Answer>(&self, ask: Ask) -> Result<SyncOutcome>
    where
        Ask: Fn(Request) -> Answer,
        Answer: Future<Output = Result<Response>>,
    {
        let _running = self.running.lock().await;
        ensure!(self.is_on(), "The notes are not set up on this PC");
        self.check_folder()?;
        self.failed.lock().clear();
        for _ in 0..MAX_ROUNDS {
            match self.sync_round(&ask).await? {
                Round::Done => {
                    self.clean_up()?;
                    return Ok(SyncOutcome::Done);
                }
                Round::ChangedMeanwhile => {}
                Round::OtherIsOff => return Ok(SyncOutcome::OtherIsOff),
            }
        }
        bail!("The notes keep changing, trying again later")
    }

    async fn sync_round<Ask, Answer>(&self, ask: &Ask) -> Result<Round>
    where
        Ask: Fn(Request) -> Answer,
        Answer: Future<Output = Result<Response>>,
    {
        let listing = match ask(Request::List).await? {
            Response::Listing(listing) => listing,
            Response::Off => return Ok(Round::OtherIsOff),
            _ => bail!("The other PC gave an unexpected answer"),
        };
        let local = self.snapshot()?;
        let state = self.change_state(|state| {
            if state.other_folder != listing.folder {
                forget_other_side(state);
                state.other_folder = listing.folder.clone();
            }
            // Choosing replaces the version of the other PC that was seen then.
            for (path, version) in state.chosen_over.iter().chain(&listing.chosen_over) {
                state.agreed.insert(path.clone(), version.clone());
            }
            state.clone()
        })?;
        let used_choices = &state.chosen_over;

        let failed = self.failed.lock().clone();
        let paths = local
            .files
            .keys()
            .chain(listing.files.keys())
            .chain(state.agreed.keys())
            .cloned()
            .collect::<BTreeSet<_>>();
        let mut conflicts = BTreeMap::new();
        let mut agreed = BTreeMap::new();
        let mut needed = Vec::new();
        let mut puts = Puts::default();
        let mut round = RoundProgress::default();

        for path in paths {
            let here = local.files.get(&path);
            let there = listing.files.get(&path);
            let before = state.agreed.get(&path);
            let step = next_step(before, here, there);
            if step == Step::Agree {
                agreed.insert(path, here.cloned());
                continue;
            }
            if local.held.contains_key(&path)
                || listing.held.contains(&path)
                || state.reopened.contains_key(&path)
                || failed.contains_key(&path)
            {
                // A held note keeps the choice that was already open for it.
                if let Some(conflict) = state.conflicts.get(&path) {
                    conflicts.insert(path, conflict.clone());
                }
                continue;
            }
            match step {
                Step::Agree => {}
                Step::Take if there.is_none() => {
                    if self.replace_or_note_failure(&path, here, None, &mut round)? {
                        agreed.insert(path, None);
                    }
                }
                Step::Take | Step::Merge => needed.push(path),
                Step::Give => {
                    let text = match here {
                        Some(hash) => match self.read_version(&path, hash)? {
                            Some(text) => Some(text),
                            None => {
                                round.changed_meanwhile = true;
                                continue;
                            }
                        },
                        None => None,
                    };
                    puts.add(PendingPut {
                        change: FileChange {
                            path,
                            expected: there.cloned(),
                            text,
                        },
                        local: None,
                    });
                }
            }
            if puts.size >= BATCH_BYTES {
                self.send(ask, &listing.folder, &mut puts, &mut round)
                    .await?;
            }
        }
        self.record_agreed(agreed)?;
        // Deletions first, so a note that was only renamed in upper and lower case fits.
        puts.changes.sort_by_key(|put| put.change.text.is_some());
        self.send(ask, &listing.folder, &mut puts, &mut round)
            .await?;

        while !needed.is_empty() {
            let files = match ask(Request::Get {
                folder: listing.folder.clone(),
                paths: needed.clone(),
            })
            .await?
            {
                Response::Files(files) => files,
                Response::Off => return Ok(Round::ChangedMeanwhile),
                _ => bail!("The other PC gave an unexpected answer"),
            };
            // The server skips what is gone and stops when the answer gets too large.
            let Some((last, _)) = files.last() else {
                round.changed_meanwhile = true;
                break;
            };
            let Some(position) = needed.iter().position(|path| path == last) else {
                bail!("The other PC sent a note that was not asked for");
            };
            let handled = needed.drain(..=position).collect::<BTreeSet<_>>();
            if files.len() < handled.len() {
                round.changed_meanwhile = true;
            }

            let mut agreed = BTreeMap::new();
            for (path, text) in files {
                ensure!(
                    handled.contains(&path),
                    "The other PC sent a note that was not asked for"
                );
                let there = sha256_hex(text.as_bytes());
                if listing.files.get(&path) != Some(&there) {
                    round.changed_meanwhile = true;
                    continue;
                }
                let here = local.files.get(&path);
                let before = state.agreed.get(&path);
                if next_step(before, here, Some(&there)) == Step::Take {
                    if self.replace_or_note_failure(&path, here, Some(&text), &mut round)? {
                        agreed.insert(path, Some(there));
                    }
                    continue;
                }
                let Some(here) = here else { continue };
                let Some(own_text) = self.read_version(&path, here)? else {
                    round.changed_meanwhile = true;
                    continue;
                };
                let before_text = before.and_then(|hash| self.stored_text(hash));
                match merge_file(&path, before_text.as_deref(), &text, &own_text) {
                    Some(merged) => puts.add(PendingPut {
                        change: FileChange {
                            path,
                            expected: Some(there),
                            text: Some(merged.clone()),
                        },
                        local: Some((here.clone(), merged)),
                    }),
                    None => {
                        let (laptop, desktop) = match self.pc() {
                            Pc::Laptop => (own_text, text),
                            Pc::Desktop => (text, own_text),
                        };
                        let conflict = self.store_conflict(&ConflictTexts {
                            path: path.clone(),
                            before: before_text,
                            laptop,
                            desktop,
                        })?;
                        conflicts.insert(path, conflict);
                    }
                }
            }
            self.record_agreed(agreed)?;
            self.send(ask, &listing.folder, &mut puts, &mut round)
                .await?;
        }

        if round.changed_meanwhile {
            return Ok(Round::ChangedMeanwhile);
        }
        // One at a time, because together they can be too large for one message.
        for (path, conflict) in &conflicts {
            let texts = self
                .conflict_texts(path, conflict)
                .context("a version of a note is not there anymore")?;
            let request = Request::Conflict {
                folder: listing.folder.clone(),
                texts: Box::new(texts),
            };
            match ask(request).await? {
                Response::Stored => {}
                Response::Off => return Ok(Round::ChangedMeanwhile),
                _ => bail!("The other PC gave an unexpected answer"),
            }
        }
        let server = self.pc().other();
        let agreed = self.change_state(|state| {
            // A version may have been chosen here in the meantime.
            conflicts.retain(|path, conflict| {
                state.chosen_over.get(path) != Some(conflict.version_of(server))
            });
            state.conflicts = conflicts.clone();
            state.agreed.clone()
        })?;
        match ask(Request::Finish {
            folder: listing.folder,
            client_folder: state.folder.clone(),
            agreed,
            conflicts,
            used_choices: listing.chosen_over,
        })
        .await?
        {
            Response::Finished => {
                self.change_state(|state| {
                    state
                        .chosen_over
                        .retain(|path, version| used_choices.get(path) != Some(version));
                })?;
                Ok(Round::Done)
            }
            Response::Off => Ok(Round::ChangedMeanwhile),
            _ => bail!("The other PC gave an unexpected answer"),
        }
    }

    async fn send<Ask, Answer>(
        &self,
        ask: &Ask,
        folder: &str,
        puts: &mut Puts,
        round: &mut RoundProgress,
    ) -> Result<()>
    where
        Ask: Fn(Request) -> Answer,
        Answer: Future<Output = Result<Response>>,
    {
        let puts = std::mem::take(puts).changes;
        if puts.is_empty() {
            return Ok(());
        }
        let request = Request::Put {
            folder: folder.to_string(),
            changes: puts.iter().map(|put| put.change.clone()).collect(),
        };
        let outcomes = match ask(request).await? {
            Response::Changed(outcomes) if outcomes.len() == puts.len() => outcomes,
            Response::Off => {
                round.changed_meanwhile = true;
                return Ok(());
            }
            _ => bail!("The other PC gave an unexpected answer"),
        };
        let mut agreed = BTreeMap::new();
        for (put, outcome) in puts.into_iter().zip(outcomes) {
            let path = put.change.path;
            match outcome {
                ChangeOutcome::Done => {
                    if let Some((expected, text)) = put.local
                        && !self.replace_or_note_failure(
                            &path,
                            Some(&expected),
                            Some(&text),
                            round,
                        )?
                    {
                        continue;
                    }
                    let hash = match put.change.text {
                        Some(text) => Some(self.store_text(&text)?),
                        None => None,
                    };
                    agreed.insert(path, hash);
                }
                ChangeOutcome::ChangedMeanwhile => round.changed_meanwhile = true,
                ChangeOutcome::Failed(message) => {
                    log::error!("The other PC could not save the note {path}: {message}");
                    self.failed.lock().insert(path, message);
                }
            }
        }
        self.record_agreed(agreed)
    }

    fn replace_or_note_failure(
        &self,
        path: &str,
        expected: Option<&Hash>,
        text: Option<&str>,
        round: &mut RoundProgress,
    ) -> Result<bool> {
        match self.replace(path, expected.map(String::as_str), text) {
            Ok(true) => {
                if let Some(text) = text {
                    self.store_text(text)?;
                }
                Ok(true)
            }
            Ok(false) => {
                round.changed_meanwhile = true;
                Ok(false)
            }
            Err(error) => {
                log::error!("Could not save the note {path}: {error:#}");
                self.failed
                    .lock()
                    .insert(path.to_string(), format!("{error:#}"));
                Ok(false)
            }
        }
    }

    fn record_agreed(&self, agreed: BTreeMap<String, Option<Hash>>) -> Result<()> {
        for (path, hash) in &agreed {
            if let Some(hash) = hash
                && !self.text_path(hash).exists()
                && let Some(text) = self.read_version(path, hash)?
            {
                self.store_text(&text)?;
            }
        }
        self.change_state(|state| {
            for (path, hash) in agreed {
                state.conflicts.remove(&path);
                state.chosen_over.remove(&path);
                match hash {
                    Some(hash) => state.agreed.insert(path, hash),
                    None => state.agreed.remove(&path),
                };
            }
        })
    }

    fn store_texts(&self, hashes: &BTreeMap<String, Hash>) -> Result<()> {
        for (path, hash) in hashes {
            if !self.text_path(hash).exists()
                && let Some(text) = self.read_version(path, hash)?
            {
                self.store_text(&text)?;
            }
        }
        Ok(())
    }

    fn store_conflict(&self, texts: &ConflictTexts) -> Result<Conflict> {
        Ok(Conflict {
            before: match &texts.before {
                Some(before) => Some(self.store_text(before)?),
                None => None,
            },
            laptop: self.store_text(&texts.laptop)?,
            desktop: self.store_text(&texts.desktop)?,
        })
    }

    fn conflict_texts(&self, path: &str, conflict: &Conflict) -> Option<ConflictTexts> {
        Some(ConflictTexts {
            path: path.to_string(),
            before: conflict
                .before
                .as_deref()
                .and_then(|hash| self.stored_text(hash)),
            laptop: self.stored_text(&conflict.laptop)?,
            desktop: self.stored_text(&conflict.desktop)?,
        })
    }

    /// Both versions, with this PC's own version as it is now.
    pub fn conflict(&self, path: &str) -> Result<Option<ConflictTexts>> {
        let state = self.state.lock().clone();
        if let Some(conflict) = state.reopened.get(path) {
            return Ok(self.conflict_texts(path, conflict));
        }
        let Some(mut texts) = state
            .conflicts
            .get(path)
            .and_then(|conflict| self.conflict_texts(path, conflict))
        else {
            return Ok(None);
        };
        let Some(own_text) = self.read(path)? else {
            return Ok(None);
        };
        match self.pc() {
            Pc::Laptop => texts.laptop = own_text,
            Pc::Desktop => texts.desktop = own_text,
        }
        Ok(Some(texts))
    }

    /// Uses a version for both PCs. Returns the new note that "keep both" made.
    pub fn choose(&self, texts: &ConflictTexts, choice: Choice) -> Result<Option<String>> {
        let _in_use = self.texts_in_use.read_recursive();
        let path = texts.path.as_str();
        ensure!(
            self.conflict(path)?.as_ref() == Some(texts),
            "This note was just changed. Look at both versions again."
        );
        let current = self
            .read(path)?
            .ok_or_else(|| anyhow!("This note is not there anymore"))?;

        let mut extra_note = None;
        let text = match choice {
            Choice::Laptop => texts.laptop.clone(),
            Choice::Desktop => texts.desktop.clone(),
            Choice::Combine => combine(texts),
            Choice::KeepBoth => {
                ensure!(path != PROJECTS_FILE, "This file can not be kept twice");
                extra_note = Some(with_pc_in_title(path, &texts.desktop, Pc::Desktop)?);
                with_pc_in_title(path, &texts.laptop, Pc::Laptop)?
            }
        };

        self.keep(path, &texts.laptop)?;
        self.keep(path, &texts.desktop)?;
        if current != texts.laptop && current != texts.desktop {
            self.keep(path, &current)?;
        }
        let created = match extra_note {
            Some(extra_text) => Some((
                self.create_next_to(path, &extra_text)?,
                sha256_hex(extra_text.as_bytes()),
            )),
            None => None,
        };
        let current_hash = sha256_hex(current.as_bytes());
        if !self.replace(path, Some(&current_hash), Some(&text))? {
            self.remove_created(&created)?;
            bail!("This note was just changed. Look at both versions again.");
        }

        let conflict = self.store_conflict(texts)?;
        let new_path = created.as_ref().map(|(path, _)| path.clone());
        self.change_state(|state| {
            if state.reopened.remove(path).is_none() {
                let version = conflict.version_of(self.pc().other());
                state.chosen_over.insert(path.to_string(), version.clone());
            }
            state.conflicts.remove(path);
            state.choices.insert(
                path.to_string(),
                MadeChoice {
                    conflict,
                    created,
                    made_at: now(),
                },
            );
        })?;
        Ok(new_path)
    }

    /// Asks for a choice again. Until then the note keeps the text of the last one.
    pub fn undo_choice(&self, path: &str) -> Result<()> {
        let made = self
            .state
            .lock()
            .choices
            .get(path)
            .cloned()
            .ok_or_else(|| anyhow!("This choice can not be undone anymore"))?;
        self.remove_created(&made.created)?;
        self.change_state(|state| {
            state.choices.remove(path);
            state.reopened.insert(path.to_string(), made.conflict);
        })
    }

    fn remove_created(&self, created: &Option<(String, Hash)>) -> Result<()> {
        if let Some((path, hash)) = created {
            // One that was changed since then is a note of its own.
            self.replace(path, Some(hash), None)?;
        }
        Ok(())
    }

    fn create_next_to(&self, path: &str, text: &str) -> Result<String> {
        let (directory, _) = path
            .rsplit_once('/')
            .ok_or_else(|| anyhow!("{path} is not a note"))?;
        let title = parse_markdown_note(text.as_bytes(), &title_fallback_from_path(path), None)?;
        let name = slugify_title(&title.title);
        for number in 1..1000 {
            let new_path = if number == 1 {
                format!("{directory}/{name}.md")
            } else {
                format!("{directory}/{name}-{number}.md")
            };
            if self.replace(&new_path, None, Some(text))? {
                return Ok(new_path);
            }
        }
        bail!("There is no free name for the second note")
    }

    /// Marks a line as not being a secret, so the note can go to the other PC.
    pub fn allow_line(&self, path: &str, line: usize) -> Result<()> {
        self.change_line(path, line, |line| {
            Some(format!("{} {ALLOW_NONSECRET_MARKER}", line.trim_end()))
        })
    }

    pub fn remove_line(&self, path: &str, line: usize) -> Result<()> {
        self.change_line(path, line, |_| None)
    }

    fn change_line(
        &self,
        path: &str,
        line: usize,
        change: impl FnOnce(&str) -> Option<String>,
    ) -> Result<()> {
        let text = self
            .read(path)?
            .ok_or_else(|| anyhow!("This note is not there anymore"))?;
        let hash = sha256_hex(text.as_bytes());
        ensure!(
            self.secret_line(&hash, &text) == Some(line),
            "This note was just changed. Look at the line again."
        );
        let mut change = Some(change);
        let mut changed = String::with_capacity(text.len());
        for (index, old_line) in text.split_inclusive('\n').enumerate() {
            let change = if index + 1 == line {
                change.take()
            } else {
                None
            };
            match change {
                Some(change) => {
                    let content = old_line.trim_end_matches(['\r', '\n']);
                    if let Some(new_line) = change(content) {
                        changed.push_str(&new_line);
                        changed.push_str(&old_line[content.len()..]);
                    }
                }
                None => changed.push_str(old_line),
            }
        }
        ensure!(
            self.replace(path, Some(&hash), Some(&changed))?,
            "This note was just changed. Look at the line again."
        );
        Ok(())
    }
}

/// What the first sync will do for the folder `root`, without changing anything.
/// `None` when the server is not set up yet.
pub async fn first_look<Ask, Answer>(root: &Path, ask: Ask) -> Result<Option<FirstLook>>
where
    Ask: Fn(Request) -> Answer,
    Answer: Future<Output = Result<Response>>,
{
    let listing = match ask(Request::List).await? {
        Response::Listing(listing) => listing,
        Response::Off => return Ok(None),
        _ => bail!("The other PC gave an unexpected answer"),
    };
    let own_files = if root.join("notes").try_exists()? {
        list_files(root)?
    } else {
        Vec::new()
    };
    Ok(Some(FirstLook {
        notes_on_other: count_notes(listing.files.keys()),
        notes_only_here: count_notes(
            own_files
                .iter()
                .filter(|path| !listing.files.contains_key(*path)),
        ),
    }))
}

/// Fails when a folder can not be read, so its notes never look deleted.
pub fn title_of(path: &str, text: &str) -> String {
    let fallback = title_fallback_from_path(path);
    parse_markdown_note(text.as_bytes(), &fallback, None).map_or(fallback, |note| note.title)
}

/// The text of a note without the block on top.
pub fn body_of(text: &str) -> String {
    parse_markdown_note(text.as_bytes(), "", None)
        .map_or_else(|_| text.to_string(), |note| note.body)
}

fn list_files(root: &Path) -> Result<Vec<String>> {
    let notes_dir = root.join("notes");
    let mut paths = Vec::new();
    for entry in walkdir::WalkDir::new(&notes_dir).follow_links(false) {
        let entry = entry.context("reading the folder of the notes")?;
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(&notes_dir)?
            .to_string_lossy()
            .replace('\\', "/");
        if let Ok(parsed) = parse_relative_note_path(&relative) {
            paths.push(parsed.relative_path);
        }
    }
    if root
        .join(PROJECTS_FILE)
        .try_exists()
        .context("reading the list of projects")?
    {
        paths.push(PROJECTS_FILE.to_string());
    }
    Ok(paths)
}

/// One of the two versions, ready to show next to the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionToCompare {
    pub updated: Option<String>,
    pub lines: Vec<ComparedLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComparedLine {
    Same(String),
    Different(String),
    /// This many lines that are the same in both versions.
    Skipped(usize),
}

impl ConflictTexts {
    pub fn title(&self) -> String {
        title_of(&self.path, &self.laptop)
    }

    /// The laptop version and the desktop version.
    pub fn compare(&self) -> (VersionToCompare, VersionToCompare) {
        let fallback = title_fallback_from_path(&self.path);
        let read = |text: &str| match parse_markdown_note(text.as_bytes(), &fallback, None) {
            Ok(note) => (
                note.title,
                note.frontmatter.tags.join(", "),
                note.frontmatter.updated,
                with_line_end(&note.body),
            ),
            Err(_) => (String::new(), String::new(), None, with_line_end(text)),
        };
        let (laptop_title, laptop_tags, laptop_updated, laptop_body) = read(&self.laptop);
        let (desktop_title, desktop_tags, desktop_updated, desktop_body) = read(&self.desktop);
        let mut laptop = Vec::new();
        let mut desktop = Vec::new();
        for (name, on_laptop, on_desktop) in [
            ("Title", laptop_title, desktop_title),
            ("Tags", laptop_tags, desktop_tags),
        ] {
            if on_laptop != on_desktop {
                laptop.push(ComparedLine::Different(format!("{name}: {on_laptop}")));
                desktop.push(ComparedLine::Different(format!("{name}: {on_desktop}")));
            }
        }
        for change in similar::TextDiff::from_lines(&laptop_body, &desktop_body).iter_all_changes()
        {
            let line = change.value().trim_end().to_string();
            match change.tag() {
                similar::ChangeTag::Equal => {
                    laptop.push(ComparedLine::Same(line.clone()));
                    desktop.push(ComparedLine::Same(line));
                }
                similar::ChangeTag::Delete => laptop.push(ComparedLine::Different(line)),
                similar::ChangeTag::Insert => desktop.push(ComparedLine::Different(line)),
            }
        }
        (
            VersionToCompare {
                updated: laptop_updated,
                lines: skip_same_lines(laptop),
            },
            VersionToCompare {
                updated: desktop_updated,
                lines: skip_same_lines(desktop),
            },
        )
    }
}

/// Keeps three lines around each difference.
fn skip_same_lines(lines: Vec<ComparedLine>) -> Vec<ComparedLine> {
    const CONTEXT: usize = 3;
    let differences = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| matches!(line, ComparedLine::Different(_)))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if differences.is_empty() || lines.len() <= 4 * CONTEXT {
        return lines;
    }
    let mut shown = Vec::new();
    for (index, line) in lines.into_iter().enumerate() {
        let next = differences.partition_point(|difference| *difference < index);
        let is_near = [next.checked_sub(1), Some(next)]
            .into_iter()
            .flatten()
            .filter_map(|position| differences.get(position))
            .any(|difference| difference.abs_diff(index) <= CONTEXT);
        if is_near {
            shown.push(line);
        } else if let Some(ComparedLine::Skipped(count)) = shown.last_mut() {
            *count += 1;
        } else {
            shown.push(ComparedLine::Skipped(1));
        }
    }
    shown
}

enum Round {
    Done,
    ChangedMeanwhile,
    OtherIsOff,
}

#[derive(Default)]
struct RoundProgress {
    changed_meanwhile: bool,
}

#[derive(Default)]
struct Puts {
    changes: Vec<PendingPut>,
    size: usize,
}

impl Puts {
    fn add(&mut self, put: PendingPut) {
        self.size += put.change.text.as_ref().map_or(0, String::len);
        self.changes.push(put);
    }
}

fn forget_other_side(state: &mut State) {
    state.other_folder.clear();
    state.agreed.clear();
    state.chosen_over.clear();
    state.conflicts.clear();
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

fn count_notes<'a>(paths: impl Iterator<Item = &'a String>) -> usize {
    paths.filter(|path| *path != PROJECTS_FILE).count()
}

/// Seen from the desktop: `here` is its own version, `there` the one on the laptop.
fn next_step(before: Option<&Hash>, here: Option<&Hash>, there: Option<&Hash>) -> Step {
    if here == there {
        Step::Agree
    } else if here == before || here.is_none() && there != before {
        Step::Take
    } else if there == before || there.is_none() {
        Step::Give
    } else {
        Step::Merge
    }
}

fn parse_projects(text: &str) -> Result<ProjectsRegistryFile> {
    if text.trim().is_empty() {
        return Ok(ProjectsRegistryFile::default());
    }
    serde_yaml::from_str(text).context("the list of projects can not be read")
}

fn body_line(text: &str, line: usize) -> Option<usize> {
    let parsed = parse_markdown_note(text.as_bytes(), "", None).ok()?;
    let lines_above = text.lines().count() - parsed.body.lines().count();
    line.checked_sub(lines_above).filter(|line| *line > 0)
}

/// The value that one side changed, or `None` when both changed it differently.
fn merge_value<'a, T: PartialEq>(before: &'a T, laptop: &'a T, desktop: &'a T) -> Option<&'a T> {
    if laptop == desktop || desktop == before {
        Some(laptop)
    } else if laptop == before {
        Some(desktop)
    } else {
        None
    }
}

fn merge_file(path: &str, before: Option<&str>, laptop: &str, desktop: &str) -> Option<String> {
    if path == PROJECTS_FILE {
        return merge_projects(before, laptop, desktop);
    }
    let parse = |text: &str| parse_markdown_note(text.as_bytes(), "", None).ok();
    let laptop = parse(laptop)?;
    let desktop = parse(desktop)?;
    let before = match before {
        Some(before) => Some(parse(before)?),
        None => None,
    };
    let body = merge_body(
        before.as_ref().map(|note| note.body.as_str()),
        &laptop.body,
        &desktop.body,
    )?;
    let frontmatter = merge_frontmatter(
        &before.map(|note| note.frontmatter).unwrap_or_default(),
        &laptop.frontmatter,
        &desktop.frontmatter,
    )?;
    if frontmatter == NoteFrontmatter::default() {
        return Some(body);
    }
    render_markdown_note(&frontmatter, &body).ok()
}

fn merge_body(before: Option<&str>, laptop: &str, desktop: &str) -> Option<String> {
    let laptop = with_line_end(laptop);
    let desktop = with_line_end(desktop);
    if laptop == desktop {
        return Some(laptop);
    }
    let before = with_line_end(before?);
    diffy::merge(&before, &laptop, &desktop).ok()
}

fn with_line_end(text: &str) -> String {
    let mut text = text.replace("\r\n", "\n");
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

fn merge_frontmatter(
    before: &NoteFrontmatter,
    laptop: &NoteFrontmatter,
    desktop: &NoteFrontmatter,
) -> Option<NoteFrontmatter> {
    let newer = if desktop.updated > laptop.updated {
        desktop
    } else {
        laptop
    };
    let mut extra = BTreeMap::new();
    for key in laptop.extra.keys().chain(desktop.extra.keys()) {
        let value = merge_value(
            &before.extra.get(key),
            &laptop.extra.get(key),
            &desktop.extra.get(key),
        )
        .copied()
        .unwrap_or_else(|| newer.extra.get(key));
        if let Some(value) = value {
            extra.insert(key.clone(), value.clone());
        }
    }
    let mut tags = Vec::new();
    for tag in laptop.tags.iter().chain(&desktop.tags) {
        let is_removed =
            before.tags.contains(tag) && !(laptop.tags.contains(tag) && desktop.tags.contains(tag));
        if !is_removed && !tags.contains(tag) {
            tags.push(tag.clone());
        }
    }
    Some(NoteFrontmatter {
        title: merge_value(&before.title, &laptop.title, &desktop.title)?.clone(),
        project: merge_value(&before.project, &laptop.project, &desktop.project)?.clone(),
        tags,
        updated: newer.updated.clone(),
        updated_by: newer.updated_by.clone(),
        updated_on: newer.updated_on.clone(),
        conflict_of: merge_value(
            &before.conflict_of,
            &laptop.conflict_of,
            &desktop.conflict_of,
        )?
        .clone(),
        extra,
    })
}

/// Links between repositories and projects never need a choice: both sets are kept.
fn merge_projects(before: Option<&str>, laptop: &str, desktop: &str) -> Option<String> {
    if let Some(before) = before
        && let Ok(merged) = diffy::merge(before, laptop, desktop)
        && parse_projects(&merged).is_ok()
    {
        return Some(merged);
    }
    let mut merged = parse_projects(laptop).ok()?;
    for (slug, entry) in parse_projects(desktop).ok()?.projects {
        let target = merged.projects.entry(slug).or_default();
        target.name = target.name.take().or(entry.name);
        for (values, added) in [
            (&mut target.remotes, entry.remotes),
            (&mut target.aliases, entry.aliases),
        ] {
            for value in added {
                if !values.contains(&value) {
                    values.push(value);
                }
            }
        }
    }
    serde_yaml::to_string(&merged).ok()
}

/// One note with everything from both versions, for the person to tidy up.
fn combine(texts: &ConflictTexts) -> String {
    let parse = |text: &str| parse_markdown_note(text.as_bytes(), "", None).ok();
    let (Some(laptop), Some(desktop)) = (parse(&texts.laptop), parse(&texts.desktop)) else {
        return combine_lines(None, &texts.laptop, &texts.desktop);
    };
    let before = texts.before.as_deref().and_then(parse);
    let body = combine_lines(
        before.as_ref().map(|note| note.body.as_str()),
        &laptop.body,
        &desktop.body,
    );
    let before = before.map(|note| note.frontmatter).unwrap_or_default();
    let mut desktop = desktop.frontmatter;
    if merge_frontmatter(&before, &laptop.frontmatter, &desktop).is_none() {
        desktop.title = laptop.frontmatter.title.clone();
        desktop.project = laptop.frontmatter.project.clone();
        desktop.conflict_of = laptop.frontmatter.conflict_of.clone();
    }
    merge_frontmatter(&before, &laptop.frontmatter, &desktop)
        .filter(|frontmatter| *frontmatter != NoteFrontmatter::default())
        .and_then(|frontmatter| render_markdown_note(&frontmatter, &body).ok())
        .unwrap_or(body)
}

fn combine_lines(before: Option<&str>, laptop: &str, desktop: &str) -> String {
    let laptop = with_line_end(laptop);
    let desktop = with_line_end(desktop);
    if let Some(before) = before {
        const MARKER_LENGTH: usize = 64;
        let before = with_line_end(before);
        let mut options = diffy::MergeOptions::new();
        options
            .set_conflict_marker_length(MARKER_LENGTH)
            .set_conflict_style(diffy::ConflictStyle::Merge);
        return match options.merge(&before, &laptop, &desktop) {
            Ok(merged) => merged,
            Err(marked) => marked
                .split_inclusive('\n')
                .filter(|line| {
                    !['<', '=', '>']
                        .iter()
                        .any(|marker| line.starts_with(&marker.to_string().repeat(MARKER_LENGTH)))
                })
                .collect(),
        };
    }
    similar::TextDiff::from_lines(&laptop, &desktop)
        .iter_all_changes()
        .map(|change| change.value())
        .collect()
}

fn with_pc_in_title(path: &str, text: &str, pc: Pc) -> Result<String> {
    let mut note = parse_markdown_note(text.as_bytes(), &title_fallback_from_path(path), None)?;
    note.frontmatter.title = Some(format!("{} ({})", note.title, pc.name()));
    Ok(render_markdown_note(&note.frontmatter, &note.body)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SecondBrainConfig, WriteNoteRequest};
    use tempfile::TempDir;

    struct TestPc {
        sync: NoteSync,
        directory: TempDir,
    }

    impl TestPc {
        fn new(pc: Pc) -> Self {
            let this = Self::without_sync(pc);
            this.sync.turn_on().expect("turning on");
            this
        }

        fn without_sync(pc: Pc) -> Self {
            let directory = TempDir::new().expect("temp directory");
            let sync = Self::open(&directory, pc);
            Self { sync, directory }
        }

        fn open(directory: &TempDir, pc: Pc) -> NoteSync {
            let config = SecondBrainConfig::new(directory.path().join("notes folder"))
                .with_index_path(directory.path().join("index/index.sqlite"));
            let brain = Arc::new(SecondBrain::open(config).expect("opening the notes"));
            NoteSync::open(brain, &directory.path().join("state"), pc).expect("opening the sync")
        }

        fn restart(&mut self) {
            self.sync = Self::open(&self.directory, self.sync.pc());
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.sync.absolute_path(path);
            fs::create_dir_all(path.parent().expect("parent")).expect("creating the folder");
            fs::write(path, text).expect("writing the note");
        }

        fn delete(&self, path: &str) {
            fs::remove_file(self.sync.absolute_path(path)).expect("deleting the note");
        }

        fn read(&self, path: &str) -> Option<String> {
            fs::read_to_string(self.sync.absolute_path(path)).ok()
        }

        fn overview(&self) -> Overview {
            self.sync.overview().expect("overview")
        }

        fn is_calm(&self) -> bool {
            let overview = self.overview();
            overview.waiting.is_empty() && overview.conflicts.is_empty() && overview.held.is_empty()
        }
    }

    fn pair() -> (TestPc, TestPc) {
        (TestPc::new(Pc::Laptop), TestPc::new(Pc::Desktop))
    }

    fn try_sync(laptop: &TestPc, desktop: &TestPc) -> Result<SyncOutcome> {
        smol::block_on(desktop.sync.sync(|request| async move {
            let request = serde_json::from_slice(&serde_json::to_vec(&request)?)?;
            let response = laptop.sync.answer(request)?;
            Ok(serde_json::from_slice(&serde_json::to_vec(&response)?)?)
        }))
    }

    fn sync(laptop: &TestPc, desktop: &TestPc) {
        assert_eq!(
            try_sync(laptop, desktop).expect("syncing"),
            SyncOutcome::Done
        );
    }

    #[test]
    fn the_pcs_can_switch_roles() {
        const BASE: &str = "# A\n\none\ntwo\nthree\nfour\nfive\n";
        let (laptop, desktop) = pair();
        laptop.write("shared/a.md", BASE);
        desktop.write("shared/b.md", BASE);
        sync(&laptop, &desktop);
        laptop.write("shared/a.md", &BASE.replace("one", "laptop"));
        desktop.write("shared/a.md", &BASE.replace("five", "desktop"));
        desktop.write("shared/b.md", &BASE.replace("one", "laptop"));
        laptop.write("shared/b.md", &BASE.replace("five", "desktop"));
        // From here on the laptop is the client.
        sync(&desktop, &laptop);
        let both = BASE.replace("one", "laptop").replace("five", "desktop");
        for pc in [&laptop, &desktop] {
            assert_eq!(pc.read("shared/a.md").as_deref(), Some(both.as_str()));
            assert_eq!(pc.read("shared/b.md").as_deref(), Some(both.as_str()));
            assert!(pc.is_calm());
        }
    }

    #[test]
    fn a_choice_stays_made_when_the_pcs_switch_roles() {
        for chooses_on_laptop in [true, false] {
            for laptop_was_server in [true, false] {
                let (laptop, desktop) = pair();
                let (server, client) = if laptop_was_server {
                    (&laptop, &desktop)
                } else {
                    (&desktop, &laptop)
                };
                laptop.write(PATH, "# Release steps\n\ntwo\n");
                sync(server, client);
                laptop.write(PATH, "# Release steps\n\non the laptop\n");
                desktop.write(PATH, "# Release steps\n\non the desktop\n");
                sync(server, client);
                let chooser = if chooses_on_laptop { &laptop } else { &desktop };
                let texts = chooser
                    .sync
                    .conflict(PATH)
                    .expect("reading")
                    .expect("a conflict");
                assert!(texts.laptop.contains("on the laptop"));
                assert!(texts.desktop.contains("on the desktop"));
                let other_version = if chooses_on_laptop {
                    Choice::Desktop
                } else {
                    Choice::Laptop
                };
                chooser
                    .sync
                    .choose(&texts, other_version)
                    .expect("choosing");
                sync(client, server);
                for pc in [&laptop, &desktop] {
                    let text = pc.read(PATH).expect("note");
                    assert_eq!(text.contains("on the desktop"), chooses_on_laptop);
                    assert!(pc.is_calm());
                }
            }
        }
    }

    const PATH: &str = "projects/zed/notes/release-steps.md";

    fn conflicting_pair() -> (TestPc, TestPc) {
        let (laptop, desktop) = pair();
        laptop.write(PATH, "# Release steps\n\none\ntwo\nthree\n");
        sync(&laptop, &desktop);
        laptop.write(PATH, "# Release steps\n\none\ntwo on the laptop\nthree\n");
        desktop.write(PATH, "# Release steps\n\none\ntwo on the desktop\nthree\n");
        sync(&laptop, &desktop);
        for pc in [&laptop, &desktop] {
            assert_eq!(pc.overview().conflicts, BTreeSet::from([PATH.to_string()]));
        }
        (laptop, desktop)
    }

    #[test]
    fn copies_edits_and_deletions_both_ways() {
        let (laptop, desktop) = pair();
        laptop.write("shared/a.md", "from the laptop\n");
        desktop.write("shared/b.md", "from the desktop\n");
        laptop.write(PROJECTS_FILE, "projects:\n  zed:\n    name: Zed\n");
        assert_eq!(desktop.overview().waiting.len(), 1);
        sync(&laptop, &desktop);
        for pc in [&laptop, &desktop] {
            assert_eq!(pc.read("shared/a.md").as_deref(), Some("from the laptop\n"));
            assert_eq!(
                pc.read("shared/b.md").as_deref(),
                Some("from the desktop\n")
            );
            assert!(pc.read(PROJECTS_FILE).is_some());
            assert!(pc.is_calm());
            assert_eq!(pc.overview().note_count, 2);
        }

        laptop.write("shared/b.md", "changed on the laptop\n");
        desktop.delete("shared/a.md");
        assert_eq!(laptop.overview().waiting.len(), 1);
        sync(&laptop, &desktop);
        for pc in [&laptop, &desktop] {
            assert_eq!(pc.read("shared/a.md"), None);
            assert_eq!(
                pc.read("shared/b.md").as_deref(),
                Some("changed on the laptop\n")
            );
            assert!(pc.is_calm());
        }
        let kept = laptop.sync.kept_versions();
        assert_eq!(kept.len(), 1);
        assert_eq!(
            laptop.sync.kept_text(&kept[0]).as_deref(),
            Some("from the laptop\n")
        );
    }

    #[test]
    fn combines_different_parts() {
        let (laptop, desktop) = pair();
        let note = |tags: &str, updated: &str, body: &str| {
            format!("---\ntitle: Steps\ntags: [{tags}]\nupdated: {updated}\n---\n\n{body}")
        };
        laptop.write(
            PATH,
            &note(
                "a, b",
                "2026-01-01T00:00:00Z",
                "one\ntwo\nthree\nfour\nfive\n",
            ),
        );
        sync(&laptop, &desktop);
        laptop.write(
            PATH,
            &note(
                "a, b, c",
                "2026-01-02T00:00:00Z",
                "ONE\ntwo\nthree\nfour\nfive\n",
            ),
        );
        desktop.write(
            PATH,
            &note("b", "2026-01-03T00:00:00Z", "one\ntwo\nthree\nfour\nFIVE\n"),
        );
        sync(&laptop, &desktop);
        assert_eq!(laptop.read(PATH), desktop.read(PATH));
        let merged = laptop.read(PATH).expect("note");
        let merged = parse_markdown_note(merged.as_bytes(), "", None).expect("parsing");
        assert_eq!(merged.body, "ONE\ntwo\nthree\nfour\nFIVE\n");
        assert_eq!(merged.frontmatter.tags, ["b", "c"]);
        assert_eq!(
            merged.frontmatter.updated.as_deref(),
            Some("2026-01-03T00:00:00Z")
        );
        assert!(laptop.is_calm() && desktop.is_calm());
    }

    #[test]
    fn a_changed_note_survives_a_deletion() {
        let (laptop, desktop) = pair();
        laptop.write("shared/a.md", "one\n");
        laptop.write("shared/b.md", "one\n");
        sync(&laptop, &desktop);
        laptop.delete("shared/a.md");
        desktop.write("shared/a.md", "two\n");
        laptop.write("shared/b.md", "two\n");
        desktop.delete("shared/b.md");
        sync(&laptop, &desktop);
        for pc in [&laptop, &desktop] {
            assert_eq!(pc.read("shared/a.md").as_deref(), Some("two\n"));
            assert_eq!(pc.read("shared/b.md").as_deref(), Some("two\n"));
        }
    }

    #[test]
    fn choices_reach_the_other_pc_from_both_sides() {
        for chooser_is_laptop in [true, false] {
            for choice in [Choice::Laptop, Choice::Desktop, Choice::Combine] {
                let (mut laptop, mut desktop) = conflicting_pair();
                laptop.restart();
                desktop.restart();
                let chooser = if chooser_is_laptop { &laptop } else { &desktop };
                let texts = chooser
                    .sync
                    .conflict(PATH)
                    .expect("reading")
                    .expect("conflict");
                assert!(texts.laptop.contains("on the laptop"));
                assert!(texts.desktop.contains("on the desktop"));
                chooser.sync.choose(&texts, choice).expect("choosing");
                assert!(chooser.overview().conflicts.is_empty());
                sync(&laptop, &desktop);
                let expected = match choice {
                    Choice::Laptop => texts.laptop,
                    Choice::Desktop => texts.desktop,
                    _ => "# Release steps\n\none\ntwo on the laptop\ntwo on the desktop\nthree\n"
                        .to_string(),
                };
                for pc in [&laptop, &desktop] {
                    assert_eq!(pc.read(PATH).as_ref(), Some(&expected));
                    assert!(pc.is_calm(), "{:?}", pc.overview());
                }
            }
        }
    }

    #[test]
    fn a_choice_can_be_undone_and_made_again() {
        for pc in [Pc::Laptop, Pc::Desktop] {
            let (laptop, desktop) = conflicting_pair();
            let chooser = if pc == Pc::Laptop { &laptop } else { &desktop };
            let texts = chooser
                .sync
                .conflict(PATH)
                .expect("reading")
                .expect("conflict");
            let created = chooser
                .sync
                .choose(&texts, Choice::KeepBoth)
                .expect("choosing")
                .expect("second note");
            assert_eq!(created, "projects/zed/notes/release-steps-desktop.md");
            sync(&laptop, &desktop);
            for pc in [&laptop, &desktop] {
                assert!(
                    pc.read(PATH)
                        .expect("note")
                        .contains("Release steps (laptop)")
                );
                assert!(
                    pc.read(&created)
                        .expect("note")
                        .contains("Release steps (desktop)")
                );
                assert!(pc.is_calm());
            }

            chooser.sync.undo_choice(PATH).expect("undoing");
            assert_eq!(chooser.overview().conflicts.len(), 1);
            sync(&laptop, &desktop);
            assert_eq!(laptop.read(&created), None);
            assert_eq!(desktop.read(&created), None);
            let texts = chooser
                .sync
                .conflict(PATH)
                .expect("reading")
                .expect("conflict");
            chooser
                .sync
                .choose(&texts, Choice::Desktop)
                .expect("choosing");
            sync(&laptop, &desktop);
            for pc in [&laptop, &desktop] {
                assert!(pc.read(PATH).expect("note").contains("two on the desktop"));
                assert!(pc.is_calm());
            }
        }
    }

    #[test]
    fn editing_during_a_conflict_is_not_lost() {
        let (laptop, desktop) = conflicting_pair();
        let texts = laptop
            .sync
            .conflict(PATH)
            .expect("reading")
            .expect("conflict");
        laptop.write(PATH, "# Release steps\n\none\nnewer\nthree\n");
        assert!(laptop.sync.choose(&texts, Choice::Desktop).is_err());

        // The desktop changes another line after the laptop already chose.
        let texts = laptop
            .sync
            .conflict(PATH)
            .expect("reading")
            .expect("conflict");
        laptop
            .sync
            .choose(&texts, Choice::Laptop)
            .expect("choosing");
        desktop.write(PATH, "# Steps\n\none\ntwo on the desktop\nthree\n");
        sync(&laptop, &desktop);
        for pc in [&laptop, &desktop] {
            assert_eq!(
                pc.read(PATH).as_deref(),
                Some("# Steps\n\none\nnewer\nthree\n")
            );
            assert!(pc.is_calm());
        }
    }

    #[test]
    fn an_emptied_folder_gets_its_notes_back() {
        let (mut laptop, desktop) = pair();
        laptop.write("shared/a.md", "one\n");
        sync(&laptop, &desktop);
        fs::remove_dir_all(laptop.sync.brain.root_dir()).expect("emptying");
        laptop.restart();
        sync(&laptop, &desktop);
        assert_eq!(laptop.read("shared/a.md").as_deref(), Some("one\n"));
        assert_eq!(desktop.read("shared/a.md").as_deref(), Some("one\n"));
    }

    #[test]
    fn a_possible_password_stays_until_it_is_dealt_with() {
        let (laptop, desktop) = pair();
        let fake_key = format!("sk-{}", "abcDEF123456".repeat(3));
        let text = format!("---\ntitle: Server\n---\n\nStart first.\n{fake_key}\nThen open.\n");
        for path in ["shared/a.md", "shared/b.md"] {
            desktop.write(path, &text);
        }
        sync(&laptop, &desktop);
        assert_eq!(laptop.read("shared/a.md"), None);
        let held = desktop.overview().held;
        let expected = HeldNote::PossibleSecret {
            line: 6,
            body_line: Some(2),
        };
        assert_eq!(held.len(), 2);
        assert_eq!(held.get("shared/a.md"), Some(&expected));

        desktop.write("shared/c.md", "fine\n");
        let in_backup: Vec<_> = desktop
            .sync
            .notes_for_backup()
            .expect("notes")
            .into_iter()
            .map(|note| (note.path, note.title, note.text))
            .collect();
        assert_eq!(
            in_backup,
            [
                ("shared/a.md".into(), "a".into(), None),
                ("shared/b.md".into(), "b".into(), None),
                ("shared/c.md".into(), "c".into(), Some("fine\n".to_string())),
            ]
        );

        desktop.sync.allow_line("shared/a.md", 6).expect("allowing");
        desktop
            .sync
            .remove_line("shared/b.md", 6)
            .expect("removing");
        sync(&laptop, &desktop);
        assert!(
            laptop
                .read("shared/a.md")
                .expect("note")
                .contains(&fake_key)
        );
        assert!(
            !laptop
                .read("shared/b.md")
                .expect("note")
                .contains(&fake_key)
        );
        assert!(desktop.is_calm() && laptop.is_calm());

        let write = |content: String| {
            let revision = sha256_hex(desktop.read("shared/a.md").expect("note").as_bytes());
            desktop.sync.brain.write_note(WriteNoteRequest {
                path: "shared/a.md".to_string(),
                title: "Server".to_string(),
                tags: Vec::new(),
                content,
                project: None,
                expected_revision: Some(revision),
                updated_by: None,
                active_project: None,
            })
        };
        let marked = format!("{fake_key} {ALLOW_NONSECRET_MARKER}\n");
        write(format!("Changed.\n{marked}")).expect("an allowed line can stay");
        write(format!("{marked}other {marked}")).expect_err("a new line is not allowed");
    }

    #[test]
    fn shows_what_is_different() {
        let same = (0..20).map(|line| format!("{line}\n")).collect::<String>();
        let texts = ConflictTexts {
            path: PATH.to_string(),
            before: None,
            laptop: format!("---\ntitle: One\n---\n\n{same}laptop\n"),
            desktop: format!("---\ntitle: Two\n---\n\n{same}desktop\n"),
        };
        assert_eq!(texts.title(), "One");
        let (laptop, desktop) = texts.compare();
        assert_eq!(
            laptop.lines.first(),
            Some(&ComparedLine::Different("Title: One".into()))
        );
        assert_eq!(laptop.lines.get(4), Some(&ComparedLine::Skipped(14)));
        assert_eq!(
            desktop.lines.last(),
            Some(&ComparedLine::Different("desktop".into()))
        );
    }

    #[test]
    fn the_first_look_counts_and_changes_nothing() {
        let (laptop, desktop) = pair();
        laptop.write("shared/a.md", "one\n");
        laptop.write("shared/b.md", "one\n");
        desktop.write("shared/b.md", "two\n");
        desktop.write("shared/c.md", "two\n");
        let look = |root: PathBuf| {
            smol::block_on(async {
                first_look(&root, |request| async { laptop.sync.answer(request) }).await
            })
            .expect("looking")
            .expect("the laptop is on")
        };
        let root = desktop.sync.brain.root_dir().to_path_buf();
        assert_eq!(
            look(root),
            FirstLook {
                notes_on_other: 2,
                notes_only_here: 1
            }
        );
        let missing = desktop.directory.path().join("missing");
        assert_eq!(look(missing.clone()).notes_only_here, 0);
        assert!(!missing.exists());
    }

    #[test]
    fn an_older_text_comes_back_on_both_pcs() {
        let (laptop, desktop) = pair();
        laptop.write(PATH, "one\n");
        sync(&laptop, &desktop);
        laptop.write(PATH, "two\n");
        sync(&laptop, &desktop);
        desktop.sync.restore(PATH, "one\n").expect("restoring");
        sync(&laptop, &desktop);
        assert_eq!(laptop.read(PATH).as_deref(), Some("one\n"));
        let kept = desktop.sync.kept_versions();
        assert!(
            kept.iter()
                .any(|version| desktop.sync.kept_text(version).as_deref() == Some("two\n"))
        );

        laptop.delete(PATH);
        sync(&laptop, &desktop);
        desktop.sync.restore(PATH, "two\n").expect("restoring");
        sync(&laptop, &desktop);
        assert_eq!(laptop.read(PATH).as_deref(), Some("two\n"));
        assert!(laptop.is_calm() && desktop.is_calm());
    }

    #[test]
    fn many_conflicts_do_not_make_one_large_message() {
        let (laptop, desktop) = pair();
        let paths: Vec<_> = (0..5).map(|number| format!("shared/{number}.md")).collect();
        let text = |first: &str| format!("{first}\n{}", "words\n".repeat(20_000));
        let write = |pc: &TestPc, first: &str| {
            for path in &paths {
                pc.write(path, &text(first));
            }
        };
        write(&laptop, "one");
        sync(&laptop, &desktop);
        write(&laptop, "on the laptop");
        write(&desktop, "on the desktop");
        let largest = std::cell::Cell::new(0);
        smol::block_on(desktop.sync.sync(|request| {
            let size = serde_json::to_vec(&request).map_or(usize::MAX, |bytes| bytes.len());
            largest.set(largest.get().max(size));
            let response = laptop.sync.answer(request);
            async move { response }
        }))
        .expect("syncing");
        for pc in [&laptop, &desktop] {
            assert_eq!(pc.overview().conflicts.len(), paths.len());
        }
        assert!(largest.get() < 4 * text("one").len(), "{}", largest.get());
    }

    #[test]
    fn waits_for_the_laptop_to_be_set_up() {
        let laptop = TestPc::without_sync(Pc::Laptop);
        let desktop = TestPc::new(Pc::Desktop);
        desktop.write("shared/a.md", "one\n");
        assert_eq!(
            try_sync(&laptop, &desktop).expect("syncing"),
            SyncOutcome::OtherIsOff
        );
        assert_eq!(laptop.read("shared/a.md"), None);
        laptop.sync.turn_on().expect("turning on");
        sync(&laptop, &desktop);
        assert_eq!(laptop.read("shared/a.md").as_deref(), Some("one\n"));
    }

    #[test]
    fn turning_on_makes_a_backup() {
        let laptop = TestPc::without_sync(Pc::Laptop);
        laptop.write("shared/a.md", "one\n");
        let backup = laptop.sync.turn_on().expect("turning on");
        assert_eq!(
            fs::read_to_string(backup.join("shared/a.md")).expect("backup"),
            "one\n"
        );
    }

    #[test]
    fn a_broken_connection_does_no_harm() {
        for allowed in 0..6 {
            let (laptop, desktop) = pair();
            laptop.write("shared/a.md", "one\ntwo\nthree\nfour\n");
            laptop.write("shared/b.md", "one\n");
            sync(&laptop, &desktop);
            laptop.write("shared/a.md", "ONE\ntwo\nthree\nfour\n");
            desktop.write("shared/a.md", "one\ntwo\nthree\nFOUR\n");
            desktop.write("shared/c.md", "new\n");
            laptop.delete("shared/b.md");

            // The laptop handles the last message, but its answer does not arrive.
            let count = std::cell::Cell::new(0);
            let result = smol::block_on(desktop.sync.sync(|request| {
                let response = laptop.sync.answer(request);
                count.set(count.get() + 1);
                let is_lost = count.get() > allowed;
                async move {
                    ensure!(!is_lost, "The connection was lost");
                    response
                }
            }));
            assert!(result.is_err() || allowed >= 4);
            sync(&laptop, &desktop);
            for pc in [&laptop, &desktop] {
                assert_eq!(
                    pc.read("shared/a.md").as_deref(),
                    Some("ONE\ntwo\nthree\nFOUR\n")
                );
                assert_eq!(pc.read("shared/b.md"), None);
                assert_eq!(pc.read("shared/c.md").as_deref(), Some("new\n"));
                assert!(pc.is_calm());
            }
        }
    }

    #[test]
    fn projects_from_both_pcs_are_kept() {
        let laptop = "projects:\n  zed:\n    name: Zed\n    remotes: [a]\n";
        let desktop = "projects:\n  zed:\n    remotes: [b]\n  game:\n    name: Game\n";
        let merged = merge_projects(None, laptop, desktop).expect("merging");
        let merged = parse_projects(&merged).expect("parsing");
        assert_eq!(merged.projects.len(), 2);
        assert_eq!(merged.projects["zed"].remotes, ["a", "b"]);
        assert_eq!(merged.projects["zed"].name.as_deref(), Some("Zed"));
    }

    #[test]
    fn random_changes_never_lose_a_line() {
        use rand::{Rng as _, SeedableRng as _, rngs::StdRng};
        for seed in 0..3000 {
            let mut random = StdRng::seed_from_u64(seed);
            let before = (0..random.random_range(0..12))
                .map(|_| format!("line {}\n", random.random_range(0..6)))
                .collect::<Vec<_>>();
            let mut added = Vec::new();
            let mut change = |name: &str| {
                let mut lines = before.clone();
                for number in 0..random.random_range(0..4) {
                    let position = random.random_range(0..=lines.len());
                    if random.random_bool(0.6) || position == lines.len() {
                        let line = format!("{name} {number}\n");
                        added.push(line.clone());
                        lines.insert(position, line);
                    } else if lines[position].starts_with("line") {
                        lines.remove(position);
                    }
                }
                lines.concat()
            };
            let laptop = change("laptop");
            let desktop = change("desktop");
            let before = before.concat();
            assert_eq!(
                merge_body(Some(&before), &laptop, &before).as_deref(),
                Some(laptop.as_str()),
                "seed {seed}"
            );
            if let Some(merged) = merge_body(Some(&before), &laptop, &desktop) {
                for line in &added {
                    assert!(merged.contains(line.as_str()), "seed {seed} lost {line}");
                }
            }
            let combined = combine_lines(Some(&before), &laptop, &desktop);
            let combined_without_before = combine_lines(None, &laptop, &desktop);
            for line in &added {
                assert!(combined.contains(line.as_str()), "seed {seed} lost {line}");
                assert!(
                    combined_without_before.contains(line.as_str()),
                    "seed {seed} lost {line}"
                );
            }
        }
    }
}
