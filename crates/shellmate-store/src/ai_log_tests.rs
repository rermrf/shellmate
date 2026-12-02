use super::*;
use shellmate_ai::{Entry, StepStatus, Target, policy::Class};

fn legacy_items() -> Vec<AnswerItem> {
    vec![
        AnswerItem::Text("before step".into()),
        AnswerItem::Command(CommandCard {
            command: "ls".into(),
            explanation: "list".into(),
            risk: shellmate_ai::Risk::Low,
        }),
        AnswerItem::Step {
            command: "pwd".into(),
            target: Target::Terminal,
            purpose: "directory".into(),
            class: Class::ReadOnly,
            status: StepStatus::Completed,
            exit_code: Some(0),
            duration_ms: 123,
            automatic: true,
            output: "标准输出：\n/srv\n标准错误：\n".into(),
        },
        AnswerItem::Step {
            command: "rm important".into(),
            target: Target::Background,
            purpose: "remove".into(),
            class: Class::Other,
            status: StepStatus::Denied {
                reason: Some("keep".into()),
            },
            exit_code: None,
            duration_ms: 0,
            automatic: false,
            output: String::new(),
        },
        AnswerItem::Text("after steps".into()),
    ]
}
fn v9(conn: &mut rusqlite::Connection, items: &str) {
    crate::hosts::migrate_for_tests(conn, 9);
    conn.execute("INSERT INTO ai_conversations VALUES('legacy',NULL,'host','question','anthropic','model',1,2)",[]).unwrap();
    conn.execute("INSERT INTO ai_messages VALUES('u','legacy','user','question','{\"label\":\"host\",\"protocol\":\"SSH\",\"text\":\"snapshot\"}','[]',1,0,8,'[]')",[]).unwrap();
    conn.execute("INSERT INTO ai_messages VALUES('a','legacy','assistant','untouched','legacy-context','[]',2,1,9,?1)",[items]).unwrap();
}
#[test]
fn migration_v9_v10_keeps_display_ids_timestamps_and_old_rows_unchanged() {
    let items = legacy_items();
    let json = serde_json::to_string(&items).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut conn = rusqlite::Connection::open(&path).unwrap();
    v9(&mut conn, &json);
    drop(conn);
    let mut db = HostStore::open(&path).unwrap();
    assert_eq!(db.schema_version().unwrap(), 12);
    let loaded = db.ai_conversation("legacy").unwrap().unwrap();
    assert_eq!(loaded.conversation.turns()[0].user.question, "question");
    assert_eq!(loaded.conversation.turns()[0].user.context.text, "snapshot");
    assert_eq!(
        loaded.conversation.turns()[0]
            .answer
            .as_ref()
            .unwrap()
            .items,
        items
    );
    let steps = loaded
        .conversation
        .entries()
        .iter()
        .filter_map(|e| {
            if let Entry::Step(s) = e {
                Some(s)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(steps[0].call.id, "legacy_1_2");
    assert_eq!(steps[1].call.id, "legacy_1_3");
    for step in steps {
        assert!(step.result.cleared);
        assert!(
            step.call
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        );
        assert!(step.result.output_id.is_none());
        assert_eq!(step.result.inline, step.display.as_ref().unwrap().output);
    }
    let timestamps = db
        .conn
        .prepare("SELECT created_at FROM ai_log ORDER BY position")
        .unwrap()
        .query_map([], |r| r.get::<_, i64>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(timestamps, vec![1, 2, 2, 2, 2, 2]);
    db.save_ai_conversation(&loaded).unwrap();
    assert!(db.ai_conversation("legacy").unwrap().unwrap().conversation == loaded.conversation);
    let old:(String,String,String,String,i64)=db.conn.query_row("SELECT content,context,commands_json,items_json,redactions FROM ai_messages WHERE id='a'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
    assert_eq!(
        old,
        (
            "untouched".into(),
            "legacy-context".into(),
            "[]".into(),
            json,
            9
        )
    );
    let count: i64 = db
        .conn
        .query_row("SELECT count(*) FROM ai_messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 2);
}
#[test]
fn corrupt_v9_conversion_rolls_back_the_whole_v10_transaction() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut conn = rusqlite::Connection::open(&path).unwrap();
    v9(&mut conn, "not json");
    drop(conn);
    assert!(HostStore::open(&path).is_err());
    let conn = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        conn.pragma_query_value::<i64, _>(None, "user_version", |r| r.get(0))
            .unwrap(),
        9
    );
    assert_eq!(
        conn.query_row::<i64, _, _>(
            "SELECT count(*) FROM sqlite_master WHERE name='ai_log'",
            [],
            |r| r.get(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        conn.query_row::<String, _, _>(
            "SELECT items_json FROM ai_messages WHERE id='a'",
            [],
            |r| r.get(0)
        )
        .unwrap(),
        "not json"
    );
}

fn signed_response(tool: bool) -> rig_core::test_utils::MockHttpResponse {
    use serde_json::json;
    let mut events = vec![
        json!({"type":"message_start","message":{"id":"msg","type":"message","role":"assistant","model":"claude-sonnet-4-6","content":[],"stop_reason":null,"usage":{"input_tokens":12,"output_tokens":0}}}),
    ];
    if tool {
        events.extend([
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"MEMORY-ONLY-THINKING"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"SIGNED-BYTES-ONLY"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"call_1","name":"run_command","input":{}}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"command\":\"pwd\"}"}}),
            json!({"type":"content_block_stop","index":1}),
        ]);
    } else {
        events.extend([
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"done"}}),
            json!({"type":"content_block_stop","index":0}),
        ]);
    }
    events.extend([json!({"type":"message_delta","delta":{"stop_reason":if tool {"tool_use"}else{"end_turn"}},"usage":{"output_tokens":8}}),json!({"type":"message_stop"})]);
    rig_core::test_utils::MockHttpResponse::success_typed(
        events
            .iter()
            .map(|v| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap()))
            .collect::<String>(),
        "text/event-stream",
    )
}
#[tokio::test]
async fn public_thinking_is_saved_but_native_signatures_stay_in_run() {
    use futures::StreamExt;
    use shellmate_ai::{agent, *};
    struct Host;
    impl ToolHost for Host {
        fn run(&self, _: ToolCall) -> futures::future::BoxFuture<'_, ToolOutcome> {
            Box::pin(async {
                ToolOutcome::Completed(shape(
                    "/srv",
                    [],
                    Some(0),
                    std::time::Duration::ZERO,
                    false,
                    false,
                ))
            })
        }
    }
    let http = rig_core::test_utils::SequencedHttpClient::new([
        signed_response(true),
        signed_response(false),
        signed_response(false),
    ]);
    let client = RigClient::with_http(
        &Config {
            provider: Provider::Anthropic {
                base_url: "https://fixture.test".into(),
            },
            model: "claude-sonnet-4-6".into(),
            api_key: ApiKey::new("fixture"),
            reasoning: ReasoningLevel::Default,
            max_output_tokens: OutputTokens::Auto,
            context_window: ContextWindow::Auto,
            autocompact_window: ContextWindow::Auto,
            timeouts: Timeouts::default(),
        },
        http.clone(),
    )
    .unwrap();
    let mut log = Conversation::default();
    log.push_user(UserTurn::new("question", ContextSnapshot::default()));
    let caps = Capabilities {
        background: true,
        ..Default::default()
    };
    let events = agent::run(&client, &mut log, caps.clone(), &Host, Limits::default())
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(events.last(), Some(AgentEvent::Done(_))));
    let request = String::from_utf8(http.requests()[1].body.to_vec()).unwrap();
    assert!(request.contains("SIGNED-BYTES-ONLY") && request.contains("MEMORY-ONLY-THINKING"));
    let mut db = HostStore::open_in_memory().unwrap();
    let saved = SavedConversation {
        id: "signed".into(),
        host_id: None,
        label: "host".into(),
        title: "question".into(),
        provider: "anthropic".into(),
        model: "fixture".into(),
        created_at: 1,
        updated_at: 2,
        conversation: log,
    };
    db.save_ai_conversation(&saved).unwrap();
    let json: String = db
        .conn
        .query_row("SELECT group_concat(json) FROM ai_log", [], |r| r.get(0))
        .unwrap();
    assert!(
        !json.contains("SIGNED-BYTES-ONLY")
            && json.contains("MEMORY-ONLY-THINKING")
            && !json.contains("native")
    );
    let mut restored = db.ai_conversation("signed").unwrap().unwrap().conversation;
    restored.push_user(UserTurn::new("next", ContextSnapshot::default()));
    agent::run(&client, &mut restored, caps, &Host, Limits::default())
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    let request = String::from_utf8(http.requests()[2].body.to_vec()).unwrap();
    assert!(!request.contains("SIGNED-BYTES-ONLY") && !request.contains("MEMORY-ONLY-THINKING"));
    assert!(request.contains("tool_use") && request.contains("tool_result"));
}

