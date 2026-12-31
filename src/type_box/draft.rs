//! Incremental snapshots for the app-owned EDIT field. No hooks, network, or logging.
//! Draft text is provisional; only Submitted represents explicit submission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftEvent {
    Draft(String),
    Composing(bool),
    Focus(bool),
    PttWaiting,
    PttStarted(u64,u64,u64),
    PttFailed(&'static str, &'static str, u64, Option<usize>),
    Submitted(String),
    Canceled,
}

#[derive(Default)]
pub(super) struct DraftState {
    last: String,
    composing: bool,
    closed: bool,
}

impl DraftState {
    pub fn changed(&mut self, text: String) -> Option<DraftEvent> {
        if self.closed || self.composing || self.last == text {
            return None;
        }
        self.last = text.clone();
        Some(DraftEvent::Draft(text))
    }

    pub fn composing(&mut self, active: bool) -> Option<DraftEvent> {
        if self.closed || self.composing == active {
            return None;
        }
        self.composing = active;
        Some(DraftEvent::Composing(active))
    }

    pub fn finish(&mut self, submitted: Option<String>) -> Option<DraftEvent> {
        if self.closed {
            return None;
        }
        self.closed = true;
        self.composing = false;
        self.last.clear();
        Some(match submitted {
            Some(text) => DraftEvent::Submitted(text),
            None => DraftEvent::Canceled,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DraftEvent::*;

    #[test]
    fn unicode_full_snapshots_and_middle_edits() {
        let mut s = DraftState::default();
        for t in ["你", "你好", "你好🌷", "你呀好🌷", "你呀好", ""] {
            assert_eq!(s.changed(t.into()), Some(Draft(t.into())));
            assert_eq!(s.changed(t.into()), None);
        }
    }

    #[test]
    fn provisional_composition_is_not_forwarded() {
        let mut s = DraftState::default();
        assert_eq!(s.changed("前".into()), Some(Draft("前".into())));
        assert_eq!(s.composing(true), Some(Composing(true)));
        assert_eq!(s.composing(true), None);
        assert_eq!(s.changed("前ni".into()), None);
        assert_eq!(s.changed("前nǐ".into()), None);
        assert_eq!(s.composing(false), Some(Composing(false)));
        assert_eq!(s.changed("前你".into()), Some(Draft("前你".into())));
        assert_eq!(s.changed("前你".into()), None);
    }

    #[test]
    fn composition_cancellation_restores_previous_text_without_duplicate() {
        let mut s = DraftState::default();
        s.changed("先".into());
        s.composing(true);
        assert_eq!(s.changed("先hao".into()), None);
        s.composing(false);
        assert_eq!(s.changed("先".into()), None);
    }

    #[test]
    fn submit_only_after_explicit_enter() {
        let mut s = DraftState::default();
        assert_eq!(s.changed("  你好  ".into()), Some(Draft("  你好  ".into())));
        assert_eq!(s.finish(Some("你好".into())), Some(Submitted("你好".into())));
        assert_eq!(s.finish(None), None);
        assert_eq!(s.changed("new".into()), None);
        assert_eq!(s.composing(true), None);
    }

    #[test]
    fn close_clears_state_without_submitting_candidate() {
        let mut s = DraftState::default();
        s.changed("private draft".into());
        s.composing(true);
        assert_eq!(s.finish(None), Some(Canceled));
        assert!(s.last.is_empty());
        assert_eq!(s.finish(Some("not submitted".into())), None);
    }

    #[test]
    fn repeated_sessions_start_fresh() {
        let mut s = DraftState::default();
        s.changed("same".into());
        s.finish(None);
        let mut s = DraftState::default();
        assert_eq!(s.changed("same".into()), Some(Draft("same".into())));
    }
}
