use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde_json::json;

use crate::config::Config;

#[derive(Clone)]
pub struct Embedder {
    http: reqwest::Client,
    api_key: String,
    base_url: String,
    model: String,
}

impl Embedder {
    pub fn new(cfg: &Config, embedding_model: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs_f64(
                std::env::var("OPENAI_TIMEOUT_SEC")
                    .ok()
                    .and_then(|v| v.parse::<f64>().ok())
                    .unwrap_or(60.0),
            ))
            .build()?;

        Ok(Self {
            http,
            api_key: cfg.openai_api_key.clone(),
            base_url: cfg.openai_base_url.clone(),
            model: embedding_model.to_string(),
        })
    }

    pub async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        let url = format!("{}/v1/embeddings", self.base_url);

        let resp = self
            .http
            .post(url)
            .bearer_auth(&self.api_key)
            .json(&json!({
                "model": self.model,
                "input": text,
                "encoding_format": "float"
            }))
            .send()
            .await
            .context("OpenAI embeddings request failed")?;

        let status = resp.status();
        let v: serde_json::Value = resp.json().await.context("OpenAI embeddings JSON parse failed")?;

        if !status.is_success() {
            return Err(anyhow!("OpenAI embeddings error {}: {}", status, v));
        }

        let emb = v["data"][0]["embedding"]
            .as_array()
            .ok_or_else(|| anyhow!("embeddings response missing data[0].embedding"))?;

        let mut out = Vec::<f32>::with_capacity(emb.len());
        for x in emb {
            out.push(x.as_f64().unwrap_or(0.0) as f32);
        }

        l2_normalize(&mut out);

        Ok(out)
    }
}

fn l2_normalize(v: &mut [f32]) {
    let mut s = 0.0f64;
    for &x in v.iter() {
        s += (x as f64) * (x as f64);
    }
    let n = s.sqrt();
    if n <= 1e-12 {
        return;
    }
    let inv = (1.0 / n) as f32;
    for x in v.iter_mut() {
        *x *= inv;
    }
}
