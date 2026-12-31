//! Local input-method hold lifecycle. No socket, network, audio or keyboard log.
use std::{sync::{Arc, Mutex, Weak, atomic::{AtomicBool,AtomicU8,AtomicUsize,Ordering}},time::{Duration,Instant}};
const PENDING: u8 = 0;
const READY: u8 = 1;
const ENDING: u8 = 2;
const COMMITTING: u8 = 3;
const DONE: u8 = 4;
const CANCELED: u8 = 5;
const ACK_LIMIT: Duration = Duration::from_millis(1300);
pub const HOLD_LIMIT: Duration = Duration::from_secs(89);
const SETTLE_LIMIT: Duration = Duration::from_secs(6);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_SESSION: Mutex<Option<Weak<Session>>> = Mutex::new(None);
static NEXT: AtomicUsize = AtomicUsize::new(1);
// Local status only; never write a transcript or another application's input here.
static LAST_DIAGNOSTIC: Mutex<Option<String>> = Mutex::new(None);
pub(crate) fn record_diagnostic(status: String) { *LAST_DIAGNOSTIC.lock().unwrap() = Some(status); }
pub(crate) fn last_diagnostic() -> Option<String> { LAST_DIAGNOSTIC.lock().unwrap().clone() }


pub fn active() -> bool { ACTIVE.load(Ordering::Acquire) != 0 }
pub fn cancel_active() {
    let current=ACTIVE_SESSION.lock().unwrap().clone();
    if let Some(s)=current.and_then(|w|w.upgrade()) { s.cancel(); }
}
pub fn key_number(name:&str)->Option<u16> {
    let n=name.trim().to_ascii_lowercase().strip_prefix('f')?.parse::<u16>().ok()?;
    (13..=24).contains(&n).then_some(0x70+n-1)
}

