//! Convert persisted references into the editor's atomic tokens. The token ID
//! carries its display snapshot so undo and draft restoration preserve identity.
use gpui::component::input::{InlineToken, InputContent};
use shellmate_ai::session_tools::TerminalReference;

const PREFIX: &str = "shellmate-terminal:";
pub(super) fn token(reference: &TerminalReference) -> InlineToken {
    let mut reference = reference.clone();
    reference.range = 0..0;
    InlineToken::new(
        format!("{PREFIX}{}", serde_json::to_string(&reference).unwrap()),
        reference.text.clone(),
    )
}
pub(super) fn decode(token: &InlineToken) -> Option<TerminalReference> {
    let reference: TerminalReference =
        serde_json::from_str(token.id().strip_prefix(PREFIX)?).ok()?;
    (reference.text == token.text().as_ref()).then_some(reference)
}
pub(super) fn references(content: &InputContent) -> Vec<TerminalReference> {
    content
        .tokens()
        .iter()
        .filter_map(|span| {
            let mut r = decode(span.token())?;
            r.range = span.range();
            Some(r)
        })
        .collect()
}
pub(super) fn content(text: &str, references: &[TerminalReference]) -> InputContent {
    let mut content = InputContent::new(text.to_owned());
    for reference in references.iter().filter(|r| r.matches_text(text)) {
        if let Ok(next) = content
            .clone()
            .with_token(reference.range.clone(), token(reference))
        {
            content = next;
        }
    }
    content
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reference(text: &str, label: &str, id: &str) -> TerminalReference {
        let start = text.find(label).unwrap();
        TerminalReference {
            command:None,
            range: start..start + label.len(),
            text: label.into(),
            target: shellmate_ai::session_tools::Destination {
                session_id: id.into(),
                label: "同名终端".into(),
                protocol: "SSH".into(),
                cwd: Some("/srv/app".into()),
                host_id: None,
            },
            resource_id: Some(format!("tab-{id}")),
            resource_key: None,
        }
    }
    #[test]
    fn unicode_spans_roundtrip_with_distinct_identities_and_reject_invalid_ranges() {
        let text = "对比 @终端甲 和 @终端乙 的目录";
        let a = reference(text, "@终端甲", "first");
        let b = reference(text, "@终端乙", "second");
        let saved = vec![a.clone(), b.clone()];
        assert_eq!(references(&content(text, &saved)), saved);
        assert_eq!(content(text, &saved).text().as_ref(), text);
        let mut broken = a;
        broken.range = 1..2;
        assert!(content(text, &[broken]).tokens().is_empty());
        assert!(content("不同的正文", &[b]).tokens().is_empty());
    }
    #[test]
    fn reference_snapshot_is_self_contained_and_cannot_be_recovered_from_plain_name() {
        let text = "检查 @终端甲";
        let r = reference(text, "@终端甲", "first");
        let token = token(&r);
        let decoded = decode(&token).unwrap();
        assert_eq!(decoded.target, r.target);
        assert_eq!(decoded.resource_id, r.resource_id);
        assert!(references(&InputContent::new(text)).is_empty());
    }
    #[test]
    fn execution_snapshot_survives_editor_tokens_without_live_terminal(){
        let text="分析 @执行";let mut r=reference(text,"@执行","closed-session");
        r.command=Some(shellmate_ai::session_tools::CommandSnapshot{instance:"previous-app".into(),block_id:9,command:"false".into(),cwd:None,status:"退出 1".into(),started_at:1,elapsed_ms:2,output:Some("only selected output".into()),truncated:false,interactive:false,selection:Some(4..24)});
        assert_eq!(references(&content(text,std::slice::from_ref(&r))),vec![r.clone()]);
        assert_eq!(decode(&token(&r)).unwrap().command,r.command);
        assert!(references(&content("删除引用",&[r])).is_empty());
    }
}