#[test]
fn live_queue_and_completion_receipts_are_atomic_scoped_and_deleted_with_the_conversation() {
    let mut db = HostStore::open_in_memory().unwrap();
    let mut log = Conversation::default();
    log.push_user(UserTurn::new("task", Default::default()));
    let mut saved = SavedConversation {
        id: "live".into(),
        host_id: None,
        label: "local".into(),
        title: "task".into(),
        provider: "openai".into(),
        model: "fixture".into(),
        created_at: 1,
        updated_at: 1,
        conversation: log,
    };
    let c = shellmate_ai::interaction::Control::default();
    c.resume();
    c.enqueue("message".into(), "queued".into(), Default::default());
    let runtime = serde_json::json!({"queue":c.snapshot(),"scope":{"local":true,"cwd":"/project"}});
    db.save_ai_conversation_with_runtime(&saved, Some(&runtime))
        .unwrap();
    assert_eq!(db.ai_runtime("live").unwrap(), Some(runtime));
    assert!(db.ai_runtime("other").unwrap().is_none());
    db.save_ai_task_event("live", "event", "agent-1", "done")
        .unwrap();
    db.save_ai_task_event("live", "event", "agent-1", "done")
        .unwrap();
    assert_eq!(db.ai_task_events("live").unwrap().len(), 1);
    c.publish("event".into(), "agent-1".into(), "done".into());
    c.claim_completions();
    c.acknowledge_completions(&["event".into()]);
    let input = c.claim_first().unwrap();
    saved
        .conversation
        .push_user(UserTurn::new(&input.text, input.context));
    c.acknowledge(&[input.id]);
    db.save_ai_conversation_with_runtime(&saved, Some(&serde_json::json!({"queue":c.snapshot()})))
        .unwrap();
    assert!(db.ai_task_events("live").unwrap().is_empty());
    assert_eq!(
        db.ai_conversation("live")
            .unwrap()
            .unwrap()
            .conversation
            .turns()
            .len(),
        2
    );
    db.delete_ai_conversation("live").unwrap();
    db.save_ai_task_event("live", "late", "agent-1", "done")
        .unwrap();
    assert!(db.ai_task_events("live").unwrap().is_empty());
    assert!(db.ai_runtime("live").unwrap().is_none());
    db.set_setting(SAVE_CONVERSATIONS, "0").unwrap();
    assert!(
        !db.save_ai_conversation_with_runtime(&saved, Some(&serde_json::json!({})))
            .unwrap()
    );
}

