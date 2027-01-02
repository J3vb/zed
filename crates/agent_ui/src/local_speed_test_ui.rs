use collections::HashSet;
use gpui::{Entity, SharedString};
use local_engines::{
    OtherEngine,
    packs::pack_for,
    speed_test::{EngineResult, Memory, SpeedTest, Test, best},
};
use settings::SettingsStore;
use ui::{
    Banner, Checkbox, ContextMenu, DropdownMenu, DropdownStyle, ProgressBar, TintColor, prelude::*,
};

use crate::{
    local_agents_ui::update_model_options,
    local_models::{LocalModelStore, ModelState},
    local_other_engines::{EngineStatus, OtherEngines},
    local_server_ui::{hint, row, section},
    local_speed_test::{
        EngineProgress, Phase, Plan, SpeedTests, TestStatus, compression_of, engine_by_name,
        engine_name, when,
    },
};

const GIB: f64 = 1024. * 1024. * 1024.;
const ENGINES: [Option<OtherEngine>; 3] =
    [None, Some(OtherEngine::Ollama), Some(OtherEngine::Basalt)];

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Choose,
    /// A test from the history.
    Result(usize),
}

/// The Speed test tab of the Local Agents page.
pub(crate) struct SpeedTestTab {
    store: Entity<LocalModelStore>,
    engines: Entity<OtherEngines>,
    tests: Entity<SpeedTests>,
    view: View,
    model: Option<String>,
    skipped_engines: HashSet<Option<OtherEngine>>,
    skipped_tests: Vec<Test>,
    /// While a test runs, to show its result afterwards.
    results_before: Option<usize>,
    hides_advice: bool,
    /// Chosen after a test, and used as soon as the settings file is written.
    wanted_engine: Option<(String, Option<OtherEngine>)>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl SpeedTestTab {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let store = LocalModelStore::global(cx);
        let engines = OtherEngines::global(cx);
        let tests = SpeedTests::global(cx);
        let subscriptions = vec![
            cx.observe(&store, |_, _, cx| cx.notify()),
            cx.observe(&engines, |_, _, cx| cx.notify()),
            cx.observe(&tests, |this, tests, cx| {
                let tests = tests.read(cx);
                let results = tests.history().len();
                if matches!(tests.phase(), Phase::Running(_)) {
                    this.results_before.get_or_insert(results);
                } else if let Some(before) = this.results_before.take()
                    && results > before
                {
                    this.view = View::Result(0);
                    this.hides_advice = false;
                }
                cx.notify();
            }),
            cx.observe_global::<SettingsStore>(|this, cx| this.use_wanted_engine(cx)),
        ];
        Self {
            results_before: None,
            store,
            engines,
            tests,
            view: View::Choose,
            model: None,
            skipped_engines: HashSet::default(),
            skipped_tests: Vec::new(),
            hides_advice: false,
            wanted_engine: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn choose_model(&mut self, model: String, cx: &mut Context<Self>) {
        self.model = Some(model);
        self.view = View::Choose;
        cx.notify();
    }

    pub fn show_result(&mut self, index: usize, cx: &mut Context<Self>) {
        self.view = View::Result(index);
        self.hides_advice = false;
        cx.notify();
    }

    /// Takes the server along once the settings file is written.
    pub fn use_engine(
        &mut self,
        model: String,
        engine: Option<OtherEngine>,
        cx: &mut Context<Self>,
    ) {
        self.wanted_engine = Some((model.clone(), engine));
        update_model_options(model.into(), cx, move |options| {
            options.engine = engine.map(|engine| engine.id().to_string())
        });
        cx.notify();
    }

    fn use_wanted_engine(&mut self, cx: &mut Context<Self>) {
        let is_written = self
            .wanted_engine
            .as_ref()
            .is_some_and(|(model, engine)| self.store.read(cx).chosen_engine(model, cx) == *engine);
        if is_written {
            self.wanted_engine = None;
            self.store.update(cx, |store, cx| {
                if store.owns_engine() && store.needs_restart(cx) {
                    store.restart_engine(cx)
                }
            });
        }
        cx.notify();
    }

    fn models(&self, cx: &App) -> Vec<String> {
        self.store
            .read(cx)
            .engine()
            .entries()
            .iter()
            .filter(|entry| entry.is_downloaded())
            .map(|entry| entry.id.clone())
            .collect()
    }

    /// The chosen model, else the one in memory, else the first one.
    fn model(&self, cx: &App) -> Option<String> {
        let models = self.models(cx);
        let store = self.store.read(cx);
        self.model
            .iter()
            .find(|model| models.contains(model))
            .or_else(|| {
                models
                    .iter()
                    .find(|model| store.state_of(model) == Some(ModelState::Loaded))
            })
            .or_else(|| models.first())
            .cloned()
    }

    /// Why an engine can't be tested with this model.
    fn why_not(&self, engine: Option<OtherEngine>, model: &str, cx: &App) -> Option<SharedString> {
        let engine = engine?;
        let engines = self.engines.read(cx);
        match engines.status(engine) {
            EngineStatus::Checking => return Some("Checking…".into()),
            EngineStatus::Unavailable(reason) => return Some(reason),
            EngineStatus::NotInstalled => {
                return Some("Install it on the Server tab first.".into());
            }
            EngineStatus::Installed => {}
        }
        if engine != OtherEngine::Basalt {
            return None;
        }
        match pack_for(model) {
            None => Some("It can't run this model.".into()),
            Some(pack) if !engines.has_pack(pack) => Some(
                "Download its own file of this model first, in the settings of the model.".into(),
            ),
            Some(_) => None,
        }
    }

    fn plan(&self, cx: &App) -> Option<Plan> {
        let model = self.model(cx)?;
        Some(Plan {
            engines: ENGINES
                .into_iter()
                .filter(|engine| {
                    !self.skipped_engines.contains(engine)
                        && self.why_not(*engine, &model, cx).is_none()
                })
                .collect(),
            tests: Test::ALL
                .into_iter()
                .filter(|test| !self.skipped_tests.contains(test))
                .collect(),
            model,
        })
    }

    fn render_choose(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let Some((model, plan)) = self.model(cx).zip(self.plan(cx)) else {
            return v_flex().child(hint(if self.store.read(cx).is_local() {
                "Start the server and download a model first."
            } else {
                "The models run on another PC. Start the test there."
            }));
        };
        let current = self.store.read(cx).chosen_engine(&model, cx);
        let this = cx.entity().downgrade();
        let models = self.models(cx);
        let menu = ContextMenu::build(window, cx, |mut menu, _, _| {
            for model in models {
                let this = this.clone();
                menu = menu.entry(model.clone(), None, move |_, cx| {
                    this.update(cx, |this, cx| this.choose_model(model.clone(), cx))
                        .ok();
                });
            }
            menu
        });

        let engines = ENGINES.map(|engine| {
            let blocked = self.why_not(engine, &model, cx);
            let is_chosen = plan.engines.contains(&engine);
            let description = match (&blocked, engine) {
                (Some(reason), _) => reason.clone(),
                _ if current == engine => "The engine you use now".into(),
                (None, None) => "The engine that runs all models by default".into(),
                (None, Some(OtherEngine::Ollama)) => {
                    "Built on llama.cpp, with its own settings. Expect a small difference.".into()
                }
                (None, Some(OtherEngine::Basalt)) => basalt_hint(&model),
            };
            choice_row(
                engine_name(engine),
                description,
                is_chosen,
                blocked.is_some(),
                None,
                cx,
                move |this: &mut Self, cx| {
                    if !this.skipped_engines.remove(&engine) {
                        this.skipped_engines.insert(engine);
                    }
                    cx.notify();
                },
            )
        });
        let tests = Test::ALL.map(|test| {
            let description = match test {
                Test::ShortChat => "A question and an answer of 512 tokens",
                Test::LongChat => "Reads 32,000 tokens first, like a chat with a lot of code",
                Test::FourChats => "Like the Coordinator with four tasks",
            };
            choice_row(
                test.name(),
                description.into(),
                plan.tests.contains(&test),
                false,
                Some(format!("{} min", minutes(test)).into()),
                cx,
                move |this: &mut Self, cx| {
                    if this.skipped_tests.contains(&test) {
                        this.skipped_tests.retain(|skipped| *skipped != test);
                    } else {
                        this.skipped_tests.push(test);
                    }
                    cx.notify();
                },
            )
        });

        v_flex()
            .gap_5()
            .child(row(
                "Model",
                "Every engine gets the same questions.",
                DropdownMenu::new("speed-test-model", model, menu)
                    .style(DropdownStyle::Outlined)
                    .trigger_size(ButtonSize::Medium),
                cx,
            ))
            .child(section("Engines", cx).children(engines))
            .child(section("Tests", cx).children(tests))
            .child(self.render_start(plan, cx))
    }

    fn render_start(&self, plan: Plan, cx: &mut Context<Self>) -> AnyElement {
        let chats = |answers: usize| match answers {
            1 => "1 chat is using a local model".to_string(),
            answers => format!("{answers} chats are using a local model"),
        };
        let cancel = || {
            Button::new("cancel-speed-test", "Cancel")
                .style(ButtonStyle::Outlined)
                .on_click(
                    cx.listener(|this, _, _, cx| this.tests.update(cx, |tests, cx| tests.stop(cx))),
                )
        };
        match self.tests.read(cx).phase() {
            Phase::Busy { answers, .. } => notice(
                chats(*answers),
                "A test needs the whole graphics card. It would stop their answers halfway.",
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("speed-test-when-free", "Start When They Are Done")
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tests.update(cx, |tests, cx| tests.start_when_free(cx))
                            })),
                    )
                    .child(cancel()),
            )
            .into_any_element(),
            Phase::Waiting { answers } => notice(
                chats(*answers),
                "The test starts by itself when they are done.",
                cancel(),
            )
            .into_any_element(),
            phase => {
                let is_checking = matches!(phase, Phase::Checking);
                let can_start = !plan.engines.is_empty() && !plan.tests.is_empty();
                let total = plan.tests.iter().copied().map(minutes).sum::<u64>()
                    * plan.engines.len() as u64;
                let engines = match plan.engines.len() {
                    1 => "1 engine".to_string(),
                    count => format!("{count} engines"),
                };
                h_flex()
                    .gap_3()
                    .child(
                        Button::new("start-speed-test", "Start Test")
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .disabled(!can_start || is_checking)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.model = Some(plan.model.clone());
                                this.tests
                                    .update(cx, |tests, cx| tests.start(plan.clone(), cx))
                            })),
                    )
                    .child(hint(if can_start {
                        format!(
                            "Roughly {total} minutes for {engines}. Local models can't answer in the meantime. Plug in a laptop first."
                        )
                    } else {
                        "Choose an engine and a test.".into()
                    }))
                    .into_any_element()
            }
        }
    }

    fn render_running(&self, running: &TestStatus, cx: &mut Context<Self>) -> Div {
        let fraction = running.fraction();
        let left = if running.is_stopping {
            "Stopping…".to_string()
        } else if fraction < 0.1 {
            "You can leave this page.".to_string()
        } else {
            let elapsed = running.started.elapsed().as_secs_f32();
            let minutes = (elapsed / fraction * (1. - fraction) / 60.).ceil().max(1.);
            format!("About {minutes:.0} min left. You can leave this page.")
        };
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        v_flex()
                            .child(
                                Headline::new(format!("Testing {}", running.plan.model))
                                    .size(HeadlineSize::XSmall),
                            )
                            .child(hint(left)),
                    )
                    .child(
                        Button::new("stop-speed-test", "Stop")
                            .style(ButtonStyle::Outlined)
                            .disabled(running.is_stopping)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.tests.update(cx, |tests, cx| tests.stop(cx))
                            })),
                    ),
            )
            .child(ProgressBar::new("speed-test-progress", fraction, 1., cx))
            .child(
                h_flex().items_start().gap_6().children(
                    running
                        .plan
                        .engines
                        .iter()
                        .zip(&running.engines)
                        .map(|(engine, progress)| {
                            render_engine_progress(*engine, progress, &running.plan.tests, cx)
                        }),
                ),
            )
            .child(hint(
                "Only one engine is in memory at a time. Each test runs 3 times and the middle result counts.",
            ))
    }

    fn render_advice(&self, test: &SpeedTest, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let current = self.store.read(cx).chosen_engine(&test.model, cx);
        let mut cards = Vec::new();
        if let Some(winner) = test.winner() {
            let engine = engine_by_name(&winner.engine);
            let mut details = advantages(test, winner);
            if engine == Some(OtherEngine::Basalt) {
                details.push_str(" It used another model file, so try the answers too.");
            }
            if engine == current {
                details.push_str(" You already use it.");
            }
            let is_switching = self.wanted_engine.is_some();
            let offers_switch = engine != current && !self.hides_advice;
            let model = test.model.clone();
            cards.push(
                card(
                    format!("{} is the fastest for {}", winner.engine, test.model),
                    details,
                    None,
                    h_flex().gap_2().when(offers_switch, |this| {
                        this.child(
                            Button::new(
                                "use-fastest-engine",
                                format!("Use {} for This Model", winner.engine),
                            )
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .disabled(is_switching)
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.use_engine(model.clone(), engine, cx),
                            )),
                        )
                        .child(
                            Button::new("keep-engine", format!("Keep {}", engine_name(current)))
                                .style(ButtonStyle::Outlined)
                                .disabled(is_switching)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hides_advice = true;
                                    cx.notify();
                                })),
                        )
                    }),
                    cx,
                )
                .into_any_element(),
            );
        } else if test
            .results
            .iter()
            .filter(|result| result.error.is_none())
            .count()
            > 1
        {
            cards.push(
                card(
                    format!("No clear winner for {}", test.model),
                    "The engines are less than 3% apart, so you can keep the one you have.",
                    None,
                    div(),
                    cx,
                )
                .into_any_element(),
            );
        }
        let some_have_tools = test.results.iter().any(|result| result.has_tools);
        for result in &test.results {
            let (title, details) = if let Some(error) = &result.error {
                (
                    format!("{} couldn't finish the test", result.engine),
                    error.clone(),
                )
            } else if some_have_tools && !result.has_tools {
                (
                    format!("{} can't use tools with this model", result.engine),
                    "The agent couldn't read or change files with it.".to_string(),
                )
            } else {
                continue;
            };
            let log = engine_by_name(&result.engine)
                .filter(|_| result.error.is_some())
                .map(OtherEngine::log);
            cards.push(
                card(
                    title,
                    details,
                    Some(IconName::Warning),
                    div().children(log.map(|log| {
                        Button::new(format!("show-log-{}", result.engine), "Show Log")
                            .style(ButtonStyle::Outlined)
                            .on_click(move |_, _, cx| cx.open_with_system(&log))
                    })),
                    cx,
                )
                .into_any_element(),
            );
        }
        cards
    }

    fn render_result(&self, test: &SpeedTest, cx: &mut Context<Self>) -> Div {
        let advice = self.render_advice(test, cx);
        let results = &test.results;
        let header = table_row(cx)
            .child(div().w_64().flex_none())
            .children(results.iter().map(|result| {
                cell().child(Headline::new(result.engine.clone()).size(HeadlineSize::XSmall))
            }));
        let facts =
            |title: &'static str, unit: &'static str, value: fn(&EngineResult) -> String| {
                table_row(cx)
                    .child(row_title(title, unit))
                    .children(results.iter().map(|result| {
                        let has_result = result.error.is_none();
                        cell().child(if has_result {
                            Label::new(value(result))
                        } else {
                            Label::new("No result").color(Color::Muted)
                        })
                    }))
            };
        let writing =
            |title, unit, test| bars(title, unit, results, test, false, cx, |speed| speed.writing);
        let has = |test: Test| {
            results
                .iter()
                .any(|result| result.speeds.contains_key(&test))
        };
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .justify_between()
                    .child(hint(format!(
                        "{}, tested {} with a context of {} tokens",
                        test.model,
                        when(test.finished),
                        test.context
                    )))
                    .child(
                        Button::new("new-speed-test", "New Test")
                            .style(ButtonStyle::Outlined)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.view = View::Choose;
                                cx.notify();
                            })),
                    ),
            )
            .children(advice)
            .child(
                v_flex()
                    .child(header)
                    .child(facts("Model file", "", |result| result.model_file.clone()))
                    .when(has(Test::ShortChat), |this| {
                        this.child(writing(
                            "Writing, one short chat",
                            "Tokens per second, more is better",
                            Test::ShortChat,
                        ))
                    })
                    .when(has(Test::LongChat), |this| {
                        this.child(writing(
                            "Writing, one long chat",
                            "Tokens per second, more is better",
                            Test::LongChat,
                        ))
                    })
                    .when(has(Test::FourChats), |this| {
                        this.child(writing(
                            "Writing, four chats at once",
                            "Tokens per second together",
                            Test::FourChats,
                        ))
                    })
                    .when(has(Test::LongChat), |this| {
                        this.child(bars(
                            "Reading, one long chat",
                            "Tokens per second, more is better",
                            results,
                            Test::LongChat,
                            false,
                            cx,
                            |speed| speed.reading,
                        ))
                        .child(bars(
                            "Wait for the first word",
                            "Long chat, seconds, less is better",
                            results,
                            Test::LongChat,
                            true,
                            cx,
                            |speed| speed.first_word,
                        ))
                    })
                    .child(facts("Memory", "Graphics card + normal memory", |result| {
                        describe_memory(result.memory)
                    }))
                    .child(facts("Loading the model", "Seconds", |result| {
                        format!("{:.0}", result.load_seconds.max(1.))
                    })),
            )
            .child(hint("Less than 3% difference counts as the same."))
    }

    fn render_history(&self, cx: &mut Context<Self>) -> Option<Div> {
        let tests = self.tests.read(cx);
        let rows = tests
            .history()
            .iter()
            .enumerate()
            .filter(|(index, _)| self.view != View::Result(*index))
            .map(|(index, test)| {
                h_flex()
                    .py_2()
                    .gap_3()
                    .justify_between()
                    .border_t_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_3()
                            .child(
                                Button::new(
                                    format!("earlier-speed-test-{index}"),
                                    test.model.clone(),
                                )
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.show_result(index, cx)),
                                ),
                            )
                            .child(hint(summary(test))),
                    )
                    .child(hint(when(test.finished)))
            })
            .collect::<Vec<_>>();
        (!rows.is_empty()).then(|| section("Earlier tests", cx).children(rows))
    }
}

