use std::{
    fs::{self, File},
    path::Path,
};

use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlez::connection::Connection;
use uuid::Uuid;

use crate::{Action, Command, Phase, Problem, Progress, Rights, Update, timestamp};

mod access;
#[cfg(test)]
mod tests;
pub use access::{Device, Gate, Pending, Session};

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Capability {
    Agent,
    Edit,
    Terminal,
    Notes,
}

impl Capability {
    fn for_action(action: &Action) -> Self {
        match action {
            Action::Prompt { .. } | Action::Decision { .. } | Action::Coordinate(_) => Self::Agent,
            Action::Edit { .. } => Self::Edit,
            Action::Terminal { .. } => Self::Terminal,
            Action::CreateNote { .. } => Self::Notes,
        }
    }

    fn allowed(self, rights: Rights) -> bool {
        match self {
            Self::Agent => rights.agent,
            Self::Edit => rights.edit,
            Self::Terminal => rights.terminal,
            Self::Notes => rights.notes,
        }
    }
}

pub struct Registry {
    connection: Connection,
    _lock: File,
}

pub enum Admission {
    Start(Update),
    Existing(Update),
}

fn storage_error(error: anyhow::Error) -> Problem {
    log::error!("Personal network registry failed: {error:#}");
    Problem::Storage
}

impl Registry {
    pub fn open(directory: &Path, identity: Uuid, create: bool) -> Result<Self> {
        fs::create_dir_all(directory)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(directory.join("host.lock"))?;
        lock.try_lock()
            .context("The laptop server is already open")?;
        let path = directory.join("control.sqlite");
        let exists = path.try_exists()?;
        ensure!(
            exists || create,
            "Missing server records. Check the original laptop before pairing again."
        );
        let connection =
            Connection::try_open_file(path.to_str().context("Invalid registry path")?)?;
        connection.exec("PRAGMA synchronous=FULL")?()?;
        if !exists {
            connection.with_savepoint("initialize", || {
                connection.exec("CREATE TABLE server(identity BLOB PRIMARY KEY, sequence INTEGER NOT NULL) STRICT")?()?;
                connection.exec_bound("INSERT INTO server VALUES (?,0)")?(identity)?;
                connection.exec("CREATE TABLE devices(id TEXT PRIMARY KEY, name TEXT NOT NULL, last_seen INTEGER NOT NULL, blocked INTEGER, refused INTEGER) STRICT")?()?;
                connection.exec("CREATE TABLE commands(
                    id BLOB PRIMARY KEY, device TEXT NOT NULL, project TEXT NOT NULL,
                    digest BLOB NOT NULL, capability TEXT NOT NULL, sequence INTEGER UNIQUE NOT NULL,
                    active INTEGER NOT NULL, progress BLOB NOT NULL, updated INTEGER NOT NULL
                ) STRICT")?()?;
                connection.exec("CREATE INDEX by_project ON commands(device,project,sequence)")?()?;
                connection.exec("PRAGMA user_version=1")?()?;
                Ok(())
            })?;
        }
        ensure!(
            connection.select_row::<u32>("PRAGMA user_version")?()? == Some(1),
            "Unsupported control database version"
        );
        ensure!(
            connection.select_row::<Uuid>("SELECT identity FROM server")?()? == Some(identity),
            "Server identity does not match the stored records"
        );
        let registry = Self {
            connection,
            _lock: lock,
        };
        for (id, bytes) in registry
            .connection
            .select::<(Uuid, Vec<u8>)>("SELECT id,progress FROM commands WHERE active=1")?(
        )? {
            let mut progress: Progress = serde_json::from_slice(&bytes)?;
            progress.phase = match progress.phase {
                Phase::Queued => Phase::Interrupted,
                _ => Phase::Unknown,
            };
            progress.question = None;
            registry.publish(id, progress)?;
        }
        Ok(registry)
    }

