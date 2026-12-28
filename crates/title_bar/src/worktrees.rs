use super::{MAX_BRANCH_NAME_LENGTH, MAX_SHORT_SHA_LENGTH, TitleBar};
use git_ui_core::worktree_picker::WorktreePicker;
use gpui::{AnyElement, App, Context, Entity, IntoElement};
use platform_title_bar::TitleBarSettings;
use settings::Settings as _;
use ui::prelude::*;
use ui::{PopoverMenu, TintColor, Tooltip};

impl TitleBar {
    /// The left menu has a page with the commands of the application menu.
    pub(super) fn left_menu_visible(&self, cx: &App) -> bool {
        let full_area_enabled = self
            .workspace
            .upgrade()
            .is_some_and(|workspace| workspace.read(cx).full_area_enabled());
        full_area_enabled
            && self
                .multi_workspace
                .as_ref()
                .and_then(|multi_workspace| multi_workspace.upgrade())
                .is_some_and(|multi_workspace| {
                    multi_workspace.read(cx).sidebar_render_state(cx).open
                })
    }

    /// When a full-area page hides the status bar and the left menu is closed,
    /// the title bar offers a button to reopen the menu.
    pub(super) fn render_reopen_left_menu(&self, cx: &App) -> Option<AnyElement> {
        let workspace = self.workspace.upgrade()?;
        let workspace = workspace.read(cx);
        if !workspace.full_area_enabled() || !workspace.has_page() {
            return None;
        }
        let multi_workspace = self.multi_workspace.as_ref()?.upgrade()?;
        let multi_workspace_ref = multi_workspace.read(cx);
        let sidebar = multi_workspace_ref.sidebar_render_state(cx);
        if !multi_workspace_ref.multi_workspace_enabled(cx) || sidebar.open {
            return None;
        }
        let icon = match sidebar.side {
            settings::SidebarSide::Left => IconName::ThreadsSidebarLeftClosed,
            settings::SidebarSide::Right => IconName::ThreadsSidebarRightClosed,
        };
        let multi_workspace = multi_workspace.downgrade();
        Some(
            IconButton::new("reopen-left-menu", icon)
                .icon_size(IconSize::Small)
                .tooltip(|_, cx| {
                    Tooltip::for_action("Open Sidebar", &workspace::ToggleWorkspaceSidebar, cx)
                })
                .on_click(move |_, _, cx| {
                    if let Some(multi_workspace) = multi_workspace.upgrade() {
                        multi_workspace.update(cx, |multi_workspace, cx| {
                            multi_workspace.open_sidebar(cx);
                        });
                    }
                })
                .into_any_element(),
        )
    }

