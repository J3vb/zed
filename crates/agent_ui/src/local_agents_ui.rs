use std::time::Duration;

use collections::{HashMap, HashSet};
use editor::Editor;
use gpui::{ClickEvent, Entity, EventEmitter, Focusable, PromptLevel, ScrollHandle, Task};
use language_model::{LanguageModel, LanguageModelRegistry};
use language_models::provider::llama_cpp::{LlamaCppLanguageModelProvider, PROVIDER_ID};
use llama_cpp::{ModelAction, ModelEntry};
use local_engines::{OtherEngine, packs::pack_for};
use settings::{LlamaCppModelSettingsContent, SettingsStore};
use ui::{
    Banner, ProgressBar, TintColor, ToggleButtonGroup, ToggleButtonGroupSize,
    ToggleButtonGroupStyle, ToggleButtonSimple, Tooltip, WithScrollbar, prelude::*,
};
use workspace::{
    Workspace,
    item::{Item, ItemEvent},
};

use crate::local_engine::ProgramSource;
use crate::local_engines_ui::render_job;
use crate::local_models::{
    EngineState, Fit, Hardware, HubModel, LocalModelStore, ModelState, ModelVersion,
    default_version, fetch_versions, search_hub, update_llama_cpp_settings,
};
use crate::local_other_engines::{Job, OtherEngines};
use crate::local_server_ui::{
    INSTALL_HINT, LocalServerSettings, choices, hint, install_button, install_controls,
    install_status, row as settings_row,
};
use crate::local_speed_test::{SpeedTests, engine_name};
use crate::local_speed_test_ui::{SpeedTestTab, speed_of_engine, summary};
use crate::ui::registry::{self, RegistryAction, RegistryPage};

const TITLE: &str = "Local Agents";
const LLAMA_CPP_DOCS_URL: &str =
    "https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md";
const DEFAULT_TAG: &str = "Q4_K_M";
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
const BYTES_PER_GB: f64 = 1_000_000_000.;
const CONTEXT_CHOICES: [(u64, &str); 6] = [
    (32_768, "32K"),
    (65_536, "64K"),
    (131_072, "128K"),
    (262_144, "256K"),
    (524_288, "512K"),
    (1_048_576, "1M"),
];
/// Offered while the largest context of a model is unknown.
const USUAL_MAX_CONTEXT: u64 = 262_144;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Models,
    Server,
    SpeedTest,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalFilter {
    All,
    Installed,
    NotInstalled,
    Fits,
}

enum HubState {
    Loading,
    Loaded(Vec<HubModel>),
    Failed(SharedString),
}

enum VersionsState {
    Loading { install: bool, _task: Task<()> },
    Loaded(Vec<ModelVersion>),
    Failed(SharedString),
}

/// One card: a Hugging Face repository, a model already on the server, or both.
struct Row {
    repository: String,
    hub_model: Option<HubModel>,
    installed: Vec<ModelEntry>,
}

pub struct LocalAgentsPage {
    store: Entity<LocalModelStore>,
    tab: Tab,
    server_settings: Entity<LocalServerSettings>,
    server_scroll_handle: ScrollHandle,
    engines: Entity<OtherEngines>,
    speed_tests: Entity<SpeedTests>,
    speed_test_tab: Entity<SpeedTestTab>,
    speed_test_scroll_handle: ScrollHandle,
    /// Models whose settings are shown.
    open_settings: HashSet<String>,
    query_editor: Entity<Editor>,
    filter: LocalFilter,
    hub: HubState,
    search_task: Option<Task<()>>,
    versions: HashMap<String, VersionsState>,
    selected_tags: HashMap<String, String>,
    expanded: HashSet<String>,
    scroll_handle: ScrollHandle,
    _subscriptions: Vec<gpui::Subscription>,
}

impl LocalAgentsPage {
    /// Creates the page with up-to-date information about the server and this computer.
    pub fn open(window: &mut Window, cx: &mut App) -> Entity<Self> {
        Self::refresh(cx);
        cx.new(|cx| Self::new(window, cx))
    }

    pub fn open_in_workspace(
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        if workspace.full_area_enabled() {
            if workspace.page::<Self>().is_some() {
                Self::refresh(cx);
            } else {
                let page = Self::open(window, cx);
                workspace.show_page(page, window, cx);
            }
            return;
        }
        let existing = workspace
            .active_pane()
            .read(cx)
            .items()
            .find_map(|item| item.downcast::<Self>());
        if let Some(existing) = existing {
            Self::refresh(cx);
            workspace.activate_item(&existing, true, true, window, cx);
        } else {
            let page = Self::open(window, cx);
            workspace.add_item_to_active_pane(Box::new(page), None, true, window, cx);
        }
    }

