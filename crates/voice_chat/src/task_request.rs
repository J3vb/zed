//! Recognizes "let Claude update the README" and the yes or no after it.
//! Simple rules instead of a model, so it works the same with every agent. The
//! person sees the task before it starts, so a wrong guess does no harm.

use std::ops::Range;

/// The names a person can mention. The answers point into these lists.
#[derive(Clone, Copy)]
pub struct Names<'a> {
    pub agents: &'a [String],
    pub projects: &'a [String],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MentionedProject {
    #[default]
    None,
    Known(usize),
    /// A project was meant, but not one of the known ones.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRequest {
    /// Empty when only the start of a task was asked for.
    pub prompt: String,
    pub agent: Option<usize>,
    pub project: MentionedProject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskReply {
    Yes,
    No,
    Change {
        agent: Option<usize>,
        project: Option<usize>,
    },
    Unclear,
}

const FILLERS: &[&str] = &[
    "ok", "oke", "oké", "okay", "hey", "hé", "ja", "en", "nou", "dus", "dan", "please", "yes",
    "and", "so", "well", "now",
];
const ARTICLES: &[&str] = &["het", "de", "the", "my", "mijn", "een", "a", "an"];
/// How the speech model writes names that are not in its vocabulary.
const HEARD_AS: &[(&str, &[&str])] = &[
    (
        "claude",
        &[
            "cloud", "clouds", "klaud", "klaude", "klod", "clod", "claud", "clot", "klaut",
            "clode", "klode", "clawd",
        ],
    ),
    (
        "codex",
        &["kodex", "codecs", "kodeks", "codeks", "codec", "codexs"],
    ),
    (
        "qwen",
        &[
            "quen", "kwen", "gwen", "gven", "queen", "quinn", "kwin", "quende", "kwende", "gwende",
        ],
    ),
    ("zed", &["zet", "zedd"]),
];

struct Words<'a> {
    text: &'a str,
    words: Vec<(Range<usize>, String)>,
}

impl<'a> Words<'a> {
    fn new(text: &'a str) -> Self {
        let mut words = Vec::new();
        let mut start = None;
        for (index, character) in text.char_indices() {
            if character.is_alphanumeric() {
                start.get_or_insert(index);
            } else if let Some(start) = start.take() {
                words.push((start..index, text[start..index].to_lowercase()));
            }
        }
        if let Some(start) = start {
            words.push((start..text.len(), text[start..].to_lowercase()));
        }
        Self { text, words }
    }

    fn get(&self, index: usize) -> &str {
        self.words.get(index).map_or("", |(_, word)| word.as_str())
    }

    fn is(&self, index: usize, options: &[&str]) -> bool {
        options.contains(&self.get(index))
    }

    fn skip(&self, mut index: usize, options: &[&str]) -> usize {
        while index < self.words.len() && self.is(index, options) {
            index += 1;
        }
        index
    }

    fn contains(&self, option: &[&str]) -> bool {
        self.words
            .iter()
            .any(|(_, word)| option.contains(&word.as_str()))
    }

    /// The words from one index up to another, as they were said.
    fn text(&self, range: Range<usize>) -> &'a str {
        let Some(words) = self.words.get(range).filter(|words| !words.is_empty()) else {
            return "";
        };
        match (words.first(), words.last()) {
            (Some((first, _)), Some((last, _))) => &self.text[first.start..last.end],
            _ => "",
        }
    }

    /// Which name starts at this word, and how many words it takes.
    fn name_at(&self, index: usize, names: &[String]) -> Option<(usize, usize)> {
        const LONGEST: usize = 5;
        for length in (1..=LONGEST).rev() {
            let Some(words) = self.words.get(index..index + length) else {
                continue;
            };
            let heard: String = words.iter().map(|(_, word)| word.as_str()).collect();
            let best = names
                .iter()
                .enumerate()
                .filter_map(|(name_index, name)| {
                    Some((distance_to_name(&heard, name)?, name_index))
                })
                .min();
            if let Some((_, name_index)) = best {
                return Some((name_index, length));
            }
        }
        None
    }

    fn find_name(&self, names: &[String]) -> Option<usize> {
        (0..self.words.len()).find_map(|index| Some(self.name_at(index, names)?.0))
    }

    /// The name that sounds most like something in this answer. Only for a
    /// question that asks for a name: in an ordinary message it finds too much.
    fn closest_name(&self, names: &[String]) -> Option<usize> {
        const LONGEST: usize = 4;
        // "Met Codex" said quickly is written as "Metcodeks".
        const JOINED: &[&str] = &["", "met", "with", "in"];
        let mut best: Option<(usize, usize)> = None;
        for start in 0..self.words.len() {
            for length in 1..=LONGEST {
                let Some(words) = self.words.get(start..start + length) else {
                    break;
                };
                let heard: String = words.iter().map(|(_, word)| word.as_str()).collect();
                for heard in JOINED
                    .iter()
                    .filter_map(|joined| heard.strip_prefix(joined))
                {
                    let heard = sound_of(heard);
                    for (index, name) in names.iter().enumerate() {
                        for name in spoken_forms(name) {
                            let name = sound_of(&name);
                            let distance = edit_distance(&heard, &name);
                            if name.len() >= 3
                                && distance <= name.len() / 4
                                && best.is_none_or(|(lowest, _)| distance < lowest)
                            {
                                best = Some((distance, index));
                            }
                        }
                    }
                }
            }
        }
        best.map(|(_, index)| index)
    }
}

