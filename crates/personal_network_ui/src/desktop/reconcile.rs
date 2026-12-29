use super::{Delivery, Desktop, Draft, Pending, Selection, Tab};
use personal_network::{Action, Phase, Query, Request, Response, SharedProject, Update};
use uuid::Uuid;

const HISTORY_LENGTH: usize = 32;

impl Desktop {
    pub(super) fn synchronize(&mut self, projects: Vec<SharedProject>) {
        for project in &self.projects {
            if !projects.contains(project) {
                self.sequence.remove(&project.id);
                self.history.remove(&project.id);
                self.selected_result.remove(&project.id);
            }
        }
        self.projects = projects;
        if let Some(pending) = &mut self.pending {
            pending.delivery = Delivery::Checking;
            self.pending_requests
                .retain(|request| !matches!(request, Request::Status { .. }));
            self.pending_requests.push_front(Request::Status {
                project: pending.command.project.clone(),
                id: pending.command.id,
            });
        }
        let current = &self.selection;
        let selection = self
            .projects
            .iter()
            .find(|project| project.id == current.project)
            .map(|project| {
                let allowed = match current.tab {
                    Tab::Threads => project.rights.agent,
                    Tab::Files => true,
                    Tab::Notes => project.rights.notes,
                    Tab::Terminal => project.rights.terminal,
                };
                if allowed {
                    current.clone()
                } else {
                    Selection {
                        project: project.id.clone(),
                        tab: Tab::Files,
                        item: None,
                    }
                }
            })
            .unwrap_or_default();
        self.select(selection);
    }

