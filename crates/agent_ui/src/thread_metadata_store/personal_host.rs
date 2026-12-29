use agent::personal_host::{PersonalHost, ThreadPublished};
use gpui::App;

use super::{ThreadId, ThreadMetadataStore};

pub(super) fn observe_hosts(cx: &mut App) {
    cx.observe_new::<PersonalHost>(|_, _, cx| {
        let host = cx.entity();
        App::subscribe(cx, &host, |_, event: &ThreadPublished, cx| {
            let Some(store) = ThreadMetadataStore::try_global(cx) else {
                return;
            };
            let thread = event.0.clone();
            let loaded = store.read(cx).reload_task();
            cx.spawn(async move |cx| {
                loaded.await;
                store.update(cx, |store, cx| {
                    let state = thread.read(cx);
                    if state.is_draft_thread() {
                        return;
                    }
                    let thread_id = store
                        .entry_by_session(state.session_id())
                        .map(|entry| entry.thread_id)
                        .unwrap_or_else(ThreadId::new);
                    store.update_thread_metadata(thread_id, &thread, cx);
                });
            })
            .detach();
        })
        .detach();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::super::tests::{init_test, setup_panel_with_project};
    use super::ThreadMetadataStore;
    use agent::{ZED_AGENT_ID, personal_host::PersonalHost};
    use gpui::TestAppContext;
    use project::{FakeFs, Project};
    use std::path::Path;

    #[gpui::test]
    async fn personal_host_opens_live_session_from_sidebar(cx: &mut TestAppContext) {
        init_test(cx);
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree("/", serde_json::json!({ "project": {} }))
            .await;
        let project = Project::test(fs, [Path::new("/project")], cx).await;
        let (panel, mut window) = setup_panel_with_project(project.clone(), cx);
        window.run_until_parked();
        let host = cx
            .update(|cx| PersonalHost::new(project, cx))
            .expect("local host");
        let id = host
            .update(cx, |host, cx| host.open(None, cx))
            .await
            .expect("new session");
        let thread = host
            .read_with(cx, |host, _| host.thread(&id))
            .expect("live session");
        let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
        host.update(cx, |host, cx| {
            host.send(&id, uuid::Uuid::new_v4(), "hello".to_owned(), cx)
        })
        .expect("start hosted thread");
        window.run_until_parked();
        let sidebar_id = cx.read(|cx| {
            let item = ThreadMetadataStore::global(cx)
                .read(cx)
                .entry_by_session(&session_id)
                .expect("hosted thread in sidebar");
            assert!(!item.archived);
            assert_eq!(item.agent_id, *ZED_AGENT_ID);
            item.thread_id
        });
        panel.update_in(&mut window, |panel, window, cx| {
            panel.open_thread(session_id.clone(), None, None, window, cx);
        });
        window.run_until_parked();
        panel.read_with(&window, |panel, cx| {
            assert_eq!(panel.active_thread_id(cx), Some(sidebar_id));
            assert_eq!(panel.active_agent_thread(cx), Some(thread.clone()));
            assert_eq!(
                thread.read(cx).status(),
                acp_thread::ThreadStatus::Generating
            );
        });
        host.update(cx, |host, cx| host.stop(&id, cx))
            .await
            .expect("stop test turn");
        window.run_until_parked();
        assert_eq!(
            cx.read(|cx| ThreadMetadataStore::global(cx)
                .read(cx)
                .entries()
                .filter(|item| item.session_id.as_ref() == Some(&session_id))
                .count()),
            1
        );
    }
}
