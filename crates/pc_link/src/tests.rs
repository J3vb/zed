use std::net::{SocketAddrV4, TcpListener};

use credentials_provider::test_support::FakeCredentialsProvider;
use gpui::TestAppContext;

use super::*;

struct Pc {
    link: Entity<PcLink>,
    credentials: Arc<FakeCredentialsProvider>,
}

fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|listener| listener.local_addr())
        .expect("a free port")
        .port()
}

fn start(
    kind: PcKind,
    port: u16,
    version: &str,
    credentials: Arc<FakeCredentialsProvider>,
    cx: &mut TestAppContext,
) -> Pc {
    let config = Config {
        about: AboutThisPc {
            name: format!("PC-{}", kind.label()),
            kind,
            version: version.into(),
        },
        port,
        store_key: format!("test-{port}-{}", kind.label()),
        credentials: credentials.clone(),
    };
    Pc {
        link: cx.new(|cx| PcLink::new(config, cx)),
        credentials,
    }
}

fn set_up(cx: &mut TestAppContext) -> (Pc, Pc, u16) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.set_global(db::AppDatabase::test_new());
        gpui_tokio::init(cx);
    });
    let port = free_port();
    let laptop = start(PcKind::Laptop, port, "1.0.0+dev.1", Arc::default(), cx);
    let desktop = start(PcKind::Desktop, port, "1.0.0+dev.1", Arc::default(), cx);
    laptop
        .link
        .update(cx, |link, cx| link.set_role(Role::Server, cx));
    desktop
        .link
        .update(cx, |link, cx| link.set_role(Role::Client, cx));
    (laptop, desktop, port)
}

