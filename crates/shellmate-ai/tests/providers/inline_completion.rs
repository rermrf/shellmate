use super::*;

#[tokio::test]
async fn all_protocols_use_bounded_tool_free_context_and_append_only_results() {
    for protocol in ApiProtocol::ALL {
        let mut cfg = config(protocol == ApiProtocol::Anthropic);
        cfg.provider = protocol.provider("https://completion.example/v1".into());
        if protocol == ApiProtocol::Responses {
            cfg.model = "gpt-5.4".into();
        }
        let answer = r#"{"command":"git log --oneline -5"}"#;
        let reply = if protocol == ApiProtocol::Responses {
            responses_tests::wire::reply(vec![responses_tests::wire::message(
                "inline",
                answer,
                "final_answer",
            )])
        } else {
            MockHttpResponse::success_typed(
                sse(protocol == ApiProtocol::Anthropic, answer, false),
                "text/event-stream",
            )
        };
        let http = SequencedHttpClient::new([reply]);
        let client = RigClient::with_http(&cfg, http.clone()).unwrap();
        assert_eq!(
            client
                .inline_completion("git log --", Some("/project"), "ssh")
                .await
                .unwrap()
                .as_deref(),
            Some("oneline -5")
        );
        let requests = http.requests();
        assert_eq!(requests.len(), 1);
        let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert!(
            body.get("tools")
                .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
        );
        let budget = body
            .get("max_tokens")
            .or_else(|| body.get("max_completion_tokens"))
            .or_else(|| body.get("max_output_tokens"))
            .unwrap();
        assert_eq!(budget, 256);
        let text = body.to_string();
        assert!(text.contains("/project"));
        assert!(text.contains("git log --"));
        assert!(!text.contains("propose_command"));
        assert!(!text.contains("secret-context"));
        if protocol == ApiProtocol::Responses {
            assert_eq!(body["store"], false);
            assert!(body.get("previous_response_id").is_none());
            assert_eq!(body["reasoning"]["effort"], "none");
        }
    }
}
#[tokio::test]
async fn secrets_are_not_requested_and_malformed_or_rewritten_commands_are_not_shown() {
    let http = SequencedHttpClient::new([]);
    let client = RigClient::with_http(&config(false), http.clone()).unwrap();
    assert!(
        client
            .inline_completion("curl --token hidden", None, "local")
            .await
            .unwrap()
            .is_none()
    );
    assert!(http.requests().is_empty());
    for answer in [
        "```sh\ngit log\n```",
        r#"{"command":"git status"}"#,
        r#"{"command":"git log --oneline\n"}"#,
        r#"{"command":"git log --oneline; touch x"}"#,
        r#"{"command":null}"#,
    ] {
        let http = SequencedHttpClient::new([MockHttpResponse::success_typed(
            openai(answer, false),
            "text/event-stream",
        )]);
        let client = RigClient::with_http(&config(false), http).unwrap();
        assert!(
            client
                .inline_completion("git log --", None, "local")
                .await
                .ok()
                .flatten()
                .is_none()
        );
    }
}
#[tokio::test(start_paused = true)]
async fn silent_inline_provider_times_out_without_retry() {
    let client = RigClient::with_http(&config(false), SilentStreamingClient).unwrap();
    assert_eq!(
        client.inline_completion("git log --", None, "local").await,
        Err(AiError::Timeout)
    );
}

#[tokio::test]
async fn tool_calls_and_truncated_responses_cannot_become_inline_text() {
    for a in [false, true] {
        let http = SequencedHttpClient::new([MockHttpResponse::success_typed(
            sse(a, r#"{"command":"git log --oneline"}"#, true),
            "text/event-stream",
        )]);
        let client = RigClient::with_http(&config(a), http).unwrap();
        assert!(
            client
                .inline_completion("git log --", None, "local")
                .await
                .is_err()
        );
    }
    let mut cfg = config(false);
    cfg.provider = ApiProtocol::Responses.provider("https://fixture.example/v1".into());
    let reply = responses_tests::wire::sse(
        vec![responses_tests::wire::message(
            "inline",
            r#"{"command":"git log --oneline"}"#,
            "final_answer",
        )],
        "incomplete",
    );
    let client = RigClient::with_http(
        &cfg,
        SequencedHttpClient::new([MockHttpResponse::success_typed(reply, "text/event-stream")]),
    )
    .unwrap();
    assert!(
        client
            .inline_completion("git log --", None, "local")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn powershell_completion_preserves_windows_paths_and_dialect() {
    let cfg = config(false);
    let http = SequencedHttpClient::new([MockHttpResponse::success_typed(
        sse(false, r#"{"command":"Get-Item C:\\Windows"}"#, false), "text/event-stream",
    )]);
    let client = RigClient::with_http(&cfg, http.clone()).unwrap();
    assert_eq!(client.inline_completion(r"Get-Item C:\", Some(r"C:\Users\demo"), "powershell").await.unwrap().as_deref(), Some("Windows"));
    let requests = http.requests();
    let text = String::from_utf8_lossy(&requests[0].body);
    assert!(text.contains("PowerShell syntax"));
    assert!(!text.contains("POSIX shell command"));
}
