//! Static qualification transport requirements. Configuration is not proof that
//! a backend enforces authentication; the controlled run must test it separately.

use super::*;

impl GatewayConfig {
    /// Require independent client/backend credentials for qualification over TCP.
    /// This is launch-free and does not attest socket ownership or backend behavior.
    /// Unix socket transport is not implemented by this HTTP adapter.
    pub fn validate_qualification_transport(&self) -> Result<(), GatewayError> {
        let reject = || {
            GatewayError::InvalidConfiguration(
            "qualification requires literal loopback HTTP and independent client/backend credentials".into())
        };
        let backend = url::Url::parse(&self.backend_url).map_err(|_| reject())?;
        let client_key = self
            .api_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(reject)?;
        let backend_key = self
            .backend_api_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(reject)?;
        if client_key == backend_key
            || !self.listen.ip().is_loopback()
            || backend.scheme() != "http"
            || !matches!(backend.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
                && !matches!(backend.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback())
            || !backend.username().is_empty()
            || backend.password().is_some()
            || backend.query().is_some()
            || backend.fragment().is_some()
            || backend.path() != "/"
        {
            return Err(reject());
        }
        Ok(())
    }
}

impl GatewayState {
    /// Construct a blocked qualification gateway after checking transport policy.
    /// No listener is opened. Backend authentication must still be tested at launch.
    pub fn new_for_qualification(
        config: GatewayConfig,
        schema: RequestPromptSchema,
    ) -> Result<Self, GatewayError> {
        config.validate_qualification_transport()?;
        Self::new(
            config,
            schema,
            GatewayAdmission::new(AdmissionStatus {
                state: AdmissionState::Blocked,
                reason: "qualification activation has not committed".into(),
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    fn config() -> GatewayConfig {
        GatewayConfig {
            api_key: Some("public-fixture-key".into()),
            backend_api_key: Some("private-fixture-key".into()),
            ..GatewayConfig::default()
        }
    }

    #[test]
    fn rejects_missing_shared_or_non_private_transport() {
        let valid = config();
        valid.validate_qualification_transport().expect("valid");
        let mut missing = valid.clone();
        missing.backend_api_key = None;
        assert!(missing.validate_qualification_transport().is_err());
        let mut shared = valid.clone();
        shared.backend_api_key.clone_from(&shared.api_key);
        assert!(shared.validate_qualification_transport().is_err());
        for url in [
            "http://localhost:1234",
            "http://192.0.2.1:1234",
            "http://127.0.0.1:1234?secret=x",
            "https://127.0.0.1:1234",
        ] {
            let mut invalid = valid.clone();
            invalid.backend_url = url.into();
            assert!(invalid.validate_qualification_transport().is_err());
        }
    }

    #[tokio::test]
    async fn qualification_constructor_cannot_forward() {
        let gateway =
            GatewayState::new_for_qualification(config(), crate::tests::schema()).expect("gateway");
        let response = gateway
            .router()
            .oneshot(
                Request::post("/v1/chat/completions")
                    .header(header::AUTHORIZATION, "Bearer public-fixture-key")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"messages":[{"role":"user","content":"fixture"}]}"#,
                    ))
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn separate_local_client_cannot_access_authenticated_fixture_backend() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fixture listener");
        let address = listener.local_addr().expect("address");
        let router = Router::new().route(
            "/v1/models",
            get(|headers: HeaderMap| async move {
                if headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    == Some("Bearer private-fixture-key")
                {
                    StatusCode::OK
                } else {
                    StatusCode::UNAUTHORIZED
                }
            }),
        );
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    stopped.await.expect("shutdown");
                })
                .await
                .expect("serve");
        });
        let client = Client::builder().no_proxy().build().expect("client");
        let url = format!("http://{address}/v1/models");
        let anonymous = client.get(&url).send().await.expect("anonymous").status();
        let public = client
            .get(&url)
            .bearer_auth("public-fixture-key")
            .send()
            .await
            .expect("public credential")
            .status();
        let private = client
            .get(&url)
            .bearer_auth("private-fixture-key")
            .send()
            .await
            .expect("private credential")
            .status();
        stop.send(()).expect("stop");
        task.await.expect("join");
        assert_eq!(
            (anonymous, public, private),
            (
                StatusCode::UNAUTHORIZED,
                StatusCode::UNAUTHORIZED,
                StatusCode::OK
            )
        );
    }
}
