//! Splits work over chats: which tasks there are, which one may start, and what
//! happens with the code that they write. Knows nothing about screens or models.

mod check;
mod queue;
mod settings;
mod store;
mod task;
mod test_run;
mod usage;
pub mod worktree;

#[cfg(test)]
mod tests;

pub use check::{Check, TaskSetup};
pub use queue::{Claim, Queue, Report, WaitingFor};
pub use settings::{Permission, Protected, Settings, Slots};
pub use task::{
    Chat, Ending, Group, Kind, Model, NewTask, Problem, State, Task, TaskId, WhenBusy, Worktree,
};
pub use test_run::TestRun;
pub use usage::{ApiPrice, ModelUsage, Tokens, UsageReport};
