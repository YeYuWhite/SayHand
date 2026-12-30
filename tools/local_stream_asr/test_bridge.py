import base64, io, unittest, wave
from aiohttp import FormData
from aiohttp.test_utils import TestClient,TestServer
from bridge import StablePreview,Session,SherpaStream,make_app,PREVIEW,COMPLETE,MODEL,SEGMENT

class FakeStream:
    def __init__(self):
        self.i=0
    def accept(self,pcm,rate):
        self.i+=1
        return ["open a","open app","open apple"][min(self.i-1,2)]
    def finish(self):
        return "open the app"

class FakeEndpointStream:
    """Synthetic decoder with two acoustic endpoints; no real audio inference."""
    first = "显示测试标记，执行本句"
    second = "清除测试标记，执行本句"
    def __init__(self):
        self.i = 0
    def accept(self, pcm, rate):
        self.i += 1
        return ["显示测试", self.first, "清除测试", self.second][self.i-1] if self.i <= 4 else ""
    def endpoint(self):
        return {2:self.first, 4:self.second}.get(self.i)
    def finish(self):
        return "" if self.i >= 4 else "普通最后一句"

def appended():
    return {"type":"input_audio_buffer.append","audio":base64.b64encode(b"\0\0"*960).decode()}
def session_update(endpoints=False):
    return {"type":"session.update","session":{"audio":{"input":{"format":{"type":"audio/pcm","rate":24000},
            "transcription":{"sayhand_segment_endpoints":endpoints}}}}}

class PrefixTests(unittest.TestCase):
    def test_sherpa_final_padding_keeps_input_sampling_rate(self):
        class Stream:
            def __init__(self): self.calls=[]
            def accept_waveform(self,rate,samples): self.calls.append((rate,len(samples)))
            def input_finished(self): pass
        class Recognizer:
            def create_stream(self): return Stream()
            def is_ready(self,_): return False
            def get_result(self,_): return ""
        for rate in (8000,16000,24000,48000):
            stream=SherpaStream(Recognizer())
            stream.accept(b"\0\0"*100,rate)
            with self.assertRaises(ValueError):
                stream.accept(b"\0\0"*10,rate+1)
            stream.finish()
            self.assertEqual(stream.s.calls,[(rate,100),(rate,rate//2)])

    def test_revision_and_noncommitted(self):
        p=StablePreview()
        self.assertEqual(p.observe("open a")["stable_prefix"],"")
        self.assertEqual(p.observe("open app")["stable_prefix"],"open a")
        self.assertFalse(p.observe("open door")["committed"])
        self.assertEqual(p.stable,"open ")
    def test_commit_and_reset(self):
        s=Session(FakeStream)
        with self.assertRaises(ValueError):s.update(appended())
        s.update(session_update())
        first=s.update(appended())[0]
        self.assertEqual(first["type"],PREVIEW)
        self.assertFalse(first["committed"])
        self.assertNotIn("delta",first)
        done=s.update({"type":"input_audio_buffer.commit"})
        self.assertEqual(done[1]["type"],COMPLETE)
        self.assertEqual(done[1]["transcript"],"open the app")
        self.assertNotEqual(first["item_id"],s.update(appended())[0]["item_id"])
    def test_endpoints_are_immutable_before_recording_commit(self):
        s=Session(FakeEndpointStream)
        s.update(session_update(True))
        a=FakeEndpointStream.first;b=FakeEndpointStream.second
        first=s.update(appended())
        self.assertEqual([x["type"] for x in first],[PREVIEW])
        early=s.update(appended())
        self.assertEqual([x["type"] for x in early],[PREVIEW,SEGMENT])
        self.assertEqual(early[1]["sequence"],1)
        self.assertTrue(early[1]["committed"])
        self.assertEqual(early[1]["prefix"],a)
        self.assertEqual(early[1]["item_id"],first[0]["item_id"])
        middle=s.update(appended())
        self.assertEqual(middle[0]["text"],a+" 清除测试")
        next_done=s.update(appended())
        self.assertEqual(next_done[-1]["type"],SEGMENT)
        self.assertEqual(next_done[-1]["sequence"],2)
        self.assertEqual(next_done[-1]["prefix"],a+" "+b)
        final=s.update({"type":"input_audio_buffer.commit"})
        self.assertEqual(final[-1]["transcript"],a+" "+b)
        self.assertNotEqual(first[0]["item_id"],s.update(appended())[0]["item_id"])

    def test_normal_client_does_not_enable_endpoint_mode(self):
        s=Session(FakeEndpointStream);s.update(session_update())
        s.update(appended())
        events=s.update(appended())
        self.assertTrue(all(x["type"]!=SEGMENT for x in events))
        self.assertFalse(s.segments)

    def test_endpoint_then_clear_does_not_replay_prefix(self):
        s=Session(FakeEndpointStream);s.update(session_update(True))
        s.update(appended()); old=s.update(appended())[-1]["item_id"]
        s.update({"type":"input_audio_buffer.clear"})
        event=s.update(appended())[0]
        self.assertNotEqual(old,event["item_id"])
        self.assertEqual(event["text"],"显示测试")
        self.assertFalse(event["committed"])

    def test_invalid_pcm_and_cancel(self):
        s=Session(FakeStream);s.update(session_update())
        with self.assertRaises(ValueError):s.update({"type":"input_audio_buffer.append","audio":"?"})
        with self.assertRaises(ValueError):s.update({"type":"input_audio_buffer.append","audio":"AA=="})
        s.update(appended());s.update({"type":"input_audio_buffer.clear"})
        self.assertEqual(s.update({"type":"input_audio_buffer.commit"})[1]["transcript"],"")

class Integration(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.client=TestClient(TestServer(make_app(FakeStream,"test-only-key")))
        await self.client.start_server()
        self.headers={"Authorization":"Bearer test-only-key"}
    async def asyncTearDown(self):
        await self.client.close()
    async def test_authorized_models(self):
        r=await self.client.get("/v1/models");self.assertEqual(r.status,401)
        r=await self.client.get("/v1/models",headers=self.headers)
        self.assertEqual((await r.json())["data"][0]["id"],MODEL)
    async def test_websocket_live_preview_then_commit(self):
        async with self.client.ws_connect("/v1/realtime?intent=transcription",headers=self.headers) as ws:
            await ws.send_json(session_update());self.assertEqual((await ws.receive_json())["type"],"session.updated")
            await ws.send_json(appended());draft=await ws.receive_json()
            self.assertEqual(draft["type"],PREVIEW);self.assertEqual(draft["text"],"open a")
            self.assertFalse(draft["committed"]);self.assertNotIn("delta",draft)
            await ws.send_json(appended());next_draft=await ws.receive_json()
            self.assertEqual(next_draft["stable_prefix"],"open a")
            await ws.send_json({"type":"input_audio_buffer.commit"})
            self.assertEqual((await ws.receive_json())["type"],"input_audio_buffer.committed")
            done=await ws.receive_json();self.assertEqual(done["type"],COMPLETE)
            self.assertEqual(done["transcript"],"open the app")
    async def test_batch_fallback(self):
        b=io.BytesIO()
        with wave.open(b,"wb") as w:
            w.setnchannels(1);w.setsampwidth(2);w.setframerate(24000);w.writeframes(b"\0\0"*960)
        form=FormData();form.add_field("file",b.getvalue(),filename="synthetic.wav",content_type="audio/wav")
        r=await self.client.post("/v1/audio/transcriptions",data=form,headers=self.headers)
        self.assertEqual(r.status,200);self.assertEqual((await r.json())["text"],"open the app")
if __name__=="__main__":
    unittest.main()
