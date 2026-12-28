use super::{
    DEFAULT_TAG, HubState, LocalAgentsPage, LocalFilter, Row, VersionsState, repository_of, tag_of,
};
use crate::local_models::{Fit, Hardware, default_version, fetch_versions, search_hub};
use gpui::PromptLevel;
use llama_cpp::{ModelAction, ModelEntry};
use std::time::Duration;
use ui::prelude::*;

impl LocalAgentsPage {
    fn query(&self, cx: &App) -> String {
        self.query_editor.read(cx).text(cx).trim().to_string()
    }

    pub(super) fn search(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let http_client = cx.http_client();
        if !matches!(self.hub, HubState::Loaded(_)) {
            self.hub = HubState::Loading;
        }
        self.search_task = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let result = search_hub(http_client.as_ref(), &query).await;
            this.update(cx, |this, cx| {
                this.hub = match result {
                    Ok(models) => HubState::Loaded(models),
                    Err(error) => HubState::Failed(format!("{error:#}").into()),
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub(super) fn load_versions(
        &mut self,
        repository: &str,
        install: bool,
        cx: &mut Context<Self>,
    ) {
        match self.versions.get_mut(repository) {
            Some(VersionsState::Loading {
                install: install_after,
                ..
            }) => {
                *install_after |= install;
                return;
            }
            Some(VersionsState::Loaded(_)) => {
                if install {
                    self.install_default(repository, cx);
                }
                return;
            }
            Some(VersionsState::Failed(_)) | None => {}
        }
        let http_client = cx.http_client();
        let task = cx.spawn({
            let repository = repository.to_string();
            async move |this, cx| {
                let result = fetch_versions(http_client.as_ref(), &repository).await;
                this.update(cx, |this, cx| {
                    let install = matches!(
                        this.versions.get(&repository),
                        Some(VersionsState::Loading { install: true, .. })
                    );
                    let state = match result {
                        Ok(versions) => VersionsState::Loaded(versions),
                        Err(error) => VersionsState::Failed(format!("{error:#}").into()),
                    };
                    if matches!(state, VersionsState::Failed(_)) {
                        this.expanded.insert(repository.clone());
                    }
                    this.versions.insert(repository.clone(), state);
                    if install {
                        this.install_default(&repository, cx);
                    }
                    cx.notify();
                })
                .ok();
            }
        });
        self.versions.insert(
            repository.to_string(),
            VersionsState::Loading {
                install,
                _task: task,
            },
        );
        cx.notify();
    }

    /// Installs the version that suits this computer, or shows the versions
    /// when there is none.
    fn install_default(&mut self, repository: &str, cx: &mut Context<Self>) {
        let Some(VersionsState::Loaded(versions)) = self.versions.get(repository) else {
            return;
        };
        let store = self.store.read(cx);
        let hardware = store.hardware();
        let installable = default_version(versions, hardware).filter(|version| {
            hardware.is_none_or(|hardware| hardware.fit(version.size) != Fit::TooBig)
        });
        let Some(version) = installable else {
            self.expanded.insert(repository.to_string());
            cx.notify();
            return;
        };
        let tag = version.tag.clone();
        self.selected_tags
            .insert(repository.to_string(), tag.clone());
        self.run(ModelAction::Download, format!("{repository}:{tag}"), cx);
    }

    pub(super) fn run(&mut self, action: ModelAction, model: String, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.run(action, model, cx));
    }

    pub(super) fn confirm_remove(
        &mut self,
        model: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Remove {model}?"),
            Some("This deletes the downloaded files. You can download them again later."),
            &["Remove", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                this.update(cx, |this, cx| this.run(ModelAction::Remove, model, cx))
                    .ok();
            }
        })
        .detach();
    }

    pub(super) fn rows(&self, cx: &App) -> Vec<Row> {
        let store = self.store.read(cx);
        let hub_models = match &self.hub {
            HubState::Loaded(models) => models.as_slice(),
            _ => &[],
        };
        let query = self.query(cx).to_lowercase();

        let mut rows = Vec::<Row>::new();
        for entry in store.engine().entries() {
            let repository = repository_of(&entry.id);
            if let Some(row) = rows.iter_mut().find(|row| row.repository == repository) {
                row.installed.push(entry.clone());
            } else {
                rows.push(Row {
                    repository: repository.to_string(),
                    hub_model: hub_models
                        .iter()
                        .find(|model| model.id == repository)
                        .cloned(),
                    installed: vec![entry.clone()],
                });
            }
        }
        rows.retain(|row| {
            row.hub_model.is_some() || row.repository.to_lowercase().contains(&query)
        });
        for model in hub_models {
            if !rows.iter().any(|row| row.repository == model.id) {
                rows.push(Row {
                    repository: model.id.clone(),
                    hub_model: Some(model.clone()),
                    installed: Vec::new(),
                });
            }
        }
        rows.retain(|row| {
            let installed = row.installed.iter().any(ModelEntry::is_downloaded);
            match self.filter {
                LocalFilter::All => true,
                LocalFilter::Installed => installed,
                LocalFilter::NotInstalled => !installed,
                LocalFilter::Fits => {
                    let tag = self.selected_tag(row, store.hardware());
                    self.size_of(row, tag.as_deref())
                        .zip(store.hardware())
                        .is_some_and(|((size, _), hardware)| hardware.fit(size) == Fit::Fits)
                }
            }
        });
        rows
    }

    /// The version a card acts on: the chosen one, else the installed one, else
    /// the one Install would pick. Absent while the versions are unknown.
    pub(super) fn selected_tag(&self, row: &Row, hardware: Option<&Hardware>) -> Option<String> {
        if let Some(tag) = self.selected_tags.get(&row.repository) {
            return Some(tag.clone());
        }
        if let Some(entry) = row.installed.first() {
            return tag_of(&entry.id).map(ToString::to_string);
        }
        match self.versions.get(&row.repository) {
            Some(VersionsState::Loaded(versions)) => {
                default_version(versions, hardware).map(|version| version.tag.clone())
            }
            _ => None,
        }
    }

    /// The download size of a version, and whether it is an estimate.
    pub(super) fn size_of(&self, row: &Row, tag: Option<&str>) -> Option<(u64, bool)> {
        if let Some(VersionsState::Loaded(versions)) = self.versions.get(&row.repository)
            && let Some(version) = versions
                .iter()
                .find(|version| Some(version.tag.as_str()) == tag)
        {
            return Some((version.size, false));
        }
        if tag.is_some_and(|tag| tag != DEFAULT_TAG) {
            return None;
        }
        let size = row.hub_model.as_ref()?.estimated_size()?;
        Some((size, true))
    }
}
