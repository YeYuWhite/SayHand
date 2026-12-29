const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const { JSDOM, VirtualConsole } = require("jsdom");

const html = fs.readFileSync(path.join(__dirname, "../../assets/settings.html"), "utf8");

function fixture() {
  return {
    lang: "zh", first: false, page: "", use: "custom", gpt: "api", voice: "",
    acc: { deepseek: false, api: false, plan: false, custom: true },
    custom_profiles: ["codex"],
    custom: { name: "codex", endpoint: "responses", url: "https://example.test/v1", model: "vision-test", key_present: true, key_header: "", max_output_tokens: 8192, effort: "low", tier: "priority", speech_mode: "key", speech_model: "sensevoice", speech_url: "http://127.0.0.1:18000/v1", speech_key_present: true },
    talk: { mode: "key", needs: "", key: "f8", name: "F8", mic: "", mics: ["Test microphone"], typing_only: false, transcription: false, cloud_live: false, speech_configured: true, local_speech: true },
    rows: [
      { id: "use", name: "model", value: "custom", options: [["gpt", "GPT"], ["deepseek", "DeepSeek"], ["custom", "thirdParty"]] },
      { id: "pointer", name: "pointer", value: "fast", options: [["slow", "slow"], ["fast", "fast"]] },
    ],
    prefs: { lines: [], most: 3000, log: false },
    status: { running: true, paused: false, hidden: false },
  };
}

function mount(initial = fixture()) {
  const messages = [], errors = [];
  let bridge;
  const console = new VirtualConsole();
  console.on("jsdomError", (error) => errors.push(error));
  const dom = new JSDOM(html, {
    url: "http://localhost/",
    runScripts: "dangerously",
    pretendToBeVisual: true,
    virtualConsole: console,
    beforeParse(window) {
      bridge = new window.EventTarget();
      bridge.postMessage = (message) => messages.push(JSON.parse(JSON.stringify(message)));
      window.chrome = { webview: bridge };
    },
  });
  const send = (say, data = {}) => bridge.dispatchEvent(new dom.window.MessageEvent("message", { data: { say, ...data } }));
  send("state", { state: structuredClone(initial) });
  const document = dom.window.document;
  const find = (id) => { const value = document.getElementById(id); assert.ok(value, id + " must be visible"); return value; };
  const click = (id) => find(id).click();
  const input = (id, value, event = "input") => {
    const field = find(id);
    field.value = value;
    field.dispatchEvent(new dom.window.Event(event, { bubbles: true }));
  };
  return { dom, document, messages, errors, send, find, click, input, close() { assert.deepEqual(errors, []); dom.window.close(); } };
}

test("first-run connection page includes a working custom API entry", () => {
  const state = fixture();
  state.acc.custom = false;
  state.custom_profiles = [];
  const ui = mount(state);
  ui.click("f-custom");
  for (const id of ["api-url", "api-model", "api-key", "api-endpoint", "api-save"]) ui.find(id);
  assert.equal(ui.find("api-endpoint").options.length, 5);
  assert.equal(ui.find("api-key").type, "password");
  ui.close();
});

test("an existing custom account opens settings rather than first-run onboarding", () => {
  const ui = mount();
  ui.find("use-custom");
  ui.find("show-status");
  assert.equal(ui.document.getElementById("f-deepseek"), null);
  ui.click("account");
  assert.equal(ui.find("api-name").value, "codex");
  assert.equal(ui.find("api-effort").value, "low");
  assert.equal(ui.find("api-key").value, "");
  ui.close();
});

test("saving sends only supported fields, keeps speech separate, and clears keys after saving", () => {
  const ui = mount();
  ui.click("account");
  ui.input("api-key", "unit-test-secret");
  ui.input("api-speech_mode", "open", "change");
  ui.find("handsfree-info");
  ui.click("api-save");
  const save = ui.messages.findLast((m) => m.do === "save-custom");
  assert.equal(save.form.key, "unit-test-secret");
  assert.equal(save.form.effort, "low");
  assert.equal(save.form.speech_mode, "open");
  assert.equal(save.form.speech_url, "http://127.0.0.1:18000/v1");
  assert.equal(save.form.max_output_tokens, 8192);
  assert.equal(save.form.key_present, undefined);
  ui.send("connected", { who: "custom", state: fixture() });
  ui.click("account");
  assert.equal(ui.find("api-key").value, "");
  assert.equal(ui.find("api-speech_key").value, "");
  ui.close();
});

test("changing the endpoint URL requires entering its API key again", () => {
  const ui = mount();
  ui.click("account");
  assert.equal(ui.find("api-save").disabled, false);
  ui.input("api-url", "https://other.example/v1");
  assert.equal(ui.find("api-save").disabled, true);
  ui.input("api-key", "unit-test-new-key");
  assert.equal(ui.find("api-save").disabled, false);
  ui.close();
});

test("connection check is explicit, does not save, and distinguishes reachability from inference", () => {
  const ui = mount();
  ui.click("account");
  ui.click("api-test");
  const sent = ui.messages.findLast((m) => m.do === "test-custom");
  assert.equal(sent.speech, false);
  assert.equal(ui.messages.some((m) => m.do === "save-custom"), false);
  ui.send("custom-tested", { result: { ok: true, model_listed: true, speech: false } });
  assert.match(ui.find("api-feedback").textContent, /尚未验证实际生成/);
  ui.input("api-model", "different-model");
  assert.equal(ui.find("api-feedback").textContent, "");
  ui.close();
});

