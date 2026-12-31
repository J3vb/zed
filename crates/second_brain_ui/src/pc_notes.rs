//! Sends the notes over the connection between the laptop and the desktop.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
};
use gpui::{App, AsyncApp, Context, Entity, SharedString, Task, WeakEntity, prelude::*};
use pc_link::{PcKind, PcLink, PcLinkEvent, Status};
use second_brain::note_sync::{
    self, Choice, ConflictTexts, FirstLook, HeldNote, KeptVersion, NoteForBackup, Overview, Pc,
    Request, Response, SyncOutcome,
};
use serde::{Deserialize, Serialize};
use util::ResultExt as _;

use crate::store::{OpenedBrain, SecondBrainStore, StoreEvent};

const CHANNEL: &str = "second_brain";
const AFTER_CHANGE: Duration = Duration::from_secs(1);
/// Catches what the file watcher missed.
const SAFETY_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize)]
enum Message {
    Ask(Request),
    /// The laptop has changes for the desktop, which then starts a sync.
    Look,
}

#[derive(Clone, PartialEq)]
pub(crate) struct MadeChoice {
    pub(crate) path: String,
    pub(crate) kept_both: bool,
}

#[derive(Default)]
pub(crate) struct PcNotes {
    overview: Option<Overview>,
    other_is_off: bool,
    problem: Option<SharedString>,
    last_choice: Option<MadeChoice>,
    wake: Option<Task<()>>,
    syncing: Option<Task<()>>,
    sync_again: bool,
}

/// The connection with the other PC, once this PC is paired.
#[derive(Clone)]
pub(crate) struct OtherPc {
    pub(crate) name: SharedString,
    pub(crate) pc: Pc,
    /// The server has the main copy, and the client asks it for changes.
    pub(crate) is_server: bool,
    pub(crate) status: Status,
}

pub(crate) fn other_pc(cx: &App) -> Option<OtherPc> {
    let link = PcLink::global(cx)?.read(cx);
    let paired = link.paired_pc()?;
    Some(OtherPc {
        name: paired.name.clone().into(),
        pc: match paired.kind {
            PcKind::Laptop => Pc::Laptop,
            PcKind::Desktop => Pc::Desktop,
        },
        is_server: !link.is_server(),
        status: link.status(),
    })
}

pub(crate) enum MoveOutcome {
    Moved,
    CanNotReachGitHub,
}

pub(crate) fn init(store: &Entity<SecondBrainStore>, cx: &mut App) {
    let Some(link) = PcLink::global(cx) else {
        return;
    };
    link.update(cx, |link, _| {
        let store = store.downgrade();
        link.handle(CHANNEL, move |body, cx| answer(&store, body, cx));
    });
    store.update(cx, |_, cx| {
        cx.subscribe(&link, |store, _, event, cx| {
            if matches!(event, PcLinkEvent::Connected) {
                store.sync_with_other_pc(Duration::ZERO, cx);
            }
        })
        .detach();
        cx.observe(&link, |_, _, cx| cx.emit(StoreEvent::OtherPcChanged))
            .detach();
        cx.spawn(async move |store, cx| {
            loop {
                let is_alive = store.update(cx, |store, cx| {
                    store.sync_with_other_pc(Duration::ZERO, cx);
                });
                if is_alive.is_err() {
                    return;
                }
                cx.background_executor().timer(SAFETY_INTERVAL).await;
            }
        })
        .detach();
    });
}

