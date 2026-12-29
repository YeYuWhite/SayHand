# SayHand integration preview — experimental, dry-run GUI

This branch combines the four feature branches. It does not replace the original install.

- UI: the existing owned text field and its IME composition provide a local draft; only explicit submission enters the task. This is not a WeChat voice API and cannot extract text from other apps.
- F8: hold the key to speak. Realtime transcription or pause-based transcription delivers revisable text to the local status bar. Release to submit the final transcript, or use the existing stop button/double Escape to cancel. No F8 draft triggers a model query or a new operation. This intentionally disables the upstream speculative-action path for F8 in this preview. Existing already-running tasks are separate; stop them first if needed.
- Models: custom provider settings accept URL, protocol, model, reasoning effort and tier. The optional streaming transcription model appears only in hold-to-talk mode; leave it blank for an existing batch Whisper service. Custom provider credentials are distinct by name and destination. Native DPAPI is used; never paste credentials into chat or put them in the repository. Not every gateway implements every parameter.
- Diagnostics: `usage.service_tier_evidence` distinguishes `configured` from `reported`; null means no evidence was returned. Fast selected in settings is not proof of actual Fast service.

## Try without touching the old installation

Only use an artifact built successfully by Windows CI. Unpack into a *new* directory, not the current SayHand folder. Stop the original SayHand normally before opening this preview (the existing single-instance guard is retained to avoid competing hotkeys). GUI requests are dry-run: no actual mouse or keyboard execution. The original CLI behavior requires an explicit `--execute`; do not pass it for this test. Preview credential/memory files live in `%USERPROFILE%/.sayhand-integration-preview`, separate from the original. Do not copy the existing settings or login files. Open `sayhand.exe` and add a custom provider in Settings, or first use `sayhand.com check` from that folder. No provider or API key is bundled. Network model requests can contain screen/task data after final submission; use a clean test screen and only an endpoint you authorize.

For the optional local speech service, see `tools/local_stream_asr/README.md` in the source or `local_stream_asr/README.md` in the archive. The Sherpa model must be supplied locally and correctly licensed; the fake recognizer is only for protocol tests. It is not a real speech recognizer. An existing batch Whisper endpoint remains compatible when `streaming_model` is empty.

## Verification

```powershell
python -m pip install aiohttp==3.12.15
python -m unittest discover -s tools/local_stream_asr -p test_bridge.py -v
npm ci --prefix tools/ui
npm test --prefix tools/ui
$env:SAYHAND_TEST_PYTHON_BRIDGE = '1'
cargo test --locked -j 2 local_python_bridge_snapshots_then_final
cargo test --locked -j 2 speech_preview_
cargo test --locked -j 2 saved_custom_profiles_drive_real_vision_requests_and_observed_tiers
```

All tests use fixtures, no real microphone, external LLM, account, or desktop action. CI tests the native compilation, DPAPI, transport and agent dispatch boundaries, not the accuracy of local Chinese ASR, WeChat IME behavior or visual design on a user's real desktop. A preview artifact is experimental, not a stable release.
