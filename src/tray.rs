//! The icon beside the clock with its menu. The window behind it is never seen. It also finds out that the program was started once more.
use crate::app::App;
use crate::ui::t;
use anyhow::{Context, Result};
use std::cell::{Cell, RefCell};
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, MOD_NOREPEAT};
use std::sync::Arc;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

const CLASS: PCWSTR = w!("sayhand tray");
/// Messages to our window: from the icon, from a second start, and that the icon has to look different.
const ICON: u32 = WM_APP + 1;
const AGAIN: u32 = WM_APP + 2;
const LOOK: u32 = WM_APP + 3;
const LEAVE: u32 = WM_APP + 4;
/// The ball was pressed with the right button.
const BALL: u32 = WM_APP + 5;
pub(crate) const PTT_EDGE: u32 = WM_APP + 6;
pub(crate) const PTT_HOOK_CHANGED: u32 = WM_APP + 7;

/// The icon was picked with the keyboard.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

const SETTINGS: usize = 1;
const PAUSE: usize = 2;
const QUIT: usize = 3;
const HIDE: usize = 4;
const DRAFT: usize = 5;
const DRAFT_HOTKEY: i32 = 0x5348;
const IME_PTT_HOTKEY: i32 = 0x5349;

/// Numbers of the icons in the program file, see build.rs.
pub const COLORED: u16 = 1;
pub const PALE: u16 = 2;

struct Tray {
    app: Arc<App>,
    /// Windows sends it when the taskbar is there again, without our icon.
    reborn: u32,
}

