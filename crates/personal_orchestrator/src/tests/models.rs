use std::sync::Arc;

use futures::future::LocalBoxFuture;
use gpui::{AsyncApp, TestAppContext};
use language_model::{
    LanguageModel, LanguageModelCompletionEvent, LanguageModelRegistry, LanguageModelRequest,
    fake_provider::FakeLanguageModelProvider,
};

use super::*;

pub(super) struct NoTools;

impl ToolExecutor for NoTools {
    fn managed_local_model(&self, model: &Model, _: &gpui::App) -> bool {
        model.is_local() && model.model.0.as_ref() == LOCAL
    }

    fn execute<'a>(&'a self, _: ToolCall<'a>, _: &'a AsyncApp) -> LocalBoxFuture<'a, ToolResult> {
        Box::pin(async { ToolResult::Failed("Unexpected tool invocation".to_owned()) })
    }
}

pub(super) struct Fake {
    pub provider: Arc<FakeLanguageModelProvider>,
    pub model: LanguageModel,
}

impl Fake {
    pub fn register(model: Model, cx: &mut TestAppContext) -> Self {
        let provider = Arc::new(FakeLanguageModelProvider::new(
            model.provider,
            "Test provider".to_owned().into(),
        ));
        let model = provider.model(model.model.0.as_ref());
        cx.update(|cx| {
            LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
                registry.register_provider(provider.clone(), cx)
            })
        });
        Self { provider, model }
    }

    pub fn only_request(&self) -> Result<LanguageModelRequest> {
        let mut requests = self.provider.pending_completions_for(&self.model);
        assert_eq!(requests.len(), 1);
        requests.pop().context("Expected a model request")
    }

    pub fn tokens(&self, tokens: TokenUsage) {
        self.provider.send_last_event(
            &self.model,
            LanguageModelCompletionEvent::UsageUpdate(tokens),
        );
    }

    pub fn reply(&self, reply: Reply) -> Result<()> {
        self.provider
            .send_last_text(&self.model, serde_json::to_string(&reply)?);
        self.provider.end_last(&self.model);
        Ok(())
    }
}

pub(super) fn providers(cx: &mut TestAppContext) -> (Fake, Fake) {
    cx.update(|cx| LanguageModelRegistry::test(cx).forbid_requests());
    let local = Fake::register(Model::local(LOCAL.to_owned().into()), cx);
    let remote = Fake::register(cloud("review"), cx);
    (local, remote)
}

fn price() -> ApiPrice {
    ApiPrice {
        model: cloud("review"),
        input: 2_000_000,
        output: 8_000_000,
        cache_read: 200_000,
        cache_write: 2_200_000,
    }
}

#[gpui::test]
async fn local_and_cloud_models_stream_usage_after_the_desktop_disconnects(
    cx: &mut TestAppContext,
) {
    run_project(cx)
        .await
        .expect("Run a simulated laptop project");
}

