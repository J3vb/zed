use super::{environment::Environment, *};
use crate::{
    desktop::{Desktop, Draft, Selection, Tab},
    install,
};
use agent_ui::test_support::init_test;
use fs::FakeFs;
use gpui::TestAppContext;
use language_model::{LanguageModelRegistry, fake_provider::FakeLanguageModelProvider};
use personal_network::{Action, Client, Rights};
use personal_power::{PowerSource, SessionStatus};
use personal_transport::{Identity, Password};
use project::{
    Project,
    trusted_worktrees::{self, PathTrust, TrustedWorktrees},
};
use serde_json::json;
use std::{
    cell::Cell,
    net::{Ipv4Addr, SocketAddrV4},
    path::Path,
    rc::Rc,
    sync::Arc,
};
use tempfile::{TempDir, tempdir};
use zeroize::Zeroizing;

const UNLOCKED: SessionStatus = SessionStatus {
    unlocked: true,
    invalidated: false,
    resumed: false,
};

struct IsolatedLaptop {
    status: Rc<Cell<SessionStatus>>,
    network_ok: Rc<Cell<bool>>,
    model_ok: Rc<Cell<bool>>,
}

impl Environment for IsolatedLaptop {
    fn session(&mut self) -> Result<SessionStatus> {
        Ok(self.status.get())
    }
    fn network_matches(&self) -> bool {
        self.network_ok.get()
    }
    fn power(&mut self, working: bool, _battery: bool) -> Result<PowerStatus> {
        Ok(PowerStatus {
            source: PowerSource::Ac,
            keeping_awake: working,
        })
    }
    fn health(&self, _cx: &mut App) -> Task<Result<(), Event>> {
        Task::ready(if !self.network_matches() {
            Err(Event::Network)
        } else if !self.model_ok.get() {
            Err(Event::Model)
        } else {
            Ok(())
        })
    }
    fn start_voice(
        &self,
        events: voice_chat::VoiceEventSender,
    ) -> Result<Box<dyn voice_chat::VoiceEngine>> {
        Ok(Box::new(voice::EchoingVoice(events)))
    }
    fn model_allowed(&self, host: &PersonalHost, thread: &str, cx: &App) -> bool {
        self.model_ok.get() && host.uses_provider(thread, &"fake".to_string().into(), cx)
    }
}

struct Fixture {
    project: Entity<Project>,
    state: Entity<Controller>,
    model: Arc<FakeLanguageModelProvider>,
    address: SocketAddrV4,
    pin: String,
    identity: Identity,
    password: Zeroizing<String>,
    status: Rc<Cell<SessionStatus>>,
    network_ok: Rc<Cell<bool>>,
    model_ok: Rc<Cell<bool>>,
    client_log: Journal,
    _directory: TempDir,
}

impl Fixture {
    async fn new(cx: &mut TestAppContext) -> Result<Self> {
        Self::with_notes(false, cx).await
    }

    async fn with_notes(notes: bool, cx: &mut TestAppContext) -> Result<Self> {
        let directory = tempdir()?;
        init_test(cx);
        let model = cx.update(|cx| {
            second_brain_ui::SecondBrainStore::init_global(directory.path().join("note-state"), cx);
            trusted_worktrees::init(Default::default(), cx);
            agent::ThreadStore::init_global(cx);
            LanguageModelRegistry::test(cx)
        });
        if notes {
            cx.executor().allow_parking();
            let store = cx.update(|cx| second_brain_ui::SecondBrainStore::global(cx));
            store.update(cx, |store, cx| store.set_server_mode(true, cx));
            store
                .update(cx, |store, cx| {
                    store.set_folder(directory.path().join("notebook"), cx)
                })
                .await?;
            store
                .update(cx, |store, cx| store.start_sharing(cx))
                .await?;
        }
        let fs = FakeFs::new(cx.executor());
        let root = Path::new(if cfg!(windows) {
            "C:/isolated"
        } else {
            "/isolated"
        });
        fs.insert_tree(root, json!({"main.txt":"before"})).await;
        let entity = Project::test_with_worktree_trust(fs, [root], cx).await;
        cx.run_until_parked();
        let laptop = Identity::generate()?;
        let password = Zeroizing::new(Uuid::new_v4().to_string());
        let listener = Listener::bind(
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
            &laptop,
            &Password::new(&password)?,
        )?;
        let address = listener.local_addr()?;
        let registry = Registry::open(directory.path(), Uuid::new_v4(), true)?;
        let info = SharedProject {
            id: "one".into(),
            name: "Test project".into(),
            rights: Rights {
                agent: true,
                edit: true,
                terminal: true,
                notes,
            },
        };
        let status = Rc::new(Cell::new(UNLOCKED));
        let network_ok = Rc::new(Cell::new(true));
        let model_ok = Rc::new(Cell::new(true));
        let environment = IsolatedLaptop {
            status: status.clone(),
            network_ok: network_ok.clone(),
            model_ok: model_ok.clone(),
        };
        let state = cx.update(|cx| {
            let project = entity.read(cx);
            let store = project.worktree_store();
            let paths = project
                .visible_worktrees(cx)
                .map(|tree| PathTrust::Worktree(tree.read(cx).id()))
                .collect();
            TrustedWorktrees::try_get_global(cx)
                .expect("test trust store")
                .update(cx, |trust, cx| trust.trust(&store, paths, cx));
            let local = LocalProject {
                entity: entity.clone(),
                name: info.name.clone(),
                roots: vec![root.into()],
            };
            install(directory.path().to_owned(), cx);
            let state = Controller::global(cx);
            let host = Hosting::with_environment(
                listener,
                registry,
                vec![(info, local)],
                laptop.pin(),
                Box::new(environment),
                cx,
            )?;
            state.update(cx, |state, _| {
                state.hosting = Some(host);
                state.journal = Some(Journal::open(directory.path())?);
                Ok::<_, anyhow::Error>(())
            })?;
            Ok::<_, anyhow::Error>(state)
        })?;
        let client_log = Journal::open(&directory.path().join("client"))?;
        Ok(Self {
            project: entity,
            state,
            model,
            address,
            pin: laptop.pin(),
            identity: Identity::generate()?,
            password,
            status,
            network_ok,
            model_ok,
            client_log,
            _directory: directory,
        })
    }

