use super::*;
use credentials_provider::test_support::FakeCredentialsProvider;
use language_model::{ApiKeyState, EnvVar, LanguageModelProviderState, LanguageModelRegistry};
use language_models::provider::open_ai_compatible::OpenAiCompatibleLanguageModelProvider;

impl SettingsWindow {
    fn navbar_entry(&self) -> usize {
        self.navbar_entry
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_bar = cx.new(|cx| Editor::single_line(window, cx));
        let dummy_page = SettingsPage {
            title: "Test",
            items: Box::new([]),
        };
        Self {
            title_bar: None,
            embedded_in: None,
            original_window: None,
            worktree_root_dirs: HashMap::default(),
            files: Vec::default(),
            current_file: SettingsUiFile::User,
            project_setting_file_buffers: HashMap::default(),
            pages: vec![dummy_page],
            search_bar,
            navbar_entry: 0,
            navbar_entries: Vec::default(),
            navbar_scroll_handle: UniformListScrollHandle::default(),
            navbar_focus_subscriptions: Vec::default(),
            filter_table: Vec::default(),
            has_query: false,
            content_handles: Vec::default(),
            search_task: None,
            sub_page_stack: Vec::default(),
            opening_link: false,
            focus_handle: cx.focus_handle(),
            navbar_focus_handle: NonFocusableHandle::new(
                NAVBAR_CONTAINER_TAB_INDEX,
                false,
                window,
                cx,
            ),
            content_focus_handle: NonFocusableHandle::new(
                CONTENT_CONTAINER_TAB_INDEX,
                false,
                window,
                cx,
            ),
            files_focus_handle: cx.focus_handle(),
            search_index: None,
            list_state: ListState::new(0, gpui::ListAlignment::Top, px(0.0)),
            bottom_spacer_height: px(0.),
            shown_errors: HashSet::default(),
            hidden_deleted_skills: HashSet::default(),
            regex_validation_error: None,
            sandbox_host_validation_error: None,
            last_copied_link_path: None,
            provider_configuration_views: HashMap::default(),
            configuring_provider: None,
            last_copied_skill_directory_path: None,
            llm_provider_form: None,
            llm_provider_add_focus_handle: cx.focus_handle(),
            mcp_server_form: None,
            mcp_add_server_focus_handle: cx.focus_handle(),
            custom_agent_form: None,
            external_agent_add_focus_handle: cx.focus_handle(),
            skill_creator_page: None,
        }
    }
}

impl PartialEq for NavBarEntry {
    fn eq(&self, other: &Self) -> bool {
        self.title == other.title
            && self.is_root == other.is_root
            && self.expanded == other.expanded
            && self.page_index == other.page_index
            && self.item_index == other.item_index
        // ignoring focus_handle
    }
}

pub fn register_settings(cx: &mut App) {
    settings::init(cx);
    theme_settings::init(theme::LoadThemes::JustBase, cx);
    editor::init(cx);
    menu::init();
    language_model::init(cx);
}

fn parse(input: &'static str, window: &mut Window, cx: &mut App) -> SettingsWindow {
    struct PageBuilder {
        title: &'static str,
        items: Vec<SettingsPageItem>,
    }
    let mut page_builders: Vec<PageBuilder> = Vec::new();
    let mut expanded_pages = Vec::new();
    let mut selected_idx = None;
    let mut index = 0;
    let mut in_expanded_section = false;

    for mut line in input
        .lines()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
    {
        if let Some(pre) = line.strip_suffix('*') {
            assert!(selected_idx.is_none(), "Only one selected entry allowed");
            selected_idx = Some(index);
            line = pre;
        }
        let (kind, title) = line.split_once(" ").unwrap();
        assert_eq!(kind.len(), 1);
        let kind = kind.chars().next().unwrap();
        if kind == 'v' {
            let page_idx = page_builders.len();
            expanded_pages.push(page_idx);
            page_builders.push(PageBuilder {
                title,
                items: vec![],
            });
            index += 1;
            in_expanded_section = true;
        } else if kind == '>' {
            page_builders.push(PageBuilder {
                title,
                items: vec![],
            });
            index += 1;
            in_expanded_section = false;
        } else if kind == '-' {
            page_builders
                .last_mut()
                .unwrap()
                .items
                .push(SettingsPageItem::SectionHeader(title));
            if selected_idx == Some(index) && !in_expanded_section {
                panic!("Items in unexpanded sections cannot be selected");
            }
            index += 1;
        } else {
            panic!(
                "Entries must start with one of 'v', '>', or '-'\n line: {}",
                line
            );
        }
    }

    let pages: Vec<SettingsPage> = page_builders
        .into_iter()
        .map(|builder| SettingsPage {
            title: builder.title,
            items: builder.items.into_boxed_slice(),
        })
        .collect();

    let mut settings_window = SettingsWindow {
        title_bar: None,
        embedded_in: None,
        original_window: None,
        worktree_root_dirs: HashMap::default(),
        files: Vec::default(),
        current_file: crate::SettingsUiFile::User,
        project_setting_file_buffers: HashMap::default(),
        pages,
        search_bar: cx.new(|cx| Editor::single_line(window, cx)),
        navbar_entry: selected_idx.expect("Must have a selected navbar entry"),
        navbar_entries: Vec::default(),
        navbar_scroll_handle: UniformListScrollHandle::default(),
        navbar_focus_subscriptions: vec![],
        filter_table: vec![],
        sub_page_stack: vec![],
        opening_link: false,
        has_query: false,
        content_handles: vec![],
        search_task: None,
        focus_handle: cx.focus_handle(),
        navbar_focus_handle: NonFocusableHandle::new(NAVBAR_CONTAINER_TAB_INDEX, false, window, cx),
        content_focus_handle: NonFocusableHandle::new(
            CONTENT_CONTAINER_TAB_INDEX,
            false,
            window,
            cx,
        ),
        files_focus_handle: cx.focus_handle(),
        search_index: None,
        list_state: ListState::new(0, gpui::ListAlignment::Top, px(0.0)),
        bottom_spacer_height: px(0.),
        shown_errors: HashSet::default(),
        hidden_deleted_skills: HashSet::default(),
        regex_validation_error: None,
        sandbox_host_validation_error: None,
        last_copied_link_path: None,
        provider_configuration_views: HashMap::default(),
        configuring_provider: None,
        last_copied_skill_directory_path: None,
        llm_provider_form: None,
        llm_provider_add_focus_handle: cx.focus_handle(),
        mcp_server_form: None,
        mcp_add_server_focus_handle: cx.focus_handle(),
        custom_agent_form: None,
        external_agent_add_focus_handle: cx.focus_handle(),
        skill_creator_page: None,
    };

    settings_window.build_filter_table();
    settings_window.build_navbar(cx);
    for expanded_page_index in expanded_pages {
        for entry in &mut settings_window.navbar_entries {
            if entry.page_index == expanded_page_index && entry.is_root {
                entry.expanded = true;
            }
        }
    }
    settings_window
}