impl Render for SpeedTestTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tests = self.tests.clone();
        let error = tests.read(cx).error().cloned();
        let running = match tests.read(cx).phase() {
            Phase::Running(running) => Some(running.status.clone()),
            _ => None,
        };
        let content = if let Some(running) = running {
            self.render_running(&running, cx)
        } else {
            let result = match self.view {
                View::Choose => None,
                View::Result(index) => tests.read(cx).history().get(index).cloned(),
            };
            let content = match result {
                Some(test) => self.render_result(&test, cx),
                None => self.render_choose(window, cx),
            };
            content.children(self.render_history(cx).map(|history| history.pt_4()))
        };
        v_flex()
            .w_full()
            .max_w(rems(68.))
            .py_4()
            .gap_4()
            .children(error.map(|error| {
                Banner::new()
                    .severity(Severity::Error)
                    .child(Label::new(error))
            }))
            .child(content)
    }
}

/// A guess for a graphics card, because it depends on the model.
fn minutes(test: Test) -> u64 {
    match test {
        Test::ShortChat => 1,
        Test::LongChat => 3,
        Test::FourChats => 2,
    }
}

fn basalt_hint(model: &str) -> SharedString {
    let Some(pack) = pack_for(model) else {
        return SharedString::default();
    };
    let own = format!(
        "Uses its own file: {}, {} GB.",
        pack.compression, pack.gigabytes
    );
    let bits = compression_of(model).and_then(|compression| {
        compression
            .chars()
            .find_map(|character| character.to_digit(10))
            .map(|bits| (bits, compression))
    });
    match bits {
        Some((5..=8, compression)) => format!(
            "{own} Compressed more than {compression}, so answers can be a bit less accurate."
        ),
        _ => own,
    }
    .into()
}

