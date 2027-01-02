use gpui::{Entity, PromptLevel, SharedString};
use local_engines::{OtherEngine, packs::PACKS};
use ui::{Indicator, ProgressBar, TintColor, prelude::*};

use crate::{
    local_models::{EngineState, LocalModelStore},
    local_other_engines::{EngineStatus, Job, OtherEngines},
    local_server_ui::{hint, row, section},
};

/// The list of engines on the Server tab.
pub(crate) struct EnginesSection {
    store: Entity<LocalModelStore>,
    engines: Entity<OtherEngines>,
    shows_basalt: bool,
    _subscriptions: [gpui::Subscription; 2],
}

impl EnginesSection {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let store = LocalModelStore::global(cx);
        let engines = OtherEngines::global(cx);
        Self {
            _subscriptions: [
                cx.observe(&store, |_, _, cx| cx.notify()),
                cx.observe(&engines, |_, _, cx| cx.notify()),
            ],
            store,
            engines,
            shows_basalt: false,
        }
    }

    /// Whether the page about Basalt takes the place of the settings.
    pub fn shows_basalt(&self) -> bool {
        self.shows_basalt
    }

    fn confirm_uninstall(
        &mut self,
        engine: OtherEngine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let details = match engine {
            OtherEngine::Basalt => {
                "This also deletes its own model files. Its models go back to llama.cpp."
            }
            OtherEngine::Ollama => {
                "Your model files stay. Models that use it go back to llama.cpp."
            }
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Uninstall {}?", engine.name()),
            Some(details),
            &["Uninstall", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                this.update(cx, |this, cx| {
                    this.engines
                        .update(cx, |engines, cx| engines.uninstall(engine, cx))
                })
                .ok();
            }
        })
        .detach();
    }

    fn render_engine(&self, engine: OtherEngine, cx: &mut Context<Self>) -> Div {
        let engines = self.engines.read(cx);
        let job = Job::Engine(engine);
        let status = engines.status(engine);
        let progress = engines.progress(job);
        let is_testing = self.store.read(cx).is_testing();
        let about = match engine {
            OtherEngine::Basalt => {
                "For newer NVIDIA chips: RTX 50 and RTX Spark. Needs its own model files."
            }
            OtherEngine::Ollama => "Built on llama.cpp. Uses the models you already have.",
        };
        let description = match &status {
            EngineStatus::Checking => SharedString::from(about),
            EngineStatus::Unavailable(reason) => reason.clone(),
            EngineStatus::NotInstalled => format!(
                "{about} Downloads {}.",
                crate::local_agents_ui::format_size(engine.download_size())
            )
            .into(),
            EngineStatus::Installed => format!("{about} Version {}.", engine.version()).into(),
        };
        let control = if let Some(progress) = progress {
            render_job(&self.engines, job, progress, cx)
        } else {
            match status {
                EngineStatus::Checking | EngineStatus::Unavailable(_) => div(),
                EngineStatus::NotInstalled => div().child(
                    Button::new(
                        format!("install-{}", engine.id()),
                        match engine {
                            OtherEngine::Basalt => "Install…",
                            OtherEngine::Ollama => "Install",
                        },
                    )
                    .style(ButtonStyle::Tinted(TintColor::Accent))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if engine == OtherEngine::Basalt {
                            this.shows_basalt = true;
                            cx.notify();
                        } else {
                            this.engines
                                .update(cx, |engines, cx| engines.install(engine, cx))
                        }
                    })),
                ),
                EngineStatus::Installed => div().child(
                    Button::new(format!("uninstall-{}", engine.id()), "Uninstall")
                        .style(ButtonStyle::Outlined)
                        .disabled(is_testing)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.confirm_uninstall(engine, window, cx)
                        })),
                ),
            }
        };
        row(engine.name(), description, control, cx)
    }

    fn render_basalt(&self, cx: &mut Context<Self>) -> Div {
        let engine = OtherEngine::Basalt;
        let files = PACKS
            .iter()
            .map(|pack| format!("{} is {} GB", pack.model, pack.gigabytes))
            .collect::<Vec<_>>()
            .join(", ");
        let point = |good: bool, title: &'static str, details: SharedString| {
            h_flex()
                .py_3()
                .gap_3()
                .border_t_1()
                .border_color(cx.theme().colors().border_variant)
                .child(if good {
                    Icon::new(IconName::Check)
                        .size(IconSize::Small)
                        .color(Color::Success)
                } else {
                    Icon::new(IconName::Warning)
                        .size(IconSize::Small)
                        .color(Color::Warning)
                })
                .child(v_flex().child(Label::new(title)).child(hint(details)))
        };
        v_flex()
            .child(Headline::new(engine.name()).size(HeadlineSize::XSmall))
            .child(div().pb_3().child(hint(format!(
                "Version {}, free and open source. Downloads {}.",
                engine.version(),
                crate::local_agents_ui::format_size(engine.download_size())
            ))))
            .child(point(
                true,
                "Made for this kind of chip",
                "Its makers measure higher speeds than with llama.cpp. Test it on your own PC."
                    .into(),
            ))
            .child(point(
                false,
                "Needs its own model files",
                format!("{files}. Your other files stay for llama.cpp.").into(),
            ))
            .child(point(
                false,
                "Runs fewer models",
                "All other models stay on llama.cpp.".into(),
            ))
            .child(point(
                false,
                "Brings its own Python",
                "Zed keeps everything in its own folder and removes it when you uninstall Basalt."
                    .into(),
            ))
            .child(
                h_flex()
                    .pt_3()
                    .gap_2()
                    .child(
                        Button::new("confirm-install-basalt", "Install Basalt")
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.shows_basalt = false;
                                this.engines
                                    .update(cx, |engines, cx| engines.install(engine, cx));
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("cancel-install-basalt", "Cancel")
                            .style(ButtonStyle::Outlined)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.shows_basalt = false;
                                cx.notify();
                            })),
                    ),
            )
    }
}