/// Names are said without punctuation and version numbers: "Claude" for "Claude
/// Agent", "Qwen" for "Qwen4-35B-A3B". First the whole name, then the short one.
fn spoken_forms(name: &str) -> [String; 2] {
    let parts: Vec<String> = name
        .split(|character: char| !character.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_lowercase)
        .collect();
    let first = parts.first().cloned().unwrap_or_default();
    let letters = first.trim_end_matches(|character: char| character.is_ascii_digit());
    let short = if letters.len() >= 3 {
        letters.to_string()
    } else {
        first
    };
    [parts.concat(), short]
}

/// `None` when it is not this name.
fn distance_to_name(heard: &str, name: &str) -> Option<usize> {
    let [whole, short] = spoken_forms(name);
    if heard == whole || heard == short {
        return Some(0);
    }
    let is_known_mishearing = HEARD_AS
        .iter()
        .any(|(name, heard_as)| *name == short.as_str() && heard_as.contains(&heard));
    if is_known_mishearing {
        return Some(1);
    }
    // Short names are too easily another word.
    let allowed = match whole.chars().count() {
        0..=5 => return None,
        6..=9 => 1,
        _ => 2,
    };
    let distance =
        edit_distance(heard, &whole).min(edit_distance(&sound_of(heard), &sound_of(&whole)));
    (distance <= allowed).then_some(distance + 1)
}

/// Spells letters that sound alike the same, because the speech model writes an
/// English name as Dutch words: "oonkoort" for "OwnCord".
fn sound_of(word: &str) -> String {
    let mut sound = String::new();
    for character in word.chars() {
        let previous = sound.chars().last();
        let character = match character {
            'c' | 'q' => 'k',
            'd' => 't',
            'z' => 's',
            'v' => 'f',
            'y' => 'i',
            'x' => {
                if previous != Some('k') {
                    sound.push('k');
                }
                's'
            }
            'w' if previous.is_some_and(|previous| "aeiou".contains(previous)) => continue,
            other => other,
        };
        if !sound.ends_with(character) {
            sound.push(character);
        }
    }
    sound
}

fn edit_distance(left: &str, right: &str) -> usize {
    let right: Vec<char> = right.chars().collect();
    let mut row: Vec<usize> = (0..=right.len()).collect();
    for (left_index, left) in left.chars().enumerate() {
        let mut diagonal = left_index;
        let mut previous = left_index + 1;
        for (right, cell) in right.iter().zip(row.iter_mut().skip(1)) {
            let changed = diagonal + usize::from(left != *right);
            diagonal = *cell;
            previous = changed.min(previous + 1).min(*cell + 1);
            *cell = previous;
        }
        if let Some(first) = row.first_mut() {
            *first = left_index + 1;
        }
    }
    row.last().copied().unwrap_or_default()
}

/// Agent and project named between the request and the task, or after it.
#[derive(Default)]
struct Mentions {
    agent: Option<usize>,
    project: MentionedProject,
}

