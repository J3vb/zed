mod catalog;
mod filters_and_status;
mod model_actions;
mod model_card;
mod model_details;
#[cfg(test)]
use crate::local_engine::ProgramSource;
#[cfg(test)]
use crate::local_models::{EngineState, Hardware, ModelState};
#[cfg(test)]
use language_model::LanguageModelRegistry;
#[cfg(test)]
use language_models::provider::llama_cpp::LlamaCppLanguageModelProvider;
#[cfg(test)]
use llama_cpp::ModelAction;

use model_details::{
    MemoryMeter, describe, display_name, fit_label, format_count, format_size, is_hub_repository,
    local_language_model, max_context, memory_meters, repository_of, tag_of, update_model_options,
};

use std::time::Duration;

use collections::{HashMap, HashSet};
use editor::Editor;
use gpui::{Entity, EventEmitter, Focusable, ScrollHandle, Task};
use language_models::provider::llama_cpp::PROVIDER_ID;
use llama_cpp::ModelEntry;
use settings::SettingsStore;
use ui::{WithScrollbar, prelude::*};
use workspace::{
    Workspace,
    item::{Item, ItemEvent},
};

use crate::local_models::{HubModel, LocalModelStore, ModelVersion};
use crate::local_server_ui::{LocalServerSettings, choices};
use crate::ui::registry::RegistryPage;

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

    pub fn uses_local_models(
        host: &agent::personal_host::PersonalHost,
        thread: &str,
        cx: &App,
    ) -> bool {
        host.uses_provider(thread, &PROVIDER_ID, cx)
    }

    pub fn preflight_personal_server(cx: &mut App) -> Task<anyhow::Result<()>> {
        LocalModelStore::preflight_personal_server(cx)
    }

    pub fn set_personal_server_running(running: bool, cx: &mut App) -> anyhow::Result<()> {
        LocalModelStore::set_personal_server_running(running, cx)
    }

    pub fn refresh(cx: &mut App) {
        LocalModelStore::global(cx).update(cx, |store, cx| {
            store.detect_hardware(cx);
            store.detect_program(cx);
            store.retry(cx);
        });
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = LocalModelStore::global(cx);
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
            cx.observe_global::<SettingsStore>(|_, cx| cx.notify()),
        ];
        let mut this = Self {
            store,
            tab: Tab::Models,
            server_settings: cx.new(|cx| LocalServerSettings::new(window, cx)),
            server_scroll_handle: ScrollHandle::new(),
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
}

impl Render for LocalAgentsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = choices(
            "local-agents-tab",
            [(Tab::Models, "Models"), (Tab::Server, "Server")]
                .map(|(tab, label)| (label.into(), self.tab == tab, tab)),
            cx,
            |this: &mut Self, tab, _, cx| {
                this.tab = tab;
                cx.notify();
            },
        )
        .into_any_element();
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
                    .children(self.render_memory(cx))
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
            search: Some((self.query_editor.clone(), self.render_filters(window, cx))),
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
#[path = "local_personal_access_tests.rs"]
mod personal_access_tests;

#[cfg(test)]
mod tests;
