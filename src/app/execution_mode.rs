//! Per-process, explicitly selected execution permission for the GUI.
//! No setting file or account changes can arm real input. A new process starts in demo mode.
use crate::Args;
use std::sync::{Arc, atomic::{AtomicBool, AtomicU64, Ordering}};

#[derive(Default)]
pub(super) struct Mode {
    requested: bool,
    active: Option<bool>,
    permit: Option<Arc<AtomicBool>>,
    generation: Option<Arc<AtomicU64>>,
}

impl Mode {
    pub fn requested(&self) -> bool { self.requested }
    pub fn active(&self) -> bool { self.active == Some(true) }
    pub fn pending(&self) -> bool { self.requested != self.active() }
    pub fn accepting(&self) -> bool { self.active == Some(self.requested) }

    /// Arming requires a running demo session and an explicit GUI request. Disarming is always allowed.
    pub fn request(&mut self, execute: bool) -> bool {
        if execute == self.requested || (execute && self.active != Some(false)) { return false; }
        self.requested = execute;
        self.revoke();
        true
    }

    pub fn revoke(&self) {
        if let Some(permit) = &self.permit { permit.store(false, Ordering::SeqCst); }
        if let Some(generation) = &self.generation { generation.fetch_add(1, Ordering::SeqCst); }
    }

    /// Only the serialized engine calls this, after its previous runner and hooks fully ended.
    pub fn begin(&mut self, mut rest: Vec<String>) -> (bool, Args) {
        self.revoke();
        self.active = None;
        self.generation = None;
        self.permit = Some(Arc::new(AtomicBool::new(false)));
        let execute = self.requested;
        if execute { rest.push("--execute".into()); }
        (execute, Args { rest })
    }

    pub fn permit(&self) -> Arc<AtomicBool> {
        self.permit.clone().unwrap_or_else(|| Arc::new(AtomicBool::new(false)))
    }

    /// Grant only after the actual runner installed its hooks and is ready to accept new tasks.
    pub fn up(&mut self, execute: bool, generation: Arc<AtomicU64>) {
        self.active = Some(execute);
        self.generation = Some(generation);
        if let Some(permit) = &self.permit { permit.store(execute && self.requested == execute, Ordering::SeqCst); }
        if !self.accepting() { self.revoke(); }
    }

    /// Revoke this runner before discarding it. An old permission token can never be re-armed.
    pub fn down(&mut self) {
        self.revoke();
        self.active = None;
        self.permit = None;
        self.generation = None;
    }

    pub fn failed(&mut self) {
        self.down();
        self.requested = false;
    }
}

/// The exact WebView command. Other commands or malformed values cannot arm input.
pub(crate) fn request_from_message(m: &serde_json::Value) -> Option<bool> {
    if m["do"] != "execution-mode" { return None; }
    match m["mode"].as_str()? { "demo" => Some(false), "execute" => Some(true), _ => None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Exercise the real WebView command -> runtime mode -> the same Args::flag read by crate::run.
    // There are no Windows hooks, microhone, real accounts, desktop actions or API calls in this test.
    #[test]
    fn execution_mode_webview_request_reaches_runner_flags() {
        let mut mode = Mode::default();
        assert_eq!(request_from_message(&json!({"do":"execution-mode","mode":"bad"})), None);
        assert_eq!(request_from_message(&json!({"do":"set","mode":"execute"})), None);
        assert!(!mode.request(true), "not before the demo runner is ready");
        let (first, mut args) = mode.begin(vec!["--start".into()]);
        assert!(!first && args.flag("--start") && !args.flag("--execute"));
        let demo_generation = Arc::new(AtomicU64::new(1));
        mode.up(first, demo_generation.clone());
        let explicit = request_from_message(&json!({"do":"execution-mode","mode":"execute"})).unwrap();
        assert!(mode.request(explicit));
        assert!(mode.pending() && !mode.accepting());
        assert!(demo_generation.load(Ordering::SeqCst) > 1, "old jobs invalidated");
        mode.down();
        let (real, mut args) = mode.begin(vec!["--start".into()]);
        assert!(real && args.flag("--start") && args.flag("--execute"));
        let old_gate = mode.permit();
        assert!(!old_gate.load(Ordering::SeqCst));
        mode.up(real, Arc::new(AtomicU64::new(1)));
        assert!(old_gate.load(Ordering::SeqCst) && mode.active() && !mode.pending());
        assert!(mode.request(request_from_message(&json!({"do":"execution-mode","mode":"demo"})).unwrap()));
        assert!(!old_gate.load(Ordering::SeqCst) && mode.pending());
        assert!(!mode.request(true), "cannot arm again before switching back");
        mode.down();
        let (again, mut args) = mode.begin(vec![]);
        assert!(!again && !args.flag("--execute") && !args.flag("--start"));
        mode.up(again, Arc::new(AtomicU64::new(1)));
        assert!(!old_gate.load(Ordering::SeqCst));
        assert!(!mode.active() && !mode.pending());
    }

    #[test]
    fn execution_mode_start_canceled_before_ready_never_arms_old_runner() {
        let mut mode = Mode::default();
        let (demo, _) = mode.begin(vec!["--start".into()]);
        mode.up(demo, Arc::new(AtomicU64::new(1)));
        assert!(mode.request(true));
        mode.down();
        let (real, _) = mode.begin(vec!["--start".into()]);
        let gate = mode.permit();
        assert!(mode.request(false));
        mode.up(real, Arc::new(AtomicU64::new(1)));
        assert!(!gate.load(Ordering::SeqCst) && !mode.accepting());
        mode.failed();
        let (next, mut args) = mode.begin(vec!["--start".into()]);
        assert!(!next && !args.flag("--execute"));
    }
}
