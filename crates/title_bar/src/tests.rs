use super::*;
use fs::Fs as _;
use gpui::{
    AnyWindowHandle, Empty, EntityId, SystemWindowTab, SystemWindowTabController, TestAppContext,
    VisualTestContext,
};
use platform_title_bar::SidebarWindowControls;
use settings::{SidebarSide, TitleBarVisibility};

#[gpui::test]
async fn test_title_bar_visibility(cx: &mut TestAppContext) {
    let (workspace, cx) = init_test(TitleBarVisibility::Never, cx).await;
    assert_eq!(chrome(&workspace, cx), Chrome::HIDDEN);

    set_visibility(Some(TitleBarVisibility::Always), cx);
    assert_eq!(chrome(&workspace, cx), Chrome::SHOWN);
    let title_bar = title_bar_id(&workspace, cx);

    cx.update_global::<SettingsStore, _>(|store, cx| {
        store.update_user_settings(cx, |settings| {
            settings.title_bar.get_or_insert_default().show_menus = Some(true);
        });
    });
    cx.run_until_parked();
    assert_eq!(title_bar_id(&workspace, cx), title_bar);

    toggle_fullscreen(&workspace, cx);
    assert_eq!(
        chrome(&workspace, cx),
        Chrome {
            title_bar: true,
            ..Chrome::HIDDEN
        }
    );

    set_visibility(Some(TitleBarVisibility::HideInFullScreen), cx);
    assert_eq!(chrome(&workspace, cx), Chrome::HIDDEN);

    toggle_fullscreen(&workspace, cx);
    assert_eq!(chrome(&workspace, cx), Chrome::SHOWN);

    toggle_fullscreen(&workspace, cx);
    assert_eq!(chrome(&workspace, cx), Chrome::HIDDEN);

    toggle_fullscreen(&workspace, cx);
    set_visibility(Some(TitleBarVisibility::Never), cx);
    assert_eq!(chrome(&workspace, cx), Chrome::HIDDEN);

    set_visibility(None, cx);
    assert_eq!(chrome(&workspace, cx), Chrome::SHOWN);
}