    pub fn devices(&self) -> Result<Vec<Device>> {
        Ok(self
            .connection
            .select::<(String, String, u64, Option<u64>, Option<u64>)>(
                "SELECT id,name,last_seen,blocked,refused FROM devices ORDER BY last_seen DESC",
            )?()?
        .into_iter()
        .map(|(id, name, last_seen, blocked, refused)| Device {
            id,
            name,
            last_seen,
            blocked,
            refused,
        })
        .collect())
    }

    fn device(&self, key: &str) -> Result<Option<Device>> {
        Ok(self
            .connection
            .select_row_bound::<_, (String, u64, Option<u64>, Option<u64>)>(
                "SELECT name,last_seen,blocked,refused FROM devices WHERE id=?",
            )?(key)?
        .map(|(name, last_seen, blocked, refused)| Device {
            id: key.to_owned(),
            name,
            last_seen,
            blocked,
            refused,
        }))
    }

    fn next_sequence(&self) -> Result<u64> {
        self.connection
            .exec("UPDATE server SET sequence=sequence+1")?()?;
        self.connection
            .select_row::<u64>("SELECT sequence FROM server")?()?
        .context("Missing server sequence")
    }

    pub fn admit(
        &self,
        gate: &Gate,
        session: &Session,
        command: &Command,
    ) -> Result<Admission, Problem> {
        let rights = gate.rights(session, &command.project)?;
        let capability = Capability::for_action(&command.action);
        if !capability.allowed(rights)
            || (matches!(command.action, Action::Coordinate(_))
                && !gate.can_coordinate(session, &command.project))
        {
            return Err(Problem::Denied);
        }
        let bytes = serde_json::to_vec(command).map_err(|_| Problem::Invalid)?;
        if bytes.len() > 256 * 1024 {
            return Err(Problem::TooLarge);
        }
        let digest = Sha256::digest(bytes).to_vec();
        let previous = self
            .connection
            .select_row_bound::<_, (String, String, Vec<u8>, u64, Vec<u8>)>(
                "SELECT device,project,digest,sequence,progress FROM commands WHERE id=?",
            )
            .and_then(|mut read| read(command.id))
            .map_err(storage_error)?;
        if let Some((device, project, original, sequence, progress)) = previous {
            if device != session.device() || project != command.project || digest != original {
                return Err(Problem::IdConflict);
            }
            return Ok(Admission::Existing(Update {
                id: command.id,
                sequence,
                progress: serde_json::from_slice(&progress).map_err(|_| Problem::Storage)?,
            }));
        }
        let progress = Progress::new(Phase::Queued, "");
        let sequence = self
            .connection
            .with_savepoint("admit", || {
                let sequence = self.next_sequence()?;
                let mut insert = self.connection.exec_bound(
                    "INSERT INTO commands (id,device,project,digest,capability,sequence,active,progress,updated)
                     VALUES (?,?,?,?,?,?,1,?,?)",
                )?;
                insert((
                    command.id,
                    session.device(),
                    command.project.as_str(),
                    digest,
                    serde_json::to_string(&capability)?,
                    sequence,
                    serde_json::to_vec(&progress)?,
                    timestamp(),
                ))?;
                Ok(sequence)
            })
            .map_err(storage_error)?;
        Ok(Admission::Start(Update {
            id: command.id,
            sequence,
            progress,
        }))
    }

    pub fn publish(&self, id: Uuid, progress: Progress) -> Result<Update> {
        self.connection.with_savepoint("publish", || {
            let sequence = self.next_sequence()?;
            let mut save = self.connection.exec_bound(
                "UPDATE commands SET sequence=?, active=?, progress=?, updated=?
                 WHERE id=? AND active=1",
            )?;
            save((
                sequence,
                progress.phase.active(),
                serde_json::to_vec(&progress)?,
                timestamp(),
                id,
            ))?;
            let changed = self.connection.select_row::<u32>("SELECT changes()")?()?;
            ensure!(changed == Some(1), "Command already finished or unknown");
            Ok(Update {
                sequence,
                id,
                progress,
            })
        })
    }