fn answer(
    store: &WeakEntity<SecondBrainStore>,
    body: Vec<u8>,
    cx: &mut App,
) -> Task<Result<Vec<u8>>> {
    let result = store.update(cx, |store, cx| -> Result<_> {
        let request = match serde_json::from_slice(&body)? {
            Message::Ask(request) => request,
            Message::Look => {
                store.sync_with_other_pc(Duration::ZERO, cx);
                cx.emit(StoreEvent::OtherPcChanged);
                let answer = match store.folder() {
                    Some(_) => Response::Finished,
                    None => Response::Off,
                };
                return Ok(Task::ready(Ok(serde_json::to_vec(&answer)?)));
            }
        };
        if store.folder().is_none() {
            return Ok(Task::ready(Ok(serde_json::to_vec(&Response::Off)?)));
        }
        let changes_notes = matches!(request, Request::Put { .. });
        let is_last = matches!(request, Request::Finish { .. });
        let work = store.run(cx, move |opened| {
            Ok(serde_json::to_vec(&opened.note_sync.answer(request)?)?)
        });
        Ok(cx.spawn(async move |store, cx| {
            let answer = work.await?;
            store.update(cx, |store, cx| {
                if changes_notes {
                    cx.emit(StoreEvent::NotesChanged);
                }
                if is_last {
                    store.pc_notes.other_is_off = false;
                    store.refresh_overview(cx).detach();
                }
            })?;
            Ok(answer)
        }))
    });
    match result {
        Ok(Ok(task)) => task,
        Ok(Err(error)) | Err(error) => Task::ready(Err(error)),
    }
}

/// Passes the questions of a background task on to the other PC. `PcLink` can
/// only be used on the main thread.
async fn with_other_pc<T: Send + 'static, Work>(
    cx: &mut AsyncApp,
    start: impl FnOnce(Asker) -> Work,
) -> Result<T>
where
    Work: Future<Output = Result<T>> + Send + 'static,
{
    let (questions, mut asked) = mpsc::unbounded();
    let work = cx.background_spawn(start(Asker(questions)));
    while let Some((message, answer)) = asked.next().await {
        let request = cx.update(|cx| {
            let link = PcLink::global(cx).context("there is no other PC")?;
            anyhow::Ok(link.update(cx, |link, cx| link.request(CHANNEL, message, cx)))
        });
        let result = match request {
            Ok(request) => request.await,
            Err(error) => Err(error),
        };
        // The background task may have stopped waiting.
        answer.send(result).ok();
    }
    work.await
}

type Question = (Vec<u8>, oneshot::Sender<Result<Vec<u8>>>);

struct Asker(mpsc::UnboundedSender<Question>);

impl Asker {
    fn ask(&self, request: Request) -> impl Future<Output = Result<Response>> + Send + use<> {
        let questions = self.0.clone();
        async move {
            let message = serde_json::to_vec(&Message::Ask(request))?;
            let (sender, answer) = oneshot::channel();
            questions
                .unbounded_send((message, sender))
                .map_err(|_| anyhow!("Zed is closing"))?;
            Ok(serde_json::from_slice(&answer.await??)?)
        }
    }
}

/// What getting the notes on this PC will do. `None` when the server is not set up
/// yet.
pub(crate) fn look_at_server(folder: PathBuf, cx: &App) -> Task<Result<Option<FirstLook>>> {
    cx.spawn(async move |cx| {
        with_other_pc(cx, |asker| async move {
            note_sync::first_look(&folder, |request| asker.ask(request)).await
        })
        .await
    })
}

impl SecondBrainStore {
    pub(crate) fn overview(&self) -> Option<&Overview> {
        self.pc_notes.overview.as_ref()
    }

    /// Whether the notes go directly between the PCs, and no longer through Git.
    pub fn syncs_between_pcs(&self) -> bool {
        self.overview().is_some_and(|overview| overview.is_on)
    }

    pub(crate) fn last_choice(&self) -> Option<&MadeChoice> {
        self.pc_notes.last_choice.as_ref()
    }

    pub(crate) fn sync_problem(&self) -> Option<&SharedString> {
        self.pc_notes.problem.as_ref()
    }

    pub(crate) fn other_is_not_set_up(&self) -> bool {
        self.pc_notes.other_is_off
    }

    pub(crate) fn is_syncing_with_other_pc(&self) -> bool {
        self.pc_notes.syncing.is_some()
    }

    pub(crate) fn notes_changed(&mut self, cx: &mut Context<Self>) {
        if self.syncs_between_pcs() {
            self.sync_with_other_pc(AFTER_CHANGE, cx);
        }
    }

