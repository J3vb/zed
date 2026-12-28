use super::{AcpThread, update_markdown_in_place};
use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use gpui::{AppContext, Context, Entity};
use markdown::Markdown;
use std::path::PathBuf;
use ui::App;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum PlanIdentity {
    Legacy,
    Keyed(acp_v2::PlanId),
}

#[derive(Debug, Default)]
pub struct Plan {
    pub content: PlanContent,
    pub meta: Option<acp_v2::Meta>,
    pub update_meta: Option<acp_v2::Meta>,
    /// Orders plans by their last meaningful change, so removing the visible plan can
    /// fall back to the next most recently changed one.
    last_changed: u64,
}

#[derive(Debug)]
pub enum PlanContent {
    Items(Vec<PlanEntry>),
    Markdown {
        markdown: Entity<Markdown>,
        /// The file the agent keeps this plan in. `markdown` is the plan to show either way.
        path: Option<PathBuf>,
    },
}

impl Default for PlanContent {
    fn default() -> Self {
        Self::Items(Vec::new())
    }
}

enum PlanContentUpdate {
    Items(Vec<acp_v2::PlanEntry>),
    Markdown {
        content: String,
        path: Option<PathBuf>,
    },
}

#[derive(Debug)]
pub struct PlanStats<'a> {
    pub in_progress_entry: Option<&'a PlanEntry>,
    pub pending: u32,
    pub completed: u32,
    pub cancelled: u32,
}

impl Plan {
    pub fn is_empty(&self, cx: &App) -> bool {
        match &self.content {
            PlanContent::Items(entries) => entries.is_empty(),
            PlanContent::Markdown { markdown, .. } => markdown.read(cx).source().trim().is_empty(),
        }
    }

    /// Structured entries for item-based plans. Markdown plans have none.
    pub fn entries(&self) -> &[PlanEntry] {
        match &self.content {
            PlanContent::Items(entries) => entries,
            PlanContent::Markdown { .. } => &[],
        }
    }

    pub fn stats(&self) -> PlanStats<'_> {
        let mut stats = PlanStats {
            in_progress_entry: None,
            pending: 0,
            completed: 0,
            cancelled: 0,
        };

        for entry in self.entries() {
            match &entry.source.status {
                acp_v2::PlanEntryStatus::InProgress => {
                    stats.in_progress_entry = stats.in_progress_entry.or(Some(entry));
                    stats.pending += 1;
                }
                acp_v2::PlanEntryStatus::Completed => {
                    stats.completed += 1;
                }
                acp_v2::PlanEntryStatus::Cancelled => {
                    stats.cancelled += 1;
                }
                _ => stats.pending += 1,
            }
        }

        stats
    }

    fn replace(
        &mut self,
        update: PlanContentUpdate,
        meta: Option<acp_v2::Meta>,
        update_meta: Option<acp_v2::Meta>,
        cx: &mut App,
    ) -> bool {
        let changed = match (&mut self.content, update) {
            (PlanContent::Items(old_entries), PlanContentUpdate::Items(entries)) => {
                replace_plan_entries(old_entries, entries, cx)
            }
            (
                PlanContent::Markdown { markdown, path },
                PlanContentUpdate::Markdown {
                    content,
                    path: new_path,
                },
            ) => {
                let content_changed = markdown.read(cx).source() != content.as_str();
                if content_changed {
                    update_markdown_in_place(markdown, &content, cx);
                }
                let path_changed = *path != new_path;
                *path = new_path;
                content_changed || path_changed
            }
            (_, PlanContentUpdate::Items(entries)) => {
                self.content = PlanContent::Items(
                    entries
                        .into_iter()
                        .map(|source| PlanEntry::new(source, cx))
                        .collect(),
                );
                true
            }
            (_, PlanContentUpdate::Markdown { content, path }) => {
                self.content = PlanContent::Markdown {
                    markdown: cx.new(|cx| Markdown::new(content.into(), None, None, cx)),
                    path,
                };
                true
            }
        };
        self.meta = meta;
        self.update_meta = update_meta;
        changed
    }
}

