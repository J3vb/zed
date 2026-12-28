use super::*;

fn waiting(client: &Client) -> Result<Uuid> {
    let ClientEvent::Waiting { id, .. } = wait_for(|| Ok(client.poll()))? else {
        bail!("Access must wait for the laptop")
    };
    Ok(id)
}

#[test]
fn simultaneous_desktops_with_the_same_name_are_independent() -> Result<()> {
    let directory = tempdir()?;
    let journal = Journal::open(directory.path())?;
    let laptop = Identity::generate()?;
    let first = Identity::generate()?;
    let second = Identity::generate()?;
    let password = Zeroizing::new(Uuid::new_v4().to_string());
    let listener = Listener::bind(
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
        &laptop,
        &Password::new(&password)?,
    )?;
    let address = listener.local_addr()?;
    let mut additional = project();
    additional.id = "additional".into();
    let mut server = Server::new(
        listener,
        "Laptop".into(),
        vec![project(), additional.clone()],
        Registry::open(directory.path(), Uuid::new_v4(), true)?,
    );
    let connect = |identity: &Identity| {
        Client::connect(
            address,
            laptop.pin(),
            identity.clone(),
            password.clone(),
            "Desktop".into(),
        )
    };
    let first_client = connect(&first)?;
    let second_client = connect(&second)?;
    wait_for(|| {
        assert!(server.poll(&journal)?.is_none());
        Ok((server.pending().count() == 2).then_some(()))
    })?;
    let first_id = waiting(&first_client)?;
    let second_id = waiting(&second_client)?;
    assert_ne!(first_id, second_id);
    for (id, identity) in [(first_id, &first), (second_id, &second)] {
        let pending = server
            .pending()
            .find(|request| request.id == id)
            .context("missing request")?;
        assert_eq!(pending.device.name, "Desktop");
        assert_eq!(pending.device.id, identity.device_id());
        assert_eq!(
            pending.device.label(),
            format!("Desktop · {:.12}", identity.device_id())
        );
    }

    server.configure(second_id, "local", None)?;
    server.allow(second_id, true, &journal)?;
    assert!(matches!(
        wait_for(|| Ok(second_client.poll()))?,
        ClientEvent::Connected { projects, .. } if projects == [additional.clone()]
    ));
    assert!(first_client.poll().is_none());
    assert!(!server.connected(&first.device_id()));
    server.deny(first_id, &journal)?;
    assert!(matches!(
        wait_for(|| Ok(first_client.poll()))?,
        ClientEvent::Closed(_)
    ));
    assert!(server.allow(first_id, true, &journal).is_err());

    let fresh = connect(&first)?;
    wait_for(|| {
        assert!(server.poll(&journal)?.is_none());
        Ok(server.pending().next().map(|request| request.id))
    })?;
    let fresh_id = waiting(&fresh)?;
    assert_ne!(first_id, fresh_id);
    server.configure(fresh_id, &additional.id, None)?;
    server.allow(fresh_id, true, &journal)?;
    assert!(matches!(
        wait_for(|| Ok(fresh.poll()))?,
        ClientEvent::Connected { projects, .. } if projects == [project()]
    ));
    assert!(server.connected(&first.device_id()));
    assert!(server.connected(&second.device_id()));
    second_client.send(Request::Submit(command()))?;
    assert!(matches!(
        wait_for(|| {
            assert!(server.poll(&journal)?.is_none());
            Ok(second_client.poll())
        })?,
        ClientEvent::Received(_, Response::Error(Problem::Denied))
    ));

    let chosen = server
        .registry()
        .devices()?
        .into_iter()
        .find(|device| device.id == first.device_id())
        .context("missing first desktop")?;
    server.block(&chosen, &journal)?;
    assert!(!server.connected(&first.device_id()));
    assert!(server.connected(&second.device_id()));
    second_client.send(Request::Projects)?;
    assert!(matches!(
        wait_for(|| {
            assert!(server.poll(&journal)?.is_none());
            Ok(second_client.poll())
        })?,
        ClientEvent::Received(_, Response::Projects(projects)) if projects == [additional.clone()]
    ));
    let blocked = connect(&first)?;
    wait_for(|| {
        assert!(server.poll(&journal)?.is_none());
        assert_eq!(server.pending().count(), 0);
        match blocked.poll() {
            Some(ClientEvent::Closed(_)) => Ok(Some(())),
            Some(ClientEvent::Waiting { .. }) | None => Ok(None),
            _ => bail!("A blocked desktop received project data"),
        }
    })?;
    assert!(server.connected(&second.device_id()));
    let device = first.device_id().chars().take(12).collect::<String>();
    assert!(
        journal
            .page(
                &LogFilter {
                    device: Some(device.clone()),
                    ..LogFilter::default()
                },
                None
            )?
            .entries
            .iter()
            .any(|entry| entry.event == Event::Blocked && entry.device == device)
    );
    Ok(())
}
