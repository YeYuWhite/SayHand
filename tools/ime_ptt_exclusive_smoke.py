"""GitHub-hosted Windows only: real isolated Win32 F24/IME chord smoke.

No IME, model, microphone, user data or user desktop. Only an owned blank
window and the specifically enumerated synthetic test keys are observed.
An unavailable interactive desktop is UNVERIFIED, never a passing test.
"""
import ctypes as C
from ctypes import wintypes as W
import json
import os
import sys
import threading
import time

# Fail closed BEFORE loading user32 or registering any hook.
if not (
    sys.platform == "win32"
    and os.environ.get("GITHUB_ACTIONS") == "true"
    and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
    and os.environ.get("RUNNER_OS") == "Windows"
    and os.environ.get("CI") == "true"
):
    print(json.dumps({"result": "UNVERIFIED", "reason": "Not a GitHub-hosted Windows runner"}))
    sys.exit(2)

U = C.WinDLL("user32", use_last_error=True)
K = C.WinDLL("kernel32", use_last_error=True)
PTR = C.c_size_t
LPTR = C.c_ssize_t
F24, LCTRL, LWIN = 0x87, 0xA2, 0x5B
INPUT_KEYBOARD, EXTENDED, KEYUP = 1, 1, 2
MAPVK_VK_TO_VSC_EX, LLKHF_INJECTED = 4, 0x10
WH_KEYBOARD_LL, HC_ACTION = 13, 0
WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP = 0x100, 0x101, 0x104, 0x105
TAG = 0x53484632  # only F24 smoke events; normal chord uses zero, as RustMote.
HOOKPROC = C.WINFUNCTYPE(LPTR, C.c_int, W.WPARAM, W.LPARAM)

class KBD(C.Structure):
    _fields_ = [("vkCode", W.DWORD), ("scanCode", W.DWORD), ("flags", W.DWORD),
                ("time", W.DWORD), ("dwExtraInfo", PTR)]

class KEYBDINPUT(C.Structure):
    _fields_ = [("wVk", W.WORD), ("wScan", W.WORD), ("dwFlags", W.DWORD),
                ("time", W.DWORD), ("dwExtraInfo", PTR)]

class MOUSEINPUT(C.Structure):
    _fields_ = [("dx", W.LONG), ("dy", W.LONG), ("mouseData", W.DWORD),
                ("dwFlags", W.DWORD), ("time", W.DWORD), ("dwExtraInfo", PTR)]

class HARDWAREINPUT(C.Structure):
    _fields_ = [("uMsg", W.DWORD), ("wParamL", W.WORD), ("wParamH", W.WORD)]

class UNION(C.Union):
    _fields_ = [("ki", KEYBDINPUT), ("mi", MOUSEINPUT), ("hi", HARDWAREINPUT)]

class INPUT(C.Structure):
    _fields_ = [("type", W.DWORD), ("u", UNION)]

class GUIINFO(C.Structure):
    _fields_ = [("cbSize", W.DWORD), ("flags", W.DWORD), ("hwndActive", W.HWND),
                ("hwndFocus", W.HWND), ("hwndCapture", W.HWND), ("hwndMenuOwner", W.HWND),
                ("hwndMoveSize", W.HWND), ("hwndCaret", W.HWND), ("rcCaret", W.RECT)]

def bind(lib, name, args, restype):
    fn = getattr(lib, name)
    fn.argtypes, fn.restype = args, restype
    return fn