    pub fn refresh(cx: &mut App) {
        LocalModelStore::global(cx).update(cx, |store, cx| {
            store.detect_hardware(cx);
            store.detect_program(cx);
            store.retry(cx);
        });
        OtherEngines::global(cx).update(cx, |engines, cx| engines.detect(cx));
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = LocalModelStore::global(cx);
        let engines = OtherEngines::global(cx);
        let speed_tests = SpeedTests::global(cx);
        let query_editor = cx.new(|cx| {
            let mut input = Editor::single_line(window, cx);
            input.set_placeholder_text("Search models on Hugging Face…", window, cx);
            input
        });
        let subscriptions = vec![
            cx.subscribe(&query_editor, |this, _, event, cx| {
                if matches!(event, editor::EditorEvent::Edited { .. }) {
                    this.scroll_handle.set_offset(Default::default());
                    this.search(SEARCH_DEBOUNCE, cx);
                }
            }),
            cx.observe(&store, |_, _, cx| cx.notify()),
            cx.observe(&engines, |_, _, cx| cx.notify()),
            cx.observe(&speed_tests, |_, _, cx| cx.notify()),
            cx.observe_global::<SettingsStore>(|_, cx| cx.notify()),
        ];
        let mut this = Self {
            store,
            tab: Tab::Models,
            server_settings: cx.new(|cx| LocalServerSettings::new(window, cx)),
            server_scroll_handle: ScrollHandle::new(),
            engines,
            speed_tests,
            speed_test_tab: cx.new(SpeedTestTab::new),
            speed_test_scroll_handle: ScrollHandle::new(),
            open_settings: HashSet::default(),
            query_editor,
            filter: LocalFilter::All,
            hub: HubState::Loading,
            search_task: None,
            versions: HashMap::default(),
            selected_tags: HashMap::default(),
            expanded: HashSet::default(),
            scroll_handle: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.search(Duration::ZERO, cx);
        this
    }

    fn query(&self, cx: &App) -> String {
        self.query_editor.read(cx).text(cx).trim().to_string()
    }

    fn search(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let http_client = cx.http_client();
        if !matches!(self.hub, HubState::Loaded(_)) {
            self.hub = HubState::Loading;
        }
        self.search_task = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let result = search_hub(http_client.as_ref(), &query).await;
            this.update(cx, |this, cx| {
                this.hub = match result {
                    Ok(models) => HubState::Loaded(models),
                    Err(error) => HubState::Failed(format!("{error:#}").into()),
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn load_versions(&mut self, repository: &str, install: bool, cx: &mut Context<Self>) {
        match self.versions.get_mut(repository) {
            Some(VersionsState::Loading {
                install: install_after,
                ..
            }) => {
                *install_after |= install;
                return;
            }
            Some(VersionsState::Loaded(_)) => {
                if install {
                    self.install_default(repository, cx);
                }
                return;
            }
            Some(VersionsState::Failed(_)) | None => {}
        }
        let http_client = cx.http_client();
        let task = cx.spawn({
            let repository = repository.to_string();
            async move |this, cx| {
                let result = fetch_versions(http_client.as_ref(), &repository).await;
                this.update(cx, |this, cx| {
                    let install = matches!(
                        this.versions.get(&repository),
                        Some(VersionsState::Loading { install: true, .. })
                    );
                    let state = match result {
                        Ok(versions) => VersionsState::Loaded(versions),
                        Err(error) => VersionsState::Failed(format!("{error:#}").into()),
                    };
                    if matches!(state, VersionsState::Failed(_)) {
                        this.expanded.insert(repository.clone());
                    }
                    this.versions.insert(repository.clone(), state);
                    if install {
                        this.install_default(&repository, cx);
                    }
                    cx.notify();
                })
                .ok();
            }
        });
        self.versions.insert(
            repository.to_string(),
            VersionsState::Loading {
                install,
                _task: task,
            },
        );
        cx.notify();
    }

    /// Installs the version that suits this computer, or shows the versions
    /// when there is none.
    fn install_default(&mut self, repository: &str, cx: &mut Context<Self>) {
        let Some(VersionsState::Loaded(versions)) = self.versions.get(repository) else {
            return;
        };
        let store = self.store.read(cx);
        let hardware = store.hardware();
        let installable = default_version(versions, hardware).filter(|version| {
            hardware.is_none_or(|hardware| hardware.fit(version.size) != Fit::TooBig)
        });
        let Some(version) = installable else {
            self.expanded.insert(repository.to_string());
            cx.notify();
            return;
        };
        let tag = version.tag.clone();
        self.selected_tags
            .insert(repository.to_string(), tag.clone());
        self.run(ModelAction::Download, format!("{repository}:{tag}"), cx);
    }

    fn run(&mut self, action: ModelAction, model: String, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.run(action, model, cx));
    }

    fn confirm_remove(&mut self, model: String, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Remove {model}?"),
            Some("This deletes the downloaded files. You can download them again later."),
            &["Remove", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                this.update(cx, |this, cx| this.run(ModelAction::Remove, model, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn rows(&self, cx: &App) -> Vec<Row> {
        let store = self.store.read(cx);
        let hub_models = match &self.hub {
            HubState::Loaded(models) => models.as_slice(),
            _ => &[],
        };
        let query = self.query(cx).to_lowercase();

        let mut rows = Vec::<Row>::new();
        for entry in store.engine().entries() {
            let repository = repository_of(&entry.id);
            if let Some(row) = rows.iter_mut().find(|row| row.repository == repository) {
                row.installed.push(entry.clone());
            } else {
                rows.push(Row {
                    repository: repository.to_string(),
                    hub_model: hub_models
                        .iter()
                        .find(|model| model.id == repository)
                        .cloned(),
                    installed: vec![entry.clone()],
                });
            }
        }
        rows.retain(|row| {
            row.hub_model.is_some() || row.repository.to_lowercase().contains(&query)
        });
        for model in hub_models {
            if !rows.iter().any(|row| row.repository == model.id) {
                rows.push(Row {
                    repository: model.id.clone(),
                    hub_model: Some(model.clone()),
                    installed: Vec::new(),
                });
            }
        }
        rows.retain(|row| {
            let installed = row.installed.iter().any(ModelEntry::is_downloaded);
            match self.filter {
                LocalFilter::All => true,
                LocalFilter::Installed => installed,
                LocalFilter::NotInstalled => !installed,
                LocalFilter::Fits => {
                    let tag = self.selected_tag(row, store.hardware());
                    self.size_of(row, tag.as_deref())
                        .zip(store.hardware())
                        .is_some_and(|((size, _), hardware)| hardware.fit(size) == Fit::Fits)
                }
            }
        });
        rows
    }

    /// The version a card acts on: the chosen one, else the installed one, else
    /// the one Install would pick. Absent while the versions are unknown.
    fn selected_tag(&self, row: &Row, hardware: Option<&Hardware>) -> Option<String> {
        if let Some(tag) = self.selected_tags.get(&row.repository) {
            return Some(tag.clone());
        }
        if let Some(entry) = row.installed.first() {
            return tag_of(&entry.id).map(ToString::to_string);
        }
        match self.versions.get(&row.repository) {
            Some(VersionsState::Loaded(versions)) => {
                default_version(versions, hardware).map(|version| version.tag.clone())
            }
            _ => None,
        }
    }

    /// The download size of a version, and whether it is an estimate.
    fn size_of(&self, row: &Row, tag: Option<&str>) -> Option<(u64, bool)> {
        if let Some(VersionsState::Loaded(versions)) = self.versions.get(&row.repository)
            && let Some(version) = versions
                .iter()
                .find(|version| Some(version.tag.as_str()) == tag)
        {
            return Some((version.size, false));
        }
        if tag.is_some_and(|tag| tag != DEFAULT_TAG) {
            return None;
        }
        let size = row.hub_model.as_ref()?.estimated_size()?;
        Some((size, true))
    }

    fn render_card(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let hardware = store.hardware();
        let repository = SharedString::from(row.repository.clone());
        let tag = self.selected_tag(row, hardware);
        let entry = row
            .installed
            .iter()
            .find(|entry| tag_of(&entry.id) == tag.as_deref());
        let size = self.size_of(row, tag.as_deref());
        let fit = size
            .zip(hardware)
            .map(|((size, _), hardware)| hardware.fit(size));
        let failed = entry
            .and_then(|entry| entry.status.as_ref())
            .is_some_and(|status| status.failed);
        let gated = row.hub_model.as_ref().is_some_and(HubModel::is_gated);
        let is_expanded = self.expanded.contains(&row.repository);
        let from_hub = is_hub_repository(&row.repository);

        let title = h_flex()
            .min_w_0()
            .gap_2()
            .child(
                Icon::new(IconName::AiLlamaCpp)
                    .size(IconSize::Medium)
                    .color(Color::Muted),
            )
            .child(Headline::new(display_name(&row.repository)).size(HeadlineSize::Small))
            .when_some(size, |this, (size, estimated)| {
                let size = format_size(size);
                this.child(
                    Label::new(if estimated { format!("~{size}") } else { size })
                        .color(Color::Muted),
                )
            })
            .when_some(fit, |this, fit| this.child(fit_label(fit)))
            .when(failed, |this| {
                this.child(
                    Label::new("Couldn't start")
                        .size(LabelSize::Small)
                        .color(Color::Error),
                )
            })
            .when(gated, |this| {
                this.child(
                    Label::new("Needs a Hugging Face token")
                        .size(LabelSize::Small)
                        .color(Color::Warning),
                )
            });

        let links = h_flex()
            .gap_1()
            .child(
                Label::new(format!("ID: {repository}"))
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .truncate(),
            )
            .when(from_hub, |this| {
                this.child(registry::link_button(
                    format!("local-model-page-{repository}"),
                    IconName::Link,
                    "View on Hugging Face",
                    &format!("https://huggingface.co/{repository}").into(),
                ))
            })
            .when_some(
                entry.filter(|entry| entry.is_router_entry() && entry.is_downloaded()),
                |this, entry| {
                    let model = entry.id.clone();
                    let other_computer = (!store.is_local()).then(|| {
                        let computer = store.other_computer();
                        format!(
                            "This model is on {}",
                            computer.as_deref().unwrap_or("another computer")
                        )
                    });
                    this.child(
                        IconButton::new(
                            format!("show-local-model-file-{model}"),
                            IconName::FolderOpen,
                        )
                        .icon_size(IconSize::Small)
                        .disabled(other_computer.is_some())
                        .tooltip(Tooltip::text(
                            other_computer.unwrap_or_else(|| "Show in Folder".into()),
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.store
                                .update(cx, |store, cx| store.show_model_file(&model, cx))
                        })),
                    )
                },
            );

        registry::card_frame(cx)
            .id(SharedString::from(format!("local-model-card-{repository}")))
            .child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .child(title)
                    .child(self.render_actions(row, tag.as_deref(), entry, fit, cx)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .child(
                        Label::new(self.describe(row, entry, cx))
                            .size(LabelSize::Small)
                            .truncate(),
                    )
                    .child(links),
            )
            .when_some(
                entry.filter(|entry| self.open_settings.contains(&entry.id)),
                |this, entry| this.child(self.render_model_settings(row, entry, cx)),
            )
            .when(from_hub, |this| {
                let label = match &tag {
                    Some(tag) => format!("Version: {tag}"),
                    None => "Versions".to_string(),
                };
                this.child(
                    h_flex().child(
                        Button::new(format!("local-model-versions-{repository}"), label)
                            .label_size(LabelSize::Small)
                            .color(Color::Muted)
                            .end_icon(
                                Icon::new(if is_expanded {
                                    IconName::ChevronUp
                                } else {
                                    IconName::ChevronDown
                                })
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                            )
                            .on_click(cx.listener({
                                let repository = repository.to_string();
                                move |this, _, _, cx| {
                                    if !this.expanded.remove(&repository) {
                                        this.expanded.insert(repository.clone());
                                        this.load_versions(&repository, false, cx);
                                    }
                                    cx.notify();
                                }
                            })),
                    ),
                )
                .when(is_expanded, |this| {
                    this.child(self.render_versions(row, tag.as_deref(), cx))
                })
            })
            .into_any_element()
    }

    fn describe(&self, row: &Row, entry: Option<&ModelEntry>, cx: &App) -> String {
        entry
            .and_then(|entry| {
                let engine = self.store.read(cx).chosen_engine(&entry.id, cx);
                let test = self.speed_tests.read(cx).last_test_of(&entry.id)?;
                speed_of_engine(test, engine)
            })
            .unwrap_or_else(|| describe(row))
    }

    fn render_engine_choice(&self, model: &SharedString, cx: &mut Context<Self>) -> Div {
        let engines = self.engines.read(cx);
        let chosen = self.store.read(cx).chosen_engine(model, cx);
        let pack = pack_for(model).filter(|_| engines.is_installed(OtherEngine::Basalt));
        let usable = [OtherEngine::Ollama, OtherEngine::Basalt]
            .into_iter()
            .filter(|engine| {
                chosen == Some(*engine)
                    || engines.is_installed(*engine)
                        && (*engine != OtherEngine::Basalt
                            || pack.is_some_and(|pack| engines.has_pack(pack)))
            })
            .map(Some);
        let options = std::iter::once(None)
            .chain(usable)
            .map(|engine| {
                let value = (model.clone(), engine);
                (engine_name(engine).into(), chosen == engine, value)
            })
            .collect::<Vec<_>>();
        let description = if let Some(test) = self.speed_tests.read(cx).last_test_of(model) {
            summary(test)
        } else if options.len() > 1 {
            "The program that runs this model. Test which one is fastest.".into()
        } else {
            "You can install other engines on the Server tab.".into()
        };
        let pack_row = pack.map(|pack| {
            let job = Job::Pack(pack.file);
            let control = if let Some(progress) = engines.progress(job) {
                render_job(&self.engines, job, progress, cx)
            } else if engines.has_pack(pack) {
                div().child(
                    Button::new("remove-basalt-file", "Remove")
                        .style(ButtonStyle::Outlined)
                        .disabled(chosen == Some(OtherEngine::Basalt))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.engines
                                .update(cx, |engines, cx| engines.remove_pack(pack, cx))
                        })),
                )
            } else {
                div().child(
                    Button::new(
                        "download-basalt-file",
                        format!("Download {} GB", pack.gigabytes),
                    )
                    .style(ButtonStyle::Outlined)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.engines
                            .update(cx, |engines, cx| engines.download(pack, cx))
                    })),
                )
            };
            settings_row(
                "Model file for Basalt",
                format!(
                    "{} {}, {} GB. Your own file stays for the other engines.",
                    pack.model, pack.compression, pack.gigabytes
                ),
                control,
                cx,
            )
        });
        let model = model.clone();
        v_flex()
            .child(settings_row(
                "Engine",
                description,
                h_flex()
                    .gap_2()
                    .child(choices(
                        "engine",
                        options,
                        cx,
                        |_: &mut Self, (model, engine), _, cx| {
                            update_model_options(model, cx, move |options| {
                                options.engine = engine.map(|engine| engine.id().to_string())
                            })
                        },
                    ))
                    .child(
                        Button::new("speed-test-model", "Speed Test")
                            .style(ButtonStyle::Outlined)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.tab = Tab::SpeedTest;
                                this.speed_test_tab.update(cx, |speed_test, cx| {
                                    speed_test.choose_model(model.to_string(), cx)
                                });
                                cx.notify();
                            })),
                    ),
                cx,
            ))
            .children(pack_row)
    }

    fn render_model_settings(&self, row: &Row, entry: &ModelEntry, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let runs_here = store.is_local();
        let needs_restart = store.needs_restart_for(&entry.id, cx);
        let options = LlamaCppLanguageModelProvider::settings(cx)
            .server
            .models
            .get(&entry.id)
            .cloned()
            .unwrap_or_default();
        let model = SharedString::from(entry.id.clone());
        let language_model = local_language_model(&entry.id, cx);

        let engine = runs_here.then(|| self.render_engine_choice(&model, cx));
        let context_size = runs_here.then(|| {
            let largest = max_context(row, entry).unwrap_or(USUAL_MAX_CONTEXT);
            let chosen = options.context_size;
            let auto = ("Auto".into(), chosen.is_none(), (model.clone(), None));
            let known = CONTEXT_CHOICES
                .iter()
                .any(|(size, _)| chosen == Some(*size));
            let custom = chosen.filter(|_| !known).map(|size| {
                let label = format_count(size).into();
                (label, true, (model.clone(), Some(size)))
            });
            let sizes = CONTEXT_CHOICES
                .into_iter()
                .filter(|(size, _)| *size <= largest || chosen == Some(*size))
                .map(|(size, label)| {
                    let selected = chosen == Some(size);
                    (label.into(), selected, (model.clone(), Some(size)))
                });
            settings_row(
                "Context size",
                "How much the model can read at once. More uses more memory.",
                choices(
                    "context-size",
                    std::iter::once(auto).chain(custom).chain(sizes),
                    cx,
                    |_: &mut Self, (model, size), _, cx| {
                        update_model_options(model, cx, move |options| options.context_size = size)
                    },
                ),
                cx,
            )
        });

        let thinking = language_model.filter(LanguageModel::supports_thinking).map(
            |language_model| {
                let chosen = options.thinking.as_deref();
                let levels = language_model.supported_effort_levels();
                let mut levels_shown = vec![
                    (SharedString::from("Default"), None),
                    ("Off".into(), Some(SharedString::from("off"))),
                ];
                if levels.is_empty() {
                    levels_shown.push(("On".into(), Some("on".into())));
                }
                levels_shown.extend(
                    levels
                        .into_iter()
                        .filter(|level| level.value != "off")
                        .map(|level| (level.name, Some(level.value))),
                );
                settings_row(
                    "Thinking",
                    "Used for new chats from the Local Agents menu. You can change it per chat.",
                    choices(
                        "thinking",
                        levels_shown.into_iter().map(|(label, level)| {
                            let selected = chosen == level.as_deref();
                            (label, selected, (model.clone(), level))
                        }),
                        cx,
                        |_: &mut Self, (model, level), _, cx| {
                            update_model_options(model, cx, move |options| {
                                options.thinking = level.map(|level| level.to_string())
                            })
                        },
                    ),
                    cx,
                )
            },
        );
        let is_empty = context_size.is_none() && thinking.is_none();
        v_flex()
            .children(engine)
            .children(context_size)
            .children(thinking)
            .when(is_empty, |this| {
                this.child(hint("Start the model once to see its settings."))
            })
            .when(needs_restart, |this| {
                this.child(
                    h_flex()
                        .pt_2()
                        .gap_3()
                        .justify_end()
                        .child(hint("The server restarts to use this."))
                        .child(
                            Button::new("apply-model-settings", "Apply and Restart")
                                .style(ButtonStyle::Tinted(TintColor::Accent))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |store, cx| store.restart_engine(cx))
                                })),
                        ),
                )
            })
    }

    fn render_versions(&self, row: &Row, selected: Option<&str>, cx: &mut Context<Self>) -> Div {
        let list = v_flex().w_full().gap_0p5();
        let versions = match self.versions.get(&row.repository) {
            None | Some(VersionsState::Loading { .. }) => {
                return list.child(Label::new("Loading versions…").color(Color::Muted));
            }
            Some(VersionsState::Failed(error)) => {
                let repository = row.repository.clone();
                return list.child(registry::empty_state(
                    "Failed to load the versions.",
                    Some(error.clone()),
                    cx.listener(move |this, _, _, cx| this.load_versions(&repository, false, cx)),
                ));
            }
            Some(VersionsState::Loaded(versions)) if versions.is_empty() => {
                return list.child(
                    Label::new("This model has no version that llama.cpp can run.")
                        .color(Color::Muted),
                );
            }
            Some(VersionsState::Loaded(versions)) => versions,
        };
        let hardware = self.store.read(cx).hardware();
        list.children(versions.iter().map(|version| {
            let is_selected = selected == Some(version.tag.as_str());
            let is_installed = row.installed.iter().any(|entry| {
                entry.is_downloaded() && tag_of(&entry.id) == Some(version.tag.as_str())
            });
            let repository = row.repository.clone();
            let tag = version.tag.clone();
            ui::ListItem::new(SharedString::from(format!(
                "local-model-version-{repository}-{tag}"
            )))
            .inset(true)
            .toggle_state(is_selected)
            .child(
                h_flex()
                    .gap_3()
                    .child(Label::new(version.tag.clone()).size(LabelSize::Small))
                    .child(
                        Label::new(format_size(version.size))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .children(hardware.map(|hardware| fit_label(hardware.fit(version.size))))
                    .when(is_installed, |this| {
                        this.child(
                            Label::new("Installed")
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        )
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_tags.insert(repository.clone(), tag.clone());
                cx.notify();
            }))
        }))
    }

    fn render_actions(
        &self,
        row: &Row,
        tag: Option<&str>,
        entry: Option<&ModelEntry>,
        fit: Option<Fit>,
        cx: &mut Context<Self>,
    ) -> Div {
        let actions = h_flex().flex_none().gap_2();
        let store = self.store.read(cx);
        let is_router = matches!(store.engine(), EngineState::Router(_));
        let repository = row.repository.clone();

        let Some(entry) = entry else {
            let id = format!("install-local-model-{repository}");
            let model = tag.map(|tag| format!("{repository}:{tag}"));
            let is_preparing = matches!(
                self.versions.get(&repository),
                Some(VersionsState::Loading { install: true, .. })
            ) || model
                .as_deref()
                .is_some_and(|model| store.is_pending(model));
            if is_preparing {
                return actions.child(
                    Button::new(id, "Preparing…")
                        .style(ButtonStyle::OutlinedGhost)
                        .disabled(true),
                );
            }
            // Without known versions the fit is a Q4_K_M estimate, and
            // installing may still find a smaller version that runs.
            if fit == Some(Fit::TooBig) && tag.is_some() {
                return actions.child(
                    Button::new(id, "Too Big")
                        .style(ButtonStyle::OutlinedGhost)
                        .disabled(true),
                );
            }
            return actions.child(
                RegistryAction::Install
                    .button(id)
                    .disabled(!is_router)
                    .when(!is_router, |button| {
                        button.tooltip(Tooltip::text(
                            "Needs a llama.cpp server that can switch models",
                        ))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| match &model {
                        Some(model) => this.run(ModelAction::Download, model.clone(), cx),
                        None => this.load_versions(&repository, true, cx),
                    })),
            );
        };

        let shows_settings = self.open_settings.contains(&entry.id);
        let actions = actions.when(entry.is_downloaded(), |this| {
            let model = entry.id.clone();
            this.child(
                Button::new(format!("settings-local-model-{model}"), "Settings")
                    .style(ButtonStyle::OutlinedGhost)
                    .toggle_state(shows_settings)
                    .start_icon(
                        Icon::new(IconName::Settings)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.open_settings.remove(&model) {
                            this.open_settings.insert(model.clone());
                        }
                        cx.notify();
                    })),
            )
        });

        if !is_router {
            return actions.child(
                Label::new("In memory")
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            );
        }

        let model = entry.id.clone();
        let is_pending = store.is_pending(&model);
        let button = |label: &'static str, action: ModelAction| {
            let on_click = cx.listener({
                let model = model.clone();
                move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                    this.run(action, model.clone(), cx)
                }
            });
            Button::new(format!("{label}-local-model-{model}"), label)
                .style(ButtonStyle::Outlined)
                .disabled(is_pending)
                .on_click(on_click)
        };
        // llama.cpp doesn't remove a model that has its own options.
        let has_options = store.is_local()
            && is_hub_repository(&repository)
            && LlamaCppLanguageModelProvider::settings(cx)
                .server
                .models
                .get(&model)
                .is_some_and(|options| options.context_size.is_some());
        let remove = |enabled: bool| {
            let blocked = if !entry.can_remove {
                Some("Set the context size to Auto first")
            } else if !enabled {
                Some("Stop the model first")
            } else {
                None
            };
            (entry.can_remove || has_options).then(|| {
                let model = model.clone();
                RegistryAction::Remove
                    .button(format!("remove-local-model-{model}"))
                    .disabled(is_pending || blocked.is_some())
                    .when_some(blocked, |button, reason| {
                        button.tooltip(Tooltip::text(reason))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.confirm_remove(model.clone(), window, cx)
                    }))
            })
        };
        match ModelState::of(entry) {
            ModelState::Loaded => actions
                .child(
                    Label::new("In memory")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .child(button("Stop", ModelAction::Unload))
                .children(remove(false)),
            ModelState::Loading => actions
                .child(
                    Label::new("Starting…")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .child(button("Stop", ModelAction::Unload)),
            ModelState::Unloaded => actions
                .child(
                    button("Start", ModelAction::Load)
                        .style(ButtonStyle::Tinted(TintColor::Accent)),
                )
                .children(remove(true)),
            ModelState::Incomplete => actions
                .child(
                    button("Resume", ModelAction::Download)
                        .style(ButtonStyle::Tinted(TintColor::Accent)),
                )
                .children(remove(true)),
            ModelState::Downloading => {
                let progress = store
                    .download_progress(&model)
                    .filter(|progress| progress.total > 0);
                actions
                    .child(
                        Label::new(match progress {
                            Some(progress) => format!(
                                "{} of {}",
                                format_size(progress.done),
                                format_size(progress.total)
                            ),
                            None => "Downloading…".to_string(),
                        })
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                    )
                    .when_some(progress, |this, progress| {
                        this.child(div().w_32().child(ProgressBar::new(
                            format!("download-local-model-{model}"),
                            progress.done as f32,
                            progress.total as f32,
                            cx,
                        )))
                    })
                    .child(button("Cancel", ModelAction::Remove))
            }
        }
    }

    fn render_filters(&self, cx: &mut Context<Self>) -> Div {
        let buttons = [
            (LocalFilter::All, "All"),
            (LocalFilter::Installed, "Installed"),
            (LocalFilter::NotInstalled, "Not Installed"),
            (LocalFilter::Fits, "Fits"),
        ]
        .map(|(filter, label)| {
            ToggleButtonSimple::new(
                label,
                cx.listener(move |this, _, _, cx| {
                    this.filter = filter;
                    this.scroll_handle.set_offset(Default::default());
                    cx.notify();
                }),
            )
        });
        h_flex().gap_2().child(
            ToggleButtonGroup::single_row("local-agents-filter-buttons", buttons)
                .style(ToggleButtonGroupStyle::Outlined)
                .size(ToggleButtonGroupSize::Custom(rems_from_px(30_f32)))
                .label_size(LabelSize::Default)
                .auto_width()
                .selected_index(self.filter as usize),
        )
    }

    fn render_computer(&self, cx: &mut Context<Self>) -> Div {
        let store = self.store.read(cx);
        let line = h_flex().flex_none().pt_4().gap_3().justify_between();
        if !store.is_local() {
            let computer = store.other_computer();
            return line.child(
                Label::new(format!(
                    "Models run on and download to {}, not this PC. So Zed can't tell which ones fit.",
                    computer.as_deref().unwrap_or("another computer")
                ))
                .size(LabelSize::Small)
                .color(Color::Muted),
            );
        }
        line.child(self.render_memory(cx).unwrap_or_else(div))
            .child(
                Button::new("open-local-model-folder", "Open Model Folder")
                    .label_size(LabelSize::Small)
                    .style(ButtonStyle::Outlined)
                    .start_icon(
                        Icon::new(IconName::FolderOpen)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.store
                            .update(cx, |store, cx| store.open_model_folder(cx))
                    })),
            )
    }

    fn render_memory(&self, cx: &App) -> Option<Div> {
        let store = self.store.read(cx);
        let line = h_flex().min_w_0().gap_3();
        let hardware = store.hardware()?;
        let (gpu_name, meters) = memory_meters(hardware);
        let meter = |meter: MemoryMeter| {
            h_flex()
                .gap_2()
                .child(div().w_32().child(ProgressBar::new(
                    meter.id,
                    meter.used as f32,
                    meter.total.max(1) as f32,
                    cx,
                )))
                .child(
                    Label::new(meter.label)
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
        };
        let mut meters = meters.into_iter();
        let first = meters.next()?;
        let second = meters.next();
        Some(
            line.flex_wrap()
                .child(
                    h_flex()
                        .gap_2()
                        .children(gpu_name.map(|name| Label::new(name).size(LabelSize::Small)))
                        .child(meter(first)),
                )
                .when_some(second, |this, second| {
                    this.child(Label::new("·").size(LabelSize::Small).color(Color::Muted))
                        .child(meter(second))
                }),
        )
    }

    fn render_engine_notice(&self, cx: &mut Context<Self>) -> Option<Banner> {
        let store = self.store.read(cx);
        match store.engine() {
            EngineState::Connecting | EngineState::Router(_) => None,
            EngineState::SingleModel(_) => Some(
                Banner::new()
                    .severity(Severity::Info)
                    .child(Label::new(
                        "This llama.cpp server runs one fixed model. To download and switch models here, stop it and start llama.cpp on the Server tab.",
                    )),
            ),
            EngineState::Offline(_) if store.is_testing() => Some(
                Banner::new().severity(Severity::Info).child(Label::new(
                    "A speed test is running. The server comes back after it.",
                )),
            ),
            EngineState::Offline(_) if store.is_starting_engine() => Some(
                Banner::new()
                    .severity(Severity::Info)
                    .child(Label::new("Starting llama.cpp…")),
            ),
            EngineState::Offline(_) if store.is_local() && store.install_progress().is_some() => {
                let (details, fraction) = install_status(store.install_progress()?);
                Some(
                    Banner::new()
                        .severity(Severity::Info)
                        .child(
                            v_flex()
                                .child(Label::new("Installing llama.cpp"))
                                .child(
                                    Label::new(details)
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                ),
                        )
                        .action_slot(install_controls(&self.store, fraction, cx)),
                )
            }
            EngineState::Offline(_)
                if store.is_local() && store.program() == Some(ProgramSource::Missing) =>
            {
                Some(
                    Banner::new()
                        .severity(Severity::Warning)
                        .child(
                            v_flex()
                                .child(Label::new("llama.cpp isn't installed yet."))
                                .child(
                                    Label::new(INSTALL_HINT)
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                ),
                        )
                        .action_slot(install_button(&self.store)),
                )
            }
            EngineState::Offline(error) => {
                let is_local = store.is_local();
                Some(
                    Banner::new()
                        .severity(Severity::Warning)
                        .child(
                            v_flex()
                                .child(Label::new("Couldn't connect to llama.cpp."))
                                .child(
                                    Label::new(error.clone())
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                ),
                        )
                        .action_slot(
                            h_flex()
                                .gap_1()
                                .child(
                                    Button::new("retry-local-engine", "Retry").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.store.update(cx, |store, cx| store.retry(cx))
                                        }),
                                    ),
                                )
                                .when(is_local, |this| {
                                    this.child(
                                        Button::new("start-local-engine", "Start llama.cpp")
                                            .style(ButtonStyle::Tinted(TintColor::Accent))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.store.update(cx, |store, cx| {
                                                    store.start_engine(cx)
                                                })
                                            })),
                                    )
                                }),
                        ),
                )
            }
        }
    }

    fn render_error(&self, cx: &mut Context<Self>) -> Option<Banner> {
        let error = self.store.read(cx).error()?.clone();
        Some(
            Banner::new()
                .severity(Severity::Error)
                .child(Label::new(error))
                .action_slot(
                    IconButton::new("dismiss-local-agents-error", IconName::Close)
                        .icon_size(IconSize::Small)
                        .tooltip(Tooltip::text("Dismiss"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |store, cx| store.dismiss_error(cx))
                        })),
                ),
        )
    }

    fn render_empty_state(&self, has_rows: bool, cx: &mut Context<Self>) -> Option<Div> {
        let (message, error) = match &self.hub {
            HubState::Loading => ("Loading models…", None),
            HubState::Failed(error) => (
                "Failed to load models from Hugging Face. Please check your connection and try again.",
                Some(error.clone()),
            ),
            HubState::Loaded(_) if has_rows => return None,
            HubState::Loaded(_) => match self.filter {
                LocalFilter::All | LocalFilter::NotInstalled => ("No models found.", None),
                LocalFilter::Installed => ("No installed models.", None),
                LocalFilter::Fits => ("No models that surely fit this computer.", None),
            },
        };
        Some(registry::empty_state(
            message,
            error,
            cx.listener(|this, _, _, cx| this.search(Duration::ZERO, cx)),
        ))
    }
}

