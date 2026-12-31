//! Where the user types: a field without a frame that lies exactly on the white strip beside the ball. It is an ordinary input field of
//! Windows, so that every input method works in it. It has the focus as long as it is there, and gives it back afterwards. It begins short,
//! gets long once most of that is used, and then gets one line more at a time; the strip around it follows.
use anyhow::{Context, Result};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use crate::ime_ptt::{Session as PttSession, Settle, Poll, InjectedChord};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Controls::{EM_GETFIRSTVISIBLELINE, EM_GETLINECOUNT, EM_LINESCROLL, EM_SETRECTNP, EM_REPLACESEL};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

mod draft;
pub use draft::DraftEvent;
use draft::DraftState;

/// How many are open. What is typed into it is not the user taking over, and the work does not go on beside it.
static OPEN: AtomicU32 = AtomicU32::new(0);

pub fn is_open() -> bool {
    OPEN.load(Ordering::Relaxed) > 0
}

/// The window of the one that is open, and whether the menu of the ball has the focus at the moment.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static MENU: AtomicBool = AtomicBool::new(false);
static PERSISTENT: AtomicIsize = AtomicIsize::new(0);

pub fn persistent_open() -> bool { PERSISTENT.load(Ordering::Acquire) != 0 }
pub fn is_focused() -> bool {
    let h = WINDOW.load(Ordering::Relaxed);
    h != 0 && unsafe { GetForegroundWindow().0 as isize == h }
}
/// To that window: the user is back from the menu, or (0) has turned to something else there.
const BACK: u32 = WM_APP + 1;
const DEDICATE: u32 = WM_APP + 2;
const PTT_TICK: usize = 2;

/// The menu of the ball opens. It takes the focus, but what the user has typed so far stays where it is.
pub fn menu_opens() {
    MENU.store(true, Ordering::Relaxed);
}

/// The menu is gone. `menu`: the window that had the focus for it.
pub fn menu_closed(menu: HWND, picked: bool) {
    MENU.store(false, Ordering::Relaxed);
    let h = WINDOW.load(Ordering::Relaxed);
    if h != 0 {
        // whoever has closed it with a click on another program is there now
        let front = unsafe { GetForegroundWindow() };
        back(h, !picked && [menu.0 as isize, h].contains(&(front.0 as isize)));
    }
}

fn back(window: isize, yes: bool) {
    let _ = unsafe { PostMessageW(Some(HWND(window as *mut _)), BACK, WPARAM(yes as usize), LPARAM(0)) };
}

/// Whether what is seen there is a menu.
pub fn menu_at(x: i32, y: i32) -> bool {
    let mut name = [0u16; 16];
    let n = unsafe { GetClassNameW(WindowFromPoint(POINT { x, y }), &mut name) };
    String::from_utf16_lossy(&name[..n.max(0) as usize]) == "#32768"
}

/// The strip needs this long until there is room for the first letters.
const APPEARS_MS: u32 = 110;
const APPEAR: usize = 1;
// After the first real native EDIT paint, give the message queue another turn.
const PTT_AFTER_PAINT: std::time::Duration = std::time::Duration::from_millis(25);
/// So much of the short field may be used before it gets long, and so little of it has to be left before it gets short again.
const FULL: f32 = 0.67;
const EMPTY: f32 = 0.45;

/// How much room the text needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    pub long: bool,
    pub rows: u32,
    /// Height of one line in pixels.
    pub row: i32,
}

/// How wide the text is in pixels, short and long, and how many lines there are before it scrolls.
#[derive(Clone, Copy)]
pub struct Sizes {
    pub short: i32,
    pub long: i32,
    pub rows: u32,
}

impl Sizes {
    fn wide(&self, long: bool) -> i32 {
        if long { self.long } else { self.short }
    }

    /// Whether the text gets the long field. `widest`: its widest line, if nothing was wrapped.
    fn long(&self, widest: i32, several: bool, was: bool) -> bool {
        several || widest as f32 > self.short as f32 * if was { EMPTY } else { FULL }
    }
}

/// What is heard from it.
pub enum Said {
    Room(Room),
    /// Enter was pressed; or None: the user does not want it any more.
    Line(Option<String>),
}

struct Inner {
    edit: HWND,
    letters: HFONT,
    hint: Vec<u16>,
    sizes: Sizes,
    on: Rc<dyn Fn(Said)>,
    drafts: Option<Rc<dyn Fn(DraftEvent)>>,
    persistent: Cell<bool>,
    draft: RefCell<DraftState>,
    ptt: Option<Arc<PttSession>>,
    revision: Cell<u64>,
    // PTT alone gates sending on the successful opacity transition and native paint.
    appeared: Cell<bool>,
    appearance_failed: Cell<bool>,
    first_paint: Cell<Option<(std::time::Instant,u64)>>,
}

impl Inner {
    // Drop the borrow before the callback: Windows messages can re-enter this thread.
    fn observe(&self, event: impl FnOnce(&mut DraftState) -> Option<DraftEvent>) {
        if let Some(on) = &self.drafts {
            let event = event(&mut self.draft.borrow_mut());
            if let Some(event) = event {
                on(event);
            }
        }
    }

    unsafe fn changed(&self) {
        if self.drafts.is_some() && !COMPOSES.get() {
            // Reading the native field can re-enter; do it outside the state borrow.
            let now = unsafe { text(self.edit) };
            self.observe(|d| d.changed(now));
            if self.ptt.is_some() { self.revision.set(self.revision.get().wrapping_add(1)); }
        }
    }
}

thread_local! {
    static BRUSH: Cell<HBRUSH> = const { Cell::new(HBRUSH(std::ptr::null_mut())) };
    static INNER: RefCell<Option<Rc<Inner>>> = const { RefCell::new(None) };
    static ROOM: Cell<Room> = const { Cell::new(Room { long: false, rows: 1, row: 0 }) };
    /// An input method shows its letters where the hint would be.
    static COMPOSES: Cell<bool> = const { Cell::new(false) };
    static BLANK: Cell<bool> = const { Cell::new(true) };
    /// What the input field of Windows does by itself.
    static USUAL: Cell<WNDPROC> = const { Cell::new(None) };
}