async fn run_project(cx: &mut TestAppContext) -> Result<()> {
    let (local, remote) = providers(cx);
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let mut settings = Settings::default();
    settings.models.insert(Kind::Review, cloud("review"));
    settings
        .permissions
        .insert(Action::UseCloud, Permission::Allow);
    settings.api_prices.push(price());
    engine.configure(settings)?;
    let root = submit(&mut engine, "Find and review duplicates")?;
    let project_chat = engine.task(PROJECT, root)?.chat;
    let laptop = Laptop::new(engine);
    let desktop = laptop.clone();
    let driver = cx.spawn({
        let laptop = laptop.clone();
        async move |cx| laptop.drive(&NoTools, &cx).await
    });
    cx.run_until_parked();
    let request = local.only_request()?;
    assert_eq!(request.thread_id, Some(project_chat.to_string()));
    assert!(remote.provider.pending_completions().is_empty());
    let planning = TokenUsage {
        input_tokens: 1_000_000,
        ..Default::default()
    };
    local.tokens(planning);
    local.reply(plan(&[Kind::Research, Kind::Review]))?;
    cx.run_until_parked();

    let tasks = desktop
        .access(&cx.to_async(), move |engine| engine.tasks(PROJECT, root))
        .await?;
    let local_task = tasks
        .iter()
        .find(|task| task.model.is_local())
        .context("Local task")?;
    let remote_task = tasks
        .iter()
        .find(|task| !task.model.is_local())
        .context("Cloud task")?;
    assert_eq!(
        local.only_request()?.thread_id,
        Some(local_task.chat.to_string())
    );
    assert_eq!(
        remote.only_request()?.thread_id,
        Some(remote_task.chat.to_string())
    );
    assert_ne!(local_task.chat, remote_task.chat);
    assert_ne!(project_chat, local_task.chat);
    drop(desktop);

    let input = TokenUsage {
        input_tokens: 10_000_000,
        cache_read_input_tokens: 3_000_000,
        cache_creation_input_tokens: 1_000_000,
        ..Default::default()
    };
    local.tokens(input);
    local.tokens(input);
    local.tokens(TokenUsage {
        output_tokens: 300,
        ..Default::default()
    });
    local.tokens(TokenUsage {
        output_tokens: 2_400_000,
        ..Default::default()
    });
    local.reply(done("Duplicates checked"))?;
    remote.tokens(TokenUsage {
        input_tokens: 320,
        output_tokens: 50,
        ..Default::default()
    });
    remote.reply(done("Reviewed"))?;
    cx.run_until_parked();
    let summary = local.only_request()?;
    assert_eq!(summary.thread_id, request.thread_id);
    assert_ne!(summary.prompt_id, request.prompt_id);
    let input = summary
        .messages
        .last()
        .context("Coordinator context")?
        .string_contents();
    assert!(input.contains("Duplicates checked") && input.contains("Reviewed"));
    local.tokens(planning);
    local.reply(done("No duplicates remain"))?;
    driver.await?;
    drop(laptop);

    let engine = open(&directory)?;
    assert_eq!(
        engine.progress(&grant(PROJECT), root)?.phase,
        personal_network::Phase::Complete
    );
    let range = 0..i64::MAX as u64;
    let report = engine.usage(range.clone(), None)?;
    assert_eq!(report.total_tasks, 2);
    assert_eq!(report.by_model.len(), 2);
    assert_eq!(report.local.calls, 3);
    assert_eq!(report.local.tasks, 1);
    assert_eq!(report.local.tokens.total_tokens(), 18_400_000);
    assert_eq!(report.local.tokens.output_tokens, 2_400_000);
    assert_eq!(engine.settings().api_prices, vec![price()]);
    assert_eq!(
        report.estimated_local_value(engine.settings(), &cloud("review")),
        Some(46_000_000)
    );
    assert_eq!(
        report.estimated_local_value(engine.settings(), &cloud("unknown")),
        None
    );
    assert_eq!(
        report.local.estimated_microdollars(&price()),
        Some(46_000_000)
    );
    let local_report = engine.usage(range.clone(), Some(local_task.id))?;
    assert_eq!(local_report.local.tokens.total_tokens(), 16_400_000);
    assert_eq!(local_report.by_model.len(), 1);
    let remote_report = engine.usage(range, Some(remote_task.id))?;
    let (model, counts) = remote_report.by_model.first().context("Cloud report")?;
    assert_eq!(model, &cloud("review"));
    assert_eq!(counts.tokens.total_tokens(), 370);
    assert_eq!(counts.tasks, 1);
    assert_eq!(remote_report.local, Counts::default());
    let earliest = engine
        .store
        .db
        .select_row::<u64>("SELECT min(recorded) FROM usage")?()?
    .context("First recorded time")?;
    assert_eq!(engine.usage(0..earliest, None)?, Usage::default());
    let fields = engine
        .store
        .db
        .select::<String>("SELECT name FROM pragma_table_info('usage')")?()?;
    assert_eq!(
        fields,
        [
            "attempt",
            "task",
            "recorded",
            "provider",
            "model",
            "completed",
            "reported",
            "input",
            "output",
            "cache_write",
            "cache_read"
        ]
    );
    Ok(())
}

