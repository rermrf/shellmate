//! Explicit model discovery from a user-provided API endpoint. No conversation
//! context is sent, and redirects never carry credentials to another endpoint.
use crate::{ApiKey, ApiProtocol, Provider};
use reqwest::{Client, Url, header::HeaderValue};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_MODELS: usize = 10_000;
const MAX_PAGES: usize = 20;
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("Base URL 无效，请填写所选协议的 http(s) 地址")]
    InvalidBaseUrl,
    #[error("API Key 格式无效，请检查后重试")]
    InvalidKey,
    #[error("API Key 无效或未提供，请检查后重新获取")]
    Authentication,
    #[error("当前 API Key 无权读取模型列表，可继续手动填写模型")]
    Forbidden,
    #[error("该地址不支持获取模型，请检查 Base URL 或手动填写模型")]
    Unsupported,
    #[error("请求过于频繁，请稍后重新获取")]
    RateLimited,
    #[error("服务暂时不可用，请稍后重新获取")]
    Unavailable,
    #[error("模型接口返回了重定向，请将 Base URL 改为服务商提供的最终地址")]
    Redirect,
    #[error("获取模型超时，请检查网络后重试")]
    Timeout,
    #[error("无法连接模型接口，请检查网络与 Base URL")]
    Network,
    #[error("服务未返回有效的模型列表，可继续手动填写模型")]
    InvalidResponse,
    #[error("模型列表过大或分页异常，可继续手动填写模型")]
    TooLarge,
}

/// Build one protocol-specific URL; never probe other hosts or guessed routes.
pub fn endpoint(provider: &Provider) -> Result<Url, Error> {
    provider
        .validate_endpoint()
        .map_err(|_| Error::InvalidBaseUrl)?;
    // Match the inference client's interpretation of the same Base URL. In
    // particular, Chat Completions does not silently add /v1 to a custom root.
    let base = if provider.protocol() == ApiProtocol::Responses {
        provider
            .responses_base_url()
            .map_err(|_| Error::InvalidBaseUrl)?
    } else {
        provider.base_url().to_owned()
    };
    let mut url = Url::parse(&base).map_err(|_| Error::InvalidBaseUrl)?;
    let path = url.path().trim_end_matches('/');
    let path = if provider.protocol() == ApiProtocol::Anthropic {
        let base = ["/v1/messages", "/messages", "/v1"]
            .iter()
            .find_map(|suffix| path.strip_suffix(suffix))
            .unwrap_or(path);
        if ["/chat/completions", "/responses", "/models"]
            .iter()
            .any(|s| base.ends_with(s))
        {
            return Err(Error::InvalidBaseUrl);
        }
        format!("{base}/v1/models")
    } else {
        if ["/chat/completions", "/responses", "/messages", "/models"]
            .iter()
            .any(|s| path.ends_with(s))
        {
            return Err(Error::InvalidBaseUrl);
        }
        format!("{path}/models")
    };
    url.set_path(&path);
    Ok(url)
}

pub async fn fetch(provider: &Provider, key: &ApiKey) -> Result<Vec<Model>, Error> {
    let url = endpoint(provider)?;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .timeout(TIMEOUT)
        .build()
        .map_err(|_| Error::Network)?;
    tokio::time::timeout(TIMEOUT, fetch_with(&client, provider.protocol(), url, key))
        .await
        .map_err(|_| Error::Timeout)?
}

async fn fetch_with(
    client: &Client,
    protocol: ApiProtocol,
    url: Url,
    key: &ApiKey,
) -> Result<Vec<Model>, Error> {
    let anthropic = protocol == ApiProtocol::Anthropic;
    let mut models = BTreeMap::new();
    let mut seen_cursors = BTreeSet::new();
    let mut cursor: Option<String> = None;
    let mut bytes_read = 0;
    for _ in 0..MAX_PAGES {
        let mut page_url = url.clone();
        if anthropic {
            page_url.query_pairs_mut().append_pair("limit", "1000");
            if let Some(cursor) = &cursor {
                page_url.query_pairs_mut().append_pair("after_id", cursor);
            }
        }
        let mut request = client.get(page_url).header("accept", "application/json");
        if anthropic {
            request = request.header("anthropic-version", "2023-06-01");
        }
        if !key.is_empty() {
            let value = zeroize::Zeroizing::new(if anthropic {
                key.expose().to_owned()
            } else {
                format!("Bearer {}", key.expose())
            });
            let mut value = HeaderValue::from_str(&value).map_err(|_| Error::InvalidKey)?;
            value.set_sensitive(true);
            request = request.header(
                if anthropic {
                    "x-api-key"
                } else {
                    "authorization"
                },
                value,
            );
        }
        let mut response = request.send().await.map_err(network_error)?;
        match response.status().as_u16() {
            200..=299 => {}
            300..=399 => return Err(Error::Redirect),
            401 => return Err(Error::Authentication),
            403 => return Err(Error::Forbidden),
            404 | 405 | 501 => return Err(Error::Unsupported),
            429 => return Err(Error::RateLimited),
            500..=599 => return Err(Error::Unavailable),
            _ => return Err(Error::InvalidResponse),
        }
        if response
            .content_length()
            .is_some_and(|n| n > (MAX_BYTES - bytes_read) as u64)
        {
            return Err(Error::TooLarge);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network_error)? {
            bytes_read += chunk.len();
            if bytes_read > MAX_BYTES {
                return Err(Error::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        let page: Value = serde_json::from_slice(&body).map_err(|_| Error::InvalidResponse)?;
        let data = page
            .get("data")
            .and_then(Value::as_array)
            .ok_or(Error::InvalidResponse)?;
        if data.len() > MAX_MODELS {
            return Err(Error::TooLarge);
        }
        for entry in data {
            let id = entry
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| valid_label(s))
                .ok_or(Error::InvalidResponse)?;
            let name = entry
                .get("display_name")
                .and_then(Value::as_str)
                .filter(|s| valid_label(s) && *s != id)
                .map(str::to_owned);
            models.entry(id.to_owned()).or_insert_with(|| Model {
                id: id.into(),
                name,
            });
            if models.len() > MAX_MODELS {
                return Err(Error::TooLarge);
            }
        }
        if !anthropic || page.get("has_more").and_then(Value::as_bool) != Some(true) {
            return Ok(models.into_values().collect());
        }
        let next = page
            .get("last_id")
            .and_then(Value::as_str)
            .filter(|s| valid_label(s))
            .ok_or(Error::InvalidResponse)?;
        if data.is_empty() || !seen_cursors.insert(next.to_owned()) {
            return Err(Error::TooLarge);
        }
        cursor = Some(next.to_owned());
    }
    Err(Error::TooLarge)
}

fn valid_label(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
}
fn network_error(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        Error::Timeout
    } else {
        Error::Network
    }
}

#[cfg(test)]
#[path = "models_tests.rs"]
mod tests;
