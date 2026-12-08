use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

async fn server(replies: Vec<String>) -> (String, tokio::task::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let mut requests = Vec::new();
        for reply in replies {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).await.unwrap();
                request.push(byte[0]);
                assert!(request.len() < 16_384);
            }
            requests.push(String::from_utf8(request).unwrap());
            // A bounded reader can intentionally close before consuming the body.
            let _ = stream.write_all(reply.as_bytes()).await;
        }
        requests
    });
    (base, task)
}
fn reply(status: u16, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} Reply\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}
async fn fetch_local(protocol: ApiProtocol, base: &str, key: &str) -> Result<Vec<Model>, Error> {
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    fetch_with(
        &client,
        protocol,
        endpoint(&protocol.provider(base.into()))?,
        &ApiKey::new(key),
    )
    .await
}

#[test]
fn urls_preserve_proxy_prefixes_and_use_protocol_routes() {
    for (protocol, base, path) in [
        (
            ApiProtocol::ChatCompletions,
            "https://api.example",
            "/models",
        ),
        (
            ApiProtocol::ChatCompletions,
            "https://api.example/v1/",
            "/v1/models",
        ),
        (
            ApiProtocol::ChatCompletions,
            "https://api.example/compatible-mode/v1",
            "/compatible-mode/v1/models",
        ),
        (
            ApiProtocol::ChatCompletions,
            "http://127.0.0.1:1234/v1",
            "/v1/models",
        ),
        (
            ApiProtocol::ChatCompletions,
            "https://api.example/custom",
            "/custom/models",
        ),
        (
            ApiProtocol::Responses,
            "https://api.example/v1/responses",
            "/v1/models",
        ),
        (
            ApiProtocol::Responses,
            "https://api.example/gateway/openai/v1/",
            "/gateway/openai/v1/models",
        ),
        (ApiProtocol::Anthropic, "https://api.example", "/v1/models"),
        (
            ApiProtocol::Anthropic,
            "https://api.example/v1",
            "/v1/models",
        ),
        (
            ApiProtocol::Anthropic,
            "https://api.example/proxy",
            "/proxy/v1/models",
        ),
        (
            ApiProtocol::Anthropic,
            "https://api.example/proxy/v1/messages",
            "/proxy/v1/models",
        ),
        (ApiProtocol::Responses, "https://api.example", "/v1/models"),
    ] {
        let url = endpoint(&protocol.provider(base.into())).unwrap();
        assert_eq!(url.path(), path, "{base}");
        assert!(url.query().is_none());
    }
    for invalid in [
        "",
        "file:///tmp/models",
        "https://user:secret@api.example",
        "https://api.example/v1?key=secret",
        "https://api.example/#secret",
    ] {
        assert_eq!(
            endpoint(&ApiProtocol::ChatCompletions.provider(invalid.into())),
            Err(Error::InvalidBaseUrl)
        );
    }
    assert_eq!(
        endpoint(
            &ApiProtocol::Responses.provider("https://api.example/v1/chat/completions".into())
        ),
        Err(Error::InvalidBaseUrl)
    );
    assert_eq!(
        endpoint(&ApiProtocol::ChatCompletions.provider("https://api.example/v1/messages".into())),
        Err(Error::InvalidBaseUrl)
    );
}

