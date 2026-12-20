//! External HTTP embedding lane (OpenAI-compatible `POST /v1/embeddings`).
//!
//! Selected when `[embedding] endpoint_url` is configured. It uses
//! `reqwest::blocking` directly and never touches embroider/ONNX Runtime, so
//! a process built without the `embed` feature can still produce vectors.

use std::time::Duration;

use serde_json::{json, Value};

use crate::graph::GraphConfig;

/// Resolved external embedding endpoint settings.
#[derive(Debug, Clone)]
pub(crate) struct ExternalEmbedding {
    pub endpoint_url: String,
    pub api_key_env: Option<String>,
    pub timeout_ms: u64,
}

/// The configured HTTP embedding lane, if `[embedding] endpoint_url` is set.
pub(crate) fn active_external() -> Option<ExternalEmbedding> {
    external_from_config(&crate::active_config())
}

pub(crate) fn external_from_config(config: &GraphConfig) -> Option<ExternalEmbedding> {
    let endpoint = config
        .embedding
        .endpoint_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    Some(ExternalEmbedding {
        endpoint_url: endpoint.to_string(),
        api_key_env: config
            .embedding
            .api_key_env
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        timeout_ms: config.embedding.timeout_ms.max(1),
    })
}

/// Accept `http://host`, `http://host/v1`, `http://host/v1/embeddings`,
/// `http://host/embeddings` and `.../views/<id>/v1/embeddings` alike, like
/// okfgraph's external lane.
pub(crate) fn embeddings_url(endpoint: &str) -> String {
    let mut base = endpoint.trim().trim_end_matches('/').to_string();
    if base.ends_with("/v1/embeddings") || base.ends_with("/embeddings") {
        return base;
    }
    if !base.ends_with("/v1") {
        base.push_str("/v1");
    }
    base.push_str("/embeddings");
    base
}

/// POST one batch to the OpenAI-compatible embeddings endpoint.
pub(crate) fn embed_batch(
    external: &ExternalEmbedding,
    model: &str,
    texts: &[String],
    task: &str,
    dimension: usize,
) -> Result<Vec<Vec<f64>>, String> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let url = embeddings_url(&external.endpoint_url);
    let timeout = Duration::from_millis(external.timeout_ms);
    let client = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|error| format!("EngineError: could not build HTTP client: {error}"))?;
    let mut payload = json!({
        "model": model,
        "input": texts,
        "task": task,
    });
    if dimension > 0 {
        payload["dimensions"] = json!(dimension);
    }
    let mut request = client.post(&url).json(&payload);
    if let Some(name) = &external.api_key_env {
        let key = std::env::var(name).map_err(|_| {
            format!(
                "MissingDependency: [embedding] api_key_env={name} is set but the environment variable is empty or missing"
            )
        })?;
        if key.trim().is_empty() {
            return Err(format!(
                "MissingDependency: [embedding] api_key_env={name} is set but the environment variable is empty"
            ));
        }
        request = request.bearer_auth(key);
    }
    let response = request.send().map_err(|error| {
        format!("MissingDependency: external embedding endpoint {url} is unreachable: {error}")
    })?;
    let status = response.status();
    let body = response.text().map_err(|error| {
        format!("EngineError: external embedding endpoint {url}: could not read response: {error}")
    })?;
    if !status.is_success() {
        let detail: String = body.chars().take(400).collect();
        let detail = if detail.is_empty() {
            status.to_string()
        } else {
            detail
        };
        return Err(format!(
            "EngineError: external embedding endpoint {url} refused {status}: {detail}"
        ));
    }
    let parsed: Value = serde_json::from_str(&body).map_err(|error| {
        format!("EngineError: external embedding endpoint {url} returned invalid JSON: {error}")
    })?;
    let rows = parsed
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            format!("EngineError: external embedding endpoint {url}: response has no data array")
        })?;
    if rows.len() != texts.len() {
        return Err(format!(
            "EngineError: external embedding endpoint {url}: expected {} embeddings, got {}",
            texts.len(),
            rows.len()
        ));
    }
    let mut indexed: Vec<(usize, Vec<f64>)> = Vec::with_capacity(rows.len());
    for (position, row) in rows.iter().enumerate() {
        let values = row
            .get("embedding")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                format!("EngineError: external embedding endpoint {url}: row has no embedding")
            })?;
        let mut vector = Vec::with_capacity(values.len());
        for value in values {
            let number = value.as_f64().ok_or_else(|| {
                format!("EngineError: external embedding endpoint {url}: embedding value is not a number")
            })?;
            vector.push(number);
        }
        if dimension > 0 && vector.len() != dimension {
            return Err(format!(
                "EngineError: external embedding endpoint {url} returned {}-dimensional vectors; expected {dimension}",
                vector.len()
            ));
        }
        let index = row
            .get("index")
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(position);
        indexed.push((index, vector));
    }
    indexed.sort_by_key(|(index, _)| *index);
    Ok(indexed.into_iter().map(|(_, vector)| vector).collect())
}