#[gpui::test]
async fn missing_or_incomplete_counts_never_produce_a_bill_estimate(cx: &mut TestAppContext) {
    missing_counts(cx).await.expect("Track missing counts");
}

async fn missing_counts(cx: &mut TestAppContext) -> Result<()> {
    let (local, remote) = providers(cx);
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let id = submit(&mut engine, "Check the catalog")?;
    let job = next(&mut engine)?;
    let request = cx.spawn(async move |cx| job.run(&NoTools, &cx).await);
    cx.run_until_parked();
    local.only_request()?;
    local.tokens(TokenUsage {
        input_tokens: 123,
        ..Default::default()
    });
    local
        .provider
        .send_last_error(&local.model, anyhow::anyhow!("Interrupted"));
    local.provider.end_last(&local.model);
    engine.finish(request.await)?;
    assert!(engine.claim()?.is_none());
    assert!(remote.provider.pending_completions().is_empty());
    engine.answer(PROJECT, id, question(&engine, id)?, Answer::Retry)?;
    let job = next(&mut engine)?;
    let retry = cx.spawn(async move |cx| job.run(&NoTools, &cx).await);
    cx.run_until_parked();
    local.only_request()?;
    local.reply(done("Checked"))?;
    engine.finish(retry.await)?;
    let counts = engine.usage(0..i64::MAX as u64, Some(id))?.local;
    assert_eq!(counts.calls, 2);
    assert_eq!(counts.unreported, 2);
    assert_eq!(counts.tokens.total_tokens(), 123);
    assert_eq!(counts.estimated_microdollars(&price()), None);
    assert_eq!(Counts::default().estimated_microdollars(&price()), None);
    Ok(())
}

#[gpui::test]
async fn a_missing_model_or_invalid_response_cannot_trigger_another_provider(
    cx: &mut TestAppContext,
) {
    bad_model(cx).await.expect("Reject untrusted output");
}

async fn bad_model(cx: &mut TestAppContext) -> Result<()> {
    let (local, remote) = providers(cx);
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let id = submit(&mut engine, "Look up a book")?;
    engine.route(
        PROJECT,
        id,
        Routing {
            model: Some(Model::local("unavailable".to_owned().into())),
            when_busy: WhenBusy::Cloud(cloud("review")),
        },
    )?;
    let job = next(&mut engine)?;
    engine.finish(job.run(&NoTools, &cx.to_async()).await)?;
    let pending = question(&engine, id)?;
    assert!(matches!(
        engine.task(PROJECT, id)?.state,
        State::Waiting {
            question: Question::Unavailable { .. },
            ..
        }
    ));
    assert!(
        engine
            .answer(PROJECT, id, pending, Answer::AlreadyDone("Not sent".into()))
            .is_err()
    );
    assert!(engine.claim()?.is_none());
    assert!(local.provider.pending_completions().is_empty());
    assert_eq!(
        engine.usage(0..i64::MAX as u64, Some(id))?,
        Usage::default()
    );
    drop(engine);
    let mut engine = open(&directory)?;
    engine.route(PROJECT, id, Routing::default())?;
    assert!(engine.claim()?.is_none());
    engine.answer(PROJECT, id, pending, Answer::Retry)?;
    let job = next(&mut engine)?;
    assert_eq!(job.task().id, id);
    let request = cx.spawn(async move |cx| job.run(&NoTools, &cx).await);
    cx.run_until_parked();
    local.only_request()?;
    local.provider.send_last_text(
        &local.model,
        r#"{"type":"complete","text":"done","grant":true}"#,
    );
    local.provider.end_last(&local.model);
    engine.finish(request.await)?;
    assert_eq!(engine.task(PROJECT, id)?.state, State::Failed);
    assert!(remote.provider.pending_completions().is_empty());
    assert!(engine.tasks(PROJECT, id)?.is_empty());
    Ok(())
}

