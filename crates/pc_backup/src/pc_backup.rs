//! Daily backups of the notes, chats and project list of two paired PCs.
//!
//! The laptop has the main copy of everything, so it makes them. The desktop
//! gets a copy over the connection between the PCs, and the laptop puts one in a
//! folder on the NAS when there is one.

mod files;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Result, anyhow, ensure};
use chrono::{DateTime, Datelike as _, Local, Utc};
use db::kvp::KeyValueStore;
use gpui::{
    App, AppContext as _, AsyncApp, Context, Entity, Global, SharedString, Subscription, Task,
    TaskExt as _, WeakEntity,
};
use pc_link::{PcLink, PcLinkEvent, Status};
use pc_sync::{ChatLine, PcSync};
use second_brain::note_sync::{self, KeptVersion, NoteForBackup, PROJECTS_FILE};
use second_brain_ui::SecondBrainStore;
use serde::{Deserialize, Serialize};
use util::ResultExt as _;

use files::{BackupFolder, Day, Entry, KEEP_SECONDS, Kind, read_day};

const STORE_KEY: &str = "pc_backup";
const CHANNEL: &str = "backups";
/// Zed first has to find all chats, and starting up must stay fast.
const AFTER_START: Duration = Duration::from_secs(60);
const INTERVAL: Duration = Duration::from_secs(60 * 60);
/// The connection takes at most 64 MB at once.
const PART: u64 = 16 * 1024 * 1024;
const NOTE: &str = "note:";

/// What the laptop knows about the folder on the NAS.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nas {
    pub folder: Option<String>,
    pub last_backup: Option<i64>,
    pub problem: Option<NasProblem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NasProblem {
    CanNotReach,
    CanNotWrite,
}

/// Why the newest backup is older than it should be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackupProblem {
    OnThisPc,
    OnTheLaptop,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    nas: Nas,
    /// The newest backup that the other PC has.
    on_other_pc: Option<i64>,
}

#[derive(Serialize, Deserialize)]
enum Message {
    /// Answered with a [`Listing`].
    List,
    /// Answered with the bytes of the day.
    Day(String),
    /// Answered with the bytes of this part.
    Part {
        file: String,
        offset: u64,
    },
    /// The desktop has everything up to this backup.
    Got(i64),
    UseNasFolder(String),
    TryNasAgain,
    /// From the laptop: there is something new.
    Changed,
}

