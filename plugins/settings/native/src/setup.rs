/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use crate::{connections::encode, contract::SetupResult};
use maka_agent_facts::{
    configuration::onboarding::{OnboardingRejection, OnboardingSaveResult},
    configuration::{
        ConnectionCredentialTarget, ConnectionEffectFailureClass, ConnectionTestProjection,
        ConnectionTestRunInput, ConnectionTestRunResult,
    },
    oauth::Target,
};
use maka_agent_ports::provider;
use maka_config::{
    ConfigurationStore, connection_test::ConnectionTestPreparation,
    onboarding::OnboardingPreparation,
};
use maka_host_runtime::application::Context;
use serde_json::Value;
use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const CONNECTION_TEST_TIMEOUT: Duration = Duration::from_secs(30);

enum VerificationOutcome {
    Completed(Result<(), provider::Error>),
    TimedOut,
    Cancelled,
}

pub(crate) async fn test(
    store: &Arc<ConfigurationStore>,
    catalog: &maka_providers::catalog::Catalog,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    context.operation().ok_or("settings_mutation_required")?;
    let input: ConnectionTestRunInput =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
    let ticket = match store
        .prepare_connection_test(input)
        .await
        .map_err(|_| "settings_store_unavailable")?
    {
        ConnectionTestPreparation::Ready(ticket) => ticket,
        ConnectionTestPreparation::Rejected(reason) => {
            return encode(ConnectionTestRunResult::Rejected { reason });
        }
    };
    let Some(model_id) = ticket.model_id().map(str::to_owned) else {
        return encode(ConnectionTestRunResult::Rejected {
            reason:
                maka_agent_facts::configuration::ConnectionEffectRejectionReason::NoEnabledModel,
        });
    };
    let snapshot = catalog
        .snapshot
        .read()
        .await
        .as_ref()
        .map_err(|_| "settings_store_unavailable")?
        .clone();
    let definition = match crate::connections::definition(&ticket.connection().provider, snapshot) {
        Ok(definition) => definition,
        Err(_) => {
            return encode(ConnectionTestRunResult::Rejected {
                reason: maka_agent_facts::configuration::ConnectionEffectRejectionReason::ProviderActionUnavailable,
            });
        }
    };
    let network = ticket.network_configuration();
    let policy =
        maka_network::Policy::from_host_settings(&network.proxy, network.password.as_deref())
            .await
            .map_err(|_| "settings_network_unavailable")?;
    let transport =
        maka_model::provider_transport(&policy).map_err(|_| "settings_network_unavailable")?;
    let credential = ticket
        .provider_credential()
        .map_err(|_| "settings_store_unavailable")?
        .map(|credential| credential.credential().clone());
    let request_headers = ticket
        .request_headers()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| "settings_store_unavailable")?
        .unwrap_or_default();
    let request = {
        let row = ticket.connection();
        let overrides = row
            .model_overrides
            .as_ref()
            .and_then(|values| values.get(&model_id))
            .cloned();
        let resolved = maka_providers::model_request(row, &model_id, overrides);
        provider::Verification {
            connection: resolved.connection,
            credential,
            request_headers,
            model: resolved.model,
            overrides: resolved.overrides,
            request_body_overlay: row.request_body_overlay.clone(),
        }
    };
    let cancellation = context.scope().cancellation.clone();
    let verification_cancellation = cancellation.child_token();
    let started = Instant::now();
    let verification = definition.verify(
        request,
        provider::Context {
            transport,
            cancellation: verification_cancellation.clone(),
            interaction: None,
        },
    );
    let outcome = verification_outcome(
        verification,
        cancellation,
        verification_cancellation,
        CONNECTION_TEST_TIMEOUT,
    )
    .await;
    let latency_ms = u64::try_from(started.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .min(600_000);
    let checked_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| "settings_clock_unavailable".to_string())?;
    let test = match outcome {
        VerificationOutcome::Cancelled => return Err("settings_connection_test_cancelled".into()),
        VerificationOutcome::TimedOut => ConnectionTestProjection::Failed {
            checked_at,
            model_id: Some(model_id),
            latency_ms: Some(latency_ms),
            status_code: None,
            error_class: ConnectionEffectFailureClass::Timeout,
        },
        VerificationOutcome::Completed(Ok(())) => ConnectionTestProjection::Verified {
            checked_at,
            model_id,
            latency_ms,
        },
        VerificationOutcome::Completed(Err(provider::Error::Cancelled)) => {
            return Err("settings_connection_test_cancelled".into());
        }
        VerificationOutcome::Completed(Err(error)) => {
            let (error_class, status_code) = classify_error(&error);
            ConnectionTestProjection::Failed {
                checked_at,
                model_id: Some(model_id),
                latency_ms: Some(latency_ms),
                status_code,
                error_class,
            }
        }
    };
    encode(
        ticket
            .complete(test)
            .await
            .map_err(|_| "settings_effect_unknown")?,
    )
}

