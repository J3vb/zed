use super::*;

#[test]
fn test_thread_error_protocol_codes_preserve_context_and_data() {
    let data = json!({"detail": {"retry": false, "values": [1, 2]}});
    for code in [-32603, -32099] {
        for error in [
            anyhow!(acp_v2::Error::new(code, "Backend failed").data(data.clone())),
            anyhow!(agent_client_protocol::Error::new(code, "Backend failed").data(data.clone())),
        ] {
            let error = error.context("Sending prompt");
            let protocol = ProtocolErrorInfo::from_error(&error).expect("protocol error");
            assert_eq!(protocol.message, "Backend failed");
            assert_eq!(protocol.data, Some(&data));
            let expected_message = format!("{error:#}");
            let ThreadError::Other {
                message,
                acp_error_code,
            } = ThreadError::from(&error)
            else {
                panic!("expected a generic protocol error");
            };
            assert_eq!(message.as_ref(), expected_message);
            assert!(message.contains("Sending prompt"));
            assert!(message.contains("retry"));
            assert_eq!(
                acp_error_code.as_ref().map(|code| code.as_ref()),
                Some(code.to_string().as_str())
            );
        }
    }
}

#[test]
fn test_thread_error_protocol_quota_reports_the_reset_time() {
    for (data, expected) in [
        (json!({}), "Weekly limit reached"),
        (
            json!({"resetsAt": "2026-01-02T03:04:05+01:00"}),
            "Weekly limit reached\nResets: ",
        ),
    ] {
        let code = acp_v2::ErrorCode::QuotaExceeded.into();
        let error = anyhow!(acp_v2::Error::new(code, "Weekly limit reached").data(data));
        let ThreadError::QuotaExceeded { message } = ThreadError::from(error) else {
            panic!("expected a quota error");
        };
        assert!(message.starts_with(expected), "{message}");
        assert_eq!(message.contains("Resets"), expected.contains("Resets"));
    }
}

#[test]
fn test_thread_error_protocol_auth_uses_only_message() {
    for message in ["Authentication required", "Sign in to continue"] {
        for error in [
            anyhow!(acp_v2::Error::new(-32000, message).data(json!({"private": "auth details"}))),
            anyhow!(
                agent_client_protocol::Error::new(-32000, message)
                    .data(json!({"private": "auth details"}))
            ),
        ] {
            let error = error.context("Sending prompt");
            assert!(matches!(
                ThreadError::from(&error),
                ThreadError::AuthenticationRequired(description) if description == message
            ));
        }
    }
}

#[test]
fn test_thread_error_auth_marker_uses_description_or_default() {
    for (marker, expected) in [
        (AuthRequired::new(), "Authentication required"),
        (
            AuthRequired::new().with_description("Sign in again".to_string()),
            "Sign in again",
        ),
    ] {
        let error = anyhow!(marker).context("Sending prompt");
        assert!(matches!(
            ThreadError::from(&error),
            ThreadError::AuthenticationRequired(description) if description == expected
        ));
    }

    for error in [
        anyhow!(agent_client_protocol::Error::auth_required()),
        anyhow!(acp_v2::Error::auth_required()),
    ] {
        let error = error
            .context(AuthRequired::new().with_description("Use the application login".to_string()));
        assert_eq!(
            AuthRequired::from_error(&error)
                .expect("authentication required")
                .description
                .as_deref(),
            Some("Use the application login")
        );
        assert!(matches!(
            ThreadError::from(&error),
            ThreadError::AuthenticationRequired(description)
                if description == "Use the application login"
        ));
    }
}

#[test]
fn test_thread_error_preserves_native_error_precedence() {
    let provider_error = LanguageModelCompletionError::from_provider_response(
        language_model::OPEN_AI_PROVIDER_NAME,
        None,
        None,
        "Try again later".to_string(),
        None,
        ProviderErrorCategory::RateLimit,
    );
    let error = anyhow!(acp_v2::Error::internal_error()).context(provider_error);
    assert!(matches!(
        ThreadError::from(&error),
        ThreadError::RateLimitExceeded { provider }
            if provider.as_ref() == language_model::OPEN_AI_PROVIDER_NAME.to_string().as_str()
    ));
    assert!(matches!(
        ThreadError::from(&error.context(MaxOutputTokensError)),
        ThreadError::MaxOutputTokens
    ));
    let error = anyhow!(AuthRequired::new()).context(NoModelConfiguredError);
    assert!(matches!(
        ThreadError::from(&error),
        ThreadError::NoModelSelected
    ));
}

