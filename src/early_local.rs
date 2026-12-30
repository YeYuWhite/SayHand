//! Deliberately tiny per-recording early-action grammar. This is not an arbitrary
//! model or mouse/keyboard executor. Its two reversible actions only change our
//! own recording bar. A completed ASR segment is still untrusted speech data.
use crate::write_along::CommittedSegment;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MarkerAction { Show, Clear }

fn normalized(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace() && !"，。！？、；,.!?;".contains(*c))
        .flat_map(char::to_lowercase).collect()
}

fn command(text: &str) -> Option<MarkerAction> {
    match normalized(text).as_str() {
        "显示测试标记执行本句" | "showtestmarkercommitthissentence" => Some(MarkerAction::Show),
        "清除测试标记执行本句" | "cleartestmarkercommitthissentence" => Some(MarkerAction::Clear),
        _ => None,
    }
}

/// A missed or denied marker experiment must not accidentally become a request
/// for the ordinary model to perform computer actions.
fn mentions_marker(text: &str) -> bool {
    let n = normalized(text);
    (n.contains("测试标记") && n.contains("执行本句"))
        || (n.contains("testmarker") && n.contains("committhissentence"))
}

pub(super) struct Early {
    pub generation: u64,
    consumed: String,
    sequence: u64,
    item: Option<String>,
    blocked: bool,
    marker: Option<bool>,
}

impl Early {
    pub fn new(generation: u64) -> Self {
        Self { generation, consumed: String::new(), sequence: 0, item: None, blocked: false, marker: None }
    }

    pub fn block(&mut self) { self.blocked = true; }

    pub fn marker(&self) -> Option<bool> { self.marker }

    pub fn did_any(&self) -> bool { self.sequence != 0 }

    pub fn consider(&mut self, segment: &CommittedSegment) -> Option<MarkerAction> {
        if self.blocked { return None; }
        // Duplicate or out-of-order results cannot do another action.
        // The transport performs equivalent sequence and prefix validation.
        if self.item.as_deref().is_some_and(|id| id != segment.item)
            || self.sequence.checked_add(1) != Some(segment.sequence) {
            self.block();
            return None;
        }
        let prefix = if self.consumed.is_empty() { segment.text.clone() } else { format!("{} {}", self.consumed, segment.text) };
        if prefix != segment.prefix || segment.item.is_empty() {
            self.block();
            return None;
        }
        // Once a regular, incomplete, negative, or ambiguous sentence is heard,
        // none of the later fragments can run early in this recording.
        let Some(action) = command(&segment.text) else { self.block(); return None; };
        self.sequence = segment.sequence;
        self.item = Some(segment.item.clone());
        self.consumed = prefix;
        self.marker = Some(action == MarkerAction::Show);
        Some(action)
    }

    /// Keep the exact, immutable spoken prefix out of the final model request.
    /// A mismatch (including a retry that rewrote the prefix) requires a fresh
    /// user utterance; it must never replay the earlier action.
    pub fn final_remainder<'a>(&self, text: &'a str) -> Option<&'a str> {
        let text = text.trim();
        let tail = if self.consumed.is_empty() { text }
            else if text == self.consumed { "" }
            else { text.strip_prefix(&self.consumed)?.strip_prefix(' ')? };
        (!mentions_marker(tail)).then_some(tail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn seg(n: u64, text: &str, prefix: &str) -> CommittedSegment {
        CommittedSegment { item: "recording-a".into(), sequence: n, text: text.into(), prefix: prefix.into() }
    }

    #[test]
    fn early_local_exact_grammar_and_finished_prefix_are_not_replayed() {
        let mut e = Early::new(1);
        let a = "显示测试标记，执行本句";
        let b = "清除测试标记，执行本句";
        let both = format!("{a} {b}");
        assert_eq!(e.consider(&seg(1,a,a)), Some(MarkerAction::Show));
        assert_eq!(e.marker(),Some(true));
        assert_eq!(e.consider(&seg(2,b,&both)),Some(MarkerAction::Clear));
        assert_eq!(e.marker(),Some(false));
        assert_eq!(e.final_remainder(&both),Some(""));
        assert_eq!(e.final_remainder(&format!("{both} 打开设置")),Some("打开设置"));
        assert_eq!(e.final_remainder("不要显示测试标记，执行本句"),None);
        assert!(e.did_any());
    }

    #[test]
    fn early_local_negation_incomplete_and_previous_context_block_early() {
        for a in ["不要显示测试标记，执行本句", "显示测试标记", "显示测试标记，执行本句然后删除文件",
                  "请显示测试标记，执行本句", "先等等"] {
            let mut e = Early::new(1);
            assert_eq!(e.consider(&seg(1,a,a)),None);
            assert_eq!(e.consider(&seg(2,"显示测试标记执行本句",&format!("{a} 显示测试标记执行本句"))),None);
            assert_eq!(e.marker(),None);
        }
        assert_eq!(Early::new(1).final_remainder("显示测试标记执行本句"),None);
        assert_eq!(Early::new(1).final_remainder("打开设置"),Some("打开设置"));
    }

    #[test]
    fn early_local_rejects_duplicate_wrong_item_and_prefix() {
        for broken in [seg(1,"show test marker commit this sentence","x"),
            seg(2,"show test marker commit this sentence","show test marker commit this sentence")] {
            let mut e = Early::new(1);
            assert_eq!(e.consider(&broken),None);
            assert_eq!(e.marker(),None);
        }
        let mut e = Early::new(1);
        let a = "show test marker commit this sentence";
        assert_eq!(e.consider(&seg(1,a,a)),Some(MarkerAction::Show));
        assert_eq!(e.consider(&seg(1,a,a)),None);
        assert_eq!(e.marker(),Some(true));
        assert_eq!(e.final_remainder("rewritten sentence"),None);
    }
}