async fn verification_outcome<F>(
    verification: F,
    caller_cancellation: tokio_util::sync::CancellationToken,
    provider_cancellation: tokio_util::sync::CancellationToken,
    timeout: Duration,
) -> VerificationOutcome
where
    F: Future<Output = Result<(), provider::Error>>,
{
    tokio::select! {
        biased;
        _ = caller_cancellation.cancelled() => {
            provider_cancellation.cancel();
            VerificationOutcome::Cancelled
        }
        result = tokio::time::timeout(timeout, verification) => match result {
            Ok(result) => VerificationOutcome::Completed(result),
            Err(_) => {
                provider_cancellation.cancel();
                VerificationOutcome::TimedOut
            }
        },
    }
}

fn classify_error(error: &provider::Error) -> (ConnectionEffectFailureClass, Option<u16>) {
    use ConnectionEffectFailureClass as Failure;
    use provider::Error;
    match error {
        Error::AuthenticationRequired | Error::Http(401 | 403) => (Failure::Auth, status(error)),
        Error::Unavailable | Error::Http(404 | 429 | 500..=599) => {
            (Failure::ProviderUnavailable, status(error))
        }
        Error::RateLimited { .. } => (Failure::ProviderUnavailable, Some(429)),
        Error::Transport(_) => (Failure::Network, None),
        Error::Invalid(_)
        | Error::InvalidConfiguration
        | Error::InvalidModel
        | Error::InvalidPreparedModel
        | Error::SelectedModelChanged
        | Error::UnsupportedThinkingLevel
        | Error::UnsupportedExecutionProfile
        | Error::UnsupportedProtocol
        | Error::InvalidEndpoint
        | Error::UnsupportedParallelPolicy
        | Error::InsufficientOutputBudget
        | Error::ProviderFactsUnavailable
        | Error::UnsupportedProbeAuthentication => (Failure::InvalidResponse, status(error)),
        Error::Rejected(_) | Error::OutcomeUnknown | Error::Http(_) | Error::Cancelled => {
            (Failure::Unknown, status(error))
        }
    }
}

fn status(error: &provider::Error) -> Option<u16> {
    match error {
        provider::Error::Http(status) => Some(*status),
        _ => None,
    }
}

pub(crate) async fn discover(
    store: &Arc<ConfigurationStore>,
    catalog: &maka_providers::catalog::Catalog,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    context.operation().ok_or("settings_mutation_required")?;
    let expected: ConnectionCredentialTarget =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
    // Explicit refresh schedules the Root-owned public sources without waiting
    // for an unrelated public endpoint. Account discovery uses last-good facts.
    if let Ok(completed) = catalog.request_refresh() {
        drop(completed);
    }
    let snapshot = catalog
        .snapshot
        .read()
        .await
        .as_ref()
        .map_err(|_| "settings_store_unavailable")?
        .clone();
    let Ok(definition) = crate::connections::definition(&expected.provider, snapshot) else {
        return encode(SetupResult::Failed);
    };
    let ticket = match store
        .prepare_onboarding(Target::Existing {
            configuration: expected.configuration.clone(),
            expected,
        })
        .await
        .map_err(|_| "settings_store_unavailable")?
    {
        OnboardingPreparation::Ready(ticket) => ticket,
        OnboardingPreparation::Rejected(_) => return encode(SetupResult::Superseded),
    };
    let network = ticket.network_configuration();
    let Ok(policy) =
        maka_network::Policy::from_host_settings(&network.proxy, network.password.as_deref()).await
    else {
        return encode(SetupResult::Failed);
    };
    let Ok(transport) = maka_model::provider_transport(&policy) else {
        return encode(SetupResult::Failed);
    };
    discover_prepared(
        ticket,
        definition,
        provider::Context {
            transport,
            cancellation: context.scope().cancellation.clone(),
            interaction: None,
        },
    )
    .await
}

