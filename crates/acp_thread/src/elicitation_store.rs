use super::elicitation;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use futures::channel::oneshot;
use gpui::{Context, EventEmitter, Task};
use std::mem;
use std::sync::Arc;
use ui::App;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ElicitationEntryId(pub Arc<str>);

#[derive(Debug)]
pub struct Elicitation {
    pub id: ElicitationEntryId,
    pub request: acp_v2::CreateElicitationRequest,
    pub v1_string_patterns: std::collections::BTreeMap<String, String>,
    pub status: ElicitationStatus,
}

#[derive(Debug)]
pub enum ElicitationStatus {
    Pending {
        respond_tx: oneshot::Sender<acp_v2::CreateElicitationResponse>,
    },
    Accepted,
    Declined,
    Canceled,
    Completed,
}

pub(super) enum ElicitationChange {
    Responded,
    Updated,
}

#[derive(Clone, Debug)]
pub enum ElicitationStoreEvent {
    ElicitationRequested(ElicitationEntryId),
    /// The request left `Pending`; this does not imply delivery to its response waiter.
    ElicitationResponded(ElicitationEntryId),
    ElicitationUpdated(ElicitationEntryId),
}

#[derive(Default)]
pub struct ElicitationStore {
    pub(super) elicitations: Vec<Elicitation>,
}

impl EventEmitter<ElicitationStoreEvent> for ElicitationStore {}

impl ElicitationStore {
    pub fn elicitations(&self) -> &[Elicitation] {
        &self.elicitations
    }

    pub(super) fn validate_request(
        request: &acp_v2::CreateElicitationRequest,
    ) -> Result<(), acp_v2::Error> {
        match &request.mode {
            acp_v2::ElicitationMode::Form(mode) => validate_form_schema(&mode.requested_schema)?,
            acp_v2::ElicitationMode::Url(mode) => {
                let url = url::Url::parse(&mode.url)
                    .map_err(|_| acp_v2::Error::invalid_params().data("invalid elicitation URL"))?;
                if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
                    return Err(acp_v2::Error::invalid_params()
                        .data("elicitation URL must use HTTP or HTTPS and include a host"));
                }
            }
            _ => {
                return Err(acp_v2::Error::invalid_params().data("unsupported elicitation mode"));
            }
        }