// the borrow is over before anything else is called: Windows calls back into this thread at any time
fn inner() -> Option<Rc<Inner>> {
    INNER.with_borrow(|i| i.clone())
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_CTLCOLOREDIT => {
                let dc = HDC(w.0 as *mut _);
                SetTextColor(dc, COLORREF(0x2D2522));
                SetBkColor(dc, COLORREF(0xFFFFFF));
                LRESULT(BRUSH.get().0 as isize)
            }
            // before it is drawn anew
            WM_COMMAND if (w.0 >> 16) as u32 == EN_UPDATE => {
                if let Some(i) = inner() {
                    fit(&i);
                }
                LRESULT(0)
            }
            // Only our own EDIT may supply draft snapshots.
            WM_COMMAND if (w.0 >> 16) as u32 == EN_CHANGE => {
                if let Some(i) = inner() && l.0 == i.edit.0 as isize {
                    i.changed();
                }
                LRESULT(0)
            }
            WM_TIMER if w.0 == APPEAR => {
                let _ = KillTimer(Some(h), APPEAR);
                let shown=SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA).is_ok();
                if let Some(i)=inner() && i.ptt.is_some() {
                    let visible=shown && ptt_visible(h,i.edit);
                    i.appeared.set(visible);
                    i.appearance_failed.set(!visible);
                    if visible {
                        // A true invalid region is necessary: a synthetic WM_PAINT
                        // without damage cannot satisfy the gate.
                        let _=InvalidateRect(Some(i.edit),None,true);
                        let _=UpdateWindow(i.edit);
                    }
                }
                LRESULT(0)
            }
            WM_ACTIVATE if inner().is_some_and(|i| i.persistent.get()) => {
                if let Some(i) = inner() { i.observe(|_| Some(DraftEvent::Focus(w.0 as u32 & 0xFFFF != WA_INACTIVE))); }
                LRESULT(0)
            }
            WM_ACTIVATE if w.0 as u32 & 0xFFFF == WA_INACTIVE && MENU.load(Ordering::Relaxed) => LRESULT(0),
            DEDICATE => {
                if let Some(i) = inner() {
                    i.persistent.set(true);
                    PERSISTENT.store(h.0 as isize, Ordering::Release);
                    if SetForegroundWindow(h).as_bool() || GetForegroundWindow() == h { let _ = SetFocus(Some(i.edit)); }
                    i.observe(|_| Some(DraftEvent::Focus(GetForegroundWindow() == h)));
                }
                LRESULT(0)
            }
            BACK => {
                match inner() {
                    Some(i) if w.0 != 0 && (SetForegroundWindow(h).as_bool() || GetForegroundWindow() == h) => drop(SetFocus(Some(i.edit))),
                    Some(i) if i.persistent.get() => {},
                    _ => PostQuitMessage(0),
                }
                LRESULT(0)
            }
            // the user has turned to something else
            WM_ACTIVATE if w.0 as u32 & 0xFFFF == WA_INACTIVE => {
                if !inner().is_some_and(|i| i.persistent.get()) { PostQuitMessage(0); }
                LRESULT(0)
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}

/// The input field, with a hint as long as it is empty. Windows has one of its own only for a single line.
unsafe extern "system" fn edit_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_IME_STARTCOMPOSITION => {
                COMPOSES.set(true);
                if let Some(i) = inner() {
                    i.observe(|d| d.composing(true));
                }
                let _ = InvalidateRect(Some(h), None, true);
            }
            WM_MOUSEWHEEL => {
                let lines = if (w.0 >> 16) as i16 > 0 { -1 } else { 1 };
                SendMessageW(h, EM_LINESCROLL, None, Some(LPARAM(lines)));
                return LRESULT(0);
            }
            _ => {}
        }
        // Sample damage before the native procedure validates it. The first
        // qualifying paint is recorded only after the native field was drawn.
        let damaged=m==WM_PAINT && inner().is_some_and(|i|i.ptt.is_some() && i.appeared.get())
            && GetUpdateRect(h,None,false).as_bool();
        let r = CallWindowProcW(USUAL.get(), h, m, w, l);
        if m == WM_IME_ENDCOMPOSITION {
            // Suppress any synchronous EN_CHANGE until the native EDIT has handled END.
            COMPOSES.set(false);
            if let Some(i) = inner() {
                i.observe(|d| d.composing(false));
                i.changed();
            }
            let _ = InvalidateRect(Some(h), None, true);
        }
        // Multiline EDIT may not send EN_CHANGE for WM_SETTEXT (an IME may rewrite the whole draft).
        if matches!(m, WM_SETTEXT | EM_REPLACESEL) && let Some(i) = inner() {
            fit(&i);
            i.changed();
        }
        if m == WM_PAINT
            && !COMPOSES.get()
            && GetWindowTextLengthW(h) == 0
            && let Some(i) = inner()
        {
            let _ = HideCaret(Some(h));
            let dc = GetDC(Some(h));
            let before = SelectObject(dc, i.letters.into());
            SetTextColor(dc, COLORREF(0x968D8A));
            SetBkMode(dc, TRANSPARENT);
            let _ = TextOutW(dc, 0, 0, &i.hint);
            SelectObject(dc, before);
            ReleaseDC(Some(h), dc);
            let _ = ShowCaret(Some(h));
        }
        if damaged && let Some(i)=inner() && i.ptt.is_some() && i.appeared.get()
            && i.first_paint.get().is_none() && ptt_visible(GetAncestor(h,GA_ROOT),h) {
            i.first_paint.set(Some((std::time::Instant::now(),i.ptt.as_ref().unwrap().age().as_millis() as u64)));
        }
        r
    }
}

unsafe fn text(edit: HWND) -> String {
    unsafe {
        let mut b = vec![0u16; GetWindowTextLengthW(edit) as usize + 1];
        let n = GetWindowTextW(edit, &mut b);
        String::from_utf16_lossy(&b[..n as usize]).replace("\r\n", "\n")
    }
}