#[derive(Debug)]
pub struct Session {
    id: usize,
    pub key: u16,
    phase: AtomicU8,
    hwnd: AtomicUsize,
    born: Instant,
    runner: Mutex<Option<Arc<AtomicBool>>>,
}
impl PartialEq for Session {
    fn eq(&self, that: &Self) -> bool { self.id == that.id }
}
impl Session {
    pub fn new(key: u16) -> Arc<Self> { Arc::new(Self { id: NEXT.fetch_add(1, Ordering::Relaxed), key, phase: AtomicU8::new(PENDING), hwnd: AtomicUsize::new(0), born: Instant::now(), runner: Mutex::new(None) }) }
    pub fn start(key: u16) -> Option<Arc<Self>> {
        let session=Self::new(key);
        let mut active=ACTIVE_SESSION.lock().unwrap();
        ACTIVE.compare_exchange(0,session.id,Ordering::AcqRel,Ordering::Acquire).ok()?;
        *active=Some(Arc::downgrade(&session));
        Some(session)
    }
    pub fn age(&self) -> Duration { self.born.elapsed() }
    pub fn pending(&self) -> bool { self.phase.load(Ordering::Acquire) == PENDING && self.born.elapsed() < ACK_LIMIT }
    pub fn ready(&self, hwnd: usize, focused: bool) -> bool {
        if !focused || hwnd == 0 || !self.pending() { self.cancel(); return false; }
        self.hwnd.store(hwnd, Ordering::Release);
        self.phase.compare_exchange(PENDING, READY, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }
    pub fn bind_runner(&self, runner: Arc<AtomicBool>) { *self.runner.lock().unwrap() = Some(runner); }
    pub fn belongs_to(&self, runner: &Arc<AtomicBool>) -> bool { self.runner.lock().unwrap().as_ref().is_some_and(|r| Arc::ptr_eq(r, runner)) }
    pub(crate) fn ready_hwnd(&self) -> Option<usize> { (self.phase.load(Ordering::Acquire) == READY).then(|| self.hwnd.load(Ordering::Acquire)) }
    pub fn end(&self) -> bool { self.phase.compare_exchange(READY, ENDING, Ordering::AcqRel, Ordering::Acquire).is_ok() }
    pub fn ending(&self) -> bool { self.phase.load(Ordering::Acquire) == ENDING }
    pub fn cancelled(&self) -> bool { self.phase.load(Ordering::Acquire) == CANCELED }
    pub fn done(&self) -> bool { matches!(self.phase.load(Ordering::Acquire), DONE | CANCELED) }
    pub fn cancel(&self) {
        let _ = self.phase.fetch_update(Ordering::AcqRel, Ordering::Acquire, |p| if matches!(p, DONE | CANCELED) { None } else { Some(CANCELED) });
    }
    pub fn claim(&self) -> bool { self.phase.compare_exchange(ENDING, COMMITTING, Ordering::AcqRel, Ordering::Acquire).is_ok() }
    pub fn commit(&self) -> bool { self.phase.compare_exchange(COMMITTING, DONE, Ordering::AcqRel, Ordering::Acquire).is_ok() }
}

#[derive(Default)]
pub struct Settle {
    release: Option<Instant>,
    changed: Option<Instant>,
    revision: u64,
    last: String,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Poll { Wait, Cancel, Submit(String) }
impl Settle {
    pub fn tick(&mut self, now: Instant, focused: bool, composing: bool, revision: u64, text: String) -> Poll {
        if !focused { return Poll::Cancel; }
        let release = *self.release.get_or_insert(now);
        if now.duration_since(release) >= SETTLE_LIMIT { return Poll::Cancel; }
        if self.changed.is_none() || self.revision != revision || self.last != text || composing {
            self.changed = Some(now);
            self.revision = revision;
            self.last = text;
        }
        let quiet = now.duration_since(self.changed.unwrap()) >= Duration::from_millis(900);
        if now.duration_since(release) >= Duration::from_millis(1500) && quiet && !composing {
            let text = self.last.trim();
            if !text.is_empty() { return Poll::Submit(text.to_owned()); }
        }
        Poll::Wait
    }
}


impl Drop for Session {
    fn drop(&mut self) { let _=ACTIVE.compare_exchange(self.id,0,Ordering::AcqRel,Ordering::Acquire); }
}

/// Tracks precisely which of the two owned injected keys succeeded. Failure
/// leaves only successful downs in the guard, which are released in reverse.
#[derive(Default)]
struct Chord { ctrl: bool, win: bool }
const LCTRL: u16=0xA2;
const LWIN: u16=0x5B;
impl Chord {
    fn press(&mut self, mut send: impl FnMut(&[(u16,bool)])->usize) -> usize {
        let count = send(&[(LCTRL,true),(LWIN,true)]).min(2);
        self.ctrl = count >= 1;
        self.win = count >= 2;
        count
    }
    fn release(&mut self, mut send: impl FnMut(&[(u16,bool)])->usize) -> bool {
        let mut keys = [(LWIN,false),(LCTRL,false)];
        let mut len = 0;
        if self.win { len += 1; }
        if self.ctrl { keys[len] = (LCTRL,false); len += 1; }
        if len == 0 { return true; }
        let count = send(&keys[..len]).min(len);
        for &(key,_) in &keys[..count] {
            if key == LWIN { self.win = false; } else { self.ctrl = false; }
        }
        !self.win && !self.ctrl
    }
}

/// A selected F-key's high bit; never poll unrelated non-modifier keys.
#[cfg(windows)]
pub fn key_down(key:u16) -> bool {
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(key as i32) < 0 }
}
#[cfg(windows)]
pub fn modifiers_clear() -> bool {
    // Refuse to inject while any physical modifier is already held.
    [0x10,0x11,0x12,0x5B,0x5C].into_iter().all(|k| !key_down(k))
}
#[cfg(windows)]
fn key_input(key:u16,down:bool)->windows::Win32::UI::Input::KeyboardAndMouse::INPUT {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    // Match the established RustMote hotkey shape: virtual key + low scan
    // byte, extended-key marker from the EX mapping, zero extra information.
    let scan = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC_EX) };
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if scan > 255 || key == LWIN { flags |= KEYEVENTF_EXTENDEDKEY; }
    if !down { flags |= KEYEVENTF_KEYUP; }
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT {
        wVk: VIRTUAL_KEY(key), wScan: (scan & 255) as u16,
        dwFlags: flags, time: 0, dwExtraInfo: 0,
    }}}
}

#[cfg(windows)]
fn send_batch(keys: &[(u16,bool)]) -> usize {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let input: Vec<INPUT> = keys.iter().map(|&(key,down)| key_input(key,down)).collect();
    unsafe { SendInput(&input,std::mem::size_of::<INPUT>() as i32) as usize }
}