    pub(super) fn received(&mut self, request: Request, response: Response) {
        match &request {
            Request::Read { .. } => self.reading = false,
            Request::Changes { .. } => self.polling_changes = false,
            _ => {}
        }
        match (request, response) {
            (Request::Voice(input), response) => {
                if let Some(voice) = &mut self.voice {
                    voice.received(input.conversation, response);
                }
            }
            (Request::Status { project, id }, Response::Status(Some(update)))
                if id == update.id =>
            {
                self.acknowledge(project, update)
            }
            (Request::Submit(command), Response::Status(Some(update)))
                if command.id == update.id =>
            {
                self.acknowledge(command.project, update)
            }
            (Request::Status { id, .. }, Response::Status(None))
                if self.pending_id() == Some(id) && self.checking() =>
            {
                if let Some(pending) = &mut self.pending {
                    pending.delivery = Delivery::Missing;
                }
                self.error = Some(
                    "The laptop has no record of this command. Check your draft before retrying."
                        .into(),
                );
            }
            (Request::Changes { project, .. }, Response::Changes { reset, updates }) => {
                if reset {
                    self.sequence.remove(&project);
                }
                for update in updates {
                    self.sequence
                        .entry(project.clone())
                        .and_modify(|sequence| *sequence = (*sequence).max(update.sequence))
                        .or_insert(update.sequence);
                    self.accept(&project, update);
                }
            }
            (Request::Read { project, query }, response) => {
                if project == self.selection.project {
                    self.read(query, response);
                }
            }
            (Request::Submit(command), Response::Error(problem))
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.command.id == command.id) =>
            {
                self.pending = None;
                self.error = Some(problem.to_string());
            }
            (Request::Status { id, .. }, Response::Error(problem))
                if self.pending_id() == Some(id) && self.checking() =>
            {
                if let Some(pending) = &mut self.pending {
                    pending.delivery = Delivery::Unconfirmed;
                }
                self.error = Some(format!("{problem} The previous outcome is unconfirmed."));
            }
            (_, Response::Error(problem)) => self.error = Some(problem.to_string()),
            _ => {}
        }
    }

    fn read(&mut self, query: Query, response: Response) {
        let selection = &self.selection;
        match (query, response) {
            (Query::Threads, Response::Entries(entries)) if selection.tab == Tab::Threads => {
                self.entries = entries;
            }
            (Query::Files { search }, Response::Entries(entries))
                if selection.tab == Tab::Files && search == self.search =>
            {
                self.entries = entries;
            }
            (Query::Notes { search }, Response::Entries(entries))
                if selection.tab == Tab::Notes && search == self.search =>
            {
                self.entries = entries;
            }
            (
                Query::Document { path, .. },
                Response::Document {
                    version,
                    text,
                    path: actual,
                },
            ) if selection.tab == Tab::Files
                && selection.item.as_ref() == Some(&path)
                && actual == path
                && !self.executing_selection() =>
            {
                let draft = self.drafts.entry(selection.clone()).or_default();
                if draft.merge_document(version, text) {
                    self.generation += 1;
                }
            }
            (Query::Note { id }, Response::Document { text, path, .. })
                if selection.tab == Tab::Notes
                    && selection.item.as_ref() == Some(&id)
                    && path == id =>
            {
                self.note = Some(text);
            }
            (
                Query::Thread { id, .. },
                Response::Thread {
                    revision,
                    progress,
                    answer,
                },
            ) if selection.tab == Tab::Threads
                && selection.item.as_ref() == Some(&id)
                && progress.thread.as_ref() == Some(&id) =>
            {
                self.thread_revision = Some(revision);
                self.thread = Some(progress);
                self.answer = answer;
                self.has_answer = true;
            }
            (_, Response::Error(problem)) => self.error = Some(problem.to_string()),
            _ => {}
        }
    }

    fn acknowledge(&mut self, project: String, mut update: Update) {
        if self.pending.as_ref().is_some_and(|pending| {
            pending.command.id == update.id && pending.command.project == project
        }) && let Some(pending) = self.pending.take()
        {
            // A change poll may already have returned a later result than the receipt.
            if let Some(previous) = self
                .history
                .get_mut(&project)
                .and_then(|history| history.remove(&update.id))
                && previous.sequence > update.sequence
            {
                update = previous;
            }
            self.selected_result.insert(project.clone(), update.id);
            self.accepted.insert(update.id, pending);
        }
        self.accept(&project, update);
    }

    fn accept(&mut self, project: &str, update: Update) {
        let history = self.history.entry(project.to_owned()).or_default();
        if history
            .get(&update.id)
            .is_some_and(|existing| existing.sequence >= update.sequence)
        {
            return;
        }
        let id = update.id;
        let progress = &update.progress;
        let started = progress.thread.is_some() && progress.phase.active();
        if history.len() >= HISTORY_LENGTH
            && !history.contains_key(&id)
            && let Some(oldest) = history
                .values()
                .filter(|item| !item.progress.phase.active())
                .min_by_key(|item| item.sequence)
                .map(|item| item.id)
        {
            history.remove(&oldest);
        }
        if (started || !progress.phase.active())
            && let Some(pending) = self.accepted.remove(&id)
        {
            self.finish(pending, &update);
        }
        self.history
            .entry(project.to_owned())
            .or_default()
            .insert(id, update);
    }

    fn finish(&mut self, pending: Pending, update: &Update) {
        let progress = &update.progress;
        let selected = self.selection == pending.selection;
        if matches!(
            progress.phase,
            Phase::Failed | Phase::Unknown | Phase::Interrupted | Phase::Expired
        ) {
            if selected {
                self.error =
                    Some("Check the last command on the laptop. Your draft was kept.".into());
                if self.selection.tab == Tab::Files {
                    self.refresh();
                }
            }
            return;
        }
        match pending.command.action {
            Action::Decision { .. } => {}
            Action::Edit { .. } => {
                if let Some(draft) = self.drafts.get_mut(&pending.selection) {
                    draft.base = pending.draft.text;
                    draft.awaiting_version = true;
                }
                if selected {
                    self.refresh();
                }
            }
            action => {
                let unchanged = self.drafts.get(&pending.selection).is_some_and(|draft| {
                    draft.text == pending.draft.text && draft.title == pending.draft.title
                });
                if unchanged {
                    self.drafts.remove(&pending.selection);
                    if selected {
                        self.generation += 1;
                    }
                }
                if !selected {
                    return;
                }
                if matches!(
                    action,
                    Action::Prompt {
                        thread: Some(_),
                        ..
                    }
                ) && let Some(thread) = &mut self.thread
                {
                    // The agent works on it now, also before the thread is read again.
                    thread.phase = progress.phase;
                    self.thread_revision = None;
                }
                if matches!(action, Action::Prompt { thread: None, .. })
                    && unchanged
                    && let Some(thread) = &progress.thread
                {
                    self.select(Selection {
                        item: Some(thread.clone()),
                        ..pending.selection
                    });
                    self.thread = Some(progress.clone());
                } else if matches!(action, Action::CreateNote { .. }) {
                    self.refresh();
                }
            }
        }
    }

    pub fn resolve_conflict(&mut self, generation: u64, expected_version: &str, keep: bool) {
        if generation == self.generation
            && let Some(draft) = self.drafts.get_mut(&self.selection)
            && draft
                .incoming
                .as_ref()
                .is_some_and(|(version, _)| version == expected_version)
        {
            draft.resolve(keep);
            self.generation += 1;
        }
    }

    pub fn results(&self) -> impl Iterator<Item = &Update> {
        self.history
            .get(&self.selection.project)
            .into_iter()
            .flat_map(|items| items.values())
    }

    pub fn show_result(&mut self, id: Uuid) {
        self.selected_result
            .insert(self.selection.project.clone(), id);
    }

    pub fn last_result(&self) -> Option<&Update> {
        let project = &self.selection.project;
        let history = self.history.get(project)?;
        self.selected_result
            .get(project)
            .and_then(|id| history.get(id))
            .or_else(|| history.values().max_by_key(|update| update.sequence))
    }
}

impl Draft {
    pub(super) fn known_version(&self) -> Option<Uuid> {
        if self.awaiting_version {
            return None;
        }
        let version = self
            .incoming
            .as_ref()
            .map(|(version, _)| version)
            .unwrap_or(&self.version);
        Uuid::parse_str(version).ok()
    }

    fn merge_document(&mut self, version: String, text: String) -> bool {
        self.awaiting_version = false;
        if self.version == version && !self.version.is_empty() {
            self.incoming = None;
            return false;
        }
        if self.text != self.base && self.base != text && self.text != text {
            self.incoming = Some((version, text));
            return false;
        }
        let replace_text = self.text == self.base && self.text != text;
        if replace_text {
            self.text.clone_from(&text);
        }
        let initial = self.version.is_empty();
        self.version = version;
        self.base = text;
        self.incoming = None;
        initial || replace_text
    }

    fn resolve(&mut self, keep_draft: bool) {
        if let Some((version, text)) = self.incoming.take() {
            if !keep_draft {
                self.text.clone_from(&text);
            }
            self.version = version;
            self.base = text;
        }
    }
}
