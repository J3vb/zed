use std::{path::Path, sync::Arc};

use anyhow::{Result, ensure};
use second_brain::{
    AgentWrites, FactOutcome, FactRequest, FactTarget, SecondBrain, SecondBrainError, scan_text,
    validate_project_slug,
};

use crate::Category;

#[derive(Clone)]
pub struct Memory {
    brain: Arc<SecondBrain>,
    writes: Arc<AgentWrites>,
    slug: String,
}

impl Category {
    fn file(&self) -> &'static str {
        match self {
            Self::Agreement => "memory/agreements.md",
            Self::Decision => "memory/decisions.md",
        }
    }
}

impl Memory {
    /// Pass both handles from the same opened notebook and the laptop's authorized project slug.
    pub fn new(brain: Arc<SecondBrain>, writes: Arc<AgentWrites>, slug: String) -> Result<Self> {
        validate_project_slug(&slug)?;
        Ok(Self {
            brain,
            writes,
            slug,
        })
    }

    pub(crate) fn identity(&self) -> (&Path, &str) {
        (self.brain.root_dir(), &self.slug)
    }

    pub(crate) fn ask_first(&self) -> bool {
        self.writes.ask_first()
    }

    fn path(&self, category: &Category) -> String {
        format!("projects/{}/{}", self.slug, category.file())
    }

    pub(crate) fn context(&self) -> Result<String> {
        let mut context = String::new();
        for category in [Category::Agreement, Category::Decision] {
            let note = match self.brain.read_note(&self.path(&category), None) {
                Ok(note) => note,
                Err(SecondBrainError::NoteNotFound(_)) => continue,
                Err(error) => return Err(error.into()),
            };
            ensure!(
                note.project.as_deref() == Some(self.slug.as_str()),
                "Unexpected project in Second Brain"
            );
            // AgentWrites appends to these notes. Keep the newest lines within the context budget.
            let mut remaining = 4096;
            let mut recent = Vec::new();
            for line in note.content.lines().rev() {
                if line.trim().is_empty() {
                    continue;
                }
                if line.len() + 1 > remaining {
                    break;
                }
                remaining -= line.len() + 1;
                recent.push(line);
            }
            recent.reverse();
            let text = recent.join("\n");
            ensure!(
                scan_text(&text, Default::default()).is_empty(),
                "Remove possible secrets from project memory"
            );
            context.push_str(category.file());
            context.push('\n');
            context.push_str(&text);
            context.push('\n');
        }
        Ok(context)
    }

    pub(crate) fn remember(
        &self,
        category: &Category,
        text: &str,
        approved: bool,
    ) -> Result<String> {
        let outcome = self.writes.add_fact(FactRequest {
            text: text.to_owned(),
            reason: "Project agreement or decision".to_owned(),
            agent: "Zed Personal coordinator".to_owned(),
            target: FactTarget::Project(self.slug.clone()),
            note: Some(category.file().to_owned()),
        })?;
        match outcome {
            FactOutcome::Saved(_) => {}
            FactOutcome::Waiting(entry) if approved => {
                // Only this newly created proposal has explicit consent for the exact text.
                self.writes.approve(&entry.id)?;
            }
            FactOutcome::Waiting(_) => return Ok("Pending review in Second Brain".to_owned()),
            FactOutcome::AlreadyThere { .. } => {
                // A duplicate may be an unapproved proposal belonging to a different agent.
                let expected = format!(
                    "- {}",
                    text.split_whitespace().collect::<Vec<_>>().join(" ")
                );
                let saved = match self.brain.read_note(&self.path(category), None) {
                    Ok(note) => note.content.lines().any(|line| line.trim_end() == expected),
                    Err(SecondBrainError::NoteNotFound(_)) => false,
                    Err(error) => return Err(error.into()),
                };
                if !saved {
                    return Ok("Pending review in Second Brain".to_owned());
                }
            }
        }
        Ok(format!("Saved in Second Brain at {}", category.file()))
    }
}
