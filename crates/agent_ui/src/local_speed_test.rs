use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Result;
use collections::BTreeMap;
use fs::Fs;
use futures::{
    FutureExt as _, StreamExt as _,
    channel::{mpsc, oneshot},
};
use gpui::{App, AppContext as _, Context, Entity, Global, SharedString, Subscription, Task};
use language_models::provider::llama_cpp::LlamaCppLanguageModelProvider;
use local_engines::{
    OtherEngine, StartEngine as _,
    packs::pack_for,
    runner::Runner,
    speed_test::{self, Contender, Memory, SpeedTest, Step, Test},
};
use sysinfo::{MemoryRefreshKind, RefreshKind, System};

use crate::local_models::{LocalModelStore, detect_nvidia_gpu};

/// Used when no context size was chosen. Every engine gets the same one.
const DEFAULT_CONTEXT: u64 = 65_536;
const CHATS_INTERVAL: Duration = Duration::from_secs(2);
const LLAMA_CPP: &str = "llama.cpp";

pub(crate) fn engine_name(engine: Option<OtherEngine>) -> &'static str {
    engine.map_or(LLAMA_CPP, OtherEngine::name)
}

pub(crate) fn engine_by_name(name: &str) -> Option<OtherEngine> {
    OtherEngine::ALL
        .into_iter()
        .find(|engine| engine.name() == name)
}

/// What the user wants to test. No engine means llama.cpp.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Plan {
    pub model: String,
    pub engines: Vec<Option<OtherEngine>>,
    pub tests: Vec<Test>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct EngineProgress {
    pub is_loading: bool,
    pub load_seconds: Option<f64>,
    pub running: Option<(Test, usize)>,
    /// Tokens per second.
    pub results: BTreeMap<Test, f64>,
    pub error: Option<SharedString>,
}

#[derive(Clone)]
pub(crate) struct TestStatus {
    pub plan: Plan,
    pub engines: Vec<EngineProgress>,
    pub started: Instant,
    pub is_stopping: bool,
}

pub(crate) struct RunningTest {
    pub status: TestStatus,
    /// Dropping it stops the test.
    cancel: Option<oneshot::Sender<()>>,
    /// Tells that the engine of the test is gone.
    ended: Option<oneshot::Receiver<()>>,
}

impl TestStatus {
    /// The part that is done, from 0 to 1.
    pub fn fraction(&self) -> f32 {
        // Loading counts as one run.
        let per_engine = 1 + self.plan.tests.len() * speed_test::RUNS;
        let done = self
            .engines
            .iter()
            .map(|engine| {
                if engine.error.is_some() {
                    return per_engine;
                }
                let loaded = usize::from(engine.load_seconds.is_some());
                let runs = engine.results.len() * speed_test::RUNS;
                let running = engine.running.map_or(0, |(_, run)| run.saturating_sub(1));
                loaded + runs + running
            })
            .sum::<usize>();
        done as f32 / (per_engine * self.engines.len()).max(1) as f32
    }
}

pub(crate) enum Phase {
    Idle,
    /// Looks if anyone uses the models.
    Checking,
    /// Chats still use the models, so the user has to choose.
    Busy {
        plan: Plan,
        answers: usize,
    },
    /// Starts when those chats are done.
    Waiting {
        answers: usize,
    },
    Running(RunningTest),
}

/// Runs speed tests, also while their page is closed.
pub(crate) struct SpeedTests {
    store: Entity<LocalModelStore>,
    phase: Phase,
    task: Option<Task<()>>,
    /// Newest first.
    history: Vec<SpeedTest>,
    error: Option<SharedString>,
    _subscription: Subscription,
}

struct GlobalSpeedTests(Entity<SpeedTests>);

impl Global for GlobalSpeedTests {}

