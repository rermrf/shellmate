//! Only the user-configured search endpoint may use local/private addresses.
use super::{Hit, MAX_BYTES, Response, Search, domain_allowed, public_url, trim};
use base64::Engine;
use reqwest::{Url, header::HeaderValue};
use serde::{Deserialize, Serialize};
use shellmate_store::SharedStore;
use std::{collections::HashSet, time::Duration};

pub const CONFIG: &str = "ai_web_searxng";
pub const PROVIDER: &str = "ai_web_search_provider";
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Auth {
    #[default]
    None,
    Bearer,
    Basic,
    Header,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub base_url: String,
    pub auth: Auth,
    pub username: String,
    pub fallback: bool,
    pub header_name: String,
    pub language: String,
    pub safesearch: u8,
    pub categories: String,
    pub timeout_secs: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            auth: Auth::None,
            username: String::new(),
            fallback: false,
            header_name: "X-API-Key".into(),
            language: "all".into(),
            safesearch: 0,
            categories: "general".into(),
            timeout_secs: 25,
        }
    }
}
impl Config {
    pub fn load(db: &SharedStore) -> Result<Self, String> {
        match db
            .borrow()
            .setting(CONFIG)
            .map_err(|_| "无法读取 SearXNG 配置")?
        {
            Some(s) => serde_json::from_str(&s).map_err(|_| "SearXNG 配置损坏，请重新保存".into()),
            None => Ok(Self::default()),
        }
    }
    pub fn endpoint(&self) -> Result<Url, Error> {
        let mut url = Url::parse(self.base_url.trim()).map_err(|_| Error::Address)?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::Address);
        }
        let path = url.path().trim_end_matches('/');
        let path = if path.ends_with("/search") {
            path.to_owned()
        } else {
            format!("{path}/search")
        };
        url.set_path(&path);
        Ok(url)
    }
    pub fn validate(&self) -> Result<(), Error> {
        self.endpoint()?;
        if self.language.is_empty()
            || self.language.len() > 35
            || !self
                .language
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(Error::Language);
        }
        if self.safesearch > 2 {
            return Err(Error::SafeSearch);
        }
        if !(1..=120).contains(&self.timeout_secs) {
            return Err(Error::TimeoutRange);
        }
        if self.categories.len() > 200
            || self.categories.split(',').any(|category| {
                category.trim().is_empty()
                    || !category
                        .trim()
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_-".contains(c))
            })
        {
            return Err(Error::Categories);
        }
        self.auth_header_name()?;
        if self.auth == Auth::Basic
            && (self.username.trim().is_empty()
                || self.username.contains(':')
                || self.username.chars().any(char::is_control))
        {
            return Err(Error::Username);
        }
        Ok(())
    }
    pub fn account(&self) -> Result<Option<String>, Error> {
        self.validate()?;
        if self.auth == Auth::None {
            return Ok(None);
        }
        use sha2::{Digest, Sha256};
        let identity = format!(
            "{}:{}:{}",
            self.endpoint()?,
            match self.auth {
                Auth::Basic => "basic".to_owned(),
                Auth::Header => format!("header:{}", self.auth_header_name()?),
                _ => "bearer".to_owned(),
            },
            if self.auth == Auth::Basic {
                self.username.trim()
            } else {
                ""
            }
        );
        Ok(Some(format!(
            "ai:web:searxng:{}:credential",
            hex::encode(Sha256::digest(identity.as_bytes()))
        )))
    }
    pub fn auth_header_name(&self) -> Result<reqwest::header::HeaderName, Error> {
        if self.auth != Auth::Header {
            return Ok(reqwest::header::AUTHORIZATION);
        }
        let name = reqwest::header::HeaderName::from_bytes(self.header_name.trim().as_bytes())
            .map_err(|_| Error::Header)?;
        if matches!(
            name.as_str(),
            "host"
                | "content-length"
                | "transfer-encoding"
                | "connection"
                | "proxy-authorization"
                | "proxy-connection"
                | "content-type"
                | "accept"
                | "cookie"
                | "upgrade"
                | "te"
                | "trailer"
        ) {
            return Err(Error::Header);
        }
        Ok(name)
    }
    pub fn authorization(&self, secret: Option<&str>) -> Result<Option<HeaderValue>, Error> {
        self.validate()?;
        if self.auth == Auth::None {
            return Ok(None);
        }
        let secret = secret.filter(|s| !s.is_empty()).ok_or(Error::Credential)?;
        let value = zeroize::Zeroizing::new(match self.auth {
            Auth::Bearer => format!("Bearer {secret}"),
            Auth::Basic => {
                let text = zeroize::Zeroizing::new(format!("{}:{secret}", self.username.trim()));
                format!(
                    "Basic {}",
                    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
                )
            }
            Auth::Header => secret.to_string(),
            Auth::None => unreachable!(),
        });
        let mut value = HeaderValue::from_str(&value).map_err(|_| Error::Credential)?;
        value.set_sensitive(true);
        Ok(Some(value))
    }
    pub fn save(&self, db: &SharedStore) -> Result<(), String> {
        self.validate().map_err(|e| e.to_string())?;
        let mut config = self.clone();
        config.base_url = self.endpoint().map_err(|e| e.to_string())?.to_string();
        config.username = config.username.trim().into();
        config.header_name = config.header_name.trim().into();
        config.categories = config
            .categories
            .split(',')
            .map(str::trim)
            .collect::<Vec<_>>()
            .join(",");
        db.borrow_mut()
            .set_setting(CONFIG, &serde_json::to_string(&config).unwrap())
            .map_err(|_| "SearXNG 配置保存失败".into())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("请输入有效的鉴权请求头名称，例如 X-API-Key；不能覆盖连接和正文相关请求头")]
    Header,
    #[error("语言需为 all 或语言代码，例如 zh-CN、en-US")]
    Language,
    #[error("安全搜索需为 0、1 或 2")]
    SafeSearch,
    #[error("搜索类别使用逗号分隔，例如 general,news；只允许字母、数字、下划线和连字符")]
    Categories,
    #[error("超时需为 1–120 秒")]
    TimeoutRange,
    #[error("请填写完整的 SearXNG HTTP(S) 实例地址，不包含查询参数或登录凭据")]
    Address,
    #[error("请填写有效的实例用户名，不能包含冒号或控制字符")]
    Username,
    #[error("请填写或保存当前实例的访问凭据")]
    Credential,
    #[error("SearXNG 需要身份验证，请检查实例访问凭据")]
    Unauthorized,
    #[error("SearXNG 拒绝访问；请检查实例鉴权及 search.formats 是否启用了 json")]
    Forbidden,
    #[error("未找到 SearXNG 搜索接口，请检查实例地址和路径前缀")]
    NotFound,
    #[error("SearXNG 返回了重定向，请填写实例的最终地址")]
    Redirect,
    #[error("SearXNG 返回了非预期内容，可能是登录页、验证页或未启用 JSON")]
    Format,
    #[error("SearXNG 响应超过 2 MiB 上限")]
    TooLarge,
    #[error("SearXNG 请求超时，请检查实例与网络")]
    Timeout,
    #[error("无法连接 SearXNG，请检查实例地址与网络")]
    Network,
    #[error("SearXNG 请求失败（HTTP {0}）")]
    Http(u16),
}
impl Error {
    pub fn fallback(self) -> bool {
        matches!(
            self,
            Self::Timeout | Self::Network | Self::Http(429 | 500..=599)
        )
    }
}
pub(super) async fn request(
    config: &Config,
    args: &Search,
    auth: Option<HeaderValue>,
) -> Result<Response, Error> {
    config.validate()?;
    let mut url = config.endpoint()?;
    let query = super::domain_query(args);
    // POST avoids putting queries in reverse-proxy URL access logs. Form data
    // is SearXNG's documented POST format (not a JSON request body).
    url.query_pairs_mut()
        .append_pair("q", &query)
        .append_pair("format", "json")
        .append_pair("language", &config.language)
        .append_pair("safesearch", &config.safesearch.to_string())
        .append_pair(
            "categories",
            &config
                .categories
                .split(',')
                .map(str::trim)
                .collect::<Vec<_>>()
                .join(","),
        );
    let body = url.query().unwrap().to_owned();
    url.set_query(None);
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(config.timeout_secs.min(8)))
        .timeout(Duration::from_secs(config.timeout_secs))
        .user_agent("Shellmate (SearXNG search)")
        .build()
        .map_err(|_| Error::Network)?;
    let mut request = client
        .post(url.clone())
        .header("Accept", "application/json")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body);
    if let Some(auth) = auth {
        request = request.header(config.auth_header_name()?, auth);
    }
    let mut response = request.send().await.map_err(network_error)?;
    let status = response.status().as_u16();
    status_error(status)?;
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BYTES as u64)
    {
        return Err(Error::TooLarge);
    }
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .into();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if bytes.len() + chunk.len() > MAX_BYTES {
            return Err(Error::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Response {
        status,
        url: url.into(),
        content_type,
        body: String::from_utf8(bytes).map_err(|_| Error::Format)?,
    })
}
fn network_error(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        Error::Timeout
    } else {
        Error::Network
    }
}
fn status_error(status: u16) -> Result<(), Error> {
    match status {
        200 => Ok(()),
        300..=399 => Err(Error::Redirect),
        401 => Err(Error::Unauthorized),
        403 => Err(Error::Forbidden),
        404 | 405 => Err(Error::NotFound),
        _ => Err(Error::Http(status)),
    }
}
pub(super) struct Page {
    pub results: Vec<Hit>,
    pub note: Option<String>,
}
pub(super) fn parse(response: Response, args: &Search) -> Result<Page, Error> {
    status_error(response.status)?;
    if response.body.len() > MAX_BYTES {
        return Err(Error::TooLarge);
    }
    let value: serde_json::Value =
        serde_json::from_str(&response.body).map_err(|_| Error::Format)?;
    let items = value
        .get("results")
        .and_then(|v| v.as_array())
        .ok_or(Error::Format)?;
    let mut seen = HashSet::new();
    let results = items
        .iter()
        .filter_map(|v| {
            let url = public_url(v.get("url")?.as_str()?).ok()?;
            if !domain_allowed(url.as_str(), &args.include_domains) || !seen.insert(url.to_string())
            {
                return None;
            }
            Some(Hit {
                url: url.into(),
                title: trim(
                    &super::html::plain(v.get("title").and_then(|v| v.as_str()).unwrap_or("网页")),
                    300,
                ),
                snippet: trim(
                    &super::html::plain(
                        v.get("content")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default(),
                    ),
                    2000,
                ),
            })
        })
        .take(args.max_results)
        .collect();
    let note = value
        .get("unresponsive_engines")
        .and_then(|v| v.as_array())
        .filter(|a| !a.is_empty())
        .map(|_| "部分搜索引擎未响应，结果可能不完整".into());
    Ok(Page { results, note })
}

pub async fn test(
    config: Config,
    secret: Option<shellmate_core::Secret>,
) -> Result<String, String> {
    let auth = config
        .authorization(secret.as_ref().map(|s| s.expose()))
        .map_err(|e| e.to_string())?;
    let args = Search {
        query: "SearXNG".into(),
        max_results: 1,
        include_domains: vec![],
    };
    let response = request(&config, &args, auth)
        .await
        .map_err(|e| e.to_string())?;
    let page = parse(response, &args).map_err(|e| e.to_string())?;
    Ok(format!(
        "连接成功 · 返回 {} 条结果{}",
        page.results.len(),
        if page.note.is_some() {
            "，部分搜索引擎未响应"
        } else {
            ""
        }
    ))
}