async_key = bind(U, "GetAsyncKeyState", [C.c_int], C.c_short)
send = bind(U, "SendInput", [W.UINT, C.POINTER(INPUT), C.c_int], W.UINT)
map_vk = bind(U, "MapVirtualKeyW", [W.UINT, W.UINT], W.UINT)
hook_install = bind(U, "SetWindowsHookExW", [C.c_int, HOOKPROC, W.HMODULE, W.DWORD], W.HANDLE)
hook_next = bind(U, "CallNextHookEx", [W.HANDLE, C.c_int, W.WPARAM, W.LPARAM], LPTR)
hook_remove = bind(U, "UnhookWindowsHookEx", [W.HANDLE], W.BOOL)
create = bind(U, "CreateWindowExW", [W.DWORD, W.LPCWSTR, W.LPCWSTR, W.DWORD, C.c_int, C.c_int, C.c_int, C.c_int, W.HWND, W.HMENU, W.HINSTANCE, W.LPVOID], W.HWND)
foreground = bind(U, "GetForegroundWindow", [], W.HWND)
activate = bind(U, "SetForegroundWindow", [W.HWND], W.BOOL)
focus = bind(U, "SetFocus", [W.HWND], W.HWND)
gui_info = bind(U, "GetGUIThreadInfo", [W.DWORD, C.POINTER(GUIINFO)], W.BOOL)
destroy = bind(U, "DestroyWindow", [W.HWND], W.BOOL)
peek = bind(U, "PeekMessageW", [C.POINTER(W.MSG), W.HWND, W.UINT, W.UINT, W.UINT], W.BOOL)
translate = bind(U, "TranslateMessage", [C.POINTER(W.MSG)], W.BOOL)
dispatch = bind(U, "DispatchMessageW", [C.POINTER(W.MSG)], LPTR)
module = bind(K, "GetModuleHandleW", [W.LPCWSTR], W.HMODULE)
thread_id = bind(K, "GetCurrentThreadId", [], W.DWORD)
open_desktop = bind(U, "OpenInputDesktop", [W.DWORD, W.BOOL, W.DWORD], W.HANDLE)
thread_desktop = bind(U, "GetThreadDesktop", [W.DWORD], W.HANDLE)
desktop_info = bind(U, "GetUserObjectInformationW", [W.HANDLE, C.c_int, W.LPVOID, W.DWORD, C.POINTER(W.DWORD)], W.BOOL)
close_desktop = bind(U, "CloseDesktop", [W.HANDLE], W.BOOL)

def desktop_name(h):
    if not h:
        return None
    b = C.create_unicode_buffer(256)
    n = W.DWORD()
    if not desktop_info(h, 2, b, C.sizeof(b), C.byref(n)):  # UOI_NAME
        return None
    return b.value

def active_desktop():
    h = open_desktop(0, False, 0x0001)  # DESKTOP_READOBJECTS only; no switching
    try:
        name = desktop_name(h)
        return bool(name and name.casefold() == "default" and
                    name == desktop_name(thread_desktop(thread_id())))
    finally:
        if h:
            close_desktop(h)

def key_down(vk):
    return async_key(vk) < 0

def key_input(vk, down, extra):
    sc = map_vk(vk, MAPVK_VK_TO_VSC_EX)
    flags = EXTENDED if sc > 255 or vk == LWIN else 0
    if not down:
        flags |= KEYUP
    return INPUT(INPUT_KEYBOARD, UNION(ki=KEYBDINPUT(vk, sc & 255, flags, 0, extra)))

def batch(events, extra=0):
    a = (INPUT * len(events))(*(key_input(vk, down, extra) for vk, down in events))
    return int(send(len(a), a, C.sizeof(INPUT)))

def spin(predicate, deadline=.5):
    end = time.monotonic() + deadline
    while time.monotonic() < end:
        if predicate():
            return True
        time.sleep(.005)
    return bool(predicate())

def pump():
    msg = W.MSG()
    # Bounded batches prevent a message flood starving the test heartbeat.
    for _ in range(128):
        if not peek(C.byref(msg), None, 0, 0, 1):
            break
        translate(C.byref(msg))
        dispatch(C.byref(msg))

class Unverified(Exception):
    pass

class Failed(Exception):
    pass

def require(cond, reason):
    if not cond:
        raise Failed(reason)

