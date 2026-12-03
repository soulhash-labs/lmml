//! Explicit live transport checks, separate from launch-free package validation.
//!
//! These checks do not authorize serving or prove process/socket ownership. The
//! orchestrator must verify those identities and commit activation separately.

use std::time::Duration;

use reqwest::{Client, StatusCode};
use serde_json::Value;
use thiserror::Error;

use crate::GatewayConfig;

/// Sanitized failure from the live backend-access check.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum QualificationBackendProbeError {
    /// Transport policy or expected model identity was incomplete.
    #[error("invalid qualification transport or model identity")]
    InvalidPolicy,
    /// A bounded network operation failed; credentials and response bodies are omitted.
    #[error("qualification backend access probe failed or timed out")]
    Transport,
    /// An unauthorized caller was not explicitly denied.
    #[error("backend did not reject unauthorized access")]
    DirectAccess,
    /// Authenticated discovery did not identify exactly the expected model.
    #[error("backend authenticated model identity mismatch")]
    ModelIdentity,
}

/// Probe protected backend routes without sending an inference prompt.
///
/// Requires explicit live-run authorization by the caller. Never call this from
/// static preflight. Tests anonymous and public gateway credentials against
/// discovery and inference routes, then checks private authenticated discovery.
/// This does not mutate gateway admission or create a qualification receipt.
pub async fn verify_qualification_backend_access(
    config: &GatewayConfig,
    expected_model_id: &str,
) -> Result<(), QualificationBackendProbeError> {
    use QualificationBackendProbeError as Error;
    config
        .validate_qualification_transport()
        .map_err(|_| Error::InvalidPolicy)?;
    if expected_model_id.trim().is_empty() || config.request_timeout.is_zero() {
        return Err(Error::InvalidPolicy);
    }
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(config.request_timeout.min(Duration::from_secs(10)))
        .build()
        .map_err(|_| Error::Transport)?;
    let base = config.backend_url.trim_end_matches('/');
    for route in ["/v1/models", "/v1/chat/completions", "/v1/completions"] {
        for credential in [None, config.api_key.as_deref()] {
            let url = format!("{base}{route}");
            let mut request = if route == "/v1/models" {
                client.get(url)
            } else {
                // Empty input deliberately cannot request model generation.
                client.post(url).json(&serde_json::json!({}))
            };
            if let Some(key) = credential {
                request = request.bearer_auth(key);
            }
            let status = request.send().await.map_err(|_| Error::Transport)?.status();
            if !matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                return Err(Error::DirectAccess);
            }
        }
    }
    let mut response = client
        .get(format!("{base}/v1/models"))
        .bearer_auth(
            config
                .backend_api_key
                .as_deref()
                .ok_or(Error::InvalidPolicy)?,
        )
        .send()
        .await
        .map_err(|_| Error::Transport)?;
    if response.status() != StatusCode::OK {
        return Err(Error::ModelIdentity);
    }
    // A malicious or broken discovery endpoint must not exhaust memory.
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Transport)? {
        if bytes.len().saturating_add(chunk.len()) > 64 * 1024 {
            return Err(Error::ModelIdentity);
        }
        bytes.extend_from_slice(&chunk);
    }
    let document: Value = serde_json::from_slice(&bytes).map_err(|_| Error::ModelIdentity)?;
    let models = document
        .get("data")
        .and_then(Value::as_array)
        .ok_or(Error::ModelIdentity)?;
    if models.len() != 1 || models[0].get("id").and_then(Value::as_str) != Some(expected_model_id) {
        return Err(Error::ModelIdentity);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::State,
        http::{header, HeaderMap},
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };

    async fn endpoint(
        State((open, model)): State<(bool, String)>,
        headers: HeaderMap,
    ) -> axum::response::Response {
        if open
            || headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                == Some("Bearer backend-fixture")
        {
            Json(serde_json::json!({"data":[{"id":model}]})).into_response()
        } else {
            StatusCode::UNAUTHORIZED.into_response()
        }
    }

    async fn probe(
        open_discovery: bool,
        open_inference: bool,
        model: &str,
    ) -> Result<(), QualificationBackendProbeError> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fixture bind");
        let address = listener.local_addr().expect("address");
        let discovery = Router::new()
            .route("/v1/models", get(endpoint))
            .with_state((open_discovery, model.to_owned()));
        let inference = Router::new()
            .route("/v1/chat/completions", post(endpoint))
            .route("/v1/completions", post(endpoint))
            .with_state((open_inference, model.to_owned()));
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            axum::serve(listener, discovery.merge(inference))
                .with_graceful_shutdown(async {
                    stopped.await.expect("stop");
                })
                .await
                .expect("fixture server");
        });
        let config = GatewayConfig {
            backend_url: format!("http://{address}"),
            api_key: Some("gateway-fixture".into()),
            backend_api_key: Some("backend-fixture".into()),
            ..GatewayConfig::default()
        };
        let result = verify_qualification_backend_access(&config, "approved-fixture").await;
        stop.send(()).expect("shutdown");
        task.await.expect("join");
        result
    }

    #[tokio::test]
    async fn private_discovery_matches_expected_model() {
        assert_eq!(probe(false, false, "approved-fixture").await, Ok(()));
    }

    #[tokio::test]
    async fn public_discovery_is_rejected() {
        assert_eq!(
            probe(true, false, "approved-fixture").await,
            Err(QualificationBackendProbeError::DirectAccess)
        );
    }

    #[tokio::test]
    async fn protected_discovery_does_not_hide_open_inference() {
        assert_eq!(
            probe(false, true, "approved-fixture").await,
            Err(QualificationBackendProbeError::DirectAccess)
        );
    }

    #[tokio::test]
    async fn different_model_is_rejected() {
        assert_eq!(
            probe(false, false, "wrong-model").await,
            Err(QualificationBackendProbeError::ModelIdentity)
        );
    }

    #[tokio::test]
    async fn invalid_policy_is_rejected_before_network() {
        assert_eq!(
            verify_qualification_backend_access(&GatewayConfig::default(), "model").await,
            Err(QualificationBackendProbeError::InvalidPolicy)
        );
    }
}