        Ok(())
    }

    pub(super) fn insert_pending_elicitation(
        &mut self,
        request: elicitation::ElicitationRequest,
    ) -> (
        ElicitationEntryId,
        oneshot::Receiver<acp_v2::CreateElicitationResponse>,
    ) {
        let (respond_tx, response_rx) = oneshot::channel();
        let id = ElicitationEntryId(Uuid::new_v4().to_string().into());
        self.elicitations.push(Elicitation {
            id: id.clone(),
            request: request.request,
            v1_string_patterns: request.v1_string_patterns,
            status: ElicitationStatus::Pending { respond_tx },
        });
        (id, response_rx)
    }

    pub(super) fn response_task(
        response_rx: oneshot::Receiver<acp_v2::CreateElicitationResponse>,
        cx: &App,
    ) -> Task<acp_v2::CreateElicitationResponse> {
        cx.foreground_executor().spawn(async move {
            response_rx.await.unwrap_or_else(|oneshot::Canceled| {
                acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Cancel)
            })
        })
    }

    fn emit_change(id: ElicitationEntryId, change: ElicitationChange, cx: &mut Context<Self>) {
        cx.emit(ElicitationStoreEvent::ElicitationUpdated(id.clone()));
        if matches!(change, ElicitationChange::Responded) {
            cx.emit(ElicitationStoreEvent::ElicitationResponded(id));
        }
    }

    fn respond_to_elicitation_entry(
        elicitation: &mut Elicitation,
        response: acp_v2::CreateElicitationResponse,
    ) -> bool {
        if !matches!(elicitation.status, ElicitationStatus::Pending { .. }) {
            return false;
        }
        let ElicitationStatus::Pending { respond_tx } = mem::replace(
            &mut elicitation.status,
            elicitation_status_for_response(&response),
        ) else {
            return false;
        };
        if respond_tx.send(response).is_err() {
            log::debug!("Elicitation waiter closed before its response was delivered");
        }
        true
    }

    fn complete_url_elicitation_entry(elicitation: &mut Elicitation) -> bool {
        let previous_status = mem::replace(&mut elicitation.status, ElicitationStatus::Completed);
        match previous_status {
            ElicitationStatus::Accepted => true,
            previous_status @ (ElicitationStatus::Pending { .. }
            | ElicitationStatus::Declined
            | ElicitationStatus::Canceled
            | ElicitationStatus::Completed) => {
                elicitation.status = previous_status;
                false
            }
        }
    }

    fn cancel_elicitation_entry(elicitation: &mut Elicitation) -> Option<ElicitationChange> {
        match mem::replace(&mut elicitation.status, ElicitationStatus::Canceled) {
            ElicitationStatus::Pending { respond_tx } => {
                if respond_tx
                    .send(acp_v2::CreateElicitationResponse::new(
                        acp_v2::ElicitationAction::Cancel,
                    ))
                    .is_err()
                {
                    log::debug!("Elicitation waiter closed before cancellation was delivered");
                }
                Some(ElicitationChange::Responded)
            }
            ElicitationStatus::Accepted
                if matches!(&elicitation.request.mode, acp_v2::ElicitationMode::Url(_)) =>
            {
                Some(ElicitationChange::Updated)
            }
            previous_status => {
                elicitation.status = previous_status;
                None
            }
        }
    }

    pub(super) fn respond_to_elicitation_by_id(
        &mut self,
        id: &ElicitationEntryId,
        response: acp_v2::CreateElicitationResponse,
    ) -> bool {
        let Some((_, elicitation)) = self.elicitation_mut(id) else {
            return false;
        };
        Self::respond_to_elicitation_entry(elicitation, response)
    }

    pub(super) fn complete_url_elicitation_by_id(&mut self, id: &ElicitationEntryId) -> bool {
        let Some((_, elicitation)) = self.elicitation_mut(id) else {
            return false;
        };
        Self::complete_url_elicitation_entry(elicitation)
    }

    pub(super) fn cancel_elicitation_by_id(
        &mut self,
        id: &ElicitationEntryId,
    ) -> Option<ElicitationChange> {
        let (_, elicitation) = self.elicitation_mut(id)?;
        Self::cancel_elicitation_entry(elicitation)
    }

    pub fn request_elicitation(
        &mut self,
        request: impl Into<elicitation::ElicitationRequest>,
        cx: &mut Context<Self>,
    ) -> Result<Task<acp_v2::CreateElicitationResponse>, acp_v2::Error> {
        self.request_elicitation_with_id(request, cx)
            .map(|(_, task)| task)
    }

    pub fn request_elicitation_with_id(
        &mut self,
        request: impl Into<elicitation::ElicitationRequest>,
        cx: &mut Context<Self>,
    ) -> Result<(ElicitationEntryId, Task<acp_v2::CreateElicitationResponse>), acp_v2::Error> {
        let request = request.into();
        Self::validate_request(&request.request)?;
        let (id, response_rx) = self.insert_pending_elicitation(request);
        cx.emit(ElicitationStoreEvent::ElicitationRequested(id.clone()));
        cx.notify();

        let task = Self::response_task(response_rx, cx);
        Ok((id, task))
    }

    pub fn respond_to_elicitation(
        &mut self,
        id: &ElicitationEntryId,
        response: acp_v2::CreateElicitationResponse,
        cx: &mut Context<Self>,
    ) {
        if !self.respond_to_elicitation_by_id(id, response) {
            return;
        }

        Self::emit_change(id.clone(), ElicitationChange::Responded, cx);
        cx.notify();
    }

    pub fn complete_url_elicitation(
        &mut self,
        elicitation_id: &acp_v2::ElicitationId,
        cx: &mut Context<Self>,
    ) {
        let Some(entry_id) = self.entry_id_for_url_elicitation(elicitation_id) else {
            return;
        };
        if !self.complete_url_elicitation_by_id(&entry_id) {
            return;
        }

        cx.emit(ElicitationStoreEvent::ElicitationUpdated(entry_id));
        cx.notify();
    }

    pub fn cancel_elicitation(&mut self, id: &ElicitationEntryId, cx: &mut Context<Self>) {
        let Some(change) = self.cancel_elicitation_by_id(id) else {
            return;
        };

        Self::emit_change(id.clone(), change, cx);
        cx.notify();
    }

    pub fn cancel_all(&mut self, cx: &mut Context<Self>) {
        for (id, change) in self.cancel_pending(|_| true) {
            Self::emit_change(id, change, cx);
        }
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        let changes = self.cancel_pending(|_| true);
        self.elicitations.clear();
        for (id, change) in changes {
            Self::emit_change(id, change, cx);
        }
        cx.notify();
    }

    pub fn clear_resolved(&mut self, cx: &mut Context<Self>) -> Vec<ElicitationEntryId> {
        let mut cleared_ids = Vec::new();
        self.elicitations.retain(|elicitation| {
            let keep = matches!(
                (&elicitation.status, &elicitation.request.mode),
                (ElicitationStatus::Pending { .. }, _)
                    | (ElicitationStatus::Accepted, acp_v2::ElicitationMode::Url(_))
            );
            if !keep {
                cleared_ids.push(elicitation.id.clone());
            }
            keep
        });

        if !cleared_ids.is_empty() {
            for id in &cleared_ids {
                cx.emit(ElicitationStoreEvent::ElicitationUpdated(id.clone()));
            }
            cx.notify();
        }

        cleared_ids
    }

    pub fn cancel_request(&mut self, request_id: &acp_v2::RequestId, cx: &mut Context<Self>) {
        self.cancel_request_entries(request_id, true, cx);
    }

    pub fn finish_request(&mut self, request_id: &acp_v2::RequestId, cx: &mut Context<Self>) {
        self.cancel_request_entries(request_id, false, cx);
    }

    fn cancel_request_entries(
        &mut self,
        request_id: &acp_v2::RequestId,
        include_accepted_urls: bool,
        cx: &mut Context<Self>,
    ) {
        let changes = self.cancel_pending(|elicitation| {
            matches!(
                elicitation.request.scope(),
                acp_v2::ElicitationScope::Request(scope) if &scope.request_id == request_id
            ) && (include_accepted_urls
                || matches!(elicitation.status, ElicitationStatus::Pending { .. }))
        });
        for (id, change) in changes {
            Self::emit_change(id, change, cx);
        }
        cx.notify();
    }

    pub fn elicitation(&self, id: &ElicitationEntryId) -> Option<(usize, &Elicitation)> {
        self.elicitations
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, elicitation)| {
                (&elicitation.id == id).then_some((index, elicitation))
            })
    }

    pub(super) fn entry_id_for_url_elicitation(
        &self,
        elicitation_id: &acp_v2::ElicitationId,
    ) -> Option<ElicitationEntryId> {
        self.elicitations.iter().rev().find_map(|elicitation| {
            if let acp_v2::ElicitationMode::Url(mode) = &elicitation.request.mode
                && &mode.elicitation_id == elicitation_id
            {
                Some(elicitation.id.clone())
            } else {
                None
            }
        })
    }

    fn elicitation_mut(&mut self, id: &ElicitationEntryId) -> Option<(usize, &mut Elicitation)> {
        self.elicitations
            .iter_mut()
            .enumerate()
            .rev()
            .find_map(|(index, elicitation)| {
                (&elicitation.id == id).then_some((index, elicitation))
            })
    }

    fn cancel_pending(
        &mut self,
        mut should_cancel: impl FnMut(&Elicitation) -> bool,
    ) -> Vec<(ElicitationEntryId, ElicitationChange)> {
        let mut changes = Vec::new();
        for elicitation in &mut self.elicitations {
            if should_cancel(elicitation)
                && let Some(change) = Self::cancel_elicitation_entry(elicitation)
            {
                changes.push((elicitation.id.clone(), change));
            }
        }
        changes
    }
}