/// The network is real, so wait for real time to pass.
#[track_caller]
fn wait_until(
    cx: &mut TestAppContext,
    what: &str,
    mut is_true: impl FnMut(&mut TestAppContext) -> bool,
) {
    for _ in 0..1500 {
        cx.run_until_parked();
        if is_true(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out: {what}");
}

fn status(pc: &Pc, cx: &mut TestAppContext) -> Status {
    pc.link.read_with(cx, |link, _| link.status())
}

fn ask(laptop: &Pc, desktop: &Pc, cx: &mut TestAppContext) -> PairingCode {
    let mut search = desktop.link.read_with(cx, |link, cx| link.search(cx));
    let mut found = None;
    wait_until(cx, "finding the laptop", |_| {
        found = search.try_recv().ok().and_then(|mut pcs| pcs.pop());
        found.is_some()
    });
    let found = found.expect("found");
    assert_eq!(
        (found.name.as_str(), found.kind),
        ("PC-Laptop", PcKind::Laptop)
    );
    desktop.link.update(cx, |link, cx| link.pair(found, cx));
    let mut shown = None;
    wait_until(cx, "showing the code on both", |cx| {
        let on_laptop = laptop.link.read_with(cx, |link, _| link.pairing().cloned());
        let on_desktop = desktop
            .link
            .read_with(cx, |link, _| link.pairing().cloned());
        let (Some(Pairing::Asked { code, .. }), Some(Pairing::WaitingForAllow { code: other, .. })) =
            (on_laptop, on_desktop)
        else {
            return false;
        };
        assert_eq!(code, other);
        shown = Some(code);
        true
    });
    shown.expect("code")
}

fn connect(laptop: &Pc, desktop: &Pc, cx: &mut TestAppContext) {
    ask(laptop, desktop, cx);
    laptop
        .link
        .update(cx, |link, cx| link.answer_pairing(true, cx));
    wait_until_connected(laptop, desktop, cx);
}

fn wait_until_connected(laptop: &Pc, desktop: &Pc, cx: &mut TestAppContext) {
    wait_until(cx, "connecting", |cx| {
        status(laptop, cx) == Status::Connected && status(desktop, cx) == Status::Connected
    });
}

#[gpui::test]
fn pairs_once_and_reconnects_after_a_restart(cx: &mut TestAppContext) {
    let (laptop, desktop, port) = set_up(cx);
    connect(&laptop, &desktop, cx);
    assert_eq!(
        desktop
            .link
            .read_with(cx, |link, _| link.paired_pc().map(|pc| pc.name.clone())),
        Some("PC-Laptop".into())
    );

    let credentials = laptop.credentials.clone();
    cx.update(|_| drop(laptop));
    wait_until(cx, "noticing that the laptop is off", |cx| {
        status(&desktop, cx) == Status::Off
    });
    let laptop = start(PcKind::Laptop, port, "1.0.0+dev.1", credentials, cx);
    wait_until_connected(&laptop, &desktop, cx);

    let credentials = desktop.credentials.clone();
    cx.update(|_| drop(desktop));
    wait_until(cx, "noticing that the desktop is off", |cx| {
        status(&laptop, cx) == Status::Off
    });
    let desktop = start(PcKind::Desktop, port, "1.0.0+dev.1", credentials, cx);
    wait_until_connected(&laptop, &desktop, cx);
    assert_eq!(
        laptop.link.read_with(cx, |link, _| link.pairing().cloned()),
        None
    );
}

#[gpui::test]
fn a_refused_pc_stays_out(cx: &mut TestAppContext) {
    let (laptop, desktop, _) = set_up(cx);
    ask(&laptop, &desktop, cx);
    laptop
        .link
        .update(cx, |link, cx| link.answer_pairing(false, cx));
    wait_until(cx, "hearing the answer", |cx| {
        desktop
            .link
            .read_with(cx, |link, _| link.problem().is_some())
    });
    assert_eq!(status(&laptop, cx), Status::NotPaired);
    assert_eq!(status(&desktop, cx), Status::NotPaired);
}

#[gpui::test]
fn cancelling_takes_the_question_away(cx: &mut TestAppContext) {
    let (laptop, desktop, _) = set_up(cx);
    ask(&laptop, &desktop, cx);
    desktop.link.update(cx, |link, cx| link.cancel_pairing(cx));
    wait_until(cx, "the question to go away", |cx| {
        laptop
            .link
            .read_with(cx, |link, _| link.pairing().is_none())
    });
    connect(&laptop, &desktop, cx);
}

#[gpui::test]
fn a_pc_that_does_not_ask_is_not_let_in(cx: &mut TestAppContext) {
    let (laptop, desktop, port) = set_up(cx);
    connect(&laptop, &desktop, cx);
    let laptop_id = desktop
        .link
        .read_with(cx, |link, _| link.paired_pc().map(|pc| pc.id.clone()))
        .expect("paired");

    // A stranger that claims to be paired already.
    let store = cx.update(|cx| KeyValueStore::global(cx));
    let stored = Stored {
        role: Some(Role::Client),
        is_server: false,
        paired: Some(PairedPc {
            id: laptop_id,
            name: "PC-Laptop".into(),
            kind: PcKind::Laptop,
            last_address: Some(Ipv4Addr::LOCALHOST),
        }),
    };
    cx.update(|_| drop(desktop));
    let write = store.write_kvp(
        format!("test-{port}-Desktop"),
        serde_json::to_string(&stored).expect("json"),
    );
    cx.foreground_executor().block_test(write).expect("write");
    let stranger = start(PcKind::Desktop, port, "1.0.0+dev.1", Arc::default(), cx);
    wait_until(cx, "being refused", |cx| {
        status(&stranger, cx) == Status::NotPaired
    });
    assert!(
        stranger
            .link
            .read_with(cx, |link, _| link.problem().is_some())
    );
}

#[gpui::test]
fn another_pc_at_the_same_address_is_not_the_laptop(cx: &mut TestAppContext) {
    let (laptop, desktop, port) = set_up(cx);
    cx.run_until_parked();
    let mut search = desktop.link.read_with(cx, |link, cx| link.search(cx));
    let mut found = None;
    wait_until(cx, "finding the laptop", |_| {
        found = search.try_recv().ok().and_then(|mut pcs| pcs.pop());
        found.is_some()
    });
    let mut found = found.expect("found");
    found.id = "ab".repeat(32);
    found.address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    desktop.link.update(cx, |link, cx| link.pair(found, cx));
    wait_until(cx, "refusing the wrong key", |cx| {
        desktop
            .link
            .read_with(cx, |link, _| link.problem().is_some())
    });
    assert_eq!(
        laptop.link.read_with(cx, |link, _| link.pairing().cloned()),
        None
    );
}

#[gpui::test]
fn removing_works_on_both_sides(cx: &mut TestAppContext) {
    let (laptop, desktop, _) = set_up(cx);
    connect(&laptop, &desktop, cx);
    for pc in [&laptop, &desktop] {
        pc.link.update(cx, |link, cx| link.remove_paired_pc(cx));
        wait_until(cx, "both to forget", |cx| {
            status(&laptop, cx) == Status::NotPaired && status(&desktop, cx) == Status::NotPaired
        });
        connect(&laptop, &desktop, cx);
    }
}

#[gpui::test]
fn requests_are_answered_both_ways(cx: &mut TestAppContext) {
    let (laptop, desktop, _) = set_up(cx);
    for pc in [&laptop, &desktop] {
        pc.link.update(cx, |link, _| {
            let name = link.config.about.name.clone();
            link.handle("echo", move |body, _| {
                Task::ready(if body.is_empty() {
                    Err(anyhow!("nothing to say"))
                } else {
                    Ok([name.as_bytes(), &body].concat())
                })
            });
        });
    }
    let request = |pc: &Pc, channel, body: &[u8], cx: &mut TestAppContext| {
        let answer = pc
            .link
            .update(cx, |link, cx| link.request(channel, body.to_vec(), cx));
        cx.foreground_executor().block_test(answer)
    };
    assert!(request(&desktop, "echo", b"x", cx).is_err());
    connect(&laptop, &desktop, cx);
    assert_eq!(
        request(&desktop, "echo", b"!", cx).expect("answer"),
        b"PC-Laptop!"
    );
    assert_eq!(
        request(&laptop, "echo", b"?", cx).expect("answer"),
        b"PC-Desktop?"
    );
    let error = request(&laptop, "echo", b"", cx).expect_err("error");
    assert_eq!(error.to_string(), "nothing to say");
    assert!(request(&laptop, "unknown", b"x", cx).is_err());
}

#[gpui::test]
fn different_versions_connect_but_wait(cx: &mut TestAppContext) {
    let (laptop, desktop, port) = set_up(cx);
    connect(&laptop, &desktop, cx);
    let credentials = laptop.credentials.clone();
    cx.update(|_| drop(laptop));
    wait_until(cx, "noticing that the laptop is off", |cx| {
        status(&desktop, cx) == Status::Off
    });
    let laptop = start(PcKind::Laptop, port, "1.0.0+dev.10", credentials, cx);
    wait_until(cx, "seeing the newer version", |cx| {
        status(&desktop, cx)
            == Status::DifferentVersions {
                this_pc_is_older: true,
            }
            && status(&laptop, cx)
                == Status::DifferentVersions {
                    this_pc_is_older: false,
                }
    });
    let answer = desktop
        .link
        .update(cx, |link, cx| link.request("echo", b"x".to_vec(), cx));
    assert!(cx.foreground_executor().block_test(answer).is_err());
}

fn role(pc: &Pc, cx: &mut TestAppContext) -> Option<Role> {
    pc.link.read_with(cx, |link, _| link.role())
}

#[gpui::test]
fn switching_roles_works_from_both_pcs(cx: &mut TestAppContext) {
    let (laptop, desktop, port) = set_up(cx);
    connect(&laptop, &desktop, cx);
    for (clicked, server) in [
        (&desktop, PcKind::Desktop),
        (&desktop, PcKind::Laptop),
        (&laptop, PcKind::Desktop),
    ] {
        clicked.link.update(cx, |link, cx| {
            // The question has to arrive, also when there is a lot to send before it.
            link.request("large", vec![0; 16 * 1024 * 1024], cx)
                .detach();
            link.switch_roles(cx);
        });
        wait_until(cx, "both to have the other role", |cx| {
            [&laptop, &desktop].iter().all(|pc| {
                pc.link
                    .read_with(cx, |link, _| link.server_pc() == Some(server))
            })
        });
        wait_until_connected(&laptop, &desktop, cx);
    }

    let credentials = desktop.credentials.clone();
    cx.update(|_| drop(desktop));
    let desktop = start(PcKind::Desktop, port, "1.0.0+dev.1", credentials, cx);
    assert_eq!(role(&desktop, cx), Some(Role::Server));
    wait_until_connected(&laptop, &desktop, cx);
}

#[gpui::test]
fn switching_while_the_other_is_off_has_to_be_done_on_both(cx: &mut TestAppContext) {
    let (laptop, desktop, port) = set_up(cx);
    connect(&laptop, &desktop, cx);
    let credentials = laptop.credentials.clone();
    cx.update(|_| drop(laptop));
    wait_until(cx, "noticing that the laptop is off", |cx| {
        status(&desktop, cx) == Status::Off
    });
    desktop.link.update(cx, |link, cx| link.switch_roles(cx));
    assert_eq!(role(&desktop, cx), Some(Role::Server));
    let laptop = start(PcKind::Laptop, port, "1.0.0+dev.1", credentials, cx);
    assert_eq!(role(&laptop, cx), Some(Role::Server));
    laptop.link.update(cx, |link, cx| link.switch_roles(cx));
    wait_until_connected(&laptop, &desktop, cx);
}

#[test]
fn a_pc_from_before_roles_keeps_what_it_was() {
    let role = |text: &str| {
        serde_json::from_str::<Stored>(text)
            .expect("json")
            .with_role()
            .role
    };
    let paired = r#""paired":{"id":"aa","name":"PC","kind":"laptop","last_address":null}"#;
    assert_eq!(role(r#"{"is_server":true}"#), Some(Role::Server));
    assert_eq!(
        role(&format!(r#"{{"is_server":true,{paired}}}"#)),
        Some(Role::Server)
    );
    assert_eq!(
        role(&format!(r#"{{"is_server":false,{paired}}}"#)),
        Some(Role::Client)
    );
    assert_eq!(role(r#"{"is_server":false,"paired":null}"#), None);
}

#[gpui::test]
fn two_pcs_of_the_same_kind_do_not_connect(cx: &mut TestAppContext) {
    let (laptop, _, port) = set_up(cx);
    let other = start(PcKind::Desktop, port, "1.0.0+dev.1", Arc::default(), cx);
    other.link.update(cx, |link, _| {
        link.config.about.kind = PcKind::Laptop;
    });
    let mut search = other.link.read_with(cx, |link, cx| link.search(cx));
    let mut found = None;
    wait_until(cx, "finding the laptop", |_| {
        found = search.try_recv().ok().and_then(|mut pcs| pcs.pop());
        found.is_some()
    });
    let found = found.expect("found");
    other.link.update(cx, |link, cx| link.pair(found, cx));
    for pc in [&laptop, &other] {
        wait_until(cx, "being refused", |cx| {
            pc.link.read_with(cx, |link, _| link.problem().is_some())
        });
        assert_eq!(status(pc, cx), Status::NotPaired);
    }
}