fn local_language_model(model: &str, cx: &App) -> Option<LanguageModel> {
    LanguageModelRegistry::read_global(cx)
        .provider(&PROVIDER_ID)?
        .provided_models(cx)
        .into_iter()
        .find(|provided| provided.id.0.as_ref() == model)
}

/// The largest context the model was made for.
fn max_context(row: &Row, entry: &ModelEntry) -> Option<u64> {
    entry
        .meta
        .as_ref()
        .and_then(|meta| meta.n_ctx_train)
        .or_else(|| row.hub_model.as_ref()?.gguf.as_ref()?.context_length)
}

pub(crate) fn update_model_options(
    model: SharedString,
    cx: &App,
    update: impl FnOnce(&mut LlamaCppModelSettingsContent) + Send + 'static,
) {
    update_llama_cpp_settings(cx, move |settings| {
        let models = settings
            .server
            .get_or_insert_default()
            .models
            .get_or_insert_default();
        update(models.entry(model.to_string()).or_default());
        models.retain(|_, options| *options != LlamaCppModelSettingsContent::default());
    });
}

/// The part of a `user/repo:TAG` before the tag. Names of other models, such as
/// paths, have no repository and stay whole.
fn repository_of(model: &str) -> &str {
    match model.rsplit_once(':') {
        Some((repository, _)) if is_hub_repository(repository) => repository,
        _ => model,
    }
}