    /// Looks what changed, and brings it to the other PC when that is connected.
    pub(crate) fn sync_with_other_pc(&mut self, delay: Duration, cx: &mut Context<Self>) {
        if self.folder().is_none() || other_pc(cx).is_none() {
            return;
        }
        self.pc_notes.wake = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let Ok(refresh) = this.update(cx, |this, cx| this.refresh_overview(cx)) else {
                return;
            };
            refresh.await;
            this.update(cx, |this, cx| this.start_sync(cx)).log_err();
        }));
    }

    pub(crate) fn refresh_overview(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let other = other_pc(cx);
        let generation = self.generation;
        let work = self.run(cx, move |opened| {
            if let Some(other) = other {
                opened.note_sync.set_pc(other.pc.other());
                // The server has nothing to move over from without a Git repository.
                if !other.is_server
                    && !opened.note_sync.is_on()
                    && !opened.brain.root_dir().join(".git").exists()
                {
                    opened.note_sync.turn_on()?;
                }
            }
            opened.note_sync.overview()
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(overview) => {
                        if this.pc_notes.overview.as_ref() != Some(&overview) {
                            this.pc_notes.overview = Some(overview);
                            cx.emit(StoreEvent::OtherPcChanged);
                        }
                    }
                    Err(error) => log::error!("Could not check the notes: {error:#}"),
                }
            })
            .log_err();
        })
    }

    fn start_sync(&mut self, cx: &mut Context<Self>) {
        let Some(other) = other_pc(cx) else {
            return;
        };
        if other.status != Status::Connected || !self.syncs_between_pcs() {
            return;
        }
        if !other.is_server {
            self.tell_client_to_look(cx);
            return;
        }
        if self.pc_notes.syncing.is_some() {
            self.pc_notes.sync_again = true;
            return;
        }
        let opened = self.open(cx);
        self.pc_notes.syncing = Some(cx.spawn(async move |this, cx| {
            let result = with_other_pc(cx, |asker| async move {
                let opened = opened.await.map_err(|error| anyhow!("{error:#}"))?;
                opened.note_sync.sync(|request| asker.ask(request)).await
            })
            .await;
            this.update(cx, |this, cx| {
                this.pc_notes.syncing = None;
                match result {
                    Ok(outcome) => {
                        this.pc_notes.other_is_off = outcome == SyncOutcome::OtherIsOff;
                        this.pc_notes.problem = None;
                    }
                    Err(error) => {
                        log::error!("Could not sync the notes: {error:#}");
                        this.pc_notes.problem = Some(format!("{error:#}").into());
                    }
                }
                cx.emit(StoreEvent::OtherPcChanged);
                if std::mem::take(&mut this.pc_notes.sync_again) {
                    this.sync_with_other_pc(Duration::ZERO, cx);
                } else {
                    this.refresh_overview(cx).detach();
                }
            })
            .log_err();
        }));
        cx.emit(StoreEvent::OtherPcChanged);
    }

    fn tell_client_to_look(&mut self, cx: &mut Context<Self>) {
        let Some(link) = PcLink::global(cx) else {
            return;
        };
        let Some(message) = serde_json::to_vec(&Message::Look).log_err() else {
            return;
        };
        let request = link.update(cx, |link, cx| link.request(CHANNEL, message, cx));
        cx.spawn(async move |this, cx| {
            let answer: Response = serde_json::from_slice(&request.await?)?;
            this.update(cx, |this, cx| {
                let is_off = matches!(answer, Response::Off);
                if this.pc_notes.other_is_off != is_off {
                    this.pc_notes.other_is_off = is_off;
                    cx.emit(StoreEvent::OtherPcChanged);
                }
            })
        })
        .detach_and_log_err(cx);
    }

    /// From Git to the direct connection, for the folder that is open now.
    pub(crate) fn move_to_direct_sync(
        &mut self,
        needs_git: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<MoveOutcome>> {
        let other = other_pc(cx);
        let this_pc = other.as_ref().map(|other| other.pc.other());
        let is_server = other.is_some_and(|other| !other.is_server);
        let work = self.run(cx, move |opened| {
            if let Some(git_sync) = opened.git_sync() {
                let status = git_sync.sync_now();
                if let Err(error) = &status {
                    log::error!("The last sync with Git failed: {error}");
                }
                if needs_git && !status.is_ok_and(|status| status.is_complete()) {
                    return Ok(MoveOutcome::CanNotReachGitHub);
                }
            }
            if let Some(pc) = this_pc {
                opened.note_sync.set_pc(pc);
            }
            opened.note_sync.turn_on()?;
            opened.stop_git_sync();
            Ok(MoveOutcome::Moved)
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await?;
            if matches!(outcome, MoveOutcome::Moved) {
                let refresh = this.update(cx, |this, cx| {
                    this.forget_git_status(cx);
                    this.refresh_overview(cx)
                })?;
                refresh.await;
                this.update(cx, |this, cx| {
                    if is_server {
                        this.tell_client_to_look(cx);
                    }
                    this.start_sync(cx);
                    cx.emit(StoreEvent::NotesChanged);
                })?;
            }
            Ok(outcome)
        })
    }

    pub(crate) fn get_notes(
        &mut self,
        folder: PathBuf,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let change_folder =
            (self.folder() != Some(folder.as_path())).then(|| self.set_folder(folder, cx));
        cx.spawn(async move |this, cx| {
            if let Some(change_folder) = change_folder {
                change_folder.await?;
            }
            // The server already has everything from GitHub.
            this.update(cx, |this, cx| this.move_to_direct_sync(false, cx))?
                .await?;
            Ok(())
        })
    }

    pub(crate) fn choose_version(
        &mut self,
        texts: ConflictTexts,
        choice: Choice,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let made = MadeChoice {
            path: texts.path.clone(),
            kept_both: choice == Choice::KeepBoth,
        };
        self.change_notes(
            Some(made),
            move |opened| opened.note_sync.choose(&texts, choice).map(|_| ()),
            cx,
        )
    }

    pub(crate) fn undo_choice(&mut self, path: String, cx: &mut Context<Self>) -> Task<Result<()>> {
        self.change_notes(None, move |opened| opened.note_sync.undo_choice(&path), cx)
    }

    pub fn notes_for_backup(&mut self, cx: &mut Context<Self>) -> Task<Result<Vec<NoteForBackup>>> {
        self.run(cx, |opened| opened.note_sync.notes_for_backup())
    }

    /// Versions that were replaced or removed in the last 30 days, with their titles.
    pub fn kept_versions(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<(KeptVersion, String)>>> {
        self.run(cx, |opened| {
            let sync = &opened.note_sync;
            Ok(sync
                .kept_versions()
                .into_iter()
                .filter_map(|version| {
                    let text = sync.kept_text(&version)?;
                    let title = note_sync::title_of(&version.path, &text);
                    Some((version, title))
                })
                .collect())
        })
    }

    pub fn kept_text(
        &mut self,
        version: KeptVersion,
        cx: &mut Context<Self>,
    ) -> Task<Result<String>> {
        self.run(cx, move |opened| {
            opened
                .note_sync
                .kept_text(&version)
                .context("this version is not there anymore")
        })
    }

    /// Puts an older text of a note back on both PCs.
    pub fn restore_note(
        &mut self,
        path: String,
        text: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.note_to_show = Some(path.clone());
        self.change_notes(
            None,
            move |opened| opened.note_sync.restore(&path, &text),
            cx,
        )
    }

    pub(crate) fn allow_line(
        &mut self,
        path: String,
        line: usize,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.change_notes(
            None,
            move |opened| opened.note_sync.allow_line(&path, line),
            cx,
        )
    }

    pub(crate) fn remove_line(
        &mut self,
        path: String,
        line: usize,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.change_notes(
            None,
            move |opened| opened.note_sync.remove_line(&path, line),
            cx,
        )
    }

    fn change_notes(
        &mut self,
        choice: Option<MadeChoice>,
        change: impl FnOnce(&OpenedBrain) -> Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let work = self.run(cx, change);
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let refresh = this.update(cx, |this, cx| {
                if result.is_ok() {
                    this.pc_notes.last_choice = choice;
                }
                this.refresh_overview(cx)
            })?;
            refresh.await;
            this.update(cx, |this, cx| {
                this.start_sync(cx);
                cx.emit(StoreEvent::NotesChanged);
            })?;
            result
        })
    }

    pub(crate) fn forget_choice(&mut self) {
        self.pc_notes.last_choice = None;
    }
}