#[derive(Serialize, Deserialize)]
struct Listing {
    days: Vec<String>,
    nas: Nas,
    has_failed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OldKind {
    Note,
    Chat,
    Project,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Place {
    File(String),
    Kept(KeptVersion),
}

/// Something from the past that can be put back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OldVersion {
    pub kind: OldKind,
    pub name: SharedString,
    pub project: Option<SharedString>,
    pub made_at: i64,
    pub deleted_at: Option<i64>,
    /// Another version was used instead of this one.
    pub was_replaced: bool,
    note_path: Option<String>,
    place: Place,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OldContent {
    Text(String),
    Chat(Vec<ChatLine>),
    Project,
}

pub struct PcBackup {
    link: Entity<PcLink>,
    folder: BackupFolder,
    stored: Stored,
    newest: Option<i64>,
    problem: Option<BackupProblem>,
    versions: Arc<[OldVersion]>,
    working: Option<Task<()>>,
    work_again: bool,
    refreshing: Task<()>,
    _timer: Task<()>,
    _subscription: Subscription,
}

struct GlobalPcBackup(Entity<PcBackup>);

impl Global for GlobalPcBackup {}

pub fn init(cx: &mut App) {
    let Some(link) = PcLink::global(cx) else {
        return;
    };
    let folder = BackupFolder::new(paths::data_dir().join("backups"));
    let backup = cx.new(|cx| PcBackup::new(link, folder, cx));
    cx.set_global(GlobalPcBackup(backup));
}

impl PcBackup {
    pub fn global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalPcBackup>()
            .map(|backup| backup.0.clone())
    }

    fn new(link: Entity<PcLink>, folder: BackupFolder, cx: &mut Context<Self>) -> Self {
        let stored = KeyValueStore::global(cx)
            .read_kvp(STORE_KEY)
            .log_err()
            .flatten()
            .and_then(|stored| serde_json::from_str(&stored).log_err())
            .unwrap_or_default();
        let this = cx.weak_entity();
        link.update(cx, |link, _| {
            link.handle(CHANNEL, move |body, cx| answer(&this, body, cx));
        });
        let subscription = cx.subscribe(&link, |this, _, event, cx| {
            if matches!(event, PcLinkEvent::Connected) {
                this.work(cx);
            }
        });
        let mut this = Self {
            link,
            folder,
            stored,
            newest: None,
            problem: None,
            versions: Arc::default(),
            working: None,
            work_again: false,
            refreshing: Task::ready(()),
            _timer: cx.spawn(async move |this, cx| {
                cx.background_executor().timer(AFTER_START).await;
                while this.update(cx, |this, cx| this.work(cx)).is_ok() {
                    cx.background_executor().timer(INTERVAL).await;
                }
            }),
            _subscription: subscription,
        };
        this.refresh(cx);
        this
    }

    pub fn nas(&self) -> &Nas {
        &self.stored.nas
    }

    pub fn newest(&self) -> Option<i64> {
        self.newest
    }

    pub fn problem(&self) -> Option<BackupProblem> {
        self.problem
    }

    pub fn is_on_both_pcs(&self) -> bool {
        self.newest.is_some() && self.stored.on_other_pc >= self.newest
    }

    pub fn is_working(&self) -> bool {
        self.working.is_some()
    }

    pub fn versions(&self) -> Arc<[OldVersion]> {
        self.versions.clone()
    }

    pub fn is_laptop(&self, cx: &App) -> bool {
        self.link.read(cx).is_server()
    }

    /// The laptop looks after the folder on the NAS, so without it nothing can
    /// be changed there.
    pub fn can_change_nas(&self, cx: &App) -> bool {
        self.is_laptop(cx) || self.link.read(cx).status() == Status::Connected
    }

    fn save(&self, cx: &mut Context<Self>) {
        let Some(stored) = serde_json::to_string(&self.stored).log_err() else {
            return;
        };
        let store = KeyValueStore::global(cx);
        cx.background_spawn(async move { store.write_kvp(STORE_KEY.into(), stored).await })
            .detach_and_log_err(cx);
        cx.notify();
    }

    /// Reads again what can be restored.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let folder = self.folder.clone();
        let notes = SecondBrainStore::global(cx);
        let kept = notes
            .read(cx)
            .folder()
            .is_some()
            .then(|| notes.update(cx, |notes, cx| notes.kept_versions(cx)));
        let read = cx.background_spawn(async move {
            folder.create()?;
            let newest = folder.newest_day()?.map(|(_, day)| day.made_at);
            anyhow::Ok((newest, folder.versions()?))
        });
        self.refreshing = cx.spawn(async move |this, cx| {
            let kept = match kept {
                Some(kept) => kept.await.log_err().unwrap_or_default(),
                None => Vec::new(),
            };
            let Some((newest, versions)) = read.await.log_err() else {
                return;
            };
            let versions = all_versions(versions, kept);
            this.update(cx, |this, cx| {
                this.newest = newest;
                this.versions = versions.into();
                cx.notify();
            })
            .ok();
        });
    }

