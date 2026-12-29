use super::*;
use crate::protocol::{CONDITIONAL_READS, FEATURES, SESSION_CONSENT};
use std::thread;

pub(super) const TEST_PASSWORD: &str = "<test-password>";
const TEST_NAME: &str = "PC-TEST";
const TIMEOUT: Duration = Duration::from_secs(5);

fn listener() -> Result<(Listener, Identity)> {
    let identity = Identity::generate()?;
    let password = Password::new(TEST_PASSWORD)?;
    Ok((
        Listener::bind(
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
            &identity,
            &Password::from_secret(&password.secret_bytes())?,
        )?,
        identity,
    ))
}

fn accept(listener: &Listener) -> Result<Incoming> {
    let started = Instant::now();
    loop {
        if let Some(incoming) = listener.try_accept()? {
            return Ok(incoming);
        }
        ensure!(
            started.elapsed() < TIMEOUT,
            "Timed out accepting test client"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn pair(
    listener: &Listener,
    server: &Identity,
    device: &Identity,
) -> Result<(Connection, Connection)> {
    let address = listener.local_addr()?;
    thread::scope(|scope| {
        let client =
            scope.spawn(|| connect(address, &server.pin(), device, TEST_PASSWORD, TEST_NAME));
        let host = accept(listener)?.authenticate()?;
        Ok((
            host,
            client
                .join()
                .map_err(|_| anyhow::anyhow!("Client panicked"))??,
        ))
    })
}

#[test]
fn pinned_tls_binds_identity_and_exchanges_frames() -> Result<()> {
    let (listener, server) = listener()?;
    let device = Identity::generate()?;
    let (mut host, mut client) = pair(&listener, &server, &device)?;
    assert_eq!(host.device_id(), device.device_id());
    assert_eq!(host.device_name(), TEST_NAME);
    assert_eq!(client.device_id(), server.device_id());
    assert_eq!(host.connection_id(), client.connection_id());
    assert_eq!(client.peer_addr(), listener.local_addr()?);
    assert_eq!(host.peer_addr().ip(), &Ipv4Addr::LOCALHOST);
    client.write_frame(b"request", TIMEOUT)?;
    assert_eq!(host.read_frame(TIMEOUT)?, b"request");
    host.write_frame(b"reply", TIMEOUT)?;
    assert_eq!(client.read_frame(TIMEOUT)?, b"reply");
    Ok(())
}

#[test]
fn restored_key_keeps_identity_but_reconnecting_gets_a_fresh_connection() -> Result<()> {
    let (listener, server) = listener()?;
    let first = Identity::generate()?;
    let second = Identity::generate()?;
    let restored = Identity::from_secret(&first.secret_bytes())?;
    let (host, client) = pair(&listener, &server, &first)?;
    let (other, _other_client) = pair(&listener, &server, &second)?;
    assert_eq!(host.device_name(), other.device_name());
    assert_ne!(host.device_id(), other.device_id());
    let previous_id = host.connection_id().to_owned();
    drop((host, client));
    let (reconnected, _client) = pair(&listener, &server, &restored)?;
    assert_eq!(reconnected.device_id(), first.device_id());
    assert_ne!(reconnected.connection_id(), previous_id);
    assert_eq!(listener.admission.lock().active, 2);
    Ok(())
}

#[test]
fn secrets_round_trip_without_storing_the_password() -> Result<()> {
    let first = Password::new(TEST_PASSWORD)?;
    let second = Password::new(TEST_PASSWORD)?;
    let bytes = first.secret_bytes();
    assert_ne!(bytes, second.secret_bytes());
    assert!(!std::str::from_utf8(&bytes)?.contains(TEST_PASSWORD));
    let restored = Password::from_secret(&bytes)?;
    restored.verify(TEST_PASSWORD.as_bytes())?;
    assert!(restored.verify(b"<incorrect>").is_err());
    assert!(Password::new("   ").is_err());
    assert!(Password::new(&"a".repeat(MAX_PASSWORD_BYTES + 1)).is_err());
    assert!(Password::from_secret(b"<invalid>").is_err());
    let altered = std::str::from_utf8(&bytes)?.replace("m=19456", "m=8");
    assert!(Password::from_secret(altered.as_bytes()).is_err());
    assert!(Identity::from_secret(b"<invalid>").is_err());
    Ok(())
}

pub(super) fn rejection(
    listener: &Listener,
    pin: &str,
    device: &Identity,
    password: &str,
) -> Result<(anyhow::Error, anyhow::Error)> {
    let address = listener.local_addr()?;
    thread::scope(|scope| {
        let client = scope.spawn(|| connect(address, pin, device, password, TEST_NAME));
        let host_error = accept(listener)?
            .authenticate()
            .err()
            .context("Server accepted")?;
        let client_error = client
            .join()
            .map_err(|_| anyhow::anyhow!("Client panicked"))?
            .err()
            .context("Client accepted")?;
        Ok((host_error, client_error))
    })
}

#[test]
fn wrong_pin_and_wrong_password_fail_on_both_ends() -> Result<()> {
    let (listener, server) = listener()?;
    let device = Identity::generate()?;
    let (_, error) = rejection(
        &listener,
        &Identity::generate()?.pin(),
        &device,
        TEST_PASSWORD,
    )?;
    assert!(error.to_string().contains("pin mismatch"), "{error}");
    let (host_error, client_error) = rejection(&listener, &server.pin(), &device, "<incorrect>")?;
    assert_eq!(host_error.to_string(), "Authentication failed");
    assert_eq!(client_error.to_string(), "Authentication failed");
    assert_eq!(listener.admission.lock().active, 0);
    Ok(())
}

#[test]
fn version_and_required_capabilities_are_checked_before_credentials() -> Result<()> {
    let (listener, server) = listener()?;
    let device = Identity::generate()?;
    let address = listener.local_addr()?;
    for protocol in [
        Protocol {
            version: PROTOCOL_VERSION + 1,
            ..CURRENT
        },
        Protocol {
            required: FEATURES | (1 << 8),
            ..CURRENT
        },
        Protocol {
            supported: FEATURES & !CONDITIONAL_READS,
            required: FEATURES & !CONDITIONAL_READS,
            ..CURRENT
        },
        Protocol {
            supported: SESSION_CONSENT,
            ..CURRENT
        },
    ] {
        thread::scope(|scope| -> Result<()> {
            let client = scope
                .spawn(|| client_channel(address, &server.pin(), &device)?.negotiate(protocol));
            let host_error = accept(&listener)?
                .authenticate()
                .err()
                .context("Server accepted")?;
            let client_error = client
                .join()
                .map_err(|_| anyhow::anyhow!("Client panicked"))?
                .err()
                .context("Client accepted")?;
            let host = host_error
                .downcast_ref::<ProtocolMismatch>()
                .context("missing laptop version details")?;
            let client = client_error
                .downcast_ref::<ProtocolMismatch>()
                .context("missing desktop version details")?;
            assert_eq!(
                (host.local, host.remote),
                (PROTOCOL_VERSION, protocol.version)
            );
            assert_eq!(
                (client.local, client.remote),
                (protocol.version, PROTOCOL_VERSION)
            );
            assert_ne!(host.update_local, client.update_local);
            assert!(
                host_error.to_string().contains("Incompatible protocol"),
                "{host_error}"
            );
            assert!(
                client_error.to_string().contains("Incompatible protocol"),
                "{client_error}"
            );
            Ok(())
        })?;
    }
    CURRENT.check(Protocol {
        supported: FEATURES | (1 << 8),
        ..CURRENT
    })?;
    Ok(())
}

#[test]
fn only_private_ipv4_or_test_loopback_and_safe_display_names() -> Result<()> {
    for address in [
        Ipv4Addr::UNSPECIFIED,
        Ipv4Addr::BROADCAST,
        Ipv4Addr::new(1, 1, 1, 1),
        Ipv4Addr::new(169, 254, 1, 1),
        Ipv4Addr::new(224, 0, 0, 1),
        Ipv4Addr::new(100, 64, 0, 1),
        Ipv4Addr::new(172, 32, 0, 1),
    ] {
        assert!(!allowed_address(address));
    }
    for address in [
        Ipv4Addr::LOCALHOST,
        Ipv4Addr::new(10, 0, 0, 1),
        Ipv4Addr::new(172, 31, 0, 1),
        Ipv4Addr::new(192, 168, 0, 1),
    ] {
        assert!(allowed_address(address));
    }
    validate_name("")?;
    validate_name("Bureau 2")?;
    assert!(validate_name("name\nmisleading").is_err());
    assert!(validate_name("name\u{202e}misleading").is_err());
    assert!(validate_name(&"a".repeat(MAX_NAME_BYTES + 1)).is_err());
    Ok(())
}

#[test]
fn bounded_admission_releases_slots_and_expires_attempts() -> Result<()> {
    let admission = Arc::default();
    let now = Instant::now();
    for _ in 0..MAX_ATTEMPTS_PER_ADDRESS {
        let permit = Permit::acquire(&admission, Ipv4Addr::LOCALHOST, now).context("No permit")?;
        drop(permit);
    }
    assert!(Permit::acquire(&admission, Ipv4Addr::LOCALHOST, now).is_none());
    let now = now + RATE_WINDOW;
    let mut permits = Vec::new();
    for index in 0..MAX_CONNECTIONS {
        let address = Ipv4Addr::new(10, 0, 0, u8::try_from(index)?);
        permits.push(Permit::acquire(&admission, address, now).context("No permit")?);
    }
    assert!(Permit::acquire(&admission, Ipv4Addr::LOCALHOST, now).is_none());
    drop(permits);
    for index in MAX_CONNECTIONS..MAX_ATTEMPTS {
        let address = Ipv4Addr::new(10, 0, 0, u8::try_from(index)?);
        let permit = Permit::acquire(&admission, address, now).context("No permit")?;
        drop(permit);
    }
    assert!(Permit::acquire(&admission, Ipv4Addr::LOCALHOST, now).is_none());
    assert!(Permit::acquire(&admission, Ipv4Addr::LOCALHOST, now + RATE_WINDOW).is_some());
    Ok(())
}

#[test]
fn malformed_frames_cannot_allocate_or_desynchronize_the_stream() -> Result<()> {
    assert!(receive(&mut u32::MAX.to_be_bytes().as_slice(), MAX_FRAME_SIZE).is_err());
    assert!(receive(&mut b"\0\0\0\x04abc".as_slice(), MAX_FRAME_SIZE).is_err());
    let (listener, server) = listener()?;
    let (mut host, mut client) = pair(&listener, &server, &Identity::generate()?)?;
    assert!(
        client
            .write_frame(&vec![0; MAX_FRAME_SIZE + 1], TIMEOUT)
            .is_err()
    );
    let rustls::Connection::Client(tls) = &mut client.channel.tls else {
        bail!("Expected a test client");
    };
    let mut stream = Stream::new(tls, &mut client.channel.socket);
    stream.write_all(&u32::MAX.to_be_bytes())?;
    stream.flush()?;
    assert!(host.read_frame(TIMEOUT).is_err());
    assert!(host.write_frame(b"reply", TIMEOUT).is_err());
    Ok(())
}

#[test]
fn timeouts_and_revocation_interrupt_a_connection() -> Result<()> {
    let (listener, server) = listener()?;
    let (mut host, mut client) = pair(&listener, &server, &Identity::generate()?)?;
    let started = Instant::now();
    assert!(host.read_frame(Duration::from_millis(100)).is_err());
    assert!(started.elapsed() < TIMEOUT);
    assert!(host.read_frame(TIMEOUT).is_err());
    host.shutdown_handle()?.shutdown(std::net::Shutdown::Both)?;
    assert!(client.read_frame(TIMEOUT).is_err());
    Ok(())
}

#[test]
fn idle_handshakes_time_out_and_throttling_precedes_tls() -> Result<()> {
    let (listener, _server) = listener()?;
    let address = listener.local_addr()?;
    let idle = TcpStream::connect_timeout(&address.into(), TIMEOUT)?;
    let mut incoming = accept(&listener)?;
    incoming.socket.deadline = Instant::now() + Duration::from_millis(100);
    let error = incoming
        .authenticate()
        .err()
        .context("Idle peer authenticated")?;
    let error = error
        .downcast_ref::<io::Error>()
        .context("Expected a socket timeout")?;
    assert!(matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    ));
    drop(idle);
    assert_eq!(listener.admission.lock().active, 0);
    for _ in 1..MAX_ATTEMPTS_PER_ADDRESS {
        let socket = TcpStream::connect_timeout(&address.into(), TIMEOUT)?;
        drop(accept(&listener)?);
        drop(socket);
    }
    let mut refused = TcpStream::connect_timeout(&address.into(), TIMEOUT)?;
    refused.set_read_timeout(Some(TIMEOUT))?;
    assert!(listener.try_accept()?.is_none());
    match refused.read(&mut [0]) {
        Ok(0) => {}
        Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
        result => bail!("Expected immediate rejection before TLS, received {result:?}"),
    }
    Ok(())
}

#[test]
fn maximum_frame_preserves_the_next_frame_boundary() -> Result<()> {
    let (listener, server) = listener()?;
    let (mut host, mut client) = pair(&listener, &server, &Identity::generate()?)?;
    let payload = vec![42; MAX_FRAME_SIZE];
    thread::scope(|scope| {
        let writer = scope.spawn(|| {
            client.write_frame(&payload, TIMEOUT)?;
            client.write_frame(b"next", TIMEOUT)
        });
        ensure!(
            host.read_frame(TIMEOUT)? == payload,
            "Incomplete maximum frame"
        );
        assert_eq!(host.read_frame(TIMEOUT)?, b"next");
        writer
            .join()
            .map_err(|_| anyhow::anyhow!("Writer panicked"))?
    })
}