pub(crate) async fn discover_prepared(
    ticket: Box<maka_config::onboarding::PreparedOnboarding>,
    definition: provider::Definition,
    context: provider::Context,
) -> Result<Value, String> {
    let Ok(credential) = ticket.provider_credential() else {
        return encode(SetupResult::Failed);
    };
    let Ok(request_headers) = ticket
        .request_headers()
        .map(serde_json::from_str)
        .transpose()
    else {
        return encode(SetupResult::Failed);
    };
    let row = ticket.connection();
    let request = provider::Discovery {
        connection: provider::Connection {
            id: row.connection_id.clone(),
            revision: row.revision,
            configuration: row.configuration.clone(),
        },
        credential: credential.map(|value| value.credential().clone()),
        request_headers: request_headers.unwrap_or_default(),
    };
    let cancellation = context.cancellation.clone();
    let models = match definition.discover(request, context).await {
        Ok(models) if !models.is_empty() => models,
        _ => return encode(SetupResult::Failed),
    };
    if cancellation.is_cancelled() {
        return encode(SetupResult::Failed);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "settings_clock_unavailable")?
        .as_secs();
    match ticket
        .complete(models, now)
        .await
        .map_err(|_| "settings_effect_unknown")?
    {
        OnboardingSaveResult::Saved { connection } => encode(SetupResult::Ready {
            connection: connection.basis(),
        }),
        OnboardingSaveResult::Rejected {
            reason: OnboardingRejection::Superseded | OnboardingRejection::ConnectionNotFound,
        } => encode(SetupResult::Superseded),
        _ => encode(SetupResult::Failed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use provider::Error;
    use std::future::pending;
    use tokio_util::sync::CancellationToken;

    #[test]
    fn provider_errors_map_to_stable_failure_categories() {
        use ConnectionEffectFailureClass::{Auth, InvalidResponse, Network, ProviderUnavailable};

        let cases = [
            (Error::AuthenticationRequired, (Auth, None)),
            (Error::Http(401), (Auth, Some(401))),
            (Error::Http(403), (Auth, Some(403))),
            (Error::Unavailable, (ProviderUnavailable, None)),
            (
                Error::RateLimited { retry_after: None },
                (ProviderUnavailable, Some(429)),
            ),
            (Error::Http(404), (ProviderUnavailable, Some(404))),
            (Error::Http(429), (ProviderUnavailable, Some(429))),
            (Error::Http(500), (ProviderUnavailable, Some(500))),
            (Error::Http(599), (ProviderUnavailable, Some(599))),
            (
                Error::Transport("dns lookup failed".into()),
                (Network, None),
            ),
            (Error::Transport("connection reset".into()), (Network, None)),
            (
                Error::Invalid("invalid JSON response".into()),
                (InvalidResponse, None),
            ),
            (Error::UnsupportedProtocol, (InvalidResponse, None)),
            (
                Error::Rejected("provider-private response body".into()),
                (ConnectionEffectFailureClass::Unknown, None),
            ),
            (
                Error::OutcomeUnknown,
                (ConnectionEffectFailureClass::Unknown, None),
            ),
            (
                Error::Http(418),
                (ConnectionEffectFailureClass::Unknown, Some(418)),
            ),
        ];

        for (error, expected) in cases {
            assert_eq!(classify_error(&error), expected, "{error:?}");
        }
    }

    #[tokio::test]
    async fn timeout_cancels_the_provider_operation() {
        let provider_cancellation = CancellationToken::new();
        let observed = provider_cancellation.clone();
        let outcome = verification_outcome(
            async move {
                observed.cancelled().await;
                Err(Error::Cancelled)
            },
            CancellationToken::new(),
            provider_cancellation,
            Duration::from_millis(1),
        )
        .await;
        assert!(matches!(outcome, VerificationOutcome::TimedOut));
    }

    #[tokio::test]
    async fn caller_cancellation_does_not_report_a_probe_result() {
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let outcome = verification_outcome(
            pending::<Result<(), Error>>(),
            cancellation,
            CancellationToken::new(),
            Duration::from_secs(30),
        )
        .await;
        assert!(matches!(outcome, VerificationOutcome::Cancelled));
    }
}
