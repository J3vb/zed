use anyhow::{Result, ensure};
use personal_network::coordinator::{
    Archive, Board, ChatLine, MessageType, Metering, Overview, Prompt, Report, Section,
    TASK_PAGE_SIZE, TaskRow, Totals, View,
};
use uuid::Uuid;

use crate::{
    Counts, Engine, Group, Kind, MessageKind, Model, Question, State, Step, Task, WhenBusy,
};

impl Model {
    pub fn label(&self) -> String {
        if self.is_local() {
            self.model.0.to_string()
        } else {
            let provider = match self.provider.0.as_ref() {
                "openai-subscribed" => "ChatGPT subscription",
                "anthropic" => "Anthropic API",
                "openai" => "OpenAI API",
                other => other,
            };
            format!("{} · {provider}", self.model.0)
        }
    }
}

impl From<&Counts> for Totals {
    fn from(counts: &Counts) -> Self {
        Self {
            tasks: counts.tasks,
            calls: counts.calls,
            missing: counts.unreported,
            input: counts.tokens.input_tokens,
            output: counts.tokens.output_tokens,
            cache_read: counts.tokens.cache_read_input_tokens,
            cache_write: counts.tokens.cache_creation_input_tokens,
        }
    }
}

impl Engine {
    pub fn meter(&self, project: Option<&str>, from: u64, until: u64) -> Result<Metering> {
        if let Some(id) = project {
            self.project(id)?;
        }
        let usage = self.usage_for(from..until, None, project)?;
        Ok(Metering {
            local: (&usage.local).into(),
            completed: usage.total_tasks,
            by_model: usage
                .by_model
                .iter()
                .map(|(model, counts)| {
                    let name = if model.is_local() {
                        format!("{} (local)", model.label())
                    } else {
                        model.label()
                    };
                    (name, counts.into())
                })
                .collect(),
            estimates: self
                .settings
                .api_prices
                .iter()
                .map(|price| {
                    let name = if price.model.provider.0.as_ref() == "comparison" {
                        price.model.model.0.to_string()
                    } else {
                        price.model.label()
                    };
                    (name, usage.local.estimated_microdollars(price))
                })
                .collect(),
            ..Default::default()
        })
    }

    pub fn report(&self, project: &str, view: View, remote: bool) -> Result<Report> {
        self.project(project)?;
        match view {
            View::Summary => {
                let mut overview = Overview::default();
                for phase in ["queued", "running", "waiting"] {
                    let count = self.store.db.select_row_bound::<_, u32>(
                        "SELECT count(*) FROM tasks WHERE project=? AND phase=?",
                    )?((project, phase))?
                    .unwrap_or_default();
                    match phase {
                        "waiting" => overview.questions = count,
                        "running" => overview.working = count,
                        _ => overview.waiting = count,
                    }
                }
                Ok(Report::Summary(overview))
            }
            View::Chat {
                task,
                before,
                pages,
            } => Ok(Report::Chat(
                self.board(project, task, before, pages, remote)?,
            )),
            View::Usage { from, until } => Ok(Report::Usage(self.meter(
                remote.then_some(project),
                from,
                until,
            )?)),
        }
    }

