# SayHand v0.3.0 integration preview
Based on official v0.3.0 (446e9c3), retaining its native third-party service discovery, separate reasoning and transcription services, three protocol families, account and automatic Fast fallback. Independent build; not a stable upstream release.

- Settings home: **Demo / Real execution**. Every launch starts in Demo. Real execution requires explicitly selecting it. Switching back revokes input permission at once, releases held keys/buttons, and waits for the old executor and hook thread to end. A new task is never replayed merely by changing mode. Double Escape or Stop cancels the current task.
- Standard F8 push-to-talk: partial recognition text is displayed locally. Release to submit the final transcript; double Escape discards it. A revisable partial never sends a new request to the model. Already running tasks and optional upstream always-listening/Live modes are separate. Stop them before recording another command if necessary.
- Typed draft: local owned input box and native IME composition; only explicit submission starts a task. This does not read other programs' input or implement a WeChat/Doubao voice API.
- Own services: use the official v0.3.0 setup screen to add compatible endpoints and separately select work/hearing providers. Migrates supported old named profiles and keeps legacy settings backup; older custom authentication headers/Gemini-specific configuration cannot be carried over automatically. An older batch transcription model remains usable. Local streaming bridge is optional and requires separate Sherpa model setup; see local_stream_asr/README.md.
- Reported service tier is kept distinct from configured tier in usage.service_tier_evidence; null is unknown. A selected Fast setting does not prove that the provider actually returned priority service.

## 安装和使用 / Try the preview
Unpack the CI artifact into a new directory. Do not overwrite another SayHand install. The application preserves the single-instance lock: close the old application normally before starting the new one. Preview credentials and login are scoped to the existing preview account data directory, not the original upstream application's directory. Retain the old settings file and defaults in the independent preview folder on upgrade; the official update and legacy migration keep backups when adapting settings. No credentials or endpoints are bundled here.

Open sayhand.exe, choose Demo or Real execution in Settings (start with a harmless blank test document), then hold F8 to speak and release to send, or click the ball for typed input. Demo never dispatches actual Windows input; explicit real mode may control the computer. Existing optional always-listening or GPT Live requires its own separate deliberate configuration and authorization. A final request may transmit task screenshots/text to the selected authorized service.

## Offline verification
CI compiles the actual Windows entry point and tests its mode flag / revocation / safe native hook teardown, configuration migration, upstream wire code, UI DOM, IME draft and Rust-to-Python loopback speech events. Uses synthetic fixtures and a fake recognizer; no real desktop input, live account, externally transmitted user speech, or real Chinese ASR accuracy is tested.


## Dedicated voice-IME draft

Use Ctrl+Alt+Space (or the tray menu “Voice IME draft”). Configure
`[hotkeys] draft = "ctrl+alt+space"` to another modified Space/function
key, or an empty string to disable it. Existing hotkey conflicts and
OS registration failures leave the tray menu available. A dedicated
draft keeps its full text if the input method temporarily takes focus;
use the shortcut again to return to the same field. Ctrl+Enter submits the
entire current text, Enter adds a newline, Esc cancels the unsent draft.
Ctrl+Z is the native EDIT undo. A candidate composition never submits.
The count and common-prefix count after a rewrite are local provisional
indicators, not stable text commitments. No drafts are sent to a model.
When continuous listening was active, opening the explicit text draft
pauses it; resume it yourself if wanted. Ordinary ball typing is unchanged.
The native message test is synthetic, not a claim of WeChat IME compatibility.


中文：先退出另一份 SayHand，再打开新预览版（默认演示，实操开关不变）。
按 Ctrl+Alt+Space 打开草稿，使用微信输入法**自身设置的语音快捷键**，
等候文字逐步进入并完成润色；Ctrl+Enter 发送完整文字，Esc 取消。
快捷键冲突可修改 [hotkeys] draft，也可从托盘打开。
此版本未验证微信输入法真实专有语音流程；CI 仅验证标准 Windows EDIT
消息链，不需要下载新模型。草稿及相邻快照暂未改动的前缀都未确认、不上传。


## RustMote push-to-talk via the dedicated voice IME draft

An explicit local launcher must supply both processes with the same fresh
64-character lowercase hexadecimal `SAYHAND_RUSTMOTE_KEY` and a port in
`SAYHAND_RUSTMOTE_PORT` (e.g. 18770). Without **both** variables the listener
is disabled. SayHand listens only on 127.0.0.1 and never prints the token.
No audio or text is transmitted on this control connection.

* `SAYHAND_PTT/1 <token> PING\n` → `PONG
`: listener health only.
* `SAYHAND_PTT/1 <token> BEGIN\n` → `READY <parent HWND decimal>\n` only with
  a newly opened, focused app-owned EDIT and an idle runner; otherwise BUSY/REJECT.
* RustMote triggers its own configured WeChat voice-input shortcut after
  independently checking the foreground HWND. After physical release and its
  normal tail buffer it sends END; SayHand acknowledges ACCEPTED and then waits
  at least 1.5 s after END with 900 ms of unchanged text, no active composition,
  and real foreground/EDIT focus. Only a nonempty whole final snapshot can be
  submitted once. CANCEL, early EOF, timeout, lost focus, mode switch, or
  empty draft cancel. The 6 s settle timeout never sends partial text. This timing is a heuristic, not a proprietary IME finalization signal.

Ctrl+Alt+Space remains manual. This extension does not activate a microphone
or provide a proprietary WeChat API. The native CI smoke uses synthetic
standard Windows EDIT messages in an explicitly bound private test desktop,
with test-only synthetic focus states (not actual input injection). Real
WeChat polish timing and foreground behavior still need user acceptance.
