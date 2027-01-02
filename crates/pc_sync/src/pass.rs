//! One round in which the client makes both PCs the same.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use futures::future::LocalBoxFuture;
use gpui::AsyncApp;
use serde::{Deserialize, Serialize};

use crate::{
    decide::{Index, ItemState, Step, Winner, compare, decide},
    record::Item,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Done,
    /// It is no longer what the sender thinks it is, so decide again.
    Changed,
    /// Someone uses it now. It can wait.
    InUse,
}

/// One of the two PCs.
pub trait Side {
    fn index(&self, cx: &mut AsyncApp) -> LocalBoxFuture<'static, Result<Index>>;
    fn get(&self, id: &str, cx: &mut AsyncApp) -> LocalBoxFuture<'static, Result<Item>>;
    /// Only when it still has `expected`, or still does not have it at all.
    fn put(
        &self,
        id: &str,
        item: Item,
        expected: Option<String>,
        cx: &mut AsyncApp,
    ) -> LocalBoxFuture<'static, Result<Outcome>>;
    fn delete(
        &self,
        id: &str,
        expected: String,
        cx: &mut AsyncApp,
    ) -> LocalBoxFuture<'static, Result<Outcome>>;
}

/// The PC that runs the round.
pub trait Here: Side {
    fn agreed(&self, cx: &mut AsyncApp) -> BTreeMap<String, String>;
    fn agree(&self, id: &str, hash: Option<String>, cx: &mut AsyncApp);
    /// Keeps `item` as a new chat, because the other version takes its place.
    /// Returns the id and hash of the copy.
    fn keep_copy(
        &self,
        item: Item,
        cx: &mut AsyncApp,
    ) -> LocalBoxFuture<'static, Result<(String, String)>>;
    /// Why this content of it went wrong the last time, when trying again is no use yet.
    fn known_problem(&self, id: &str, hash: Option<&str>, cx: &mut AsyncApp) -> Option<String>;
    fn progress(&self, left: usize, cx: &mut AsyncApp);
}

#[derive(Debug, Default)]
pub struct Report {
    pub problems: BTreeMap<String, String>,
    /// How many wait until an agent or a person is done with them.
    pub waiting: usize,
    /// Something changed during the round, so another one is needed.
    pub again: bool,
}

pub async fn run(
    here: &dyn Here,
    there: &dyn Side,
    is_connected: &dyn Fn(&mut AsyncApp) -> bool,
    cx: &mut AsyncApp,
) -> Result<Report> {
    let there_index = there.index(cx).await?;
    let here_index = here.index(cx).await?;
    let agreed = here.agreed(cx);
    let mut report = Report::default();

    let mut steps = Vec::new();
    // A project comes before its chats, because "chat" sorts before "project".
    let ids: BTreeSet<&String> = here_index
        .keys()
        .chain(there_index.keys())
        .chain(agreed.keys())
        .collect();
    for id in ids.into_iter().rev() {
        let step = decide(
            here_index.get(id),
            there_index.get(id),
            agreed.get(id).map(String::as_str),
        );
        match step {
            Step::Nothing => {}
            Step::Wait => report.waiting += 1,
            step => steps.push((id, step)),
        }
    }

    steps.retain(|(id, _)| {
        let here_hash = hash_in(&here_index, id);
        let problem = here.known_problem(id, here_hash.as_deref(), cx);
        let is_new = problem.is_none();
        report
            .problems
            .extend(problem.map(|problem| (id.to_string(), problem)));
        is_new
    });
    // A project that got another name is there under the new one before the old one goes.
    steps.sort_by_key(|(_, step)| matches!(step, Step::DeleteHere | Step::DeleteThere));
    let count = steps.len();
    for (done, (id, step)) in steps.into_iter().enumerate() {
        here.progress(count - done, cx);
        let sides = Sides {
            here,
            there,
            here_hash: hash_in(&here_index, id),
            there_hash: hash_in(&there_index, id),
        };
        match sides.take(id, step, cx).await {
            Ok(Outcome::Done) => {}
            Ok(Outcome::Changed) => report.again = true,
            Ok(Outcome::InUse) => report.waiting += 1,
            Err(error) => {
                // One chat that does not work must not stop the others.
                if !is_connected(cx) {
                    return Err(error);
                }
                log::warn!("my pcs: {id} did not sync: {error:#}");
                report.problems.insert(id.clone(), format!("{error:#}"));
            }
        }
    }
    here.progress(0, cx);
    Ok(report)
}

fn hash_in(index: &Index, id: &str) -> Option<String> {
    match index.get(id) {
        Some(ItemState::Present { hash }) => Some(hash.clone()),
        _ => None,
    }
}

struct Sides<'a> {
    here: &'a dyn Here,
    there: &'a dyn Side,
    here_hash: Option<String>,
    there_hash: Option<String>,
}

impl Sides<'_> {
    async fn take(&self, id: &str, step: Step, cx: &mut AsyncApp) -> Result<Outcome> {
        let (outcome, agreed) = match step {
            Step::Nothing | Step::Wait => return Ok(Outcome::Done),
            Step::Agree => (Outcome::Done, self.here_hash.clone()),
            Step::Forget => (Outcome::Done, None),
            Step::Pull => {
                let item = self.there.get(id, cx).await?;
                return self.pull(id, item, cx).await;
            }
            Step::Push => {
                let item = self.here.get(id, cx).await?;
                return self.push(id, item, cx).await;
            }
            Step::DeleteHere => {
                let expected = self.here_hash.clone().unwrap_or_default();
                (self.here.delete(id, expected, cx).await?, None)
            }
            Step::DeleteThere => {
                let expected = self.there_hash.clone().unwrap_or_default();
                (self.there.delete(id, expected, cx).await?, None)
            }
            Step::Compare => {
                let here = self.here.get(id, cx).await?;
                let there = self.there.get(id, cx).await?;
                match compare(&here.message_hashes(), &there.message_hashes()) {
                    Winner::Here => return self.push(id, here, cx).await,
                    Winner::There => return self.pull(id, there, cx).await,
                    Winner::KeepBoth => {
                        let (copy, copy_hash) = self.here.keep_copy(here, cx).await?;
                        let outcome = self.pull(id, there, cx).await;
                        if !matches!(outcome, Ok(Outcome::Done)) {
                            // Or each next round would leave one more copy.
                            self.here.delete(&copy, copy_hash, cx).await?;
                            return outcome;
                        }
                        // The copy still has to go to the other PC.
                        return Ok(Outcome::Changed);
                    }
                }
            }
        };
        if outcome == Outcome::Done {
            self.here.agree(id, agreed, cx);
        }
        Ok(outcome)
    }

    async fn pull(&self, id: &str, item: Item, cx: &mut AsyncApp) -> Result<Outcome> {
        let hash = item.hash();
        let outcome = self.here.put(id, item, self.here_hash.clone(), cx).await?;
        if outcome == Outcome::Done {
            self.here.agree(id, Some(hash), cx);
        }
        Ok(outcome)
    }

    async fn push(&self, id: &str, item: Item, cx: &mut AsyncApp) -> Result<Outcome> {
        let hash = item.hash();
        let outcome = self
            .there
            .put(id, item, self.there_hash.clone(), cx)
            .await?;
        if outcome == Outcome::Done {
            self.here.agree(id, Some(hash), cx);
        }
        Ok(outcome)
    }
}