impl Mentions {
    /// "with Codex" or "in the project zed" at this word. Returns the next word.
    fn read(&mut self, words: &Words, index: usize, names: Names, is_end: bool) -> Option<usize> {
        if words.is(index, &["met", "with", "door", "by", "via", "using", "aan"])
            && let Some((agent, length)) = words.name_at(index + 1, names.agents)
        {
            let next = words.skip(index + 1 + length, &["agent"]);
            if !is_end || next == words.words.len() {
                self.agent = Some(agent);
                return Some(next);
            }
        }
        if !words.is(index, &["in", "voor", "for", "op", "on"]) {
            return None;
        }
        let mut next = words.skip(index + 1, ARTICLES);
        if words.is(next, &["ander", "andere", "other", "another", "different"])
            && words.is(next + 1, &["project"])
        {
            next += 2;
            if !is_end || next == words.words.len() {
                self.project = MentionedProject::Unknown;
                return Some(next);
            }
        }
        let says_project = words.is(next, &["project"]);
        if says_project {
            next += 1;
        }
        // The name itself can start with "my" or "the".
        let known = words
            .name_at(index + 1, names.projects)
            .map(|(project, length)| (project, index + 1 + length))
            .or_else(|| {
                let (project, length) = words.name_at(next, names.projects)?;
                Some((project, next + length))
            });
        let (project, next) = match known {
            Some((project, next)) => (
                MentionedProject::Known(project),
                words.skip(next, &["project"]),
            ),
            None if says_project && is_end && next + 1 == words.words.len() => {
                (MentionedProject::Unknown, next + 1)
            }
            None => return None,
        };
        if is_end && next != words.words.len() {
            return None;
        }
        self.project = project;
        Some(next)
    }
}

pub fn parse_task_request(text: &str, names: Names) -> Option<TaskRequest> {
    let words = Words::new(text);
    let start = words.skip(0, FILLERS);
    let mut mentions = Mentions::default();
    let mut index = agent_request(&words, start, names, &mut mentions)
        .or_else(|| start_request(&words, start, names, &mut mentions))?;

    let mut end = words.words.len();
    loop {
        if let Some(next) = mentions.read(&words, index, names, false) {
            index = next;
        } else if words.is(
            index,
            &[
                "om", "to", "die", "dat", "that", "which", "of", "eens", "even", "maar", "please",
            ],
        ) {
            index += 1;
        } else {
            break;
        }
    }
    // The last words, such as "in the project zed".
    let after_task = (index + 1..end).find(|start| {
        let mut found = Mentions {
            agent: mentions.agent,
            project: mentions.project,
        };
        let is_mention = found.read(&words, *start, names, true).is_some();
        if is_mention {
            mentions = found;
        }
        is_mention
    });
    if let Some(after_task) = after_task {
        end = after_task;
    }

    let prompt = words.text(index..end);
    let mut characters = prompt.chars();
    let prompt = characters
        .next()
        .map(|first| first.to_uppercase().chain(characters).collect())
        .unwrap_or_default();
    Some(TaskRequest {
        prompt,
        agent: mentions.agent,
        project: mentions.project,
    })
}

/// "Let Claude …", "Vraag aan Codex …", "Kun je Claude … laten".
fn agent_request(
    words: &Words,
    start: usize,
    names: Names,
    mentions: &mut Mentions,
) -> Option<usize> {
    let mut index = start;
    if words.is(index, &["kun", "kan", "wil", "can", "could", "will"])
        && words.is(index + 1, &["je", "you"])
    {
        index += 2;
    }
    if !words.is(
        index,
        &["laat", "let", "ask", "vraag", "have", "tell", "zeg"],
    ) {
        return None;
    }
    index = words.skip(index + 1, &["aan", "eens", "even", "tegen"]);
    let (agent, length) = words.name_at(index, names.agents)?;
    let next = words.skip(index + length, &["agent"]);
    // "Let Claude" alone is not a task.
    if next >= words.words.len() {
        return None;
    }
    mentions.agent = Some(agent);
    Some(next)
}

/// "Start a task …", "Start een nieuwe taak met Codex …".
fn start_request(
    words: &Words,
    start: usize,
    names: Names,
    mentions: &mut Mentions,
) -> Option<usize> {
    const TASK: &[&str] = &["taak", "task", "taken", "tasks"];
    let mut index = start;
    if words.is(index, &["starttaak", "starttask"]) {
        return Some(index + 1);
    }
    let starts = words.is(index, &["start", "begin", "launch"]);
    let makes = words.is(index, &["maak", "create", "make"]);
    if !starts && !makes {
        return None;
    }
    index = words.skip(index + 1, ARTICLES);
    let is_new = words.is(index, &["nieuwe", "new", "andere", "another"]);
    if is_new {
        index += 1;
    }
    if let Some((agent, length)) = words.name_at(index, names.agents)
        && words.is(index + length, TASK)
    {
        mentions.agent = Some(agent);
        index += length;
    }
    // "Create a task list" is about code, so making one has to be about a new one.
    if !words.is(index, TASK) || (makes && !is_new) {
        return None;
    }
    Some(index + 1)
}