    pub(super) fn render_worktree_and_branch(
        &self,
        repository: Entity<project::git_store::Repository>,
        linked_worktree_name: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let workspace = self.workspace.upgrade()?;

        let (branch_name, icon_info, is_detached_head) = {
            let repo = repository.read(cx);

            let is_detached_head = repo.branch.is_none();

            let branch_name = repo
                .branch
                .as_ref()
                .map(|branch| branch.name())
                .map(|name| util::truncate_and_trailoff(name, MAX_BRANCH_NAME_LENGTH))
                .or_else(|| {
                    repo.head_commit.as_ref().map(|commit| {
                        commit
                            .sha
                            .chars()
                            .take(MAX_SHORT_SHA_LENGTH)
                            .collect::<String>()
                    })
                });

            let status = repo.status_summary();
            let tracked = status.index + status.worktree;
            let icon_info = if status.conflict > 0 {
                (IconName::Warning, Color::VersionControlConflict)
            } else if tracked.modified > 0 {
                (IconName::SquareDot, Color::VersionControlModified)
            } else if tracked.added > 0 || status.untracked > 0 {
                (IconName::SquarePlus, Color::VersionControlAdded)
            } else if tracked.deleted > 0 {
                (IconName::SquareMinus, Color::VersionControlDeleted)
            } else {
                (IconName::GitBranch, Color::Muted)
            };

            (branch_name, icon_info, is_detached_head)
        };

        let settings = TitleBarSettings::get_global(cx);
        let effective_repository = Some(repository);

        let in_linked_worktree = linked_worktree_name.is_some();
        let worktree_label: SharedString = linked_worktree_name.unwrap_or_else(|| "main".into());

        let (creation_in_progress, is_switch) = self
            .workspace
            .upgrade()
            .map(|ws| {
                let creation = ws.read(cx).active_worktree_creation();
                (creation.label.clone(), creation.is_switch)
            })
            .unwrap_or((None, false));
        let is_creating = creation_in_progress.is_some();

        let display_label: SharedString = if let Some(ref name) = creation_in_progress {
            if is_switch {
                format!("Loading {}…", name).into()
            } else {
                format!("Creating {}…", name).into()
            }
        } else {
            worktree_label.clone()
        };

        // Without a linked worktree the label would only repeat "main" next to the branch.
        let show_worktree = settings.show_worktree_name && (in_linked_worktree || is_creating);
        let worktree_button = show_worktree.then(|| {
            let project = self.project.clone();
            let workspace_handle = workspace.downgrade();
            PopoverMenu::new("worktree-picker-menu")
                .menu(move |window, cx| {
                    // When opened from the title bar, focus is on the trigger
                    // button (not a dock), so `focused_dock` is `None`. That's
                    // fine — there's no prior dock focus to restore.
                    Some(cx.new(|cx| {
                        WorktreePicker::new(project.clone(), workspace_handle.clone(), window, cx)
                    }))
                })
                .trigger_with_tooltip(
                    Button::new("worktree_picker_trigger", display_label)
                        .selected_style(ButtonStyle::Tinted(TintColor::Accent))
                        .label_size(LabelSize::Small)
                        .color(Color::Muted)
                        .tab_index(0isize)
                        .loading(is_creating)
                        .start_icon(
                            Icon::new(IconName::GitWorktree)
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                        ),
                    move |_window, cx| {
                        Tooltip::with_meta(
                            "Worktree",
                            Some(&zed_actions::git::Worktree),
                            format!("Currently In Use: {}", worktree_label),
                            cx,
                        )
                    },
                )
                .anchor(gpui::Anchor::TopLeft)
        });

        let branch_picker = branch_name.and_then(|branch_name| {
            settings.show_branch_name.then(|| {
                let branch_tooltip_label = branch_name.clone();
                let (branch_icon, branch_icon_color) = if settings.show_branch_status_icon {
                    icon_info
                } else {
                    (IconName::GitBranch, Color::Muted)
                };

                let trigger = if is_detached_head {
                    Button::new("project_branch_trigger", "Create Branch")
                        .selected_style(ButtonStyle::Tinted(TintColor::Accent))
                        .label_size(LabelSize::Small)
                        .tab_index(0isize)
                        .start_icon(
                            Icon::new(IconName::GitBranchPlus)
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                        )
                } else {
                    Button::new("project_branch_trigger", branch_name)
                        .selected_style(ButtonStyle::Tinted(TintColor::Accent))
                        .label_size(LabelSize::Small)
                        .color(Color::Muted)
                        .tab_index(0isize)
                        .start_icon(
                            Icon::new(branch_icon)
                                .size(IconSize::XSmall)
                                .color(branch_icon_color),
                        )
                };

                PopoverMenu::new("branch-menu")
                    .menu(move |window, cx| {
                        git_ui_core::build_branch_picker(
                            workspace.downgrade(),
                            effective_repository.clone(),
                            window,
                            cx,
                        )
                    })
                    .trigger_with_tooltip(trigger, move |_window, cx| {
                        let meta = if is_detached_head {
                            format!("Detached HEAD: {}", branch_tooltip_label)
                        } else {
                            format!("Currently Checked Out: {}", branch_tooltip_label)
                        };
                        Tooltip::with_meta(
                            "Branch & Stash",
                            Some(&zed_actions::git::Branch),
                            meta,
                            cx,
                        )
                    })
                    .anchor(gpui::Anchor::TopLeft)
            })
        });

        if worktree_button.is_none() && branch_picker.is_none() {
            return None;
        }

        let show_separator = worktree_button.is_some() && branch_picker.is_some();

        Some(
            h_flex()
                .gap_px()
                .children(worktree_button)
                .when(show_separator, |this| {
                    this.child(
                        Label::new("/")
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .alpha(0.25),
                    )
                })
                .children(branch_picker)
                .into_any_element(),
        )
    }
}
