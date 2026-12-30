use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    task::{Kind, Model, WhenBusy},
    usage::ApiPrice,
};

pub const MAX_SLOTS: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    Allow,
    Ask,
    Deny,
}

/// What a task or the coordinator can only do with permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protected {
    ReadFiles,
    EditFiles,
    DeleteFiles,
    RunCommands,
    Push,
    Merge,
    UseCloudModel,
}

impl Protected {
    pub const ALL: [Self; 7] = [
        Self::ReadFiles,
        Self::EditFiles,
        Self::DeleteFiles,
        Self::RunCommands,
        Self::Push,
        Self::Merge,
        Self::UseCloudModel,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::ReadFiles => "Read files",
            Self::EditFiles => "Edit files",
            Self::DeleteFiles => "Delete files",
            Self::RunCommands => "Run commands",
            Self::Push => "Push to GitHub",
            Self::Merge => "Merge",
            Self::UseCloudModel => "Use a cloud model",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slots {
    pub used: u32,
    pub total: u32,
    pub waiting: u32,
}

/// Counts for the tasks that run on this PC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub coordinator_model: Option<Model>,
    pub local_slots: u32,
    pub when_busy: WhenBusy,
    pub models: BTreeMap<Kind, Model>,
    pub permissions: BTreeMap<Protected, Permission>,
    pub api_prices: Vec<ApiPrice>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            coordinator_model: None,
            local_slots: 2,
            when_busy: WhenBusy::Wait,
            models: BTreeMap::new(),
            permissions: BTreeMap::new(),
            api_prices: Vec::new(),
        }
    }
}

impl Settings {
    pub fn check(&self) -> Result<()> {
        ensure!(
            (1..=MAX_SLOTS).contains(&self.local_slots),
            "Choose between 1 and {MAX_SLOTS} local slots"
        );
        if let WhenBusy::Use(model) = &self.when_busy {
            ensure!(!model.is_local(), "Choose a model that is not local");
        }
        Ok(())
    }

    pub fn permission(&self, action: Protected) -> Permission {
        self.permissions
            .get(&action)
            .copied()
            .unwrap_or(match action {
                Protected::ReadFiles | Protected::EditFiles => Permission::Allow,
                _ => Permission::Ask,
            })
    }
}
