pub const SCENES: &[&str] = &[
    "ai-inline-references","ai-input-history",
    "ai-control-review",
    "ai-question","ai-question-async","ai-question-child","ai-question-restored",
    "ai-images","ai-thinking","ai-thinking-live","ai-thinking-child",
    "ai-multi-recovery","ai-multi-conversations","ai-multi-targets","ai-multi-compare",
    "ai-tools-unified",
    "ai-tools-expanded",
    "ai-web-searxng",
    "ai-web-search",
    "ai-web-fetch",
    "ai-web-fallback",
    "ai-web-error",
    "ai-child-thread",
    "ai-child-running",
    "ai-child-approval",
    "ai-child-restored",
    "ai-child-long-prompt",
    "ai-live-queue",
    "ai-live-waiting",
    "ai-service-child",
    "ai-live-approval",
    "ai-live-restored",
    "ai-live-target",
    "ai-live-btw",
    "ai-timing-running",
    "ai-timing-waiting",
    "ai-timing-done",
    "ai-timing-paused",
    "ai-timing-interrupted",
];
pub fn base(scene: &str) -> Option<&'static str> {
    if !SCENES.contains(&scene) {
        return None;
    }
    Some(match scene {
        "ai-inline-references"|"ai-control-review"|"ai-input-history"=>"ai-chat",
        "ai-question"|"ai-question-async"|"ai-question-child"|"ai-question-restored"=>"ai-chat",
        "ai-images"|"ai-thinking"|"ai-thinking-live"|"ai-thinking-child"=>"ai-chat",
        "ai-multi-recovery"|"ai-multi-conversations"|"ai-multi-targets"|"ai-multi-compare"=>"ai-chat",
        "ai-tools-unified" | "ai-tools-expanded" => "ai-chat",
        "ai-web-searxng" | "ai-web-search" | "ai-web-fetch" | "ai-web-fallback" | "ai-web-error" => "ai-chat",
        "ai-child-thread"
        | "ai-child-running"
        | "ai-child-approval"
        | "ai-child-restored"
        | "ai-child-long-prompt" => "ai-subagent-done",
        "ai-live-queue" => "ai-agent-run",
        "ai-service-child" => "ai-output-running",
        "ai-live-waiting" => "ai-subagent-running",
        "ai-live-approval" => "ai-subagent-approval",
        "ai-live-restored" | "ai-live-target" => "ai-subagent-done",
        "ai-live-btw" => "ai-agent-run",
        "ai-timing-waiting" => "ai-subagent-running",
        "ai-timing-running" => "ai-agent-run",
        "ai-timing-done" | "ai-timing-paused" | "ai-timing-interrupted" => "ai-chat",
        _ => return None,
    })
}