    fn work(&mut self, cx: &mut Context<Self>) {
        if self.link.read(cx).paired_pc().is_none() {
            return;
        }
        if self.working.is_some() {
            self.work_again = true;
            return;
        }
        let is_laptop = self.is_laptop(cx);
        if !is_laptop && self.link.read(cx).status() != Status::Connected {
            return;
        }
        self.working = Some(cx.spawn(async move |this, cx| {
            let result = if is_laptop {
                work_on_laptop(&this, cx).await
            } else {
                work_on_desktop(&this, cx).await
            };
            this.update(cx, |this, cx| {
                this.working = None;
                match result {
                    Ok(problem) => this.problem = problem,
                    Err(error) => {
                        log::error!("backups: {error:#}");
                        // A laptop that was turned off is not a problem.
                        if is_laptop || this.link.read(cx).status() == Status::Connected {
                            this.problem = Some(BackupProblem::OnThisPc);
                        }
                    }
                }
                this.refresh(cx);
                if is_laptop {
                    this.tell_desktop(cx);
                }
                if std::mem::take(&mut this.work_again) {
                    this.work(cx);
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn tell_desktop(&self, cx: &mut Context<Self>) {
        if self.link.read(cx).status() == Status::Connected {
            self.ask(Message::Changed, cx).detach_and_log_err(cx);
        }
    }

    fn ask(&self, message: Message, cx: &mut Context<Self>) -> Task<Result<Vec<u8>>> {
        match serde_json::to_vec(&message) {
            Ok(message) => self
                .link
                .update(cx, |link, cx| link.request(CHANNEL, message, cx)),
            Err(error) => Task::ready(Err(error.into())),
        }
    }

    /// Checks the folder and uses it from now on. Fails when Zed on the laptop
    /// can not write there.
    pub fn use_nas_folder(&mut self, folder: String, cx: &mut Context<Self>) -> Task<Result<()>> {
        if !self.is_laptop(cx) {
            let asked = self.ask(Message::UseNasFolder(folder), cx);
            return cx.spawn(async move |_, _| asked.await.map(|_| ()));
        }
        let folder = folder.trim().trim_matches('"').to_string();
        let checked = cx.background_spawn({
            let folder = folder.clone();
            async move {
                check_nas_folder(&folder)?;
                let nas = BackupFolder::new(folder.into());
                nas.create()
                    .and_then(|()| nas.try_writing())
                    .map_err(|error| {
                        log::warn!("backups: can not use this folder: {error:#}");
                        anyhow!(
                            "The laptop can not write in this folder. Check the name, and open the \
                             folder once on the laptop in Explorer, so Windows can sign in."
                        )
                    })
            }
        });
        cx.spawn(async move |this, cx| {
            checked.await?;
            this.update(cx, |this, cx| {
                this.stored.nas = Nas {
                    folder: Some(folder),
                    ..Nas::default()
                };
                this.save(cx);
                this.work(cx);
            })
        })
    }

    pub fn try_nas_again(&mut self, cx: &mut Context<Self>) {
        if self.is_laptop(cx) {
            self.work(cx);
        } else {
            self.ask(Message::TryNasAgain, cx).detach_and_log_err(cx);
        }
    }

    fn bytes(&self, file: String, cx: &App) -> Task<Result<Vec<u8>>> {
        let here = self.folder.clone();
        let nas = self.stored.nas.folder.clone();
        cx.background_spawn(async move {
            match (here.item(&file), nas) {
                (Ok(bytes), _) => Ok(bytes),
                (Err(error), Some(nas)) => {
                    log::warn!("backups: looking on the NAS, because {error:#}");
                    BackupFolder::new(nas.into()).item(&file)
                }
                (Err(error), None) => Err(error),
            }
        })
    }

    fn note_text(&self, version: &OldVersion, cx: &mut Context<Self>) -> Task<Result<String>> {
        match &version.place {
            Place::Kept(kept) => {
                let kept = kept.clone();
                SecondBrainStore::global(cx).update(cx, |notes, cx| notes.kept_text(kept, cx))
            }
            Place::File(file) => {
                let bytes = self.bytes(file.clone(), cx);
                cx.background_spawn(async move { Ok(String::from_utf8(bytes.await?)?) })
            }
        }
    }

    pub fn read(&self, version: &OldVersion, cx: &mut Context<Self>) -> Task<Result<OldContent>> {
        match (version.kind, &version.place) {
            (OldKind::Chat, Place::File(file)) => {
                let bytes = self.bytes(file.clone(), cx);
                cx.background_spawn(async move {
                    PcSync::read_exported_chat(&bytes.await?).map(OldContent::Chat)
                })
            }
            (OldKind::Project, _) => Task::ready(Ok(OldContent::Project)),
            _ => {
                let text = self.note_text(version, cx);
                cx.background_spawn(async move {
                    Ok(OldContent::Text(note_sync::body_of(&text.await?)))
                })
            }
        }
    }

    /// A note gets its old text back on both PCs. A chat comes back as a new one.
    pub fn restore(&self, version: &OldVersion, cx: &mut Context<Self>) -> Task<Result<()>> {
        if let Some(path) = version.note_path.clone() {
            let text = self.note_text(version, cx);
            return cx.spawn(async move |this, cx| {
                let text = text.await?;
                cx.update(|cx| SecondBrainStore::global(cx))
                    .update(cx, |notes, cx| notes.restore_note(path, text, cx))
                    .await?;
                this.update(cx, |this, cx| this.refresh(cx))
            });
        }
        let (Some(sync), Place::File(file)) = (PcSync::global(cx), &version.place) else {
            return Task::ready(Err(anyhow!("this can not be restored on this PC")));
        };
        let bytes = self.bytes(file.clone(), cx);
        cx.spawn(async move |_, cx| {
            let bytes = bytes.await?;
            sync.update(cx, |sync, cx| sync.restore_as_copy(bytes, "restored", cx))
                .await
        })
    }
}

fn check_nas_folder(folder: &str) -> Result<()> {
    ensure!(
        !folder.contains("://") && Path::new(folder).is_absolute(),
        "Type the whole name of the folder, for example \\\\NAS\\Backup\\Zed."
    );
    Ok(())
}

fn all_versions(backups: Vec<files::Version>, kept: Vec<(KeptVersion, String)>) -> Vec<OldVersion> {
    let known: BTreeSet<_> = backups
        .iter()
        .map(|version| (version.entry.id.clone(), version.entry.file.clone()))
        .collect();
    let mut versions: Vec<_> = backups
        .into_iter()
        .filter_map(|version| {
            let entry = version.entry;
            let (kind, note_path) = match entry.kind {
                Kind::Note => (
                    OldKind::Note,
                    Some(entry.id.strip_prefix(NOTE)?.to_string()),
                ),
                Kind::Chat => (OldKind::Chat, None),
                Kind::Project => (OldKind::Project, None),
                Kind::NotesProjects => return None,
            };
            Some(OldVersion {
                kind,
                name: entry.name.into(),
                project: entry.project.map(Into::into),
                made_at: version.made_at,
                deleted_at: version.gone_at,
                was_replaced: false,
                note_path,
                place: Place::File(entry.file),
            })
        })
        .collect();
    let mut newest_kept: BTreeMap<(String, String), (KeptVersion, String)> = BTreeMap::new();
    for (version, title) in kept {
        if version.path == PROJECTS_FILE
            || known.contains(&(format!("{NOTE}{}", version.path), version.hash.clone()))
        {
            continue;
        }
        newest_kept.insert(
            (version.path.clone(), version.hash.clone()),
            (version, title),
        );
    }
    versions.extend(
        newest_kept
            .into_values()
            .map(|(version, title)| OldVersion {
                kind: OldKind::Note,
                name: title.into(),
                project: None,
                made_at: version.kept_at,
                deleted_at: None,
                was_replaced: true,
                note_path: Some(version.path.clone()),
                place: Place::Kept(version),
            }),
    );
    // Stable, so backups of the same time keep their order.
    versions.sort_by_key(|version| std::cmp::Reverse(version.made_at));
    versions
}

fn answer(this: &WeakEntity<PcBackup>, body: Vec<u8>, cx: &mut App) -> Task<Result<Vec<u8>>> {
    let answer = this.update(cx, |this, cx| {
        let message = serde_json::from_slice(&body)?;
        let folder = this.folder.clone();
        anyhow::Ok(match message {
            Message::List => {
                let nas = this.stored.nas.clone();
                let has_failed = this.problem.is_some();
                cx.background_spawn(async move {
                    // The desktop has to hear about a problem with this folder too.
                    let days = folder.create().and_then(|()| folder.days());
                    let listing = Listing {
                        has_failed: has_failed || days.is_err(),
                        days: days.log_err().unwrap_or_default(),
                        nas,
                    };
                    Ok(serde_json::to_vec(&listing)?)
                })
            }
            Message::Day(name) => cx.background_spawn(async move { folder.day_bytes(&name) }),
            Message::Part { file, offset } => {
                cx.background_spawn(async move { folder.item_part(&file, offset, PART) })
            }
            Message::Got(made_at) => {
                this.stored.on_other_pc = Some(made_at);
                this.save(cx);
                Task::ready(Ok(Vec::new()))
            }
            Message::UseNasFolder(folder) => {
                ensure!(this.is_laptop(cx), "the laptop looks after this folder");
                let used = this.use_nas_folder(folder, cx);
                cx.spawn(async move |_, _| used.await.map(|()| Vec::new()))
            }
            Message::TryNasAgain => {
                ensure!(this.is_laptop(cx), "the laptop looks after this folder");
                this.work(cx);
                Task::ready(Ok(Vec::new()))
            }
            Message::Changed => {
                this.work(cx);
                Task::ready(Ok(Vec::new()))
            }
        })
    });
    match answer {
        Ok(Ok(task)) => task,
        Ok(Err(error)) | Err(error) => Task::ready(Err(error)),
    }
}

async fn work_on_laptop(
    this: &WeakEntity<PcBackup>,
    cx: &mut AsyncApp,
) -> Result<Option<BackupProblem>> {
    let folder = this.read_with(cx, |this, _| this.folder.clone())?;
    let previous = cx
        .background_spawn({
            let folder = folder.clone();
            async move {
                folder.create()?;
                folder.newest_day()
            }
        })
        .await?;
    let now = Local::now();
    let today = now.format("%Y-%m-%d").to_string();
    // Later than today after a trip through time zones.
    let is_needed = previous.as_ref().is_none_or(|(name, _)| *name < today);
    let can_read =
        cx.update(|cx| PcSync::global(cx).is_none_or(|sync| sync.read(cx).is_ready_for_backup(cx)));
    if is_needed && can_read {
        let previous = previous.map(|(_, day)| day.entries).unwrap_or_default();
        let entries = entries(&folder, previous, cx).await?;
        let day = serde_json::to_vec(&Day {
            made_at: now.timestamp(),
            entries,
        })?;
        cx.background_spawn({
            let folder = folder.clone();
            async move { folder.add_day(&today, &day) }
        })
        .await?;
    }

    let nas = this.read_with(cx, |this, _| this.stored.nas.clone())?;
    let now = now.timestamp();
    let nas = cx
        .background_spawn(async move {
            let nas = copy_to_nas(&folder, nas, now);
            folder.clean_up(now).log_err();
            nas
        })
        .await;
    this.update(cx, |this, cx| {
        // Another folder may have been chosen meanwhile.
        if this.stored.nas.folder == nas.folder {
            this.stored.nas = nas;
            this.save(cx);
        }
    })?;
    Ok(None)
}

/// Everything there is now. What can not be read stays as it was in `previous`.
async fn entries(
    folder: &BackupFolder,
    previous: Vec<Entry>,
    cx: &mut AsyncApp,
) -> Result<Vec<Entry>> {
    let mut previous: BTreeMap<String, Entry> = previous
        .into_iter()
        .map(|entry| (entry.id.clone(), entry))
        .collect();
    let mut entries = Vec::new();

    let notes = cx.update(|cx| {
        let notes = SecondBrainStore::global(cx);
        let has_folder = notes.read(cx).folder().is_some();
        has_folder.then(|| notes.update(cx, |notes, cx| notes.notes_for_backup(cx)))
    });
    let notes = match notes {
        Some(notes) => notes.await.log_err(),
        None => None,
    };
    if let Some(notes) = notes {
        entries.extend(
            cx.background_spawn({
                let folder = folder.clone();
                let previous = previous.clone();
                async move { note_entries(&folder, notes, previous) }
            })
            .await?,
        );
        previous.retain(|_, entry| !matches!(entry.kind, Kind::Note | Kind::NotesProjects));
    } else {
        let is_note = |entry: &Entry| matches!(entry.kind, Kind::Note | Kind::NotesProjects);
        entries.extend(previous.values().filter(|entry| is_note(entry)).cloned());
    }

    let Some(sync) = cx.update(|cx| PcSync::global(cx)) else {
        return Ok(entries);
    };
    for item in sync.read_with(cx, |sync, cx| sync.backup_items(cx)) {
        let known = previous.remove(&item.id);
        if let Some(mut known) = known.clone()
            && item.is_chat
            && Some(&known.version) == item.hash.as_ref()
            && folder.has_item(&known.file)
        {
            known.name = item.name.to_string();
            entries.push(known);
            continue;
        }
        let Some(hash) = item.hash else {
            log::warn!("backups: {} can not be read now", item.id);
            entries.extend(known);
            continue;
        };
        let exported = sync.update(cx, |sync, cx| sync.export(&item.id, cx)).await;
        let added = match exported {
            Ok(bytes) => {
                let folder = folder.clone();
                cx.background_spawn(async move { folder.add_item(&bytes) })
                    .await?
            }
            Err(error) => {
                log::warn!("backups: can not read {}: {error:#}", item.id);
                entries.extend(known);
                continue;
            }
        };
        entries.push(Entry {
            id: item.id,
            kind: if item.is_chat {
                Kind::Chat
            } else {
                Kind::Project
            },
            name: item.name.to_string(),
            project: item.project.map(|project| project.to_string()),
            // The hash of a project is always the same.
            version: if item.is_chat { hash } else { added.clone() },
            file: added,
        });
    }
    Ok(entries)
}

fn note_entries(
    folder: &BackupFolder,
    notes: Vec<NoteForBackup>,
    mut previous: BTreeMap<String, Entry>,
) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for note in notes {
        let id = format!("{NOTE}{}", note.path);
        let Some(text) = note.text else {
            entries.extend(previous.remove(&id));
            continue;
        };
        entries.push(Entry {
            id,
            kind: if note.path == PROJECTS_FILE {
                Kind::NotesProjects
            } else {
                Kind::Note
            },
            name: note.title,
            project: None,
            version: note.hash,
            file: folder.add_item(text.as_bytes())?,
        });
    }
    Ok(entries)
}

fn copy_to_nas(here: &BackupFolder, mut nas: Nas, now: i64) -> Nas {
    let Some(folder) = nas.folder.clone() else {
        return nas;
    };
    let folder = BackupFolder::new(PathBuf::from(folder));
    if !folder.is_there() {
        nas.problem = Some(NasProblem::CanNotReach);
        return nas;
    }
    // A new laptop gets the backups of the old one back.
    here.add_days_of(&folder, now).log_err();
    let result = folder
        .add_days_of(here, now)
        .and_then(|()| folder.newest_day());
    match result {
        Ok(newest) => {
            nas.last_backup = newest.map(|(_, day)| day.made_at);
            nas.problem = None;
            folder.clean_up(now).log_err();
        }
        Err(error) => {
            log::error!("backups: could not copy to the NAS: {error:#}");
            nas.problem = Some(if folder.is_there() {
                NasProblem::CanNotWrite
            } else {
                NasProblem::CanNotReach
            });
        }
    }
    nas
}

async fn work_on_desktop(
    this: &WeakEntity<PcBackup>,
    cx: &mut AsyncApp,
) -> Result<Option<BackupProblem>> {
    let folder = this.read_with(cx, |this, _| this.folder.clone())?;
    let ask = |message, cx: &mut AsyncApp| this.update(cx, |this, cx| this.ask(message, cx));
    let listing: Listing = serde_json::from_slice(&ask(Message::List, cx)?.await?)?;
    this.update(cx, |this, cx| {
        this.stored.nas = listing.nas;
        this.save(cx);
    })?;
    let mut problem = listing.has_failed.then_some(BackupProblem::OnTheLaptop);
    let known = cx
        .background_spawn({
            let folder = folder.clone();
            async move {
                folder.create()?;
                folder.days()
            }
        })
        .await?;
    let now = Utc::now().timestamp();
    let newest = listing.days.last().cloned();
    let mut newest_made_at = None;
    for name in listing.days.into_iter().rev() {
        let is_newest = Some(&name) == newest.as_ref();
        // The newest day can still get something from the backups of an older laptop.
        if known.contains(&name) && !is_newest {
            continue;
        }
        match get_day(&folder, &name, is_newest, now, &ask, cx).await {
            Ok(made_at) if is_newest => newest_made_at = Some(made_at),
            Ok(_) => {}
            Err(error) => {
                let is_connected = this.read_with(cx, |this, cx| {
                    this.link.read(cx).status() == Status::Connected
                })?;
                if !is_connected {
                    return Err(error);
                }
                log::error!("backups: could not get {name}: {error:#}");
                if is_newest {
                    problem = Some(BackupProblem::OnThisPc);
                }
            }
        }
    }
    if let Some(made_at) = newest_made_at {
        ask(Message::Got(made_at), cx)?.await?;
        this.update(cx, |this, cx| {
            this.stored.on_other_pc = Some(made_at);
            this.save(cx);
        })?;
    }
    cx.background_spawn(async move { folder.clean_up(now) })
        .await
        .log_err();
    Ok(problem)
}

async fn get_day(
    folder: &BackupFolder,
    name: &str,
    is_newest: bool,
    now: i64,
    ask: &impl Fn(Message, &mut AsyncApp) -> Result<Task<Result<Vec<u8>>>>,
    cx: &mut AsyncApp,
) -> Result<i64> {
    let bytes = ask(Message::Day(name.to_string()), cx)?.await?;
    let day = read_day(&bytes)?;
    if day.made_at < now - KEEP_SECONDS && !is_newest {
        return Ok(day.made_at);
    }
    for entry in &day.entries {
        if folder.has_item(&entry.file) {
            continue;
        }
        let mut item = Vec::new();
        loop {
            let message = Message::Part {
                file: entry.file.clone(),
                offset: item.len() as u64,
            };
            let part = ask(message, cx)?.await?;
            let is_last = (part.len() as u64) < PART;
            item.extend(part);
            if is_last {
                break;
            }
        }
        cx.background_spawn({
            let folder = folder.clone();
            let file = entry.file.clone();
            async move { folder.add_named_item(&file, &item) }
        })
        .await?;
    }
    cx.background_spawn({
        let folder = folder.clone();
        let name = name.to_string();
        async move { folder.merge_day(&name, &bytes) }
    })
    .await
}

/// "just now", "today, 09:00", "Sunday, 09:00" or "December 12, 09:00".
pub fn when(time: i64) -> String {
    let now = Local::now();
    match local(time) {
        Some(time) => when_from(time, now),
        None => String::new(),
    }
}

fn when_from(time: DateTime<Local>, now: DateTime<Local>) -> String {
    if (0..60).contains(&(now - time).num_seconds()) {
        return "just now".into();
    }
    format!("{}, {}", day_name(time, now), time.format("%H:%M"))
}

/// "today", "yesterday", "Sunday" or "December 12".
pub fn day(time: i64) -> String {
    local(time).map_or_else(String::new, |time| day_name(time, Local::now()))
}

fn day_name(time: DateTime<Local>, now: DateTime<Local>) -> String {
    let days = now.date_naive().num_days_from_ce() - time.date_naive().num_days_from_ce();
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        2..=6 => time.format("%A").to_string(),
        _ => time.format("%B %-d").to_string(),
    }
}

fn local(time: i64) -> Option<DateTime<Local>> {
    Some(DateTime::<Utc>::from_timestamp(time, 0)?.with_timezone(&Local))
}

impl OldKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Note => "Note",
            Self::Chat => "Chat",
            Self::Project => "Project",
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;

    #[test]
    fn times_are_said_like_a_person_would() {
        let at = |day, hour, minute| {
            Local
                .with_ymd_and_hms(2026, 12, day, hour, minute, 0)
                .single()
                .expect("a time")
        };
        let now = at(30, 9, 30);
        assert_eq!(when_from(now, now), "just now");
        assert_eq!(when_from(at(30, 9, 0), now), "today, 09:00");
        assert_eq!(when_from(at(29, 23, 59), now), "yesterday, 23:59");
        assert_eq!(when_from(at(27, 9, 0), now), "Sunday, 09:00");
        assert_eq!(when_from(at(3, 9, 0), now), "December 3, 09:00");
    }

    #[test]
    fn an_address_with_a_password_is_never_used_as_folder() {
        assert!(check_nas_folder("smb://me:<password>@nas/backup").is_err());
        assert!(check_nas_folder("backup").is_err());
        assert!(check_nas_folder(&std::env::temp_dir().to_string_lossy()).is_ok());
    }

    #[test]
    fn a_note_that_must_stay_here_keeps_its_older_backup() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let folder = BackupFolder::new(directory.path().into());
        folder.create()?;
        let note = |path: &str, text: Option<&str>| NoteForBackup {
            path: path.into(),
            title: path.into(),
            hash: text.unwrap_or_default().into(),
            text: text.map(Into::into),
        };
        let first = note_entries(
            &folder,
            vec![note("a", Some("one")), note("b", None)],
            BTreeMap::new(),
        )?;
        assert_eq!(first.len(), 1);
        let previous = first
            .iter()
            .map(|entry| (entry.id.clone(), entry.clone()))
            .collect();
        let second = note_entries(&folder, vec![note("a", None)], previous)?;
        assert_eq!(second, first);
        Ok(())
    }

    #[test]
    fn a_nas_that_is_off_or_new_loses_nothing() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let here = BackupFolder::new(directory.path().join("here"));
        here.create()?;
        let add = |folder: &BackupFolder, name: &str, made_at| -> Result<()> {
            let entries = note_entries(
                folder,
                vec![NoteForBackup {
                    path: "a".into(),
                    title: "a".into(),
                    hash: name.into(),
                    text: Some(name.into()),
                }],
                BTreeMap::new(),
            )?;
            folder.add_day(name, &serde_json::to_vec(&Day { made_at, entries })?)
        };
        add(&here, "2026-12-01", 100)?;

        let path = directory.path().join("nas");
        let nas = Nas {
            folder: Some(path.to_string_lossy().into_owned()),
            last_backup: Some(50),
            problem: None,
        };
        let off = copy_to_nas(&here, nas, 200);
        assert_eq!(off.problem, Some(NasProblem::CanNotReach));
        assert_eq!(off.last_backup, Some(50));
        assert!(!path.exists(), "a folder on this PC is not a NAS");

        let on_nas = BackupFolder::new(path);
        on_nas.create()?;
        add(&on_nas, "2026-11-30", 90)?;
        let on = copy_to_nas(&here, off, 200);
        assert_eq!(on.problem, None);
        assert_eq!(on.last_backup, Some(100));
        assert_eq!(here.days()?, ["2026-11-30", "2026-12-01"]);
        assert_eq!(on_nas.days()?, here.days()?);
        Ok(())
    }
}
