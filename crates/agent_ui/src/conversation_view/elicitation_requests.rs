use super::ConversationView;
use crate::conversation_view::elicitation::{
    ElicitationCard, ElicitationCardHandlers, ElicitationFormState, should_render_elicitation,
};
use acp_thread::{AgentConnection, ElicitationEntryId, ElicitationStatus};
use agent_client_protocol::v2::schema as acp_v2;
use collections::HashSet;
use gpui::{App, WeakEntity, Window};
use std::rc::Rc;
use ui::prelude::*;
use util::ResultExt;

impl ConversationView {
    pub(super) fn sync_request_elicitation_states(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.request_elicitation_store() else {
            self.request_elicitation_form_states.clear();
            return;
        };

        let elicitations = store
            .read(cx)
            .elicitations()
            .iter()
            .map(|elicitation| {
                let is_pending = matches!(elicitation.status, ElicitationStatus::Pending { .. });
                let schema = match &elicitation.request.mode {
                    acp_v2::ElicitationMode::Form(mode) => Some((
                        mode.requested_schema.clone(),
                        elicitation.v1_string_patterns.clone(),
                    )),
                    _ => None,
                };
                (elicitation.id.clone(), is_pending, schema)
            })
            .collect::<Vec<_>>();

        let known_ids = elicitations
            .iter()
            .map(|(id, _, _)| id.clone())
            .collect::<HashSet<_>>();
        self.request_elicitation_form_states
            .retain(|id, _| known_ids.contains(id));

        for (id, is_pending, schema) in elicitations {
            if is_pending
                && let Some((schema, patterns)) = schema
                && !self.request_elicitation_form_states.contains_key(&id)
            {
                self.request_elicitation_form_states.insert(
                    id,
                    ElicitationFormState::with_v1_string_patterns(&schema, patterns, window, cx),
                );
            } else if !is_pending {
                self.request_elicitation_form_states.remove(&id);
            }
        }
    }

    pub(super) fn render_request_elicitations(
        &self,
        connection: &Rc<dyn AgentConnection>,
        view: WeakEntity<Self>,
        cx: &App,
    ) -> Vec<AnyElement> {
        let Some(store) = connection.request_elicitations() else {
            return Vec::new();
        };

        let handlers = Self::request_elicitation_card_handlers(view);
        let agent_display_name = self.agent_display_name(connection.as_ref(), cx);

        store
            .read(cx)
            .elicitations()
            .iter()
            .enumerate()
            .filter(|(_, elicitation)| should_render_elicitation(elicitation))
            .map(|(ix, elicitation)| {
                ElicitationCard::new(
                    ix,
                    elicitation,
                    agent_display_name.clone(),
                    self.request_elicitation_form_states.get(&elicitation.id),
                    handlers.clone(),
                )
                .render(cx)
                .into_any_element()
            })
            .collect()
    }

    fn request_elicitation_card_handlers(view: WeakEntity<Self>) -> ElicitationCardHandlers {
        ElicitationCardHandlers::new(
            {
                let view = view.clone();
                move |elicitation_id, window, cx| {
                    view.update(cx, |this, cx| {
                        this.submit_request_elicitation(elicitation_id, window, cx);
                    })
                    .log_err();
                }
            },
            {
                let view = view.clone();
                move |elicitation_id, window, cx| {
                    view.update(cx, |this, cx| {
                        this.decline_request_elicitation(elicitation_id, window, cx);
                    })
                    .log_err();
                }
            },
            {
                let view = view.clone();
                move |elicitation_id, window, cx| {
                    view.update(cx, |this, cx| {
                        this.cancel_request_elicitation(elicitation_id, window, cx);
                    })
                    .log_err();
                }
            },
            {
                let view = view.clone();
                move |elicitation_id, _window, cx| {
                    view.update(cx, |this, cx| {
                        this.dismiss_request_url_elicitation(elicitation_id, cx);
                    })
                    .log_err();
                }
            },
            move |_elicitation_id, url, _window, cx| cx.open_url(&url),
            {
                let view = view.clone();
                move |elicitation_id, field_name, value, cx| {
                    view.update(cx, |this, cx| {
                        this.update_request_elicitation_form_state(
                            &elicitation_id,
                            |form| form.set_boolean(&field_name, value),
                            cx,
                        );
                    })
                    .log_err();
                }
            },
            {
                let view = view.clone();
                move |elicitation_id, field_name, value, cx| {
                    view.update(cx, |this, cx| {
                        this.update_request_elicitation_form_state(
                            &elicitation_id,
                            |form| form.set_single_select(&field_name, value),
                            cx,
                        );
                    })
                    .log_err();
                }
            },
            move |elicitation_id, field_name, value, selected, cx| {
                view.update(cx, |this, cx| {
                    this.update_request_elicitation_form_state(
                        &elicitation_id,
                        |form| form.set_multi_select(&field_name, value, selected),
                        cx,
                    );
                })
                .log_err();
            },
        )
    }