/// The only injected keys are the existing WeType shortcut, Ctrl + left Win.
/// Test mode uses the controllable seam and never sends keyboard input.
#[cfg(windows)]
pub struct InjectedChord { chord: Chord, simulated: bool }
#[cfg(windows)]
impl InjectedChord {
    pub fn start(simulated:bool)->Result<Self,usize> {
        let mut this=Self{chord:Chord::default(),simulated};
        let count = this.chord.press(|keys| if simulated { keys.len() } else { send_batch(keys) });
        if count != 2 { return Err(count); } // Drop releases successful prefix only.
        Ok(this)
    }
    pub fn release(&mut self)->bool { let sim=self.simulated; self.chord.release(|keys|if sim { keys.len() } else { send_batch(keys) }) }
}
#[cfg(windows)]
impl Drop for InjectedChord {
    fn drop(&mut self) { let _=self.release(); } // one bounded retry if release failed
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn ime_ptt_partial_down_cleanup_is_reverse_owned_only() {
        let mut c=Chord::default(); let mut seen=Vec::new();
        assert_eq!(c.press(|keys| {seen.push(keys.to_vec()); 1}),1);
        assert!(c.release(|keys| {seen.push(keys.to_vec());keys.len()}));
        assert_eq!(seen,[vec![(LCTRL,true),(LWIN,true)],vec![(LCTRL,false)]]);
        let mut c=Chord::default(); let mut seen=Vec::new();
        assert_eq!(c.press(|keys|{seen.push(keys.to_vec());keys.len()}),2);
        assert!(!c.release(|keys|{seen.push(keys.to_vec());1}));
        assert!(c.release(|keys|{seen.push(keys.to_vec());keys.len()}));
        assert_eq!(seen,[vec![(LCTRL,true),(LWIN,true)],vec![(LWIN,false),(LCTRL,false)],vec![(LCTRL,false)]]);
        let mut c=Chord::default();
        assert_eq!(c.press(|_|0),0);
        assert!(c.release(|_|panic!("never release unowned keys")));
    }
    #[cfg(windows)]
    #[test] fn ime_ptt_native_input_shape() {
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        for (key, scan, extended) in [(LCTRL,0x1d,false),(LWIN,0x5b,true)] {
            for down in [true,false] {
                let input = key_input(key,down);
                assert_eq!(input.r#type,INPUT_KEYBOARD);
                let ki = unsafe { input.Anonymous.ki };
                assert_eq!(ki.wVk,VIRTUAL_KEY(key));
                assert_eq!(ki.wScan,scan);
                assert_eq!(ki.dwExtraInfo,0);
                assert_eq!(ki.time,0);
                let expected = if extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) } |
                    if down { KEYBD_EVENT_FLAGS(0) } else { KEYEVENTF_KEYUP };
                assert_eq!(ki.dwFlags,expected);
            }
        }
    }
    #[test] fn ime_ptt_session_claim_cancel_and_no_reentry() {
        let s=Session::start(0x87).unwrap();assert!(Session::start(0x87).is_none());
        assert!(!s.end()); assert!(s.ready(42,true)); assert!(s.end()); assert!(!s.end()); assert!(s.claim()); assert!(s.commit()); assert!(!s.commit());drop(s);
        let s=Session::start(0x87).unwrap();s.cancel();assert!(!s.claim());
    }
    #[test] fn ime_ptt_settle_minimum_revision_composition_empty_focus() {
        let t=Instant::now();let ms=|n|t+Duration::from_millis(n);
        let mut s=Settle::default();assert_eq!(s.tick(t,true,false,0,"草稿".into()),Poll::Wait);
        assert_eq!(s.tick(ms(1000),true,true,1,"草稿".into()),Poll::Wait);
        assert_eq!(s.tick(ms(1600),true,false,2,"润色完毕".into()),Poll::Wait);
        assert_eq!(s.tick(ms(2499),true,false,2,"润色完毕".into()),Poll::Wait);
        assert_eq!(s.tick(ms(2500),true,false,2,"润色完毕".into()),Poll::Submit("润色完毕".into()));
        let mut s=Settle::default();assert_eq!(s.tick(t,true,false,0,"done".into()),Poll::Wait);
        assert_eq!(s.tick(ms(1499),true,false,0,"done".into()),Poll::Wait);
        assert_eq!(s.tick(ms(1500),true,false,0,"done".into()),Poll::Submit("done".into()));
        let mut s=Settle::default();assert_eq!(s.tick(t,true,false,0,"".into()),Poll::Wait);assert_eq!(s.tick(ms(6000),true,false,0,"".into()),Poll::Cancel);
        assert_eq!(s.tick(t,false,false,0,"never".into()),Poll::Cancel);
    }
}
