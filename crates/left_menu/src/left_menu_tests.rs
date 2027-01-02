use agent_ui::{
    Agent, AgentPanel, test_support::init_test, thread_metadata_store::ThreadMetadataStore,
};
use fs::FakeFs;
use gpui::{TestAppContext, VisualTestContext};
use project::Project;
use serde_json::json;
use workspace::item::test::TestItem;

use super::*;

async fn setup(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/shop", json!({ "main.py": "" })).await;
    cx.update(|cx| {
        <dyn fs::Fs>::set_global(fs.clone(), cx);
        agent::ThreadStore::init_global(cx);
        ThreadMetadataStore::init_global(cx);
        language_model::LanguageModelRegistry::test(cx);
        cx.set_menus([gpui::Menu::new("File")
            .items([gpui::MenuItem::action("New Window", workspace::NewWindow)])]);
        init(cx);
    });
    let project = Project::test(fs, ["/shop".as_ref()], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace =
        multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
    workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| AgentPanel::test_new(workspace, window, cx));
        workspace.add_panel(panel, window, cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

#[gpui::test]
async fn test_pages_replace_each_other(cx: &mut TestAppContext) {
    let (workspace, cx) = setup(cx).await;

    cx.dispatch_action(OpenProjects);
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, _| {
        workspace.page::<ProjectsPage>().is_some()
    }));

    cx.dispatch_action(OpenMore);
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, _| {
        assert!(workspace.page::<ProjectsPage>().is_none());
        assert!(workspace.page::<MorePage>().is_some());
    });
}

#[gpui::test]
async fn test_sending_a_message_opens_the_chat(cx: &mut TestAppContext) {
    let (workspace, cx) = setup(cx).await;
    workspace.update_in(cx, |workspace, window, cx| {
        workspace
            .panel::<AgentPanel>(cx)
            .unwrap()
            .update(cx, |panel, cx| panel.select_agent(Agent::Stub, window, cx));
    });

    cx.dispatch_action(OpenNewThread);
    cx.run_until_parked();
    let page = workspace
        .read_with(cx, |workspace, _| workspace.page::<NewThreadPage>())
        .unwrap();
    page.update(cx, |page, _| page.select_for_test(Agent::Stub));
    cx.simulate_input("Fix the export");
    cx.dispatch_action(menu::Confirm);
    cx.run_until_parked();

    workspace.read_with(cx, |workspace, cx| {
        assert!(!workspace.has_page());
        assert!(workspace.chat_fills_area(cx));
        let thread = workspace
            .panel::<AgentPanel>(cx)
            .unwrap()
            .read(cx)
            .active_agent_thread(cx)
            .expect("the new thread should be the active one");
        let text = thread.read(cx).to_markdown(cx);
        assert!(text.contains("Fix the export"), "{text}");
    });
}

#[gpui::test]
async fn test_opening_a_file_closes_the_page(cx: &mut TestAppContext) {
    let (workspace, cx) = setup(cx).await;
    cx.dispatch_action(OpenMore);
    cx.run_until_parked();

    workspace.update_in(cx, |workspace, window, cx| {
        let item = cx.new(TestItem::new);
        workspace.add_item_to_active_pane(Box::new(item), None, true, window, cx);
    });
    cx.run_until_parked();
    assert!(!workspace.read_with(cx, |workspace, _| workspace.has_page()));
}