test("hands-free uses transcription without navigating to a cloud Live account", () => {
  const ui = mount();
  ui.click("mode-open");
  assert.ok(ui.messages.some((m) => m.do === "set" && m.id === "mode" && m.value === "open"));
  assert.equal(ui.document.getElementById("f-api"), null);
  assert.equal(ui.document.getElementById("api-save"), null);
  ui.close();
});

test("hands-free without transcription opens the speech configuration form", () => {
  const state = fixture();
  state.talk.speech_configured = false;
  state.talk.typing_only = true;
  state.custom.speech_mode = "off";
  const ui = mount(state);
  ui.click("mode-open");
  ui.find("api-speech_mode");
  assert.equal(ui.find("speech-options").open, true);
  assert.equal(ui.messages.some((m) => m.do === "set" && m.id === "mode"), false);
  ui.close();
});

test("an error retains the filled form and is displayed inline", () => {
  const ui = mount();
  ui.click("account");
  ui.input("api-model", "edited-model");
  ui.click("api-save");
  ui.send("failed", { why: "Test service is unavailable" });
  assert.equal(ui.find("api-model").value, "edited-model");
  assert.match(ui.find("api-error").textContent, /unavailable/);
  assert.equal(ui.find("api-save").disabled, false);
  ui.close();
});

test("show status island sends the recovery command", () => {
  const state = fixture();
  state.status.hidden = true;
  const ui = mount(state);
  assert.match(ui.find("app-status").textContent, /隐藏/);
  ui.click("show-status");
  assert.equal(ui.messages.findLast((m) => m.do === "show-status").do, "show-status");
  ui.close();
});

test("API metadata is inserted as text, not executable HTML", () => {
  const state = fixture();
  const text = "<img src=x onerror='window.injected=true'>";
  state.custom.model = text;
  const ui = mount(state);
  ui.click("account");
  assert.equal(ui.find("api-model").value, text);
  assert.equal(ui.document.querySelector(".api-form img"), null);
  assert.equal(ui.dom.window.injected, undefined);
  ui.close();
});

test("live status updates preserve the custom form and never replace an entered key", () => {
  const ui = mount();
  ui.send("status", { status: { running: true, paused: false, hidden: false, listening: true } });
  assert.match(ui.find("app-status").textContent, /聆听/);
  ui.click("account");
  ui.input("api-key", "unit-test-draft");
  const field = ui.find("api-key");
  ui.send("status", { status: { running: true, paused: true, hidden: false } });
  assert.equal(ui.find("api-key"), field);
  assert.equal(field.value, "unit-test-draft");
  ui.close();
});

test("English account settings and speech labels are complete", () => {
  const state = fixture();
  state.lang = "en";
  const ui = mount(state);
  ui.click("account");
  assert.match(ui.document.body.textContent, /Custom API/);
  assert.match(ui.document.body.textContent, /Speech transcription/);
  assert.match(ui.document.body.textContent, /Save and use/);
  assert.doesNotMatch(ui.find("page").textContent, /\bundefined\b/);
  ui.close();
});

test("custom service tier round trips in Responses and Chat Completions only", () => {
  const ui = mount();
  ui.click("account");
  assert.equal(ui.find("api-tier").value, "priority");
  ui.input("api-endpoint", "chat_completions", "change");
  ui.input("api-tier", "flex", "change");
  ui.click("api-save");
  assert.equal(ui.messages.findLast((m) => m.do === "save-custom").form.tier, "flex");
  ui.close();
});

test("existing realtime transcription model is shown and round trips only in push-to-talk mode", () => {
  const state = fixture();
  state.custom.speech_streaming_model = "existing-local-asr";
  const ui = mount(state);
  ui.click("account");
  assert.equal(ui.find("api-speech_streaming_model").value, "existing-local-asr");
  ui.input("api-model", "updated-model");
  ui.click("api-save");
  const save = ui.messages.findLast((m) => m.do === "save-custom");
  assert.equal(save.form.speech_streaming_model, "existing-local-asr");
  ui.close();
});

test("clearing the optional streaming model selects batch and missing old state renders blank", () => {
  const old = mount();
  old.click("account");
  assert.equal(old.find("api-speech_streaming_model").value, "");
  old.close();
  const state = fixture();
  state.custom.speech_streaming_model = "old-stream";
  const ui = mount(state);
  ui.click("account");
  ui.input("api-speech_streaming_model", "");
  ui.click("api-save");
  assert.equal(ui.messages.findLast((m) => m.do === "save-custom").form.speech_streaming_model, "");
  ui.close();
});

test("streaming field is hidden and excluded as an active setting for off or hands-free", () => {
  for (const mode of ["off", "open"]) {
    const state = fixture();
    state.custom.speech_streaming_model = "old-stream";
    const ui = mount(state);
    ui.click("account");
    ui.input("api-speech_mode", mode, "change");
    assert.equal(ui.document.getElementById("api-speech_streaming_model"), null);
    ui.click("api-save");
    assert.equal(ui.messages.findLast((m) => m.do === "save-custom").form.speech_streaming_model, "");
    ui.close();
  }
});