fn tag_of(model: &str) -> Option<&str> {
    let (repository, tag) = model.rsplit_once(':')?;
    is_hub_repository(repository).then_some(tag)
}

fn is_hub_repository(name: &str) -> bool {
    crate::local_models::is_hub_repository(name)
}

fn display_name(repository: &str) -> String {
    let name = repository.rsplit(['/', '\\']).next().unwrap_or(repository);
    let name = name.strip_suffix(".gguf").unwrap_or(name);
    name.strip_suffix("-GGUF").unwrap_or(name).to_string()
}

fn describe(row: &Row) -> String {
    let mut parts = Vec::new();
    if let Some(model) = &row.hub_model {
        if let Some(facts) = &model.gguf {
            parts.extend(
                facts
                    .total
                    .map(|count| format!("{} parameters", format_count(count))),
            );
            parts.extend(facts.architecture.clone());
            parts.extend(
                facts
                    .context_length
                    .map(|tokens| format!("{} context", format_count(tokens))),
            );
        }
        parts.extend(
            model
                .downloads
                .map(|count| format!("{} downloads", format_count(count))),
        );
    }
    if parts.is_empty() {
        return if row.installed.is_empty() {
            "No details available".into()
        } else {
            "On this server".into()
        };
    }
    parts.join(" · ")
}