/// What the person says while Zed asks whether to start the task.
pub fn parse_task_reply(text: &str, names: Names) -> TaskReply {
    const YES: &[&str] = &[
        "ja", "ya", "jawel", "yes", "yep", "yeah", "ok", "oke", "oké", "okay", "prima", "goed",
        "start", "starten", "graag", "sure", "go", "doe", "klopt", "zeker", "correct", "perfect",
    ];
    const AROUND_YES: &[&str] = &[
        "maar",
        "dat",
        "het",
        "is",
        "hoor",
        "please",
        "ahead",
        "do",
        "it",
        "that",
        "alsjeblieft",
        "taak",
        "de",
        "the",
        "task",
    ];
    const NO: &[&str] = &[
        "nee",
        "neen",
        "ne",
        "ni",
        "no",
        "nope",
        "stop",
        "annuleer",
        "annuleren",
        "cancel",
        "niet",
    ];
    const LONGEST_REPLY: usize = 7;

    let words = Words::new(text);
    if words.words.is_empty() || words.words.len() > LONGEST_REPLY {
        return TaskReply::Unclear;
    }
    // "Zed" is an agent and can also be a project, so "in" and "with" decide.
    let mut mentions = Mentions::default();
    for index in 0..words.words.len() {
        mentions.read(&words, index, names, false);
    }
    let agent = mentions.agent;
    let project = match mentions.project {
        MentionedProject::Known(project) => Some(project),
        MentionedProject::None | MentionedProject::Unknown => None,
    };
    if agent.is_some() || project.is_some() {
        return TaskReply::Change { agent, project };
    }
    let is_answer = |word: &str| {
        YES.contains(&word) || AROUND_YES.contains(&word) || NO.contains(&word) || word == "laat"
    };
    let has_other_words = words.words.iter().any(|(_, word)| !is_answer(word));
    if has_other_words {
        let agent = |agent| TaskReply::Change {
            agent: Some(agent),
            project: None,
        };
        let project = |project| TaskReply::Change {
            agent: None,
            project: Some(project),
        };
        let change = (words.find_name(names.agents).map(agent))
            .or_else(|| words.find_name(names.projects).map(project))
            .or_else(|| words.closest_name(names.agents).map(agent))
            .or_else(|| words.closest_name(names.projects).map(project));
        if let Some(change) = change {
            return change;
        }
    }
    if words.contains(NO) || (words.is(0, &["laat"]) && words.is(1, &["maar"])) {
        return TaskReply::No;
    }
    let only_yes = words
        .words
        .iter()
        .all(|(_, word)| YES.contains(&word.as_str()) || AROUND_YES.contains(&word.as_str()));
    if only_yes && words.contains(YES) {
        TaskReply::Yes
    } else {
        TaskReply::Unclear
    }
}

/// The project in the answer to "In which project?".
pub fn find_project(text: &str, names: Names) -> Option<usize> {
    let words = Words::new(text);
    words
        .find_name(names.projects)
        .or_else(|| words.closest_name(names.projects))
}

#[cfg(test)]
mod tests {
    use super::*;
    use MentionedProject::*;

    fn with_names<T>(run: impl FnOnce(Names) -> T) -> T {
        let agents = ["Zed Agent", "Claude Agent", "Codex", "Qwen4-35B-A3B"].map(String::from);
        let projects = ["zed", "MyGame", "web-shop", "OwnCord"].map(String::from);
        run(Names {
            agents: &agents,
            projects: &projects,
        })
    }

    fn parse(text: &str) -> Option<(String, Option<usize>, MentionedProject)> {
        with_names(|names| parse_task_request(text, names))
            .map(|request| (request.prompt, request.agent, request.project))
    }