fn replace_plan_entries(
    old_entries: &mut Vec<PlanEntry>,
    entries: Vec<acp_v2::PlanEntry>,
    cx: &mut App,
) -> bool {
    let changed = old_entries.len() != entries.len()
        || old_entries.iter().zip(&entries).any(|(old, new)| {
            old.source.content != new.content
                || old.source.priority != new.priority
                || old.source.status != new.status
        });
    let new_length = entries.len();
    let mut entries = entries.into_iter();
    for (old, new) in old_entries.iter_mut().zip(entries.by_ref()) {
        if old.source.content != new.content {
            update_markdown_in_place(&old.content, &new.content, cx);
        }
        old.source = new;
    }
    old_entries.extend(entries.map(|source| PlanEntry::new(source, cx)));
    old_entries.truncate(new_length);
    changed
}

#[derive(Debug)]
pub struct PlanEntry {
    pub source: acp_v2::PlanEntry,
    pub content: Entity<Markdown>,
}

impl PlanEntry {
    fn new(source: acp_v2::PlanEntry, cx: &mut App) -> Self {
        Self {
            content: cx.new(|cx| Markdown::new(source.content.clone().into(), None, None, cx)),
            source,
        }
    }
}

pub(super) fn plan_id_from_v1(plan_id: acp_v1::PlanId) -> acp_v2::PlanId {
    acp_v2::PlanId::new(plan_id.0)
}

pub(super) fn plan_entry_from_v1(entry: acp_v1::PlanEntry) -> Result<acp_v2::PlanEntry> {
    let priority = match entry.priority {
        acp_v1::PlanEntryPriority::High => acp_v2::PlanEntryPriority::High,
        acp_v1::PlanEntryPriority::Medium => acp_v2::PlanEntryPriority::Medium,
        acp_v1::PlanEntryPriority::Low => acp_v2::PlanEntryPriority::Low,
        // V2 preserves future wire names through its Other variant.
        other => serde_json::from_value(serde_json::to_value(other)?)?,
    };
    let status = match entry.status {
        acp_v1::PlanEntryStatus::Pending => acp_v2::PlanEntryStatus::Pending,
        acp_v1::PlanEntryStatus::InProgress => acp_v2::PlanEntryStatus::InProgress,
        acp_v1::PlanEntryStatus::Completed => acp_v2::PlanEntryStatus::Completed,
        other => serde_json::from_value(serde_json::to_value(other)?)?,
    };
    Ok(acp_v2::PlanEntry::new(entry.content, priority, status).meta(entry.meta))
}

impl AcpThread {
    pub fn plan(&self) -> Option<&Plan> {
        self.plans.get(self.visible_plan.as_ref()?)
    }

    pub fn plan_by_id(&self, id: &acp_v2::PlanId) -> Option<&Plan> {
        self.plans.get(&PlanIdentity::Keyed(id.clone()))
    }

    pub fn update_plan(&mut self, request: acp_v1::Plan, cx: &mut Context<Self>) -> Result<()> {
        let entries = request
            .entries
            .into_iter()
            .map(plan_entry_from_v1)
            .collect::<Result<_>>()?;
        self.replace_plan(
            PlanIdentity::Legacy,
            PlanContentUpdate::Items(entries),
            request.meta,
            None,
            cx,
        );
        Ok(())
    }

    pub(super) fn apply_v1_plan_update(
        &mut self,
        update: acp_v1::PlanUpdate,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let update_meta = update.meta;
        match update.plan {
            acp_v1::PlanUpdateContent::Items(plan) => {
                let entries = plan
                    .entries
                    .into_iter()
                    .map(plan_entry_from_v1)
                    .collect::<Result<_>>()?;
                self.upsert_plan_items(
                    acp_v2::PlanItems::new(plan_id_from_v1(plan.plan_id), entries).meta(plan.meta),
                    update_meta,
                    cx,
                );
            }
            acp_v1::PlanUpdateContent::Markdown(plan) => self.upsert_plan_markdown(
                acp_v2::PlanMarkdown::new(plan_id_from_v1(plan.plan_id), plan.content)
                    .path(plan.path.map(acp_v2::AbsolutePath::new))
                    .meta(plan.meta),
                update_meta,
                cx,
            ),
            other => anyhow::bail!("unsupported plan update content: {other:?}"),
        }
        Ok(())
    }

