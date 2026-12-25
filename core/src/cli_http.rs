//! Shared bounded, authenticated loopback client for CLI commands.
use anyhow::{Result, anyhow, ensure};
use serde_json::Value;
use std::time::Duration;

const MAX_REPLY_BYTES: usize = 256 * 1024;

pub(crate) fn service(url: Option<&str>) -> Result<(reqwest::Client, reqwest::Url)> {
    let raw = url
        .map(str::to_string)
        .or_else(|| std::env::var("MEMNEST_URL").ok())
        .unwrap_or_else(|| "http://127.0.0.1:3111".into());
    let base = reqwest::Url::parse(&raw).map_err(|_| anyhow!("invalid Memnest URL"))?;
    ensure!(
        base.scheme() == "http"
            && matches!(base.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
            && base.username().is_empty()
            && base.password().is_none()
            && base.path() == "/"
            && base.query().is_none()
            && base.fragment().is_none(),
        "this command requires a loopback HTTP service URL without credentials, path, query, or fragment"
    );
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(token) = std::env::var("MEMNEST_TOKEN")
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        let mut value = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", token.trim()))
            .map_err(|_| anyhow!("invalid Memnest token"))?;
        value.set_sensitive(true);
        headers.insert(reqwest::header::AUTHORIZATION, value);
    }
    Ok((
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(30))
            .default_headers(headers)
            .build()?,
        base,
    ))
}

pub(crate) async fn request(
    client: &reqwest::Client,
    url: reqwest::Url,
    body: Option<Value>,
) -> Result<Value> {
    let builder = if let Some(body) = body {
        client.post(url).json(&body)
    } else {
        client.get(url)
    };
    let mut response = builder
        .send()
        .await
        .map_err(|_| anyhow!("Memnest request failed"))?;
    ensure!(
        response.status().is_success(),
        "Memnest request failed (HTTP {})",
        response.status().as_u16()
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow!("Memnest response read failed"))?
    {
        ensure!(
            bytes.len() + chunk.len() <= MAX_REPLY_BYTES,
            "Memnest response too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid Memnest response"))
}