    fn until(
        &self,
        cx: &mut TestAppContext,
        mut condition: impl FnMut(&Hosting, &Desktop) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let done = self.state.update(cx, |state, cx| {
                let journal = state.journal.as_ref().expect("laptop journal");
                let host = state.hosting.as_mut().expect("laptop server");
                host.tick(journal, false, cx).expect("laptop tick");
                state
                    .desktop
                    .tick(&self.client_log, cx)
                    .expect("desktop tick");
                assert!(
                    Instant::now() < deadline,
                    "Network timeout. State {}. Error {:?}. Jobs {:?}",
                    state.desktop.status,
                    state.desktop.error,
                    host.jobs
                        .values()
                        .map(|job| job.progress.phase)
                        .collect::<Vec<_>>()
                );
                condition(host, &state.desktop)
            });
            cx.run_until_parked();
            if done {
                break;
            }
            // TLS workers use real operating-system sockets outside the GPUI dispatcher.
            std::thread::park_timeout(Duration::from_millis(3));
        }
    }

    fn request(&self, cx: &mut TestAppContext) -> Uuid {
        let client = Client::connect(
            self.address,
            self.pin.clone(),
            self.identity.clone(),
            self.password.clone(),
            "Desktop".into(),
        )
        .expect("client");
        self.state
            .update(cx, |state, _| state.desktop.connection = Some(client));
        self.until(cx, |host, desktop| {
            host.server.pending().next().is_some() && desktop.session.is_some()
        });
        self.state.read_with(cx, |state, _| {
            assert!(!state.desktop.connected);
            state.desktop.session.expect("connection id")
        })
    }

    fn approve(&self, id: Uuid, cx: &mut TestAppContext) -> Result<()> {
        self.state.update(cx, |state, cx| {
            state.hosting.as_mut().expect("host").allow(
                id,
                state.journal.as_ref().expect("journal"),
                cx,
            )
        })
    }

    fn connect(&self, cx: &mut TestAppContext) {
        let id = self.request(cx);
        self.approve(id, cx).expect("local approval");
        self.until(cx, |_, desktop| desktop.connected);
        self.state.update(cx, |state, _| {
            assert_eq!(state.desktop.projects.len(), 1);
            state.desktop.select(Selection {
                project: "one".into(),
                ..Selection::default()
            });
        });
    }

    fn send_prompt(&self, cx: &mut TestAppContext) {
        self.state.update(cx, |state, _| {
            let mut draft = Draft::default();
            draft.text = "isolated test".into();
            let desktop = &mut state.desktop;
            desktop
                .drafts
                .insert(desktop.selection.clone(), draft.clone());
            desktop
                .submit(
                    Action::Prompt {
                        thread: None,
                        text: draft.text.clone(),
                    },
                    draft,
                )
                .expect("submit");
        });
    }
}

#[gpui::test]
async fn authenticated_desktop_can_leave_and_rejoin_the_live_native_turn(cx: &mut TestAppContext) {
    agent_probe(cx, Duration::ZERO).await;
}