#[tokio::test]
async fn both_openai_protocols_get_sort_and_deduplicate_without_model_or_context() {
    for protocol in [ApiProtocol::ChatCompletions, ApiProtocol::Responses] {
        let (base, requests) = server(vec![reply(
            200,
            r#"{"data":[{"id":"z"},{"id":"a"},{"id":"a"}]}"#,
        )])
        .await;
        let models = fetch_local(protocol, &base, "fixture-key").await.unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a", "z"]
        );
        let requests = requests.await.unwrap();
        let path = if protocol == ApiProtocol::Responses {
            "/v1/models"
        } else {
            "/models"
        };
        assert!(requests[0].starts_with(&format!("GET {path} HTTP/1.1\r\n")));
        assert!(requests[0].contains("authorization: Bearer fixture-key\r\n"));
        assert!(!requests[0].contains("x-api-key"));
        assert!(!requests[0].contains("content-length:"));
        assert!(!requests[0].contains("messages"));
    }
}
#[tokio::test]
async fn anthropic_uses_its_headers_and_follows_pagination() {
    let (base, requests) = server(vec![
        reply(200, r#"{"data":[{"id":"claude-b","display_name":"Claude B"}],"has_more":true,"last_id":"cursor /?&"}"#),
        reply(200, r#"{"data":[{"id":"claude-a"}],"has_more":false}"#),
    ]).await;
    let models = fetch_local(ApiProtocol::Anthropic, &base, "fixture-key")
        .await
        .unwrap();
    assert_eq!(models[1].name.as_deref(), Some("Claude B"));
    assert_eq!(models[0].id, "claude-a");
    let requests = requests.await.unwrap();
    for request in &requests {
        assert!(request.contains("x-api-key: fixture-key\r\n"));
        assert!(request.contains("anthropic-version: 2023-06-01\r\n"));
        assert!(!request.contains("authorization:"));
    }
    assert!(
        requests[1].starts_with("GET /v1/models?limit=1000&after_id=cursor+%2F%3F%26 HTTP/1.1")
    );
}
#[tokio::test]
async fn no_key_is_supported_for_local_services() {
    let (base, requests) = server(vec![reply(200, r#"{"data":[]}"#)]).await;
    assert!(
        fetch_local(ApiProtocol::ChatCompletions, &base, "")
            .await
            .unwrap()
            .is_empty()
    );
    let request = &requests.await.unwrap()[0];
    assert!(!request.contains("authorization"));
    assert!(!request.contains("x-api-key"));
}
#[tokio::test]
async fn status_errors_never_surface_provider_bodies_or_secrets() {
    for (status, expected) in [
        (401, Error::Authentication),
        (403, Error::Forbidden),
        (404, Error::Unsupported),
        (405, Error::Unsupported),
        (429, Error::RateLimited),
        (503, Error::Unavailable),
        (400, Error::InvalidResponse),
    ] {
        let (base, requests) = server(vec![reply(
            status,
            "fixture-key PRIVATE PROVIDER DIAGNOSTICS",
        )])
        .await;
        let e = fetch_local(ApiProtocol::ChatCompletions, &base, "fixture-key")
            .await
            .unwrap_err();
        assert_eq!(e, expected);
        assert!(!format!("{e:?} {e}").contains("fixture-key"));
        requests.await.unwrap();
    }
}
#[tokio::test]
async fn redirects_are_not_followed() {
    let (base, requests) = server(vec![
        "HTTP/1.1 302 Redirect\r\nLocation: http://127.0.0.1:1/secret\r\nContent-Length: 0\r\n\r\n"
            .into(),
    ])
    .await;
    assert_eq!(
        fetch_local(ApiProtocol::ChatCompletions, &base, "fixture-key").await,
        Err(Error::Redirect)
    );
    assert_eq!(requests.await.unwrap().len(), 1);
}
#[tokio::test]
async fn malformed_payloads_and_non_model_pages_are_rejected() {
    for body in [
        "<html>login</html>",
        "{}",
        r#"{"data":{}}"#,
        r#"{"data":[{"name":"missing-id"}]}"#,
        r#"{"data":[{"id":""}]}"#,
        r#"{"data":[{"id":"bad\nid"}]}"#,
    ] {
        let (base, requests) = server(vec![reply(200, body)]).await;
        assert_eq!(
            fetch_local(ApiProtocol::ChatCompletions, &base, "").await,
            Err(Error::InvalidResponse)
        );
        requests.await.unwrap();
    }
}
#[tokio::test]
async fn response_size_is_bounded_with_and_without_content_length() {
    for response in [
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            MAX_BYTES + 1
        ),
        format!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{}",
            " ".repeat(MAX_BYTES + 1)
        ),
    ] {
        let (base, requests) = server(vec![response]).await;
        assert_eq!(
            fetch_local(ApiProtocol::ChatCompletions, &base, "").await,
            Err(Error::TooLarge)
        );
        requests.await.unwrap();
    }
}
#[tokio::test]
async fn pagination_requires_progress_and_a_cursor() {
    let body = r#"{"data":[{"id":"a"}],"has_more":true,"last_id":"a"}"#;
    let (base, requests) = server(vec![reply(200, body), reply(200, body)]).await;
    assert_eq!(
        fetch_local(ApiProtocol::Anthropic, &base, "").await,
        Err(Error::TooLarge)
    );
    requests.await.unwrap();
    let (base, requests) =
        server(vec![reply(200, r#"{"data":[{"id":"a"}],"has_more":true}"#)]).await;
    assert_eq!(
        fetch_local(ApiProtocol::Anthropic, &base, "").await,
        Err(Error::InvalidResponse)
    );
    requests.await.unwrap();
}
#[tokio::test]
async fn stalled_body_times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!(
        "http://{}/v1/models",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).await.unwrap();
            request.push(byte[0]);
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\n{")
            .await
            .unwrap();
        std::future::pending::<()>().await;
        drop(stream);
    });
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(100))
        .build()
        .unwrap();
    assert_eq!(
        fetch_with(&client, ApiProtocol::ChatCompletions, url, &ApiKey::new("")).await,
        Err(Error::Timeout)
    );
    server.abort();
}
