//! The fixed menu on the left, and the pages it opens over the whole area
//! next to it.

mod cloud_models_page;
mod more_page;
mod new_thread_page;
mod page;
mod projects_page;
mod put_on_git_page;

use agent_ui::{AgentPanel, LocalAgentsPage};
use gpui::{Action, AnyElement, App, ClickEvent, Entity, Window, actions, prelude::*};
use learned_skills::SkillsPage;
use orchestrator_ui::UsagePage;
use scheduled_tasks::ScheduledTasksPage;
use second_brain_ui::SecondBrainPage;
use settings_ui::SettingsWindow;
use ui::{ListItem, ListItemSpacing, TintColor, prelude::*};
use util::ResultExt as _;
use workspace::{MultiWorkspace, MultiWorkspaceEvent, Workspace};

pub use cloud_models_page::CloudModelsPage;
pub use more_page::MorePage;
pub use new_thread_page::NewThreadPage;
pub use projects_page::ProjectsPage;
pub use put_on_git_page::PutOnGitPage;

actions!(
    left_menu,
    [
        /// Opens the start page for a new agent thread.
        OpenNewThread,
        /// Opens the page with all projects.
        OpenProjects,
        /// Opens the page with the tasks that an agent does at a set time.
        OpenScheduledTasks,
        /// Opens the page with all remaining menu commands.
        OpenMore,
    ]
);

pub fn init(cx: &mut App) {
    settings_ui::embed_in_workspace(cx);
    second_brain_ui::init(cx);
    settings_sync::init(cx);
    learned_skills::init(cx);

    cx.observe_new(|workspace: &mut Workspace, _, cx| {
        workspace.enable_full_area::<AgentPanel>(cx);
        workspace
            .register_action(|workspace, _: &OpenNewThread, window, cx| {
                NewThreadPage::open(workspace, window, cx);
            })
            .register_action(|workspace, _: &OpenProjects, window, cx| {
                ProjectsPage::open(workspace, window, cx);
            })
            .register_action(|workspace, _: &OpenScheduledTasks, window, cx| {
                ScheduledTasksPage::open(workspace, window, cx);
            })
            .register_action(|workspace, _: &zed_actions::CloudModels, window, cx| {
                CloudModelsPage::open(workspace, window, cx);
            })
            .register_action(|workspace, _: &OpenMore, window, cx| {
                MorePage::open(workspace, window, cx);
            })
            .register_action(
                |workspace, _: &zed_actions::git_panel::PutOnGit, window, cx| {
                    put_on_git_page::put_open_project_on_git(workspace, window, cx);
                },
            );
    })
    .detach();

    cx.observe_new(|_: &mut MultiWorkspace, window, cx| {
        let Some(window) = window else {
            return;
        };
        let multi_workspace = cx.entity();
        cx.subscribe_in(
            &multi_workspace,
            window,
            |multi_workspace, _, event, window, cx| {
                if matches!(event, MultiWorkspaceEvent::ActiveWorkspaceChanged { .. }) {
                    close_pages_of_hidden_workspaces(multi_workspace, window, cx);
                }
            },
        )
        .detach();
        cx.defer_in(window, |multi_workspace, _, cx| {
            if multi_workspace.multi_workspace_enabled(cx) && !multi_workspace.sidebar_open() {
                multi_workspace.open_sidebar(cx);
            }
        });
    })
    .detach();
}

fn close_pages_of_hidden_workspaces(
    multi_workspace: &MultiWorkspace,
    window: &mut Window,
    cx: &mut App,
) {
    let hidden_workspaces = multi_workspace
        .workspaces()
        .filter(|workspace| *workspace != multi_workspace.workspace())
        .cloned()
        .collect::<Vec<_>>();
    for workspace in hidden_workspaces {
        workspace.update(cx, |workspace, cx| workspace.close_page(window, cx));
    }
}

