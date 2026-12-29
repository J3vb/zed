use std::ops::Range;

use anyhow::{Result, ensure};
use language_model::TokenUsage;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Engine, Model, Reply, Task, execution::Outcome, store::Store};

pub(crate) fn accumulate(usage: &mut Option<TokenUsage>, update: TokenUsage) {
    // Providers may repeat a cumulative snapshot or update only one category.
    let current = usage.get_or_insert_default();
    current.input_tokens = current.input_tokens.max(update.input_tokens);
    current.output_tokens = current.output_tokens.max(update.output_tokens);
    current.cache_creation_input_tokens = current
        .cache_creation_input_tokens
        .max(update.cache_creation_input_tokens);
    current.cache_read_input_tokens = current
        .cache_read_input_tokens
        .max(update.cache_read_input_tokens);
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiPrice {
    pub model: Model,
    /// Millionths of a US dollar per million tokens, for each of the four categories.
    pub input: u32,
    pub output: u32,
    pub cache_write: u32,
    pub cache_read: u32,
}

#[derive(Debug, Default, PartialEq)]
pub struct Counts {
    pub tasks: u64,
    pub calls: u64,
    pub unreported: u64,
    pub tokens: TokenUsage,
}

impl Counts {
    pub fn estimated_microdollars(&self, price: &ApiPrice) -> Option<u128> {
        if self.unreported != 0 || self.calls == 0 {
            return None;
        }
        let cost = u128::from(self.tokens.input_tokens) * u128::from(price.input)
            + u128::from(self.tokens.output_tokens) * u128::from(price.output)
            + u128::from(self.tokens.cache_creation_input_tokens) * u128::from(price.cache_write)
            + u128::from(self.tokens.cache_read_input_tokens) * u128::from(price.cache_read);
        Some((cost + 500_000) / 1_000_000)
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Usage {
    pub local: Counts,
    pub total_tasks: u64,
    pub by_model: Vec<(Model, Counts)>,
}

impl Usage {
    pub fn estimated_local_value(
        &self,
        settings: &crate::Settings,
        comparison: &Model,
    ) -> Option<u128> {
        let price = settings
            .api_prices
            .iter()
            .find(|price| &price.model == comparison)?;
        self.local.estimated_microdollars(price)
    }
}

impl Store {
    pub fn record_usage(
        &self,
        task: &Task,
        attempt: Uuid,
        model: &Model,
        usage: Option<TokenUsage>,
        outcome: &Outcome,
    ) -> Result<()> {
        let finished = task.parent.is_some()
            && !task.follow_up
            && matches!(outcome,
            Outcome::Model(reply @ Reply::Complete { .. }) if task.validate_reply(reply).is_ok());
        // A malformed usage event must not prevent a completed step from being saved.
        let counts = usage
            .map(|tokens| {
                [
                    tokens.input_tokens,
                    tokens.output_tokens,
                    tokens.cache_creation_input_tokens,
                    tokens.cache_read_input_tokens,
                ]
            })
            .filter(|counts| {
                counts
                    .iter()
                    .copied()
                    .try_fold(0u64, u64::checked_add)
                    .is_some_and(|sum| i64::try_from(sum).is_ok())
            });
        let reported = counts.is_some() && !matches!(outcome, Outcome::Unknown);
        let numbers = counts.unwrap_or_default();
        self.db.exec_bound(
            "INSERT INTO usage (attempt,task,recorded,provider,model,completed,reported,
                input,output,cache_write,cache_read) VALUES (?,?,?,?,?,?,?,?,?,?,?)",
        )?((
            attempt,
            task.id,
            personal_network::timestamp(),
            model.provider.0.as_ref(),
            model.model.0.as_ref(),
            finished,
            reported,
            numbers,
        ))
    }
}

impl Engine {
    pub fn usage(&self, period: Range<u64>, task: Option<Uuid>) -> Result<Usage> {
        self.usage_for(period, task, None)
    }

    pub(crate) fn usage_for(
        &self,
        period: Range<u64>,
        task: Option<Uuid>,
        project: Option<&str>,
    ) -> Result<Usage> {
        ensure!(
            period.start < period.end && period.end <= i64::MAX as u64,
            "Invalid usage period"
        );
        let rows = self
            .store
            .db
            .select_bound::<_, (String, String, u64, u64, u64, u64, u64, u64, u64)>(
                "SELECT provider,model,sum(completed),count(*),sum(1-reported),
             sum(input),sum(output),sum(cache_write),sum(cache_read) FROM usage
             WHERE recorded>=? AND recorded<? AND (? IS NULL OR task=?)
             AND (? IS NULL OR task IN (SELECT id FROM tasks WHERE project=?))
             GROUP BY provider,model ORDER BY sum(completed) DESC,provider,model",
            )?((period.start, period.end, task, task, project, project))?;
        let mut report = Usage::default();
        let mut total_tokens = 0u64;
        for (
            provider,
            model,
            tasks,
            calls,
            unreported,
            input_tokens,
            output_tokens,
            cache_creation_input_tokens,
            cache_read_input_tokens,
        ) in rows
        {
            total_tokens = [
                input_tokens,
                output_tokens,
                cache_creation_input_tokens,
                cache_read_input_tokens,
            ]
            .into_iter()
            .try_fold(total_tokens, u64::checked_add)
            .ok_or_else(|| anyhow::anyhow!("Token total exceeds the reporting range"))?;
            let model = Model {
                provider: provider.into(),
                model: model.into(),
            };
            let tokens = TokenUsage {
                input_tokens,
                output_tokens,
                cache_creation_input_tokens,
                cache_read_input_tokens,
            };
            let counts = Counts {
                tasks,
                calls,
                unreported,
                tokens,
            };
            report.total_tasks += tasks;
            if model.is_local() {
                report.local.tasks += tasks;
                report.local.calls += calls;
                report.local.unreported += unreported;
                report.local.tokens = report.local.tokens + tokens;
            }
            report.by_model.push((model, counts));
        }
        Ok(report)
    }
}