#[track_caller]
fn check_navbar_toggle(
    before: &'static str,
    toggle_page: &'static str,
    after: &'static str,
    window: &mut Window,
    cx: &mut App,
) {
    let mut settings_window = parse(before, window, cx);
    let toggle_page_idx = settings_window
        .pages
        .iter()
        .position(|page| page.title == toggle_page)
        .expect("page not found");
    let toggle_idx = settings_window
        .navbar_entries
        .iter()
        .position(|entry| entry.page_index == toggle_page_idx)
        .expect("page not found");
    settings_window.toggle_navbar_entry(toggle_idx);

    let expected_settings_window = parse(after, window, cx);

    pretty_assertions::assert_eq!(
        settings_window
            .visible_navbar_entries()
            .map(|(_, entry)| entry)
            .collect::<Vec<_>>(),
        expected_settings_window
            .visible_navbar_entries()
            .map(|(_, entry)| entry)
            .collect::<Vec<_>>(),
    );
    pretty_assertions::assert_eq!(
        settings_window.navbar_entries[settings_window.navbar_entry()],
        expected_settings_window.navbar_entries[expected_settings_window.navbar_entry()],
    );
}

macro_rules! check_navbar_toggle {
    ($name:ident, before: $before:expr, toggle_page: $toggle_page:expr, after: $after:expr) => {
        #[gpui::test]
        fn $name(cx: &mut gpui::TestAppContext) {
            let window = cx.add_empty_window();
            window.update(|window, cx| {
                register_settings(cx);
                check_navbar_toggle($before, $toggle_page, $after, window, cx);
            });
        }
    };
}

mod authentication;
mod content_scroll;
mod navbar_navigation;
mod navbar_toggle;
mod remote_skills;
mod skill_creator;
mod skill_scope;
mod workspaces;
use skill_scope::{init_project_skill_test, project_skill};

fn settings_window_with_items(
    items: Vec<SettingsPageItem>,
    window: &mut Window,
    cx: &mut Context<SettingsWindow>,
) -> SettingsWindow {
    let mut settings_window = SettingsWindow::test(window, cx);
    settings_window.pages[0].items = items.into_boxed_slice();
    settings_window.build_filter_table();
    settings_window.build_navbar(cx);
    settings_window.navbar_entries[0].expanded = true;
    settings_window.build_content_handles(window, cx);
    settings_window.list_state = ListState::new(0, gpui::ListAlignment::Top, px(0.)).measure_all();
    settings_window.reset_list_state();
    settings_window
}

fn test_action_link(title: &'static str, description: Option<String>) -> SettingsPageItem {
    SettingsPageItem::ActionLink(ActionLink {
        title: SharedString::from(title),
        description: description.map(SharedString::from),
        button_text: SharedString::from("Change"),
        on_click: Arc::new(|_, _, _| {}),
        files: USER,
    })
}

fn draw_settings_page(
    view: &Entity<TestSettingsPage>,
    width: Pixels,
    content_height: Pixels,
    cx: &mut gpui::VisualTestContext,
) {
    cx.draw(
        point(px(0.), px(0.)),
        gpui::size(width, content_height + px(40.)),
        |_, _| view.clone().into_any_element(),
    );
}

struct TestSettingsPage(Entity<SettingsWindow>);

impl Render for TestSettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(div().h(px(40.)).flex_shrink_0())
            .child(div().flex_1().min_h_0().size_full().child(self.0.update(
                cx,
                |settings_window, cx| {
                    settings_window
                        .render_current_page_items(window, cx)
                        .into_any_element()
                },
            )))
    }
}
