//! What to do with one project or chat, given what both PCs have and what they
//! last agreed on. Only the desktop decides, so both PCs can never decide
//! something different.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemState {
    Present {
        hash: String,
    },
    /// An agent is working in it, so it changes all the time.
    Busy,
    Deleted,
}

/// Everything a PC can say something about. What is missing is unknown there,
/// which is not the same as deleted.
pub type Index = BTreeMap<String, ItemState>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    Wait,
    Agree,
    Forget,
    Pull,
    Push,
    DeleteHere,
    DeleteThere,
    Compare,
}

pub fn decide(here: Option<&ItemState>, there: Option<&ItemState>, agreed: Option<&str>) -> Step {
    use ItemState::*;
    match (here, there) {
        (Some(Busy), _) | (_, Some(Busy)) => Step::Wait,
        (Some(Present { hash: here }), Some(Present { hash: there })) => {
            if here == there {
                if agreed == Some(here) {
                    Step::Nothing
                } else {
                    Step::Agree
                }
            } else if agreed == Some(here) {
                Step::Pull
            } else if agreed == Some(there) {
                Step::Push
            } else {
                Step::Compare
            }
        }
        (Some(Deleted), Some(Present { hash })) => {
            if agreed == Some(hash) {
                Step::DeleteThere
            } else {
                Step::Pull
            }
        }
        (Some(Present { hash }), Some(Deleted)) => {
            if agreed == Some(hash) {
                Step::DeleteHere
            } else {
                Step::Push
            }
        }
        (None, Some(Present { .. })) => Step::Pull,
        (Some(Present { .. }), None) => Step::Push,
        (None | Some(Deleted), None | Some(Deleted)) => {
            if agreed.is_some() {
                Step::Forget
            } else {
                Step::Nothing
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Winner {
    Here,
    There,
    KeepBoth,
}

/// Both PCs changed the same chat. When one only went on where the other
/// stopped, nothing is lost by taking the longer one.
pub fn compare(here: &[String], there: &[String]) -> Winner {
    if there.starts_with(here) {
        Winner::There
    } else if here.starts_with(there) {
        Winner::Here
    } else {
        Winner::KeepBoth
    }
}