    fn update_request_elicitation_form_state(
        &mut self,
        elicitation_id: &ElicitationEntryId,
        update: impl FnOnce(&mut ElicitationFormState),
        cx: &mut Context<Self>,
    ) {
        if let Some(form) = self.request_elicitation_form_states.get_mut(elicitation_id) {
            update(form);
            self.notify_request_elicitation_renderers(cx);
        }
    }

    fn notify_request_elicitation_renderers(&self, cx: &mut Context<Self>) {
        if let Some(active_thread) = self.active_thread().cloned() {
            active_thread.update(cx, |_thread, cx| cx.notify());
        }
        cx.notify();
    }

    fn submit_request_elicitation(
        &mut self,
        elicitation_id: ElicitationEntryId,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.request_elicitation_store() else {
            return;
        };

        let mode = store
            .read(cx)
            .elicitation(&elicitation_id)
            .map(|(_, elicitation)| elicitation.request.mode.clone());
        let Some(mode) = mode else {
            return;
        };

        match mode {
            acp_v2::ElicitationMode::Form(mode) => {
                let Some(state) = self
                    .request_elicitation_form_states
                    .get_mut(&elicitation_id)
                else {
                    return;
                };
                let Some(submission) = state.begin_submission(cx) else {
                    return;
                };
                let schema = mode.requested_schema;
                let validation_task = cx.background_spawn(async move {
                    let result = submission.validate(&schema);
                    (submission, result)
                });
                self.notify_request_elicitation_renderers(cx);
                cx.spawn(async move |this, cx| {
                    let (submission, result) = validation_task.await;
                    this.update(cx, |this, cx| {
                        let is_current = this
                            .request_elicitation_form_states
                            .get_mut(&elicitation_id)
                            .is_some_and(|state| {
                                state.validation_matches_current_values(&submission, cx)
                            });
                        if !is_current {
                            this.notify_request_elicitation_renderers(cx);
                            return;
                        }
                        match result {
                            Ok(content) => {
                                this.respond_to_request_elicitation(
                                    elicitation_id,
                                    acp_v2::CreateElicitationResponse::new(
                                        acp_v2::ElicitationAction::Accept(
                                            acp_v2::ElicitationAcceptAction::new().content(content),
                                        ),
                                    ),
                                    cx,
                                );
                            }
                            Err(errors) => {
                                this.update_request_elicitation_form_state(
                                    &elicitation_id,
                                    |state| state.set_errors(errors),
                                    cx,
                                );
                            }
                        }
                    })
                    .log_err();
                })
                .detach();
            }
            acp_v2::ElicitationMode::Url(_) => {
                self.respond_to_request_elicitation(
                    elicitation_id,
                    acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                        acp_v2::ElicitationAcceptAction::new(),
                    )),
                    cx,
                );
            }
            _ => {}
        }
    }

    fn decline_request_elicitation(
        &mut self,
        elicitation_id: ElicitationEntryId,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.respond_to_request_elicitation(
            elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Decline),
            cx,
        );
    }

    fn cancel_request_elicitation(
        &mut self,
        elicitation_id: ElicitationEntryId,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.respond_to_request_elicitation(
            elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Cancel),
            cx,
        );
    }

    fn dismiss_request_url_elicitation(
        &mut self,
        elicitation_id: ElicitationEntryId,
        cx: &mut Context<Self>,
    ) {
        self.request_elicitation_form_states.remove(&elicitation_id);
        if let Some(store) = self.request_elicitation_store() {
            store.update(cx, |store, cx| {
                store.cancel_elicitation(&elicitation_id, cx);
            });
        }
        self.notify_request_elicitation_renderers(cx);
    }

    fn respond_to_request_elicitation(
        &mut self,
        elicitation_id: ElicitationEntryId,
        response: acp_v2::CreateElicitationResponse,
        cx: &mut Context<Self>,
    ) {
        self.request_elicitation_form_states.remove(&elicitation_id);
        if let Some(store) = self.request_elicitation_store() {
            store.update(cx, |store, cx| {
                store.respond_to_elicitation(&elicitation_id, response, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn cancel_request_elicitations(&mut self, cx: &mut App) {
        self.request_elicitation_form_states.clear();
        if let Some(store) = self.request_elicitation_store() {
            store.update(cx, |store, cx| store.clear(cx));
        }
    }

    pub(super) fn clear_resolved_request_elicitations(&mut self, cx: &mut App) {
        if let Some(connection) = self.request_elicitation_connection() {
            self.clear_resolved_request_elicitations_for_connection(&connection, cx);
        }
    }

    pub(super) fn clear_resolved_request_elicitations_for_connection(
        &mut self,
        connection: &Rc<dyn AgentConnection>,
        cx: &mut App,
    ) {
        let Some(store) = connection.request_elicitations() else {
            return;
        };
        let cleared_ids = store.update(cx, |store, cx| store.clear_resolved(cx));
        for id in cleared_ids {
            self.request_elicitation_form_states.remove(&id);
        }
    }
}