fn choice_row<V: 'static>(
    title: &'static str,
    description: SharedString,
    is_chosen: bool,
    is_disabled: bool,
    end: Option<SharedString>,
    cx: &mut Context<V>,
    on_toggle: impl Fn(&mut V, &mut Context<V>) + 'static,
) -> Div {
    h_flex()
        .py_3()
        .gap_3()
        .border_t_1()
        .border_color(cx.theme().colors().border_variant)
        .child(
            Checkbox::new(
                SharedString::from(format!("speed-test-{title}")),
                is_chosen.into(),
            )
            .disabled(is_disabled)
            .on_click(cx.listener(move |this, _, _, cx| on_toggle(this, cx))),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(Label::new(title).color(if is_disabled {
                    Color::Muted
                } else {
                    Color::Default
                }))
                .child(hint(description)),
        )
        .children(end.map(hint))
}

fn notice(title: String, details: &'static str, actions: impl IntoElement) -> Banner {
    Banner::new()
        .severity(Severity::Warning)
        .child(v_flex().child(Label::new(title)).child(hint(details)))
        .action_slot(actions)
}

fn card(
    title: String,
    details: impl Into<SharedString>,
    icon: Option<IconName>,
    actions: impl IntoElement,
    cx: &App,
) -> Div {
    h_flex()
        .p_3()
        .gap_3()
        .border_1()
        .border_color(cx.theme().colors().border_variant)
        .bg(cx.theme().colors().elevated_surface_background.opacity(0.5))
        .rounded_md()
        .children(icon.map(|icon| Icon::new(icon).size(IconSize::Small).color(Color::Warning)))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(Label::new(title))
                .child(hint(details)),
        )
        .child(div().flex_none().child(actions))
}

