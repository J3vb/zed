use std::{
    net::{Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail};
use personal_transport::{Identity, Listener, Password};
use tempfile::tempdir;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::*;

mod access;

#[test]
fn coordinator_requires_the_full_current_project_grant() -> Result<()> {
    let directory = tempdir()?;
    let registry = Registry::open(directory.path(), Uuid::new_v4(), true)?;
    let mut shared = project();
    shared.rights.edit = true;
    let mut gate = Gate::new(vec![shared]);
    let restricted = request(&mut gate, &registry, "ab")?;
    gate.configure(restricted, "local", Some(project().rights))?;
    let session = gate.allow(&registry, restricted, Instant::now(), true)?;
    assert!(!gate.can_coordinate(&session, "local"));
    let mut request = command();
    request.action = Action::Coordinate(coordinator::Operation::Start {
        text: "Test".into(),
    });
    assert!(matches!(
        registry.admit(&gate, &session, &request),
        Err(Problem::Denied)
    ));
    let fresh = approve(&mut gate, &registry, "ab")?;
    assert!(gate.can_coordinate(&fresh, "local"));
    assert!(!gate.can_coordinate(&session, "local"));
    assert!(matches!(
        registry.admit(&gate, &fresh, &request)?,
        Admission::Start(_)
    ));
    Ok(())
}

pub(crate) fn project() -> SharedProject {
    SharedProject {
        id: "local".into(),
        name: "Isolated".into(),
        rights: Rights {
            agent: true,
            ..Rights::default()
        },
    }
}

pub(crate) fn command() -> Command {
    Command {
        id: Uuid::new_v4(),
        project: project().id,
        action: Action::Prompt {
            thread: None,
            text: "one".into(),
        },
    }
}

fn request(gate: &mut Gate, store: &Registry, key: &str) -> Result<Uuid> {
    let id = Uuid::new_v4();
    gate.request(
        store,
        id,
        key.to_owned(),
        "desktop",
        Ipv4Addr::LOCALHOST.into(),
        Instant::now(),
    )?;
    Ok(id)
}

pub(crate) fn approve(gate: &mut Gate, store: &Registry, key: &str) -> Result<Session> {
    let id = request(gate, store, key)?;
    gate.allow(store, id, Instant::now(), true)
}

#[test]
fn fresh_consent_is_bound_to_the_newest_connection_and_key() -> Result<()> {
    let directory = tempdir()?;
    let identity = Uuid::new_v4();
    let store = Registry::open(directory.path(), identity, true)?;
    let mut gate = Gate::new(vec![project()]);
    let first = request(&mut gate, &store, "ab")?;
    let current = request(&mut gate, &store, "ab")?;
    let other = request(&mut gate, &store, "cd")?;
    assert_eq!(gate.pending().count(), 2);
    assert!(gate.allow(&store, first, Instant::now(), true).is_err());
    let session = gate.allow(&store, current, Instant::now(), true)?;
    assert!(!gate.connected("cd"));
    assert!(gate.allow(&store, current, Instant::now(), true).is_err());
    assert!(gate.allow(&store, other, Instant::now(), false).is_err());
    assert!(gate.allow(&store, other, Instant::now(), true).is_err());
    let other = approve(&mut gate, &store, "cd")?;
    let old = request(&mut gate, &store, "ef")?;
    assert!(
        gate.allow(&store, old, Instant::now() + Duration::from_secs(61), true)
            .is_err()
    );
    let device = store
        .devices()?
        .into_iter()
        .find(|d| d.id == "ab")
        .context("missing device")?;
    gate.block(&store, &device)?;
    assert!(!gate.valid(&session));
    assert!(gate.valid(&other));
    gate.forget(&store, "ab")?;
    drop(store);
    let store = Registry::open(directory.path(), identity, false)?;
    assert!(
        gate.request(
            &store,
            Uuid::new_v4(),
            "ab".into(),
            "renamed",
            Ipv4Addr::new(192, 168, 0, 9).into(),
            Instant::now()
        )
        .is_err()
    );
    assert!(
        store
            .devices()?
            .iter()
            .any(|d| d.id == "ab" && d.refused.is_some())
    );
    gate.unblock(&store, "ab")?;
    assert!(!gate.valid(&session));
    let fresh = approve(&mut gate, &store, "ab")?;
    assert_ne!(fresh, session);
    gate.revoke_all();
    assert!(!gate.valid(&fresh) && !gate.valid(&other));
    Ok(())
}

#[test]
fn two_approved_devices_only_see_their_own_session_grants() -> Result<()> {
    let directory = tempdir()?;
    let store = Registry::open(directory.path(), Uuid::new_v4(), true)?;
    let mut second = project();
    second.id = "other".into();
    let mut gate = Gate::new(vec![project(), second]);
    let first = request(&mut gate, &store, "a")?;
    let second = request(&mut gate, &store, "b")?;
    gate.configure(first, "other", None)?;
    gate.configure(first, "local", Some(Rights::default()))?;
    gate.configure(second, "local", None)?;
    assert!(
        gate.configure(
            second,
            "other",
            Some(Rights {
                terminal: true,
                ..Rights::default()
            })
        )
        .is_err()
    );
    assert!(
        gate.configure(first, "not-shared", Some(Rights::default()))
            .is_err()
    );
    let first_session = gate.allow(&store, first, Instant::now(), true)?;
    let second_session = gate.allow(&store, second, Instant::now(), true)?;
    assert_eq!(gate.projects(&first_session)?.len(), 1);
    assert_eq!(gate.projects(&second_session)?.len(), 1);
    assert_eq!(gate.rights(&first_session, "local")?, Rights::default());
    assert_eq!(gate.rights(&first_session, "other"), Err(Problem::Denied));
    assert_eq!(gate.rights(&second_session, "local"), Err(Problem::Denied));
    assert!(gate.rights(&second_session, "other")?.agent);
    assert!(matches!(
        store.admit(&gate, &first_session, &command()),
        Err(Problem::Denied)
    ));
    assert!(
        gate.configure(first, "local", Some(project().rights))
            .is_err()
    );
    let empty = request(&mut gate, &store, "c")?;
    gate.configure(empty, "local", None)?;
    gate.configure(empty, "other", None)?;
    assert!(gate.allow(&store, empty, Instant::now(), true).is_err());
    Ok(())
}

#[test]
fn ledger_survives_lost_ack_crash_and_expiry() -> Result<()> {
    let directory = tempdir()?;
    let identity = Uuid::new_v4();
    let store = Registry::open(directory.path(), identity, true)?;
    assert!(Registry::open(directory.path(), identity, true).is_err());
    let mut gate = Gate::new(vec![project()]);
    let session = approve(&mut gate, &store, "a")?;
    let mut action = command();
    let queued = command();
    for message in [&action, &queued] {
        assert!(matches!(
            store.admit(&gate, &session, message)?,
            Admission::Start(_)
        ));
    }
    store.publish(action.id, Progress::new(Phase::Running, "confirmed"))?;
    std::fs::write(directory.path().join("effect"), "once")?;
    gate.disconnect(session.id());
    assert!(matches!(
        store.admit(&gate, &session, &action),
        Err(Problem::Denied)
    ));
    drop(store);
    let store = Registry::open(directory.path(), identity, false)?;
    let session = approve(&mut gate, &store, "a")?;
    let Admission::Existing(result) = store.admit(&gate, &session, &action)? else {
        bail!("Executed twice")
    };
    assert_eq!(result.progress.phase, Phase::Unknown);
    assert_eq!(result.progress.text, "confirmed");
    assert_eq!(
        store
            .status(&gate, &session, "local", queued.id)?
            .context("missing")?
            .progress
            .phase,
        Phase::Interrupted
    );
    let other = approve(&mut gate, &store, "b")?;
    assert!(matches!(
        store.admit(&gate, &other, &action),
        Err(Problem::IdConflict)
    ));
    assert!(store.status(&gate, &other, "local", action.id)?.is_none());
    store.expire_results(timestamp() + 1)?;
    let Admission::Existing(result) = store.admit(&gate, &session, &action)? else {
        bail!("Expired result was re-run")
    };
    assert_eq!(result.progress.phase, Phase::Unknown);
    assert!(result.progress.text.is_empty());
    assert_eq!(
        store
            .status(&gate, &session, "local", queued.id)?
            .context("missing expired proof")?
            .progress
            .phase,
        Phase::Expired
    );
    action.action = Action::Prompt {
        thread: None,
        text: "different".into(),
    };
    assert!(matches!(
        store.admit(&gate, &session, &action),
        Err(Problem::IdConflict)
    ));
    action.action = Action::Terminal {
        command: "example".into(),
    };
    assert!(matches!(
        store.admit(&gate, &session, &action),
        Err(Problem::Denied)
    ));
    action.project = "not-shared".into();
    assert!(matches!(
        store.status(&gate, &session, &action.project, action.id),
        Err(Problem::Denied)
    ));
    drop(store);
    assert!(Registry::open(directory.path(), Uuid::new_v4(), false).is_err());
    assert!(Registry::open(&directory.path().join("missing"), identity, false).is_err());
    Ok(())
}

#[test]
fn log_export_is_bounded_and_never_takes_freeform_content() -> Result<()> {
    let directory = tempdir()?;
    let mut journal = Journal::open(directory.path())?;
    let id = Uuid::new_v4();
    journal.record(Event::Started, None, None)?;
    for _ in 0..3 {
        journal.record(Event::Model, Some("abcdef0123456789"), Some(id))?;
    }
    assert!(journal.record(Event::Model, Some("<token>"), None).is_err());
    let entries = journal
        .page(
            &LogFilter {
                device: Some("abcdef012345".into()),
                errors_only: true,
                ..LogFilter::default()
            },
            None,
        )?
        .entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries.first().context("missing")?.count, 3);
    let preview = serde_json::to_string(&entries)?;
    assert_eq!(entries.first().context("missing")?.device, "abcdef012345");
    assert!(!preview.contains("abcdef0123456789") && !preview.contains("<token>"));
    journal.max_bytes = 256;
    journal.record(Event::Stopped, None, None)?;
    assert_eq!(journal.page(&LogFilter::default(), None)?.entries.len(), 1);
    journal.clear()?;
    assert!(
        journal
            .page(&LogFilter::default(), None)?
            .entries
            .is_empty()
    );
    Ok(())
}