    pub fn status(
        &self,
        gate: &Gate,
        session: &Session,
        project: &str,
        id: Uuid,
    ) -> Result<Option<Update>, Problem> {
        let rights = gate.rights(session, project)?;
        let row = self
            .connection
            .select_row_bound::<_, (u64, String, Vec<u8>)>(
                "SELECT sequence,capability,progress FROM commands
                 WHERE id=? AND device=? AND project=?",
            )
            .and_then(|mut read| read((id, session.device(), project)))
            .map_err(storage_error)?;
        row.map(|(sequence, capability, bytes)| {
            if !serde_json::from_str::<Capability>(&capability)
                .map_err(|_| Problem::Storage)?
                .allowed(rights)
            {
                return Err(Problem::Denied);
            }
            Ok(Update {
                id,
                sequence,
                progress: serde_json::from_slice(&bytes).map_err(|_| Problem::Storage)?,
            })
        })
        .transpose()
    }

    pub fn changes(
        &self,
        gate: &Gate,
        session: &Session,
        project: &str,
        after: u64,
    ) -> Result<Vec<Update>, Problem> {
        let rights = gate.rights(session, project)?;
        let capabilities = [
            Capability::Agent,
            Capability::Edit,
            Capability::Terminal,
            Capability::Notes,
        ];
        let [agent, edit, terminal, notes] = capabilities.map(|capability| {
            if capability.allowed(rights) {
                serde_json::to_string(&capability).map(Some)
            } else {
                Ok(None)
            }
        });
        let rows = self
            .connection
            .select_bound::<_, (Uuid, u64, Vec<u8>)>(
                // Fetch sizes first so a page of large transcripts never allocates 32 full bodies.
                // Always include the first result to let the client advance past a large response.
                "WITH candidates AS (
                     SELECT sequence,length(progress) AS bytes FROM commands
                     WHERE device=? AND project=? AND sequence>? AND capability IN (?,?,?,?)
                     ORDER BY sequence LIMIT 32
                 ), page AS (
                     SELECT sequence,
                            sum(bytes) OVER (ORDER BY sequence) AS total,
                            row_number() OVER (ORDER BY sequence) AS position
                     FROM candidates
                 )
                 SELECT commands.id,page.sequence,commands.progress
                 FROM page JOIN commands USING(sequence)
                 WHERE position=1 OR total<=?
                 ORDER BY page.sequence",
            )
            .and_then(|mut read| {
                read((
                    session.device(),
                    project,
                    after,
                    agent?,
                    edit?,
                    terminal?,
                    notes?,
                    384 * 1024,
                ))
            })
            .map_err(storage_error)?;
        rows.into_iter()
            .map(|(id, sequence, bytes)| {
                Ok(Update {
                    id,
                    sequence,
                    progress: serde_json::from_slice(&bytes).map_err(|_| Problem::Storage)?,
                })
            })
            .collect()
    }

    pub fn expire_results(&self, before: u64) -> Result<()> {
        self.connection.with_savepoint("expire_results", || {
            // Keep the command proof outside the restore set, even after its output expires.
            let rows = self.connection.select_bound::<_, (Uuid, Vec<u8>)>(
                "SELECT id,progress FROM commands WHERE active=0 AND updated>0 AND updated<? LIMIT 32"
            )?(before)?;
            for (id, bytes) in rows {
                let previous: Progress = serde_json::from_slice(&bytes)?;
                let phase = if previous.phase == Phase::Unknown {
                    Phase::Unknown
                } else {
                    Phase::Expired
                };
                let expired = Progress::new(phase, "");
                let mut expire = self.connection.exec_bound(
                    "UPDATE commands SET progress=?, sequence=?, updated=0
                     WHERE id=? AND active=0",
                )?;
                expire((serde_json::to_vec(&expired)?, self.next_sequence()?, id))?;
            }
            Ok(())
        })
    }

    pub(super) fn latest_sequence(&self) -> Result<u64, Problem> {
        self.connection
            .select_row::<u64>("SELECT sequence FROM server")
            .and_then(|mut read| read())
            .map_err(storage_error)?
            .ok_or(Problem::Storage)
    }
}
