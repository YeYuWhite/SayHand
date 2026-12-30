"""Loopback-only streaming ASR adapter for SayHand's F8 transcription protocol.

The stock client understands the completed event; the new preview event is deliberately
non-executable. No microphone capture, remote inference, or persistent audio storage.
"""
from __future__ import annotations

import argparse
import asyncio
import base64
import binascii
import hmac
import io
import json
import os
from pathlib import Path
import uuid
import wave
from dataclasses import dataclass
from typing import Protocol

from aiohttp import web, WSMsgType

MODEL = "local-streaming-asr"
PREVIEW = "sayhand.input_audio_transcription.preview"
COMPLETE = "conversation.item.input_audio_transcription.completed"
SEGMENT = "sayhand.input_audio_transcription.segment.completed"
MAX_SECONDS = 60
MAX_BYTES = 48_000 * 2 * MAX_SECONDS
DEFAULT_RATE = 24_000

class Recognizer(Protocol):
    def accept(self, pcm: bytes, sample_rate: int) -> str: ...
    def finish(self) -> str: ...

class Factory(Protocol):
    def __call__(self) -> Recognizer: ...

def common_prefix(a: str, b: str) -> str:
    end = 0
    for x, y in zip(a, b):
        if x != y:
            break
        end += 1
    return a[:end]

@dataclass
class StablePreview:
    previous: str = ""
    stable: str = ""
    revision: int = 0

    def observe(self, text: str) -> dict | None:
        text = text.strip()
        stable = common_prefix(self.previous, text)
        if text == self.previous and stable == self.stable:
            return None
        self.revision += 1
        self.previous, self.stable = text, stable
        return {"text": text, "stable_prefix": stable, "revision": self.revision,
                "committed": False}

class Session:
    def __init__(self, factory: Factory):
        self.factory = factory
        self.rate = DEFAULT_RATE
        self.configured = False
        self.allow_segments = False
        self.reset()

    def reset(self):
        self.recognizer = self.factory()
        self.item_id = uuid.uuid4().hex
        self.bytes_received = 0
        self.preview = StablePreview()
        self.segments: list[str] = []

    def update(self, event: dict) -> list[dict]:
        kind = event.get("type")
        if kind == "session.update":
            if self.bytes_received:
                raise ValueError("Cannot replace session mid-utterance")
            fmt = event.get("session", {}).get("audio", {}).get("input", {}).get("format", {})
            rate = fmt.get("rate", DEFAULT_RATE)
            if fmt.get("type", "audio/pcm") != "audio/pcm" or rate not in (8000,16000,22050,24000,32000,44100,48000):
                raise ValueError("Expected mono signed 16-bit PCM")
            transcription = event.get("session", {}).get("audio", {}).get("input", {}).get("transcription", {})
            # Normal/older clients never request segmentation, so their decoder
            # context and final recognition behavior remain unchanged.
            self.allow_segments = isinstance(transcription, dict) and transcription.get("sayhand_segment_endpoints") is True
            self.rate = rate
            self.configured = True
            return [{"type": "session.updated"}]
        if not self.configured:
            raise ValueError("Send session.update first")
        if kind == "input_audio_buffer.append":
            try:
                pcm = base64.b64decode(event.get("audio", ""), validate=True)
            except (TypeError, binascii.Error) as exc:
                raise ValueError("Invalid PCM base64") from exc
            if len(pcm) % 2:
                raise ValueError("PCM has a partial sample")
            if self.bytes_received + len(pcm) > self.rate * 2 * MAX_SECONDS:
                raise ValueError("Utterance exceeds local limit")
            if not pcm:
                return []
            self.bytes_received += len(pcm)
            current = self.recognizer.accept(pcm, self.rate).strip()
            # A decoder endpoint is an ASR boundary, not permission to execute.
            # Only the local client's separately opted-in exact grammar can consume it.
            endpoint = getattr(self.recognizer, "endpoint", None)
            done = endpoint() if self.allow_segments and endpoint else None
            if done:
                self.segments.append(done.strip())
                current = ""
            # Every preview remains a complete, revisable snapshot of this recording.
            cumulative = " ".join(self.segments + ([current] if current else []))
            part = self.preview.observe(cumulative)
            events = [] if part is None else [{"type": PREVIEW, "item_id": self.item_id, **part}]
            if done:
                events.append({"type": SEGMENT, "item_id": self.item_id,
                               "sequence": len(self.segments), "text": self.segments[-1],
                               "prefix": " ".join(self.segments), "committed": True})
            return events
        if kind == "input_audio_buffer.commit":
            item = self.item_id
            remainder = self.recognizer.finish().strip() if self.bytes_received else ""
            final = " ".join(self.segments + ([remainder] if remainder else []))
            self.reset()
            return [{"type": "input_audio_buffer.committed", "item_id": item},
                    {"type": COMPLETE, "item_id": item, "transcript": final}]
        if kind == "input_audio_buffer.clear":
            self.reset()
            return [{"type": "input_audio_buffer.cleared"}]
        raise ValueError("Unsupported local transcription event")

class SherpaFactory:
    """Explicit local transducer files; this class never downloads a model."""
    def __init__(self, tokens: Path, encoder: Path, decoder: Path, joiner: Path):
        for file in (tokens, encoder, decoder, joiner):
            if not file.is_file():
                raise FileNotFoundError(f"Local model file is missing: {file.name}")
        import sherpa_onnx
        self.recognizer = sherpa_onnx.OnlineRecognizer.from_transducer(
            tokens=str(tokens), encoder=str(encoder), decoder=str(decoder), joiner=str(joiner),
            num_threads=2, sample_rate=16000, feature_dim=80,
            # Disable forced-duration endpoint within our 60s recording cap;
            # only decoder trailing-silence rules can end a segment early.
            enable_endpoint_detection=True, rule1_min_trailing_silence=2.4,
            rule2_min_trailing_silence=1.2, rule3_min_utterance_length=120.0,
            decoding_method="greedy_search", provider="cpu")

    def __call__(self) -> Recognizer:
        return SherpaStream(self.recognizer)

