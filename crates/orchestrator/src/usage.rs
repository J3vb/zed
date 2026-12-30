use std::ops::{AddAssign, Range};

use serde::{Deserialize, Serialize};

use crate::task::Model;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Tokens {
    pub fn total(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }

    /// What was added since `earlier`. A total that went down started again.
    pub fn since(&self, earlier: &Self) -> Self {
        if self.input < earlier.input
            || self.output < earlier.output
            || self.cache_read < earlier.cache_read
            || self.cache_write < earlier.cache_write
        {
            return *self;
        }
        Self {
            input: self.input - earlier.input,
            output: self.output - earlier.output,
            cache_read: self.cache_read - earlier.cache_read,
            cache_write: self.cache_write - earlier.cache_write,
        }
    }
}

impl AddAssign for Tokens {
    fn add_assign(&mut self, other: Self) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
    }
}

/// In cents of a US dollar for a million tokens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiPrice {
    pub model: Model,
    pub input: u32,
    pub output: u32,
    pub cache_read: u32,
    pub cache_write: u32,
}

impl ApiPrice {
    /// What the tokens would cost, in cents.
    pub fn cost(&self, tokens: &Tokens) -> u64 {
        let cost = u128::from(tokens.input) * u128::from(self.input)
            + u128::from(tokens.output) * u128::from(self.output)
            + u128::from(tokens.cache_read) * u128::from(self.cache_read)
            + u128::from(tokens.cache_write) * u128::from(self.cache_write);
        u64::try_from((cost + 500_000) / 1_000_000).unwrap_or(u64::MAX)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelUsage {
    pub model: Model,
    pub tasks: u32,
    pub tokens: Tokens,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReport {
    /// The model that did most first.
    pub models: Vec<ModelUsage>,
}

impl UsageReport {
    pub fn tasks(&self) -> u32 {
        self.models.iter().map(|usage| usage.tasks).sum()
    }

    pub fn local(&self) -> ModelUsage {
        let mut local = ModelUsage {
            model: Model {
                agent: String::new(),
                model: None,
                name: String::new(),
            },
            tasks: 0,
            tokens: Tokens::default(),
        };
        for usage in self.models.iter().filter(|usage| usage.model.is_local()) {
            if local.model.name.is_empty() {
                local.model = usage.model.clone();
            }
            local.tasks += usage.tasks;
            local.tokens += usage.tokens;
        }
        local
    }

    /// Both PCs keep their own numbers.
    pub fn add(&mut self, other: Self) {
        for usage in other.models {
            match self
                .models
                .iter_mut()
                .find(|known| known.model.is_same(&usage.model))
            {
                Some(known) => {
                    known.tasks += usage.tasks;
                    known.tokens += usage.tokens;
                }
                None => self.models.push(usage),
            }
        }
        self.sort();
    }

    pub(crate) fn sort(&mut self) {
        self.models.sort_by(|left, right| {
            (right.tasks, right.tokens.total())
                .cmp(&(left.tasks, left.tokens.total()))
                .then_with(|| left.model.cmp(&right.model))
        });
    }
}

pub(crate) type Period = Range<i64>;
