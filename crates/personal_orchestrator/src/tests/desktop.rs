use std::{
    net::{Ipv4Addr, SocketAddrV4},
    thread,
    time::{Duration, Instant},
};

use anyhow::bail;
use personal_network::{
    Action as NetworkAction, Client, ClientEvent, Command, Journal, Phase, Registry, Request,
    Response, Server, Work,
};
use personal_transport::{Identity, Listener, Password};
use zeroize::Zeroizing;

use super::*;

fn wait_for<T>(mut poll: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some(value) = poll()? {
            return Ok(value);
        }
        thread::park_timeout(Duration::from_millis(5));
    }
    bail!("Timed out waiting for the loopback connection")
}

fn submission(server: &mut Server, journal: &Journal) -> Result<(Command, SharedProject)> {
    let Work::Submit {
        command,
        rights,
        origin,
    } = wait_for(|| server.poll(journal))?
    else {
        bail!("Expected submitted work");
    };
    ensure!(
        server.connection_id(origin.device()) == Some(origin.id()),
        "Outdated session"
    );
    let mut access = grant(&command.project);
    access.rights = rights;
    Ok((command, access))
}

#[test]
fn desktop_reconnects_to_a_child_question_without_replaying_the_project() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let mut settings = Settings::default();
    settings
        .models
        .insert(Kind::Coordinator, cloud("coordinator"));
    settings.models.insert(Kind::Research, cloud("research"));
    settings
        .permissions
        .insert(Action::UseCloud, Permission::Allow);
    engine.configure(settings)?;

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
        "Laptop".to_owned(),
        vec![grant(PROJECT)],
        Registry::open(directory.path(), Uuid::new_v4(), true)?,
    );
    let connect = |server: &mut Server| -> Result<Client> {
        let client = Client::connect(
            address,
            host.pin(),
            desktop.clone(),
            password.clone(),
            "Desktop".to_owned(),
        )?;
        let id = wait_for(|| {
            assert!(server.poll(&journal)?.is_none());
            Ok(server.pending().next().map(|pending| pending.id))
        })?;
        assert!(
            matches!(wait_for(|| Ok(client.poll()))?,ClientEvent::Waiting { id: pending, .. } if pending==id)
        );
        assert!(client.poll().is_none());
        server.allow(id, true, &journal)?;
        assert!(
            matches!(wait_for(|| Ok(client.poll()))?, ClientEvent::Connected { projects, .. } if projects==[grant(PROJECT)])
        );
        Ok(client)
    };
    let client = connect(&mut server)?;
    let root = Uuid::new_v4();
    let prompt = Command {
        id: root,
        project: PROJECT.to_owned(),
        action: NetworkAction::Prompt {
            thread: None,
            text: "Inspect the import".to_owned(),
        },
    };
    client.send(Request::Submit(prompt.clone()))?;
    let (command, access) = submission(&mut server, &journal)?;
    let chat = engine.submit_from_desktop(&access, &command)?;
    let coordinator = next(&mut engine)?;
    assert_eq!(coordinator.model(), Some(&engine.local));
    server
        .registry()
        .publish(root, engine.progress(&access, root)?)?;
    drop(client);
    wait_for(|| {
        assert!(server.poll(&journal)?.is_none());
        Ok((!server.connected(&desktop.device_id())).then_some(()))
    })?;

    respond(&mut engine, coordinator, plan(&[Kind::Research]))?;
    let child = next(&mut engine)?;
    assert!(child.task.local_only);
    assert_eq!(child.model(), Some(&engine.local));
    assert_ne!(child.task.chat, chat);
    assert!(
        engine
            .route(
                PROJECT,
                child.task.id,
                Routing {
                    model: Some(cloud("other")),
                    ..Default::default()
                }
            )
            .is_err()
    );
    respond(
        &mut engine,
        child,
        Reply::Ask {
            text: "Use the CSV import?".to_owned(),
        },
    )?;
    assert!(engine.claim()?.is_none());
    let progress = engine.progress(&access, root)?;
    assert_eq!(progress.phase, Phase::Waiting);
    server.registry().publish(root, progress)?;
    assert!(!server.connected(&desktop.device_id()));

    let client = connect(&mut server)?;
    client.send(Request::Submit(prompt))?;
    let result = wait_for(|| {
        assert!(server.poll(&journal)?.is_none(), "Replayed command");
        Ok(client.poll())
    })?;
    let ClientEvent::Received(_, Response::Status(Some(update))) = result else {
        bail!("Missing question");
    };
    assert_eq!(update.id, root);
    let question = update.progress.question.context("Child question")?;
    assert_eq!(question.title, "Use the CSV import?");
    let decision = Command {
        id: Uuid::new_v4(),
        project: PROJECT.to_owned(),
        action: NetworkAction::Decision {
            thread: update.progress.thread.context("Child thread")?,
            question: question.id,
            option: "answer:Yes".to_owned(),
        },
    };
    client.send(Request::Submit(decision))?;
    let (command, access) = submission(&mut server, &journal)?;
    engine.decide(&access, root, &command)?;
    assert!(engine.decide(&access, root, &command).is_err());
    server.registry().publish(
        command.id,
        personal_network::Progress::new(Phase::Complete, "Decision recorded"),
    )?;
    let resumed = next(&mut engine)?;
    assert!(resumed.history.iter().any(|(_, text)| text == "Yes"));
    respond(&mut engine, resumed, done("Checked the CSV file"))?;
    let summary = next(&mut engine)?;
    assert_eq!(summary.task.chat, chat);
    respond(&mut engine, summary, done("Import checked"))?;
    assert_eq!(engine.tasks(PROJECT, root)?.len(), 1);
    server
        .registry()
        .publish(root, engine.progress(&access, root)?)?;
    client.send(Request::Status {
        project: PROJECT.to_owned(),
        id: root,
    })?;
    let result = wait_for(|| {
        assert!(server.poll(&journal)?.is_none());
        match client.poll() {
            Some(ClientEvent::Received(Request::Status { .. }, Response::Status(Some(update)))) => {
                Ok(Some(update))
            }
            Some(ClientEvent::Closed(error)) => Err(error),
            _ => Ok(None),
        }
    })?;
    assert_eq!(result.progress.phase, Phase::Complete);
    assert_eq!(result.progress.text, "Import checked");
    Ok(())
}
