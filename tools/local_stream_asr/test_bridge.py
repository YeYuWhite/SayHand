import base64, io, unittest, wave
from aiohttp import FormData
from aiohttp.test_utils import TestClient,TestServer
from bridge import StablePreview,Session,make_app,PREVIEW,COMPLETE,MODEL

class FakeStream:
    def __init__(self):
        self.i=0
    def accept(self,pcm,rate):
        self.i+=1
        return ["open a","open app","open apple"][min(self.i-1,2)]
    def finish(self):
        return "open the app"

def appended():
    return {"type":"input_audio_buffer.append","audio":base64.b64encode(b"\0\0"*960).decode()}
def session_update():
    return {"type":"session.update","session":{"audio":{"input":{"format":{"type":"audio/pcm","rate":24000}}}}}

class PrefixTests(unittest.TestCase):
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
