"""Run SayHand's real Windows CLI on a synthetic/local WAV in an isolated simulated desktop.
No account login, external model, real microphone, global hooks or actual keyboard/mouse.
The ASR bridge must already listen on 127.0.0.1; only its separate local test key is used.
"""
from __future__ import annotations

import argparse
import http.server
import json
import math
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import threading
import time
import wave
import zlib


def blank_png(path: Path, w=1280, h=720):
    def chunk(name: bytes, data: bytes):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data) & 0xFFFFFFFF)
    pixels = (b"\x00" + bytes([90, 90, 90]) * w) * h
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) +
                     chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b""))


def synthetic_tone(path: Path):
    # Deterministic fake recognizer CI fixture only, NOT actual spoken Mandarin.
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(24000)
        w.writeframes(b"".join(struct.pack("<h", int(12000 * math.sin(2 * math.pi * 440 * i / 24000)))
                               for i in range(24000 * 2)))


def run(cli: Path, wav: Path, port: int, expected: list[bool], seconds: int) -> dict:
    key = os.environ.get("SAYHAND_LOCAL_STREAM_KEY")
    if not key:
        raise SystemExit("Set the isolated bridge key in SAYHAND_LOCAL_STREAM_KEY")
    requests = []
    class RefuseModel(http.server.BaseHTTPRequestHandler):
        def blocked(self):
            requests.append({"method":self.command,"path":self.path.split("?")[0]})
            self.send_response(400)
            self.send_header("Content-Length", "0")
            self.end_headers()
        do_POST = do_GET = blocked
        def log_message(self, *_): pass

    # An inert loopback model endpoint detects any accidental model request.
    with http.server.ThreadingHTTPServer(("127.0.0.1",0), RefuseModel) as server:
        thread = threading.Thread(target=server.serve_forever,daemon=True)
        thread.start()
        try:
            with tempfile.TemporaryDirectory(prefix="sayhand-early-local-") as tmp:
                root=Path(tmp)
                blank_png(root/"blank.png")
                (root/"sim.json").write_text(json.dumps({"start":"desk","states":{"desk":{"image":"blank.png"}}}),encoding="utf-8")
                (root/"settings.toml").write_text(f'''
[app]
language = "zh"
proxy = "none"
[model]
provider = "openai"
quick = false
film = false
session = false
[provider.openai]
auth = "api_key"
model = "local-test-inert"
tier = "default"
url = "http://127.0.0.1:{server.server_port}/v1"
key_env = "SAYHAND_ISOLATED_MODEL_TEST_KEY"
[hear]
by = "openai"
always = false
[transcribe.openai]
url = "http://127.0.0.1:{port}/v1"
model = "local-streaming-asr"
streaming_model = "local-streaming-asr"
key_env = "SAYHAND_ISOLATED_ASR_TEST_KEY"
usd_per_hour = 0
streaming_usd_per_hour = 0
[log]
dir = "logs"
text = false
pictures = false
thoughts = false
''', encoding="utf-8")
                # The only keys read by the test are fake model auth and local ASR auth;
                # no current SayHand settings, account files, or secret env dumps.
                env = os.environ.copy()
                env["SAYHAND_ISOLATED_MODEL_TEST_KEY"] = "local-only-not-a-real-api-key"
                env["SAYHAND_ISOLATED_ASR_TEST_KEY"] = key
                args = [str(cli), "run", "--config", str(root/"settings.toml"), "--sim", str(root/"sim.json"),
                        "--wav", str(wav), "--early-local-test", "--once", str(seconds)]
                start=time.monotonic()
                # Never print raw transcripts or arbitrary stdout; metrics come from our isolated logs.
                p=subprocess.run(args,cwd=root,env=env,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,
                                 stderr=subprocess.STDOUT,timeout=seconds+35,
                                 creationflags=getattr(subprocess,"CREATE_NO_WINDOW",0))
                elapsed=round((time.monotonic()-start)*1000)
                events=[json.loads(line) for log in sorted((root/"logs").glob("run-*.jsonl"))
                        for line in log.read_text(encoding="utf-8").splitlines() if line.strip()]
                actions=[{k:e.get(k) for k in ("marker","sequence","ms","t")} for e in events if e.get("ev")=="early_local_action"]
                first=next((e.get("t") for e in events if e.get("ev")=="speech_preview_ready"),None)
                wav_end=next((e.get("t") for e in events if e.get("ev")=="wav_end"),None)
                written=next((e for e in events if e.get("ev")=="written_along" and "ms" in e),None)
                no_replay=any(e.get("ev")=="early_local_final_no_replay" for e in events)
                asks=sum(e.get("ev")=="ask" for e in events)
                passed=(p.returncode==0 and [e["marker"] for e in actions]==expected
                        and first is not None and wav_end is not None and written is not None
                        and all(e["t"] < wav_end for e in actions) and (not expected or no_replay)
                        and asks==0 and not requests)
                result={"pass":passed,"exit_code":p.returncode,"duration_ms":elapsed,
                        "first_preview_log_ms":first,"first_preview_from_recording_ms":next((e.get("ms") for e in events if e.get("ev")=="speech_preview_ready"),None),
                        "wav_end_log_ms":wav_end,"segment_actions":actions,
                        "final_recognition_after_commit_ms":written.get("ms") if written else None,
                        "final_log_ms":written.get("t") if written else None,"final_no_replay":no_replay,
                        "model_asks":asks,"local_model_http_requests":len(requests)}
                return result
        finally:
            server.shutdown();thread.join(timeout=3)


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli",type=Path,required=True)
    parser.add_argument("--wav",type=Path)
    parser.add_argument("--port",type=int,default=18769)
    parser.add_argument("--expect",choices=["show-clear","show","none"],default="show-clear")
    parser.add_argument("--seconds",type=int,default=30)
    parser.add_argument("--fake-ci-tone",action="store_true",help="deterministic fake recognizer fixture only")
    opt=parser.parse_args()
    expected={"show-clear":[True,False],"show":[True],"none":[]}[opt.expect]
    if opt.fake_ci_tone:
        if opt.wav is not None: parser.error("Choose either --wav or --fake-ci-tone")
        with tempfile.TemporaryDirectory(prefix="sayhand-tone-") as d:
            wav=Path(d)/"tone.wav";synthetic_tone(wav)
            result=run(opt.cli.resolve(),wav,opt.port,expected,opt.seconds)
    else:
        if not opt.wav: parser.error("Supply --wav or --fake-ci-tone")
        result=run(opt.cli.resolve(),opt.wav.resolve(),opt.port,expected,opt.seconds)
    print(json.dumps(result,ensure_ascii=False))
    raise SystemExit(0 if result["pass"] else 1)

if __name__=="__main__":
    main()