#[test]
fn timing_heartbeat_preserves_log_queue_and_updated_at_and_never_recreates_history() {
    let mut db = HostStore::open_in_memory().unwrap();
    let mut log = Conversation::default();
    log.push_user(UserTurn::new("task", Default::default()));
    let saved = SavedConversation {
        id: "timed".into(),
        host_id: None,
        label: "local".into(),
        title: "task".into(),
        provider: "openai".into(),
        model: "fixture".into(),
        created_at: 10,
        updated_at: 20,
        conversation: log,
    };
    let runtime = serde_json::json!({"queue":{"inputs":[{"id":"queued","text":"next"}],"delivered":["done"]},"scope":{"cwd":"/original"}});
    db.save_ai_conversation_with_runtime(&saved, Some(&runtime))
        .unwrap();
    let timing = serde_json::json!([{"id":"round","started_at_ms":10000,"ended_at_ms":null,"duration_ms":1500,"status":"running"}]);
    assert!(db.update_ai_run_timing("timed", &timing).unwrap());
    let restored = db.ai_runtime("timed").unwrap().unwrap();
    assert_eq!(restored["timing"], timing);
    assert_eq!(restored["queue"], runtime["queue"]);
    assert_eq!(restored["scope"], runtime["scope"]);
    let history = db.ai_conversation("timed").unwrap().unwrap();
    assert_eq!(history.updated_at, 20);
    assert!(history.conversation == saved.conversation);
    db.set_setting(SAVE_CONVERSATIONS, "0").unwrap();
    assert!(
        !db.update_ai_run_timing("timed", &serde_json::json!([]))
            .unwrap()
    );
    assert_eq!(db.ai_runtime("timed").unwrap().unwrap()["timing"], timing);
    db.set_setting(SAVE_CONVERSATIONS, "1").unwrap();
    db.delete_ai_conversation("timed").unwrap();
    assert!(!db.update_ai_run_timing("timed", &timing).unwrap());
    assert!(db.ai_runtime("timed").unwrap().is_none());
}

