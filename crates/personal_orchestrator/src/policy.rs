use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use language_model::{LanguageModelId, LanguageModelProviderId};
use serde::{Deserialize, Serialize};
pub use settings_content::ToolPermissionMode as Permission;

use crate::{
    ApiPrice,
    task::{Kind, Step, Task},
};

pub const LOCAL_PROVIDER: LanguageModelProviderId = LanguageModelProviderId::new("llama.cpp");

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub provider: LanguageModelProviderId,
    pub model: LanguageModelId,
}

impl Model {
    pub fn local(model: LanguageModelId) -> Self {
        Self {
            provider: LOCAL_PROVIDER,
            model,
        }
    }

    pub fn is_local(&self) -> bool {
        self.provider == LOCAL_PROVIDER
    }

    pub(crate) fn validate(&self) -> Result<()> {
        for name in [self.provider.0.as_ref(), self.model.0.as_ref()] {
            ensure!(
                !name.trim().is_empty() && name.len() <= 256 && !name.contains(char::is_control),
                "Choose a provider and a model from the laptop"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum WhenBusy {
    #[default]
    Wait,
    Cloud(Model),
}

impl WhenBusy {
    fn validate(&self) -> Result<()> {
        if let Self::Cloud(model) = self {
            model.validate()?;
            ensure!(!model.is_local(), "Choose a cloud model or wait");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Routing {
    pub model: Option<Model>,
    pub when_busy: WhenBusy,
}

impl Routing {
    pub(crate) fn validate(&self) -> Result<()> {
        if let Some(model) = &self.model {
            model.validate()?;
        }
        self.when_busy.validate()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    CreateWorktree,
    ReadFile,
    WriteFile,
    DeleteFile,
    RunCommand,
    #[serde(rename = "push_to_github")]
    PushToGitHub,
    Merge,
    UseCloud,
    Remember,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub max_local_agents: u16,
    pub when_busy: WhenBusy,
    pub models: BTreeMap<Kind, Model>,
    pub permissions: BTreeMap<Action, Permission>,
    pub api_prices: Vec<ApiPrice>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            max_local_agents: 2,
            when_busy: WhenBusy::Wait,
            models: BTreeMap::new(),
            permissions: BTreeMap::new(),
            api_prices: Vec::new(),
        }
    }
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=64).contains(&self.max_local_agents),
            "Choose between 1 and 64 local agents"
        );
        self.when_busy.validate()?;
        for model in self.models.values() {
            model.validate()?;
        }
        ensure!(self.api_prices.len() <= 128, "Too many API prices");
        let mut configured = std::collections::BTreeSet::new();
        for price in &self.api_prices {
            price.model.validate()?;
            ensure!(
                !price.model.is_local()
                    && configured.insert((&price.model.provider, &price.model.model)),
                "Choose a unique API model for each price"
            );
        }
        Ok(())
    }

    pub fn permission(&self, action: Action) -> Permission {
        self.permissions
            .get(&action)
            .copied()
            .unwrap_or(match action {
                Action::CreateWorktree | Action::ReadFile | Action::WriteFile => Permission::Allow,
                Action::UseCloud
                | Action::RunCommand
                | Action::DeleteFile
                | Action::Remember
                | Action::PushToGitHub
                | Action::Merge => Permission::Confirm,
            })
    }

    pub(crate) fn model(&self, task: &Task, local: &Model, occupied: u32) -> Option<Model> {
        // The current laptop server restricts incoming projects to its managed local model.
        if task.local_only {
            return (occupied < u32::from(self.max_local_agents)).then(|| local.clone());
        }
        let primary = task
            .routing
            .model
            .as_ref()
            .or_else(|| self.models.get(&task.kind))
            .unwrap_or(local);
        if primary.is_local() && occupied >= u32::from(self.max_local_agents) {
            return match &task.routing.when_busy {
                WhenBusy::Cloud(model) if self.permission(Action::UseCloud) != Permission::Deny => {
                    Some(model.clone())
                }
                _ => None,
            };
        }
        Some(primary.clone())
    }

    pub(crate) fn check(
        &self,
        step: &Step,
        model: Option<&Model>,
        ask_for_notes: bool,
    ) -> Permission {
        let action = match step {
            Step::Model if model.is_some_and(Model::is_local) => return Permission::Allow,
            Step::Model => Action::UseCloud,
            Step::Checkout => Action::CreateWorktree,
            Step::Tool(tool) => tool.action(),
        };
        match self.permission(action) {
            Permission::Allow if action == Action::Remember && ask_for_notes => Permission::Confirm,
            mode => mode,
        }
    }
}