    fn board(
        &self,
        project: &str,
        selected: Option<Uuid>,
        before: Option<u64>,
        pages: Archive,
        remote: bool,
    ) -> Result<Board> {
        let slots = self.slots()?;
        let coordinator = if remote {
            &self.local
        } else {
            self.settings
                .models
                .get(&Kind::Coordinator)
                .unwrap_or(&self.local)
        };
        let mut board = Board {
            slots: slots.limit,
            occupied: slots.occupied,
            waiting: slots.waiting,
            coordinator: coordinator.label(),
            ..Board::default()
        };
        // Open work is bounded by the queue limit. Page older history independently.
        let mut ids = self.store.db.select_bound::<_, Uuid>(
            "SELECT id FROM tasks WHERE project=? AND phase IN ('queued','running','joining','waiting') ORDER BY rowid",
        )?(project)?;
        for (phase, section) in [
            ("failed", Section::NeedsInput),
            ("review", Section::ReadyForReview),
            ("finished", Section::Done),
        ] {
            let count = self.store.db.select_row_bound::<_, u32>(
                "SELECT count(*) FROM tasks WHERE project=? AND parent IS NOT NULL AND phase=?",
            )?((project, phase))?
            .unwrap_or_default();
            let page = pages
                .count(section)
                .min(count.saturating_sub(1) / TASK_PAGE_SIZE);
            board.archived.set(section, count);
            board.pages.set(section, page);
            ids.extend(self.store.db.select_bound::<_, Uuid>(
                "SELECT id FROM tasks WHERE project=? AND parent IS NOT NULL AND phase=?
                 ORDER BY position DESC LIMIT ? OFFSET ?",
            )?((
                project,
                phase,
                TASK_PAGE_SIZE,
                page * TASK_PAGE_SIZE,
            ))?);
        }
        if let Some(id) = selected {
            ensure!(
                self.task(project, id)?.parent.is_some(),
                "Choose a task in this project"
            );
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        for id in ids {
            let task = self.store.load(id)?;
            if let State::Waiting { id, question } = &task.state
                && selected.is_none_or(|selected| selected == task.id)
                && board.prompts.len() < 12
            {
                board.prompts.push(Prompt {
                    task: task.id,
                    id: *id,
                    kind: task.prompt_kind(question, remote),
                    can_always_allow: !remote
                        && matches!(question, Question::Permission { .. })
                        && self.can_always_allow(&task)?,
                    text: question.title(&task)?,
                });
            }
            if task.parent.is_some() {
                board.tasks.push(self.row(&task, slots.occupied, remote)?);
            }
        }
        board.tasks.sort_by_key(|row| row.section);
        let before = before.unwrap_or(i64::MAX as u64);
        ensure!(before <= i64::MAX as u64, "Invalid conversation cursor");
        let query = if selected.is_some() {
            "SELECT sequence,task,kind,text FROM messages WHERE project=? AND task=?
             AND sequence<? ORDER BY sequence DESC LIMIT 33"
        } else {
            "SELECT sequence,task,kind,text FROM messages WHERE project=? AND visible=1
             AND ? IS NULL AND sequence<? ORDER BY sequence DESC LIMIT 33"
        };
        let mut rows = self
            .store
            .db
            .select_bound::<_, (u64, Uuid, String, String)>(query)?((
            project, selected, before,
        ))?;
        board.older = rows.len() > 32;
        rows.truncate(32);
        for (sequence, task, kind, text) in rows.into_iter().rev() {
            let title = board
                .tasks
                .iter()
                .find(|row| row.id == task)
                .map(|task| task.title.clone())
                .unwrap_or_else(|| "Coordinator".to_owned());
            let kind = match serde_json::from_str::<MessageKind>(&kind)? {
                MessageKind::Request => MessageType::User,
                MessageKind::Question => MessageType::Question,
                MessageKind::Step => MessageType::Step,
                MessageKind::Error => MessageType::Error,
                MessageKind::Answer => MessageType::Answer,
                MessageKind::Result => MessageType::Result,
            };
            board.lines.push(ChatLine {
                sequence,
                task,
                title,
                kind,
                text,
            });
        }
        Ok(board)
    }

    fn row(&self, task: &Task, occupied: u32, remote: bool) -> Result<TaskRow> {
        let (group, detail) = self.describe(task, occupied)?;
        let section = match group {
            Group::NeedsInput => Section::NeedsInput,
            Group::ReadyForReview => Section::ReadyForReview,
            Group::Working => Section::Working,
            Group::Waiting => Section::Waiting,
            Group::Done => Section::Done,
        };
        let next = self
            .settings
            .model(task, &self.local, 0)
            .unwrap_or_else(|| self.local.clone());
        let next_model = next.label();
        let shown = match &task.state {
            State::Waiting {
                question: Question::Permission { model: Some(model) },
                ..
            } => model.clone(),
            State::Queued if task.step == Step::Model => self
                .settings
                .model(task, &self.local, occupied)
                .unwrap_or(next),
            _ => task.last_model.clone().unwrap_or(next),
        };
        let directory = task.checkout.as_ref().map(|tree| {
            if remote {
                format!("worktrees/{}", task.id.simple())
            } else {
                tree.path.display().to_string()
            }
        });
        Ok(TaskRow {
            id: task.id,
            title: task.title.clone(),
            section,
            model: shown.label(),
            detail: detail
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(100)
                .collect(),
            branch: task.checkout.as_ref().map(|tree| tree.branch.clone()),
            directory,
            when_busy: match &task.routing.when_busy {
                WhenBusy::Wait => None,
                WhenBusy::Cloud(model) => Some(model.label()),
            },
            local_only: task.local_only,
            failed: task.state == State::Failed,
            next_model,
        })
    }
}
