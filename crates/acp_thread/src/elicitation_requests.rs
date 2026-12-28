use super::{
    AcpThread, AcpThreadEvent, AgentThreadEntry, Elicitation, ElicitationChange,
    ElicitationEntryId, ElicitationStore, elicitation,
};
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use gpui::{Context, Task};

impl AcpThread {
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
        ElicitationStore::validate_request(&request.request)?;

        let (id, response_rx) = self.elicitations.insert_pending_elicitation(request);
        self.push_entry(AgentThreadEntry::Elicitation(id.clone()), cx);
        cx.emit(AcpThreadEvent::ElicitationRequested(id.clone()));

        let task = ElicitationStore::response_task(response_rx, cx);
        Ok((id, task))
    }

    pub(super) fn emit_elicitation_change(
        entry_index: usize,
        id: &ElicitationEntryId,
        change: ElicitationChange,
        cx: &mut Context<Self>,
    ) {
        cx.emit(AcpThreadEvent::EntryUpdated(entry_index));
        if matches!(change, ElicitationChange::Responded) {
            cx.emit(AcpThreadEvent::ElicitationResponded(id.clone()));
        }
    }

    pub fn respond_to_elicitation(
        &mut self,
        id: &ElicitationEntryId,
        response: acp_v2::CreateElicitationResponse,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.elicitation_entry_ix(id) else {
            return;
        };
        if !self.elicitations.respond_to_elicitation_by_id(id, response) {
            return;
        }

        Self::emit_elicitation_change(ix, id, ElicitationChange::Responded, cx);
    }

    pub fn complete_url_elicitation(
        &mut self,
        elicitation_id: &acp_v2::ElicitationId,
        cx: &mut Context<Self>,
    ) {
        let Some(entry_id) = self
            .elicitations
            .entry_id_for_url_elicitation(elicitation_id)
        else {
            return;
        };
        let Some(ix) = self.elicitation_entry_ix(&entry_id) else {
            return;
        };
        if !self.elicitations.complete_url_elicitation_by_id(&entry_id) {
            return;
        }

        cx.emit(AcpThreadEvent::EntryUpdated(ix));
    }

    pub fn cancel_elicitation(&mut self, id: &ElicitationEntryId, cx: &mut Context<Self>) {
        let Some(ix) = self.elicitation_entry_ix(id) else {
            return;
        };
        let Some(change) = self.elicitations.cancel_elicitation_by_id(id) else {
            return;
        };

        Self::emit_elicitation_change(ix, id, change, cx);
    }

    fn elicitation_entry_ix(&self, id: &ElicitationEntryId) -> Option<usize> {
        self.entries
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, entry)| {
                matches!(entry, AgentThreadEntry::Elicitation(elicitation_id) if elicitation_id == id)
                    .then_some(index)
            })
    }

    pub fn elicitation(&self, id: &ElicitationEntryId) -> Option<(usize, &Elicitation)> {
        let index = self.elicitation_entry_ix(id)?;
        let (_, elicitation) = self.elicitations.elicitation(id)?;
        Some((index, elicitation))
    }
}
