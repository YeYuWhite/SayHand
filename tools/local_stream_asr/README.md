# Local streaming ASR prototype

This optional loopback service implements the subset of the transcription protocol used by SayHand's `src/write_along.rs` and `src/transcriber.rs`. It accepts only user-triggered mono PCM16 audio, never opens a microphone itself, never writes audio or transcripts to disk, and never opens a remote inference connection. Model files must already exist locally. The web service binds to 127.0.0.1 and requires a separate local-only bearer key.

## What is implemented

- `GET /v1/models`
- `GET /v1/realtime?intent=transcription` (WebSocket): `session.update`, audio append/clear/commit, non-executable preview snapshots with a tentative stable prefix, then the official committed/completed events.
- `POST /v1/audio/transcriptions`: PCM WAV fallback.
- Pluggable recognizer factory and a sherpa-onnx streaming transducer adapter (CPU, explicit model paths, two threads).
- Protocol tests use a deterministic fake recognizer, synthetic PCM and loopback HTTP/WebSocket. They prove protocol ordering, bounds, authorization, fallback and final-vs-preview semantics, not Chinese ASR accuracy.

**Important:** previews are intentionally sent as the new `sayhand.input_audio_transcription.preview` event, NOT as actionable standard transcript deltas. Stock SayHand ignores these previews. The integration-preview branch displays each revision in the F8 status bar without asking the model or dispatching a task; the official `completed` event supplies the final transcript. Stable prefixes are advisory and may be revised. No speculative execution is enabled in the F8 preview path.

## 独立提前标记试验 / Early marker test

This independent branch does **not** make arbitrary computer commands run while you are
speaking. Normal F8 retains final-only model dispatch. If the original SayHand is
running, exit it normally before opening this version so the single-instance lock
prevents two global hooks.

To opt in for this launched process only, start the **new** preview with
`sayhand.exe early-test` (normal double-click is off). Configure the local streaming
ASR endpoint as below, keep **Hold to talk** rather than always-listening, and use
this exact two-segment experiment while holding F8:

1. Say “显示测试标记，执行本句” (or “show test marker commit this sentence”).
2. Pause until the local decoder produces a completed acoustic endpoint.
3. See the app recording bar change to **● 提前标记** while still holding F8.
4. Say “清除测试标记，执行本句”, pause, and see **○ 标记清除** before F8 release.

Only the marker inside SayHand's own recording bar changes. No arbitrary model
request or OS click, keypress, app opening, file write or external action is
allowed by these special phrases. These test marker actions are reversible and
independent of demo/real input. Double Esc or the Stop button removes the current
recording (and its marker). A cancelled, duplicated, reordered, rewritten, negative
or incomplete command cannot create an early marker. An ambiguous context before
a test phrase blocks subsequent early actions until a new held recording. If a
final transcript cannot be reconciled with actions already done, nothing is sent
to the model and a new ordinary instruction is required.

Only this opted-in local client requests segment mode via the session's
transcription options (`sayhand_segment_endpoints: true`); the normal client
retains decoder context and receives the usual final-only transcript.
The bridge emits a custom **segment.completed** event when sherpa-onnx
detects a trailing-silence endpoint and resets the decoder. It sends a numbered
segment plus the exact cumulative committed prefix. A partial can always change
and never grants permission. Rule 2 uses 1.2 s recognized trailing silence, rule
1 uses 2.4 s; the 120 s utterance cap is deliberately above the bridge's 60 s cap
so duration alone cannot activate an early action. These are endpoint thresholds,
not promises about real Mandarin recognition delay. Any audio provider except the
explicit native loopback `local-streaming-asr` protocol remains final-only.

### Offline timing and real native CLI

The Windows package includes `local_stream_asr/early_marker_bench.py`. Supply a
recording you created locally with the exact two phrases, at least ~1.5–2 seconds
of silence after each, with the local bridge running. Use the actual new
`sayhand.com` CLI and set the local-only bridge key in the process environment:

```powershell
python local_stream_asr/early_marker_bench.py --cli .\sayhand.com --wav .\marker.wav --port 18769 --expect show-clear
python local_stream_asr/early_marker_bench.py --cli .\sayhand.com --wav .\negated.wav --port 18769 --expect none
```

The benchmark creates a fresh temporary settings file, a synthetic blank screen
and a deliberately refusing loopback "model" endpoint. It uses the real CLI
`run --sim <file> --wav <file> --early-local-test --once 30`, without `--execute`
or real microphone. Input is played in 40 ms chunks. It reports actual marker
timestamps relative to recording and verifies actions precede WAV end, final
transcript reconciliation, zero model requests and no early OS actions. It
does not read the user's account/log files or transmit personal data. The script
has a `--fake-ci-tone` switch for deterministic synthetic protocol tests only,
not real ASR quality measurements.

## Running

Install the dependencies into an isolated Python environment. Obtain a licensed, appropriate streaming transducer from [Sherpa-ONNX's model list](https://k2-fsa.github.io/sherpa/onnx/pretrained_models/index.html) (for example a multilingual Chinese Zipformer). Confirm model file provenance and license. Pass the four local files; the program does not download them.

```text
python -m pip install aiohttp numpy sherpa-onnx
# Set SAYHAND_LOCAL_STREAM_KEY to a fresh local-only random key in the process environment.
python tools/local_stream_asr/bridge.py --tokens <tokens.txt> --encoder <encoder.onnx> --decoder <decoder.onnx> --joiner <joiner.onnx>
```

In the v0.3.0 Settings home, open **Speech model (听写模型) → Custom (自定义) → Add a provider (添加服务商)**. Leave the action model unchanged. Enter URL `http://127.0.0.1:18769/v1`, model name `local-streaming-asr`, and the separate local-only bearer key configured above. Click **Test (测试)** and then **Use it (使用)**. Unlike the 0.2 preview, v0.3.0 probes the service with a short synthesized speech sample (not your microphone); the model name containing “streaming” prioritizes the realtime WebSocket. Confirm the result says that words appear while you speak. Return home and select **Hold to talk (按住说话)**; do not turn on continuous listening. Each launch starts in demo mode until you explicitly select real execution.

Equivalent manual settings, if editing the settings file:

```toml
[service.local_stream_asr]
name = "Local Streaming ASR"
url = "http://127.0.0.1:18769/v1"
speech_model = "local-streaming-asr"
key_env = "SAYHAND_LOCAL_STREAM_KEY"

[hear]
by = "custom"
always = false

[transcribe.custom]
service = "local_stream_asr"
usd_per_hour = 0
streaming_usd_per_hour = 0
```

The action provider is independent. A local-only key must not be a cloud API key. To force batch transcription rather than realtime, set the speech service URL to the full `http://127.0.0.1:18769/v1/audio/transcriptions` endpoint and test that address again. A successful local model-list check alone does not establish realtime recognition.

```text
cd tools/local_stream_asr
python -m unittest -v test_bridge
```

Native Windows microphone and real local ASR quality/latency still need evaluation. This remains experimental, not a released desktop upgrade. See `docs/INTEGRATION_PREVIEW.md` for the native-client smoke test.
