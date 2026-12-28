use super::{
    AcpThread, AcpThreadEvent, AgentThreadEntry, ContextCompaction, ContextCompactionId,
    ContextCompactionStatus, ContextCompactionUpdate, MessageContent, MetadataUpdate,
};
use agent_client_protocol::v2::schema as acp_v2;
use gpui::Context;
use std::mem;

impl AcpThread {
    pub fn push_context_compaction(
        &mut self,
        compaction: ContextCompaction,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) =
            self.entries
                .iter()
                .enumerate()
                .rev()
                .find_map(|(ix, entry)| match entry {
                    AgentThreadEntry::ContextCompaction(c) if &c.id == &compaction.id => Some(ix),
                    _ => None,
                })
        {
            self.entries[ix] = AgentThreadEntry::ContextCompaction(compaction);
            cx.emit(AcpThreadEvent::EntryUpdated(ix));
        } else {
            self.push_entry(AgentThreadEntry::ContextCompaction(compaction), cx);
        }
    }

    pub fn upsert_context_compaction_update(
        &mut self,
        mut update: acp_v2::CompactionUpdate,
        cx: &mut Context<Self>,
    ) {
        let metadata = MetadataUpdate::V2(mem::take(&mut update.meta));
        self.upsert_context_compaction_update_inner(update, metadata, cx);
    }

    pub(super) fn upsert_context_compaction_update_inner(
        &mut self,
        update: acp_v2::CompactionUpdate,
        metadata: MetadataUpdate,
        cx: &mut Context<Self>,
    ) {
        let id = ContextCompactionId(update.compaction_id.0.clone());
        let language_registry = self.project.read(cx).languages().clone();

        if let Some((entry_index, compaction)) =
            self.entries
                .iter_mut()
                .enumerate()
                .rev()
                .find_map(|(entry_index, entry)| match entry {
                    AgentThreadEntry::ContextCompaction(compaction) if compaction.id == id => {
                        Some((entry_index, compaction))
                    }
                    _ => None,
                })
        {
            compaction.apply_update(update, metadata, &language_registry, cx);
            cx.emit(AcpThreadEvent::EntryUpdated(entry_index));
            return;
        }

        let mut compaction = ContextCompaction {
            id,
            status: ContextCompactionStatus::InProgress,
            error: None,
            summary: MessageContent::default(),
            meta: None,
        };
        compaction.apply_update(update, metadata, &language_registry, cx);
        self.push_entry(AgentThreadEntry::ContextCompaction(compaction), cx);
    }

    pub fn append_context_compaction_summary(
        &mut self,
        chunk: acp_v2::CompactionSummaryChunk,
        cx: &mut Context<Self>,
    ) {
        let language_registry = self.project.read(cx).languages().clone();
        if let Some((entry_index, compaction)) =
            self.entries
                .iter_mut()
                .enumerate()
                .rev()
                .find_map(|(entry_index, entry)| match entry {
                    AgentThreadEntry::ContextCompaction(compaction)
                        if compaction.id.0 == chunk.compaction_id.0 =>
                    {
                        Some((entry_index, compaction))
                    }
                    _ => None,
                })
        {
            // Chunk metadata is delivery-scoped, not a patch to the compaction record.
            compaction.append_summary(chunk.content, &language_registry, cx);
            cx.emit(AcpThreadEvent::EntryUpdated(entry_index));
            return;
        }
        let mut compaction = ContextCompaction {
            id: ContextCompactionId(chunk.compaction_id.0),
            status: ContextCompactionStatus::InProgress,
            error: None,
            summary: MessageContent::default(),
            meta: None,
        };
        compaction.append_summary(chunk.content, &language_registry, cx);
        self.push_entry(AgentThreadEntry::ContextCompaction(compaction), cx);
    }

    pub fn update_context_compaction(
        &mut self,
        update: ContextCompactionUpdate,
        cx: &mut Context<Self>,
    ) {
        let language_registry = self.project.read(cx).languages().clone();
        let Some((ix, compaction)) =
            self.entries
                .iter_mut()
                .enumerate()
                .rev()
                .find_map(|(ix, entry)| match entry {
                    AgentThreadEntry::ContextCompaction(c) if &c.id == &update.id => Some((ix, c)),
                    _ => None,
                })
        else {
            return;
        };

        if !update.summary_delta.is_empty() {
            compaction.append_summary(
                acp_v2::ContentBlock::Text(acp_v2::TextContent::new(update.summary_delta)),
                &language_registry,
                cx,
            );
        }

        if let Some(status) = update.status {
            compaction.status = status;
        }

        cx.emit(AcpThreadEvent::EntryUpdated(ix));
    }
}
