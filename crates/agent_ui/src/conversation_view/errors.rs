use super::{
    AuthState, ConnectedServerState, Conversation, ConversationView, DeferredSessionStart,
    ServerState, StateChange,
};
use acp_thread::{
    AgentConnection, AuthRequired, LoadError, MaxOutputTokensError, ProtocolErrorInfo,
};
use agent::NoModelConfiguredError;
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v2::schema as acp_v2;
use collections::HashMap;
use gpui::{App, Entity, Focusable, SharedString, WeakEntity, Window};
use language_model::{
    LanguageModelCompletionError, ProviderErrorCategory, ZED_CLOUD_PROVIDER_NAME,
};
use markdown::Markdown;
use std::rc::Rc;
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};
use ui::prelude::*;
use util::ResultExt;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum ThreadFeedback {
    Positive,
    Negative,
}

#[derive(Debug)]
pub(crate) enum ThreadError {
    ZedPaymentRequired,
    DataRetentionConsentRequired,
    Refusal,
    AuthenticationRequired(SharedString),
    RateLimitExceeded {
        provider: SharedString,
    },
    ServerOverloaded {
        provider: SharedString,
    },
    PromptTooLarge,
    NoCredentials {
        provider: SharedString,
    },
    StreamError {
        provider: SharedString,
    },
    AuthenticationFailed {
        provider: SharedString,
    },
    PermissionDenied {
        provider: SharedString,
        message: Option<SharedString>,
    },
    ProviderRejection {
        message: SharedString,
    },
    QuotaExceeded {
        message: SharedString,
    },
    MaxOutputTokens,
    NoModelSelected,
    ApiError {
        provider: SharedString,
    },
    Other {
        message: SharedString,
        acp_error_code: Option<SharedString>,
    },
}

pub(super) fn agent_error_markdown(
    message: SharedString,
    protocol_version: Option<ProtocolVersion>,
    cx: &mut App,
) -> Entity<Markdown> {
    cx.new(|cx| match protocol_version {
        Some(ProtocolVersion::V2) => Markdown::new_text(message, cx),
        _ => Markdown::new(message, None, None, cx),
    })
}

impl From<anyhow::Error> for ThreadError {
    fn from(error: anyhow::Error) -> Self {
        Self::from(&error)
    }
}

impl From<&anyhow::Error> for ThreadError {
    fn from(error: &anyhow::Error) -> Self {
        let protocol_error = ProtocolErrorInfo::from_error(error);
        if error.is::<MaxOutputTokensError>() {
            Self::MaxOutputTokens
        } else if error.is::<NoModelConfiguredError>() {
            Self::NoModelSelected
        } else if let Some(auth_error) = AuthRequired::from_error(error) {
            Self::AuthenticationRequired(
                auth_error
                    .description
                    .clone()
                    .unwrap_or_else(|| auth_error.to_string())
                    .into(),
            )
        } else if let Some(lm_error) = error.downcast_ref::<LanguageModelCompletionError>() {
            use LanguageModelCompletionError::*;
            match lm_error {
                ProviderRejection {
                    provider,
                    message,
                    category,
                    ..
                } => match category {
                    ProviderErrorCategory::RateLimit => Self::RateLimitExceeded {
                        provider: provider.to_string().into(),
                    },
                    ProviderErrorCategory::Overloaded => Self::ServerOverloaded {
                        provider: provider.to_string().into(),
                    },
                    ProviderErrorCategory::PromptTooLarge { .. } => Self::PromptTooLarge,
                    ProviderErrorCategory::PaymentRequired
                        if provider == &ZED_CLOUD_PROVIDER_NAME =>
                    {
                        Self::ZedPaymentRequired
                    }
                    ProviderErrorCategory::Authentication => Self::AuthenticationFailed {
                        provider: provider.to_string().into(),
                    },
                    ProviderErrorCategory::Permission => Self::PermissionDenied {
                        provider: provider.to_string().into(),
                        message: Some(message.clone().into()),
                    },
                    ProviderErrorCategory::EndpointNotFound => Self::ApiError {
                        provider: provider.to_string().into(),
                    },
                    ProviderErrorCategory::InvalidEncryptedContent
                    | ProviderErrorCategory::ContentPolicy
                    | ProviderErrorCategory::PaymentRequired
                    | ProviderErrorCategory::InvalidRequest
                    | ProviderErrorCategory::Conflict
                    | ProviderErrorCategory::Timeout
                    | ProviderErrorCategory::InternalServer
                    | ProviderErrorCategory::Other => Self::ProviderRejection {
                        message: message.clone().into(),
                    },
                },
                NoApiKey { provider } => Self::NoCredentials {
                    provider: provider.to_string().into(),
                },
                StreamEndedUnexpectedly { provider }
                | ApiReadResponseError { provider, .. }
                | DeserializeResponse { provider, .. }
                | HttpSend { provider, .. } => Self::StreamError {
                    provider: provider.to_string().into(),
                },
                DataRetentionConsentRequired { .. } => Self::DataRetentionConsentRequired,
                _ => {
                    let message: SharedString = format!("{:#}", error).into();
                    Self::Other {
                        message,
                        acp_error_code: None,
                    }
                }
            }
        } else if let Some(quota_error) =
            protocol_error.filter(|error| error.code == i32::from(acp_v2::ErrorCode::QuotaExceeded))
        {
            let mut message = quota_error.message.to_owned();
            if let Some(resets_at) = quota_error
                .data
                .and_then(|data| data.get("resetsAt")?.as_str())
                .and_then(|resets_at| OffsetDateTime::parse(resets_at, &Rfc3339).log_err())
            {
                let resets_at = time_format::format_localized_timestamp(
                    resets_at,
                    OffsetDateTime::now_utc(),
                    UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC),
                    time_format::TimestampFormat::EnhancedAbsolute,
                );
                message.push_str(&format!("\nResets: {resets_at}"));
            }
            Self::QuotaExceeded {
                message: message.into(),
            }
        } else {
            let message: SharedString = format!("{:#}", error).into();

            let acp_error_code =
                protocol_error.map(|error| SharedString::from(error.code.to_string()));

            Self::Other {
                message,
                acp_error_code,
            }
        }
    }
}