class SherpaStream:
    def __init__(self, recognizer):
        self.r = recognizer
        self.s = recognizer.create_stream()
        self.input_rate = None

    def _decode(self) -> str:
        while self.r.is_ready(self.s):
            self.r.decode_stream(self.s)
        return self.r.get_result(self.s)

    def accept(self, pcm: bytes, sample_rate: int) -> str:
        import numpy as np
        # The sherpa feature stream requires a fixed input sample rate;
        # changing it can abort the whole native process, not raise Python.
        if self.input_rate is not None and self.input_rate != sample_rate:
            raise ValueError("Cannot change a recognizer stream's sample rate")
        self.input_rate = sample_rate
        samples = np.frombuffer(pcm, dtype="<i2").astype(np.float32) / 32768
        self.s.accept_waveform(sample_rate, samples)
        return self._decode()

    def endpoint(self) -> str | None:
        if not self.r.is_endpoint(self.s):
            return None
        text = self.r.get_result(self.s).strip()
        if not text:
            return None
        self.r.reset(self.s)
        return text

    def finish(self) -> str:
        import numpy as np
        rate = self.input_rate or 16000
        # Preserve the input rate in the same stream when flushing tail silence.
        self.s.accept_waveform(rate, np.zeros(rate // 2, dtype=np.float32))
        self.s.input_finished()
        return self._decode()

def error(message: str) -> dict:
    return {"type": "error", "error": {"message": message}}

def decode_wav(payload: bytes) -> tuple[bytes,int]:
    try:
        with wave.open(io.BytesIO(payload),"rb") as wav:
            rate = wav.getframerate()
            if wav.getnchannels() != 1 or wav.getsampwidth() != 2 or wav.getcomptype() != "NONE":
                raise ValueError("Expected mono 16-bit PCM WAV")
            if not 8000 <= rate <= 48000 or wav.getnframes() > rate * MAX_SECONDS:
                raise ValueError("WAV exceeds local limit")
            return wav.readframes(wav.getnframes()), rate
    except (wave.Error, EOFError) as exc:
        raise ValueError("Invalid WAV") from exc

def make_app(factory: Factory, local_key: str) -> web.Application:
    if not local_key:
        raise ValueError("Set a nonempty local-only key")
    lock = asyncio.Lock()

    @web.middleware
    async def authorize(request, handler):
        value = request.headers.get("Authorization", "")
        if not hmac.compare_digest(value, "Bearer " + local_key):
            return web.json_response({"error":{"message":"Local ASR authorization required"}},status=401)
        return await handler(request)

    async def models(_):
        return web.json_response({"object":"list","data":[{"id":MODEL,"object":"model"}]})

    async def realtime(request):
        if request.query.get("intent") != "transcription":
            return web.json_response({"error":{"message":"Transcription only"}},status=400)
        ws = web.WebSocketResponse(max_msg_size=2*MAX_BYTES, heartbeat=20)
        await ws.prepare(request)
        session = Session(factory)
        async for message in ws:
            if message.type != WSMsgType.TEXT:
                continue
            try:
                parsed = json.loads(message.data)
                if not isinstance(parsed, dict):
                    raise ValueError("Expected a JSON object")
                async with lock:
                    events = await asyncio.to_thread(session.update, parsed)
                for event in events:
                    await ws.send_json(event)
            except (ValueError,TypeError):
                await ws.send_json(error("Invalid local transcription request"))
            except Exception:
                await ws.send_json(error("Local recognizer failed"))
        return ws

    async def batch(request):
        try:
            reader = await request.multipart()
            audio = None
            async for part in reader:
                if part.name == "file":
                    out = bytearray()
                    while True:
                        chunk = await part.read_chunk()
                        if not chunk:
                            break
                        out += chunk
                        if len(out) > MAX_BYTES:
                            raise ValueError("Audio exceeds local limit")
                    audio = bytes(out)
                else:
                    await part.release()
            if audio is None:
                raise ValueError("Missing WAV")
            pcm,rate=decode_wav(audio)
            def transcribe():
                stream=factory()
                stream.accept(pcm,rate)
                return stream.finish().strip()
            async with lock:
                transcript=await asyncio.to_thread(transcribe)
            return web.json_response({"text":transcript})
        except (ValueError,TypeError):
            return web.json_response({"error":{"message":"Invalid local WAV request"}},status=422)
        except Exception:
            return web.json_response({"error":{"message":"Local recognizer failed"}},status=500)

    app=web.Application(client_max_size=2*MAX_BYTES,middlewares=[authorize])
    for prefix in ("","/v1"):
        app.router.add_get(prefix+"/models",models)
        app.router.add_get(prefix+"/realtime",realtime)
        app.router.add_post(prefix+"/audio/transcriptions",batch)
    return app

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    for name in ("tokens","encoder","decoder","joiner"):
        parser.add_argument("--"+name,type=Path,required=True)
    parser.add_argument("--port",type=int,default=18769)
    args=parser.parse_args()
    key=os.environ.get("SAYHAND_LOCAL_STREAM_KEY","")
    if not key:
        raise SystemExit("Set SAYHAND_LOCAL_STREAM_KEY to a local-only random key")
    factory=SherpaFactory(args.tokens,args.encoder,args.decoder,args.joiner)
    web.run_app(make_app(factory,key),host="127.0.0.1",port=args.port,access_log=None)

if __name__=="__main__":
    main()
