use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering::Relaxed},
    time::Duration,
};

use anyhow::Result;
use collections::{HashMap, HashSet};
use futures::{FutureExt as _, future::BoxFuture};
use gpui::{App, AppContext as _, Context, Entity, Global, SharedString, Task};
use local_engines::{
    OtherEngine,
    download::Progress,
    install,
    packs::{PACKS, Pack},
};

use crate::{
    local_engine::nvidia_smi_program,
    local_models::{LocalModelStore, update_llama_cpp_settings},
};

const PROGRESS_INTERVAL: Duration = Duration::from_millis(300);

/// Something that takes long and shows its progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Job {
    Engine(OtherEngine),
    /// The model file with this name.
    Pack(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EngineStatus {
    Checking,
    Unavailable(SharedString),
    NotInstalled,
    Installed,
}

/// The engines next to llama.cpp, and what they need on the disk.
pub(crate) struct OtherEngines {
    store: Entity<LocalModelStore>,
    status: HashMap<OtherEngine, EngineStatus>,
    packs: HashSet<&'static str>,
    jobs: HashMap<Job, (Arc<Progress>, Task<()>)>,
    detect_task: Option<Task<()>>,
}

struct GlobalOtherEngines(Entity<OtherEngines>);

impl Global for GlobalOtherEngines {}

impl OtherEngines {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(engines) = cx.try_global::<GlobalOtherEngines>() {
            return engines.0.clone();
        }
        let store = LocalModelStore::global(cx);
        let engines = cx.new(|_| Self {
            store,
            status: HashMap::default(),
            packs: HashSet::default(),
            jobs: HashMap::default(),
            detect_task: None,
        });
        cx.set_global(GlobalOtherEngines(engines.clone()));
        engines
    }

    pub fn status(&self, engine: OtherEngine) -> EngineStatus {
        self.status
            .get(&engine)
            .cloned()
            .unwrap_or(EngineStatus::Checking)
    }

    pub fn is_installed(&self, engine: OtherEngine) -> bool {
        self.status(engine) == EngineStatus::Installed
    }

    pub fn has_pack(&self, pack: &Pack) -> bool {
        self.packs.contains(pack.file)
    }

    #[cfg(test)]
    pub fn set_status(
        &mut self,
        engine: OtherEngine,
        status: EngineStatus,
        cx: &mut Context<Self>,
    ) {
        self.status.insert(engine, status);
        cx.notify();
    }

    /// What a job is doing, and how far that is.
    pub fn progress(&self, job: Job) -> Option<(SharedString, Option<f32>)> {
        let (progress, _) = self.jobs.get(&job)?;
        let received = progress.received.load(Relaxed);
        let total = progress.total.load(Relaxed);
        let step = progress.step();
        Some(if total == 0 {
            (step.into(), None)
        } else if received >= total {
            ("Checking the download…".into(), Some(1.))
        } else {
            let text = if total >= 10_000_000_000 {
                format!(
                    "{step}: {:.1} of {:.1} GB",
                    received as f64 / 1e9,
                    total as f64 / 1e9
                )
            } else {
                format!(
                    "{step}: {} of {} MB",
                    received / 1_000_000,
                    total / 1_000_000
                )
            };
            (text.into(), Some(received as f32 / total as f32))
        })
    }

    pub fn detect(&mut self, cx: &mut Context<Self>) {
        self.detect_task = Some(cx.spawn(async move |this, cx| {
            let (status, packs) = cx
                .background_spawn(async move {
                    let mut status = HashMap::default();
                    for engine in OtherEngine::ALL {
                        let found = if engine.is_installed() {
                            EngineStatus::Installed
                        } else if let Some(reason) =
                            install::why_unavailable(engine, nvidia_smi_program()).await
                        {
                            EngineStatus::Unavailable(reason.into())
                        } else {
                            EngineStatus::NotInstalled
                        };
                        status.insert(engine, found);
                    }
                    let packs = PACKS
                        .iter()
                        .filter(|pack| pack.is_downloaded())
                        .map(|pack| pack.file)
                        .collect();
                    (status, packs)
                })
                .await;
            this.update(cx, |this, cx| {
                this.status = status;
                this.packs = packs;
                cx.notify();
            })
            .ok();
        }));
    }

    fn start(
        &mut self,
        job: Job,
        progress: Arc<Progress>,
        work: BoxFuture<'static, Result<()>>,
        what: String,
        cx: &mut Context<Self>,
    ) {
        if self.jobs.contains_key(&job) {
            return;
        }
        let done = cx.background_spawn(work);
        let task = cx.spawn(async move |this, cx| {
            let mut done = done.fuse();
            let result = loop {
                let timer = cx.background_executor().timer(PROGRESS_INTERVAL);
                futures::select_biased! {
                    result = done => break result,
                    _ = timer.fuse() => {
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            return;
                        }
                    }
                }
            };
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.store.update(cx, |store, cx| {
                        store.set_error(format!("Couldn't {what}: {error:#}"), cx)
                    });
                }
                this.detect(cx);
                this.jobs.remove(&job);
                cx.notify();
            })
            .ok();
        });
        self.jobs.insert(job, (progress, task));
        cx.notify();
    }

    /// A download goes on where it stopped when it is started again.
    pub fn cancel(&mut self, job: Job, cx: &mut Context<Self>) {
        self.jobs.remove(&job);
        cx.notify();
    }

    pub fn install(&mut self, engine: OtherEngine, cx: &mut Context<Self>) {
        let progress = Arc::new(Progress::default());
        let work = install::install(engine, cx.http_client(), progress.clone()).boxed();
        let what = format!("install {}", engine.name());
        self.start(Job::Engine(engine), progress, work, what, cx);
    }

    /// Removes an engine with its own model files. Its models go back to llama.cpp.
    pub fn uninstall(&mut self, engine: OtherEngine, cx: &mut Context<Self>) {
        update_llama_cpp_settings(cx, move |settings| {
            for options in settings
                .server
                .iter_mut()
                .flat_map(|server| server.models.iter_mut())
                .flat_map(|models| models.values_mut())
            {
                if options.engine.as_deref() == Some(engine.id()) {
                    options.engine = None;
                }
            }
        });
        // Windows can't remove the files of a program that runs.
        let stopped = self
            .store
            .update(cx, |store, cx| store.stop_for(engine, cx));
        let was_running = stopped.is_some();
        let store = self.store.downgrade();
        let task = cx.spawn(async move |_, cx| {
            if let Some(stopped) = stopped {
                stopped.await;
            }
            let result = cx.background_spawn(install::uninstall(engine)).await;
            if was_running {
                store.update(cx, |store, cx| store.start_engine(cx)).ok();
            }
            result
        });
        let what = format!("remove {}", engine.name());
        let progress = Arc::new(Progress::default());
        self.start(Job::Engine(engine), progress, task.boxed(), what, cx);
    }

    pub fn download(&mut self, pack: &'static Pack, cx: &mut Context<Self>) {
        let progress = Arc::new(Progress::default());
        let work = pack.download(cx.http_client(), progress.clone()).boxed();
        let what = format!("download {}", pack.model);
        self.start(Job::Pack(pack.file), progress, work, what, cx);
    }

    pub fn remove_pack(&mut self, pack: &'static Pack, cx: &mut Context<Self>) {
        let path: PathBuf = pack.path();
        let work = async move { Ok(std::fs::remove_file(path)?) }.boxed();
        let what = format!("remove {}", pack.file);
        self.start(Job::Pack(pack.file), Arc::default(), work, what, cx);
    }
}
