use super::Registry;
use crate::{Problem, Rights, SharedProject, timestamp};
use anyhow::{Context as _, Result, ensure};
use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub last_seen: u64,
    pub blocked: Option<u64>,
    pub refused: Option<u64>,
}

impl Device {
    pub fn label(&self) -> String {
        format!(
            "{} · {}",
            self.name,
            self.id.chars().take(12).collect::<String>()
        )
    }
}

#[derive(Clone)]
pub struct Pending {
    pub device: Device,
    pub address: IpAddr,
    pub id: Uuid,
    pub known: bool,
    pub grants: BTreeMap<String, Rights>,
    expires: Instant,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    device: String,
    connection: Uuid,
    grants: Arc<[SharedProject]>,
}

impl Session {
    pub fn device(&self) -> &str {
        &self.device
    }
    pub fn id(&self) -> Uuid {
        self.connection
    }
}

pub struct Gate {
    pending: HashMap<String, Pending>,
    sessions: HashMap<String, Session>,
    projects: Vec<SharedProject>,
}

impl Gate {
    pub fn new(projects: Vec<SharedProject>) -> Self {
        Self {
            pending: HashMap::new(),
            sessions: HashMap::new(),
            projects,
        }
    }

    pub fn pending(&self) -> impl Iterator<Item = &Pending> {
        self.pending.values()
    }

    pub fn connected(&self, device: &str) -> bool {
        self.connection_id(device).is_some()
    }

    pub fn connection_id(&self, device: &str) -> Option<Uuid> {
        self.sessions.get(device).map(Session::id)
    }

    pub fn connection_count(&self) -> usize {
        self.sessions.len()
    }

    pub fn request(
        &mut self,
        store: &Registry,
        id: Uuid,
        key: String,
        name: &str,
        address: IpAddr,
        now: Instant,
    ) -> Result<()> {
        ensure!(
            !key.is_empty() && key.len() <= 128 && key.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Invalid device ID"
        );
        let known = store.device(&key)?;
        if known
            .as_ref()
            .is_some_and(|device| device.blocked.is_some())
        {
            store
                .connection
                .exec_bound("UPDATE devices SET refused = ? WHERE id = ?")?((
                timestamp(),
                key,
            ))?;
            anyhow::bail!("Blocked device");
        }
        self.expire(now);
        ensure!(
            self.pending.len() < 16 || self.pending.contains_key(&key),
            "Too many pending requests"
        );
        let name: String = name
            .chars()
            .filter(|character| character.is_alphanumeric() || " ._-".contains(*character))
            .take(63)
            .collect();
        let name = match name.trim() {
            "" => "Unknown device".to_owned(),
            name => name.to_owned(),
        };
        let device = Device {
            id: key.clone(),
            name,
            last_seen: timestamp(),
            blocked: None,
            refused: None,
        };
        self.pending.insert(
            key,
            Pending {
                id,
                device,
                address,
                known: known.is_some(),
                grants: self
                    .projects
                    .iter()
                    .map(|project| (project.id.clone(), project.rights))
                    .collect(),
                expires: now + Duration::from_secs(60),
            },
        );
        Ok(())
    }

    pub fn shared(&self) -> &[SharedProject] {
        &self.projects
    }

    pub fn configure(
        &mut self,
        request: Uuid,
        project_id: &str,
        rights: Option<Rights>,
    ) -> Result<()> {
        let project = self
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .context("Project is not shared")?;
        let pending = self
            .pending
            .values_mut()
            .find(|pending| pending.id == request)
            .context("Connection request expired")?;
        if let Some(rights) = rights {
            ensure!(
                project.rights.contains(rights),
                "The selected rights exceed the project permissions"
            );
            pending.grants.insert(project.id.clone(), rights);
        } else {
            pending.grants.remove(project_id);
        }
        Ok(())
    }

    pub fn expire(&mut self, now: Instant) {
        self.pending.retain(|_, pending| now < pending.expires);
    }