#[test]
fn multiple_target_metadata_is_atomic_and_deleted_with_conversation() {
    let mut db = HostStore::open_in_memory().unwrap();
    let mut c = Conversation::default();
    c.push_user(UserTurn::new("compare", Default::default()));
    let saved = SavedConversation {
        id: "multi".into(),
        host_id: None,
        label: "local".into(),
        title: "compare".into(),
        provider: "openai".into(),
        model: "fixture".into(),
        created_at: 1,
        updated_at: 1,
        conversation: c,
    };
    let state = serde_json::json!({"targets":{"default":"one","targets":{"one":{"label":"local","host_id":null},"two":{"label":"remote","host_id":"host2"}}},"queue":{"inputs":[],"delivered":[]}});
    db.save_ai_conversation_with_runtime(&saved, Some(&state))
        .unwrap();
    let count: i64 = db
        .conn
        .query_row(
            "SELECT count(*) FROM ai_conversation_targets WHERE conversation_id='multi'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 2);
    let role: String = db
        .conn
        .query_row(
            "SELECT role FROM ai_conversation_targets WHERE target_key='one'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(role, "default");
    db.delete_ai_conversation("multi").unwrap();
    let count: i64 = db
        .conn
        .query_row("SELECT count(*) FROM ai_conversation_targets", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn thinking_fragments_survive_sqlite_reopen_without_becoming_answer_text() {
    use shellmate_ai::{ThinkingBlock,ThinkingKind};
    let dir=tempfile::tempdir().unwrap();let path=dir.path().join("history.db");let mut db=HostStore::open(&path).unwrap();
    let mut log=Conversation::default();log.push_user(UserTurn::new("检查配置",Default::default()));
    let mut c=SavedConversation{id:"thinking-history".into(),host_id:None,label:"local".into(),title:"检查".into(),provider:"openai".into(),model:"fixture".into(),created_at:1,updated_at:2,conversation:log};
    for (text,complete) in [("先检查配置。",false),("再验证端口。",true)] {
        c.conversation.append(Entry::Thinking{message_id:1,block:ThinkingBlock{id:"1:0".into(),kind:ThinkingKind::Summary,text:text.into(),complete}});
    }
    c.conversation.push_text("端口被占用。");db.save_ai_conversation(&c).unwrap();drop(db);
    let db=HostStore::open(&path).unwrap();let loaded=db.ai_conversation(&c.id).unwrap().unwrap();let answer=loaded.conversation.turns()[0].answer.as_ref().unwrap();
    assert_eq!(answer.text(),"端口被占用。");assert!(matches!(&answer.items[0],shellmate_ai::AnswerItem::Thinking(b)if b.text=="先检查配置。再验证端口。" && b.complete && b.kind==ThinkingKind::Summary));
    assert!(!serde_json::to_string(&loaded.conversation.prepare(&Default::default()).unwrap().chat_history).unwrap().contains("先检查配置"));
}

#[test]
fn retired_comparison_results_and_output_references_survive_history_reopen() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("history.db");
    let mut db = HostStore::open(&path).unwrap();
    let mut log = Conversation::default();
    log.push_user(UserTurn::new("比较目录", Default::default()));
    let step=shellmate_ai::Step{message_id:1,call:shellmate_ai::LoggedCall{id:"legacy-compare".into(),name:"compare_directories".into(),args_json:serde_json::json!({"left":{"session_id":"local","path":"/left"},"right":{"session_id":"remote","path":"/right"}})},result:shellmate_ai::LoggedResult{attachments:vec![],subagent:None,inline:serde_json::json!({"scan_complete":false,"differences":[{"path":"config.toml","status":"内容不同"}],"cursor":"legacy-cursor"}).to_string(),output_id:Some("legacy-output".into()),cleared:false,is_error:false},display:None};
    log.append(Entry::Step(step.clone()));
    let saved = SavedConversation {
        id: "retired-tool".into(),
        host_id: None,
        label: "local".into(),
        title: "比较目录".into(),
        provider: "openai".into(),
        model: "fixture".into(),
        created_at: 1,
        updated_at: 2,
        conversation: log,
    };
    db.save_ai_conversation(&saved).unwrap();
    drop(db);
    let db = HostStore::open(&path).unwrap();
    let loaded = db.ai_conversation(&saved.id).unwrap().unwrap();
    assert_eq!(loaded.conversation.entries(), saved.conversation.entries());
    assert_eq!(loaded.conversation.displayed_step(0, 0), Some(&step));
    let caps = shellmate_ai::Capabilities {
        sessions: true,
        background: true,
        ..Default::default()
    };
    let request = loaded.conversation.prepare(&caps).unwrap();
    assert!(
        !serde_json::to_string(&request.tools)
            .unwrap()
            .contains("compare_directories")
    );
    assert!(
        serde_json::to_string(&request.chat_history)
            .unwrap()
            .contains("config.toml")
    );
}

#[test]
fn inline_terminal_references_survive_database_reopen_and_queue_edit(){
    let dir=tempfile::tempdir().unwrap();let path=dir.path().join("references.db");let mut db=HostStore::open(&path).unwrap();
    let text="检查 @终端1 中运行的程序";let start="检查 ".len();
    let reference=shellmate_ai::session_tools::TerminalReference{command:Some(shellmate_ai::session_tools::CommandSnapshot{instance:"PRIVATE-SNAPSHOT-INSTANCE".into(),block_id:42,command:"cargo test".into(),cwd:Some("/project".into()),status:"退出 1".into(),started_at:1,elapsed_ms:123,output:Some("SELECTED-EXECUTION-OUTPUT\n错误行".into()),truncated:true,interactive:false,selection:Some(20..52)}),range:start..start+"@终端1".len(),text:"@终端1".into(),target:shellmate_ai::session_tools::Destination{session_id:"connection-1".into(),label:"终端1".into(),protocol:"本机终端".into(),cwd:Some("/project".into()),host_id:None},resource_id:Some("tab-1".into()),resource_key:None};
    let context=ContextSnapshot{terminal_references:vec![reference.clone()],..Default::default()};
    let mut log=Conversation::default();log.push_user(UserTurn::new(text,context.clone()).sent_now());
    let saved=SavedConversation{id:"inline".into(),host_id:None,label:"local".into(),title:"引用".into(),provider:"openai".into(),model:"fixture".into(),created_at:1,updated_at:2,conversation:log};
    let control=shellmate_ai::interaction::Control::default();control.enqueue("queued".into(),text.into(),context.clone());control.edit("queued",None).unwrap();
    control.edit_images_context("queued",Some(format!("{text}？")),None,Some(context)).unwrap();
    db.save_ai_conversation_with_runtime(&saved,Some(&serde_json::json!({"queue":control.snapshot()}))).unwrap();drop(db);
    let db=HostStore::open(&path).unwrap();let restored=db.ai_conversation("inline").unwrap().unwrap();
    assert_eq!(restored.conversation.turns()[0].user.context.terminal_references,vec![reference.clone()]);
    let runtime=db.ai_runtime("inline").unwrap().unwrap();let restored_control=shellmate_ai::interaction::Control::default();restored_control.restore(serde_json::from_value(runtime["queue"].clone()).unwrap());
    assert_eq!(restored_control.withdraw("queued").unwrap().context.terminal_references,vec![reference]);
    let legacy:ContextSnapshot=serde_json::from_value(serde_json::json!({"label":"old","protocol":"SSH","text":"old context"})).unwrap();assert!(legacy.terminal_references.is_empty());
}
