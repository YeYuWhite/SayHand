const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const { JSDOM, VirtualConsole } = require("jsdom");

const html = fs.readFileSync(path.join(__dirname, "../../assets/settings.html"), "utf8");

function fixture() {
  return {
    lang: "zh", first: false, page: "", work: "custom", hear: "custom",
    acc: { deepseek: null, api: null, plan: null },
    service: { work: "local", hear: "local" },
    services: [{ id: "local", name: "Local", url: "http://127.0.0.1:1234/v1", host: "127.0.0.1", key: true, tail: "test", work: "test-model", hear: "test-asr", full: { work: "", hear: "" }, after: { work: null, hear: null } }],
    talk: { mode: "key", key: "f8", name: "F8", mic: "", mics: ["Test mic"] },
    rows: [
      { id: "pointer", name: "pointer", value: "fast", options: [["slow","slow"],["fast","fast"]] },
      { id: "speed-custom", name: "speed", value: "normal", options: [["normal","normal"],["fast","quick"]] },
      { id: "precise-custom", name: "precise", value: "off", options: [["off","off"],["on","on"]] }
    ],
    prefs: { lines: [], most: 3000, log: false },
    status: { running: true, execution_mode: "demo", execution_pending: false, execution_requested: "demo" },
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
      window.HTMLCanvasElement.prototype.getContext = () => ({ measureText: (x) => ({ width: x.length * 8 }) });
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

const executionMessages = (ui) => ui.messages.filter((m) => m.do === "execution-mode");
const executionStatus = (mode, pending = false, requested = mode) => ({ running: true, execution_mode: mode, execution_pending: pending, execution_requested: requested });
test("execution is demo on startup and only explicit real-execution click sends a request", () => {
  const ui = mount();
  assert.equal(ui.find("execution-demo").getAttribute("aria-pressed"), "true");
  assert.equal(ui.find("execution-execute").getAttribute("aria-pressed"), "false");
  assert.match(ui.find("execution-status").textContent, /当前：演示模式/);
  assert.match(ui.document.querySelector(".execution-warning").textContent, /键盘和鼠标.*Esc/);
  assert.deepEqual(executionMessages(ui), []);
  ui.click("execution-demo");
  assert.deepEqual(executionMessages(ui), []);
  ui.click("execution-execute");
  assert.deepEqual(executionMessages(ui), [{ do: "execution-mode", mode: "execute" }]);
  assert.equal(ui.find("execution-demo").getAttribute("aria-pressed"), "true");
  assert.equal(ui.find("execution-execute").disabled, true);
  assert.match(ui.find("execution-status").textContent, /正在切换至实际执行/);
  ui.click("execution-execute");
  assert.equal(executionMessages(ui).length, 1);
  ui.send("status", { status: executionStatus("demo") }); // stale pre-request snapshot
  assert.equal(ui.find("execution-execute").disabled, true);
  assert.equal(ui.find("execution-execute").getAttribute("aria-pressed"), "false");
  ui.send("status", { status: executionStatus("demo", true, "execute"), execution_ack: "execute", execution_accepted: true });
  assert.equal(ui.find("execution-demo").disabled, false);
  ui.send("status", { status: executionStatus("execute") });
  assert.equal(ui.find("execution-execute").getAttribute("aria-pressed"), "true");
  assert.equal(ui.find("execution-demo").disabled, false);
  assert.equal(executionMessages(ui).length, 1);
  ui.close();
});
test("switching back to demo is explicit; pending and backend rejection never claim execution took effect", () => {
  const ui = mount();
  ui.click("execution-execute");
  ui.send("status", { status: executionStatus("demo"), execution_ack: "execute", execution_accepted: false }); // rejected with old requested mode
  assert.match(ui.find("execution-status").textContent, /切换未获批准/);
  assert.equal(ui.find("execution-demo").getAttribute("aria-pressed"), "true");
  assert.equal(ui.find("execution-execute").disabled, false);
  ui.send("status", { status: executionStatus("execute") });
  ui.click("execution-demo");
  assert.deepEqual(executionMessages(ui), [{ do: "execution-mode", mode: "execute" }, { do: "execution-mode", mode: "demo" }]);
  assert.equal(ui.find("execution-execute").getAttribute("aria-pressed"), "true");
  ui.send("status", { status: executionStatus("execute", true, "demo"), execution_ack: "demo", execution_accepted: true });
  assert.equal(ui.find("execution-demo").disabled, true);
  ui.send("status", { status: executionStatus("demo") });
  assert.equal(ui.find("execution-demo").getAttribute("aria-pressed"), "true");
  ui.close();
});
test("status-only full-state updates keep the API form alive and mode remains backend driven after returning", () => {
  const initial = fixture();
  const ui = mount(initial);
  ui.click("work");
  ui.click("add");
  ui.input("c-key", "synthetic-draft-key");
  const field = ui.find("c-key");
  ui.send("status", { status: executionStatus("demo", true, "execute") });
  assert.equal(ui.find("c-key"), field);
  initial.status = executionStatus("execute");
  ui.send("state", { state: initial });
  assert.equal(ui.find("c-key"), field);
  assert.equal(field.value, "synthetic-draft-key");
  ui.click("back");
  ui.click("back");
  assert.equal(ui.find("execution-execute").getAttribute("aria-pressed"), "true");
  assert.deepEqual(executionMessages(ui), []);
  ui.close();
});
test("English labels, unknown status, and pending startup are safe and never send automatically", () => {
  const en = fixture();
  en.lang = "en";
  en.status = executionStatus("demo", true, "execute");
  const ui = mount(en);
  assert.equal(ui.find("execution-demo").textContent, "Demo mode");
  assert.equal(ui.find("execution-execute").textContent, "Real execution");
  assert.match(ui.find("execution-status").textContent, /Current: Demo mode.*Switching to Real execution/);
  assert.equal(ui.find("execution-execute").disabled, true);
  assert.deepEqual(executionMessages(ui), []);
  ui.send("status", { status: { running: true } });
  assert.equal(ui.find("execution-execute").disabled, true);
  assert.equal(ui.find("execution-execute").getAttribute("aria-pressed"), "false");
  assert.deepEqual(executionMessages(ui), []);
  ui.close();
});

test("real execution requires a running app; demo remains available while paused or offline", () => {
  const ui = mount();
  ui.send("status", { status: { ...executionStatus("demo"), running: false } });
  assert.equal(ui.find("execution-execute").disabled, true);
  ui.click("execution-execute");
  assert.deepEqual(executionMessages(ui), []);
  ui.send("status", { status: { ...executionStatus("execute"), running: false, paused: true, offline: true } });
  assert.equal(ui.find("execution-demo").disabled, false);
  ui.click("execution-demo");
  assert.deepEqual(executionMessages(ui), [{ do: "execution-mode", mode: "demo" }]);
  assert.equal(ui.find("execution-demo").disabled, true);
  ui.close();
});


test("arm can be canceled before acknowledgement; stale demo snapshots and arm ack cannot complete cancellation", () => {
  const ui = mount();
  ui.click("execution-execute");
  assert.equal(ui.find("execution-demo").disabled, false);
  ui.click("execution-demo");
  assert.deepEqual(executionMessages(ui), [{ do: "execution-mode", mode: "execute" }, { do: "execution-mode", mode: "demo" }]);
  assert.equal(ui.find("execution-demo").disabled, true);
  ui.send("status", { status: executionStatus("demo") }); // old snapshot before arm
  assert.equal(ui.find("execution-execute").disabled, true);
  ui.send("status", { status: executionStatus("demo", true, "execute"), execution_ack: "execute", execution_accepted: true });
  assert.match(ui.find("execution-status").textContent, /正在切换至演示模式/);
  assert.equal(ui.find("execution-demo").disabled, true);
  ui.send("status", { status: executionStatus("demo"), execution_ack: "demo", execution_accepted: true });
  assert.equal(ui.find("execution-demo").getAttribute("aria-pressed"), "true");
  assert.equal(ui.find("execution-execute").disabled, false);
  assert.equal(executionMessages(ui).length, 2);
  ui.close();
});
test("matching ack rejection unlocks retry; mismatched or snapshot-only messages do not acknowledge", () => {
  const ui = mount();
  ui.click("execution-execute");
  ui.send("status", { status: executionStatus("demo"), execution_ack: "demo", execution_accepted: false });
  assert.equal(ui.find("execution-execute").disabled, true);
  ui.send("status", { status: executionStatus("demo", true, "execute") });
  ui.send("status", { status: executionStatus("demo") });
  assert.equal(ui.find("execution-execute").disabled, true);
  ui.send("status", { status: executionStatus("demo"), execution_ack: "execute", execution_accepted: false });
  assert.equal(ui.find("execution-execute").disabled, false);
  assert.equal(ui.find("execution-execute").getAttribute("aria-pressed"), "false");
  assert.match(ui.find("execution-status").textContent, /切换未获批准/);
  ui.click("execution-execute");
  assert.equal(executionMessages(ui).length, 2);
  assert.doesNotMatch(ui.find("execution-status").textContent, /切换未获批准/);
  ui.close();
});
test("cancel after accepted arm ack is still explicit; a rejected disarm leaves the real mode selected", () => {
  const ui = mount();
  ui.click("execution-execute");
  ui.send("status", { status: executionStatus("demo", true, "execute"), execution_ack: "execute", execution_accepted: true });
  assert.equal(ui.find("execution-demo").disabled, false);
  ui.click("execution-demo");
  ui.send("status", { status: executionStatus("execute"), execution_ack: "demo", execution_accepted: false });
  assert.equal(ui.find("execution-execute").getAttribute("aria-pressed"), "true");
  assert.equal(ui.find("execution-demo").disabled, false);
  assert.match(ui.find("execution-status").textContent, /切换未获批准/);
  assert.equal(executionMessages(ui).length, 2);
  ui.close();
});


test("voice IME hold is off by default, configurable only by explicit UI changes and reflects binding", () => {
  const initial=fixture();
  initial.ime_ptt={enabled:false,key:"f24"};
  initial.status.ime_ptt_binding="off";
  const ui=mount(initial);
  assert.equal(ui.find("ime-ptt-enable").checked,false);
  assert.equal(ui.find("ime-ptt-key").value,"f24");
  assert.equal(ui.find("ime-ptt-key").querySelectorAll("option").length,12);
  assert.deepEqual(ui.messages.filter(m=>m.id?.startsWith("ime-ptt")),[]);
  ui.click("ime-ptt-enable");
  assert.deepEqual(ui.messages.filter(m=>m.id?.startsWith("ime-ptt")),[{do:"set",id:"ime-ptt-enabled",value:"on"}]);
  ui.input("ime-ptt-key","f13","change");
  assert.equal(ui.messages.filter(m=>m.id==="ime-ptt-key").at(-1).value,"f13");
  ui.send("status",{status:{...initial.status,ime_ptt_binding:"conflict"}});
  assert.match(ui.find("ime-ptt-status").textContent,/冲突/);
  ui.send("status",{status:{...initial.status,ime_ptt_binding:"bound"}});
  assert.match(ui.find("ime-ptt-status").textContent,/已绑定/);
  assert.match(ui.find("ime-ptt-last").textContent,/尚未测试/);
  ui.send("status",{status:{...initial.status,ime_ptt_binding:"bound",ime_ptt_last:"已发键 2/2，等听写 · 52ms"}});
  assert.match(ui.find("ime-ptt-last").textContent,/2\/2.*52ms/);
  ui.send("status",{status:{...initial.status,ime_ptt_binding:"bound",ime_ptt_last:"发键后焦点丢失 2/2 · 54ms"}});
  assert.match(ui.find("ime-ptt-last").textContent,/焦点丢失/);
  ui.close();
});
