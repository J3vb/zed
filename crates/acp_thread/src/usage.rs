use super::*;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub max_tokens: Option<u64>,
    pub used_tokens: Option<u64>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub max_output_tokens: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct SessionCost {
    pub amount: f64,
    pub currency: SharedString,
    pub meta: Option<acp_v2::Meta>,
}

pub const TOKEN_USAGE_WARNING_THRESHOLD: f32 = 0.8;

impl TokenUsage {
    pub fn ratio(&self) -> TokenUsageRatio {
        let Some((used, max)) = self
            .used_tokens
            .zip(self.max_tokens)
            .filter(|(_, max)| *max > 0)
        else {
            return TokenUsageRatio::Normal;
        };
        #[cfg(debug_assertions)]
        let warning_threshold: f32 = std::env::var("ZED_THREAD_WARNING_THRESHOLD")
            .ok()
            .and_then(|threshold| threshold.parse().log_err())
            .unwrap_or(TOKEN_USAGE_WARNING_THRESHOLD);
        #[cfg(not(debug_assertions))]
        let warning_threshold: f32 = TOKEN_USAGE_WARNING_THRESHOLD;

        if used >= max {
            TokenUsageRatio::Exceeded
        } else if used as f32 / max as f32 >= warning_threshold {
            TokenUsageRatio::Warning
        } else {
            TokenUsageRatio::Normal
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum TokenUsageRatio {
    Normal,
    Warning,
    Exceeded,
}

#[derive(Debug, Clone)]
pub struct RetryStatus {
    pub last_error: SharedString,
    pub attempt: usize,
    pub max_attempts: usize,
    pub started_at: Instant,
    pub duration: Duration,
    pub meta: Option<acp_v2::Meta>,
}

pub const REFUSAL_FALLBACK_MODEL_META_KEY: &str = "refusal_fallback_model";

pub fn meta_with_refusal_fallback(model_name: &str) -> acp_v2::Meta {
    acp_v2::Meta::from_iter([(REFUSAL_FALLBACK_MODEL_META_KEY.into(), model_name.into())])
}

pub fn refusal_fallback_model_from_meta(meta: &Option<acp_v2::Meta>) -> Option<SharedString> {
    meta.as_ref()
        .and_then(|m| m.get(REFUSAL_FALLBACK_MODEL_META_KEY))
        .and_then(|v| v.as_str())
        .map(|s| SharedString::from(s.to_owned()))
}

pub(super) struct RunningTurn {
    pub(super) id: u32,
    pub(super) first_entry_index: usize,
    pub(super) send_task: Task<()>,
}

pub(super) fn stop_reason_from_v1(reason: &acp_v1::StopReason) -> Option<acp_v2::StopReason> {
    Some(match reason {
        acp_v1::StopReason::EndTurn => acp_v2::StopReason::EndTurn,
        acp_v1::StopReason::MaxTokens => acp_v2::StopReason::MaxTokens,
        acp_v1::StopReason::MaxTurnRequests => acp_v2::StopReason::MaxTurnRequests,
        acp_v1::StopReason::Refusal => acp_v2::StopReason::Refusal,
        acp_v1::StopReason::Cancelled => acp_v2::StopReason::Cancelled,
        _ => return None,
    })
}

impl AcpThread {
    pub fn update_token_usage(&mut self, usage: Option<TokenUsage>, cx: &mut Context<Self>) {
        if usage.is_none() {
            self.cost = None;
            self.usage_meta = None;
        }
        let output = usage
            .as_ref()
            .map_or(OutputTokensUpdate::Unchanged, |usage| {
                OutputTokensUpdate::Add {
                    activity_generation: self.activity.generation(),
                    output_tokens: usage.output_tokens,
                }
            });
        self.token_usage = usage;
        cx.emit(AcpThreadEvent::TokenUsageUpdated(output));
    }

    pub fn update_usage(&mut self, update: acp_v2::UsageUpdate, cx: &mut Context<Self>) {
        MetadataUpdate::V2(update.meta).apply(&mut self.usage_meta);
        if self.token_usage.is_some() || update.used.is_value() || update.size.is_value() {
            let usage = self.token_usage.get_or_insert_default();
            update.used.update_to(&mut usage.used_tokens);
            update.size.update_to(&mut usage.max_tokens);
        }
        update
            .cost
            .map_value(|cost| SessionCost {
                amount: cost.amount,
                currency: cost.currency.into(),
                meta: cost.meta,
            })
            .update_to(&mut self.cost);
        update
            .cumulative_usage
            .map_value(|cumulative| cumulative.usage.total_tokens)
            .update_to(&mut self.cumulative_tokens);
        cx.emit(AcpThreadEvent::TokenUsageUpdated(
            OutputTokensUpdate::Unchanged,
        ));
    }

    /// Counts the output of completed model calls toward the current turn. Each report covers
    /// new usage, so reports add up.
    pub fn add_output_tokens(&mut self, output_tokens: Option<u64>, cx: &mut Context<Self>) {
        // Agents report a turn's calls before it ends. Later reports are for background work.
        if !self.activity.in_progress() {
            return;
        }
        let Some(output_tokens) = output_tokens else {
            return;
        };
        let activity_generation = self.activity.generation();
        let update = if self.uses_reported_activity() {
            let output_tokens = self
                .reported_activity_output_tokens()
                .unwrap_or(0)
                .saturating_add(output_tokens);
            self.reported_usage = Some(ReportedTokenUsage {
                activity_generation,
                output_tokens,
            });
            OutputTokensUpdate::Snapshot {
                activity_generation,
                output_tokens,
            }
        } else {
            OutputTokensUpdate::Add {
                activity_generation,
                output_tokens,
            }
        };
        cx.emit(AcpThreadEvent::TokenUsageUpdated(update));
    }

    pub fn update_retry_status(&mut self, status: RetryStatus, cx: &mut Context<Self>) {
        cx.emit(AcpThreadEvent::Retry(status));
    }
}
