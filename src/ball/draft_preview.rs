//! Local draft UI state. Only an explicit Submitted event can yield a task.
use crate::type_box::DraftEvent;

pub(super) const ACTIVE_STATUS_ROW: f32 = 23.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Phase {
    pub composing: bool,
    pub chars: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Ignore,
    Update,
    Close,
    Submit(String),
}

#[derive(Default)]
pub(super) struct Preview {
    next: u64,
    active: Option<(u64, Phase)>,
}

impl Preview {
    pub fn start(&mut self) -> u64 {
        self.next = self.next.checked_add(1).expect("input session counter exhausted");
        self.active = Some((self.next, Phase::default()));
        self.next
    }

    pub fn accepts(&self, id: u64) -> bool {
        self.active.is_some_and(|(active, _)| active == id)
    }

    pub fn phase(&self) -> Option<Phase> {
        self.active.map(|(_, phase)| phase)
    }

    pub fn close(&mut self) {
        self.active = None;
    }

    pub fn receive(&mut self, id: u64, event: DraftEvent) -> Outcome {
        let Some((active, phase)) = &mut self.active else { return Outcome::Ignore };
        if *active != id {
            return Outcome::Ignore;
        }
        match event {
            DraftEvent::Draft(text) => {
                if phase.composing {
                    return Outcome::Ignore;
                }
                // The native EDIT displays the user's words; keep only a character count here.
                phase.chars = text.chars().count();
                Outcome::Update
            }
            DraftEvent::Composing(active) => {
                phase.composing = active;
                Outcome::Update
            }
            DraftEvent::Submitted(text) => {
                let composing = phase.composing;
                self.close();
                if composing || text.trim().is_empty() {
                    Outcome::Close
                } else {
                    Outcome::Submit(text)
                }
            }
            DraftEvent::Canceled => {
                self.close();
                Outcome::Close
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DraftEvent::*;
    use Outcome::*;

    #[test]
    fn only_submitted_event_dispatches_and_only_once() {
        let mut p = Preview::default();
        let id = p.start();
        assert_eq!(p.receive(id, Draft("查".into())), Update);
        assert_eq!(p.phase(), Some(Phase { composing: false, chars: 1 }));
        assert_eq!(p.receive(id, Draft("查询🌷".into())), Update);
        assert_eq!(p.phase().unwrap().chars, 3);
        assert_eq!(p.receive(id, Submitted("查询🌷".into())), Submit("查询🌷".into()));
        assert_eq!(p.receive(id, Submitted("查询🌷".into())), Ignore);
        assert_eq!(p.phase(), None);
    }

    #[test]
    fn composition_updates_status_without_dispatch() {
        let mut p = Preview::default();
        let id = p.start();
        p.receive(id, Draft("先".into()));
        assert_eq!(p.receive(id, Composing(true)), Update);
        assert_eq!(p.phase(), Some(Phase { composing: true, chars: 1 }));
        assert_eq!(p.receive(id, Draft("先ni".into())), Ignore);
        assert_eq!(p.receive(id, Composing(false)), Update);
        assert_eq!(p.receive(id, Draft("先你".into())), Update);
        assert_eq!(p.phase().unwrap().chars, 2);
    }

    #[test]
    fn canceled_or_stale_events_never_dispatch_or_affect_new_box() {
        let mut p = Preview::default();
        let old = p.start();
        assert_eq!(p.receive(old, Canceled), Close);
        let fresh = p.start();
        assert_ne!(old, fresh);
        assert!(!p.accepts(old));
        assert_eq!(p.receive(old, Submitted("old".into())), Ignore);
        assert_eq!(p.receive(old, Draft("old".into())), Ignore);
        assert_eq!(p.receive(old, Canceled), Ignore);
        assert_eq!(p.phase(), Some(Phase::default()));
        assert_eq!(p.receive(fresh, Draft("new".into())), Update);
        p.close();
        assert_eq!(p.receive(fresh, Submitted("new".into())), Ignore);
    }

    #[test]
    fn blank_or_still_composing_submission_fails_closed() {
        let mut p = Preview::default();
        let id = p.start();
        assert_eq!(p.receive(id, Submitted("  ".into())), Close);
        let id = p.start();
        p.receive(id, Composing(true));
        assert_eq!(p.receive(id, Submitted("candidate".into())), Close);
    }
}
