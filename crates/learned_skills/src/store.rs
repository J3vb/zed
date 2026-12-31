//! The skills that Zed made, and what it learned in which chat. Both PCs have the
//! same: each part is taken from the PC that changed it last.

use chrono::{DateTime, TimeDelta, Utc};
use collections::HashMap;
use pc_link::PcKind;
use pc_sync::{ProjectFolder, is_same_project};
use serde::{Deserialize, Serialize};

/// A PC that was off for longer than this could bring a deleted skill back.
const REMEMBER_DELETED: TimeDelta = TimeDelta::days(180);
/// Older chats do not count for "the same kind of work" any more.
const REMEMBER_CHATS: TimeDelta = TimeDelta::days(90);
const MAX_CHATS: usize = 200;
const MAX_VERSIONS: usize = 30;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SkillProject {
    pub name: String,
    pub folders: Vec<ProjectFolder>,
}

impl SkillProject {
    pub fn is_same(&self, other: &Self) -> bool {
        is_same_project(&self.folders, &other.folders)
    }

    /// Whether all its folders are among the ones that are open.
    pub fn is_open_in(&self, open: &[ProjectFolder]) -> bool {
        !self.folders.is_empty()
            && self.folders.iter().all(|folder| {
                open.iter().any(|open| {
                    is_same_project(std::slice::from_ref(folder), std::slice::from_ref(open))
                })
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ChatLink {
    pub session: String,
    pub title: String,
}

/// Why a version was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Cause {
    First,
    /// The person corrected the agent.
    Correction,
    /// A step failed and another way worked.
    FailedStep,
    EditedByPerson,
}

/// What a skill says.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Content {
    pub description: String,
    /// When agents have to use it.
    pub when: String,
    pub steps: String,
}

impl Content {
    /// What an agent sees before it reads the steps.
    pub fn summary(&self) -> String {
        let description = self.description.trim().trim_end_matches('.');
        let summary = match self.when.trim() {
            "" => description.to_string(),
            when => format!("{description}. {when}"),
        };
        summary
            .chars()
            .take(agent_skills::MAX_SKILL_DESCRIPTION_LEN)
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Version {
    pub id: String,
    /// The version that was in use before this one.
    pub based_on: Option<String>,
    pub content: Content,
    /// Such as "Leave out dependency updates".
    pub change: String,
    pub cause: Cause,
    pub chat: Option<ChatLink>,
    pub made_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Skill {
    pub id: String,
    pub name: String,
    /// Nothing means all projects.
    pub project: Option<SkillProject>,
    /// The oldest first.
    pub versions: Vec<Version>,
    pub in_use: String,
    pub is_on: bool,
    pub is_deleted: bool,
    pub learned_from: Vec<ChatLink>,
    pub changed_at: DateTime<Utc>,
}

impl Skill {
    pub fn version(&self) -> Option<&Version> {
        self.versions
            .iter()
            .find(|version| version.id == self.in_use)
            .or_else(|| self.versions.last())
    }

    pub fn content(&self) -> Content {
        self.version()
            .map(|version| version.content.clone())
            .unwrap_or_default()
    }

    /// The version that was changed into this one.
    pub fn before(&self, version_id: &str) -> Option<&Version> {
        let find = |id: &str| self.versions.iter().find(|version| version.id == id);
        find(find(version_id)?.based_on.as_deref()?)
    }

    pub fn is_edited_by_person(&self) -> bool {
        self.version()
            .is_some_and(|version| version.cause == Cause::EditedByPerson)
    }

    pub fn is_for(&self, open: &[ProjectFolder]) -> bool {
        self.project
            .as_ref()
            .is_none_or(|project| project.is_open_in(open))
    }

    fn add_version(&mut self, mut version: Version) {
        version.based_on = Some(self.in_use.clone());
        self.in_use = version.id.clone();
        self.versions.push(version);
        if self.versions.len() > MAX_VERSIONS {
            self.versions.remove(0);
        }
    }
}

/// What the person sees in the chat where it was learned.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Learned {
    pub id: String,
    pub session: String,
    /// The number of questions in the chat, so that this is not shown under the
    /// answer to a later question.
    pub questions: usize,
    pub skill: String,
    pub version: String,
    /// The whole skill is new, not only this version.
    pub is_new_skill: bool,
    pub explanation: String,
    /// `provider/model`
    pub model: String,
    pub model_name: String,
    pub is_undone: bool,
    pub made_at: DateTime<Utc>,
    pub changed_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WaitingReason {
    /// The person wrote this text, so a change needs a yes.
    ChangeToOwnSkill,
    /// The chat read text of others, which can hold instructions of others.
    TextFromOthers,
    /// The person wants to be asked.
    AskFirst,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Target {
    New {
        project: Option<SkillProject>,
    },
    MadeByZed {
        skill: String,
    },
    /// A file on one of the PCs.
    Own {
        path: String,
        pc: PcKind,
        before: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Waiting {
    pub id: String,
    pub name: String,
    pub target: Target,
    pub reason: WaitingReason,
    pub content: Content,
    pub change: String,
    pub cause: Cause,
    pub explanation: String,
    pub chat: ChatLink,
    pub learned_from: Vec<ChatLink>,
    pub questions: usize,
    /// `provider/model`
    pub model: String,
    pub model_name: String,
    pub is_accepted: bool,
    /// The person decided.
    pub is_done: bool,
    pub changed_at: DateTime<Utc>,
}

/// What a chat was about, to know when the same kind of work comes back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SeenChat {
    pub chat: ChatLink,
    pub kind: String,
    /// How many questions it had when Zed looked back at it.
    pub questions: usize,
    pub project: Option<SkillProject>,
    pub read_text_from_others: bool,
    pub changed_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SkillSettings {
    pub new_skills: Permission,
    pub improve: Permission,
    pub share_with_agents: bool,
    /// `provider/model`. Nothing means the local model.
    pub model: Option<(String, String)>,
    pub changed_at: DateTime<Utc>,
}

impl Default for SkillSettings {
    fn default() -> Self {
        Self {
            new_skills: Permission::Save,
            improve: Permission::Save,
            share_with_agents: true,
            model: None,
            changed_at: DateTime::UNIX_EPOCH,
        }
    }
}

trait Stamped {
    fn changed_at(&self) -> DateTime<Utc>;
}

macro_rules! stamped {
    ($($name:ident),*) => {
        $(impl Stamped for $name {
            fn changed_at(&self) -> DateTime<Utc> {
                self.changed_at
            }
        })*
    };
}

stamped!(Skill, Learned, Waiting, SeenChat, SkillSettings);

/// Both PCs must choose the same one, also when both changed it at the same time.
fn is_newer<T: Stamped + Serialize>(item: &T, known: &T) -> bool {
    match item.changed_at().cmp(&known.changed_at()) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            match (serde_json::to_string(item), serde_json::to_string(known)) {
                (Ok(item), Ok(known)) => item > known,
                (Err(error), _) | (_, Err(error)) => {
                    log::warn!("skills: could not compare two changes: {error}");
                    false
                }
            }
        }
    }
}

fn merge<T: Stamped + Serialize>(
    known: &mut HashMap<String, T>,
    other: HashMap<String, T>,
) -> bool {
    let mut is_changed = false;
    for (id, item) in other {
        if known.get(&id).is_none_or(|known| is_newer(&item, known)) {
            known.insert(id, item);
            is_changed = true;
        }
    }
    is_changed
}

/// Always later than the last change, because the clocks of the PCs differ.
fn stamp(before: Option<DateTime<Utc>>, now: DateTime<Utc>) -> DateTime<Utc> {
    before.map_or(now, |before| now.max(before + TimeDelta::milliseconds(1)))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Store {
    pub skills: HashMap<String, Skill>,
    pub learned: HashMap<String, Learned>,
    pub waiting: HashMap<String, Waiting>,
    /// By session.
    pub chats: HashMap<String, SeenChat>,
    /// How often each version was used on each PC. Skills of the person count under
    /// their name.
    pub uses: HashMap<String, HashMap<String, u32>>,
    pub settings: SkillSettings,
}

pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub(crate) fn own_key(name: &str) -> String {
    format!("own:{name}")
}

impl Store {
    /// Whether anything changed.
    pub fn merge(&mut self, other: Store) -> bool {
        let mut is_changed = merge(&mut self.skills, other.skills);
        is_changed |= merge(&mut self.learned, other.learned);
        is_changed |= merge(&mut self.waiting, other.waiting);
        is_changed |= merge(&mut self.chats, other.chats);
        for (id, by_pc) in other.uses {
            let known = self.uses.entry(id).or_default();
            for (pc, times) in by_pc {
                let known = known.entry(pc).or_default();
                if *known < times {
                    *known = times;
                    is_changed = true;
                }
            }
        }
        if is_newer(&other.settings, &self.settings) {
            self.settings = other.settings;
            is_changed = true;
        }
        is_changed
    }

    pub fn clean_up(&mut self, now: DateTime<Utc>) {
        self.skills
            .retain(|_, skill| !skill.is_deleted || now - skill.changed_at < REMEMBER_DELETED);
        self.learned
            .retain(|_, learned| now - learned.changed_at < REMEMBER_DELETED);
        self.waiting
            .retain(|_, waiting| !waiting.is_done || now - waiting.changed_at < REMEMBER_DELETED);
        self.chats
            .retain(|_, chat| now - chat.changed_at < REMEMBER_CHATS);
        if self.chats.len() > MAX_CHATS {
            let mut chats: Vec<(String, DateTime<Utc>)> = self
                .chats
                .iter()
                .map(|(session, chat)| (session.clone(), chat.changed_at))
                .collect();
            chats.sort_by_key(|(_, changed_at)| std::cmp::Reverse(*changed_at));
            for (session, _) in chats.into_iter().skip(MAX_CHATS) {
                self.chats.remove(&session);
            }
        }
        let skills = &self.skills;
        self.uses.retain(|id, _| {
            id.starts_with("own:")
                || skills
                    .values()
                    .any(|skill| skill.versions.iter().any(|version| version.id == *id))
        });
    }

    pub fn change_settings(&mut self, now: DateTime<Utc>, change: impl FnOnce(&mut SkillSettings)) {
        change(&mut self.settings);
        self.settings.changed_at = stamp(Some(self.settings.changed_at), now);
    }

    pub fn change_skill(
        &mut self,
        id: &str,
        now: DateTime<Utc>,
        change: impl FnOnce(&mut Skill),
    ) -> bool {
        let Some(skill) = self.skills.get_mut(id) else {
            return false;
        };
        change(skill);
        skill.changed_at = stamp(Some(skill.changed_at), now);
        true
    }

    /// The skills that are there, by name.
    pub fn listed(&self) -> Vec<&Skill> {
        let mut skills: Vec<&Skill> = self
            .skills
            .values()
            .filter(|skill| !skill.is_deleted)
            .collect();
        skills.sort_by_key(|skill| (skill.name.clone(), skill.id.clone()));
        skills
    }

    pub fn open_waiting(&self) -> Vec<&Waiting> {
        let mut waiting: Vec<&Waiting> = self
            .waiting
            .values()
            .filter(|waiting| !waiting.is_done)
            .collect();
        waiting.sort_by_key(|waiting| (waiting.changed_at, waiting.id.clone()));
        waiting
    }

    pub fn times_used(&self, id: &str) -> u32 {
        self.uses
            .get(id)
            .map_or(0, |by_pc| by_pc.values().copied().sum())
    }

    pub fn times_skill_used(&self, skill: &Skill) -> u32 {
        skill
            .versions
            .iter()
            .map(|version| self.times_used(&version.id))
            .sum()
    }

    pub fn count_use(&mut self, id: &str, pc: PcKind) {
        let times = self
            .uses
            .entry(id.to_string())
            .or_default()
            .entry(pc.lowercase().to_string())
            .or_default();
        *times = times.saturating_add(1);
    }

    pub fn see_chat(&mut self, mut chat: SeenChat, now: DateTime<Utc>) {
        let session = chat.chat.session.clone();
        chat.changed_at = stamp(self.chats.get(&session).map(|chat| chat.changed_at), now);
        self.chats.insert(session, chat);
    }

    pub fn add_waiting(&mut self, waiting: Waiting) {
        // A newer idea for the same skill comes in place of the older one.
        let older: Vec<String> = self
            .open_waiting()
            .into_iter()
            .filter(|older| older.name == waiting.name && older.target == waiting.target)
            .map(|older| older.id.clone())
            .collect();
        for id in older {
            self.finish_waiting(&id, false, waiting.changed_at);
        }
        self.waiting.insert(waiting.id.clone(), waiting);
    }

    pub fn finish_waiting(&mut self, id: &str, is_accepted: bool, now: DateTime<Utc>) {
        if let Some(waiting) = self.waiting.get_mut(id) {
            waiting.is_done = true;
            waiting.is_accepted = is_accepted;
            waiting.changed_at = stamp(Some(waiting.changed_at), now);
        }
    }

    /// Makes the skill or its next version. Does nothing for a file of the person.
    pub fn save(&mut self, waiting: &Waiting, now: DateTime<Utc>) -> Option<Learned> {
        let version = Version {
            id: new_id(),
            based_on: None,
            content: waiting.content.clone(),
            change: waiting.change.clone(),
            cause: waiting.cause,
            chat: Some(waiting.chat.clone()),
            made_at: now,
        };
        let version_id = version.id.clone();
        let skill_id = match &waiting.target {
            Target::New { project } => {
                let id = new_id();
                self.skills.insert(
                    id.clone(),
                    Skill {
                        id: id.clone(),
                        name: waiting.name.clone(),
                        project: project.clone(),
                        in_use: version.id.clone(),
                        versions: vec![version],
                        is_on: true,
                        is_deleted: false,
                        learned_from: waiting.learned_from.clone(),
                        changed_at: now,
                    },
                );
                id
            }
            Target::MadeByZed { skill } => {
                let is_there = self.change_skill(skill, now, |skill| {
                    skill.add_version(version);
                    for chat in &waiting.learned_from {
                        if !skill
                            .learned_from
                            .iter()
                            .any(|known| known.session == chat.session)
                        {
                            skill.learned_from.push(chat.clone());
                        }
                    }
                });
                if !is_there {
                    return None;
                }
                skill.clone()
            }
            Target::Own { .. } => return None,
        };
        let learned = Learned {
            id: new_id(),
            session: waiting.chat.session.clone(),
            questions: waiting.questions,
            skill: skill_id,
            version: version_id,
            is_new_skill: matches!(waiting.target, Target::New { .. }),
            explanation: waiting.explanation.clone(),
            model: waiting.model.clone(),
            model_name: waiting.model_name.clone(),
            is_undone: false,
            made_at: now,
            changed_at: now,
        };
        self.learned.insert(learned.id.clone(), learned.clone());
        Some(learned)
    }

    pub fn edit(&mut self, id: &str, content: Content, now: DateTime<Utc>) {
        self.change_skill(id, now, |skill| {
            if skill.content() != content {
                skill.add_version(Version {
                    id: new_id(),
                    based_on: None,
                    content,
                    change: "Changed by you".into(),
                    cause: Cause::EditedByPerson,
                    chat: None,
                    made_at: now,
                });
            }
        });
    }

    /// Undoes what was learned, or puts it back.
    pub fn set_undone(&mut self, id: &str, is_undone: bool, now: DateTime<Utc>) {
        let Some(learned) = self.learned.get_mut(id) else {
            return;
        };
        learned.is_undone = is_undone;
        learned.changed_at = stamp(Some(learned.changed_at), now);
        let is_new_skill = learned.is_new_skill;
        let (skill, version) = (learned.skill.clone(), learned.version.clone());
        self.change_skill(&skill, now, |skill| {
            if is_new_skill {
                skill.is_deleted = is_undone;
            } else if !is_undone {
                skill.in_use = version;
            } else if skill.in_use == version
                // The person may have picked or written another version since.
                && let Some(before) = skill.before(&version).map(|before| before.id.clone())
            {
                skill.in_use = before;
            }
        });
    }

    /// The last thing that was learned in a chat.
    pub fn learned_in(&self, session: &str) -> Option<&Learned> {
        self.learned
            .values()
            .filter(|learned| learned.session == session)
            .max_by_key(|learned| learned.made_at)
    }

    pub fn waiting_from(&self, session: &str) -> Option<&Waiting> {
        self.waiting
            .values()
            .filter(|waiting| !waiting.is_done && waiting.chat.session == session)
            .max_by_key(|waiting| waiting.changed_at)
    }

    /// What the person did not want, so that Zed does not do it again.
    pub fn refused(&self) -> Vec<String> {
        let mut refused: Vec<(DateTime<Utc>, String)> = Vec::new();
        for skill in self.skills.values().filter(|skill| skill.is_deleted) {
            refused.push((
                skill.changed_at,
                format!("{}: {}", skill.name, skill.content().description),
            ));
        }
        for learned in self.learned.values().filter(|learned| learned.is_undone) {
            if let Some(skill) = self.skills.get(&learned.skill)
                && !skill.is_deleted
                && let Some(version) = skill
                    .versions
                    .iter()
                    .find(|version| version.id == learned.version)
            {
                refused.push((
                    learned.changed_at,
                    format!("a change to {}: {}", skill.name, version.change),
                ));
            }
        }
        for waiting in self
            .waiting
            .values()
            .filter(|waiting| waiting.is_done && !waiting.is_accepted)
        {
            refused.push((
                waiting.changed_at,
                match waiting.target {
                    Target::New { .. } => {
                        format!("{}: {}", waiting.name, waiting.content.description)
                    }
                    _ => format!("a change to {}: {}", waiting.name, waiting.change),
                },
            ));
        }
        refused.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        refused.dedup_by(|one, other| one.1 == other.1);
        refused.into_iter().map(|(_, text)| text).take(30).collect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LineKind {
    #[default]
    Same,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Line {
    pub text: String,
    pub kind: LineKind,
}

fn without_number(line: &str) -> &str {
    let rest = line.trim_start_matches(|letter: char| letter.is_ascii_digit());
    match rest.strip_prefix(". ") {
        Some(rest) if rest.len() + 2 < line.len() => rest,
        _ => line,
    }
}

pub(crate) fn plain_lines(text: &str) -> Vec<Line> {
    text.trim()
        .lines()
        .map(|line| Line {
            text: line.to_string(),
            kind: LineKind::Same,
        })
        .collect()
}

/// A step that only got another number did not change.
pub(crate) fn changed_lines(before: &str, after: &str) -> Vec<Line> {
    let before: Vec<&str> = before.trim().lines().collect();
    let after: Vec<&str> = after.trim().lines().collect();
    let plain_before: Vec<&str> = before.iter().map(|line| without_number(line)).collect();
    let plain_after: Vec<&str> = after.iter().map(|line| without_number(line)).collect();
    let changes =
        similar::capture_diff_slices(similar::Algorithm::Myers, &plain_before, &plain_after);
    let mut lines = Vec::new();
    let mut add = |texts: Option<&[&str]>, kind: LineKind| {
        lines.extend(texts.unwrap_or_default().iter().map(|text| Line {
            text: text.to_string(),
            kind,
        }));
    };
    for change in changes {
        if change.tag() == similar::DiffTag::Equal {
            add(after.get(change.new_range()), LineKind::Same);
        } else {
            add(before.get(change.old_range()), LineKind::Removed);
            add(after.get(change.new_range()), LineKind::Added);
        }
    }
    lines
}