fn menu_item(
    id: &'static str,
    label: &'static str,
    icon: IconName,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> ListItem {
    ListItem::new(id)
        .spacing(ListItemSpacing::Sparse)
        .inset(true)
        .rounded()
        .toggle_state(selected)
        .start_slot(Icon::new(icon).size(IconSize::Small).color(Color::Muted))
        .child(Label::new(label))
        .on_click(on_click)
}

fn update_workspace(
    workspace: &Entity<Workspace>,
    callback: fn(&mut Workspace, &mut Window, &mut Context<Workspace>),
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let workspace = workspace.downgrade();
    move |_, window, cx| {
        workspace
            .update(cx, |workspace, cx| callback(workspace, window, cx))
            .log_err();
    }
}

/// The part of the menu above the thread list.
pub fn render_top_items(workspace: &Entity<Workspace>, cx: &App) -> AnyElement {
    let (
        new_thread_open,
        projects_open,
        second_brain_open,
        local_agents_open,
        cloud_models_open,
        scheduled_open,
        skills_open,
        usage_open,
    ) = {
        let workspace = workspace.read(cx);
        (
            workspace.page::<NewThreadPage>().is_some(),
            workspace.page::<ProjectsPage>().is_some(),
            workspace.page::<SecondBrainPage>().is_some(),
            workspace.page::<LocalAgentsPage>().is_some(),
            workspace.page::<CloudModelsPage>().is_some(),
            workspace.page::<ScheduledTasksPage>().is_some(),
            workspace.page::<SkillsPage>().is_some(),
            workspace.page::<UsagePage>().is_some(),
        )
    };

    v_flex()
        .p_1p5()
        .gap_0p5()
        .child(
            div().px_1().pb_1().child(
                Button::new("left-menu-new-thread", "New thread")
                    .full_width()
                    .size(ButtonSize::Large)
                    .style(ButtonStyle::Tinted(TintColor::Accent))
                    .toggle_state(new_thread_open)
                    .start_icon(Icon::new(IconName::Plus).size(IconSize::Small))
                    .on_click(update_workspace(workspace, NewThreadPage::open)),
            ),
        )
        .child(menu_item(
            "left-menu-projects",
            "Projects",
            IconName::Folder,
            projects_open,
            update_workspace(workspace, ProjectsPage::open),
        ))
        .child(menu_item(
            "left-menu-second-brain",
            "Second Brain",
            IconName::Book,
            second_brain_open,
            update_workspace(workspace, SecondBrainPage::open),
        ))
        .child(menu_item(
            "left-menu-local-agents",
            "Local Agents",
            IconName::Server,
            local_agents_open,
            update_workspace(workspace, LocalAgentsPage::open_in_workspace),
        ))
        .child(menu_item(
            "left-menu-cloud-models",
            "Cloud Models",
            IconName::Cloud,
            cloud_models_open,
            update_workspace(workspace, CloudModelsPage::open),
        ))
        .child(menu_item(
            "left-menu-scheduled-tasks",
            "Scheduled tasks",
            IconName::Clock,
            scheduled_open,
            update_workspace(workspace, ScheduledTasksPage::open),
        ))
        .child(menu_item(
            "left-menu-skills",
            "Skills",
            IconName::Sparkle,
            skills_open,
            update_workspace(workspace, SkillsPage::open),
        ))
        .child(menu_item(
            "left-menu-usage",
            "Usage",
            IconName::Gauge,
            usage_open,
            update_workspace(workspace, UsagePage::open),
        ))
        .into_any_element()
}

/// The part of the menu below the thread list.
pub fn render_bottom_items(workspace: &Entity<Workspace>, cx: &App) -> AnyElement {
    let (settings_open, more_open) = {
        let workspace = workspace.read(cx);
        (
            workspace.page::<SettingsWindow>().is_some(),
            workspace.page::<MorePage>().is_some(),
        )
    };

    v_flex()
        .p_1p5()
        .gap_0p5()
        .border_t_1()
        .border_color(cx.theme().colors().border)
        .child(menu_item(
            "left-menu-settings",
            "Settings",
            IconName::Settings,
            settings_open,
            |_, window, cx| window.dispatch_action(zed_actions::OpenSettings.boxed_clone(), cx),
        ))
        .child(menu_item(
            "left-menu-more",
            "More",
            IconName::Ellipsis,
            more_open,
            update_workspace(workspace, MorePage::open),
        ))
        .into_any_element()
}

#[cfg(test)]
mod left_menu_tests;