#[gpui::test]
async fn test_window_tabs_stay_mounted_without_title_bar(cx: &mut TestAppContext) {
    let other_window = cx.add_window(|_, _| Empty);
    let (workspace, cx) = init_test(TitleBarVisibility::Never, cx).await;
    workspace.update_in(cx, |_, window, cx| {
        let workspace_window = window.window_handle();
        SystemWindowTabController::add_tab(
            cx,
            workspace_window.window_id(),
            Vec::from([
                SystemWindowTab::new(SharedString::from("workspace"), workspace_window),
                SystemWindowTab::new(
                    SharedString::from("other"),
                    AnyWindowHandle::from(other_window),
                ),
            ]),
        );
        SystemWindowTabController::set_visible(cx, true);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(chrome(&workspace, cx), Chrome::HIDDEN);
    assert!(window_tabs_mounted(cx));

    set_visibility(Some(TitleBarVisibility::HideInFullScreen), cx);
    assert_eq!(chrome(&workspace, cx), Chrome::SHOWN);
    assert!(window_tabs_mounted(cx));

    toggle_fullscreen(&workspace, cx);
    assert_eq!(chrome(&workspace, cx), Chrome::HIDDEN);
    assert!(window_tabs_mounted(cx));
}

#[derive(Debug, PartialEq)]
struct Chrome {
    title_bar: bool,
    left_sidebar: SidebarWindowControls,
    right_sidebar: SidebarWindowControls,
}

impl Chrome {
    const SHOWN: Self = Self {
        title_bar: true,
        left_sidebar: SidebarWindowControls {
            traffic_lights: cfg!(target_os = "macos"),
            left: !cfg!(target_os = "macos"),
            right: false,
        },
        right_sidebar: SidebarWindowControls {
            traffic_lights: false,
            left: false,
            right: !cfg!(target_os = "macos"),
        },
    };
    const HIDDEN: Self = Self {
        title_bar: false,
        left_sidebar: NO_WINDOW_CONTROLS,
        right_sidebar: NO_WINDOW_CONTROLS,
    };
}

const NO_WINDOW_CONTROLS: SidebarWindowControls = SidebarWindowControls {
    traffic_lights: false,
    left: false,
    right: false,
};

#[gpui::test]
async fn test_delta_checkout_identity(cx: &mut TestAppContext) {
    let (_workspace, cx) = init_test(TitleBarVisibility::Always, cx).await;
    let fs = fs::FakeFs::new(cx.executor());
    let source = Path::new(util::path!("/repo"));
    let clone = Path::new(util::path!("/store/clones/thread-alpha/repo.git"));
    let checkout = Path::new(util::path!("/store/worktrees/thread-alpha/repo"));
    let source_objects = source.join(".git").join("objects");
    for directory in [
        source_objects.clone(),
        clone.join("delta"),
        clone.join("objects").join("info"),
        checkout.to_path_buf(),
    ] {
        fs.create_dir(&directory).await.unwrap();
    }
    for (file, content) in [
        (
            source.join(".git").join("HEAD"),
            "ref: refs/heads/main\n".to_string(),
        ),
        (clone.join("HEAD"), "ref: refs/heads/feature\n".to_string()),
        (clone.join("delta").join("copy-baseline"), String::new()),
        (
            clone.join("objects").join("info").join("alternates"),
            format!("{}\n", source_objects.display()),
        ),
        (
            checkout.join(".git"),
            format!("gitdir: {}\n", clone.display()),
        ),
    ] {
        fs.insert_file(file, content.into_bytes()).await;
    }
    let project = Project::test(fs, [source, checkout], cx).await;
    project
        .update(cx, |project, cx| project.git_scans_complete(cx))
        .await;

    let identities = project.read_with(cx, |project, cx| {
        let worktree_paths = project.worktree_paths(cx);
        [source, checkout].map(|folder_path| {
            delta_checkout_identity(&worktree_paths, folder_path, PathStyle::local())
                .map(|(source_path, worktree_name)| (source_path.to_path_buf(), worktree_name))
        })
    });
    assert_eq!(
        identities,
        [
            None,
            Some((source.to_path_buf(), SharedString::from("thread-alpha")))
        ]
    );
}

async fn init_test(
    visibility: TitleBarVisibility,
    cx: &mut TestAppContext,
) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        let mut settings = SettingsStore::test(cx);
        settings.update_user_settings(cx, |settings| {
            settings.title_bar.get_or_insert_default().show = Some(visibility);
        });
        cx.set_global(settings);
        cx.set_global(db::AppDatabase::test_new());
        theme_settings::init(theme::LoadThemes::JustBase, cx);
        command_palette_hooks::init(cx);
    });
    let project = Project::test(fs::FakeFs::new(cx.executor()), [], cx).await;
    cx.update(|cx| {
        let project = project.read(cx);
        call::init(project.client(), project.user_store(), cx);
        init(cx);
    });
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));
    cx.run_until_parked();
    (workspace, cx)
}

fn set_visibility(visibility: Option<TitleBarVisibility>, cx: &mut VisualTestContext) {
    cx.update_global::<SettingsStore, _>(|store, cx| {
        store.update_user_settings(cx, |settings| {
            settings.title_bar.get_or_insert_default().show = visibility;
        });
    });
    cx.run_until_parked();
}

fn toggle_fullscreen(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update_in(cx, |_, window, _| window.toggle_fullscreen());
    cx.run_until_parked();
}

fn chrome(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Chrome {
    workspace.update_in(cx, |workspace, window, cx| Chrome {
        title_bar: workspace.titlebar_item().is_some(),
        left_sidebar: SidebarWindowControls::new(SidebarSide::Left, window, cx),
        right_sidebar: SidebarWindowControls::new(SidebarSide::Right, window, cx),
    })
}

fn title_bar_id(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<EntityId> {
    workspace.read_with(cx, |workspace, _| {
        workspace.titlebar_item().map(|item| item.entity_id())
    })
}

fn window_tabs_mounted(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.debug_bounds("system-window-tabs")
        .is_some_and(|bounds| bounds.size.height > px(0.))
}