#[test]
fn malformed_token_counts_do_not_roll_back_a_finished_task() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let root = submit(&mut engine, "Find imports")?;
    let job = next(&mut engine)?;
    respond(&mut engine, job, plan(&[Kind::Research]))?;
    let job = next(&mut engine)?;
    let task = job.task.id;
    engine.finish(Completion {
        id: task,
        attempt: job.attempt,
        outcome: Outcome::Model(done("Finished")),
        usage: Some(TokenUsage {
            input_tokens: u64::MAX,
            output_tokens: 20,
            ..Default::default()
        }),
    })?;
    assert_eq!(engine.task(PROJECT, task)?.state, State::Complete);
    assert_eq!(engine.task(PROJECT, root)?.state, State::Queued);
    let counts = engine.usage(0..i64::MAX as u64, Some(task))?.local;
    assert_eq!(counts.tasks, 1);
    assert_eq!(counts.unreported, 1);
    assert_eq!(counts.estimated_microdollars(&price()), None);
    Ok(())
}

#[gpui::test]
async fn switching_models_keeps_each_calls_tokens_and_counts_the_task_once(
    cx: &mut TestAppContext,
) {
    switch_model(cx)
        .await
        .expect("Switch models between task steps");
}

async fn switch_model(cx: &mut TestAppContext) -> Result<()> {
    let (local, remote) = providers(cx);
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    submit(&mut engine, "Find books")?;
    let job = next(&mut engine)?;
    respond(&mut engine, job, plan(&[Kind::Research]))?;
    let first = next(&mut engine)?;
    let id = first.task.id;
    let work = cx.spawn(async move |cx| first.run(&NoTools, &cx).await);
    cx.run_until_parked();
    let local_request = local.only_request()?;
    engine.route(
        PROJECT,
        id,
        Routing {
            model: Some(cloud("review")),
            ..Default::default()
        },
    )?;
    local.tokens(TokenUsage {
        input_tokens: 50,
        output_tokens: 10,
        ..Default::default()
    });
    local.reply(Reply::Ask {
        text: "Use the catalog?".to_owned(),
    })?;
    engine.finish(work.await)?;
    engine.answer(
        PROJECT,
        id,
        question(&engine, id)?,
        Answer::Text("Yes".to_owned()),
    )?;
    assert!(engine.claim()?.is_none());
    assert!(remote.provider.pending_completions().is_empty());
    engine.answer(PROJECT, id, question(&engine, id)?, Answer::AllowOnce)?;
    let second = next(&mut engine)?;
    let work = cx.spawn(async move |cx| second.run(&NoTools, &cx).await);
    cx.run_until_parked();
    let remote_request = remote.only_request()?;
    assert_eq!(remote_request.thread_id, local_request.thread_id);
    assert_ne!(remote_request.prompt_id, local_request.prompt_id);
    remote.tokens(TokenUsage {
        input_tokens: 67,
        output_tokens: 9,
        ..Default::default()
    });
    remote.reply(done("Found books"))?;
    engine.finish(work.await)?;
    let report = engine.usage(0..i64::MAX as u64, Some(id))?;
    assert_eq!(report.total_tasks, 1);
    assert_eq!(report.local.tasks, 0);
    assert_eq!(report.local.tokens.total_tokens(), 60);
    let (model, counts) = report.by_model.first().context("Finished task")?;
    assert_eq!(model, &cloud("review"));
    assert_eq!(counts.tasks, 1);
    assert_eq!(counts.tokens.total_tokens(), 76);
    Ok(())
}