fn format_count(count: u64) -> String {
    let count = count as f64;
    if count >= 1e12 {
        format!("{:.1}T", count / 1e12)
    } else if count >= 1e9 {
        format!("{:.0}B", count / 1e9)
    } else if count >= 1e6 {
        format!("{:.0}M", count / 1e6)
    } else if count >= 1e3 {
        format!("{:.0}K", count / 1e3)
    } else {
        format!("{count}")
    }
}

pub(crate) fn format_size(bytes: u64) -> String {
    let gigabytes = bytes as f64 / BYTES_PER_GB;
    if gigabytes >= 10. {
        format!("{gigabytes:.0} GB")
    } else if gigabytes >= 1. {
        format!("{gigabytes:.1} GB")
    } else {
        format!("{:.0} MB", gigabytes * 1000.)
    }
}

/// Memory is sold in binary gigabytes, unlike downloads.
fn format_memory(bytes: u64) -> String {
    format!("{:.0} GB", bytes as f64 / (1024. * 1024. * 1024.))
}

struct MemoryMeter {
    id: &'static str,
    used: u64,
    total: u64,
    label: String,
}

fn memory_meters(hardware: &Hardware) -> (Option<SharedString>, Vec<MemoryMeter>) {
    let meter = |id: &'static str, used: u64, total: u64, kind: &str| MemoryMeter {
        id,
        used,
        total,
        label: format!(
            "{} of {} {kind} in use",
            format_memory(used),
            format_memory(total)
        ),
    };
    let gpu = hardware.gpu.as_ref();
    let gpu_memory = gpu.and_then(|gpu| Some((gpu.used_memory, gpu.memory?)));
    // Without its own memory, a GPU uses the computer's shared memory.
    let ram_label = if gpu.is_some() && gpu_memory.is_none() {
        "shared memory"
    } else {
        "RAM"
    };
    let mut meters = Vec::new();
    if let Some((used, total)) = gpu_memory {
        meters.push(meter("local-agents-gpu", used, total, "GPU memory"));
    }
    meters.push(meter(
        "local-agents-memory",
        hardware.used_memory,
        hardware.total_memory,
        ram_label,
    ));
    (gpu.map(|gpu| gpu.name.clone()), meters)
}

fn fit_label(fit: Fit) -> Label {
    let (text, color) = match fit {
        Fit::Fits => ("Fits", Color::Success),
        Fit::Tight => ("Might fit, tight", Color::Warning),
        Fit::TooBig => ("Too big", Color::Error),
    };
    Label::new(text).size(LabelSize::Small).color(color)
}

impl Render for LocalAgentsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = choices(
            "local-agents-tab",
            [
                (Tab::Models, "Models"),
                (Tab::Server, "Server"),
                (Tab::SpeedTest, "Speed Test"),
            ]
            .map(|(tab, label)| (label.into(), self.tab == tab, tab)),
            cx,
            |this: &mut Self, tab, _, cx| {
                this.tab = tab;
                cx.notify();
            },
        )
        .into_any_element();
        if self.tab == Tab::SpeedTest {
            let content = div()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    v_flex()
                        .id("local-speed-test")
                        .size_full()
                        .px_4()
                        .overflow_y_scroll()
                        .track_scroll(&self.speed_test_scroll_handle)
                        .children(self.render_error(cx).map(|error| div().pt_4().child(error)))
                        .child(self.speed_test_tab.clone()),
                )
                .vertical_scrollbar_for(&self.speed_test_scroll_handle, window, cx)
                .into_any_element();
            return RegistryPage {
                title: TITLE,
                learn_more_url: |_| LLAMA_CPP_DOCS_URL.to_string(),
                tabs: Some(tabs),
                search: None,
                content,
            };
        }
        if self.tab == Tab::Server {
            let content = div()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    v_flex()
                        .id("local-server-settings")
                        .size_full()
                        .px_4()
                        .overflow_y_scroll()
                        .track_scroll(&self.server_scroll_handle)
                        .children(self.render_error(cx).map(|error| div().pt_4().child(error)))
                        .child(self.server_settings.clone()),
                )
                .vertical_scrollbar_for(&self.server_scroll_handle, window, cx)
                .into_any_element();
            return RegistryPage {
                title: TITLE,
                learn_more_url: |_| LLAMA_CPP_DOCS_URL.to_string(),
                tabs: Some(tabs),
                search: None,
                content,
            };
        }
        let rows = self.rows(cx);
        let cards = rows
            .iter()
            .map(|row| self.render_card(row, cx))
            .collect::<Vec<_>>();
        let content = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                v_flex()
                    .id("local-agents-entries")
                    .size_full()
                    .px_4()
                    .pb_4()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll_handle)
                    .child(self.render_computer(cx))
                    .children(
                        self.render_engine_notice(cx)
                            .map(|notice| div().flex_none().pt_4().child(notice)),
                    )
                    .children(
                        self.render_error(cx)
                            .map(|error| div().flex_none().pt_4().child(error)),
                    )
                    .children(self.render_empty_state(!cards.is_empty(), cx))
                    .children(cards),
            )
            .vertical_scrollbar_for(&self.scroll_handle, window, cx)
            .into_any_element();
        RegistryPage {
            title: TITLE,
            learn_more_url: |_| LLAMA_CPP_DOCS_URL.to_string(),
            tabs: Some(tabs),
            search: Some((self.query_editor.clone(), self.render_filters(cx))),
            content,
        }
    }
}