fn table_row(cx: &App) -> Div {
    h_flex()
        .py_2()
        .gap_4()
        .border_b_1()
        .border_color(cx.theme().colors().border_variant)
}

fn cell() -> Div {
    h_flex().flex_1().min_w_0().gap_2()
}

fn row_title(title: &'static str, unit: &'static str) -> Div {
    v_flex()
        .w_64()
        .flex_none()
        .child(Label::new(title))
        .when(!unit.is_empty(), |this| this.child(hint(unit)))
}

fn bars(
    title: &'static str,
    unit: &'static str,
    results: &[EngineResult],
    test: Test,
    less_is_better: bool,
    cx: &App,
    value: fn(&local_engines::speed_test::Speed) -> f64,
) -> Div {
    let values = results
        .iter()
        .map(|result| result.speeds.get(&test).map(value))
        .collect::<Vec<_>>();
    let largest = values.iter().flatten().copied().fold(0., f64::max);
    let best = best(&values, less_is_better);
    table_row(cx)
        .child(row_title(title, unit))
        .children(values.into_iter().enumerate().map(|(index, value)| {
            let Some(value) = value else {
                return cell().child(Label::new("No result").color(Color::Muted));
            };
            let is_best = best == Some(index);
            let share = if largest > 0. { value / largest } else { 0. };
            let status = cx.theme().status();
            cell()
                .child(
                    div()
                        .flex_1()
                        .max_w_40()
                        .h_2()
                        .rounded_sm()
                        .bg(cx.theme().colors().element_background)
                        .child(
                            div()
                                .h_full()
                                .rounded_sm()
                                .w(relative(share as f32))
                                .bg(if is_best { status.success } else { status.info }),
                        ),
                )
                .child(
                    Label::new(format_speed(value))
                        .color(if is_best {
                            Color::Success
                        } else {
                            Color::Default
                        })
                        .when(is_best, |label| label.weight(gpui::FontWeight::BOLD)),
                )
        }))
}