thread_local! {
    static IME_PTT_REGISTERED: Cell<Option<u16>> = const { Cell::new(None) };
    static DRAFT_REGISTERED: Cell<Option<Shortcut>> = const { Cell::new(None) };
    static DRAFT_WARNED: Cell<bool> = const { Cell::new(false) };
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

// This is an OS-registered chord only, not a keyboard observer. Limit the
// configurable main key to Space or a function key; F12 is reserved by Windows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Shortcut { mods: u8, key: u16 }

fn draft_shortcut(hotkeys: &crate::config::Hotkeys) -> Option<Shortcut> {
    use crate::keys::{Combo, Hold, to_hold, modifier};
    let c = Combo::parse(&hotkeys.draft).ok()?;
    let key = c.main()?;
    if c.mods == 0 || !matches!(key, 0x20 | 0x70..=0x7A | 0x7C..=0x87) { return None; }
    // Even a shared main key with different modifiers can trigger the existing
    // hook's missing-modifier handler. Avoid the conflict altogether.
    for name in [&hotkeys.toggle, &hotkeys.confirm] {
        if Combo::parse(name).ok()?.main() == Some(key) { return None; }
    }
    match to_hold(&hotkeys.talk)? {
        Hold::Key(k) if k == key || modifier(k) & c.mods != 0 => return None,
        Hold::Mods(m) if m & c.mods == m => return None,
        _ => {}
    }
    Some(Shortcut { mods: c.mods, key })
}

fn configured_shortcut(app: &App) -> std::result::Result<Option<Shortcut>, ()> {
    if !app.running() || app.guiding() { return Ok(None); }
    let cfg = crate::config::Config::load(&app.accounts().0.settings(), None, None).map_err(|_| ())?;
    if cfg.hotkeys.draft.trim().is_empty() { return Ok(None); }
    draft_shortcut(&cfg.hotkeys).map(Some).ok_or(())
}

fn draft_warning(app: &App) {
    if !DRAFT_WARNED.replace(true) {
        app.ball.told(crate::ui::Front::Note(t("草稿快捷键不可用，可改 [hotkeys] draft 或用托盘菜单", "Draft shortcut unavailable; change [hotkeys] draft or use tray menu").into()));
    }
}

fn refresh_draft_shortcut(h: HWND, app: &App) {
    let configured = configured_shortcut(app);
    if configured.is_err() { draft_warning(app); }
    let desired = configured.ok().flatten();
    let old = DRAFT_REGISTERED.get();
    if old == desired { return; }
    if old.is_some() {
        let _ = unsafe { UnregisterHotKey(Some(h), DRAFT_HOTKEY) };
        DRAFT_REGISTERED.set(None);
    }
    if let Some(s) = desired {
        let mut flags = MOD_NOREPEAT;
        for (bit, flag) in [(1, MOD_CONTROL), (2, MOD_ALT), (4, MOD_SHIFT), (8, MOD_WIN)] {
            if s.mods & bit != 0 { flags |= flag; }
        }
        // OS refuses chords already owned by another application. Never
        // override the other registration; the tray menu remains available.
        if unsafe { RegisterHotKey(Some(h), DRAFT_HOTKEY, flags, u32::from(s.key)) }.is_ok() {
            DRAFT_REGISTERED.set(Some(s));
            DRAFT_WARNED.set(false);
        } else { draft_warning(app); }
    }
}

fn ptt_shortcut(k:&crate::config::Hotkeys)->Option<u16> {
    let key=crate::ime_ptt::key_number(&k.ime_ptt_key)?;
    for v in [&k.toggle,&k.confirm,&k.draft] {
        if crate::keys::Combo::parse(v).ok().and_then(|c|c.main())==Some(key) {return None;}
    }
    if crate::keys::to_hold(&k.talk)==Some(crate::keys::Hold::Key(key)) { return None; }
    Some(key)
}
fn refresh_ptt_shortcut(h:HWND, app:&App) {
    let cfg=crate::config::Config::load(&app.accounts().0.settings(),None,None).ok();
    let enabled=cfg.as_ref().is_some_and(|c|c.hotkeys.ime_ptt_enabled);
    let desired=cfg.as_ref().filter(|_|enabled && app.running() && !app.guiding()).and_then(|c|ptt_shortcut(&c.hotkeys));
    let old=IME_PTT_REGISTERED.get();
    if old!=desired {
        crate::ime_ptt::configure_trigger(None);
        crate::ime_ptt::cancel_active();
        if old.is_some() { let _=unsafe {UnregisterHotKey(Some(h),IME_PTT_HOTKEY)}; IME_PTT_REGISTERED.set(None); }
        if let Some(k)=desired {
            if unsafe { RegisterHotKey(Some(h),IME_PTT_HOTKEY,MOD_NOREPEAT,u32::from(k)) }.is_ok() { IME_PTT_REGISTERED.set(Some(k)); }
        }
    }
    crate::ime_ptt::configure_trigger(IME_PTT_REGISTERED.get().map(|k|(k,h.0 as isize)));
    app.ptt_binding(if !enabled {0} else if !app.running() || app.guiding() || !crate::ime_ptt::hook_ready() {1} else if IME_PTT_REGISTERED.get().is_some() {2} else {3});
}

/// The icon of the program, so many pixels wide.
pub fn icon(which: u16, side: i32) -> Option<HICON> {
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        let h = LoadImageW(Some(module.into()), PCWSTR(which as usize as *const u16), IMAGE_ICON, side, side, LR_DEFAULTCOLOR).ok()?;
        Some(HICON(h.0))
    }
}

/// The window of the program that is running already.
pub fn other() -> Option<HWND> {
    unsafe { FindWindowW(CLASS, None) }.ok().filter(|h| !h.is_invalid())
}

/// The user has started the program although it is running: they are looking for it.
pub fn wake(h: HWND) {
    unsafe {
        let mut id = 0;
        GetWindowThreadProcessId(h, Some(&mut id));
        // it may bring its window to the front, which only we could at this moment
        let _ = AllowSetForegroundWindow(id);
        let _ = PostMessageW(Some(h), AGAIN, WPARAM(0), LPARAM(0));
    }
}

/// The icon should look like what goes on now.
pub fn refresh(h: isize) {
    let _ = unsafe { PostMessageW(Some(HWND(h as *mut _)), LOOK, WPARAM(0), LPARAM(0)) };
}

/// Where the mouse is now.
pub fn menu_of_the_ball(h: isize) {
    let _ = unsafe { PostMessageW(Some(HWND(h as *mut _)), BALL, WPARAM(0), LPARAM(0)) };
}

pub fn leave(h: isize) {
    let _ = unsafe { PostMessageW(Some(HWND(h as *mut _)), LEAVE, WPARAM(0), LPARAM(0)) };
}

