use std::{fs, path::Path};

use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use sqlez::connection::Connection;
use uuid::Uuid;

use crate::timestamp;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Event {
    Started,
    Stopped,
    Requested,
    Granted,
    Revoked,
    Denied,
    Blocked,
    Unblocked,
    Forgotten,
    Disconnected,
    Connected,
    Authentication,
    Protocol,
    Agent,
    Project,
    Notes,
    Model,
    Storage,
    Backup,
    Power,
    Wake,
    Network,
}

impl Event {
    pub fn detail(self) -> (&'static str, &'static str, bool) {
        match self {
            Self::Started => (
                "Server started",
                "Check the selected projects before allowing a device.",
                false,
            ),
            Self::Stopped => (
                "Server stopped",
                "Start sharing on the laptop to reconnect.",
                false,
            ),
            Self::Requested => (
                "Access requested",
                "Compare the device ID on both screens.",
                false,
            ),
            Self::Granted => (
                "Access granted",
                "Access lasts for this connection only.",
                false,
            ),
            Self::Revoked => (
                "Session ended on the laptop",
                "Existing work stays on the laptop. Connecting again requires fresh approval.",
                false,
            ),
            Self::Denied => (
                "Access denied",
                "Submit a new request and approve it on the laptop.",
                false,
            ),
            Self::Blocked => (
                "Device blocked",
                "Review the block list on the laptop.",
                false,
            ),
            Self::Unblocked => ("Device unblocked", "A new approval is required.", false),
            Self::Forgotten => (
                "Device forgotten",
                "Pair the device again for future access.",
                false,
            ),
            Self::Disconnected => (
                "Disconnected",
                "Reconnect and check the last confirmed command.",
                false,
            ),
            Self::Connected => ("Connected", "The laptop owns running tasks.", false),
            Self::Authentication => (
                "Authentication failed",
                "Verify the laptop fingerprint and server password.",
                true,
            ),
            Self::Protocol => (
                "Incompatible versions",
                "Install a compatible personal build on both computers.",
                true,
            ),
            Self::Agent => (
                "Agent task failed",
                "Review the thread on the laptop.",
                true,
            ),
            Self::Project => (
                "Project unavailable",
                "Check the shared folder and project permissions.",
                true,
            ),
            Self::Notes => (
                "Second Brain unavailable",
                "Check the notebook on the laptop.",
                true,
            ),
            Self::Model => (
                "Local model unavailable",
                "Check Local Agents and localhost access.",
                true,
            ),
            Self::Storage => (
                "Storage unavailable",
                "Check free space and permissions before retrying.",
                true,
            ),
            Self::Backup => (
                "Backup failed",
                "Check the destination, free space and recovery code.",
                true,
            ),
            Self::Power => (
                "Power check failed",
                "Review Windows power and session settings.",
                true,
            ),
            Self::Wake => (
                "Laptop resumed",
                "Check active work and submit a fresh connection request.",
                false,
            ),
            Self::Network => (
                "Network unavailable",
                "Check the selected private network on both devices.",
                true,
            ),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct LogEntry {
    pub time: u64,
    pub device: String,
    pub connection: Option<Uuid>,
    pub event: Event,
    pub count: u64,
}

#[derive(Clone, Default)]
pub struct LogFilter {
    pub since: u64,
    pub device: Option<String>,
    pub errors_only: bool,
}

#[derive(Default)]
pub struct LogPage {
    pub entries: Vec<LogEntry>,
    pub older: Option<u64>,
}

const PAGE_SIZE: usize = 100;

impl LogFilter {
    fn page(&self, connection: &Connection, before: Option<u64>) -> Result<LogPage> {
        let device = if self.device.is_some() {
            "device = ?3"
        } else {
            "?3 IS NULL"
        };
        let severity = if self.errors_only {
            "AND is_error=1"
        } else {
            ""
        };
        let query = format!(
            "SELECT rowid,time,device,connection,event,count FROM log
             WHERE rowid < ?1 AND time>=?2 AND {device} {severity}
             ORDER BY rowid DESC LIMIT ?4"
        );
        let mut select =
            connection.select_bound::<_, (u64, u64, String, Option<Uuid>, String, u64)>(&query)?;
        let mut rows = select((
            before.unwrap_or(i64::MAX as u64),
            self.since,
            self.device.as_deref(),
            PAGE_SIZE + 1,
        ))?;
        let older = if rows.len() > PAGE_SIZE {
            rows.truncate(PAGE_SIZE);
            rows.last().map(|row| row.0)
        } else {
            None
        };
        let mut entries = Vec::with_capacity(rows.len());
        for (_, time, device, connection, kind, count) in rows {
            ensure!(
                device.len() <= 12 && device.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "Invalid device ID in the connection log"
            );
            entries.push(LogEntry {
                time,
                device,
                connection,
                event: serde_json::from_str(&kind)?,
                count,
            });
        }
        Ok(LogPage { entries, older })
    }

    pub fn export(
        &self,
        directory: &Path,
        writer: impl std::io::Write,
    ) -> Result<(usize, Vec<LogEntry>)> {
        use serde::ser::{SerializeSeq as _, Serializer as _};
        let path = directory.join("connections.sqlite");
        let connection =
            Connection::open_read_only(path.to_str().context("Invalid journal path")?)?;
        // A single SQLite snapshot keeps the sample and exported rows identical while new events arrive.
        connection.with_savepoint("export_log", || {
            let mut serializer = serde_json::Serializer::pretty(writer);
            let mut sequence = serializer.serialize_seq(None)?;
            let mut sample = Vec::new();
            let mut count = 0;
            let mut before = None;
            loop {
                let page = self.page(&connection, before)?;
                for entry in page.entries {
                    sequence.serialize_element(&entry)?;
                    if sample.len() < 5 {
                        sample.push(entry);
                    }
                    count += 1;
                }
                before = page.older;
                if before.is_none() {
                    break;
                }
            }
            sequence.end()?;
            Ok((count, sample))
        })
    }
}

pub struct Journal {
    connection: Connection,
    pub days: u32,
    pub max_bytes: u64,
}

impl Journal {
    pub fn open(directory: &Path) -> Result<Self> {
        fs::create_dir_all(directory)?;
        let path = directory.join("connections.sqlite");
        let connection = Connection::try_open_file(path.to_str().context("Invalid journal path")?)?;
        connection.exec("PRAGMA journal_mode=WAL")?()?;
        connection.with_savepoint("journal_schema", || {
            connection.exec(
                "CREATE TABLE IF NOT EXISTS log (
                time INTEGER NOT NULL, device TEXT NOT NULL, connection BLOB, event TEXT NOT NULL,
                count INTEGER NOT NULL, is_error INTEGER NOT NULL DEFAULT 0
            ) STRICT",
            )?()?;
            if connection.select_row::<u32>(
                "SELECT COUNT(*) FROM pragma_table_info('log') WHERE name='is_error'",
            )?()?
                == Some(0)
            {
                connection
                    .exec("ALTER TABLE log ADD COLUMN is_error INTEGER NOT NULL DEFAULT 0")?(
                )?;
                for kind in connection.select::<String>("SELECT DISTINCT event FROM log")?()? {
                    if serde_json::from_str::<Event>(&kind)?.detail().2 {
                        connection.exec_bound("UPDATE log SET is_error=1 WHERE event=?")?(kind)?;
                    }
                }
            }
            connection.exec("CREATE INDEX IF NOT EXISTS by_time ON log(time)")?()?;
            connection.exec("CREATE INDEX IF NOT EXISTS by_device ON log(device)")?()?;
            connection.exec("CREATE INDEX IF NOT EXISTS by_severity ON log(is_error)")?()?;
            Ok(())
        })?;
        Ok(Self {
            connection,
            days: 14,
            max_bytes: 50 * 1024 * 1024,
        })
    }

    pub fn record(
        &self,
        event: Event,
        device: Option<&str>,
        connection: Option<Uuid>,
    ) -> Result<()> {
        let device = device.unwrap_or_default();
        ensure!(
            device.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Invalid device ID"
        );
        let device = device.get(..12).unwrap_or(device).to_ascii_lowercase();
        let is_error = event.detail().2;
        let event = serde_json::to_string(&event)?;
        let time = timestamp();
        self.connection.with_savepoint("record", || {
            self.connection.exec_bound(
                "UPDATE log SET time=?,count=count+1 WHERE rowid=(SELECT max(rowid) FROM log)
                 AND device=? AND connection IS ? AND event=? AND time>=?",
            )?((
                time,
                device.as_str(),
                connection,
                event.as_str(),
                time.saturating_sub(60),
            ))?;
            if self.connection.select_row::<u32>("SELECT changes()")?()? == Some(0) {
                let mut insert = self.connection.exec_bound(
                    "INSERT INTO log(time,device,connection,event,count,is_error) VALUES (?,?,?,?,1,?)",
                )?;
                insert((time, device, connection, event, is_error))?;
            }
            self.prune(time)
        })
    }

    fn prune(&self, now: u64) -> Result<()> {
        // The fixed vocabulary and truncated device fingerprint bound each row, including SQLite overhead.
        self.connection
            .exec_bound("DELETE FROM log WHERE rowid <= (SELECT max(rowid) FROM log) - ?")?(
            self.max_bytes / 256,
        )?;
        self.connection
            .exec_bound("DELETE FROM log WHERE time < ?")?(
            now.saturating_sub(u64::from(self.days) * 86400),
        )
    }

    pub fn page(&self, filter: &LogFilter, before: Option<u64>) -> Result<LogPage> {
        self.prune(timestamp())?;
        filter.page(&self.connection, before)
    }

    pub fn clear(&self) -> Result<()> {
        self.connection.exec("DELETE FROM log")?()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_pages_and_export_apply_filters_before_the_limit() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let journal = Journal::open(directory.path())?;
        let device = "abcdef012345";
        let mut expected = Vec::new();
        for index in 0..(2 * PAGE_SIZE + 3) {
            let id = Uuid::new_v4();
            expected.push(id);
            journal.record(Event::Model, Some("ABCDEF012345"), Some(id))?;
            if index % 2 == 0 {
                journal.record(Event::Agent, Some("abcdef012346"), Some(id))?;
                journal.record(Event::Connected, Some(device), Some(id))?;
            }
        }
        let filter = LogFilter {
            device: Some(device.into()),
            errors_only: true,
            ..LogFilter::default()
        };
        let first = journal.page(&filter, None)?;
        assert_eq!(first.entries.len(), PAGE_SIZE);
        let mut exported = Vec::new();
        let (count, sample) = filter.export(directory.path(), &mut exported)?;
        assert_eq!(count, expected.len());
        expected.reverse();
        assert_eq!(
            sample.first().and_then(|row| row.connection),
            expected.first().copied()
        );
        let serialized: Vec<serde_json::Value> = serde_json::from_slice(&exported)?;
        assert_eq!(serialized.len(), expected.len());
        journal.record(Event::Network, Some(device), Some(Uuid::new_v4()))?;
        let second = journal.page(&filter, first.older)?;
        assert_eq!(second.entries.len(), PAGE_SIZE);
        let last = journal.page(&filter, second.older)?;
        assert_eq!(last.entries.len(), 3);
        assert!(last.older.is_none());
        for ((entry, id), json) in first
            .entries
            .iter()
            .chain(&second.entries)
            .chain(&last.entries)
            .zip(expected)
            .zip(serialized)
        {
            assert_eq!(entry.connection, Some(id));
            assert_eq!(entry.event, Event::Model);
            assert_eq!(json, serde_json::to_value(entry)?);
        }
        let future = LogFilter {
            since: timestamp() + 3600,
            ..filter
        };
        assert!(journal.page(&future, None)?.entries.is_empty());
        Ok(())
    }

    #[test]
    fn earlier_logs_keep_their_severity_and_only_export_short_ids() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("connections.sqlite");
        let connection = Connection::try_open_file(path.to_str().context("log path")?)?;
        connection.exec("CREATE TABLE log(time INTEGER, device TEXT, connection BLOB, event TEXT, count INTEGER)")?()?;
        for event in [Event::Model, Event::Connected] {
            connection.exec_bound("INSERT INTO log VALUES (?,'',NULL,?,1)")?((
                timestamp(),
                serde_json::to_string(&event)?,
            ))?;
        }
        drop(connection);
        let journal = Journal::open(directory.path())?;
        let filter = LogFilter {
            errors_only: true,
            ..LogFilter::default()
        };
        let page = journal.page(&filter, None)?;
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries.first().context("error")?.event, Event::Model);
        journal
            .connection
            .exec("UPDATE log SET device='not-a-device'")?()?;
        let mut output = Vec::new();
        assert!(filter.export(directory.path(), &mut output).is_err());
        assert!(!String::from_utf8_lossy(&output).contains("not-a-device"));
        Ok(())
    }
}