fn render_engine_progress(
    engine: Option<OtherEngine>,
    progress: &EngineProgress,
    tests: &[Test],
    cx: &App,
) -> Div {
    let line = |icon: Option<(IconName, Color)>, title: &'static str, end: String| {
        let is_waiting = icon.is_none();
        h_flex()
            .py_2()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().colors().border_variant)
            .child(div().w_4().flex_none().children(
                icon.map(|(icon, color)| Icon::new(icon).size(IconSize::Small).color(color)),
            ))
            .child(div().flex_1().child(Label::new(title).color(if is_waiting {
                Color::Muted
            } else {
                Color::Default
            })))
            .child(hint(end))
    };
    let done = Some((IconName::Check, Color::Success));
    let busy = Some((IconName::Clock, Color::Accent));
    v_flex()
        .flex_1()
        .min_w_0()
        .child(Headline::new(engine_name(engine)).size(HeadlineSize::XSmall))
        .child(match progress.load_seconds {
            Some(seconds) => line(done, "Load the model", format!("{seconds:.0} s")),
            None => line(
                busy.filter(|_| progress.is_loading),
                "Load the model",
                String::new(),
            ),
        })
        .children(tests.iter().map(|test| {
            if let Some(speed) = progress.results.get(test) {
                line(
                    done,
                    test.name(),
                    format!("{} tokens/s", format_speed(*speed)),
                )
            } else if let Some((_, run)) = progress.running.filter(|(running, _)| running == test) {
                line(
                    busy,
                    test.name(),
                    format!("Run {run} of {}", local_engines::speed_test::RUNS),
                )
            } else {
                line(None, test.name(), String::new())
            }
        }))
        .children(progress.error.clone().map(|error| {
            div().pt_2().child(
                Label::new(error)
                    .size(LabelSize::Small)
                    .color(Color::Warning),
            )
        }))
}

