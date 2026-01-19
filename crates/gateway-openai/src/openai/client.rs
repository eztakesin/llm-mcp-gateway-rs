use std::time::Duration;

use serde_json::Value;

use crate::config::Config;

#[derive(Debug, Clone)]
pub struct OpenAiHttpError {
    pub status: axum::http::StatusCode,
    pub body: Value,
}

impl OpenAiHttpError {
    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            body: serde_json::json!({"error":{"message": message.into(), "type":"api_error"}}),
        }
    }

    pub fn is_previous_response_not_found(&self) -> bool {
        let err = self.body.get("error").and_then(|v| v.as_object());
        if let Some(err) = err {
            let code = err.get("code").and_then(|v| v.as_str());
            let param = err.get("param").and_then(|v| v.as_str());
            return code == Some("previous_response_not_found") || param == Some("previous_response_id");
        }
        false
    }
}

#[derive(Clone)]
pub struct OpenAiClient {
    http: reqwest::Client,
    api_key: String,
    base_url: String,
}

impl OpenAiClient {
    pub fn new(cfg: &Config) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs_f64(cfg.openai_timeout_sec))
            .build()?;

        Ok(Self {
            http,
            api_key: cfg.openai_api_key.clone(),
            base_url: cfg.openai_base_url.clone(),
        })
    }

    pub async fn responses_create_json(&self, body: &Value) -> Result<Value, OpenAiHttpError> {
        let url = format!("{}/v1/responses", self.base_url);

        let resp = self
            .http
            .post(url)
            .bearer_auth(&self.api_key)
            .json(body)
            .send()
            .await
            .map_err(|e| OpenAiHttpError::internal(e.to_string()))?;

        let status = resp.status();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| OpenAiHttpError {
                status: axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                body: serde_json::json!({"error":{"message": e.to_string(), "type":"api_error"}}),
            })?;

        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            let text = String::from_utf8_lossy(&bytes).to_string();
            serde_json::json!({"error":{"message": text, "type":"api_error"}})
        });

        if !status.is_success() {
            return Err(OpenAiHttpError {
                status: axum::http::StatusCode::from_u16(status.as_u16()).unwrap_or(axum::http::StatusCode::BAD_GATEWAY),
                body: parsed,
            });
        }

        Ok(parsed)
    }

    pub async fn responses_create_stream(&self, body: &Value) -> Result<reqwest::Response, OpenAiHttpError> {
        let url = format!("{}/v1/responses", self.base_url);

        let resp = self
            .http
            .post(url)
            .bearer_auth(&self.api_key)
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .json(body)
            .send()
            .await
            .map_err(|e| OpenAiHttpError::internal(e.to_string()))?;

        let status = resp.status();
        if !status.is_success() {
            let bytes = resp.bytes().await.unwrap_or_default();
            let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                let text = String::from_utf8_lossy(&bytes).to_string();
                serde_json::json!({"error":{"message": text, "type":"api_error"}})
            });

            return Err(OpenAiHttpError {
                status: axum::http::StatusCode::from_u16(status.as_u16()).unwrap_or(axum::http::StatusCode::BAD_GATEWAY),
                body: parsed,
            });
        }

        Ok(resp)
    }
}
