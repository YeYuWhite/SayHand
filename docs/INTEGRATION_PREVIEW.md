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

## Independent held-IME shortcut / 输入法按住说话

- This optional feature starts **disabled**. Enable it from SayHand settings
  and select a dedicated unused extended function key (F24 by default).
- Keep the original RustMote executable, usual startup and audio settings.
  In its existing settings, change only the voice shortcut to the same F24
  (hold mode; not tap). Leave WeType's own voice shortcut Ctrl+left Win as is.
- Hold F24 using your remote. SayHand opens its private editable text box.
  Only after its own actual field has focus does it press the WeType
  shortcut. It releases that shortcut after F24 is released and waits
  for the final native EDIT text to settle and any IME composition to end.
  No draft is sent during capture. Escape cancels. Demo still performs
  no actual computer actions; Real execution requires the separate explicit switch.
- If focus cannot be obtained, the shortcut is already occupied, a user
  modifier is being held, the application changes mode, or the draft is
  canceled or empty, it must not submit an instruction.
- F24 is a dedicated global Windows hotkey, not a way to identify a specific
  remote or process. The original RustMote produces the same key-up after
  a normal physical release or an abnormal release (e.g. Bluetooth drop
  or audio timeout). Therefore a stable draft may submit after either.
  Try Demo and a harmless short command first; lock-screen/focus/timeout
  checks reduce but cannot eliminate that underlying ambiguity.
- RustMote has a configurable audio lead-in (180 ms in the prior setup).
  Slow foreground activation or WeType startup can lose the beginning of
  speech; the app can report activation time, but the physical first-word
  result and proprietary WeType final rewrite still require real-device
  testing. If necessary adjust the existing RustMote lead-in, not its audio
  routing.
- No extra launchers, services, model downloads, interprocess socket or
  RustMote modification are required. The previous manual draft shortcut
  and ordinary F8 speech path remain available.

中文：只打开新 SayHand（不用联合启动），退出旧的 SayHand 后，
在设置里启用「输入法按住说话」，默认 F24。RustMote 原版现有的
语音快捷键改为 F24，保持按住模式；微信输入法仍用 Ctrl+左 Win。
遥控器按住说、松开等待最终整理并自动发送，Esc 取消。请先用演示模式
做短句测试。如果断连导致 F24 被动释放，Windows 不会告知释放原因；
可能提交已有稳定文字，不能保证与真实物理松键完全等价。


## WeType shortcut compatibility fix / 微信语音触发修复

The held F-key still does not require any separate launcher or program integration. The EDIT now gets a short native message-pump turn after focus, then rechecks actual focus, held trigger and clear modifiers. Ctrl+left Win is sent in one Windows SendInput batch with the same EX mapping/low scan byte and ordinary zero extra data as the known-working RustMote input; release is a reverse batch of only accepted keys. The Settings card displays the latest local attempt status and timings, without draft content. A result of sent 2/2 is OS acceptance, **not confirmation that WeType started**. If the shortcut is held together with another function key, WeType's proprietary recognition may still differ; actual behavior requires a physical test. Keep F24 held for the duration, do not synthesize a premature release. Start in Demo; Escape cancels. No microphone, user text, or remote-model actions are exercised in CI.

中文：修复版仅调整 SayHand 的 Ctrl+左 Win 事件与聚焦时序；其他按键映射、微信输入法、原版 RustMote 都无需改。设置首页「输入法按住说话」下的「最近一次」为本机短小诊断，能区分聚焦、送入数量及等待/失败；2/2 只代表 Windows 接收，真实微信识别请在演示模式手动短测。


## Exclusive dedicated trigger / 专用触发键修订

The known-working RustMote chord does not keep an additional F24 down in Windows. The previous single-sided implementation did. In this opt-in revision only the chosen, successfully reserved F13–F24 key is consumed by SayHand's **existing** keyboard hook, before delivery to downstream applications. The two edges carry a single ticket; no generic input logging, separate integration program, or simulated release is used. Disabling/rebinding/restarting the hook invalidates the ticket and cancels pending submission. The editor still must be the actual foreground input target; the Ctrl+left Win batch is sent by a short dedicated worker while the editor pumps its messages. The previous normal F8 and manual text-draft entry points remain. The dedicated key is unavailable for another app while the option is enabled. The original source remapper or remote is not authenticated, and an abnormal release remains indistinguishable from normal release when it sends a valid key-up.

Hosted Windows mechanism test independently observed ordinary F24 down high=true and 2 downstream edges; consumed F24 kept async high=false and 0 downstream edges while its own down/up were both captured. The same normal RustMote-shaped Ctrl+left Win batch reached the downstream hook with four ordered down/up edges, both modifier high bits were set while held and clear after release. These observations establish the OS mechanism, not WeType proprietary recognition or user speech. The production hook has a separate hosted-only native route test. Real WeType still requires a user-initiated test in Demo.


## Visible native EDIT gate / 窗口显示与绘制门控

A real source difference remained: the prior preview initially set the layered editor's alpha to zero, scheduled its first visible frame at 110 ms, but could inject the voice chord after a 40 ms PTT timer. The original RustMote sends into an already-present foreground. This revision keeps the existing appearance animation and waits for successful alpha=255 (read back from Windows), both own windows visible, a native EDIT paint with a real update region, and at least 25 ms after that paint with the same held ticket and verified focus before starting the existing background chord sender. It still cancels when focus/visibility/hold is invalid and only transmits settled final text. Settings reports focus, paint and SendInput elapsed timestamps even if a later cancel occurs; accepted 2/2 still means Windows accepted the events, not that WeType started. The isolated native EDIT regression exercises the real layered window/paint gate using synthetic hold/focus; physical WeType is not installed or tested in CI. This fixes a demonstrated sequencing mismatch; whether it caused the proprietary IME failure remains a hypothesis until a user-initiated test.