impl EventEmitter<ItemEvent> for LocalAgentsPage {}

impl Focusable for LocalAgentsPage {
    fn focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        self.query_editor.read(cx).focus_handle(cx)
    }
}

impl Item for LocalAgentsPage {
    type Event = ItemEvent;

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        TITLE.into()
    }

    fn telemetry_event_text(&self) -> Option<&'static str> {
        Some("Local Agents Page Opened")
    }

    fn show_toolbar(&self) -> bool {
        false
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(workspace::item::ItemEvent)) {
        f(*event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_other_engines::EngineStatus;
    use crate::local_speed_test::Plan;
    use credentials_provider::test_support::FakeCredentialsProvider;
    use fs::Fs as _;
    use gpui::{TestAppContext, VisualTestContext};
    use http_client::{AsyncBody, FakeHttpClient, Method, Response};
    use language_models::provider::llama_cpp::LlamaCppServerSettings;
    use local_engines::speed_test::{EngineResult, Speed, SpeedTest, Test};
    use parking_lot::Mutex;
    use serde_json::{Value, json};
    use std::sync::Arc;

    const MODEL: &str = "acme/Tiny-1B-GGUF:Q4_K_M";

    /// The models of a pretend llama.cpp router, with their status.
    #[derive(Default)]
    struct FakeServer {
        models: Vec<(String, &'static str)>,
        requests: Vec<String>,
        offline: bool,
        refuse_actions: bool,
        single_model: bool,
        api_key: Option<&'static str>,
        busy_slots: usize,
    }

    fn serve(server: &Mutex<FakeServer>, method: Method, uri: &str, body: &str) -> (u16, String) {
        let json = |value: Value| (200, value.to_string());
        if uri.starts_with("https://huggingface.co/api/models?") {
            return json(json!([
                { "id": "acme/Tiny-1B-GGUF", "gguf": { "total": 1_000_000_000u64 } },
                { "id": "acme/Huge-900B-GGUF", "gguf": { "total": 900_000_000_000u64 } }
            ]));
        }
        if uri.starts_with("https://huggingface.co/api/models/acme/Tiny-1B-GGUF/tree/main") {
            return json(json!([
                { "type": "file", "path": "Tiny-1B-Q4_K_M.gguf", "size": 600_000_000 },
                { "type": "file", "path": "Tiny-1B-Q8_0.gguf", "size": 1_100_000_000 }
            ]));
        }
        let mut server = server.lock();
        if server.offline {
            return (503, "offline".into());
        }
        let path = uri.trim_start_matches("http://localhost:8080");
        if method == Method::GET {
            if path.starts_with("/slots?model=") {
                let slots = (0..4)
                    .map(|slot| json!({ "id": slot, "is_processing": slot < server.busy_slots }))
                    .collect::<Vec<_>>();
                return json(json!(slots));
            }
            if path != "/v1/models" {
                return (404, String::new());
            }
            let models = server
                .models
                .iter()
                .map(|(id, status)| {
                    if server.single_model {
                        json!({ "id": id })
                    } else {
                        json!({ "id": id, "status": { "value": status }, "can_remove": true })
                    }
                })
                .collect::<Vec<_>>();
            return json(json!({ "data": models }));
        }
        server.requests.push(format!("{method} {path} {body}"));
        if server.refuse_actions {
            return (
                400,
                json!({ "error": { "message": "no space left" } }).to_string(),
            );
        }
        match (method, path) {
            (Method::POST, "/models") => server.models.push((MODEL.into(), "downloading")),
            (Method::POST, "/models/load") => server.models[0].1 = "loaded",
            (Method::POST, "/models/unload") => server.models[0].1 = "unloaded",
            (Method::DELETE, _) => server.models.clear(),
            _ => return (404, String::new()),
        }
        json(json!({ "success": true }))
    }

    fn open_page<'a>(
        server: &Arc<Mutex<FakeServer>>,
        hardware: Option<Hardware>,
        cx: &'a mut TestAppContext,
    ) -> (Entity<LocalAgentsPage>, &'a mut VisualTestContext) {
        crate::test_support::init_test(cx);
        cx.update(|cx| {
            cx.set_global(zed_credentials_provider::ZedCredentialsProvider(Arc::new(
                FakeCredentialsProvider::default(),
            )));
            LanguageModelRegistry::test(cx);
            let server = server.clone();
            cx.set_http_client(FakeHttpClient::create(move |mut request| {
                let server = server.clone();
                async move {
                    let mut body = String::new();
                    futures::AsyncReadExt::read_to_string(request.body_mut(), &mut body).await?;
                    let uri = request.uri().to_string();
                    let authorization = request
                        .headers()
                        .get("Authorization")
                        .map(|value| value.as_bytes().to_vec());
                    let expected = server
                        .lock()
                        .api_key
                        .map(|key| format!("Bearer {key}").into_bytes());
                    if uri.starts_with("http://localhost")
                        && expected.is_some()
                        && authorization != expected
                    {
                        return Ok(Response::builder().status(401).body("denied".into())?);
                    }
                    let (status, body) = serve(&server, request.method().clone(), &uri, &body);
                    Ok(Response::builder()
                        .status(status)
                        .body(AsyncBody::from(body))?)
                }
            }));
            LocalModelStore::global(cx).update(cx, |store, _| store.set_hardware(hardware));
        });
        let (page, cx) = cx.add_window_view(LocalAgentsPage::new);
        cx.simulate_accessibility_activation();
        cx.run_until_parked();
        (page, cx)
    }

    fn tree(cx: &mut VisualTestContext) -> String {
        cx.run_until_parked();
        cx.update(|window, _| {
            window.refresh();
        });
        cx.run_until_parked();
        cx.update(|window, _| window.debug_a11y_tree_json().expect("page"))
    }

    fn hardware(total_gigabytes: u64) -> Option<Hardware> {
        Some(Hardware {
            total_memory: total_gigabytes * 1024 * 1024 * 1024,
            used_memory: 0,
            gpu: None,
        })
    }

    #[gpui::test]
    async fn installs_starts_stops_and_removes_a_model(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer::default()));
        let (page, cx) = open_page(&server, None, cx);
        assert!(tree(cx).contains("install-local-model-acme/Tiny-1B-GGUF"));

        page.update(cx, |page, cx| {
            page.load_versions("acme/Tiny-1B-GGUF", true, cx)
        });
        assert!(tree(cx).contains("Cancel-local-model-"));

        server.lock().models[0].1 = "unloaded";
        cx.executor().advance_clock(Duration::from_secs(3));
        let shown = tree(cx);
        assert!(shown.contains("Start-local-model-"), "{shown}");
        assert!(shown.contains("remove-local-model-"));

        page.update(cx, |page, cx| page.run(ModelAction::Load, MODEL.into(), cx));
        assert!(tree(cx).contains("Stop-local-model-"));

        page.update(cx, |page, cx| {
            page.run(ModelAction::Unload, MODEL.into(), cx)
        });
        assert!(tree(cx).contains("Start-local-model-"));

        page.update_in(cx, |page, window, cx| {
            page.confirm_remove(MODEL.into(), window, cx)
        });
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        assert_eq!(server.lock().models.len(), 1);
        cx.simulate_prompt_answer("Remove");
        assert!(tree(cx).contains("install-local-model-acme/Tiny-1B-GGUF"));

        let body = json!({ "model": MODEL });
        assert_eq!(
            server.lock().requests,
            [
                format!("POST /models {body}"),
                format!("POST /models/load {body}"),
                format!("POST /models/unload {body}"),
                "DELETE /models?model=acme%2FTiny-1B-GGUF%3AQ4_K_M ".to_string(),
            ]
        );
    }

    #[gpui::test]
    async fn opens_the_folder_of_downloaded_models(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer {
            models: vec![(MODEL.into(), "unloaded")],
            ..Default::default()
        }));
        let (page, cx) = open_page(&server, None, cx);
        let shown = tree(cx);
        assert!(shown.contains("open-local-model-folder"), "{shown}");
        assert!(shown.contains("show-local-model-file-"), "{shown}");

        let folder = tempfile::tempdir().expect("folder");
        let models_dir = folder.path().to_string_lossy().into_owned();
        use_settings_file(cx).await;
        cx.update(|_, cx| {
            update_llama_cpp_settings(cx, move |settings| {
                settings.server.get_or_insert_default().models_dir = Some(models_dir)
            })
        });
        cx.run_until_parked();
        let downloads = tempfile::tempdir().expect("folder");
        let missing = downloads.path().join("missing");
        for (download_folder, expected) in [
            (missing.as_path(), folder.path()),
            (downloads.path(), downloads.path()),
        ] {
            page.update(cx, |page, cx| {
                page.store.update(cx, |store, cx| {
                    store.set_download_folder(Some(download_folder.to_path_buf()));
                    store.open_model_folder(cx)
                })
            });
            cx.run_until_parked();
            assert_eq!(cx.opened_path().as_deref(), Some(expected));
        }
    }

    #[gpui::test]
    async fn says_when_models_are_on_another_computer(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer::default()));
        let (page, cx) = open_page(&server, None, cx);
        use_settings_file(cx).await;
        cx.update(|_, cx| {
            update_llama_cpp_settings(cx, |settings| {
                settings.api_url = Some("http://192.0.2.7:8080".into())
            })
        });
        let shown = tree(cx);
        assert!(!shown.contains("open-local-model-folder"), "{shown}");
        page.read_with(cx, |page, cx| {
            let computer = page.store.read(cx).other_computer();
            assert_eq!(computer.as_deref(), Some("192.0.2.7"));
        });
    }

    #[gpui::test]
    async fn filters_by_installed_and_fit(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer {
            models: vec![("local-only".into(), "unloaded")],
            ..Default::default()
        }));
        let (page, cx) = open_page(&server, hardware(32), cx);
        cx.run_until_parked();
        for (filter, expected) in [
            (
                LocalFilter::All,
                &["local-only", "acme/Tiny-1B-GGUF", "acme/Huge-900B-GGUF"][..],
            ),
            (LocalFilter::Installed, &["local-only"]),
            (
                LocalFilter::NotInstalled,
                &["acme/Tiny-1B-GGUF", "acme/Huge-900B-GGUF"],
            ),
            (LocalFilter::Fits, &["acme/Tiny-1B-GGUF"]),
        ] {
            page.update(cx, |page, cx| {
                page.filter = filter;
                let rows = page.rows(cx);
                let shown = rows
                    .iter()
                    .map(|row| row.repository.as_str())
                    .collect::<Vec<_>>();
                assert_eq!(shown, expected);
            });
        }
    }

    #[gpui::test]
    async fn shows_why_an_action_failed(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer {
            refuse_actions: true,
            ..Default::default()
        }));
        let (page, cx) = open_page(&server, None, cx);
        page.update(cx, |page, cx| {
            page.run(ModelAction::Download, MODEL.into(), cx)
        });
        cx.run_until_parked();
        page.read_with(cx, |page, cx| {
            let error = page.store.read(cx).error().expect("error").clone();
            assert!(error.contains("no space left"), "{error}");
        });
    }

    #[gpui::test]
    async fn explains_servers_that_cannot_switch_models(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer {
            models: vec![("fixed".into(), "loaded")],
            single_model: true,
            ..Default::default()
        }));
        let (page, cx) = open_page(&server, None, cx);
        cx.run_until_parked();
        page.read_with(cx, |page, cx| {
            assert!(matches!(
                page.store.read(cx).engine(),
                EngineState::SingleModel(_)
            ));
        });

        server.lock().offline = true;
        page.update(cx, |page, cx| {
            page.store.update(cx, |store, cx| store.retry(cx))
        });
        let shown = tree(cx);
        assert!(shown.contains("start-local-engine"), "{shown}");
    }

    #[gpui::test]
    async fn connects_once_the_api_key_is_entered(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer {
            api_key: Some("secret"),
            ..Default::default()
        }));
        let (page, cx) = open_page(&server, None, cx);
        page.read_with(cx, |page, cx| {
            assert!(matches!(
                page.store.read(cx).engine(),
                EngineState::Offline(_)
            ));
        });

        let credentials = cx.update(|_, cx| zed_credentials_provider::global(cx));
        cx.spawn(async move |cx| {
            credentials
                .write_credentials("http://localhost:8080", "Bearer", b"secret", &cx)
                .await
        })
        .await
        .expect("stored key");
        cx.update(|_, cx| {
            LanguageModelRegistry::global(cx).update(cx, |_, cx| {
                cx.emit(language_model::Event::ProviderStateChanged(
                    language_models::provider::llama_cpp::PROVIDER_ID,
                ))
            })
        });
        cx.run_until_parked();
        page.read_with(cx, |page, cx| {
            assert!(matches!(
                page.store.read(cx).engine(),
                EngineState::Router(_)
            ));
        });
    }

    fn result(engine: &str, speed: f64) -> EngineResult {
        EngineResult {
            engine: engine.into(),
            version: None,
            model_file: "Q4_K_M, 600 MB".into(),
            load_seconds: 3.,
            memory: Default::default(),
            speeds: [(
                Test::ShortChat,
                Speed {
                    writing: speed,
                    reading: 900.,
                    first_word: 0.3,
                },
            )]
            .into_iter()
            .collect(),
            has_tools: true,
            error: None,
        }
    }

    #[gpui::test]
    async fn the_engine_of_a_model_can_be_chosen_after_a_test(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer {
            models: vec![(MODEL.into(), "unloaded")],
            ..Default::default()
        }));
        let (page, cx) = open_page(&server, None, cx);
        use_settings_file(cx).await;
        page.update(cx, |page, cx| {
            page.open_settings.insert(MODEL.into());
            cx.notify();
        });
        let shown = tree(cx);
        assert!(shown.contains("engine-llama.cpp"), "{shown}");
        assert!(!shown.contains("engine-Ollama"), "{shown}");

        page.update(cx, |page, cx| {
            page.engines.update(cx, |engines, cx| {
                engines.set_status(OtherEngine::Ollama, EngineStatus::Installed, cx)
            });
            page.speed_tests.update(cx, |tests, cx| {
                let test = SpeedTest {
                    model: MODEL.into(),
                    finished: chrono::Utc::now().timestamp(),
                    context: 65_536,
                    graphics_card: None,
                    results: vec![result("llama.cpp", 41.), result("Ollama", 48.)],
                };
                tests.set_history(vec![test], cx)
            });
        });
        let shown = tree(cx);
        assert!(shown.contains("engine-Ollama"), "{shown}");

        page.update(cx, |page, cx| {
            page.tab = Tab::SpeedTest;
            page.speed_test_tab
                .update(cx, |tab, cx| tab.show_result(0, cx));
            cx.notify();
        });
        let shown = tree(cx);
        assert!(shown.contains("use-fastest-engine"), "{shown}");
        page.update(cx, |page, cx| {
            page.speed_test_tab.update(cx, |tab, cx| {
                tab.use_engine(MODEL.into(), Some(OtherEngine::Ollama), cx)
            })
        });
        let settings = user_server_settings(cx);
        assert_eq!(settings.models[MODEL].engine.as_deref(), Some("ollama"));
        let shown = tree(cx);
        assert!(!shown.contains("use-fastest-engine"), "{shown}");
    }

    #[gpui::test]
    async fn a_speed_test_asks_before_it_stops_chats(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer {
            models: vec![(MODEL.into(), "loaded")],
            busy_slots: 2,
            ..Default::default()
        }));
        let (page, cx) = open_page(&server, None, cx);
        let start = |page: &mut LocalAgentsPage, cx: &mut Context<LocalAgentsPage>| {
            page.tab = Tab::SpeedTest;
            page.speed_tests.update(cx, |tests, cx| {
                tests.start(
                    Plan {
                        model: MODEL.into(),
                        engines: vec![None],
                        tests: vec![Test::ShortChat],
                    },
                    cx,
                )
            })
        };
        page.update(cx, start);
        let shown = tree(cx);
        assert!(shown.contains("speed-test-when-free"), "{shown}");
        page.update(cx, |page, cx| {
            page.speed_tests
                .update(cx, |tests, cx| tests.start_when_free(cx))
        });
        let shown = tree(cx);
        assert!(!shown.contains("speed-test-when-free"), "{shown}");
        assert!(!shown.contains("start-speed-test"), "{shown}");

        // This server was not started by Zed, so Zed may not stop it either.
        server.lock().busy_slots = 0;
        cx.executor().advance_clock(Duration::from_secs(3));
        assert!(tree(cx).contains("start-speed-test"));
        page.read_with(cx, |page, cx| {
            let error = page.speed_tests.read(cx).error().expect("error").clone();
            assert!(error.contains("Another program runs llama.cpp"), "{error}");
            assert!(!page.store.read(cx).is_testing());
        });
    }

    fn user_server_settings(cx: &mut VisualTestContext) -> LlamaCppServerSettings {
        cx.run_until_parked();
        cx.update(|_, cx| LlamaCppLanguageModelProvider::settings(cx).server.clone())
    }

    async fn stored_key(url: &str, cx: &mut VisualTestContext) -> Option<String> {
        let credentials = cx.update(|_, cx| zed_credentials_provider::global(cx));
        let url = url.to_string();
        let stored = cx
            .spawn(async move |cx| credentials.read_credentials(&url, &cx).await)
            .await
            .expect("credentials");
        stored.map(|(_, key)| String::from_utf8(key).expect("text"))
    }

    /// Lets writes to the settings file reach the settings.
    async fn use_settings_file(cx: &mut TestAppContext) {
        let fs = fs::FakeFs::new(cx.executor());
        fs.create_dir(paths::config_dir()).await.expect("folder");
        fs.insert_file(paths::settings_file(), b"{}".to_vec()).await;
        cx.update(|cx| {
            <dyn fs::Fs>::set_global(fs.clone(), cx);
            let (mut changes, watcher) = settings::watch_config_file(
                cx.background_executor(),
                fs,
                paths::settings_file().clone(),
            );
            cx.spawn(async move |cx| {
                let _watcher = watcher;
                while let Some(content) = futures::StreamExt::next(&mut changes).await {
                    cx.update_global(|store: &mut SettingsStore, cx| {
                        store.set_user_settings(&content, cx).result().ok();
                    });
                }
            })
            .detach();
        });
    }

    #[gpui::test]
    async fn offers_to_install_llama_cpp(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer {
            offline: true,
            ..Default::default()
        }));
        let (page, cx) = open_page(&server, None, cx);
        assert!(!tree(cx).contains("install-local-engine"));
        page.update(cx, |page, cx| {
            page.store.update(cx, |store, cx| {
                store.set_program(ProgramSource::Missing);
                cx.notify();
            })
        });
        let shown = tree(cx);
        assert!(shown.contains("install-local-engine"), "{shown}");
        assert!(!shown.contains("start-local-engine"), "{shown}");
        page.update(cx, |page, cx| {
            page.tab = Tab::Server;
            cx.notify();
        });
        let shown = tree(cx);
        assert!(shown.contains("install-local-engine"), "{shown}");
        assert!(!shown.contains("start-local-server"), "{shown}");
    }

    #[gpui::test]
    async fn shows_install_progress_and_cancel_on_both_tabs(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer {
            offline: true,
            ..Default::default()
        }));
        let (page, cx) = open_page(&server, None, cx);
        let progress = Arc::new(crate::local_engine_install::InstallProgress::default());
        progress
            .file_count
            .store(2, std::sync::atomic::Ordering::Relaxed);
        progress
            .file_index
            .store(1, std::sync::atomic::Ordering::Relaxed);
        progress
            .received
            .store(50_000_000, std::sync::atomic::Ordering::Relaxed);
        progress
            .total
            .store(100_000_000, std::sync::atomic::Ordering::Relaxed);
        page.update(cx, |page, cx| {
            page.store.update(cx, |store, cx| {
                store.set_program(ProgramSource::Missing);
                store.set_installing(progress, cx);
            })
        });
        let shown = tree(cx);
        assert!(shown.contains("cancel-local-engine-install"), "{shown}");

        page.update(cx, |page, cx| {
            page.tab = Tab::Server;
            cx.notify();
        });
        let shown = tree(cx);
        assert!(shown.contains("cancel-local-engine-install"), "{shown}");

        page.update(cx, |page, cx| {
            page.store.update(cx, |store, cx| store.cancel_install(cx))
        });
        let shown = tree(cx);
        assert!(shown.contains("install-local-engine"), "{shown}");
        assert!(!shown.contains("cancel-local-engine-install"), "{shown}");
        page.read_with(cx, |page, cx| {
            assert_eq!(page.store.read(cx).error(), None);
        });
    }

    #[test]
    fn shows_gpu_memory_and_ram_separately() {
        let gib = 1024 * 1024 * 1024;
        let dedicated = Hardware {
            total_memory: 64 * gib,
            used_memory: 18 * gib,
            gpu: Some(crate::local_models::Gpu {
                name: "NVIDIA GeForce RTX 4080 SUPER".into(),
                memory: Some(16 * gib),
                used_memory: 3 * gib,
            }),
        };
        let (gpu_name, meters) = memory_meters(&dedicated);
        assert_eq!(gpu_name.as_deref(), Some("NVIDIA GeForce RTX 4080 SUPER"));
        assert_eq!(meters.len(), 2);
        assert_eq!(meters[0].id, "local-agents-gpu");
        assert_eq!(meters[0].label, "3 GB of 16 GB GPU memory in use");
        assert_eq!(meters[1].id, "local-agents-memory");
        assert_eq!(meters[1].label, "18 GB of 64 GB RAM in use");

        let shared = Hardware {
            total_memory: 128 * gib,
            used_memory: 20 * gib,
            gpu: Some(crate::local_models::Gpu {
                name: "NVIDIA N1X".into(),
                memory: None,
                used_memory: 0,
            }),
        };
        let (gpu_name, meters) = memory_meters(&shared);
        assert_eq!(gpu_name.as_deref(), Some("NVIDIA N1X"));
        assert_eq!(meters.len(), 1);
        assert_eq!(meters[0].id, "local-agents-memory");
        assert_eq!(meters[0].label, "20 GB of 128 GB shared memory in use");

        let cpu_only = Hardware {
            total_memory: 32 * gib,
            used_memory: 8 * gib,
            gpu: None,
        };
        let (gpu_name, meters) = memory_meters(&cpu_only);
        assert_eq!(gpu_name, None);
        assert_eq!(meters.len(), 1);
        assert_eq!(meters[0].id, "local-agents-memory");
        assert_eq!(meters[0].label, "8 GB of 32 GB RAM in use");
    }

    #[gpui::test]
    async fn letting_other_computers_in_makes_a_key_first(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer {
            offline: true,
            ..Default::default()
        }));
        let (page, cx) = open_page(&server, None, cx);
        use_settings_file(cx).await;
        let _provider = cx.update(|_, cx| {
            LlamaCppLanguageModelProvider::new(
                cx.http_client(),
                zed_credentials_provider::global(cx),
                cx,
            )
        });
        page.update(cx, |page, cx| {
            page.tab = Tab::Server;
            cx.notify();
        });
        let shown = tree(cx);
        assert!(shown.contains("start-local-server"), "{shown}");
        assert!(!user_server_settings(cx).allow_network);

        let settings = page.read_with(cx, |page, _| page.server_settings.clone());
        settings.update(cx, |settings, cx| settings.set_allow_network(true, cx));
        assert!(user_server_settings(cx).allow_network);
        let key = stored_key("http://localhost:8080", cx).await.expect("key");
        assert_eq!(key.len(), 64);
        assert!(tree(cx).contains("copy-local-server-key"));

        // A new port keeps the key.
        settings.update(cx, |settings, cx| settings.use_this_computer(18080, cx));
        cx.run_until_parked();
        assert_eq!(
            page.read_with(cx, |page, cx| page.store.read(cx).api_url().clone()),
            "http://localhost:18080"
        );
        assert_eq!(stored_key("http://localhost:18080", cx).await, Some(key));
    }

    #[gpui::test]
    async fn connecting_to_another_computer_keeps_keys_apart(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer::default()));
        let (page, cx) = open_page(&server, None, cx);
        use_settings_file(cx).await;
        page.update(cx, |page, cx| {
            page.store.update(cx, |store, cx| {
                store.connect_to("http://laptop:18080".into(), Some("other".into()), cx)
            })
        })
        .await
        .expect("connected");
        cx.run_until_parked();
        page.read_with(cx, |page, cx| {
            let store = page.store.read(cx);
            assert_eq!(store.api_url(), "http://laptop:18080");
            assert_eq!(store.api_key().as_deref(), Some("other"));
            assert!(!store.is_local());
        });
        assert_eq!(stored_key("http://localhost:8080", cx).await, None);
    }

    #[gpui::test]
    async fn stores_options_per_model(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer {
            models: vec![(MODEL.into(), "unloaded")],
            ..Default::default()
        }));
        let (page, cx) = open_page(&server, None, cx);
        use_settings_file(cx).await;
        page.update(cx, |page, cx| {
            page.open_settings.insert(MODEL.into());
            cx.notify();
        });
        assert!(tree(cx).contains("context-size-256K"));

        for (size, stored) in [(Some(262_144), 1), (None, 0)] {
            cx.update(|_, cx| {
                update_model_options(MODEL.into(), cx, move |options| options.context_size = size)
            });
            let models = user_server_settings(cx).models;
            assert_eq!(models.len(), stored);
            assert_eq!(
                models.get(MODEL).and_then(|options| options.context_size),
                size
            );
        }
    }

    #[gpui::test]
    async fn opens_as_full_area_page_when_enabled(cx: &mut TestAppContext) {
        let server = Arc::new(Mutex::new(FakeServer::default()));
        let (_, cx) = open_page(&server, None, cx);
        let fs = fs::FakeFs::new(cx.executor());
        cx.update(|_, cx| <dyn fs::Fs>::set_global(fs.clone(), cx));
        let project = project::Project::test(fs, [], cx).await;
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.enable_full_area::<crate::AgentPanel>(cx);
            LocalAgentsPage::open_in_workspace(workspace, window, cx);
        });
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, cx| {
            assert!(workspace.page::<LocalAgentsPage>().is_some());
            assert_eq!(workspace.active_pane().read(cx).items_len(), 0);
        });
    }

    #[test]
    fn model_ids_split_into_repository_and_tag() {
        assert_eq!(repository_of(MODEL), "acme/Tiny-1B-GGUF");
        assert_eq!(tag_of(MODEL), Some("Q4_K_M"));
        for other in [
            r"C:\models\a.gguf",
            "/models/a.gguf",
            "../models/a.gguf",
            "alias",
        ] {
            assert_eq!(repository_of(other), other);
            assert_eq!(tag_of(other), None);
            assert!(!is_hub_repository(other), "{other}");
        }
    }
}