/// Whether Zed can render a form property. Unknown property types and multi-select items
/// can't be rendered.
pub fn is_renderable_elicitation_property(property: &acp_v2::ElicitationPropertySchema) -> bool {
    match property {
        acp_v2::ElicitationPropertySchema::String(_)
        | acp_v2::ElicitationPropertySchema::Number(_)
        | acp_v2::ElicitationPropertySchema::Integer(_)
        | acp_v2::ElicitationPropertySchema::Boolean(_) => true,
        acp_v2::ElicitationPropertySchema::Array(schema) => matches!(
            schema.items,
            acp_v2::MultiSelectItems::String(_) | acp_v2::MultiSelectItems::Titled(_)
        ),
        _ => false,
    }
}

/// A form Zed can't render is rejected with `-32602` rather than answered with `decline` or
/// `cancel`, which would report a choice the user never made. Optional properties Zed can't
/// render are left out of the form instead.
fn validate_form_schema(schema: &acp_v2::ElicitationSchema) -> Result<(), acp_v2::Error> {
    let unrenderable = |reason: String| Err(acp_v2::Error::invalid_params().data(reason));
    for name in schema.required.iter().flatten() {
        match schema.properties.get(name) {
            None => return unrenderable(format!("required form property `{name}` is not defined")),
            Some(property) if !is_renderable_elicitation_property(property) => {
                return unrenderable(format!(
                    "required form property `{name}` has an unsupported type"
                ));
            }
            Some(_) => {}
        }
    }
    for (name, property) in &schema.properties {
        if let acp_v2::ElicitationPropertySchema::String(property) = property
            && property.enum_values.is_some()
            && property.one_of.is_some()
        {
            return unrenderable(format!(
                "form property `{name}` sets both `enum` and `oneOf`"
            ));
        }
    }
    Ok(())
}

fn elicitation_status_for_response(
    response: &acp_v2::CreateElicitationResponse,
) -> ElicitationStatus {
    match &response.action {
        acp_v2::ElicitationAction::Accept(_) => ElicitationStatus::Accepted,
        acp_v2::ElicitationAction::Decline => ElicitationStatus::Declined,
        acp_v2::ElicitationAction::Cancel => ElicitationStatus::Canceled,
        _ => ElicitationStatus::Canceled,
    }
}
