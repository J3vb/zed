use super::*;
use agent_client_protocol::{
    Client, schema::ProtocolVersion, v1::schema as first, v2::schema as second,
};
use anyhow::Result;
use serde_json::json;

#[test]
fn claude_overage_and_per_model_windows_are_not_plan_limits() -> Result<()> {
    let quota = Quota::default();
    quota.initialize("claude-acp", true);
    quota.update_v1(serde_json::from_value(json!({"pools":[
        {"poolId":"plan","meters":[
            {"meterId":"five_hour","window":"PT5H","usedPercent":36},
            {"meterId":"seven_day","window":"P7D","usedPercent":62,
                "resetsAt":"2030-01-01T01:00:00+01:00"},
            {"meterId":"seven_day_overage_included","window":"P7D","usedPercent":0}
        ]},
        {"poolId":"seven_day_opus","meters":[{"meterId":"seven_day","window":"P7D","usedPercent":100}]}
    ]}))?);
    let status = quota.snapshot(0);
    assert_eq!(status.five_hours.percent_left, Some(64.0));
    assert_eq!(status.weekly.percent_left, Some(38.0));
    assert_eq!(status.weekly.resets_at, Some(1_893_456_000));
    assert_eq!(quota.snapshot(1_893_456_000).weekly, Limit::default());
    Ok(())
}

#[test]
fn a_primary_codex_meter_can_be_weekly_and_updates_replace_all_windows() -> Result<()> {
    let quota = Quota::default();
    quota.initialize("codex-acp", true);
    quota.update_v2(serde_json::from_value(json!({"pools":[
        {"poolId":"codex","meters":[{"meterId":"primary","window":"P7D","usedPercent":29}]},
        {"poolId":"credits","meters":[{"meterId":"secondary","window":"PT5H","usedPercent":99}]}
    ]}))?);
    assert_eq!(quota.snapshot(0).weekly.percent_left, Some(71.0));
    assert_eq!(quota.snapshot(0).five_hours, Limit::default());
    quota.update_v2(second::QuotaStatusUpdateNotification::new(Vec::new()));
    assert_eq!(quota.snapshot(0), Snapshot::default());
    Ok(())
}

fn weekly() -> Vec<first::QuotaPool> {
    vec![first::QuotaPool::new(
        "plan",
        vec![
            first::QuotaMeter::new("seven_day")
                .window("P7D")
                .used_percent(41.0),
        ],
    )]
}

#[test]
fn unadvertised_unsupported_and_disconnected_agents_never_trigger_a_request() {
    for (name, enabled) in [
        ("claude-acp", false),
        ("codex-acp", false),
        ("antigravity", true),
        ("other", true),
    ] {
        let quota = Quota::default();
        quota.initialize(name, enabled);
        assert!(quota.begin().is_none());
        quota.update_v1(first::QuotaStatusUpdateNotification::new(weekly()));
        assert_eq!(quota.snapshot(0), Snapshot::default());
    }
    let quota = Quota::default();
    quota.initialize("claude-acp", true);
    quota.update_v1(first::QuotaStatusUpdateNotification::new(weekly()));
    assert_eq!(quota.snapshot(0).weekly.percent_left, Some(59.0));
    let pending = quota.begin();
    quota.disconnect();
    quota.replace(pending, meters_v1(weekly()));
    quota.update_v1(first::QuotaStatusUpdateNotification::new(weekly()));
    assert!(quota.begin().is_none());
    assert_eq!(quota.snapshot(0), Snapshot::default());
}

#[test]
fn an_account_change_clears_the_previous_value_and_rejects_late_replies() {
    let quota = Quota::default();
    quota.initialize("claude-acp", true);
    quota.update_v1(first::QuotaStatusUpdateNotification::new(weekly()));
    let pending = quota.begin();
    quota.invalidate();
    quota.replace(pending, meters_v1(weekly()));
    assert_eq!(quota.snapshot(0), Snapshot::default());
    assert!(quota.begin().is_some());
}