    pub fn upsert_plan_items(
        &mut self,
        plan: acp_v2::PlanItems,
        update_meta: Option<acp_v2::Meta>,
        cx: &mut Context<Self>,
    ) {
        self.replace_plan(
            PlanIdentity::Keyed(plan.plan_id),
            PlanContentUpdate::Items(plan.entries),
            plan.meta,
            update_meta,
            cx,
        );
    }

    pub fn upsert_plan_markdown(
        &mut self,
        plan: acp_v2::PlanMarkdown,
        update_meta: Option<acp_v2::Meta>,
        cx: &mut Context<Self>,
    ) {
        let path_style = self.project.read(cx).path_style(cx);
        // ACP requires an absolute path. Like a malformed one, a relative path means the
        // plan has no file.
        let path = plan
            .path
            .map(acp_v2::AbsolutePath::into_inner)
            .filter(|path| {
                let is_absolute = path_style.is_absolute(path);
                if !is_absolute {
                    log::warn!("Ignoring relative plan file path {path:?}");
                }
                is_absolute
            });
        self.replace_plan(
            PlanIdentity::Keyed(plan.plan_id),
            PlanContentUpdate::Markdown {
                content: plan.content,
                path,
            },
            plan.meta,
            update_meta,
            cx,
        );
    }

    pub fn remove_plan(&mut self, plan_id: acp_v2::PlanId, cx: &mut Context<Self>) {
        let identity = PlanIdentity::Keyed(plan_id);
        if self.plans.remove(&identity).is_none() {
            return;
        }
        self.fall_back_from_visible_plan(&identity, cx);
        cx.notify();
    }

    /// A user dismissal (no visible plan) stays in effect; only an agent removing or emptying
    /// the plan on screen moves the panel to the next most recently changed plan. Empty plans
    /// are skipped because the panel hides them, which would mask a non-empty one.
    fn fall_back_from_visible_plan(&mut self, identity: &PlanIdentity, cx: &App) {
        if self.visible_plan.as_ref() == Some(identity) {
            self.visible_plan = self
                .plans
                .iter()
                .filter(|(_, plan)| !plan.is_empty(cx))
                .max_by_key(|(_, plan)| plan.last_changed)
                .map(|(identity, _)| identity.clone());
        }
    }

    fn replace_plan(
        &mut self,
        identity: PlanIdentity,
        update: PlanContentUpdate,
        meta: Option<acp_v2::Meta>,
        update_meta: Option<acp_v2::Meta>,
        cx: &mut Context<Self>,
    ) {
        let is_new = !self.plans.contains_key(&identity);
        let plan = self.plans.entry(identity.clone()).or_default();
        let changed = plan.replace(update, meta, update_meta, cx);
        if is_new || changed || identity == PlanIdentity::Legacy {
            self.plan_change_count += 1;
            plan.last_changed = self.plan_change_count;
            if plan.is_empty(cx) {
                self.fall_back_from_visible_plan(&identity, cx);
            } else {
                self.visible_plan = Some(identity);
            }
        }
        cx.notify();
    }

    pub(super) fn clear_completed_plan_entries(&mut self, cx: &mut Context<Self>) {
        // V1's next-turn cleanup is a compatibility policy, not authority to alter keyed plans.
        if let Some(Plan {
            content: PlanContent::Items(entries),
            ..
        }) = self.plans.get_mut(&PlanIdentity::Legacy)
        {
            entries
                .retain(|entry| !matches!(entry.source.status, acp_v2::PlanEntryStatus::Completed));
            if entries.is_empty() {
                self.fall_back_from_visible_plan(&PlanIdentity::Legacy, cx);
            }
        }
        cx.notify();
    }

    pub fn clear_plan(&mut self, cx: &mut Context<Self>) {
        self.visible_plan = None;
        cx.notify();
    }
}
