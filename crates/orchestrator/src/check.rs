use serde::{Deserialize, Serialize};

/// What happens around every task of a project on this PC. The person fills this
/// in, so a project that was downloaded can not run anything with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskSetup {
    /// Files that Git leaves out, as paths inside the project.
    pub copy: Vec<String>,
    /// A command for the new copy of the project, before the agent starts.
    pub run_first: String,
    /// The command that has to pass before the person looks at the changes.
    pub check: String,
    /// How often the agent may fix what the check found.
    pub tries: u32,
}

impl Default for TaskSetup {
    fn default() -> Self {
        Self {
            copy: Vec::new(),
            run_first: String::new(),
            check: String::new(),
            tries: 3,
        }
    }
}

/// How the last check of a task ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub command: String,
    pub passed: bool,
    pub seconds: u64,
    /// The times that the agent already tried to fix it.
    pub tried: u32,
    pub tries: u32,
    /// The last lines, when it failed.
    pub output: String,
}

impl Check {
    /// What the agent gets when its work does not pass.
    pub fn message(&self) -> String {
        format!(
            "Zed ran the check of this project on your work, and it failed: {}\n\n{}\n\n\
             Fix what it found. Do not skip or weaken the check. Zed runs it again when you are \
             done.",
            self.command, self.output
        )
    }
}
