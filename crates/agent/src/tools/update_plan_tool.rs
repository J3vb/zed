use std::sync::Arc;

use agent_client_protocol::{v1::schema as acp_v1, v2::schema as acp_v2};
use anyhow::Result;
use gpui::{App, SharedString, Task};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AgentTool, ToolCallEventStream, ToolInput};

/// Writes your to-do list, which the user sees next to the conversation.
///
/// Use it for work with three or more steps, and skip it for anything smaller. Write the list before you start. Call this tool again each time that a step is done, so that the list stays true, and add steps that you find on the way.
///
/// Every call replaces the whole list, so always send all steps, also the completed ones. Have exactly one step `in_progress` while you work.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct UpdatePlanToolInput {
    /// All steps, in the order in which you do them.
    pub steps: Vec<PlanStep>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct PlanStep {
    /// What this step does, in a few words.
    pub step: String,
    pub status: PlanStepStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum PlanStepStatus {
    Pending,
    InProgress,
    Completed,
}

pub struct UpdatePlanTool;

fn plan(input: &UpdatePlanToolInput) -> acp_v1::Plan {
    acp_v1::Plan::new(
        input
            .steps
            .iter()
            .map(|step| {
                acp_v1::PlanEntry::new(
                    step.step.clone(),
                    acp_v1::PlanEntryPriority::Medium,
                    match step.status {
                        PlanStepStatus::Pending => acp_v1::PlanEntryStatus::Pending,
                        PlanStepStatus::InProgress => acp_v1::PlanEntryStatus::InProgress,
                        PlanStepStatus::Completed => acp_v1::PlanEntryStatus::Completed,
                    },
                )
            })
            .collect(),
    )
}

impl AgentTool for UpdatePlanTool {
    type Input = UpdatePlanToolInput;
    type Output = String;

    const NAME: &'static str = "update_plan";

    fn kind() -> acp_v2::ToolKind {
        acp_v2::ToolKind::Think
    }

    fn initial_title(
        &self,
        input: Result<Self::Input, serde_json::Value>,
        _cx: &mut App,
    ) -> SharedString {
        match input {
            Ok(input) if !input.steps.is_empty() => {
                let completed = input
                    .steps
                    .iter()
                    .filter(|step| step.status == PlanStepStatus::Completed)
                    .count();
                format!("To-do list, {completed} of {} done", input.steps.len()).into()
            }
            _ => "To-do list".into(),
        }
    }

    fn run(
        self: Arc<Self>,
        input: ToolInput<Self::Input>,
        event_stream: ToolCallEventStream,
        cx: &mut App,
    ) -> Task<Result<Self::Output, Self::Output>> {
        cx.spawn(async move |_| {
            let input = input.recv().await.map_err(|error| error.to_string())?;
            event_stream.update_plan(plan(&input));
            Ok("The user sees the new list.".to_string())
        })
    }

    fn replay(
        &self,
        input: Self::Input,
        _output: Self::Output,
        event_stream: ToolCallEventStream,
        _cx: &mut App,
    ) -> Result<()> {
        event_stream.update_plan(plan(&input));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use serde_json::json;

    use super::*;
    use crate::ThreadEvent;

    #[gpui::test]
    async fn test_the_list_reaches_the_person(cx: &mut TestAppContext) {
        let input: UpdatePlanToolInput = serde_json::from_value(json!({ "steps": [
            { "step": "Read the code", "status": "completed" },
            { "step": "Write the page", "status": "in_progress" },
            { "step": "Test it", "status": "pending" },
        ]}))
        .unwrap();
        let (event_stream, mut events) = ToolCallEventStream::test();
        let tool = Arc::new(UpdatePlanTool);
        let title = cx.update(|cx| tool.initial_title(Ok(input.clone()), cx));
        assert_eq!(title, "To-do list, 1 of 3 done");
        cx.update(|cx| tool.run(ToolInput::resolved(input), event_stream, cx))
            .await
            .unwrap();
        let Some(Ok(ThreadEvent::Plan(plan))) = futures::StreamExt::next(&mut *events).await else {
            panic!("the list did not change");
        };
        let steps: Vec<_> = plan
            .entries
            .iter()
            .map(|entry| (entry.content.as_str(), entry.status.clone()))
            .collect();
        assert_eq!(
            steps,
            [
                ("Read the code", acp_v1::PlanEntryStatus::Completed),
                ("Write the page", acp_v1::PlanEntryStatus::InProgress),
                ("Test it", acp_v1::PlanEntryStatus::Pending),
            ]
        );
    }
}