fn data(h: HWND, pale: bool) -> NOTIFYICONDATAW {
    let mut d = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: h, uID: 1, uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP, uCallbackMessage: ICON, ..Default::default() };
    d.hIcon = icon(if pale { PALE } else { COLORED }, unsafe { GetSystemMetrics(SM_CXSMICON) }).unwrap_or_default();
    for (to, from) in d.szTip.iter_mut().zip("SayHand".encode_utf16()) {
        *to = from;
    }
    d
}

fn put(h: HWND, how: NOTIFY_ICON_MESSAGE, pale: bool) {
    unsafe {
        let mut d = data(h, pale);
        let _ = Shell_NotifyIconW(how, &d);
        if how == NIM_ADD {
            d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
        }
        let _ = DestroyIcon(d.hIcon);
    }
}

/// What can be picked, in this order; the empty line stands before the last one. False: not now.
fn entries(app: &App, ball: bool) -> Vec<(usize, &'static str, bool)> {
    let hidden = app.hidden();
    let hide = if hidden { t("显示", "Show") } else { t("隐藏", "Hide") };
    let mut all = vec![(SETTINGS, t("设置", "Settings"), true)];
    if ball {
        // whoever something is done for has to see it
        all.push((HIDE, hide, !app.busy()));
        return all;
    }
    let running = app.running();
    all.push((DRAFT, t("语音输入法草稿", "Voice IME draft"), running));
    all.push((PAUSE, if running && app.paused() { t("继续", "Resume") } else { t("暂停", "Pause") }, running));
    all.push((HIDE, hide, hidden || !app.busy()));
    all.push((QUIT, t("退出", "Quit"), true));
    all
}

fn menu(h: HWND, app: &App, at: (i32, i32), ball: bool) -> usize {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return 0 };
        for (id, name, possible) in entries(app, ball) {
            if id == QUIT {
                let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
            }
            let _ = AppendMenuW(m, if possible { MF_STRING } else { MF_STRING | MF_GRAYED }, id, &HSTRING::from(name));
        }
        if ball {
            crate::type_box::menu_opens();
        }
        // otherwise it would stay open when the user clicks somewhere else
        let _ = SetForegroundWindow(h);
        let above = if ball { TPM_TOPALIGN } else { TPM_BOTTOMALIGN };
        let picked = TrackPopupMenuEx(m, (TPM_RETURNCMD | TPM_RIGHTBUTTON | above).0, at.0, at.1, h, None);
        if ball {
            crate::type_box::menu_closed(h, picked.0 != 0);
        }
        let _ = PostMessageW(Some(h), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(m);
        picked.0 as usize
    }
}