/// Give the text the room it needs now, and say so if that is not what it had.
unsafe fn fit(i: &Inner) {
    unsafe {
        let (now, was) = (text(i.edit), ROOM.get());
        if BLANK.replace(now.is_empty()) != now.is_empty() {
            let _ = InvalidateRect(Some(i.edit), None, true);
        }
        let dc = GetDC(Some(i.edit));
        let before = SelectObject(dc, i.letters.into());
        let wide = |line: &str| {
            let (line, mut s) = (line.encode_utf16().collect::<Vec<_>>(), SIZE::default());
            if !line.is_empty() {
                let _ = GetTextExtentPoint32W(dc, &line, &mut s);
            }
            s.cx
        };
        let widest = now.split('\n').map(wide).max().unwrap_or(0);
        SelectObject(dc, before);
        ReleaseDC(Some(i.edit), dc);
        let long = i.sizes.long(widest, now.contains('\n'), was.long);
        // how many lines there are depends on how wide it is
        if long != was.long {
            place(i, Room { long, ..was });
        }
        let lines = SendMessageW(i.edit, EM_GETLINECOUNT, None, None).0 as u32;
        let room = Room { long, rows: lines.clamp(1, i.sizes.rows), row: was.row };
        if room != was {
            ROOM.set(room);
            place(i, room);
            (i.on)(Said::Room(room));
        }
        // it had scrolled before there was room for the new line
        let first = SendMessageW(i.edit, EM_GETFIRSTVISIBLELINE, None, None).0;
        if lines <= room.rows && first > 0 {
            SendMessageW(i.edit, EM_LINESCROLL, None, Some(LPARAM(-first)));
        }
    }
}