    pub fn allow(
        &mut self,
        store: &Registry,
        id: Uuid,
        now: Instant,
        unlocked: bool,
    ) -> Result<Session> {
        self.expire(now);
        let key = self
            .pending
            .values()
            .find(|pending| pending.id == id)
            .context("Request expired")?
            .device
            .id
            .clone();
        let grants = self
            .pending
            .get(&key)
            .context("Request expired")?
            .grants
            .iter()
            .map(|(id, rights)| {
                let mut project = self
                    .projects
                    .iter()
                    .find(|project| project.id == *id)
                    .context("Project is no longer shared")?
                    .clone();
                ensure!(
                    project.rights.contains(*rights),
                    "Recheck the project permissions"
                );
                project.rights = *rights;
                Ok::<_, anyhow::Error>(project)
            })
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            !grants.is_empty(),
            "Choose at least one project for this session."
        );
        let request = self.pending.remove(&key).context("Request expired")?;
        ensure!(unlocked, "Unlock this computer before granting access");
        ensure!(
            !store
                .device(&key)?
                .is_some_and(|device| device.blocked.is_some()),
            "Blocked device"
        );
        store.connection.exec_bound(
            "INSERT INTO devices(id,name,last_seen) VALUES (?,?,?)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name, last_seen=excluded.last_seen",
        )?((&*key, request.device.name, timestamp()))?;
        let session = Session {
            device: key.clone(),
            connection: id,
            grants: grants.into(),
        };
        self.sessions.insert(key, session.clone());
        Ok(session)
    }

    pub fn disconnect(&mut self, id: Uuid) {
        self.pending.retain(|_, request| request.id != id);
        self.sessions.retain(|_, session| session.connection != id);
    }

    pub fn revoke_all(&mut self) {
        self.pending.clear();
        self.sessions.clear();
    }

    pub fn block(&mut self, store: &Registry, device: &Device) -> Result<()> {
        self.pending.remove(&device.id);
        self.sessions.remove(&device.id);
        store.connection.exec_bound(
            "INSERT INTO devices(id,name,last_seen,blocked) VALUES (?,?,?,?)
             ON CONFLICT(id) DO UPDATE SET blocked=excluded.blocked",
        )?((
            device.id.as_str(),
            device.name.as_str(),
            device.last_seen,
            timestamp(),
        ))
    }

    pub fn forget(&mut self, store: &Registry, key: &str) -> Result<()> {
        self.pending.remove(key);
        self.sessions.remove(key);
        store
            .connection
            .exec_bound("DELETE FROM devices WHERE id = ? AND blocked IS NULL")?(key)
    }

    pub fn unblock(&mut self, store: &Registry, key: &str) -> Result<()> {
        store
            .connection
            .exec_bound("DELETE FROM devices WHERE id = ? AND blocked IS NOT NULL")?(key)
    }

    pub fn valid(&self, session: &Session) -> bool {
        self.sessions.get(session.device()) == Some(session)
    }

    pub(crate) fn can_coordinate(&self, session: &Session, project: &str) -> bool {
        // A conversation may contain output from any tool enabled for this share.
        self.rights(session, project).is_ok_and(|rights| {
            rights.agent
                && self
                    .projects
                    .iter()
                    .any(|entry| entry.id == project && rights.contains(entry.rights))
        })
    }

    pub fn projects(&self, session: &Session) -> Result<&[SharedProject], Problem> {
        self.sessions
            .get(session.device())
            .filter(|active| *active == session)
            .map(|active| active.grants.as_ref())
            .ok_or(Problem::Denied)
    }

    pub fn rights(&self, session: &Session, project: &str) -> Result<Rights, Problem> {
        self.projects(session)?
            .iter()
            .find(|entry| entry.id == project)
            .map(|entry| entry.rights)
            .ok_or(Problem::Denied)
    }
}