fn picked(app: &Arc<App>, what: usize) {
    match what {
        SETTINGS => app.settings(""),
        DRAFT => app.open_draft(),
        PAUSE => app.pause(!app.paused()),
        HIDE if app.hidden() => app.hide(false),
        // it may have begun to work while the menu was open
        HIDE => app.dismiss(),
        QUIT => unsafe { PostQuitMessage(0) },
        _ => {}
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some((app, reborn)) = TRAY.with_borrow(|t| t.as_ref().map(|t| (t.app.clone(), t.reborn))) else {
        return unsafe { DefWindowProcW(h, m, w, l) };
    };
    match m {
        ICON if matches!(l.0 as u32 & 0xFFFF, WM_CONTEXTMENU | NIN_SELECT | NIN_KEYSELECT) => {
            let at = ((w.0 & 0xFFFF) as i16 as i32, (w.0 >> 16 & 0xFFFF) as i16 as i32);
            picked(&app, menu(h, &app, at, false));
        }
        BALL => {
            let mut p = POINT::default();
            let _ = unsafe { GetCursorPos(&mut p) };
            // clear of the ball and what is beside it: a press there is one on the ball, whatever lies on it
            let y = app.buttons.bottom().map_or(p.y, |b| b.max(p.y)) + 6;
            picked(&app, menu(h, &app, (p.x, y), true));
        }
        AGAIN => {
            app.hide(false);
            app.settings("");
        }
        WM_HOTKEY if w.0 == DRAFT_HOTKEY as usize => {
            if DRAFT_REGISTERED.get().is_some() && DRAFT_REGISTERED.get() == configured_shortcut(&app).ok().flatten() { app.open_draft(); }
        }
        WM_HOTKEY if w.0 == IME_PTT_HOTKEY as usize => {
            // Reserve the key at OS level only. No fallback to a leaked hotkey.
        }
        PTT_EDGE => {
            // Up is already recorded atomically by the hook before posting.
            if l.0 == 1 && let Some(k)=IME_PTT_REGISTERED.get() {
                if !crate::ime_ptt::active() && let Some(s)=crate::ime_ptt::Session::start_trigger(k,w.0) {
                    if !app.open_ptt_draft(s.clone()) { s.cancel(); app.ball.told(crate::ui::Front::Note(t("输入法草稿不可用：请确认空闲且快捷键已绑定", "IME draft unavailable: check idle state and binding").into())); }
                }
            }
        }
        PTT_HOOK_CHANGED => refresh_ptt_shortcut(h,&app),
        LOOK => { put(h, NIM_MODIFY, app.paused()); refresh_draft_shortcut(h, &app); refresh_ptt_shortcut(h,&app); }
        LEAVE => unsafe { PostQuitMessage(0) },
        // Windows shuts down and waits a few seconds for us
        WM_ENDSESSION if w.0 != 0 => app.quit(),
        _ if m == reborn => put(h, NIM_ADD, app.paused()),
        _ => return unsafe { DefWindowProcW(h, m, w, l) },
    }
    LRESULT(0)
}

/// Until the user wants to leave.
pub fn serve(app: Arc<App>) -> Result<()> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: CLASS, ..Default::default() });
        // no window only for messages: those do not hear that the taskbar is there again
        let h = CreateWindowExW(WS_EX_TOOLWINDOW, CLASS, w!("SayHand"), WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None).context("无法创建托盘图标")?;
        TRAY.set(Some(Tray { app: app.clone(), reborn: RegisterWindowMessageW(w!("TaskbarCreated")) }));
        put(h, NIM_ADD, app.paused());
        app.tray_is(h.0 as isize);
        refresh_draft_shortcut(h, &app);
        refresh_ptt_shortcut(h,&app);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
        crate::ime_ptt::configure_trigger(None);
        crate::ime_ptt::cancel_active();
        if IME_PTT_REGISTERED.take().is_some() { let _ = UnregisterHotKey(Some(h),IME_PTT_HOTKEY); }
        if DRAFT_REGISTERED.take().is_some() { let _ = UnregisterHotKey(Some(h), DRAFT_HOTKEY); }
        app.tray_is(0);
        put(h, NIM_DELETE, false);
        let _ = DestroyWindow(h);
        TRAY.set(None);
    }
    Ok(())
}


#[cfg(test)]
mod draft_hotkey_tests {
    use super::*;
    #[test]
    fn ime_ptt_binding_validates_safe_keys_and_conflicts() {
        let mut k=crate::config::Hotkeys::default();
        assert!(!k.ime_ptt_enabled); assert_eq!(ptt_shortcut(&k),Some(0x87));
        for key in ["f12","f8","space","alt+f24","bad"] { k.ime_ptt_key=key.into();assert!(ptt_shortcut(&k).is_none()); }
        k.ime_ptt_key="f13".into(); k.talk="f13".into();assert!(ptt_shortcut(&k).is_none());
        k.talk="f8".into();k.draft="ctrl+f13".into();assert!(ptt_shortcut(&k).is_none());
    }
    #[test]
    fn register_only_valid_nonconflicting_chords() {
        let mut k = crate::config::Hotkeys::default();
        assert_eq!(draft_shortcut(&k), Some(Shortcut { mods: 3, key: 0x20 }));
        for invalid in ["", "space", "ctrl+f12", "ctrl+alt+f9", "ctrl+alt+f8", "ctrl+alt+banana"] {
            k.draft = invalid.into();
            assert!(draft_shortcut(&k).is_none(), "{invalid}");
        }
        k.draft = "ctrl+alt+space".into();
        k.talk = "ctrl+alt".into();
        assert!(draft_shortcut(&k).is_none());
        k.draft = "shift+win+f10".into();
        assert_eq!(draft_shortcut(&k), Some(Shortcut { mods: 12, key: 0x79 }));
    }
}