unsafe fn place(i: &Inner, r: Room) {
    let (w, h) = (i.sizes.wide(r.long), r.rows as i32 * r.row);
    unsafe {
        let _ = SetWindowPos(i.edit, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        // no margins
        let all = RECT { left: 0, top: 0, right: w, bottom: h };
        SendMessageW(i.edit, EM_SETRECTNP, None, Some(LPARAM(&raw const all as isize)));
    }
}

/// The open field. It goes when this goes.
pub struct TypeBox {
    thread: u32,
    window: isize,
    at: Cell<[i32; 4]>,
}

impl TypeBox {
    /// The user has pressed beside the text: they are still here.
    pub fn focus(&self) {
        back(self.window, true);
    }

    /// Promote an existing ordinary box in place, without losing its contents.
    pub fn dedicate(&self) {
        let _ = unsafe { PostMessageW(Some(HWND(self.window as *mut _)), DEDICATE, WPARAM(0), LPARAM(0)) };
    }

    /// What is to be seen of it now: x0, y0, x1, y1 on the desktop.
    pub fn show(&self, area: [i32; 4]) {
        if self.at.replace(area) != area {
            let [x0, y0, x1, y1] = area;
            // it belongs to another thread, and nobody waits for that one
            let _ = unsafe { SetWindowPos(HWND(self.window as *mut _), None, x0, y0, (x1 - x0).max(1), (y1 - y0).max(1), SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS) };
        }
    }
}

impl Drop for TypeBox {
    fn drop(&mut self) {
        let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }
}

/// `at`: its top left corner on the desktop. `font`: in pixels. `hint` is there until something is typed.
pub fn open(at: (i32, i32), sizes: Sizes, font: f32, hint: &str, on: impl Fn(Said) + Send + 'static) -> Result<(TypeBox, Room)> {
    open_impl(at, sizes, font, hint, on, None, false, None)
}

/// Opt-in local observer. Callback runs on the input-box UI thread; it must not block.
/// This does not read candidate data, or type into another program.
#[allow(dead_code)]
pub fn open_observed(at: (i32, i32), sizes: Sizes, font: f32, hint: &str, on: impl Fn(Said) + Send + 'static, drafts: impl Fn(DraftEvent) + Send + 'static) -> Result<(TypeBox, Room)> {
    open_impl(at, sizes, font, hint, on, Some(Box::new(drafts)), false, None)
}

pub fn open_draft(at: (i32, i32), sizes: Sizes, font: f32, hint: &str, on: impl Fn(Said) + Send + 'static, drafts: impl Fn(DraftEvent) + Send + 'static) -> Result<(TypeBox, Room)> {
    open_impl(at, sizes, font, hint, on, Some(Box::new(drafts)), true, None)
}

pub fn open_ptt(at: (i32, i32), sizes: Sizes, font: f32, hint: &str, on: impl Fn(Said) + Send + 'static, drafts: impl Fn(DraftEvent) + Send + 'static, ptt: Arc<PttSession>) -> Result<(TypeBox, Room)> {
    open_impl(at, sizes, font, hint, on, Some(Box::new(drafts)), true, Some(ptt))
}

fn open_impl(at: (i32, i32), sizes: Sizes, font: f32, hint: &str, on: impl Fn(Said) + Send + 'static, drafts: Option<Box<dyn Fn(DraftEvent) + Send>>, persistent: bool, ptt: Option<Arc<PttSession>>) -> Result<(TypeBox, Room)> {
    let (tx, rx) = std::sync::mpsc::channel();
    let hint = hint.encode_utf16().collect();
    #[cfg(test)]
    let test_desktop = TEST_DESKTOP.get();
    #[cfg(test)]
    let test_ptt_focus = TEST_PTT_FOCUS.with_borrow(|x|x.clone());
    #[cfg(test)]
    let test_ptt_held = TEST_PTT_HELD.with_borrow(|x| x.clone());
    std::thread::spawn(move || {
        #[cfg(test)]
        if test_desktop != 0 {
            use windows::Win32::System::StationsAndDesktops::{HDESK, SetThreadDesktop};
            if unsafe { SetThreadDesktop(HDESK(test_desktop as *mut _)) }.is_err() {
                let _ = tx.send(Err(anyhow::anyhow!("could not attach the isolated test desktop")));
                return;
            }
            TEST_DESKTOP.set(test_desktop);
            TEST_PTT_FOCUS.set(test_ptt_focus);
            TEST_PTT_HELD.set(test_ptt_held);
        }
        if ptt.as_ref().is_some_and(|r| !r.pending()) { let _ = tx.send(Err(anyhow::anyhow!("ptt request canceled"))); return; }
        let before = unsafe { GetForegroundWindow() };
        let on: Rc<dyn Fn(Said)> = Rc::new(on);
        let drafts = drafts.map(|f| -> Rc<dyn Fn(DraftEvent)> { Rc::new(f) });
        let made = unsafe { make(at, sizes, font, hint, on.clone(), drafts, persistent, ptt.clone()) };
        let ok = made.as_ref().map(|h| (TypeBox { thread: unsafe { GetCurrentThreadId() }, window: h.0 as isize, at: Cell::default() }, ROOM.get())).map_err(|e| anyhow::anyhow!("{e:#}"));
        if let Ok(hwnd) = &made {
            OPEN.fetch_add(1, Ordering::Relaxed);
            WINDOW.store(hwnd.0 as isize, Ordering::Relaxed);
            if persistent { PERSISTENT.store(hwnd.0 as isize, Ordering::Release); }
        }
        let _ = tx.send(ok);
        let (Ok(hwnd), Some(i)) = (made, inner()) else { if let Some(r) = ptt { r.cancel(); } return };
        let mut chord = None;
        let mut focus_ms = 0;
        let line = unsafe {
            if let Some(r) = &i.ptt {
                if r.pending() && ptt_down(r) {
                    let _ = SetForegroundWindow(hwnd);
                    if GetForegroundWindow() == hwnd { let _ = SetFocus(Some(i.edit)); }
                    // The consumed trigger does not reach the normal Windows
                    // hotkey queue. Reuse the ordinary text-box activation
                    // attempt only for this still-held explicit user action;
                    // it sends no mouse click/movement, and actual focus is
                    // still required below. Never do this in isolated tests.
                    #[cfg(not(test))]
                    if r.pending() && ptt_down(r) && !ptt_focused(hwnd,i.edit) { focus(hwnd,i.edit); }
                }
                let focused = ptt_focused(hwnd, i.edit);
                focus_ms=r.age().as_millis() as u64;
                i.observe(|_| Some(DraftEvent::Focus(focused)));
                // Give the native EDIT message pump a short turn to process focus
                // and IME context activation before sending the same batch as RustMote.
                let reason = if !focused { Some(("聚焦失败","Focus failed")) }
                    else if !ptt_down(r) { Some(("触发键已松开·需长按","Trigger released · hold key")) }
                    else if !r.pending() { Some(("启动已取消","Start canceled")) }
                    else if SetTimer(Some(hwnd), PTT_TICK, 40, None) == 0 { Some(("计时器失败","Timer failed")) }
                    else { None };
                if let Some((zh,en)) = reason {
                    i.observe(|_| Some(DraftEvent::PttFailed(zh,en,focus_ms,None)));
                    r.cancel();
                }
            } else if persistent {
                let _ = SetForegroundWindow(hwnd);
                if GetForegroundWindow() == hwnd { let _ = SetFocus(Some(i.edit)); }
                i.observe(|_| Some(DraftEvent::Focus(GetForegroundWindow() == hwnd)));
            } else { focus(hwnd, i.edit); }
            if i.ptt.as_ref().is_some_and(|r| r.cancelled()) { None } else { serve(i.edit, &mut chord, focus_ms) }
        };
        // Release only our successfully injected keys, before restoring old focus.
        drop(chord.take());
        unsafe {
            // only if nobody else has taken it in the meantime
            if GetForegroundWindow() == hwnd && !before.is_invalid() {
                let _ = SetForegroundWindow(before);
            }
            INNER.set(None);
            // another one may be open by now
            let _ = WINDOW.compare_exchange(hwnd.0 as isize, 0, Ordering::Relaxed, Ordering::Relaxed);
            let _ = PERSISTENT.compare_exchange(hwnd.0 as isize, 0, Ordering::AcqRel, Ordering::Acquire);
            let _ = DestroyWindow(hwnd);
            let _ = DeleteObject(i.letters.into());
            let _ = DeleteObject(BRUSH.take().into());
        }
        OPEN.fetch_sub(1, Ordering::Relaxed);
        if let Some(r) = &i.ptt { if line.is_none() { r.cancel(); } }
        i.observe(|d| d.finish(line.clone()));
        on(Said::Line(line));
    });
    rx.recv().context("输入框的线程退出")?
}

unsafe fn make((x, y): (i32, i32), sizes: Sizes, font: f32, hint: Vec<u16>, on: Rc<dyn Fn(Said)>, drafts: Option<Rc<dyn Fn(DraftEvent)>>, persistent: bool, ptt: Option<Arc<PttSession>>) -> Result<HWND> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let class = w!("sayhand line");
        BRUSH.set(CreateSolidBrush(COLORREF(0xFFFFFF)));
        // registering twice is harmless
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: class, hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0), hCursor: LoadCursorW(None, IDC_IBEAM)?, ..Default::default() });
        let letters = CreateFontW(-(font.round() as i32), 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Microsoft YaHei UI"));
        let row = {
            let (dc, mut m) = (GetDC(None), TEXTMETRICW::default());
            let before = SelectObject(dc, letters.into());
            let _ = GetTextMetricsW(dc, &mut m);
            SelectObject(dc, before);
            ReleaseDC(None, dc);
            m.tmHeight.max(1)
        };
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED;
        let hwnd = CreateWindowExW(ex, class, w!("SayHand"), WS_POPUP | WS_CLIPCHILDREN, x, y, sizes.short, row, None, None, Some(module.into()), None)?;
        // the model never sees what is only for us
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA)?;
        let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32);
        let edit = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), None, style, 0, 0, sizes.short, row, Some(hwnd), None, Some(module.into()), None)?;
        SendMessageW(edit, WM_SETFONT, Some(WPARAM(letters.0 as usize)), Some(LPARAM(0)));
        let usual = SetWindowLongPtrW(edit, GWLP_WNDPROC, edit_proc as *const () as isize);
        USUAL.set(std::mem::transmute::<isize, WNDPROC>(usual));
        let i = Rc::new(Inner { edit, letters, hint, sizes, on, drafts, persistent: Cell::new(persistent), draft: RefCell::default(), ptt, revision: Cell::new(0), appeared: Cell::new(false), appearance_failed: Cell::new(false), first_paint: Cell::new(None) });
        ROOM.set(Room { long: false, rows: 1, row });
        place(&i, ROOM.get());
        INNER.set(Some(i));
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), APPEAR, APPEARS_MS, None);
        Ok(hwnd)
    }
}

