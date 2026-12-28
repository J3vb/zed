use super::{ThreadId, ThreadMetadata, ThreadMetadataStore, ThreadTitleChanged, ThreadTitleEdit};
use crate::agent_connection_store::AgentConnectedState;
use agent_client_protocol::v2::schema as acp;
use gpui::{Entity, Task};
use std::rc::Rc;
use ui::{Context, SharedString};

impl ThreadMetadataStore {
    pub fn edit_title(
        &mut self,
        thread_id: ThreadId,
        editor: &Entity<editor::Editor>,
        cx: &mut Context<Self>,
    ) {
        let Some(metadata) = self.entry(thread_id) else {
            return;
        };
        let previous_override = metadata.title_override.clone();
        let title = editor.read(cx).text(cx);
        self.title_edits
            .retain(|_, edit| edit.editor.is_upgradable());
        let editor = gpui::AnyWeakEntity::from(editor.downgrade());
        self.title_edits
            .entry(thread_id)
            .and_modify(|edit| edit.editor = editor.clone())
            .or_insert(ThreadTitleEdit {
                editor,
                previous_override,
            });
        if title.is_empty() {
            cx.emit(ThreadTitleChanged {
                thread_id,
                stored_title: None,
            });
        } else {
            self.set_title_override(thread_id, title.into(), cx);
        }
    }

    pub(crate) fn is_editing_title(
        &self,
        thread_id: ThreadId,
        editor: &Entity<editor::Editor>,
    ) -> bool {
        self.title_edits
            .get(&thread_id)
            .is_some_and(|edit| edit.editor.entity_id() == editor.entity_id())
    }

    pub fn finish_title_edit(
        &mut self,
        thread_id: ThreadId,
        editor: &Entity<editor::Editor>,
        cx: &mut Context<Self>,
    ) -> Option<SharedString> {
        if !self.is_editing_title(thread_id, editor) {
            return None;
        }
        let edit = self.title_edits.remove(&thread_id)?;
        let title = editor.read(cx).text(cx);
        if title.is_empty() {
            self.replace_title_override(thread_id, edit.previous_override, cx);
            return None;
        }
        self.entry(thread_id)?
            .title_override
            .clone()
            .filter(|current| current.as_ref() == title)
    }

    pub fn set_title_override(
        &mut self,
        thread_id: ThreadId,
        title: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.replace_title_override(thread_id, Some(title), cx);
    }

    fn replace_title_override(
        &mut self,
        thread_id: ThreadId,
        title_override: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let Some(existing) = self.entry(thread_id) else {
            return;
        };
        if existing.title_override != title_override {
            let metadata = ThreadMetadata {
                title_override,
                ..existing.clone()
            };
            self.save(metadata, cx);
        }
        cx.emit(ThreadTitleChanged {
            thread_id,
            stored_title: None,
        });
    }

    pub fn sync_session_title(
        &mut self,
        thread_id: ThreadId,
        session_id: acp::SessionId,
        title: SharedString,
        connection: impl Future<Output = Result<AgentConnectedState, acp_thread::LoadError>> + 'static,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        // Two editors can rename the same session while the first write is still in flight.
        self.title_writes
            .retain(|_, lock| Rc::strong_count(lock) > 1);
        let lock = self.title_writes.entry(thread_id).or_default().clone();
        cx.spawn(async move |store, cx| {
            let _guard = lock.lock().await;
            let is_current = |store: &Self, metadata: &ThreadMetadata| {
                let committed_override = store
                    .title_edits
                    .get(&thread_id)
                    .filter(|edit| edit.editor.is_upgradable())
                    .map_or(&metadata.title_override, |edit| &edit.previous_override);
                committed_override.as_ref() == Some(&title)
                    && metadata
                        .session_id
                        .as_ref()
                        .is_none_or(|id| id == &session_id)
            };
            let connection = connection.await;
            let request = store.update(cx, |store, cx| -> anyhow::Result<_> {
                if !store
                    .entry(thread_id)
                    .is_some_and(|metadata| is_current(store, metadata))
                {
                    return Ok(None);
                }
                let state = connection.map_err(|error| {
                    anyhow::anyhow!("Title saved in Zed. Could not connect to the agent: {error}")
                })?;
                Ok(state.connection.set_title(&session_id, title.clone(), cx))
            })??;
            let Some(request) = request else {
                return Ok(());
            };
            let result = request.await;
            store.update(cx, |store, cx| {
                let Some(mut metadata) = store
                    .entry(thread_id)
                    .filter(|metadata| is_current(store, metadata))
                    .cloned()
                else {
                    return Ok(());
                };
                let stored_title = result.map_err(|error| {
                    anyhow::anyhow!("Title saved in Zed. The agent could not save it: {error:#}")
                })?;
                metadata.title = Some(stored_title.clone());
                if let Some(edit) = store
                    .title_edits
                    .get_mut(&thread_id)
                    .filter(|edit| edit.editor.is_upgradable())
                {
                    edit.previous_override = None;
                } else {
                    metadata.title_override = None;
                }
                store.save(metadata, cx);
                cx.emit(ThreadTitleChanged {
                    thread_id,
                    stored_title: Some(stored_title),
                });
                Ok(())
            })?
        })
    }

    pub fn set_generated_title(
        &mut self,
        thread_id: ThreadId,
        title: SharedString,
        cx: &mut Context<Self>,
    ) {
        let Some(existing) = self.entry(thread_id) else {
            return;
        };
        if existing.title.as_ref() == Some(&title) && existing.title_override.is_none() {
            return;
        }
        let metadata = ThreadMetadata {
            title: Some(title),
            title_override: None,
            ..existing.clone()
        };
        self.save(metadata, cx);
    }
}