impl ConversationView {
    pub(super) fn handle_auth_required(
        this: WeakEntity<Self>,
        err: AuthRequired,
        connection: Rc<dyn AgentConnection>,
        resume_start: Option<futures::channel::oneshot::Sender<()>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        this.update(cx, |this, cx| {
            let description = err
                .description
                .map(|desc| agent_error_markdown(desc.into(), connection.protocol_version(), cx));
            let auth_state = AuthState::Unauthenticated {
                pending_auth_method: None,
                description,
            };
            if let Some(connected) = this.as_connected_mut() {
                connected.auth_state = auth_state;
                if let Some(view) = connected.active_view() {
                    view.update(cx, |view, cx| {
                        view.message_queue.pause();
                        cx.notify();
                    });
                }
                cx.emit(StateChange);
                if let Some(view) = connected.active_view()
                    && view
                        .read(cx)
                        .message_editor
                        .focus_handle(cx)
                        .is_focused(window)
                {
                    this.focus_handle.focus(window, cx)
                }
            } else {
                let request_elicitation_subscription =
                    Self::request_elicitation_subscription(&connection, cx);
                let deferred_start = match (&this.server_state, resume_start) {
                    (ServerState::Loading { _loading, .. }, Some(signed_in)) => {
                        Some(DeferredSessionStart {
                            loading: _loading.clone(),
                            signed_in: Some(signed_in),
                        })
                    }
                    _ => None,
                };
                this.set_server_state(
                    ServerState::Connected(ConnectedServerState {
                        auth_state,
                        deferred_start,
                        active_id: None,
                        threads: HashMap::default(),
                        connection,
                        conversation: cx.new(|_cx| Conversation::default()),
                        _connection_entry_subscription: None,
                        _request_elicitation_subscription: request_elicitation_subscription,
                    }),
                    cx,
                );
            }
            cx.notify();
        })
        .ok();
    }

    pub(super) fn handle_load_error(
        &mut self,
        err: LoadError,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.root_thread_view() {
            if view
                .read(cx)
                .message_editor
                .focus_handle(cx)
                .is_focused(window)
            {
                self.focus_handle.focus(window, cx)
            }
        }
        self.emit_load_error_telemetry(&err);
        self.set_server_state(ServerState::LoadError { error: err }, cx);
    }

    pub(super) fn handle_agent_servers_updated(
        &mut self,
        _agent_server_store: &Entity<project::AgentServerStore>,
        _event: &project::AgentServersUpdated,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Reattachment after observation loss must not reuse the cached, closed connection.
        if self.recovery.is_some() {
            return;
        }
        // If we're in a LoadError state OR have a thread_error set (which can happen
        // when agent.connect() fails during loading), retry loading the thread.
        // This handles the case where a thread is restored before authentication completes.
        let should_retry = match &self.server_state {
            ServerState::Loading { .. } => false,
            ServerState::LoadError { .. } => true,
            ServerState::Connected(connected) => {
                connected.auth_state.is_ok() && connected.has_thread_error(cx)
            }
        };

        if should_retry {
            if let Some(active) = self.root_thread_view() {
                active.update(cx, |active, cx| {
                    active.clear_thread_error(cx);
                });
            }
            self.reset(window, cx);
        }
    }
}