def run():
    report = {"result": "UNVERIFIED", "mechanism_only": True, "ime_started": False}
    hwnd = edit = observer = hook = None
    phase = "idle"
    events = []
    downstream = []
    done = threading.Event()
    owned = []
    worker = None
    cancel = threading.Event()
    gui_thread = thread_id()

    def focused():
        info = GUIINFO()
        info.cbSize = C.sizeof(info)
        return (foreground() == hwnd and gui_info(gui_thread, C.byref(info)) and
                info.hwndFocus == edit and active_desktop())

    @HOOKPROC
    def callback(code, w, l):
        if code == HC_ACTION:
            event = C.cast(l, C.POINTER(KBD)).contents
            d = w in (WM_KEYDOWN, WM_SYSKEYDOWN)
            u = w in (WM_KEYUP, WM_SYSKEYUP)
            # Ignore all other input. Nothing except these own test edges is stored.
            if (d or u) and event.flags & LLKHF_INJECTED:
                if phase in ("control", "exclusive", "chord") and event.vkCode == F24 and event.dwExtraInfo == TAG:
                    events.append((F24, d))
                    if phase != "control":
                        return 1
                elif phase == "chord" and event.vkCode in (LCTRL, LWIN) and event.dwExtraInfo == 0:
                    events.append((event.vkCode, d))
        return hook_next(None, code, w, l)

    @HOOKPROC
    def observe_downstream(code, w, l):
        if code == HC_ACTION:
            event = C.cast(l, C.POINTER(KBD)).contents
            d = w in (WM_KEYDOWN, WM_SYSKEYDOWN)
            u = w in (WM_KEYUP, WM_SYSKEYUP)
            if (d or u) and event.flags & LLKHF_INJECTED:
                if phase in ("control", "exclusive", "chord") and event.vkCode == F24 and event.dwExtraInfo == TAG:
                    downstream.append((F24, d))
                elif phase == "chord" and event.vkCode in (LCTRL, LWIN) and event.dwExtraInfo == 0:
                    downstream.append((event.vkCode, d))
        return hook_next(None, code, w, l)

    def verify_focus():
        if cancel.is_set() or not focused():
            raise Unverified("Owned interactive EDIT lost focus or desktop changed")

    def press(vks, extra):
        verify_focus()
        n = batch([(v, True) for v in vks], extra)
        owned.extend((v, extra) for v in vks[:n])
        return n

    def release(vks, extra):
        n = batch([(v, False) for v in vks], extra)
        for v in vks[:n]:
            if (v, extra) in owned:
                owned.remove((v, extra))
        return n

    def cleanup():
        # No unrelated keys, no global reset; retry only downs accepted from this test.
        for _ in range(3):
            for v, extra in reversed(owned[:]):
                if batch([(v, False)], extra) == 1:
                    owned.remove((v, extra))
            if not owned:
                return
            time.sleep(.03)

    def experiment():
        nonlocal phase
        try:
            verify_focus()
            if any(key_down(v) for v in (F24, LCTRL, LWIN, 0x10, 0x11, 0x12, 0x5C)):
                raise Unverified("A selected key or modifier was already held")

            # Control: same F24, same hook, but not consumed.
            phase = "control"
            events.clear()
            downstream.clear()
            if press([F24], TAG) != 1:
                raise Unverified("SendInput blocked on hosted desktop")
            if not spin(lambda: events == downstream == [(F24, True)] and key_down(F24)):
                raise Unverified("Baseline F24 down was not observable in this hosted desktop")
            verify_focus()
            report["control_down_high"] = key_down(F24)
            if release([F24], TAG) != 1 or not spin(lambda: events == downstream == [(F24, True), (F24, False)] and not key_down(F24)):
                raise Unverified("Baseline F24 release was not observable")
            report["control_up_clear"] = True
            report["control_downstream_edges"] = 2

            # Exclusive: swallow exactly the selected down and up, observe actual OS state
            # after delivery has had time to leave the callback.
            phase = "exclusive"
            events.clear()
            downstream.clear()
            require(press([F24], TAG) == 1, "Exclusive F24 send failed")
            require(spin(lambda: events == [(F24, True)]), "Exclusive F24 down edge missing")
            time.sleep(.08)
            verify_focus()
            report["exclusive_down_high"] = key_down(F24)
            require(not report["exclusive_down_high"], "Suppressed F24 nevertheless changed OS async state")
            require(not downstream, "Suppressed F24 down reached downstream hook")

            # Keep the synthetic F24 hold active while emitting Ctrl+Win. The
            # consumer remembers that hold but the OS/downstream must not see it.
            phase = "chord"
            require(not any(key_down(v) for v in (F24, LCTRL, LWIN)), "Key state dirty before chord")
            # Match RustMote: left Ctrl, extended left Win, mapped scan, default extra,
            # two entries in one SendInput call; symmetric reverse release.
            n = press([LCTRL, LWIN], 0)
            report["chord_down_accepted"] = n
            require(n == 2, "Chord keydown partially accepted")
            require(spin(lambda: events == [(F24, True), (LCTRL, True), (LWIN, True)]
                         and downstream == [(LCTRL, True), (LWIN, True)] and key_down(LCTRL) and key_down(LWIN)),
                    "Chord keydown not observed by OS/downstream")
            require(not key_down(F24), "F24 state changed while chord held")
            verify_focus()
            report["chord_down_high"] = [True, True]
            n = release([LWIN, LCTRL], 0)
            report["chord_up_accepted"] = n
            require(n == 2, "Chord keyup partially accepted")
            chord = [(LCTRL, True), (LWIN, True), (LWIN, False), (LCTRL, False)]
            require(spin(lambda: events == [(F24, True)] + chord and downstream == chord
                         and not key_down(LWIN) and not key_down(LCTRL)), "Chord release not observed")
            report["chord_edges"] = 4
            report["chord_downstream_edges"] = 4
            report["chord_up_clear"] = True
            require(release([F24], TAG) == 1, "Exclusive F24 up send failed")
            require(spin(lambda: events == [(F24, True)] + chord + [(F24, False)]), "Exclusive F24 up edge missing")
            time.sleep(.03)
            require(not key_down(F24), "Suppressed F24 release left async state down")
            require(downstream == chord, "Suppressed F24 reached downstream")
            report["exclusive_edges"] = 2
            report["exclusive_downstream_edges"] = 0
            report["exclusive_up_clear"] = True
            report["result"] = "PASS"
        except Unverified as e:
            report.update(result="UNVERIFIED", reason=str(e))
        except Failed as e:
            report.update(result="FAIL", reason=str(e))
        except Exception as e:
            report.update(result="FAIL", reason=type(e).__name__)
        finally:
            cleanup()
            if owned:
                report.update(result="FAIL", reason="Owned key cleanup failed")
            done.set()

    try:
        if not active_desktop():
            raise Unverified("Hosted runner is not on an accessible Default input desktop")
        hwnd = create(0, "STATIC", "SayHand synthetic test", 0x10CF0000, 40, 40, 320, 160, None, None, module(None), None)
        if not hwnd:
            raise Unverified("Could not create test window")
        edit = create(0, "EDIT", "", 0x50010080, 8, 8, 280, 80, hwnd, None, module(None), None)
        if not edit:
            raise Unverified("Could not create own EDIT")
        activate(hwnd)
        focus(edit)
        until = time.monotonic() + 1
        while not focused() and time.monotonic() < until:
            pump()
            time.sleep(.005)
        if not focused():
            raise Unverified("Cannot obtain foreground and own EDIT focus")
        # Register observer FIRST: latest-installed consumer should get the
        # edge first and can deliberately suppress the downstream callback.
        observer = hook_install(WH_KEYBOARD_LL, observe_downstream, module(None), 0)
        if not observer:
            raise Unverified("Hosted runner refused downstream hook")
        hook = hook_install(WH_KEYBOARD_LL, callback, module(None), 0)
        if not hook:
            raise Unverified("Hosted runner refused keyboard hook")
        worker = threading.Thread(target=experiment, daemon=True)
        worker.start()
        deadline = time.monotonic() + 10
        while not done.is_set() and time.monotonic() < deadline:
            pump()
            time.sleep(.002)
        if not done.is_set():
            cancel.set()
            until = time.monotonic() + 2
            while not done.is_set() and time.monotonic() < until:
                pump()
                time.sleep(.002)
            report.update(result="FAIL", reason="Smoke timeout")
    except Unverified as e:
        report.update(result="UNVERIFIED", reason=str(e))
    finally:
        if hook:
            hook_remove(hook)
        if observer:
            hook_remove(observer)
        if hwnd:
            destroy(hwnd)
    print(json.dumps(report, ensure_ascii=True, sort_keys=True))
    return 0 if report["result"] == "PASS" else (2 if report["result"] == "UNVERIFIED" else 1)

if __name__ == "__main__":
    sys.exit(run())