#[gpui::test]
#[ignore = "Keeps a native test agent running on a disconnected TLS session for fifteen real minutes"]
async fn fifteen_minutes_offline_with_the_native_agent(cx: &mut TestAppContext) {
    agent_probe(cx, Duration::from_secs(900)).await;
}

async fn agent_probe(cx: &mut TestAppContext, offline: Duration) {
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    fixture.connect(cx);
    fixture.send_prompt(cx);
    fixture.until(cx, |host, _| {
        host.jobs
            .values()
            .any(|job| job.progress.thread.is_some() || !job.progress.phase.active())
    });
    let (id, thread_id) = fixture.state.read_with(cx, |state, _| {
        let host = state.hosting.as_ref().expect("laptop");
        let (id, job) = host.jobs.first_key_value().expect("job");
        assert!(host.power_status.is_some_and(|status| status.keeping_awake));
        assert_eq!(job.progress.phase, Phase::Running, "{}", job.progress.text);
        (*id, job.progress.thread.clone().expect("session"))
    });
    let model = fixture.model.model("fake");
    let request = fixture
        .model
        .pending_completions_for(&model)
        .pop()
        .expect("local model request");
    fixture
        .model
        .send_text(&model, &request, "before disconnect ");
    cx.run_until_parked();
    fixture
        .state
        .update(cx, |state, _| {
            state.desktop.disconnect(Some(&fixture.client_log))
        })
        .expect("disconnect");
    fixture.until(cx, |host, _| {
        !host.server.connected(&fixture.identity.device_id())
    });
    // A cold desktop has no draft map, history, session or cursor left from the previous process.
    fixture
        .state
        .update(cx, |state, _| state.desktop = Desktop::default());
    if offline.is_zero() {
        cx.executor().advance_clock(Duration::from_secs(16 * 60));
        cx.run_until_parked();
    } else {
        let start = Instant::now();
        let mut checkpoint = Duration::from_secs(60);
        let mut elapsed = Duration::ZERO;
        while elapsed < offline {
            std::thread::park_timeout(Duration::from_millis(250));
            let now = start.elapsed();
            cx.executor().advance_clock(now.saturating_sub(elapsed));
            elapsed = now;
            while elapsed >= checkpoint && checkpoint <= offline {
                fixture.model.send_text(&model, &request, "working ");
                checkpoint += Duration::from_secs(60);
            }
            cx.run_until_parked();
            fixture.state.update(cx, |state, cx| {
                state.tick(cx).expect("laptop continues polling");
                let host = state.hosting.as_ref().expect("laptop");
                assert!(!host.server.connected(&fixture.identity.device_id()));
                let job = host.jobs.get(&id).expect("retained job");
                assert_eq!(job.progress.phase, Phase::Running);
                assert_eq!(job.progress.thread.as_ref(), Some(&thread_id));
                assert!(host.power_status.is_some_and(|status| status.keeping_awake));
            });
        }
    }
    assert!(!fixture.model.is_stream_closed(&model, &request));
    fixture
        .model
        .send_text(&model, &request, "after disconnect");
    fixture.model.end_stream(&model, &request);
    cx.run_until_parked();
    fixture.until(cx, |host, _| {
        host.jobs
            .get(&id)
            .is_some_and(|job| job.progress.phase == Phase::Complete)
    });
    let approval = fixture.request(cx);
    fixture.state.read_with(cx, |state, _| {
        assert!(state.desktop.projects.is_empty());
        assert!(state.desktop.last_result().is_none());
    });
    fixture
        .approve(approval, cx)
        .expect("fresh approval after cold start");
    fixture.until(cx, |_, desktop| desktop.connected);
    fixture.state.update(cx, |state, _| {
        state.desktop.select(Selection {
            project: "one".into(),
            ..Selection::default()
        });
    });
    fixture.until(cx, |_, desktop| {
        desktop
            .last_result()
            .is_some_and(|update| update.progress.phase == Phase::Complete)
    });
    fixture.state.read_with(cx, |state, _| {
        let update = state.desktop.last_result().expect("reconciled result");
        assert_eq!(id, update.id);
        assert_eq!(update.progress.thread.as_ref(), Some(&thread_id));
        let expected = format!(
            "before disconnect {}after disconnect",
            "working ".repeat((offline.as_secs() / 60) as usize)
        );
        assert!(update.progress.text.contains(&expected));
        assert_eq!(state.hosting.as_ref().expect("host").jobs.len(), 1);
    });
}

mod access;
mod files;
mod two_clients;
mod voice;