#[test]
fn test_data_retention_error_maps_from_provider_error() {
    // The agent wraps the provider error in a fresh `anyhow::Error`, so
    // the mapping must downcast to `LanguageModelCompletionError` rather
    // than matching on the anyhow error directly.
    let provider_error = LanguageModelCompletionError::DataRetentionConsentRequired {
        model_name: "Claude Fable 5".to_string(),
    };
    let error = ThreadError::from(anyhow!(provider_error));
    assert!(
        matches!(error, ThreadError::DataRetentionConsentRequired),
        "expected ThreadError::DataRetentionConsentRequired, got: {error:?}"
    );
}

#[test]
fn test_provider_rejection_preserves_provider_message() {
    let provider_error = LanguageModelCompletionError::from_provider_response(
        language_model::OPEN_AI_PROVIDER_NAME,
        None,
        Some("cyber_policy".to_string()),
        "This content was flagged as potentially violating our terms of use.".to_string(),
        None,
        ProviderErrorCategory::Other,
    );

    let error = ThreadError::from(anyhow!(provider_error));

    assert!(matches!(
        error,
        ThreadError::ProviderRejection { message }
            if message == "This content was flagged as potentially violating our terms of use."
    ));
}

#[test]
fn test_payment_required_preserves_non_zed_provider_message() {
    for provider in [
        language_model::LanguageModelProviderName::new("OpenRouter"),
        language_model::OPEN_AI_PROVIDER_NAME,
        language_model::ANTHROPIC_PROVIDER_NAME,
    ] {
        for status in [None, Some(http_client::StatusCode::PAYMENT_REQUIRED)] {
            let provider_error = LanguageModelCompletionError::from_provider_response(
                provider.clone(),
                status,
                Some("402".to_string()),
                "Insufficient credits. Add credits to your account.".to_string(),
                None,
                ProviderErrorCategory::PaymentRequired,
            );

            let error = ThreadError::from(anyhow!(provider_error));

            assert!(
                matches!(
                    &error,
                    ThreadError::ProviderRejection { message }
                        if message == "Insufficient credits. Add credits to your account."
                ),
                "expected provider billing message for {provider}, got: {error:?}"
            );
        }
    }
}

#[test]
fn test_payment_required_from_zed_uses_upgrade_prompt() {
    let provider_error = LanguageModelCompletionError::from_provider_response(
        ZED_CLOUD_PROVIDER_NAME,
        Some(http_client::StatusCode::PAYMENT_REQUIRED),
        None,
        "Payment required".to_string(),
        None,
        ProviderErrorCategory::PaymentRequired,
    );

    let error = ThreadError::from(anyhow!(provider_error));

    assert!(
        matches!(error, ThreadError::ZedPaymentRequired),
        "expected Zed upgrade prompt, got: {error:?}"
    );
}

#[gpui::test]
async fn test_drop(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, _cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    let weak_view = conversation_view.downgrade();
    drop(conversation_view);
    assert!(!weak_view.is_upgradable());
}

#[gpui::test]
async fn test_max_tokens_error_is_rendered(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Some prompt", window, cx);
    });
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    let session_id = conversation_view.read_with(cx, |view, cx| {
        view.active_thread()
            .unwrap()
            .read(cx)
            .thread
            .read(cx)
            .session_id()
            .clone()
    });

    cx.run_until_parked();

    cx.update(|_, _cx| {
        connection.end_turn(session_id, acp_v1::StopReason::MaxTokens);
    });

    cx.run_until_parked();

    conversation_view.read_with(cx, |conversation_view, cx| {
        let state = conversation_view.active_thread().unwrap();
        let error = &state.read(cx).thread_error;
        assert!(
            matches!(error, Some(ThreadError::MaxOutputTokens)),
            "Expected ThreadError::MaxOutputTokens, got: {:?}",
            error.is_some()
        );
    });
}
