use serde::Deserialize;

#[derive(Deserialize)]
pub(crate) struct Skills {
    pub skills: Vec<Skill>,
    pub waiting: Vec<Waiting>,
    /// What was learned in a chat, by the title of that chat.
    pub learned: Vec<Learned>,
    pub local_model: String,
    #[serde(default)]
    pub settings: SkillSettings,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Skill {
    pub name: String,
    pub description: String,
    pub when: String,
    pub project: Option<String>,
    pub is_made_by_zed: bool,
    pub is_on: bool,
    pub times_used: usize,
    pub last_change: String,
    #[serde(default)]
    pub is_just_changed: bool,
    pub steps: Vec<Line>,
    #[serde(default)]
    pub versions: Vec<Version>,
    #[serde(default)]
    pub learned_from: Vec<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LineKind {
    #[default]
    Same,
    Added,
    Removed,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Line {
    pub text: String,
    #[serde(default)]
    pub kind: LineKind,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Version {
    pub change: String,
    pub result: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WaitingReason {
    /// The person wrote this skill, so a change needs a yes.
    ChangeToOwnSkill,
    /// The chat read text of others, which can hold instructions of others.
    TextFromOthers,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Waiting {
    pub name: String,
    pub reason: WaitingReason,
    pub explanation: String,
    pub lines: Vec<Line>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub accept: Option<String>,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Learned {
    pub chat: String,
    pub skill: String,
    #[serde(default)]
    pub lines: Vec<Line>,
    pub explanation: String,
    #[serde(default)]
    pub is_undone: bool,
}

impl Learned {
    /// Without lines the whole skill is new.
    pub fn is_new_skill(&self) -> bool {
        self.lines.is_empty()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Permission {
    Save,
    Ask,
    Off,
}

impl Permission {
    pub const ALL: [Self; 3] = [Self::Save, Self::Ask, Self::Off];

    pub fn label(self) -> &'static str {
        match self {
            Self::Save => "Save, with Undo",
            Self::Ask => "Ask me first",
            Self::Off => "Off",
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
pub(crate) struct SkillSettings {
    pub new_skills: Permission,
    pub improve: Permission,
    pub share_with_agents: bool,
}

impl Default for SkillSettings {
    fn default() -> Self {
        Self {
            new_skills: Permission::Save,
            improve: Permission::Save,
            share_with_agents: true,
        }
    }
}
