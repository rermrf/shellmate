use super::*;
use searxng::{Auth, Config, Error};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

fn config() -> Config {
    Config {
        base_url: "http://127.0.0.1:8080/".into(),
        ..Default::default()
    }
}
fn select(s: &Service, c: &Config) {
    c.save(&s.db).unwrap();
    s.db.borrow_mut()
        .set_setting(searxng::PROVIDER, "searxng")
        .unwrap();
}
fn args() -> Search {
    Search {
        query: "搜索 & Rust".into(),
        max_results: 5,
        include_domains: vec![],
    }
}
#[test]
fn searxng_endpoint_preserves_prefix_and_rejects_embedded_credentials() {
    for (base, endpoint) in [
        ("http://localhost:8080", "http://localhost:8080/search"),
        ("http://10.0.0.1/tools/", "http://10.0.0.1/tools/search"),
        ("http://[::1]:8080/search/", "http://[::1]:8080/search"),
        (
            "https://example.com/a%20b/search",
            "https://example.com/a%20b/search",
        ),
    ] {
        let c = Config {
            base_url: base.into(),
            ..config()
        };
        assert_eq!(c.endpoint().unwrap().as_str(), endpoint);
    }
    for base in [
        "",
        "example.com",
        "file:///tmp/test",
        "ftp://example.com",
        "https://u:p@example.com",
        "https://example.com?q=x",
        "https://example.com/#x",
    ] {
        assert_eq!(
            Config {
                base_url: base.into(),
                ..config()
            }
            .endpoint()
            .unwrap_err(),
            Error::Address
        );
    }
}
#[test]
fn searxng_credentials_are_scoped_to_endpoint_auth_and_basic_user() {
    let mut c = config();
    assert!(c.account().unwrap().is_none());
    assert!(c.authorization(Some("unused")).unwrap().is_none());
    c.auth = Auth::Bearer;
    let bearer = c.account().unwrap();
    assert!(!bearer.as_ref().unwrap().contains("127.0.0.1"));
    c.username = "stale-basic-user".into();
    assert_eq!(c.account().unwrap(), bearer);
    c.base_url = "http://127.0.0.1:8080/search/".into();
    assert_eq!(c.account().unwrap(), bearer);
    c.base_url = "http://127.0.0.1:9090".into();
    assert_ne!(c.account().unwrap(), bearer);
    c.auth = Auth::Basic;
    let basic = c.account().unwrap();
    c.username = "other".into();
    assert_ne!(c.account().unwrap(), basic);
    for username in ["", "a:b", "a\nb"] {
        c.username = username.into();
        assert_eq!(c.account().unwrap_err(), Error::Username);
    }
    c.auth = Auth::Bearer;
    assert_eq!(c.authorization(None).unwrap_err(), Error::Credential);
    assert_eq!(
        c.authorization(Some("token\nheader")).unwrap_err(),
        Error::Credential
    );
}
#[test]
fn searxng_parse_cleans_html_filters_deduplicates_and_reports_partial_results() {
    let body = r#"{"results":[
        {"url":"http://localhost/private","title":"private"},
        {"url":"https://nginx.org.evil.com/","title":"wrong domain"},
        {"url":"https://nginx.org/docs#one","title":"<b>Nginx</b> &amp; docs","content":"<p>你好<b>世界</b></p><p>next<script>secret</script></p>"},
        {"url":"https://nginx.org/docs#two","title":"duplicate"},
        {"url":"https://docs.nginx.org/","content":"second"}
    ], "unresponsive_engines":[["example","timeout"]]}"#;
    let mut a = args();
    a.include_domains = vec!["nginx.org".into()];
    let page = searxng::parse(response(200, body, "application/json").unwrap(), &a).unwrap();
    assert_eq!(page.results.len(), 2);
    assert_eq!(page.results[0].title, "Nginx & docs");
    assert_eq!(page.results[0].snippet, "你好世界 next");
    assert!(page.note.unwrap().contains("未响应"));
    a.max_results = 1;
    assert_eq!(
        searxng::parse(response(200, body, "application/json").unwrap(), &a)
            .unwrap()
            .results
            .len(),
        1
    );
    for body in ["<html>login</html>", "{}", r#"{"results":null}"#] {
        assert!(matches!(
            searxng::parse(response(200, body, "text/html").unwrap(), &a),
            Err(Error::Format)
        ));
    }
}
#[tokio::test]
async fn searxng_no_auth_needs_no_tavily_key_and_caches_empty_results() {
    let (s, m) = fixture(vec![response(200, r#"{"results":[]}"#, "application/json")]);
    s.credentials
        .delete(&SecretKey::Account(KEY.into()))
        .unwrap();
    select(&s, &config());
    assert!(!Config::load(&s.db).unwrap().fallback);
    assert!(
        matches!(s.execute(search()).await.unwrap(), ResultData::Search {provider, results, cached:false,..} if provider=="SearXNG" && results.is_empty())
    );
    assert!(matches!(
        s.execute(search()).await.unwrap(),
        ResultData::Search { cached: true, .. }
    ));
    let requests = m.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(!requests[0].2);
    assert_eq!(requests[0].0, "http://127.0.0.1:8080/search");
}
#[tokio::test]
async fn searxng_fallback_only_for_transient_errors_and_never_for_auth_or_html() {
    for status in [200, 302, 401, 403, 404, 405, 422, 429, 500, 503] {
        for fallback in [false, true] {
            let should_fallback = fallback && matches!(status, 429 | 500..=599);
            let (s, m) = fixture(vec![
                response(status, "<html>login</html>", "text/html"),
                response(
                    200,
                    r#"<a class="result-link" href="https://nginx.org/">Docs</a>"#,
                    "text/html",
                ),
            ]);
            select(
                &s,
                &Config {
                    fallback,
                    ..config()
                },
            );
            let result = s.execute(search()).await;
            assert_eq!(
                result.is_ok(),
                should_fallback,
                "HTTP {status}, fallback {fallback}"
            );
            assert_eq!(
                m.requests.lock().unwrap().len(),
                if should_fallback { 2 } else { 1 }
            );
            if let Ok(ResultData::Search { provider, note, .. }) = result {
                assert_eq!(provider, "DuckDuckGo");
                assert!(note.unwrap().contains("SearXNG"));
            }
        }
    }
    for error in [
        Error::Network,
        Error::Timeout,
        Error::Http(429),
        Error::Http(503),
    ] {
        assert!(error.fallback());
    }
    for error in [
        Error::Format,
        Error::TooLarge,
        Error::Credential,
        Error::Forbidden,
        Error::Redirect,
    ] {
        assert!(!error.fallback());
    }
    let (s, m) = fixture(vec![
        Err("network".into()),
        response(
            200,
            r#"<a class="result-link" href="https://nginx.org/">Docs</a>"#,
            "text/html",
        ),
    ]);
    select(
        &s,
        &Config {
            fallback: true,
            auth: Auth::Bearer,
            ..config()
        },
    );
    let c = Config::load(&s.db).unwrap();
    s.credentials
        .set(
            &SecretKey::Account(c.account().unwrap().unwrap()),
            &shellmate_core::Secret::new("instance-token"),
        )
        .unwrap();
    assert!(s.execute(search()).await.is_ok());
    let calls = m.requests.lock().unwrap();
    assert!(calls[0].2);
    assert!(!calls[1].2 && calls[1].1.is_none());
}
#[tokio::test]
async fn searxng_cache_and_credentials_do_not_cross_instances_or_provider() {
    let replies = (0..7)
        .map(|_| response(200, r#"{"results":[]}"#, "application/json"))
        .collect();
    let (s, m) = fixture(replies);
    s.execute(search()).await.unwrap(); // Legacy default remains Tavily.
    let mut c = Config {
        auth: Auth::Bearer,
        ..config()
    };
    let key = SecretKey::Account(c.account().unwrap().unwrap());
    s.credentials
        .set(&key, &shellmate_core::Secret::new("first"))
        .unwrap();
    select(&s, &c);
    s.execute(search()).await.unwrap();
    assert!(matches!(
        s.execute(search()).await.unwrap(),
        ResultData::Search { cached: true, .. }
    ));
    s.credentials
        .set(&key, &shellmate_core::Secret::new("replacement"))
        .unwrap();
    assert!(matches!(
        s.execute(search()).await.unwrap(),
        ResultData::Search { cached: false, .. }
    ));
    s.credentials.delete(&key).unwrap();
    assert!(s.execute(search()).await.unwrap_err().contains("凭据"));
    assert_eq!(m.requests.lock().unwrap().len(), 3);
    s.credentials
        .set(&key, &shellmate_core::Secret::new("replacement"))
        .unwrap();
    c.base_url = "http://localhost:9090".into();
    select(&s, &c);
    assert!(s.execute(search()).await.unwrap_err().contains("凭据"));
    assert_eq!(m.requests.lock().unwrap().len(), 3);
    c.auth = Auth::None;
    select(&s, &c);
    assert!(matches!(
        s.execute(search()).await.unwrap(),
        ResultData::Search { cached: false, .. }
    ));
    c.fallback = true;
    select(&s, &c);
    assert!(matches!(
        s.execute(search()).await.unwrap(),
        ResultData::Search { cached: false, .. }
    ));
    assert_eq!(m.requests.lock().unwrap().len(), 5);
    // Local-instance permission never broadens web_fetch.
    assert!(
        s.execute(Request::Fetch(Fetch {
            url: c.base_url,
            offset: 0,
            max_chars: 1000
        }))
        .await
        .is_err()
    );
    assert_eq!(m.requests.lock().unwrap().len(), 5);
}
#[tokio::test]
async fn searxng_invalid_config_and_disabled_tools_do_not_call_network() {
    let (s, m) = fixture(vec![]);
    s.db.borrow_mut()
        .set_setting(searxng::PROVIDER, "unknown")
        .unwrap();
    assert!(s.execute(search()).await.unwrap_err().contains("配置"));
    s.db.borrow_mut()
        .set_setting(searxng::PROVIDER, "searxng")
        .unwrap();
    s.db.borrow_mut()
        .set_setting(searxng::CONFIG, "broken")
        .unwrap();
    assert!(s.execute(search()).await.unwrap_err().contains("损坏"));
    select(&s, &config());
    s.db.borrow_mut().set_setting(ENABLED, "0").unwrap();
    assert!(s.execute(search()).await.unwrap_err().contains("关闭"));
    assert!(m.requests.lock().unwrap().is_empty());
}
async fn server(reply: String) -> (String, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).await.unwrap();
            request.push(byte[0]);
            assert!(request.len() < 16_384);
        }
        let headers = String::from_utf8(request).unwrap();
        let length = headers
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length: ")
                    .map(|v| v.parse::<usize>().unwrap())
            })
            .unwrap();
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await.unwrap();
        let _ = stream.write_all(reply.as_bytes()).await;
        format!("{headers}{}", String::from_utf8(body).unwrap())
    });
    (base, task)
}
fn reply(status: u16, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} Reply\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}
#[tokio::test]
async fn searxng_wire_uses_post_form_and_independent_sensitive_auth() {
    for (auth, expected) in [
        (Auth::None, None),
        (Auth::Bearer, Some("Bearer token")),
        (Auth::Basic, Some("Basic dXNlcjp0b2tlbg==")),
    ] {
        let (base, task) = server(reply(200, r#"{"results":[]}"#)).await;
        let c = Config {
            base_url: format!("{base}/prefix"),
            auth,
            username: "user".into(),
            fallback: false,
            ..Default::default()
        };
        let mut a = args();
        a.include_domains = vec!["example.com".into()];
        let header = c.authorization(Some("token")).unwrap();
        if let Some(header) = &header {
            assert!(header.is_sensitive());
        }
        let result = searxng::request(&c, &a, header).await.unwrap();
        searxng::parse(result, &a).unwrap();
        let request = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert!(request.starts_with("POST /prefix/search HTTP/1.1\r\n"));
        let (headers, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("content-type: application/x-www-form-urlencoded"));
        assert!(!headers.contains("搜索"));
        if let Some(value) = expected {
            assert!(headers.contains(&format!("authorization: {value}")));
        } else {
            assert!(!headers.contains("authorization:"));
        }
        let u = reqwest::Url::parse(&format!("http://localhost/?{body}")).unwrap();
        let params: std::collections::HashMap<_, _> = u.query_pairs().collect();
        assert_eq!(params.get("format").unwrap(), "json");
        assert_eq!(params.get("q").unwrap(), "搜索 & Rust (site:example.com)");
    }
}
#[tokio::test]
async fn searxng_wire_rejects_redirects_http_errors_and_oversized_bodies() {
    let cases = [
        ("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/private\r\nContent-Length: 0\r\n\r\n".into(), Error::Redirect),
        (reply(401, "sensitive response body"), Error::Unauthorized),
        (reply(403, "sensitive response body"), Error::Forbidden),
        (reply(404, "missing"), Error::NotFound),
        (reply(429, "limited"), Error::Http(429)),
        (format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", MAX_BYTES+1), Error::TooLarge),
        (format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{}", "x".repeat(MAX_BYTES+1)), Error::TooLarge),
    ];
    for (reply, expected) in cases {
        let (base, task) = server(reply).await;
        let c = Config {
            base_url: base,
            ..config()
        };
        let error = searxng::request(&c, &args(), None).await.err().unwrap();
        assert_eq!(error, expected);
        assert!(!error.to_string().contains("sensitive"));
        task.await.unwrap();
    }
}
#[tokio::test]
async fn searxng_connection_test_checks_json_without_fallback_or_persistence() {
    for (body, expected) in [(r#"{"results":[]}"#, true), ("<html>login</html>", false)] {
        let (base, task) = server(reply(200, body)).await;
        let c = Config {
            base_url: base,
            fallback: true,
            ..config()
        };
        let result = searxng::test(c, None).await;
        assert_eq!(result.is_ok(), expected);
        let request = task.await.unwrap();
        let (_, body) = request.split_once("\r\n\r\n").unwrap();
        let url = reqwest::Url::parse(&format!("http://localhost/?{body}")).unwrap();
        let params: std::collections::HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(params["q"], "SearXNG");
        assert_eq!(params["format"], "json");
        assert_eq!(params["categories"], "general");
    }
}

#[tokio::test]
async fn searxng_parent_and_child_share_provider_and_cache() {
    let (s, m) = fixture(vec![response(200, r#"{"results":[]}"#, "application/json")]);
    select(&s, &config());
    s.credentials
        .delete(&SecretKey::Account(KEY.into()))
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let parent = crate::ai::tasks::Tasks::new(root.path().into(), "search".into());
    parent.test_web(Arc::new(s));
    let child = parent.child_tasks();
    for tasks in [&parent, &child] {
        let result = tasks
            .local_tool(
                shellmate_ai::agent::LocalTool::Web(search()),
                Default::default(),
            )
            .await;
        assert!(!result.is_error, "{}", result.inline);
        assert!(result.inline.contains("SearXNG"));
    }
    assert_eq!(m.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn searxng_stop_reply_cancels_instance_request_and_releases_slot() {
    struct Hanging(Arc<AtomicUsize>);
    struct Active(Arc<AtomicUsize>);
    impl Drop for Active {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    impl Transport for Hanging {
        fn instance<'a>(
            &'a self,
            _: &'a Config,
            _: &'a Search,
            _: Option<reqwest::header::HeaderValue>,
        ) -> BoxFuture<'a, Result<Response, Error>> {
            Box::pin(async move {
                self.0.fetch_add(1, Ordering::SeqCst);
                let _active = Active(self.0.clone());
                std::future::pending().await
            })
        }
        fn request<'a>(
            &'a self,
            _: &'a str,
            _: Option<Vec<u8>>,
            _: Option<&'a str>,
        ) -> BoxFuture<'a, Result<Response, String>> {
            panic!("SearXNG cancellation must not call other services")
        }
    }
    let (mut s, _) = fixture(vec![]);
    select(
        &s,
        &Config {
            fallback: true,
            ..config()
        },
    );
    let active = Arc::new(AtomicUsize::new(0));
    s.transport = Arc::new(Hanging(active.clone()));
    let service = Arc::new(s);
    let root = tempfile::tempdir().unwrap();
    let tasks = crate::ai::tasks::Tasks::new(root.path().into(), "c".into());
    tasks.test_web(service.clone());
    let mut tool = Box::pin(tasks.local_tool(
        shellmate_ai::agent::LocalTool::Web(search()),
        Default::default(),
    ));
    tokio::select! {_=&mut tool=>panic!("pending"),_=tokio::task::yield_now()=>{}}
    assert_eq!(active.load(Ordering::SeqCst), 1);
    tasks
        .control()
        .request(shellmate_ai::interaction::Intent::StopReply);
    let result = tokio::time::timeout(Duration::from_secs(1), tool)
        .await
        .unwrap();
    assert!(result.is_error && result.inline.contains("已取消"));
    assert_eq!(active.load(Ordering::SeqCst), 0);
    assert_eq!(service.slots.available_permits(), 3);
}

#[test]
fn advanced_defaults_validate_and_keep_existing_credentials() {
    let legacy: Config = serde_json::from_str(
        r#"{"base_url":"https://search.example.com","auth":"bearer","fallback":true}"#,
    )
    .unwrap();
    assert_eq!(legacy.timeout_secs, 25);
    assert_eq!(legacy.language, "all");
    assert_eq!(legacy.categories, "general");
    let account = legacy.account().unwrap();
    let mut advanced = legacy.clone();
    advanced.language = "zh-CN".into();
    advanced.safesearch = 2;
    advanced.categories = "general, news,it".into();
    advanced.timeout_secs = 90;
    assert_eq!(
        advanced.account().unwrap(),
        account,
        "query preferences preserve stored credentials"
    );
    for timeout in [0, 121] {
        advanced.timeout_secs = timeout;
        assert_eq!(advanced.validate(), Err(Error::TimeoutRange));
    }
    advanced.timeout_secs = 25;
    advanced.language = "bad\ncode".into();
    assert_eq!(advanced.validate(), Err(Error::Language));
    advanced.language = "all".into();
    advanced.categories = "general,,news".into();
    assert_eq!(advanced.validate(), Err(Error::Categories));
    advanced.categories = "general".into();
    advanced.safesearch = 3;
    assert_eq!(advanced.validate(), Err(Error::SafeSearch));
}

#[tokio::test]
async fn custom_header_and_query_options_reach_the_instance_and_secrets_stay_out_of_config() {
    let (base, wire) = server(reply(200, r#"{"results":[]}"#)).await;
    let mut config = Config {
        base_url: format!("{base}/searxng"),
        auth: Auth::Header,
        header_name: "X-API-Key".into(),
        language: "zh-CN".into(),
        categories: "general, news".into(),
        safesearch: 2,
        timeout_secs: 45,
        ..Default::default()
    };
    let auth = config.authorization(Some("fixture-header-secret")).unwrap();
    assert!(auth.as_ref().unwrap().is_sensitive());
    searxng::request(&config, &args(), auth).await.unwrap();
    let request = wire.await.unwrap();
    let (headers, body) = request.split_once("\r\n\r\n").unwrap();
    assert!(headers.contains("x-api-key: fixture-header-secret"));
    assert!(!headers.contains("authorization:"));
    let url = reqwest::Url::parse(&format!("http://localhost/?{body}")).unwrap();
    let fields: std::collections::HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(fields["language"], "zh-CN");
    assert_eq!(fields["safesearch"], "2");
    assert_eq!(fields["categories"], "general,news");
    let account = config.account().unwrap();
    config.header_name = "x-api-key".into();
    assert_eq!(config.account().unwrap(), account);
    config.header_name = "X-Other-Key".into();
    assert_ne!(config.account().unwrap(), account);
    assert!(
        !serde_json::to_string(&config)
            .unwrap()
            .contains("fixture-header-secret")
    );
    for forbidden in ["Host", "Content-Length", "Cookie", "bad\nname"] {
        config.header_name = forbidden.into();
        assert_eq!(config.validate(), Err(Error::Header));
    }
}

#[tokio::test]
async fn advanced_query_changes_invalidate_search_cache() {
    let (service, mock) = fixture(
        (0..3)
            .map(|_| response(200, r#"{"results":[]}"#, "application/json"))
            .collect(),
    );
    let mut c = config();
    select(&service, &c);
    service.execute(search()).await.unwrap();
    c.language = "zh-CN".into();
    select(&service, &c);
    service.execute(search()).await.unwrap();
    c.safesearch = 2;
    select(&service, &c);
    service.execute(search()).await.unwrap();
    service.execute(search()).await.unwrap();
    assert_eq!(mock.requests.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn duckduckgo_can_be_primary_without_any_search_credentials() {
    let (service, mock) = fixture(vec![response(
        200,
        r#"<a class="result-link" href="https://nginx.org/">Docs</a>"#,
        "text/html",
    )]);
    service
        .credentials
        .delete(&SecretKey::Account(KEY.into()))
        .unwrap();
    service
        .db
        .borrow_mut()
        .set_setting(searxng::PROVIDER, "duckduckgo")
        .unwrap();
    let result = service.execute(search()).await.unwrap();
    assert!(
        matches!(result, ResultData::Search { provider, results, note: None, .. } if provider == "DuckDuckGo" && results.len() == 1)
    );
    let calls = mock.requests.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].0.contains("duckduckgo"));
    assert!(!calls[0].2);
}

#[tokio::test]
async fn configured_instance_timeout_bounds_a_stalled_response() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let peer = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.unwrap();
        std::future::pending::<()>().await;
    });
    let config = Config {
        base_url: base,
        timeout_secs: 1,
        ..Default::default()
    };
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        searxng::request(&config, &args(), None),
    )
    .await
    .unwrap();
    peer.abort();
    assert!(matches!(result, Err(Error::Timeout)));
}