impl SpeedTests {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(tests) = cx.try_global::<GlobalSpeedTests>() {
            return tests.0.clone();
        }
        let store = LocalModelStore::global(cx);
        let tests = cx.new(|cx| Self::new(store, cx));
        cx.set_global(GlobalSpeedTests(tests.clone()));
        tests
    }

    fn new(store: Entity<LocalModelStore>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            let history = if cfg!(test) {
                Ok(Vec::new())
            } else {
                cx.background_spawn(speed_test::load_history()).await
            };
            this.update(cx, |this, cx| {
                match history {
                    // A test that finished in the meantime is newer.
                    Ok(history) => this.history.extend(history),
                    Err(error) => {
                        this.error = Some(format!("Couldn't read earlier tests: {error:#}").into())
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            store,
            phase: Phase::Idle,
            task: None,
            history: Vec::new(),
            error: None,
            _subscription: cx.on_app_quit(|this, _| {
                let ended = match &mut this.phase {
                    Phase::Running(running) => {
                        running.cancel = None;
                        running.ended.take()
                    }
                    _ => None,
                };
                async move {
                    if let Some(ended) = ended {
                        ended.await.ok();
                    }
                }
            }),
        }
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn history(&self) -> &[SpeedTest] {
        &self.history
    }

    pub fn last_test_of(&self, model: &str) -> Option<&SpeedTest> {
        self.history.iter().find(|test| test.model == model)
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    #[cfg(test)]
    pub fn set_history(&mut self, history: Vec<SpeedTest>, cx: &mut Context<Self>) {
        self.history = history;
        cx.notify();
    }

    pub fn start(&mut self, plan: Plan, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Idle) || plan.engines.is_empty() || plan.tests.is_empty() {
            return;
        }
        self.error = None;
        self.phase = Phase::Checking;
        let answers = self.store.read(cx).answers_in_progress(cx);
        self.task = Some(cx.spawn(async move |this, cx| {
            let answers = answers.await;
            this.update(cx, |this, cx| {
                match answers {
                    Ok(answers) if answers > 0 => this.phase = Phase::Busy { plan, answers },
                    Ok(_) => this.run(plan, cx),
                    Err(error) => this.fail(error, cx),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn start_when_free(&mut self, cx: &mut Context<Self>) {
        let Phase::Busy { plan, answers } = &self.phase else {
            return;
        };
        let plan = plan.clone();
        self.phase = Phase::Waiting { answers: *answers };
        self.task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CHATS_INTERVAL).await;
                let Ok(answers) =
                    this.update(cx, |this, cx| this.store.read(cx).answers_in_progress(cx))
                else {
                    return;
                };
                let answers = answers.await;
                let is_done = this.update(cx, |this, cx| {
                    cx.notify();
                    match answers {
                        Ok(0) => this.run(plan.clone(), cx),
                        Ok(answers) => {
                            this.phase = Phase::Waiting { answers };
                            return false;
                        }
                        Err(error) => this.fail(error, cx),
                    }
                    true
                });
                if is_done.unwrap_or(true) {
                    return;
                }
            }
        }));
        cx.notify();
    }

    /// Stops a test, or the waiting for it. The server comes back by itself.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        match &mut self.phase {
            Phase::Running(running) => {
                running.cancel = None;
                running.status.is_stopping = true;
            }
            _ => {
                self.task = None;
                self.phase = Phase::Idle;
            }
        }
        cx.notify();
    }

    fn fail(&mut self, error: anyhow::Error, cx: &mut Context<Self>) {
        self.phase = Phase::Idle;
        self.error = Some(format!("Couldn't start the test: {error:#}").into());
        cx.notify();
    }

    fn run(&mut self, plan: Plan, cx: &mut Context<Self>) {
        if let Err(error) = self.try_run(plan, cx) {
            self.fail(error, cx);
        }
    }

    fn try_run(&mut self, plan: Plan, cx: &mut Context<Self>) -> Result<()> {
        let store = self.store.read(cx);
        let config = store.engine_config(cx)?;
        let model_file = store.file_of(&plan.model);
        let graphics_card = store
            .hardware()
            .and_then(|hardware| Some(hardware.gpu.as_ref()?.name.to_string()));
        let context = LlamaCppLanguageModelProvider::settings(cx)
            .server
            .models
            .get(&plan.model)
            .and_then(|options| options.context_size)
            .unwrap_or(DEFAULT_CONTEXT);
        let stopped = self
            .store
            .update(cx, |store, cx| store.pause_for_test(cx))?;

        let http_client = cx.http_client();
        let runner = Runner::new(
            http_client.clone(),
            BTreeMap::from_iter([(plan.model.clone(), context)]),
        );
        let contenders = plan
            .engines
            .iter()
            .map(|engine| Contender {
                engine: engine_name(*engine).to_string(),
                version: engine.map(|engine| engine.version().to_string()),
                model_file: describe_file(*engine, &plan.model, model_file.as_deref()),
                start: match engine {
                    Some(engine) => runner.start(*engine, &plan.model, model_file.clone()),
                    None => config
                        .clone()
                        .for_speed_test(&plan.model, context)
                        .start_with_model(
                            plan.model.clone(),
                            <dyn Fs>::global(cx),
                            http_client.clone(),
                        )
                        .boxed(),
                },
            })
            .collect::<Vec<_>>();

        let (cancel, cancelled) = oneshot::channel::<()>();
        let (has_ended, ended) = oneshot::channel::<()>();
        let (report, mut steps) = mpsc::unbounded();
        let tests = plan.tests.clone();
        let measured = cx.background_spawn(async move {
            stopped.await;
            let results = {
                let mut run = std::pin::pin!(
                    speed_test::run(
                        contenders,
                        &tests,
                        context,
                        http_client,
                        Arc::new(|| measure_memory().boxed()),
                        move |engine, step| {
                            report.unbounded_send((engine, step)).ok();
                        },
                    )
                    .fuse()
                );
                let mut cancelled = cancelled.fuse();
                futures::select_biased! {
                    _ = cancelled => None,
                    results = run => Some(results),
                }
            };
            has_ended.send(()).ok();
            results
        });
        self.phase = Phase::Running(RunningTest {
            status: TestStatus {
                engines: vec![EngineProgress::default(); plan.engines.len()],
                plan: plan.clone(),
                started: Instant::now(),
                is_stopping: false,
            },
            cancel: Some(cancel),
            ended: Some(ended),
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            while let Some((engine, step)) = steps.next().await {
                let updated = this.update(cx, |this, cx| this.apply(engine, step, cx));
                if updated.is_err() {
                    return;
                }
            }
            let results = measured.await;
            this.update(cx, |this, cx| {
                this.phase = Phase::Idle;
                this.store
                    .update(cx, |store, cx| store.resume_after_test(cx));
                if let Some(results) = results {
                    let test = SpeedTest {
                        model: plan.model,
                        finished: chrono::Utc::now().timestamp(),
                        context,
                        graphics_card,
                        results,
                    };
                    this.history.insert(0, test.clone());
                    this.save(test, cx);
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
        Ok(())
    }

    fn save(&mut self, test: SpeedTest, cx: &mut Context<Self>) {
        let saved = cx.background_spawn(speed_test::save_to_history(test));
        cx.spawn(async move |this, cx| {
            if let Err(error) = saved.await {
                this.update(cx, |this, cx| {
                    this.error = Some(format!("Couldn't save the result: {error:#}").into());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn apply(&mut self, engine: usize, step: Step, cx: &mut Context<Self>) {
        let Phase::Running(running) = &mut self.phase else {
            return;
        };
        let Some(engine) = running.status.engines.get_mut(engine) else {
            return;
        };
        match step {
            Step::Loading => engine.is_loading = true,
            Step::Loaded { seconds } => {
                engine.is_loading = false;
                engine.load_seconds = Some(seconds);
            }
            Step::Running { test, run } => engine.running = Some((test, run)),
            Step::Done { test, speed } => {
                engine.running = None;
                engine.results.insert(test, speed.writing);
            }
            Step::Failed(error) => {
                engine.is_loading = false;
                engine.running = None;
                engine.error = Some(error.into());
            }
        }
        cx.notify();
    }
}

async fn measure_memory() -> Memory {
    let gpu = detect_nvidia_gpu().await;
    let system = System::new_with_specifics(
        RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
    );
    Memory {
        // Without its own memory, a graphics card uses that of the computer.
        graphics: gpu.and_then(|gpu| gpu.memory.map(|_| gpu.used_memory)),
        system: system.used_memory(),
    }
}

/// How the file of an engine was compressed, and its size.
pub(crate) fn describe_file(
    engine: Option<OtherEngine>,
    model: &str,
    model_file: Option<&Path>,
) -> String {
    if engine == Some(OtherEngine::Basalt)
        && let Some(pack) = pack_for(model)
    {
        return format!("{}, {} GB", pack.compression, pack.gigabytes);
    }
    let size = model_file
        .and_then(|file| std::fs::metadata(file).ok())
        .map(|metadata| crate::local_agents_ui::format_size(metadata.len()));
    [compression_of(model), size]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
}

/// The part of a name like `Qwen4-35B-A3B-UD-Q6_K_XL` that tells how it was compressed.
pub(crate) fn compression_of(model: &str) -> Option<String> {
    let name = model.rsplit(['/', ':', '\\']).next()?;
    let start = name
        .split('-')
        .scan(0, |position, part| {
            let start = *position;
            *position += part.len() + 1;
            Some((start, part))
        })
        .find(|(_, part)| {
            let letters = part.trim_start_matches(|character: char| character.is_alphabetic());
            let kind = part.strip_suffix(letters).unwrap_or_default();
            matches!(kind.to_ascii_uppercase().as_str(), "Q" | "IQ" | "F" | "BF")
                && letters.starts_with(|character: char| character.is_ascii_digit())
        })
        .map(|(start, _)| start)?;
    name.get(start..).map(ToString::to_string)
}

/// For a sentence like "tested yesterday".
pub(crate) fn when(finished: i64) -> String {
    let day = |time: chrono::DateTime<chrono::Utc>| time.with_timezone(&chrono::Local).date_naive();
    let Some(finished) = chrono::DateTime::from_timestamp(finished, 0) else {
        return String::new();
    };
    match (day(chrono::Utc::now()) - day(finished)).num_days() {
        ..=0 => "today".into(),
        1 => "yesterday".into(),
        days => format!("{days} days ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_tell_how_a_model_was_compressed() {
        for (model, expected) in [
            ("Qwen4-35B-A3B-UD-Q6_K_XL", Some("Q6_K_XL")),
            ("acme/Tiny-1B-GGUF:Q4_K_M", Some("Q4_K_M")),
            ("Tiny-BF16", Some("BF16")),
            ("Qwen4-35B-A3B", None),
        ] {
            assert_eq!(compression_of(model).as_deref(), expected, "{model}");
        }
    }

    #[test]
    fn a_failed_engine_does_not_hold_up_the_progress() {
        let mut running = TestStatus {
            plan: Plan {
                model: "model".into(),
                engines: vec![None, Some(OtherEngine::Ollama)],
                tests: vec![Test::ShortChat],
            },
            engines: vec![EngineProgress::default(); 2],
            started: Instant::now(),
            is_stopping: false,
        };
        assert_eq!(running.fraction(), 0.);
        running.engines[0].error = Some("no memory left".into());
        assert_eq!(running.fraction(), 0.5);
        running.engines[1].load_seconds = Some(1.);
        running.engines[1].results.insert(Test::ShortChat, 40.);
        assert_eq!(running.fraction(), 1.);
    }
}