impl Render for EnginesSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.shows_basalt {
            return self.render_basalt(cx);
        }
        let store = self.store.read(cx);
        let is_running = store.owns_engine() && matches!(store.engine(), EngineState::Router(_));
        section("Engines", cx)
            .child(div().pb_2().child(hint(
                "Zed installs them in its own folder, and keeps one of them in memory at a time.",
            )))
            .child(row(
                "llama.cpp",
                "Runs all models, unless you choose another engine in the settings of a model.",
                h_flex().gap_2().when(is_running, |this| {
                    this.child(Indicator::dot().color(Color::Success))
                        .child(Label::new("Running").size(LabelSize::Small))
                }),
                cx,
            ))
            .children(OtherEngine::ALL.map(|engine| self.render_engine(engine, cx)))
    }
}

/// The progress of a download, with a button to stop it.
pub(crate) fn render_job(
    engines: &Entity<OtherEngines>,
    job: Job,
    (text, fraction): (SharedString, Option<f32>),
    cx: &App,
) -> Div {
    let id = match job {
        Job::Engine(engine) => engine.id(),
        Job::Pack(file) => file,
    };
    if text.is_empty() {
        return div().child(hint("Removing…"));
    }
    let engines = engines.clone();
    h_flex()
        .gap_2()
        .child(hint(text))
        .when_some(fraction, |this, fraction| {
            this.child(div().w_32().child(ProgressBar::new(
                format!("progress-{id}"),
                fraction,
                1.,
                cx,
            )))
        })
        .child(
            Button::new(format!("cancel-{id}"), "Cancel")
                .style(ButtonStyle::Outlined)
                .on_click(move |_, _, cx| {
                    engines.update(cx, |engines, cx| engines.cancel(job, cx))
                }),
        )
}