fn format_speed(value: f64) -> String {
    if value < 20. {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    }
}

fn describe_memory(memory: Memory) -> String {
    let gigabytes = |bytes: u64| {
        let value = bytes as f64 / GIB;
        if value < 10. {
            format!("{value:.1}")
        } else {
            format!("{value:.0}")
        }
    };
    match memory.graphics {
        Some(graphics) => format!("{} + {} GB", gigabytes(graphics), gigabytes(memory.system)),
        None => format!("{} GB, shared", gigabytes(memory.system)),
    }
}

/// How much faster the winner is, and where it isn't.
fn advantages(test: &SpeedTest, winner: &EngineResult) -> String {
    let mut sentences = Vec::new();
    for (kind, name) in [
        (Test::ShortChat, "one short chat"),
        (Test::LongChat, "one long chat"),
        (Test::FourChats, "four chats at once"),
    ] {
        let Some(own) = winner.speeds.get(&kind) else {
            continue;
        };
        let other = test
            .results
            .iter()
            .filter(|result| result.engine != winner.engine && result.error.is_none())
            .filter_map(|result| Some((result, result.speeds.get(&kind)?.writing)))
            .max_by(|(_, left), (_, right)| left.total_cmp(right));
        let Some((other, speed)) = other.filter(|(_, speed)| *speed > 0.) else {
            continue;
        };
        let percent = (own.writing / speed - 1.) * 100.;
        sentences.push(if percent >= 3. {
            format!("{percent:.0}% faster with {name}.")
        } else if percent <= -3. {
            let percent = (speed / own.writing - 1.) * 100.;
            format!("With {name}, {} is {percent:.0}% faster.", other.engine)
        } else {
            format!("The same as {} with {name}.", other.engine)
        });
    }
    sentences.join(" ")
}

