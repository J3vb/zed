use std::{
    fs::{self, File},
    path::Path,
};

use anyhow::{Context as _, Result, ensure};
use sqlez::connection::Connection;
use uuid::Uuid;

use crate::{Message, MessageKind, Project, Settings, State, Task};

const MAX_ACTIVE: u32 = 256;

pub(crate) struct Store {
    pub db: Connection,
    _owner: File,
}

impl Store {
    pub fn open(directory: &Path) -> Result<Self> {
        fs::create_dir_all(directory)?;
        let owner = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(directory.join("orchestrator.lock"))?;
        // A second window must never turn another owner's live requests into recovery prompts.
        owner
            .try_lock()
            .context("Another coordinator owns this profile")?;
        let path = directory.join("orchestrator.sqlite");
        let db = Connection::try_open_file(path.to_str().context("Invalid database path")?)?;
        db.exec("PRAGMA foreign_keys = ON")?()?;
        db.exec("PRAGMA synchronous = FULL")?()?;
        let version = db.select_row::<u32>("PRAGMA user_version")?()?;
        ensure!(
            matches!(version, Some(0..=2)),
            "Unsupported coordinator database"
        );
        if version == Some(0) {
            db.with_savepoint("initialize", || {
                for statement in [
                    "CREATE TABLE projects (
                        project TEXT PRIMARY KEY, chat BLOB UNIQUE NOT NULL, binding TEXT NOT NULL
                    ) STRICT",
                    "CREATE TABLE tasks (
                        id BLOB PRIMARY KEY, project TEXT NOT NULL REFERENCES projects(project),
                        root BLOB NOT NULL, parent BLOB REFERENCES tasks(id), phase TEXT NOT NULL,
                        local INTEGER NOT NULL, position INTEGER NOT NULL, data TEXT NOT NULL
                    ) STRICT",
                    "CREATE INDEX queue ON tasks(phase,position)",
                    "CREATE INDEX position ON tasks(position)",
                    "CREATE INDEX children ON tasks(parent)",
                    "CREATE INDEX project_tasks ON tasks(project)",
                    "CREATE TABLE messages (
                        sequence INTEGER PRIMARY KEY, task BLOB NOT NULL REFERENCES tasks(id),
                        project TEXT NOT NULL, visible INTEGER NOT NULL, kind TEXT NOT NULL,
                        text TEXT NOT NULL
                    ) STRICT",
                    "CREATE INDEX project_chat ON messages(project,visible,sequence)",
                    "CREATE INDEX task_chat ON messages(task,sequence)",
                    "CREATE TABLE settings (id INTEGER PRIMARY KEY CHECK(id=1), data TEXT NOT NULL) STRICT",
                    "CREATE TABLE usage (
                        attempt BLOB PRIMARY KEY, task BLOB NOT NULL, recorded INTEGER NOT NULL,
                        provider TEXT NOT NULL, model TEXT NOT NULL,
                        completed INTEGER NOT NULL, reported INTEGER NOT NULL,
                        input INTEGER NOT NULL, output INTEGER NOT NULL,
                        cache_write INTEGER NOT NULL, cache_read INTEGER NOT NULL
                    ) STRICT",
                    "CREATE INDEX usage_period ON usage(recorded)",
                    "CREATE INDEX usage_by_task ON usage(task,recorded)",
                    "PRAGMA user_version = 1",
                ] {
                    db.exec(statement)?()?;
                }
                Ok(())
            })?;
        }
        if version != Some(2) {
            db.with_savepoint("task_sections", || {
                // Older profiles kept successes, pending reviews and failures in a single phase.
                let mut cursor = 0i64;
                loop {
                    let rows = db.select_bound::<_, (i64, String)>(
                        "SELECT rowid, data FROM tasks WHERE rowid > ? AND phase='finished'
                         ORDER BY rowid LIMIT 64",
                    )?(cursor)?;
                    if rows.is_empty() {
                        break;
                    }
                    for (row, data) in rows {
                        cursor = row;
                        let task: Task = serde_json::from_str(&data)?;
                        let phase = match task.state {
                            State::Failed => "failed",
                            State::Complete if task.needs_review => "review",
                            _ => continue,
                        };
                        db.exec_bound("UPDATE tasks SET phase=? WHERE rowid=?")?((phase, row))?;
                    }
                }
                db.exec(
                    "CREATE INDEX IF NOT EXISTS task_sections ON tasks(project,phase,position)
                     WHERE parent IS NOT NULL",
                )?()?;
                db.exec("PRAGMA user_version=2")?()?;
                Ok(())
            })?;
        }
        Ok(Self { db, _owner: owner })
    }

    pub fn settings(&self) -> Result<Settings> {
        let saved = self
            .db
            .select_row::<String>("SELECT data FROM settings WHERE id=1")?()?;
        let settings: Settings = saved
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default();
        settings.validate()?;
        Ok(settings)
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        self.db
            .exec_bound("INSERT OR REPLACE INTO settings (id,data) VALUES (1,?)")?(
            serde_json::to_string(settings)?,
        )
    }

    pub fn bind(&self, project: &Project) -> Result<()> {
        let id = project.share.id.as_str();
        let identity = project.identity()?;
        let previous = self
            .db
            .select_row_bound::<_, String>("SELECT binding FROM projects WHERE project=?")?(
            id
        )?;
        if let Some(previous) = previous {
            ensure!(
                identity == previous,
                "Repository or Second Brain project changed"
            );
        } else {
            self.db
                .exec_bound("INSERT INTO projects (project,chat,binding) VALUES (?,?,?)")?(
                (
                id,
                Uuid::new_v4(),
                identity,
            )
            )?;
        }
        Ok(())
    }

    pub fn project_chat(&self, project: &str) -> Result<Uuid> {
        self.db
            .select_row_bound("SELECT chat FROM projects WHERE project=?")?(project)?
        .context("Unknown project")
    }

    pub fn check_capacity(&self, additional: u32) -> Result<()> {
        let active = self.db.select_row::<u32>(
            "SELECT count(*) FROM tasks WHERE phase IN ('queued','running','joining','waiting')",
        )?()?
        .context("Missing task count")?;
        ensure!(
            active.saturating_add(additional) <= MAX_ACTIVE,
            "Too many pending tasks"
        );
        Ok(())
    }

    pub fn running_local(&self) -> Result<u32> {
        self.db
            .select_row("SELECT count(*) FROM tasks WHERE phase='running' AND local=1")?()?
        .context("Missing active model count")
    }

    pub fn by_phase(&self, phase: &str) -> Result<Vec<Uuid>> {
        self.db
            .select_bound("SELECT id FROM tasks WHERE phase=? ORDER BY position")?(phase)
    }

    pub fn children(&self, id: Uuid) -> Result<Vec<Uuid>> {
        self.db
            .select_bound("SELECT id FROM tasks WHERE parent=? ORDER BY rowid")?(id)
    }

    pub fn get(&self, id: Uuid) -> Result<Option<Task>> {
        let data = self
            .db
            .select_row_bound::<_, String>("SELECT data FROM tasks WHERE id=?")?(
            id
        )?;
        let task: Option<Task> = data.as_deref().map(serde_json::from_str).transpose()?;
        ensure!(
            task.as_ref().is_none_or(|task| task.id == id),
            "Corrupt task record"
        );
        Ok(task)
    }

    pub fn load(&self, id: Uuid) -> Result<Task> {
        self.get(id)?.context("Unknown task")
    }

    pub fn save(&self, task: &Task) -> Result<()> {
        let (phase, local) = match &task.state {
            State::Running { model, .. } => (
                "running",
                model.as_ref().is_some_and(|model| model.is_local()),
            ),
            State::Waiting { .. } => ("waiting", false),
            State::Joining => ("joining", false),
            State::Queued => ("queued", false),
            State::Complete if task.needs_review => ("review", false),
            State::Failed => ("failed", false),
            State::Complete => ("finished", false),
        };
        self.db.exec_bound(
            "INSERT INTO tasks (id,project,root,parent,phase,local,data,position)
             VALUES (?,?,?,?,?,?,?,(SELECT coalesce(max(position),0)+1 FROM tasks))
             ON CONFLICT(id) DO UPDATE SET phase=excluded.phase, local=excluded.local,
             data=excluded.data, position=excluded.position",
        )?((
            task.id,
            task.project.as_str(),
            task.root,
            task.parent,
            phase,
            local,
            serde_json::to_string(task)?,
        ))
    }

    pub fn message(&self, task: &Task, kind: MessageKind, text: &str) -> Result<()> {
        let visible = match kind {
            MessageKind::Request | MessageKind::Result => task.parent.is_none() || task.follow_up,
            MessageKind::Step => false,
            MessageKind::Question | MessageKind::Answer | MessageKind::Error => true,
        };
        self.db.exec_bound(
            "INSERT INTO messages (task,project,visible,kind,text) VALUES (?,?,?,?,?)",
        )?((
            task.id,
            task.project.as_str(),
            visible,
            serde_json::to_string(&kind)?,
            text,
        ))
    }

    pub fn messages(&self, project: &str, task: Option<Uuid>, after: u64) -> Result<Vec<Message>> {
        ensure!(after <= i64::MAX as u64, "Invalid cursor");
        let query = if task.is_some() {
            "SELECT sequence,task,kind,text FROM messages WHERE project=? AND task=?
             AND sequence>? ORDER BY sequence LIMIT 32"
        } else {
            "SELECT sequence,task,kind,text FROM messages WHERE project=? AND visible=1
             AND ? IS NULL AND sequence>? ORDER BY sequence LIMIT 32"
        };
        self.db
            .select_bound::<_, (u64, Uuid, String, String)>(query)?((project, task, after))?
        .into_iter()
        .map(|(sequence, task, kind, text)| {
            Ok(Message {
                sequence,
                task,
                kind: serde_json::from_str(&kind)?,
                text,
            })
        })
        .collect()
    }

    pub fn history(&self, task: &Task) -> Result<Vec<(MessageKind, String)>> {
        let rows = self.db.select_bound::<_,(String,String)>(
            "SELECT kind,text FROM messages WHERE task=? AND kind!=? ORDER BY sequence DESC LIMIT 8"
        )?((task.id, serde_json::to_string(&MessageKind::Request)?))?;
        let mut history = Vec::new();
        if task.parent.is_none() {
            let previous = self.db.select_bound::<_, (String, String)>(
                "SELECT kind,text FROM messages WHERE project=? AND visible=1
                 AND sequence < (SELECT min(sequence) FROM messages WHERE task=?)
                 AND kind IN (?,?) ORDER BY sequence DESC LIMIT 4",
            )?((
                task.project.as_str(),
                task.id,
                serde_json::to_string(&MessageKind::Request)?,
                serde_json::to_string(&MessageKind::Result)?,
            ))?;
            for (kind, text) in previous.into_iter().rev() {
                history.push((serde_json::from_str(&kind)?, text));
            }
        }
        history.push((MessageKind::Request, task.prompt.clone()));
        for (kind, text) in rows.into_iter().rev() {
            history.push((serde_json::from_str(&kind)?, text));
        }
        Ok(history)
    }

    pub fn last_text(&self, task: Uuid) -> Result<String> {
        Ok(self.db.select_row_bound(
            "SELECT text FROM messages WHERE task=? ORDER BY sequence DESC LIMIT 1",
        )?(task)?
        .unwrap_or_default())
    }
}
