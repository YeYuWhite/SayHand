"""GitHub Windows runner-only OS contract smoke; never run on a user's desktop.

Registers one dedicated F-key and injects only that F-key, never Ctrl/Win,
voice input, mouse, text, account access or model actions. An unavailable
interactive desktop is explicitly unverified (SKIP), not a passing OS test.
"""
from __future__ import annotations

import ctypes as C
from ctypes import wintypes as W
import os
import time


VK_F24 = 0x87
WM_HOTKEY = 0x0312
MOD_NOREPEAT = 0x4000
PM_REMOVE = 1
INPUT_KEYBOARD = 1
KEYEVENTF_KEYUP = 2
DESKTOP_READOBJECTS = 0x0001
UOI_NAME = 2


class KeyInput(C.Structure):
    _fields_ = [("wVk", W.WORD), ("wScan", W.WORD), ("dwFlags", W.DWORD),
                ("time", W.DWORD), ("extra", C.c_size_t)]


class MouseInput(C.Structure):
    _fields_ = [("dx", W.LONG), ("dy", W.LONG), ("data", W.DWORD),
                ("flags", W.DWORD), ("time", W.DWORD), ("extra", C.c_size_t)]


class HardwareInput(C.Structure):
    _fields_ = [("uMsg", W.DWORD), ("lo", W.WORD), ("hi", W.WORD)]


class InputUnion(C.Union):
    _fields_ = [("ki", KeyInput), ("mi", MouseInput), ("hi", HardwareInput)]


class Input(C.Structure):
    _fields_ = [("kind", W.DWORD), ("u", InputUnion)]


def main() -> None:
    if os.name != "nt" or os.environ.get("GITHUB_ACTIONS") != "true" or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
        raise SystemExit("Refusing input injection outside a GitHub-hosted Windows CI runner")
    u = C.WinDLL("user32", use_last_error=True)
    k = C.WinDLL("kernel32", use_last_error=True)

    def api(name, args, rest, dll=u):
        f = getattr(dll, name)
        f.argtypes = args
        f.restype = rest
        return f

    foreground = api("GetForegroundWindow", [], W.HWND)
    input_desktop = api("OpenInputDesktop", [W.DWORD, W.BOOL, W.DWORD], W.HANDLE)
    thread_id = api("GetCurrentThreadId", [], W.DWORD, k)
    thread_desktop = api("GetThreadDesktop", [W.DWORD], W.HANDLE)
    close_desktop = api("CloseDesktop", [W.HANDLE], W.BOOL)
    user_object = api("GetUserObjectInformationW", [W.HANDLE, C.c_int, C.c_void_p, W.DWORD, C.POINTER(W.DWORD)], W.BOOL)
    register = api("RegisterHotKey", [W.HWND, C.c_int, W.UINT, W.UINT], W.BOOL)
    unregister = api("UnregisterHotKey", [W.HWND, C.c_int], W.BOOL)
    send = api("SendInput", [W.UINT, C.POINTER(Input), C.c_int], W.UINT)
    key_state = api("GetAsyncKeyState", [C.c_int], C.c_short)
    peek = api("PeekMessageW", [C.POINTER(W.MSG), W.HWND, W.UINT, W.UINT, W.UINT], W.BOOL)

    def desktop_name(handle):
        value = C.create_unicode_buffer(256)
        needed = W.DWORD()
        if handle and user_object(handle, UOI_NAME, value, C.sizeof(value), C.byref(needed)):
            return value.value
        return None

    active = input_desktop(0, False, DESKTOP_READOBJECTS)
    try:
        name = desktop_name(active)
        own = desktop_name(thread_desktop(thread_id()))
        if not foreground() or name is None or own is None or own != name:
            print("SKIP: F24 OS contract not verified (CI has no accessible interactive input desktop)")
            return
    finally:
        if active:
            close_desktop(active)

    # Create the thread queue before registering a thread-bound hotkey.
    message = W.MSG()
    peek(C.byref(message), None, 0, 0, 0)
    ident = 0x5349
    if key_state(VK_F24) < 0:
        raise RuntimeError("Unexpected F24 already held; refuse input")
    if not register(None, ident, MOD_NOREPEAT, VK_F24):
        raise C.WinError(C.get_last_error())

    def inject(up=False):
        item = Input(kind=INPUT_KEYBOARD, u=InputUnion(ki=KeyInput(VK_F24, 0, KEYEVENTF_KEYUP if up else 0, 0, 0)))
        return send(1, C.byref(item), C.sizeof(item)) == 1

    def spin_until(fn, timeout=1.5):
        end = time.perf_counter() + timeout
        while time.perf_counter() < end:
            if fn():
                return True
            time.sleep(.005)
        return False

    def hotkey_received():
        while peek(C.byref(message), None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE):
            if message.wParam == ident and ((message.lParam >> 16) & 0xFFFF) == VK_F24:
                return True
        return False

    pressed = False
    try:
        start = time.perf_counter()
        pressed = inject()
        assert pressed, "SendInput did not accept F24 down"
        assert spin_until(hotkey_received), "injected F24 did not reach RegisterHotKey"
        hotkey_ms = (time.perf_counter() - start) * 1000
        assert spin_until(lambda: key_state(VK_F24) < 0), "F24 high bit not down"
        start = time.perf_counter()
        assert inject(up=True), "SendInput did not accept F24 release"
        pressed = False
        assert spin_until(lambda: key_state(VK_F24) >= 0), "F24 down remained set"
        release_ms = (time.perf_counter() - start) * 1000
        print(f"PASS: F24 injected -> WM_HOTKEY {hotkey_ms:.1f} ms; key-up -> high-bit clear {release_ms:.1f} ms (CI only)")
    finally:
        if pressed or key_state(VK_F24) < 0:
            inject(up=True)
        unregister(None, ident)


if __name__ == "__main__":
    main()