/// For example "llama.cpp 41, Ollama 43 tokens/s".
pub(crate) fn summary(test: &SpeedTest) -> String {
    let speeds = test
        .results
        .iter()
        .filter_map(|result| {
            let speed = Test::ALL
                .iter()
                .find_map(|test| result.speeds.get(test))?
                .writing;
            Some(format!("{} {}", result.engine, format_speed(speed)))
        })
        .collect::<Vec<_>>();
    if speeds.is_empty() {
        "No result".into()
    } else {
        format!("{} tokens/s", speeds.join(", "))
    }
}

/// For example "43 tokens/s with Ollama, tested yesterday".
pub(crate) fn speed_of_engine(test: &SpeedTest, engine: Option<OtherEngine>) -> Option<String> {
    let result = test
        .results
        .iter()
        .find(|result| result.engine == engine_name(engine))?;
    let speed = Test::ALL
        .iter()
        .find_map(|test| result.speeds.get(test))?
        .writing;
    Some(format!(
        "{} tokens/s with {}, tested {}",
        format_speed(speed),
        result.engine,
        when(test.finished)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use local_engines::speed_test::Speed;

    pub fn result(engine: &str, short: f64, four: f64) -> EngineResult {
        let speed = |writing| Speed {
            writing,
            reading: 1000.,
            first_word: 1.,
        };
        EngineResult {
            engine: engine.into(),
            version: None,
            model_file: "Q6_K_XL, 31 GB".into(),
            load_seconds: 14.,
            memory: Memory::default(),
            speeds: [
                (Test::ShortChat, speed(short)),
                (Test::FourChats, speed(four)),
            ]
            .into_iter()
            .collect(),
            has_tools: true,
            error: None,
        }
    }

    #[test]
    fn tells_where_the_winner_is_better() {
        let test = SpeedTest {
            model: "model".into(),
            finished: 0,
            context: 65_536,
            graphics_card: None,
            results: vec![result("llama.cpp", 40., 72.), result("Ollama", 42., 66.)],
        };
        let winner = test.winner().unwrap();
        assert_eq!(winner.engine, "Ollama");
        assert_eq!(
            advantages(&test, winner),
            "5% faster with one short chat. With four chats at once, llama.cpp is 9% faster."
        );
        assert_eq!(summary(&test), "llama.cpp 40, Ollama 42 tokens/s");
    }

    #[test]
    fn warns_that_basalt_compresses_more() {
        assert!(basalt_hint("Qwen4-35B-A3B-UD-Q6_K_XL").contains("less accurate"));
        assert!(!basalt_hint("Qwen4-35B-A3B-Q4_K_M").contains("less accurate"));
    }
}