/// What the "My PCs" page says about the notes.
pub struct NotesOnPcs {
    pub is_good: bool,
    pub summary: String,
    pub laptop: String,
    pub desktop: String,
}

pub(crate) fn changes(count: usize) -> String {
    match count {
        1 => "1 change".to_string(),
        count => format!("{count} changes"),
    }
}

pub(crate) fn notes(count: usize) -> String {
    match count {
        1 => "1 note".to_string(),
        count => format!("{count} notes"),
    }
}

pub fn notes_on_pcs(cx: &App) -> Option<NotesOnPcs> {
    let other = other_pc(cx)?;
    let store = SecondBrainStore::global(cx);
    let store = store.read(cx);
    let role = |is_server| if is_server { "Main copy" } else { "Copy" };
    let Some(overview) = store.overview().filter(|overview| overview.is_on) else {
        let text = "Not set up yet".to_string();
        return Some(NotesOnPcs {
            is_good: false,
            summary: text.clone(),
            laptop: text.clone(),
            desktop: text,
        });
    };
    let other_name = other.pc.name();
    let waiting = overview.waiting.len();
    let count = notes(overview.note_count);
    let is_connected = other.status == Status::Connected;
    let is_updating = matches!(other.status, Status::DifferentVersions { .. });
    let is_good = is_connected
        && waiting == 0
        && overview.conflicts.is_empty()
        && overview.held.is_empty()
        && !store.other_is_not_set_up()
        && store.sync_problem().is_none();

    let summary = if !overview.conflicts.is_empty() {
        match overview.conflicts.len() {
            1 => "1 note needs your choice".to_string(),
            count => format!("{count} notes need your choice"),
        }
    } else if !overview.held.is_empty() {
        let titles = overview
            .held
            .keys()
            .map(|path| path.rsplit('/').next().unwrap_or(path))
            .collect::<Vec<_>>()
            .join(", ");
        match overview.held.len() {
            1 => format!("1 note stays only here: {titles}"),
            count => format!("{count} notes stay only here: {titles}"),
        }
    } else if store.other_is_not_set_up() {
        format!("Not set up on the {other_name} yet")
    } else if is_updating {
        "Waiting for the update".to_string()
    } else if waiting > 0 {
        format!("{} waiting for the {other_name}", changes(waiting))
    } else if is_connected {
        format!("{count}, up to date")
    } else {
        count.clone()
    };

    let own_text = match waiting {
        0 if is_good => format!("{count}, up to date"),
        0 => count.clone(),
        waiting => format!("{} waiting", changes(waiting)),
    };
    let other_text = match other.status {
        _ if store.other_is_not_set_up() => "Not set up yet".to_string(),
        _ if is_updating => "Waiting for the update".to_string(),
        Status::Connected if is_good => format!("{count}, up to date"),
        Status::Connected if waiting == 0 => "Has your other notes".to_string(),
        Status::Connected => format!("Gets {}", changes(waiting)),
        Status::Off if waiting == 0 => "Off".to_string(),
        Status::Off => format!("Off. Gets {} when it is on again", changes(waiting)),
        _ if waiting == 0 => "Not found".to_string(),
        _ => format!("Not found. Gets {} later", changes(waiting)),
    };
    let own_text = format!("{}. {own_text}", role(!other.is_server));
    let other_text = format!("{}. {other_text}", role(other.is_server));
    let (laptop, desktop) = match other.pc {
        Pc::Laptop => (other_text, own_text),
        Pc::Desktop => (own_text, other_text),
    };
    Some(NotesOnPcs {
        is_good,
        summary,
        laptop,
        desktop,
    })
}

pub(crate) fn held_reason(held: &HeldNote, pc: Pc) -> String {
    match held {
        HeldNote::PossibleSecret { body_line, .. } => {
            let place = match body_line {
                Some(line) => format!("Line {line}"),
                None => "The title or a tag".to_string(),
            };
            format!(
                "{place} looks like a password or key, and agents can read your notes. This note \
                 stays on this PC."
            )
        }
        HeldNote::Unreadable(message) => {
            format!("It could not go to the {}: {message}", pc.other().name())
        }
    }
}
