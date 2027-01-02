//! Makes a folder a Git folder and puts it on GitHub, after a check that no
//! passwords or keys go along.

mod check;
mod git;
mod github;
mod run;

#[cfg(test)]
mod tests;

pub use check::{
    Allowance, FolderCheck, GITHUB_FILE_LIMIT, LeftOutFolder, Problem, ProblemKind, check_folder,
    check_history,
};
pub use git::{ProjectState, project_state, unsaved_changes};
pub use github::{Account, GitHub, NameOnGitHub, name_for_folder, name_problem};
pub use run::{Failure, Outcome, Progress, RunOptions, Step, Target, run};