unsafe fn focus(hwnd: HWND, edit: HWND) {
    unsafe {
        // Windows gives the focus only to whoever has had the last input
        SendInput(&[INPUT { r#type: INPUT_MOUSE, ..Default::default() }], size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(edit));
    }
}

fn ptt_down(session:&PttSession) -> bool {
    #[cfg(test)]
    if TEST_DESKTOP.get()!=0 { if let Some(v)=TEST_PTT_HELD.with_borrow(|h|h.clone()) { return v.load(Ordering::Acquire); } }
    session.trigger_state()==Some(true)
}
fn ptt_modifiers_clear() -> bool {
    #[cfg(test)]
    if TEST_DESKTOP.get()!=0 && TEST_PTT_HELD.with_borrow(|h| h.is_some()) { return true; }
    crate::ime_ptt::modifiers_clear()
}

fn ptt_focused(parent: HWND, edit: HWND) -> bool {
    // The test override is available only in the explicitly isolated desktop.
    #[cfg(test)]
    if TEST_DESKTOP.get()!=0 { if let Some(focus)=TEST_PTT_FOCUS.with_borrow(|h|h.clone()) { return focus.load(Ordering::Acquire); } }
    unsafe { GetForegroundWindow() == parent && GetFocus() == edit }
}

fn ptt_visible(parent:HWND,edit:HWND)->bool {
    unsafe {
        let mut alpha=0u8;
        IsWindowVisible(parent).as_bool() && IsWindowVisible(edit).as_bool() &&
            GetLayeredWindowAttributes(parent,None,Some(&mut alpha),None).is_ok() && alpha==255
    }
}

enum StartFailure { Focus, Released, Modifiers, NotVisible, Send(usize) }
fn start_injection(parent:isize,field:isize,editor_thread:u32,session:&PttSession)->Result<InjectedChord,StartFailure> {
    let focused=|| unsafe {
        let mut info=GUITHREADINFO {cbSize:std::mem::size_of::<GUITHREADINFO>() as u32,..Default::default()};
        GetForegroundWindow()==HWND(parent as *mut _) &&
            GetGUIThreadInfo(editor_thread,&mut info).is_ok() &&
            info.hwndFocus==HWND(field as *mut _)
    };
    if !session.pending() || session.trigger_state()!=Some(true) {return Err(StartFailure::Released);}
    if !focused(){return Err(StartFailure::Focus);}
    if !ptt_visible(HWND(parent as *mut _),HWND(field as *mut _)){return Err(StartFailure::NotVisible);}
    if !crate::ime_ptt::modifiers_clear(){return Err(StartFailure::Modifiers);}
    if !session.pending() || session.trigger_state()!=Some(true) {return Err(StartFailure::Released);}
    if !focused(){return Err(StartFailure::Focus);}
    if !ptt_visible(HWND(parent as *mut _),HWND(field as *mut _)){return Err(StartFailure::NotVisible);}
    InjectedChord::start(false).map_err(StartFailure::Send)
}

/// Until Enter or Esc is pressed, or the window is told to go. Enter together with Shift begins a new line.
unsafe fn serve(edit: HWND, chord: &mut Option<InjectedChord>, focus_ms: u64) -> Option<String> {
    let mut m = MSG::default();
    // The EDIT thread pumps messages while the dedicated worker sends down.
    // Once returned, the small RAII chord guard still owns exactly the sent keys.
    let mut pending_injection: Option<std::sync::mpsc::Receiver<Result<(InjectedChord,u64), StartFailure>>> = None;
    let mut settle = Settle::default();
    let mut waiting = false;
    let mut last_tick = std::time::Instant::now();
    unsafe {
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            if let Some(i) = inner() && let Some(ptt) = &i.ptt {
                if ptt.cancelled() || ptt.trigger_state().is_none() { ptt.cancel(); return None; }
                if m.message == WM_TIMER && m.wParam.0 == PTT_TICK {
                    let h = HWND(WINDOW.load(Ordering::Relaxed) as *mut _);
                    // Only this EDIT's thread checks focus and snapshots. No external
                    // text is read. A lost focus cancels automation rather than guessing.
                    let focused = ptt_focused(h, edit);
                    let now = std::time::Instant::now();
                    if chord.is_none() && !ptt.ending() {
                        let inject_ms;
                        if let Some(rx)=&pending_injection {
                            match rx.try_recv() {
                                Ok(Ok((c,ms))) => { *chord=Some(c); inject_ms=ms; },
                                Ok(Err(failure)) => {
                                    let (zh,en,count)=match failure {
                                        StartFailure::Focus => ("聚焦失败","Focus failed",None),
                                        StartFailure::Released => ("触发键已松开·需长按","Trigger released · hold key",None),
                                        StartFailure::Modifiers => ("修饰键占用","Modifier held",None),
                                        StartFailure::NotVisible => ("输入框未显示","Editor not visible",None),
                                        StartFailure::Send(n) => ("快捷键送入失败","Shortcut send failed",Some(n)),
                                    };
                                    i.observe(|_| Some(DraftEvent::PttFailed(zh,en,ptt.age().as_millis() as u64,count)));
                                    ptt.cancel();return None;
                                }
                                Err(std::sync::mpsc::TryRecvError::Empty) if focused && ptt.pending() && ptt_down(ptt) => continue,
                                _ => { ptt.cancel();return None; }
                            }
                            pending_injection=None;
                        } else {
                        let reason = if !focused { Some(("聚焦失败","Focus failed")) }
                            else if i.appearance_failed.get() { Some(("输入框显示失败","Editor appearance failed")) }
                            else if !ptt_down(ptt) { Some(("触发键已松开·需长按","Trigger released · hold key")) }
                            else if !ptt.pending() {
                                if !i.appeared.get() { Some(("等待显示超时","Editor appearance timed out")) }
                                else if i.first_paint.get().is_none() { Some(("等待绘制超时","Editor paint timed out")) }
                                else { Some(("启动已取消","Start canceled")) }
                            }
                            else if !ptt_modifiers_clear() { Some(("修饰键占用","Modifier held")) }
                            else if !ptt_focused(h,edit) { Some(("聚焦失败","Focus failed")) }
                            else { None };
                        if let Some((zh,en)) = reason {
                            i.observe(|_| Some(DraftEvent::PttFailed(zh,en,ptt.age().as_millis() as u64,None)));
                            ptt.cancel(); return None;
                        }
                        // The ordinary 110ms appearance animation is untouched.
                        // A real paint, not a sleep or a visibility style alone,
                        // authorizes this PTT; check it before spawning the worker.
                        if !i.appeared.get() || i.first_paint.get().is_none_or(|(paint,_)|paint.elapsed()<PTT_AFTER_PAINT) {
                            continue;
                        }
                        if !ptt_visible(h,edit) {
                            i.observe(|_| Some(DraftEvent::PttFailed("输入框未显示","Editor not visible",ptt.age().as_millis() as u64,None)));
                            ptt.cancel();return None;
                        }
                        let (tx,rx)=std::sync::mpsc::channel();
                        let (parent,field,editor_thread)=(h.0 as isize,edit.0 as isize,GetCurrentThreadId());
                        let session=ptt.clone();
                        // Tests use the isolated EDIT's controllable focus/hold seam,
                        // never SendInput. Production makes a fresh cross-thread check.
                        let simulated=cfg!(test);
                        if std::thread::Builder::new().spawn(move || {
                            let outcome=if simulated { InjectedChord::start(true).map_err(StartFailure::Send) }
                                else { start_injection(parent,field,editor_thread,&session) };
                            let _=tx.send(outcome.map(|guard|(guard,session.age().as_millis() as u64))); // dropped receiver releases any owned chord
                        }).is_err() { ptt.cancel();return None; }
                        pending_injection=Some(rx);
                        if SetTimer(Some(h),PTT_TICK,20,None)==0 { ptt.cancel();return None; }
                        continue;
                        }
                        let still_focused=ptt_focused(h,edit);
                        if !ptt_visible(h,edit) || !ptt_down(ptt) || !ptt.ready(h.0 as usize,still_focused) || SetTimer(Some(h),PTT_TICK,20,None)==0 {
                            let (zh,en)=if !still_focused { ("发键后失焦","Focus lost after send") } else { ("发键后取消","Canceled after send") };
                            i.observe(|_| Some(DraftEvent::PttFailed(zh,en,inject_ms,Some(2))));
                            ptt.cancel(); return None;
                        }
                        let paint_ms=i.first_paint.get().expect("PTT paint gate").1;
                        println!("IME PTT: focus={focus_ms}ms, paint={paint_ms}ms, shortcut={inject_ms}ms, inserted=2/2");
                        i.observe(|_| Some(DraftEvent::PttStarted(focus_ms,paint_ms,inject_ms)));
                        last_tick=std::time::Instant::now();
                        continue;
                    }
                    if !focused {
                        i.observe(|_| Some(DraftEvent::PttFailed("听写阶段失焦","Focus lost during dictation",ptt.age().as_millis() as u64,Some(2))));
                        ptt.cancel(); return None;
                    }
                    if now.duration_since(last_tick) > std::time::Duration::from_secs(1) || (!ptt.ending() && ptt.age() >= crate::ime_ptt::HOLD_LIMIT) {
                        ptt.cancel(); return None;
                    }
                    last_tick = now;
                    if !ptt.ending() && !ptt_down(ptt) {
                        if ptt.trigger_state().is_none() { ptt.cancel(); return None; }
                        // A release transitions once; zero return after cancellation
                        // never creates another release or submit. Real focus was checked above.
                        if !chord.as_mut().is_some_and(|c| c.release()) || !ptt.end() { ptt.cancel(); return None; }
                        drop(chord.take());
                    }
                    if ptt.ending() {
                        if !waiting { waiting = true; i.observe(|_| Some(DraftEvent::PttWaiting)); }
                        match settle.tick(std::time::Instant::now(), focused, COMPOSES.get(), i.revision.get(), text(edit)) {
                            Poll::Wait => {},
                            Poll::Cancel => { ptt.cancel(); return None; },
                            Poll::Submit(line) => {
                                // Recheck actual HWND, EDIT focus, and composition immediately before claiming.
                                if ptt_focused(h, edit) && !COMPOSES.get() && ptt.claim() { return Some(line); }
                                ptt.cancel(); return None;
                            }
                        }
                    }
                    continue;
                }
            }
            // while an input method is at work it gets these keys, and they come under another name
            if m.message == WM_KEYDOWN && m.hwnd == edit && !COMPOSES.get() {
                let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                // Test-only modifier marker on a message posted to our isolated EDIT.
                // No keyboard injection and no production alternate submit path.
                #[cfg(test)]
                let ctrl = ctrl || m.lParam.0 == TEST_CTRL_ENTER;
                match VIRTUAL_KEY(m.wParam.0 as u16) {
                    VK_ESCAPE => { if let Some(i)=inner() && let Some(s)=&i.ptt {s.cancel();} return None; },
                    VK_RETURN if !inner().is_some_and(|i| i.ptt.is_some()) && submit_key(inner().is_some_and(|i| i.persistent.get()), ctrl, GetKeyState(VK_SHIFT.0 as i32) < 0, COMPOSES.get()) => {
                        let line = text(edit).trim().to_string();
                        if !line.is_empty() {
                            return Some(line);
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    None
}

#[cfg(test)]
thread_local! { static TEST_DESKTOP: Cell<isize> = const { Cell::new(0) }; static TEST_PTT_FOCUS: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) }; static TEST_PTT_HELD: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) }; }

#[cfg(test)]
const TEST_CTRL_ENTER: isize = 0x5348_7E11;

fn submit_key(persistent: bool, ctrl: bool, shift: bool, composing: bool) -> bool {
    !composing && !shift && (!persistent || ctrl)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedicated_requires_ctrl_enter_and_never_submits_candidate() {
        assert!(!submit_key(true, false, false, false));
        assert!(submit_key(true, true, false, false));
        assert!(!submit_key(true, true, false, true));
        assert!(!submit_key(true, true, true, false));
        assert!(submit_key(false, false, false, false));
    }

    /// Real EDIT messages, only on a private Windows desktop. No IME process,
    /// microphone, SendInput, ASR or model. Synthetic composition events exercise
    /// the editor subclass and message loop, not a particular third-party IME.
    #[test]
    #[ignore]
    fn native_dedicated_draft_rewrite_focus_and_submit() {
        std::thread::spawn(|| unsafe {
            use windows::Win32::System::StationsAndDesktops::*;
            let desktop = CreateDesktopW(w!("sayhand-draft-message-test"), None, None, DESKTOP_CONTROL_FLAGS(0), GENERIC_ALL.0, None).unwrap();
            SetThreadDesktop(desktop).unwrap();
            TEST_DESKTOP.set(desktop.0 as isize);
            let (events, rx) = std::sync::mpsc::channel();
            let (field, _) = open_draft((10, 10), Sizes {short: 112,long:290,rows:5},14.0,"test", |_| {}, move |e| { let _ = events.send(e); }).unwrap();
            let actual = GetThreadDesktop(field.thread).unwrap();
            let name = |d: HDESK| {
                let mut n = [0u16; 64];
                GetUserObjectInformationW(HANDLE(d.0), UOI_NAME, Some(n.as_mut_ptr().cast()), 128, None).unwrap();
                String::from_utf16_lossy(&n[..n.iter().position(|&x| x == 0).unwrap_or(n.len())])
            };
            assert_eq!(name(actual), name(desktop));
            assert_ne!(name(actual), "Default");
            let h = HWND(field.window as *mut _);
            let e = FindWindowExW(Some(h), None, w!("EDIT"), None).unwrap();
            let replace = |text: windows::core::PCWSTR| { SendMessageW(e, WM_SETTEXT, None, Some(LPARAM(text.0 as isize))); };
            let next_draft = |expected: &str| {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
                loop {
                    let event = rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now())).unwrap();
                    assert!(!matches!(event, DraftEvent::Submitted(_) | DraftEvent::Canceled));
                    if matches!(event, DraftEvent::Draft(ref t) if t == expected) { break; }
                }
            };
            replace(w!("查明天"));
            next_draft("查明天");
            SendMessageW(h, WM_ACTIVATE, Some(WPARAM(WA_INACTIVE as usize)), None);
            assert!(is_open() && persistent_open());
            replace(w!("查询明日"));
            next_draft("查询明日");
            field.dedicate(); // same field, no duplication
            assert_eq!(FindWindowExW(Some(h), None, w!("EDIT"), None).unwrap(), e);
            SendMessageW(e, WM_IME_STARTCOMPOSITION, None, None);
            PostMessageW(Some(e), WM_KEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(TEST_CTRL_ENTER)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert!(is_open(), "candidate confirmation is not task submission");
            SendMessageW(e, WM_IME_ENDCOMPOSITION, None, None);
            replace(w!("最后全文"));
            next_draft("最后全文");
            // Ordinary Enter is left to the native field.
            PostMessageW(Some(e), WM_KEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(0)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert!(is_open());
            replace(w!("最终整理文本"));
            next_draft("最终整理文本");
            PostMessageW(Some(e), WM_KEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(TEST_CTRL_ENTER)).unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                match rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now())).unwrap() {
                    DraftEvent::Submitted(x) => { assert_eq!(x, "最终整理文本"); break; }
                    DraftEvent::Canceled => panic!("unexpected cancellation"),
                    _ => {}
                }
            }
            assert!(rx.try_iter().all(|e| !matches!(e, DraftEvent::Submitted(_))));
            drop(field);
        }).join().unwrap();
    }

    /// Private desktop, real EDIT windows/messages, synthetic focus states.
    /// No foreground injection, real keyboard, microphone or model.
    #[test]
    #[ignore]
    fn native_ime_ptt_editor_messages() {
        std::thread::spawn(|| unsafe {
            use windows::Win32::System::StationsAndDesktops::*;
            use std::time::{Duration,Instant};
            let desktop = CreateDesktopW(w!("sayhand-ptt-message-test"),None,None,DESKTOP_CONTROL_FLAGS(0),GENERIC_ALL.0,None).unwrap();
            SetThreadDesktop(desktop).unwrap();
            TEST_DESKTOP.set(desktop.0 as isize);
            let start = |focused: bool, down: bool| {
                let focus=Arc::new(AtomicBool::new(focused));
                TEST_PTT_FOCUS.set(Some(focus.clone()));
                let held=Arc::new(AtomicBool::new(down));
                TEST_PTT_HELD.set(Some(held.clone()));
                let session=PttSession::new(0x87);
                let (events, rx)=std::sync::mpsc::channel();
                let (field,_)=open_ptt((10,10), Sizes{short:112,long:290,rows:5},14.0,"test", |_|{}, move |e| { let _=events.send(e); },session.clone()).unwrap();
                (session,field,rx,held,focus)
            };
            let (denied,field,rx,_,_)=start(false,true);
            let until=Instant::now()+Duration::from_secs(3);
            let mut failed=false;
            loop { match rx.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap() {
                DraftEvent::PttFailed("聚焦失败",_,_,None) => failed=true,
                DraftEvent::PttStarted(..) | DraftEvent::Submitted(_) => panic!("focus failure must not inject"),
                DraftEvent::Canceled => break,
                _=>{}
            }}
            assert!(failed);
            assert!(denied.cancelled() && denied.ready_hwnd().is_none());
            drop(field);
            let (short,field,rx,_,_)=start(true,false);
            let until=Instant::now()+Duration::from_secs(3);
            loop { match rx.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap() {
                DraftEvent::Canceled => break,
                DraftEvent::Submitted(_) | DraftEvent::PttStarted(..) => panic!("released before focus must never inject or submit"),
                _=>{}
            }}
            assert!(short.cancelled()); drop(field);
            let (session,field,rx,held,_)=start(true,true);
            let actual=GetThreadDesktop(field.thread).unwrap();
            let desktop_name=|d:HDESK| { let mut n=[0u16;64]; GetUserObjectInformationW(HANDLE(d.0),UOI_NAME,Some(n.as_mut_ptr().cast()),128,None).unwrap(); String::from_utf16_lossy(&n[..n.iter().position(|&x|x==0).unwrap_or(n.len())]) };
            assert_eq!(desktop_name(actual),desktop_name(desktop)); assert_ne!(desktop_name(actual),"Default");
            let h=HWND(field.window as *mut _); let e=FindWindowExW(Some(h),None,w!("EDIT"),None).unwrap();
            // Even a native message sent early does not bypass the opacity gate.
            if session.age()<Duration::from_millis(80) {
                SendMessageW(e,WM_PAINT,None,None);
                let mut alpha=255u8;
                GetLayeredWindowAttributes(h,None,Some(&mut alpha),None).unwrap();
                if session.age()<Duration::from_millis(90) {
                    assert_eq!(alpha,0);
                    assert!(session.ready_hwnd().is_none(),"transparent window must not send");
                }
            }
            let deadline=Instant::now()+Duration::from_secs(2);
            while session.ready_hwnd().is_none() && Instant::now()<deadline { std::thread::sleep(Duration::from_millis(10)); }
            assert_eq!(session.ready_hwnd(),Some(h.0 as usize));
            let until=Instant::now()+Duration::from_secs(2);
            loop { match rx.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap() {
                DraftEvent::PttStarted(focus,paint,send) => {
                    assert!(paint>=focus && paint>=100,"native EDIT paint must follow appearance/focus, paint={paint} focus={focus}");
                    assert!(send>=paint+25,"must pump at least 25ms after real paint, send={send} paint={paint}");
                    assert!(ptt_visible(h,e));
                    let mut alpha=0u8;
                    GetLayeredWindowAttributes(h,None,Some(&mut alpha),None).unwrap();
                    assert_eq!(alpha,255,"PTT cannot have started while transparent");
                    break;
                },
                DraftEvent::PttFailed(..) | DraftEvent::Canceled => panic!("successful focus should start"),
                _=>{}
            }}
            SendMessageW(e,WM_SETTEXT,None,Some(LPARAM(w!("草稿").0 as isize)));
            held.store(false,Ordering::Release);
            SendMessageW(e,WM_IME_STARTCOMPOSITION,None,None);
            std::thread::sleep(Duration::from_millis(1700));
            assert!(rx.try_iter().all(|v| !matches!(v,DraftEvent::Submitted(_) | DraftEvent::Canceled)));
            SendMessageW(e,WM_IME_ENDCOMPOSITION,None,None);
            SendMessageW(e,WM_SETTEXT,None,Some(LPARAM(w!("最终润色文本").0 as isize)));
            let until=Instant::now()+Duration::from_secs(5);
            loop { match rx.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap() {
                DraftEvent::Submitted(x) => {assert_eq!(x,"最终润色文本");break;},
                DraftEvent::Canceled => panic!("unexpected cancellation"),
                _=>{}
            }}
            assert!(session.commit());assert!(!session.commit());
            assert!(rx.try_iter().all(|v| !matches!(v,DraftEvent::Submitted(_))));
            drop(field);

            let (canceled,field,rx,_,focus)=start(true,true);
            let deadline=Instant::now()+Duration::from_secs(2);
            while canceled.ready_hwnd().is_none() && Instant::now()<deadline { std::thread::sleep(Duration::from_millis(10)); }
            assert!(canceled.ready_hwnd().is_some());
            focus.store(false,Ordering::Release);
            let until=Instant::now()+Duration::from_secs(3);
            loop { match rx.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap() {
                DraftEvent::Canceled => break,
                DraftEvent::Submitted(_) => panic!("cancel must never submit"),
                _=>{}
            }}
            drop(field);
            let (empty,field,rx,held,_)=start(true,true);
            let deadline=Instant::now()+Duration::from_secs(2);
            while empty.ready_hwnd().is_none() && Instant::now()<deadline { std::thread::sleep(Duration::from_millis(10)); }
            assert!(empty.ready_hwnd().is_some()); held.store(false,Ordering::Release);
            let until=Instant::now()+Duration::from_secs(8);
            loop { match rx.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap() {
                DraftEvent::Canceled => break,
                DraftEvent::Submitted(_) => panic!("empty draft must never submit"),
                _=>{}
            }}
            drop(field);
        }).join().unwrap();
    }

    #[test]
    fn it_gets_long_in_time_and_does_not_flutter() {
        let s = Sizes { short: 112, long: 290, rows: 5 };
        assert!(!s.long(74, false, false) && s.long(76, false, false), "two thirds");
        assert!(s.long(60, false, true) && !s.long(49, false, true), "taking one letter back changes nothing");
        assert!(s.long(10, true, false), "two lines are never narrow");
        assert_eq!((s.wide(false), s.wide(true)), (112, 290));
    }
}