#[test]
fn delayed_query_cannot_restore_an_old_snapshot() {
    let quota = Quota::default();
    quota.initialize("claude-acp", true);
    let pending = quota.begin();
    quota.update_v1(first::QuotaStatusUpdateNotification::new(Vec::new()));
    quota.replace(pending, meters_v1(weekly()));
    assert_eq!(quota.snapshot(0), Snapshot::default());
}

#[test]
fn missing_ambiguous_malformed_or_out_of_range_data_stays_unknown() {
    let quota = Quota::default();
    quota.initialize("codex-acp", true);
    let meter = second::QuotaMeter::new("primary").window("P7D");
    for meters in [
        vec![meter.clone()],
        vec![meter.clone().used_percent(101.0)],
        vec![meter.clone().used_percent(-1.0)],
        vec![meter.clone().used_percent(0.0).resets_at("invalid")],
        vec![meter.clone().used_percent(33.0), meter.used_percent(45.0)],
    ] {
        quota.update_v2(second::QuotaStatusUpdateNotification::new(vec![
            second::QuotaPool::new("codex", meters),
        ]));
        assert_eq!(quota.snapshot(0), Snapshot::default());
    }
}

#[test]
fn queries_a_fake_v1_agent_without_a_prompt() -> Result<()> {
    let agent = Agent
        .v1()
        .on_receive_request(
            async move |request: first::InitializeRequest, responder, _| {
                responder.respond(
                    first::InitializeResponse::new(request.protocol_version).agent_capabilities(
                        first::AgentCapabilities::new().quota(first::QuotaCapabilities::new()),
                    ),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_: first::QuotaStatusRequest, responder, _| {
                responder.respond(first::QuotaStatusResponse::new(weekly()))
            },
            agent_client_protocol::on_receive_request!(),
        );
    smol::block_on(Client.v1().connect_with(agent, async move |connection| {
        let init = connection
            .send_request(first::InitializeRequest::new(ProtocolVersion::V1))
            .block_task()
            .await?;
        let quota = Quota::default();
        quota.initialize("claude-acp", init.agent_capabilities.quota.is_some());
        quota.refresh_v1(&connection).await;
        assert_eq!(quota.snapshot(0).weekly.percent_left, Some(59.0));
        Ok(())
    }))?;
    Ok(())
}

#[test]
fn queries_a_fake_v2_agent_without_a_prompt() -> Result<()> {
    let agent = Agent
        .v2()
        .on_receive_request(
            async move |_: second::InitializeRequest, responder, _| {
                responder.respond(
                    second::InitializeResponse::new(
                        ProtocolVersion::V2,
                        second::Implementation::new("fake", "1"),
                    )
                    .capabilities(
                        second::AgentCapabilities::new().quota(second::QuotaCapabilities::new()),
                    ),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_: second::QuotaStatusRequest, responder, _| {
                responder.respond(second::QuotaStatusResponse::new(vec![
                    second::QuotaPool::new(
                        "codex",
                        vec![
                            second::QuotaMeter::new("secondary")
                                .window("P7D")
                                .used_percent(100.0),
                        ],
                    ),
                ]))
            },
            agent_client_protocol::on_receive_request!(),
        );
    smol::block_on(Client.v2().connect_with(agent, async move |connection| {
        let init = connection
            .send_initialize(second::InitializeRequest::new(
                ProtocolVersion::V2,
                second::Implementation::new("fake-client", "1"),
            ))
            .block_task()
            .await?;
        let v2::InitializeOutcome::Initialized(init) = init else {
            return Err(agent_client_protocol::Error::internal_error());
        };
        let quota = Quota::default();
        quota.initialize("codex-acp", init.capabilities.quota.is_some());
        quota.refresh_v2(&connection).await;
        assert_eq!(quota.snapshot(0).weekly.percent_left, Some(0.0));
        Ok(())
    }))?;
    Ok(())
}