/// For work of other programs, which the test's own clock knows nothing about.
fn wait_until(cx: &mut VisualTestContext, is_ready: impl Fn(&mut VisualTestContext) -> bool) {
    for _ in 0..600 {
        cx.run_until_parked();
        if is_ready(cx) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("it took too long");
}

#[gpui::test]
async fn test_make_a_git_folder(cx: &mut TestAppContext) {
    // Git itself runs outside of the test's own clock.
    cx.executor().allow_parking();
    let (workspace, cx) = setup(cx).await;
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("readme.md"), "hello\n").unwrap();
    std::fs::write(folder.path().join(".env"), "SOMETHING=1\n").unwrap();
    let path = folder.path().to_path_buf();
    workspace.update_in(cx, |workspace, window, cx| {
        PutOnGitPage::open(workspace, path.clone(), window, cx);
    });
    let page = workspace
        .read_with(cx, |workspace, _| workspace.page::<PutOnGitPage>())
        .unwrap();
    wait_until(cx, |cx| {
        page.read_with(cx, |page, _| page.is_checked_for_test())
    });
    assert!(!path.join(".git").exists());

    page.update_in(cx, |page, window, cx| {
        page.make_git_folder_for_test(window, cx)
    });
    wait_until(cx, |cx| {
        workspace.read_with(cx, |workspace, _| {
            workspace.page::<ProjectsPage>().is_some()
        })
    });
    assert!(path.join(".git").exists());
    let ignored = std::fs::read_to_string(path.join(".gitignore")).unwrap();
    assert_eq!(ignored, "/.env\n");
}

#[gpui::test]
async fn test_every_possible_key_gets_its_buttons(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (workspace, cx) = setup(cx).await;
    let folder = tempfile::tempdir().unwrap();
    let value = ["wK7pQz", "93nVbT", "55xRmLc8"].concat();
    let lines = (0..250)
        .map(|index| format!("const apiKey = \"{value}{index}\";\n"))
        .collect::<String>();
    std::fs::write(folder.path().join("keys.ts"), lines).unwrap();
    let path = folder.path().to_path_buf();
    workspace.update_in(cx, |workspace, window, cx| {
        PutOnGitPage::open(workspace, path, window, cx);
    });
    let page = workspace
        .read_with(cx, |workspace, _| workspace.page::<PutOnGitPage>())
        .unwrap();
    wait_until(cx, |cx| {
        page.read_with(cx, |page, _| page.is_checked_for_test())
    });
    let decided = page.update(cx, |page, _| {
        std::iter::from_fn(|| Some(page.allow_listed_for_test()).filter(|count| *count > 0))
            .sum::<usize>()
    });
    assert_eq!(decided, 250);
}

#[gpui::test]
async fn test_button_in_the_git_panel_opens_the_page(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (workspace, cx) = setup(cx).await;
    cx.dispatch_action(zed_actions::git_panel::PutOnGit);
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, _| {
        workspace.page::<PutOnGitPage>().is_some()
    }));
}

#[gpui::test]
async fn test_cloud_models_page(cx: &mut TestAppContext) {
    use agent_ui::{ThreadTarget, cloud_models::Subscription};
    use language_model::{
        LanguageModelProviderName, LanguageModelRegistry, fake_provider::FakeLanguageModelProvider,
    };

    let (workspace, cx) = setup(cx).await;
    cx.dispatch_action(zed_actions::CloudModels);
    cx.run_until_parked();
    let page = workspace
        .read_with(cx, |workspace, _| workspace.page::<CloudModelsPage>())
        .expect("the page should open without any subscription");
    cx.update(|_, cx| assert!(ThreadTarget::cloud_models(cx).is_empty()));

    let provider = std::sync::Arc::new(FakeLanguageModelProvider::new(
        Subscription::ChatGpt.provider_id(),
        LanguageModelProviderName::new("ChatGPT"),
    ));
    cx.update(|_, cx| {
        LanguageModelRegistry::global(cx)
            .update(cx, |registry, cx| registry.register_provider(provider, cx));
        let targets = ThreadTarget::cloud_models(cx);
        let [(subscription, target)] = targets.as_slice() else {
            panic!("expected only the default model");
        };
        assert_eq!(*subscription, Subscription::ChatGpt);
        assert_eq!(target.model.as_deref(), Some("openai-subscribed/fake"));
    });
    page.update_in(cx, |page, window, cx| {
        page.choose(Some(Subscription::ChatGpt), window, cx)
    });
    cx.run_until_parked();

    // Opening it again goes back to the overview.
    cx.dispatch_action(zed_actions::CloudModels);
    cx.run_until_parked();
    page.read_with(cx, |page, _| assert!(page.choosing.is_none()));
}
