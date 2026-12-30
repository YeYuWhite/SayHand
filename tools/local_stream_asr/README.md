# Local streaming ASR prototype

This optional loopback service implements the subset of the transcription protocol used by SayHand's `src/write_along.rs` and `src/transcriber.rs`. It accepts only user-triggered mono PCM16 audio, never opens a microphone itself, never writes audio or transcripts to disk, and never opens a remote inference connection. Model files must already exist locally. The web service binds to 127.0.0.1 and requires a separate local-only bearer key.

## What is implemented

- `GET /v1/models`
- `GET /v1/realtime?intent=transcription` (WebSocket): `session.update`, audio append/clear/commit, non-executable preview snapshots with a tentative stable prefix, then the official committed/completed events.
- `POST /v1/audio/transcriptions`: PCM WAV fallback.
- Pluggable recognizer factory and a sherpa-onnx streaming transducer adapter (CPU, explicit model paths, two threads).
- Protocol tests use a deterministic fake recognizer, synthetic PCM and loopback HTTP/WebSocket. They prove protocol ordering, bounds, authorization, fallback and final-vs-preview semantics, not Chinese ASR accuracy.

**Important:** previews are intentionally sent as the new `sayhand.input_audio_transcription.preview` event, NOT as actionable standard transcript deltas. Stock SayHand ignores these previews. The integration-preview branch displays each revision in the F8 status bar without asking the model or dispatching a task; the official `completed` event supplies the final transcript. Stable prefixes are advisory and may be revised. No speculative execution is enabled in the F8 preview path.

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