fn wait_for<T>(mut poll: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some(value) = poll()? {
            return Ok(value);
        }
        thread::sleep(Duration::from_millis(5));
    }
    bail!("Timed out waiting for a test network event")
}

fn disconnected_desktop(duration: Duration) -> Result<()> {
    let directory = tempdir()?;
    let journal = Journal::open(directory.path())?;
    let host = Identity::generate()?;
    let desktop = Identity::generate()?;
    let password = Zeroizing::new(Uuid::new_v4().to_string());
    let listener = Listener::bind(
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
        &host,
        &Password::new(&password)?,
    )?;
    let address = listener.local_addr()?;
    let mut server = Server::new(
        listener,
        "Laptop".into(),
        vec![project()],
        Registry::open(directory.path(), Uuid::new_v4(), true)?,
    );
    let connect = |server: &mut Server| -> Result<Client> {
        let client = Client::connect(
            address,
            host.pin(),
            desktop.clone(),
            password.clone(),
            "Desktop".into(),
        )?;
        let id = wait_for(|| {
            assert!(server.poll(&journal)?.is_none());
            Ok(server.pending().next().map(|pending| pending.id))
        })?;
        let waiting = wait_for(|| Ok(client.poll()))?;
        assert!(matches!(waiting, ClientEvent::Waiting { id: candidate,.. } if candidate==id));
        assert!(client.poll().is_none());
        server.allow(id, true, &journal)?;
        assert!(
            matches!(wait_for(|| Ok(client.poll()))?,ClientEvent::Connected { projects,.. } if projects==[project()])
        );
        Ok(client)
    };
    let client = connect(&mut server)?;
    let action = command();
    client.send(Request::Submit(action.clone()))?;
    let work = wait_for(|| server.poll(&journal))?;
    let Work::Submit { command, .. } = work else {
        bail!("Not submitted")
    };
    assert_eq!(action.id, command.id);
    let mut progress = Progress::new(Phase::Running, "start");
    progress.thread = Some("same-thread".into());
    let initial = server.registry().publish(action.id, progress.clone())?;
    let output = directory.path().join("process.txt");
    let mut child = smol::process::Command::new(std::env::current_exe()?)
        .args(["--exact", "tests::isolated_process", "--nocapture"])
        .env("ZED_PERSONAL_TEST_OUTPUT", &output)
        .env("ZED_PERSONAL_TEST_DELAY", duration.as_millis().to_string())
        .spawn()?;
    drop(client);
    wait_for(|| {
        assert!(server.poll(&journal)?.is_none());
        Ok((!server.connected(&desktop.device_id())).then_some(()))
    })?;
    let start = Instant::now();
    while start.elapsed() < duration {
        assert!(server.poll(&journal)?.is_none());
        assert!(!server.connected(&desktop.device_id()));
        thread::sleep(Duration::from_millis(50));
    }
    assert!(smol::block_on(child.status())?.success());
    progress.text = std::fs::read_to_string(output)?;
    progress.phase = Phase::Complete;
    server.registry().publish(action.id, progress.clone())?;
    let client = connect(&mut server)?;
    for request in [
        Request::Status {
            project: project().id,
            id: action.id,
        },
        Request::Changes {
            project: project().id,
            after: initial.sequence,
        },
        Request::Submit(action.clone()),
    ] {
        client.send(request)?;
        let result = wait_for(|| {
            assert!(server.poll(&journal)?.is_none(), "Repeated a command");
            Ok(client.poll())
        })?;
        let update = match result {
            ClientEvent::Received(_, Response::Status(Some(update))) => update,
            ClientEvent::Received(_, Response::Changes { mut updates, .. }) => {
                updates.pop().context("missing changes")?
            }
            _ => bail!("Missing command status"),
        };
        assert_eq!(update.id, action.id);
        assert!(update.progress == progress);
    }
    let device = server
        .registry()
        .devices()?
        .pop()
        .context("missing device")?;
    server.block(&device, &journal)?;
    assert!(!server.connected(&device.id));
    Ok(())
}

#[test]
fn isolated_process() -> Result<()> {
    if let Some(path) = std::env::var_os("ZED_PERSONAL_TEST_OUTPUT") {
        let delay = std::env::var("ZED_PERSONAL_TEST_DELAY")?.parse::<u64>()?;
        let path = PathBuf::from(path);
        ensure_test_path(&path)?;
        thread::sleep(Duration::from_millis(delay));
        std::fs::write(path, "process finished while disconnected")?;
    }
    Ok(())
}

fn ensure_test_path(path: &std::path::Path) -> Result<()> {
    anyhow::ensure!(
        path.starts_with(std::env::temp_dir())
            && path.file_name().is_some_and(|name| name == "process.txt")
            && !path.exists(),
        "Invalid test destination"
    );
    Ok(())
}

#[test]
fn reconnect_reconciles_real_process_without_rerunning() -> Result<()> {
    disconnected_desktop(Duration::from_millis(200))
}

#[test]
#[ignore = "Runs for fifteen minutes in real time"]
fn fifteen_minutes_offline() -> Result<()> {
    disconnected_desktop(Duration::from_secs(15 * 60))
}