    #[test]
    fn understands_a_task() {
        for (text, prompt, agent, project) in [
            (
                "Laat Claude de README bijwerken.",
                "De README bijwerken",
                Some(1),
                None,
            ),
            (
                "Laat Clode de README bijwerken.",
                "De README bijwerken",
                Some(1),
                None,
            ),
            (
                "Vraag Gven om de test te draaien.",
                "De test te draaien",
                Some(3),
                None,
            ),
            (
                "Laat Quende ritme bijwerken.",
                "Ritme bijwerken",
                Some(3),
                None,
            ),
            (
                "Oké, laat cloud de tests fixen.",
                "De tests fixen",
                Some(1),
                None,
            ),
            ("Let Codex fix the tests.", "Fix the tests", Some(2), None),
            (
                "Ask Claude to update the docs",
                "Update the docs",
                Some(1),
                None,
            ),
            (
                "Vraag aan Codex om de tests te draaien.",
                "De tests te draaien",
                Some(2),
                None,
            ),
            (
                "Laat Qwen de code opruimen in my game.",
                "De code opruimen",
                Some(3),
                Known(1),
            ),
            (
                "Start een taak: werk de README bij.",
                "Werk de README bij",
                Option::None,
                None,
            ),
            (
                "Start een nieuwe taak in project zed met Codex om de build te fixen",
                "De build te fixen",
                Some(2),
                Known(0),
            ),
            (
                "Start a task to fix the login in the web shop project",
                "Fix the login",
                Option::None,
                Known(2),
            ),
            (
                "Start een Claude taak om de fouten op te lossen",
                "De fouten op te lossen",
                Some(1),
                None,
            ),
            (
                "Start een taak in een ander project om te testen",
                "Te testen",
                Option::None,
                Unknown,
            ),
            (
                "Laat Claude de README bijwerken in project banaan.",
                "De README bijwerken",
                Some(1),
                Unknown,
            ),
            (
                "Laat Claude de fouten oplossen in oonkoort.",
                "De fouten oplossen",
                Some(1),
                Known(3),
            ),
            ("Start een taak.", "", Option::None, None),
        ] {
            assert_eq!(
                parse(text),
                Some((prompt.to_string(), agent, project)),
                "{text}"
            );
        }
    }

    #[test]
    fn leaves_ordinary_messages_alone() {
        for text in [
            "Laat de knop rood worden.",
            "Laat Claude.",
            "Laat maar.",
            "Create a task list in React.",
            "Maak een taak component.",
            "Start de server.",
            "Vraag om een bevestiging voor het verwijderen.",
            "Wat doet Claude in dit project?",
            "",
        ] {
            assert_eq!(parse(text), Option::None, "{text}");
        }
    }

    #[test]
    fn understands_yes_no_and_changes() {
        let reply = |text| with_names(|names| parse_task_reply(text, names));
        for text in [
            "Ja.",
            "Ya.",
            "Yeah start maar.",
            "Yes, do it.",
            "Oké, start maar.",
            "Doe maar",
            "Ja, dat is goed.",
        ] {
            assert_eq!(reply(text), TaskReply::Yes, "{text}");
        }
        for text in [
            "Nee.",
            "ni",
            "No, cancel that.",
            "Nee, laat maar.",
            "Laat maar",
            "Doe maar niet.",
        ] {
            assert_eq!(reply(text), TaskReply::No, "{text}");
        }
        assert_eq!(
            reply("Nee, met Codex."),
            TaskReply::Change {
                agent: Some(2),
                project: Option::None
            }
        );
        assert_eq!(
            reply("Metkodex."),
            TaskReply::Change {
                agent: Some(2),
                project: Option::None
            }
        );
        assert_eq!(
            reply("Ja, maar in my game."),
            TaskReply::Change {
                agent: Option::None,
                project: Some(1)
            }
        );
        assert_eq!(
            reply("In zed."),
            TaskReply::Change {
                agent: Option::None,
                project: Some(0)
            }
        );
        assert_eq!(
            reply("Met zed."),
            TaskReply::Change {
                agent: Some(0),
                project: Option::None
            }
        );
        for text in [
            "Nemet kodeks.",
            "Német kodex.",
            "Name it codeks.",
            "Neemet kodeksi.",
            "Neemed kodeks.",
        ] {
            assert_eq!(
                reply(text),
                TaskReply::Change {
                    agent: Some(2),
                    project: Option::None
                },
                "{text}"
            );
        }
        for text in [
            "Own court.",
            "Own chord",
            "In Owenkort.",
            "OMKort.",
            "Own Cort.",
        ] {
            assert_eq!(
                with_names(|names| find_project(text, names)),
                Some(3),
                "{text}"
            );
        }
        for text in ["Set.", "Inzet.", "Inset"] {
            assert_eq!(
                with_names(|names| find_project(text, names)),
                Some(0),
                "{text}"
            );
        }
        for text in [
            "Wat is de status?",
            "Hoe laat is het?",
            "Dat het de taak is",
            "",
        ] {
            assert_eq!(reply(text), TaskReply::Unclear, "{text}");
        }
    }
}
