use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context as _, Result, ensure};
use sqlez::connection::Connection;

use crate::{
    settings::Settings,
    task::{Chat, Ending, Model, State, Task, TaskId},
    usage::{ModelUsage, Period, Tokens, UsageReport},
};

const VERSION: u32 = 1;

pub(crate) struct Store {
    database: Connection,
}

impl Store {
    pub fn open(folder: &Path) -> Result<Self> {
        fs::create_dir_all(folder)
            .with_context(|| format!("making the folder {}", folder.display()))?;
        let path = folder.join("tasks.sqlite");
        let database = Connection::open_file(
            path.to_str()
                .context("the folder of the tasks has an unusual name")?,
        );
        ensure!(
            database.persistent(),
            "the list of tasks in {} does not open",
            path.display()
        );
        let version = database.select_row::<u32>("PRAGMA user_version")?()?.unwrap_or(0);
        ensure!(
            version <= VERSION,
            "these tasks were made by a newer Zed. Update this one first"
        );
        if version == 0 {
            database.with_savepoint("make_tables", || {
                for statement in [
                    "CREATE TABLE tasks (id TEXT PRIMARY KEY, data TEXT NOT NULL) STRICT",
                    "CREATE TABLE coordinators (project TEXT PRIMARY KEY, chat TEXT NOT NULL) STRICT",
                    "CREATE TABLE projects (project TEXT PRIMARY KEY, folder TEXT NOT NULL) STRICT",
                    "CREATE TABLE notes (name TEXT PRIMARY KEY, data TEXT NOT NULL) STRICT",
                    "CREATE TABLE settings (id INTEGER PRIMARY KEY CHECK (id = 1), data TEXT NOT NULL) STRICT",
                    "CREATE TABLE usage (
                        at INTEGER NOT NULL, model TEXT NOT NULL,
                        input INTEGER NOT NULL, output INTEGER NOT NULL,
                        cache_read INTEGER NOT NULL, cache_write INTEGER NOT NULL
                    ) STRICT",
                    "CREATE INDEX usage_at ON usage (at)",
                    "PRAGMA user_version = 1",
                ] {
                    database.exec(statement)?()?;
                }
                Ok(())
            })?;
        }
        Ok(Self { database })
    }

    pub fn tasks(&self) -> Result<Vec<Task>> {
        self.database.select::<String>("SELECT data FROM tasks")?()?
            .iter()
            .map(|data| serde_json::from_str(data).context("reading a task"))
            .collect()
    }

    pub fn save(&self, task: &Task) -> Result<()> {
        self.database
            .exec_bound("INSERT OR REPLACE INTO tasks (id, data) VALUES (?, ?)")?((
            task.id.to_string(),
            serde_json::to_string(task)?,
        ))
    }

    pub fn delete(&self, id: TaskId) -> Result<()> {
        self.database.exec_bound("DELETE FROM tasks WHERE id = ?")?(id.to_string())
    }

    pub fn settings(&self) -> Result<Settings> {
        match self
            .database
            .select_row::<String>("SELECT data FROM settings")?()?
        {
            Some(data) => serde_json::from_str(&data).context("reading the settings"),
            None => Ok(Settings::default()),
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        self.database
            .exec_bound("INSERT OR REPLACE INTO settings (id, data) VALUES (1, ?)")?(
            serde_json::to_string(settings)?,
        )
    }

    pub fn coordinators(&self) -> Result<BTreeMap<String, Chat>> {
        self.database
            .select::<(String, String)>("SELECT project, chat FROM coordinators")?()?
        .into_iter()
        .map(|(project, chat)| Ok((project, serde_json::from_str(&chat)?)))
        .collect()
    }

    pub fn save_coordinator(&self, project: &str, chat: &Chat) -> Result<()> {
        self.database
            .exec_bound("INSERT OR REPLACE INTO coordinators (project, chat) VALUES (?, ?)")?(
            (
            project,
            serde_json::to_string(chat)?,
        )
        )
    }

    /// Everything of `old` goes to `new`, or nothing when it fails.
    pub fn rename_project(
        &self,
        old: &str,
        new: &str,
        tasks: &[Task],
        coordinator: Option<&Chat>,
        names: (&str, &str),
    ) -> Result<()> {
        self.database.with_savepoint("rename_project", || {
            for task in tasks {
                self.save(task)?;
            }
            self.database
                .exec_bound("DELETE FROM coordinators WHERE project = ?")?(old)?;
            if let Some(coordinator) = coordinator {
                self.save_coordinator(new, coordinator)?;
            }
            self.database.exec_bound(
                "INSERT OR IGNORE INTO projects (project, folder)
                 SELECT ?, folder FROM projects WHERE project = ?",
            )?((new, old))?;
            self.database
                .exec_bound("DELETE FROM projects WHERE project = ?")?(old)?;
            let (note, names) = names;
            self.save_note(note, names)
        })
    }

    pub fn projects(&self) -> Result<BTreeMap<String, String>> {
        Ok(self
            .database
            .select::<(String, String)>("SELECT project, folder FROM projects")?()?
        .into_iter()
        .collect())
    }

    pub fn save_project(&self, project: &str, folder: &str) -> Result<()> {
        self.database
            .exec_bound("INSERT OR REPLACE INTO projects (project, folder) VALUES (?, ?)")?(
            (
            project, folder,
        )
        )
    }

    pub fn note(&self, name: &str) -> Result<Option<String>> {
        self.database
            .select_row_bound("SELECT data FROM notes WHERE name = ?")?(name)
    }

    pub fn save_note(&self, name: &str, data: &str) -> Result<()> {
        self.database
            .exec_bound("INSERT OR REPLACE INTO notes (name, data) VALUES (?, ?)")?((
            name, data,
        ))
    }

    pub fn add_usage(&self, model: &Model, tokens: &Tokens, now: i64) -> Result<()> {
        self.database.exec_bound(
            "INSERT INTO usage (at, model, input, output, cache_read, cache_write)
             VALUES (?, ?, ?, ?, ?, ?)",
        )?((
            now,
            serde_json::to_string(model)?,
            i64::try_from(tokens.input)?,
            i64::try_from(tokens.output)?,
            i64::try_from(tokens.cache_read)?,
            i64::try_from(tokens.cache_write)?,
        ))
    }

    pub fn usage<'a>(
        &self,
        period: Period,
        tasks: impl Iterator<Item = &'a Task>,
    ) -> Result<UsageReport> {
        let rows = self
            .database
            .select_bound::<_, (String, u64, u64, u64, u64)>(
                "SELECT model, sum(input), sum(output), sum(cache_read), sum(cache_write)
             FROM usage WHERE at >= ? AND at < ? GROUP BY model",
            )?((period.start, period.end))?;
        let mut report = UsageReport::default();
        for (model, input, output, cache_read, cache_write) in rows {
            report.add(UsageReport {
                models: vec![ModelUsage {
                    model: serde_json::from_str(&model)?,
                    tasks: 0,
                    tokens: Tokens {
                        input,
                        output,
                        cache_read,
                        cache_write,
                    },
                }],
            });
        }
        let finished = tasks.filter(|task| {
            matches!(
                task.state,
                State::Review { .. } | State::Done(Ending::Approved | Ending::NoChanges)
            ) && period.contains(&task.changed)
        });
        for model in finished.filter_map(|task| task.model.clone()) {
            report.add(UsageReport {
                models: vec![ModelUsage {
                    model,
                    tasks: 1,
                    tokens: Tokens::default(),
                }],
            });
        }
        Ok(report)
    }
}
