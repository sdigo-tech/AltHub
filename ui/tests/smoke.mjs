// Headless smoke test of the settings page with a mocked backend (no devices, no window).
// Run: node ui/tests/smoke.mjs   (needs the `playwright` package, e.g. installed globally:
//      set NODE_PATH to the global node_modules)
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { createRequire } from "node:module";

// Local install first, then a global one (NODE_PATH = `npm root -g`).
const require = createRequire(import.meta.url);
let pw;
try {
  pw = require("playwright");
} catch {
  pw = require(join(process.env.NODE_PATH || "", "playwright"));
}
const { chromium } = pw;

const here = dirname(fileURLToPath(import.meta.url));
const html = readFileSync(join(here, "..", "index.html"), "utf8");

// The mock answers the same JSON requests as src/bin/ahub-ui.rs.
const mock = `
window.__calls = [];
window.__saveFail = false;
let cfg = { schema_version: 1, profiles: [
  { id: "desktop", name: "デスクトップ", default: true, devices: { "2C3D4E5F": { onboard_slot: 1 } } },
  { id: "game", name: "ゲーム", apps: [{ path: "C:\\\\Games\\\\a.exe" }], devices: {} } ] };
let rev = 1;
const status = { pid: 1, version: "1.0.0", generation: 3, profile_id: "desktop", profile_name: "デスクトップ",
  reason: "どのプロファイルにも登録していないアプリ", pinned: null,
  foreground: { exe_name: "brave.exe", exe_path: "C:\\\\Program Files\\\\brave.exe" },
  devices: [
    { key: "046D:C08B:X", name: "G502 HERO", connection: "USB", apply: "confirmed", detail: "本体プロファイル 1", protected: false, unit_id: "2C3D4E5F", capabilities: ["onboard"], onboard_profiles: 5 },
    { key: "046D:C33F:Y", name: "G813", connection: "USB", apply: "not_configured", protected: false, unit_id: "1B2C3D4E", capabilities: ["onboard", "gkey", "lighting", "brightness", "fx:off", "fx:fixed", "fx:breathing", "fx:cycle", "fx:wave"], onboard_profiles: 3, gkey_count: 5 },
    { key: "046D:C363:Z", name: "G515 <b>RAPID</b>", connection: "USB", apply: "protected", protected: true },
    { key: "046D:C363:W", name: "G515 RAPID TKL", connection: "USB", apply: "not_configured", protected: false, unit_id: "0A1B2C3D", capabilities: ["lighting", "perkey", "analog", "analog_set", "keymap"] },
    { key: "046D:C33C:V", name: "G512 Carbon", connection: "USB", apply: "not_configured", protected: false, unit_id: "4E5F6071", capabilities: ["lighting", "perkey", "disable_keys", "fn_keys"] } ],
  latency: { samples: 10, p95_ms: 0.03 } };
window.__savedName = () => cfg.profiles[0].name;
window.__savedDevices = () => cfg.profiles[0].devices || {};
window.__savedRemap = () => cfg.profiles[0].remap || {};
window.__savedCfg = () => cfg;
const answer = (cmd, args) => {
  switch (cmd) {
    case "state": return { status, alive: true, config: structuredClone(cfg), configRev: String(rev), ghubWriters: [], allowWithGhub: false,
      specials: [{ id: "dpi-up", name: "DPI 上げ" }], media: [{ id: "volume-up", name: "音量を上げる", usage: 0xE9 }], keys: ["W"], remapKeys: ["LShift", "RShift", "LAlt", "RAlt", "W", "A", "C", "F13", "PrintScreen", "VolumeUp", "\`", "["], layoutKeys: { BracketLeft: "\`", BracketRight: "[" }, keyLabels: { "\`": "@" }, keymapTargets: ["KeyA", "KeyC", "PrintScreen", "ControlLeft", "ShiftLeft", "AudioVolumeUp"], home: "C:\\\\x" };
    case "apps": return [{ name: "notepad.exe", path: "C:\\\\Windows\\\\notepad.exe" }];
    case "log": return Date.now() + " gen 3 [前面の変化] C:\\\\Games\\\\a.exe → ゲーム（登録パスに一致）\\n" + Date.now() + " G502 HERO：本体プロファイル 2 に切り替え（読み戻しで確認）";
    case "saveConfig":
      if (window.__saveFail) throw new Error("ほかの場所で設定が変更されています");
      if (args.base !== String(rev)) throw new Error("rev mismatch " + args.base);
      cfg = args.config; rev++; return { rev: String(rev) };
    case "onboard": return { macroOk: true, name: window.__obName || "G502 HERO Gaming Mouse", kind: "マウス",
      factory: window.__obFactory || [{ type: "mouse", buttons: 1 }, { type: "mouse", buttons: 2 }], unit: "2C3D4E5F", protected: null, mode: 1, current: 1, buttonCount: 2, hasLights: true,
      profiles: [{ number: 1, sector: 1, name: "", reportRateMs: 1, defaultDpi: 0, dpi: [800, 1600],
        leds: [{ type: "breathing", color: [0, 220, 255], period: 8000, intensity: 0 }, { type: "other", id: 4 }],
        buttons: [{ label: "マウス 左", binding: { type: "mouse", buttons: 1 } }, { label: "マウス 左+右", binding: { type: "mouse", buttons: 3 } }] }] };
    case "backups": return [];
    case "migrateSources": return [{ file: "2C3D4E5F-1.json", ms: 1796100000000, name: "G502 HERO", unit: "2C3D4E5F", profiles: 5, buttonCount: 11 }];
    case "migrate":
      if (!args.backup) throw new Error("source expected");
      if (args.apply) {
        if (args.sourceHash !== "S1" || args.targetHash !== "T1") throw new Error("hash mismatch");
        window.__migrateApplied = true;
        return answer("onboard", {});
      }
      return { rows: [{ button: 0, shift: false, before: "マウス 左", after: "マウス 左", skipped: null, changed: false }, { button: 1, shift: false, before: "マウス 左+右", after: "Ctrl+W", skipped: null, changed: true }],
        dpi_before: "800 / 1600（既定 1・シフト 1）", dpi_after: "400 / 1600（既定 2・シフト 1）", source_hash: "S1", target_hash: "T1", changes: true, blocked: null };
    case "keymapCheck":
      window.__kmPhases = [...(window.__kmPhases || []), args.phase];
      if (args.phase === "start") return { keys: [["KeyA", "Numpad1"], ["ShiftLeft", "Numpad2"]] };
      if (args.phase === "learn") return { prompts: ["Numpad7", "Numpad8"], sent: { KeyA: 0x60, KeyB: 0x61 } };
      if (args.phase === "learned") { const before = String(rev); window.__learned = args.learned; rev++; return { rev: String(rev), before, model: "C363" }; }
      if (args.phase === "ok") { const before = String(rev); cfg.verified_keyboards = ["C363"]; rev++; return { rev: String(rev), before, model: "C363" }; }
      return {};
    case "fnKeys": if (args.set != null) window.__fnMedia = args.set; return { media: !!window.__fnMedia, default_media: false };
    case "pickGkey": return { g: "G3" };
    case "pickKey": return { id: (window.__picks = (window.__picks || 0) + 1) === 1 ? "23" : "65" };
    case "analog": return { travel: 25, layout: 10, files: [{ id: 7, kind: "作動点", keys: [[1, 13], [2, 13], [3, 15], [0x57, 15]] }, { id: 4, kind: "ラピッドトリガーの感度", keys: [[1, 4]] }] };
    case "readSlot": if (args.slot !== 1) throw new Error("slot " + args.slot); return { hex: "AB12" };
    case "setLed": window.__led = args; return answer("onboard", {});
    case "setDpi": {
      // A profile keeps this slot on the PC: the resident's copy follows the write.
      const p = cfg.profiles[0], before = String(rev); rev++;
      const d = ((p.devices ||= {})["2C3D4E5F"] ||= {});
      const prev = { [p.id]: d.stored ?? null }; d.stored = "CD34";
      return { ...answer("onboard", {}), note: "PC に保存した「" + p.name + "」の中身も、マウスと同じ内容に書き換えました",
        kept: { before, rev: String(rev), unit: "2C3D4E5F", hex: "CD34", ids: [p.id], names: [p.name], slot: d.onboard_slot, prev } };
    }
    case "setButton": window.__btn = args; return answer("onboard", {});
    case "setButtonMacro": window.__obMacro = args; return answer("onboard", {});
    case "adminState": return { task: !!window.__adminTask, startup: window.__startup !== false || !!window.__adminTask, running: true, elevated: !!window.__adminTask, possible: true };
    case "adminApps": return { apps: window.__aaApps || [] };
    case "setAdminApps": window.__aaApps = args.apps; return { apps: args.apps };
    case "setStartup": window.__startup = args.on; if (!args.on) window.__adminTask = false; return { message: "ok" };
    case "setAdmin": window.__adminTask = args.on; return { message: "ok" };
    case "testCombo":
      if (/nope|ctrl\+ctrl/i.test(args.keys)) throw new Error("「" + args.keys + "」は送れません");
      return { ok: true };
    case "testKeys": {
      // Same answer shape as keys::parse + keys::steps.
      if (/nope/i.test(args.keys)) throw new Error("「Nope」というキーは分かりません");
      return { name: "Ctrl+W", steps: ["Ctrl を押す", "W を押す", "W を離す", "Ctrl を離す"] };
    }
    case "checkUpdate": (window.__updForce ||= []).push(!!args.force); return { current: "1.0.1", latest: "1.0.2", newer: true, at: 0 };
    case "openReleases": return true;
    default: throw new Error("unknown " + cmd);
  }
};
window.ipc = { postMessage(body) {
  const { id, cmd, args } = JSON.parse(body);
  window.__calls.push(cmd);
  setTimeout(() => { try { window.__reply(id, { ok: true, data: answer(cmd, args) }); } catch (e) { window.__reply(id, { ok: false, error: e.message }); } }, 20);
} };
`;

// Prefer the bundled Chromium; fall back to the Edge that ships with Windows (same engine as WebView2).
const browser = await chromium.launch().catch(() => chromium.launch({ channel: "msedge" }));
const page = await browser.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(e.message));
// Put the mock in front of the page's own script (as the WebView's IPC would be).
await page.setContent(html.replace("<script>", `<script>${mock}</script>\n<script>`));
let failures = 0;
const check = (cond, label) => { console.log((cond ? "ok   " : "FAIL ") + label); if (!cond) failures++; };

await page.waitForTimeout(300);
check((await page.textContent("#rProfile")) === "デスクトップ", "home shows the active profile");
check(!(await page.innerHTML("#devRows")).includes("<b>RAPID</b>"), "device names are escaped");
check((await page.textContent("#history")).includes("ゲーム"), "recent switches parsed from the log");

// Profiles: rename and save twice in a row.
await page.click('nav button[data-page="profiles"]');
await page.waitForTimeout(200);
await page.fill("#pName", "デスク");
// Double click: only one request may go out.
await page.evaluate(() => { window.__calls.length = 0; document.querySelector("#saveBtn").click(); document.querySelector("#saveBtn").click(); });
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("常駐が"));
check((await page.evaluate(() => window.__calls.filter((c) => c === "saveConfig").length)) === 1, "a double click sends one save");
check(await page.isDisabled("#saveBtn"), "after a clean save, Save is disabled");
check((await page.evaluate(() => JSON.stringify(window.__savedName()))) === '"デスク"', "the saved settings contain the edit");
check((await page.textContent('#plist button[aria-selected="true"] .t')) === "デスク", "the list shows the new name");
// Re-rendering (switching profiles) must not create unsaved changes by itself.
await page.click('#plist button[data-id="game"]');
await page.click('#plist button[data-id="desktop"]');
check(await page.isDisabled("#saveBtn"), "switching profiles does not mark the draft dirty");
await page.fill("#pName", "デスク2");
check(!(await page.isDisabled("#saveBtn")), "save is enabled again after an edit");
await page.click("#saveBtn");
await page.waitForTimeout(300);
check((await page.textContent("#saveMsg")).includes("保存しました"), "second save also succeeds");

// A failing save shows the error and can be retried.
await page.evaluate(() => (window.__saveFail = true));
await page.fill("#pName", "デスク3");
await page.click("#saveBtn");
await page.waitForTimeout(300);
check((await page.textContent("#saveMsg")).includes("ほかの場所で"), "a failed save shows the server error");
check(!(await page.isDisabled("#saveBtn")), "after a failure Save can be pressed again");
await page.evaluate(() => (window.__saveFail = false));
await page.click("#saveBtn");
await page.waitForTimeout(300);
check((await page.textContent("#saveMsg")).includes("保存しました"), "retry after a failure succeeds");

// G813 offers 3 slots and 5 G keys (from the device's limits).
check((await page.locator('select[data-slot="1B2C3D4E"] option').count()) === 4, "slot choices follow the device (3 + none)");
check((await page.locator('select[data-gform="1B2C3D4E|g"] option').count()) === 6, "G-key choices follow the device (5 + none)");
check((await page.textContent("#editor")).includes("保護中"), "protected device shown as protected in the editor");

// Keyboard lighting set by the PC: a fixed color, saved with the profile.
check((await page.$$eval('select[data-light="1B2C3D4E"] option', (os) => os.map((o) => o.value).join())) === ",fixed,breathing,cycle,wave,off", "only the lighting kinds the keyboard can show are offered");
await page.selectOption('select[data-light="1B2C3D4E"]', "fixed");
await page.fill('[data-lightcolor="1B2C3D4E"]', "#00ff80");
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
check(JSON.stringify(await page.evaluate(() => window.__savedDevices()["1B2C3D4E"].lighting)) === '{"type":"fixed","color":[0,255,128]}', "a keyboard color is saved with the profile");
await page.selectOption('select[data-light="1B2C3D4E"]', "");
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
check(!(await page.evaluate(() => JSON.stringify(window.__savedDevices()).includes("lighting"))), "choosing the keyboard's own effect removes the setting");
// Effects with a speed and a direction, and the brightness.
await page.selectOption('select[data-light="1B2C3D4E"]', "wave");
await page.fill('[data-lightspeed="1B2C3D4E"]', "2000");
await page.selectOption('select[data-lightdir="1B2C3D4E"]', "6");
await page.selectOption('select[data-bright="1B2C3D4E"]', "50");
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
const wv = await page.evaluate(() => window.__savedDevices()["1B2C3D4E"]);
check(JSON.stringify(wv.lighting) === '{"type":"wave","period_ms":2000,"direction":6}' && wv.brightness === 50, "a wave with speed, direction and a brightness is saved");
await page.selectOption('select[data-light="1B2C3D4E"]', "breathing");
check((await page.locator('[data-lightcolor="1B2C3D4E"]').count()) === 1 && (await page.inputValue('[data-lightspeed="1B2C3D4E"]')) === "2000" && (await page.textContent('[data-lightsec="1B2C3D4E"]')) === "2.0 秒", "switching effect keeps the chosen speed and shows it in seconds");
await page.selectOption('select[data-light="1B2C3D4E"]', "");
await page.selectOption('select[data-bright="1B2C3D4E"]', "");
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
check(!(await page.evaluate(() => JSON.stringify(window.__savedDevices()).includes("brightness"))), "removing the brightness removes the setting");
// Actuation and Rapid Trigger on an analog keyboard (tenths of a mm; Rapid Trigger 0 = off).
await page.selectOption('select[data-anmode="0A1B2C3D|actuation"]', "set");
await page.fill('[data-anval="0A1B2C3D|actuation"]', "18");
await page.selectOption('select[data-anmode="0A1B2C3D|rapid_trigger"]', "on");
check((await page.textContent('[data-anmm="0A1B2C3D|actuation"]')) === "1.8 mm" && (await page.inputValue('[data-anval="0A1B2C3D|rapid_trigger"]')) === "4", "the actuation slider shows mm and Rapid Trigger starts at 0.4 mm");
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
let an = await page.evaluate(() => window.__savedDevices()["0A1B2C3D"]);
check(an.actuation === 18 && an.rapid_trigger === 4, "actuation and Rapid Trigger are saved");
await page.selectOption('select[data-anmode="0A1B2C3D|rapid_trigger"]', "off");
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
an = await page.evaluate(() => window.__savedDevices()["0A1B2C3D"]);
check(an.rapid_trigger === 0 && (await page.locator('[data-anval="0A1B2C3D|rapid_trigger"]').count()) === 0, "Rapid Trigger off is saved as 0 without a slider");
await page.selectOption('select[data-anmode="0A1B2C3D|actuation"]', "");
await page.selectOption('select[data-anmode="0A1B2C3D|rapid_trigger"]', "");
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
check(!(await page.evaluate(() => "0A1B2C3D" in window.__savedDevices())), "keeping the keyboard's own values removes the setting");
// Per key: click W, pick A by pressing it, give both 0.5 mm; Rapid Trigger off for W only.
await page.click('[data-kid="0A1B2C3D|1d"]');
await page.click('[data-kpick="0A1B2C3D"]');
await page.waitForFunction(() => document.querySelector('[data-ksel="0A1B2C3D"]').textContent.includes("W・A"));
check((await page.locator(".kc.sel").count()) === 2, "a key is picked by clicking it and by pressing it");
await page.selectOption('select[data-kmode="0A1B2C3D|actuation_keys"]', "on");
await page.fill('[data-kval="0A1B2C3D|actuation_keys"]', "5");
await page.click('[data-kclear="0A1B2C3D"]');
await page.click('[data-kid="0A1B2C3D|1d"]');
await page.selectOption('select[data-kmode="0A1B2C3D|rapid_trigger_keys"]', "off");
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
an = await page.evaluate(() => window.__savedDevices()["0A1B2C3D"]);
check(an.actuation_keys["1d"] === 5 && an.actuation_keys["23"] === 5 && Object.keys(an.actuation_keys).length === 2 && JSON.stringify(an.rapid_trigger_keys) === '{"1d":0}', "per-key actuation and Rapid Trigger are saved by key number");
check((await page.textContent('[data-kid="0A1B2C3D|23"]')).includes("0.5") && (await page.locator(".kc.set").count()) === 2, "keys with their own values are marked and show them");
if (process.env.SHOT) await page.locator('.kbd-wrap').first().evaluate((e) => e.closest(".devblock").scrollIntoView()).then(() => page.screenshot({ path: process.env.SHOT }));
await page.selectOption('select[data-kmode="0A1B2C3D|actuation_keys"]', "");
await page.selectOption('select[data-kmode="0A1B2C3D|rapid_trigger_keys"]', "");
await page.click('[data-kclear="0A1B2C3D"]');
await page.click('[data-kid="0A1B2C3D|23"]');
await page.selectOption('select[data-kmode="0A1B2C3D|actuation_keys"]', "");
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
check(!(await page.evaluate(() => "0A1B2C3D" in window.__savedDevices())), "removing every per-key value removes the setting");
// Layouts: the Japanese layout from the keyboard's code, others by hand; unknown keys learn a press.
await page.waitForSelector('[data-kid="0A1B2C3D|64"]');
check((await page.textContent('select[data-klayout="0A1B2C3D"]')).includes("自動・日本語配列・0x0a"), "the layout is chosen from the keyboard's code");
await page.click('summary:has-text("絵にないキー番号")');
check((await page.locator('.chip[data-kid="0A1B2C3D|57"]').count()) === 1, "keys the drawing lacks are listed");
await page.selectOption('select[data-klayout="0A1B2C3D"]', "iso");
check((await page.locator('.kc.unk').count()) === 2 && (await page.locator('[data-kid="0A1B2C3D|64"]').count()) === 0, "the ISO drawing marks keys with unknown numbers");
await page.click('[data-kclear="0A1B2C3D"]').catch(() => {});
await page.click('[data-klearn="0A1B2C3D|iso|?iso-hash"]');
await page.waitForFunction(() => document.querySelectorAll(".kc.unk").length === 1);
check((await page.locator('.kc.sel[data-kid="0A1B2C3D|65"]').count()) === 1 && (await page.locator('.kc.sel').count()) === 1, "pressing an unknown key teaches its number and selects it");
await page.selectOption('select[data-klayout="0A1B2C3D"]', "");
await page.click('[data-kclear="0A1B2C3D"]');
// A copy of an onboard slot kept on the PC (to share a slot between profiles).
await page.click('#plist button:has-text("デスク")').catch(() => {});
await page.waitForSelector('[data-store="2C3D4E5F"]');
await page.click('[data-store="2C3D4E5F"]');
await page.waitForSelector('[data-unstore="2C3D4E5F"]');
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
check((await page.evaluate(() => window.__savedDevices()["2C3D4E5F"].stored)) === "AB12", "a slot copied to the PC is saved with the profile");
await page.click('[data-unstore="2C3D4E5F"]');
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
check(!(await page.evaluate(() => "stored" in window.__savedDevices()["2C3D4E5F"])), "the copy can be removed again");
// Mis-press guard: give G1 a key action with a long-press guard and save it.
// G keys are added like key assignments: pick the G key by pressing it, enter the combination by pressing it.
await page.click('button[data-gpick="1B2C3D4E"]');
await page.waitForFunction(() => document.querySelector('select[data-gform="1B2C3D4E|g"]').value === "G3");
check(true, "a G key is picked by pressing it");
await page.selectOption('select[data-gform="1B2C3D4E|g"]', "G1");
await page.selectOption('select[data-gform="1B2C3D4E|kind"]', "combo");
await page.click('button[data-gcombo="1B2C3D4E"]');
await page.keyboard.press("Control+KeyW");
await page.waitForFunction(() => document.querySelector("#gCombo-1B2C3D4E").value === "Ctrl+W");
await page.waitForTimeout(200);
await page.click('button[data-gadd="1B2C3D4E"]');
await page.waitForSelector('button[data-gdel="1B2C3D4E|G1"]');
check((await page.textContent("#editor")).includes("G1 → Ctrl + W を 1 回送る"), "a G-key assignment is listed like a key assignment");
await page.selectOption('select[data-guard="1B2C3D4E|G1"]', "hold");
if (process.env.GSHOT) await page.locator('button[data-gadd="1B2C3D4E"]').evaluate((e) => e.closest(".field").scrollIntoView()).then(() => page.screenshot({ path: process.env.GSHOT }));
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
const savedG = await page.evaluate(() => JSON.stringify(window.__savedDevices()));
check(savedG.includes('"guards":{"G1":{"type":"hold","ms":600}}') && savedG.includes('"keys":"Ctrl+W"'), "a G-key action is saved with its long-press guard");
// Key assignment starts empty; keys are chosen by pressing them.
check((await page.inputValue("#rmFrom")) === "" && (await page.inputValue("#rmTo")) === "", "the key picker starts empty");
await page.click("#rmAdd");
check((await page.textContent("#rmMsg")).includes("選んでください"), "adding without keys asks for them");
// A keyboard that can take swaps but is not checked yet: check its key numbers by pressing keys.
await page.click('[data-kmcheck="0A1B2C3D"]');
await page.waitForFunction(() => document.querySelector('[data-kmcheckmsg="0A1B2C3D"]').textContent.includes("1/2"));
await page.keyboard.press("KeyA");
await page.waitForFunction(() => document.querySelector('[data-kmcheckmsg="0A1B2C3D"]').textContent.includes("番号が合いませんでした"));
check(true, "a key arriving unchanged fails the check");
await page.click('[data-kmcheck="0A1B2C3D"]');
await page.waitForFunction(() => document.querySelector('[data-kmcheckmsg="0A1B2C3D"]').textContent.includes("1/2"));
await page.keyboard.press("Numpad1");
await page.waitForFunction(() => document.querySelector('[data-kmcheckmsg="0A1B2C3D"]').textContent.includes("左 Shift"));
await page.keyboard.press("Numpad2");
// Then the keys the keyboard's list does not tell are learned: press one, skip one.
await page.waitForFunction(() => document.querySelector('[data-kmcheckmsg="0A1B2C3D"]').textContent.includes("テンキーの 7"));
await page.keyboard.press("KeyA");
await page.waitForFunction(() => document.querySelector('[data-kmcheckmsg="0A1B2C3D"]').textContent.includes("テンキーの 8"));
await page.click('button:has-text("このキーはない")');
await page.waitForFunction(() => document.querySelector('[data-kmcheckmsg="0A1B2C3D"]').textContent.includes("1 キーを覚えました"));
check(JSON.stringify(await page.evaluate(() => window.__kmPhases)) === '["start","stop","start","ok","learn","learned"]' && (await page.evaluate(() => draft.verified_keyboards.join())) === "C363", "a passed check records the model and the keyboard is put back each time");
check(JSON.stringify(await page.evaluate(() => window.__learned)) === '{"Numpad7":96}' && (await page.evaluate(() => draft.keyboard_keys.C363.Numpad7)) === "60", "a learned key number is recorded for the model");
await page.click('[data-pick="rmFrom"]');
await page.keyboard.press("ShiftLeft");
check((await page.inputValue("#rmFrom")) === "LShift", "pressing a key chooses it");
await page.click('[data-pick="rmTo"]');
await page.keyboard.press("AltLeft");
check((await page.inputValue("#rmTo")) === "LAlt", "pressing Alt chooses it");
// Windows gives the page only the key-up of PrintScreen.
await page.click('[data-pick="rmFrom"]');
await page.keyboard.up("PrintScreen");
check((await page.inputValue("#rmFrom")) === "PrintScreen", "PrintScreen (key-up only) can be chosen");
await page.waitForTimeout(200); // the picker ends just after a key
// On a Japanese keyboard the key at "[" is reported as \` and printed @.
await page.click('[data-pick="rmFrom"]');
await page.keyboard.press("BracketLeft");
check((await page.inputValue("#rmFrom")) === "\`" && (await page.$eval("#rmFrom", (s) => s.selectedOptions[0].textContent)) === "@", "a key is chosen as the keyboard layout reports it");
await page.waitForTimeout(200);
await page.click('[data-pick="rmFrom"]');
await page.keyboard.press("ShiftLeft");
await page.check("#rmSwap");
await page.click("#rmAdd");
check((await page.textContent("#editor")).includes("左 Shift ⇄ 左 Alt"), "a swap is shown as one pair");
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
check(JSON.stringify(await page.evaluate(() => window.__savedRemap())) === '{"LShift":"LAlt","LAlt":"LShift"}', "a swap is saved both ways");
await page.click('[data-rmkey="LShift|LAlt"]');
check((await page.textContent("#editor")).includes("ありません"), "removing a pair removes both directions");
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
// A key can send a combination, held while the key is.
await page.selectOption("#rmFrom", "W");
await page.selectOption("#rmKind", "combo");
await page.click('[data-combo="rmCombo"]');
await page.keyboard.press("Control+KeyC");
check((await page.inputValue("#rmCombo")) === "Ctrl+C", "pressing a combination fills it in");
await page.click("#rmAdd");
await page.waitForFunction(() => document.querySelector("#editor").textContent.includes("Ctrl + C"));
check((await page.inputValue("#rmFrom")) === "", "the form empties after adding");
// A key can be turned off for the profile.
await page.selectOption("#rmKind", "off");
await page.selectOption("#rmFrom", "A");
await page.click("#rmAdd");
check((await page.textContent("#editor")).includes("A → 無効"), "a key can be turned off");
check((await page.evaluate(() => draft.profiles[0].remap.A)) === "Disabled", "a turned-off key is saved as Disabled");
await page.click('[data-rmkey="A|"]');
// A key can play a macro: record it right there.
await page.selectOption("#rmKind", "macro");
await page.selectOption("#rmFrom", "F13");
await page.click('[data-mrec="rm|F13"]');
await page.keyboard.press("KeyA");
await page.click('[data-mrec="rm|F13"]');
check((await page.textContent("#editor")).includes("F13 → マクロ：1 回押す"), "a recorded macro is listed under the key");
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
const savedKeys = await page.evaluate(() => window.__savedCfg().profiles[0]);
check(savedKeys.remap && savedKeys.remap.W === "Ctrl+C", "a combination is saved as the key's swap");
check(savedKeys.key_actions && savedKeys.key_actions.F13.type === "macro" && savedKeys.key_actions.F13.steps.length === 2, "a macro is saved as the key's action");
await page.click('[data-rmshow="F13"]');
await page.waitForFunction(() => !document.querySelector('[data-rmout="F13"]').hidden, null, { timeout: 2000 }).catch(() => {});
const rmOut = await page.textContent('[data-rmout="F13"]');
check(/A を押す → (\d+ ms 待って )?A を離す/.test(rmOut), "the macro's events can be checked without sending" + (rmOut.includes("A を押す") ? "" : ": " + rmOut));
// The macro editor: how a press plays it, pauses, and steps added by hand.
await page.click('[data-medit="rm|F13"]');
await page.selectOption("[data-mmode]", "while_held");
await page.selectOption("#mAddKind", "tap");
await page.selectOption("#mAddKey", "C");
await page.fill("#mAddMs", "300");
await page.click("[data-madd]");
await page.selectOption("#mAddKind", "wait");
await page.fill("#mAddMs", "150");
await page.click("[data-madd]");
let edMac = await page.evaluate(() => draft.profiles[0].key_actions.F13);
check(edMac.mode === "while_held", "a macro can repeat while its key is held");
check(JSON.stringify(edMac.steps.slice(2)) === '[{"key":"C"},{"key":"C","up":true,"wait":300},{"key":"Wait","wait":150}]', "a tap holds the key for the given time and a pause can end the macro");
await page.fill('[data-mwait="1"]', "80");
await page.dispatchEvent('[data-mwait="1"]', "change");
await page.click('[data-mmv="3|-1"]');
edMac = await page.evaluate(() => draft.profiles[0].key_actions.F13);
check(edMac.steps[1].wait === 80 && edMac.steps[2].key === "C" && edMac.steps[2].up === true, "pauses can be changed and steps moved");
await page.click('[data-mdel="4"]');
check((await page.evaluate(() => draft.profiles[0].key_actions.F13.steps.length)) === 4, "a step can be removed");
await page.click('[data-medit="rm|F13"]');
// Recording a new macro on a key that had a swap replaces the swap.
await page.selectOption("#rmFrom", "W");
await page.click('[data-mrec="rm|W"]');
await page.keyboard.press("KeyC");
await page.click('[data-mrec="rm|W"]');
const replaced = await page.evaluate(() => draft.profiles[0]);
check(!(replaced.remap && replaced.remap.W) && replaced.key_actions.W.type === "macro", "one key does one thing");
check((await page.locator('[data-rmkey="W|"]').count()) === 0, "the replaced swap is gone from the list");
await page.click('[data-rmact="W"]');
// Per-key colors: pick keys on the drawing and give them a color over the base.
await page.selectOption('select[data-light="0A1B2C3D"]', "keys");
await page.click('[data-lz="0A1B2C3D|23"]'); // W
await page.click('[data-lz="0A1B2C3D|1"]'); // A
await page.fill('[data-lzcolor="0A1B2C3D"]', "#ff0000");
await page.click('[data-lzset="0A1B2C3D"]');
const lk = await page.evaluate(() => draft.profiles[0].devices["0A1B2C3D"].lighting);
check(lk.type === "keys" && JSON.stringify(lk.keys) === '{"1":[255,0,0],"23":[255,0,0]}', "chosen keys get their color by lighting number");
check((await page.getAttribute('[data-lz="0A1B2C3D|23"]', "style")).includes("rgb(255, 0, 0)"), "the drawing shows the key's color");
await page.click('[data-lz="0A1B2C3D|1"]'); // keep W selected only
await page.click('[data-lzbase="0A1B2C3D"]');
check(JSON.stringify(await page.evaluate(() => draft.profiles[0].devices["0A1B2C3D"].lighting.keys)) === '{"1":[255,0,0]}', "a key can go back to the base color");
await page.click('[data-lzclear="0A1B2C3D"]');
await page.selectOption('select[data-light="0A1B2C3D"]', "");
// The profile in use is shown live while the page is open.
await page.evaluate(() => { status.profile_id = "game"; status.profile_name = "ゲーム"; status.generation = 4; });
await page.waitForFunction(() => document.querySelector("#nowProfile").textContent.includes("ゲーム"), null, { timeout: 4000 });
check((await page.textContent('#plist button[data-id="game"] .s')) === "使用中", "the list marks the profile that just became active");
await page.evaluate(() => { status.profile_id = "desktop"; status.profile_name = "デスクトップ"; status.generation = 5; });
// Dry run shows the key sequence without sending anything.
await page.click('button[data-gtest="1B2C3D4E|G1"]');
await page.waitForSelector(".gk .testout");
check((await page.textContent(".gk .testout")).includes("長押ししたとき：") && (await page.textContent(".gk .testout")).includes("Ctrl を押す → W を押す → W を離す → Ctrl を離す"), "test mode shows the key sequence");
// Comparing with another profile lists only the differences.
await page.selectOption("#diffWith", "game");
check((await page.textContent("#diffOut")).includes("G813 の G1") || (await page.textContent("#diffOut")).includes("1B2C3D4E の G1"), "compare lists the G-key difference");
// Removing the action also removes its guard.
await page.click('button[data-gdel="1B2C3D4E|G1"]');
await page.click("#saveBtn");
const cleared = await page
  .waitForFunction(() => !JSON.stringify(window.__savedDevices()).includes("guards"), null, { timeout: 3000 })
  .then(() => true, () => false);
check(cleared, "removing the action removes its guard");

// Macro: record Shift+A with its timing, then save.
await page.selectOption('select[data-gform="1B2C3D4E|g"]', "G2");
await page.selectOption('select[data-gform="1B2C3D4E|kind"]', "macro");
await page.click('button[data-mrec="1B2C3D4E|G2"]');
await page.keyboard.down("Shift");
await page.keyboard.down("KeyA");
await page.keyboard.up("KeyA");
await page.keyboard.up("Shift");
await page.click('button[data-mrec="1B2C3D4E|G2"]');
check((await page.textContent('[data-msum="1B2C3D4E|G2"]')).includes("2 回押す"), "a recorded macro is summarised");
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));
const mac = await page.evaluate(() => window.__savedDevices()["1B2C3D4E"].gkeys.G2);
check(mac && mac.type === "macro" && mac.steps.map((x) => x.key + (x.up ? "^" : "v")).join(" ") === "LShiftv Av A^ LShift^", "a macro is saved as presses and releases in order");
await page.click('button[data-gtest="1B2C3D4E|G2"]');
check((await page.locator(".gk").nth(0).textContent()).includes("左 Shift を押す"), "test mode lists the macro steps");
// Recording ends when the editor goes away: keys typed elsewhere are not swallowed.
await page.click('button[data-mrec="1B2C3D4E|G2"]');
await page.click('nav button[data-page="home"]');
await page.click('nav button[data-page="profiles"]');
await page.keyboard.press("KeyZ");
check(!(await page.evaluate(() => JSON.stringify(draft.profiles[0].devices["1B2C3D4E"].gkeys.G2.steps).includes('"Z"'))), "leaving the editor ends the recording");
await page.click('button[data-gdel="1B2C3D4E|G2"]');
await page.click("#saveBtn");
await page.waitForFunction(() => document.querySelector("#saveMsg").textContent.includes("保存しました"));

// Settings for all profiles: an app that never switches, and the on-screen note off.
await page.click('#plist button[data-global]');
await page.fill("#kName", "Discord.exe");
await page.click("#kAddName");
await page.uncheck("#osdOn");
await page.click("#saveBtn");
const globalSaved = await page
  .waitForFunction(() => { const c = window.__savedCfg(); return c.osd === false && (c.keep_apps || []).some((a) => a.exe_name === "Discord.exe"); }, null, { timeout: 3000 })
  .then(() => true, () => false);
check(globalSaved, "never-switch app and OSD setting are saved");
// Running as administrator is switched right away (not with Save) and shows its state.
await page.waitForFunction(() => !document.querySelector("#adminOn").disabled);
check((await page.textContent("#adminMsg")).includes("ふつうの権限"), "the administrator state is shown");
await page.check("#adminOn");
await page.waitForFunction(() => document.querySelector("#adminMsg").textContent.includes("管理者として動いています"));
check(await page.evaluate(() => window.__adminTask === true), "turning it on asks the resident to restart as administrator");
// Apps run as administrator that may get macros: added by path, listed, removed.
await page.waitForFunction(() => !document.querySelector("#aaPath").disabled);
await page.fill("#aaPath", "C:\Games\Game.exe");
await page.click("#aaAddPath");
await page.waitForFunction(() => document.querySelector("#aaList").textContent.includes("Game.exe"));
check(JSON.stringify(await page.evaluate(() => window.__aaApps)) === JSON.stringify(["C:\Games\Game.exe"]), "an app run as administrator can be allowed macros");
await page.click('[data-aarm="0"]');
await page.waitForFunction(() => document.querySelector("#aaList").textContent.includes("まだありません"));
check((await page.evaluate(() => window.__aaApps.length)) === 0, "an allowed app can be removed");
// Starting at sign-in: shown as on (as administrator), and turning it off ends both.
check((await page.isChecked("#startupOn")) && (await page.textContent("#startupMsg")).includes("管理者として起動"), "starting at sign-in is shown with how it starts");
await page.uncheck("#startupOn");
await page.waitForFunction(() => document.querySelector("#startupMsg").textContent.includes("オフ"));
check((await page.evaluate(() => window.__startup === false && window.__adminTask === false)) && !(await page.isChecked("#adminOn")), "turning start at sign-in off also ends administrator mode");

// Diagnostics: the switch trace lists recent decisions and device steps.
await page.click('nav button[data-page="diag"]');
await page.click("#anRead");
await page.waitForFunction(() => document.querySelector("#anOut").textContent.includes("作動点"));
check((await page.textContent("#anOut")).includes("1.3 mm：2 キー") && (await page.textContent("#anOut")).includes("ストローク 2.5 mm"), "stored actuation points are summarised");
await page.click("#traceBtn");
await page.waitForFunction(() => document.querySelector("#trace").textContent.includes("判定"));
check((await page.textContent("#trace")).includes("機器"), "trace shows the decision and the device step");

// Devices: first editable device opens; an unknown binding is kept, not shown as left click.
await page.click('nav button[data-page="devices"]');
await page.waitForTimeout(400);
check((await page.textContent("#devDetail")).includes("ユニット 2C3D4E5F"), "first editable device opened automatically");
// A keyboard without onboard profiles points to the profiles and reads its actuation points.
await page.click('#devRail button[data-key="0A1B2C3D"]');
await page.waitForTimeout(100);
const pcDev = await page.textContent("#devDetail");
check(pcDev.includes("キーの割り当て") && pcDev.includes("ライト") && !pcDev.includes("設定できる項目はありません"), "a keyboard without onboard profiles lists what the profiles set");
await page.click("#pcAnRead");
await page.waitForTimeout(100);
check((await page.textContent("#pcAnOut")).includes("1.3 mm：2 キー"), "actuation points are read on the device page");
// An older keyboard: F keys switched on the device page, keys turned off listed.
await page.click('#devRail button[data-key="4E5F6071"]');
await page.waitForFunction(() => document.querySelector("#fnKeys") && !document.querySelector("#fnKeys").disabled);
check((await page.textContent("#devDetail")).includes("キーの無効化") && (await page.inputValue("#fnKeys")) === "0", "an older keyboard shows its F keys and keys turned off");
await page.selectOption("#fnKeys", "1");
await page.waitForFunction(() => !document.querySelector("#fnKeys").disabled);
check((await page.evaluate(() => window.__fnMedia)) === true && (await page.inputValue("#fnKeys")) === "1", "the F keys can be switched to media functions");
await page.click('#devRail button[data-key="0A1B2C3D"]');
await page.waitForTimeout(100);
await page.click("#toProfiles");
check(!(await page.isHidden("#profiles")), "the button opens the profiles");
await page.click('nav button[data-page="devices"]');
await page.click('#devRail button[data-key="2C3D4E5F"]');
await page.waitForTimeout(400);
const sel1 = await page.inputValue('select[data-bsel="1"]');
check(sel1 === "", "a button combination is kept as is (not replaced by left click)");

// Lighting: the HERO's logo light, switched to a fixed color, sent as one block.
check((await page.textContent("#devDetail")).includes("ロゴ"), "a HERO's lights are named");
check(await page.locator('[data-lperiod="0"]').isVisible(), "breathing shows its period");
await page.selectOption('select[data-lkind="0"]', "fixed");
check(!(await page.locator('[data-lperiod="0"]').isVisible()), "a fixed color hides the period");
await page.fill('[data-lcolor="0"]', "#ff8000");
await page.click('[data-lwrite="0"]'); await page.click('[data-lwrite="0"]');
await page.waitForFunction(() => window.__led);
check(JSON.stringify(await page.evaluate(() => window.__led.led)) === '{"type":"fixed","color":[255,128,0]}' && (await page.evaluate(() => window.__led.block)) === 0, "a light is written as its block and effect");
check((await page.inputValue('select[data-lkind="1"]')) === "", "an effect the tool cannot edit is kept as is");
// DPI written to a slot a profile keeps on the PC: the copy follows, and the settings can still be saved.
await page.click("#dpiWrite"); await page.click("#dpiWrite");
await page.waitForFunction(() => document.querySelector("#devMsg").textContent.includes("PC に保存した"));
check(await page.evaluate(() => S.config.profiles[0].devices["2C3D4E5F"].stored === "CD34" && draft.profiles[0].devices["2C3D4E5F"].stored === "CD34"), "the page's settings follow the copy written with the DPI");

// Press-to-find: a left click on the pad highlights the button bound to left click.
await page.click("#findBtn");
await page.waitForSelector("#findPad");
await page.dispatchEvent("#findPad", "mousedown", { button: 0 });
check((await page.locator("tr.found").count()) === 1 && (await page.getAttribute("tr.found", "data-row")) === "0", "pressing left click finds button 0");
check((await page.getAttribute(".spot.found", "data-spot")) === "0", "the mouse figure lights button 0 too");
await page.hover('[data-spot="1"]');
check(await page.locator('tr[data-row="1"].hot').count() === 1, "pointing at a button in the figure marks its row");
// Another model: names and the figure come from what the buttons did out of the box.
await page.evaluate(() => {
  window.__obName = "G403 Gaming Mouse";
  window.__obFactory = [{ type: "special", code: 3 }, { type: "mouse", buttons: 8 }];
  openDevice(devState.key);
});
await page.waitForSelector('.mfig [aria-label="ボタンのおおよその位置"]');
await page.evaluate(() => { window.__obName = "G502 X LIGHTSPEED"; openDevice(devState.key); });
await page.waitForSelector('.mfig [aria-label="G502 X LIGHTSPEED のボタンの位置"]');
check((await page.locator(".mfig .spot").count()) === 2, "a G502 X is drawn on the G502 shape by button role");
await page.evaluate(() => { window.__obName = "G403 Gaming Mouse"; openDevice(devState.key); });
await page.waitForSelector('.mfig [aria-label="ボタンのおおよその位置"]');
check((await page.textContent('tr[data-row="0"]')).includes("DPI 上げ") && (await page.textContent('tr[data-row="1"]')).includes("戻る"), "other models name buttons by their factory role");
check(await page.locator('svg [data-spot="0"]').count() === 1 && await page.locator('svg [data-spot="1"]').count() === 1, "the generic figure places both buttons");
await page.evaluate(() => { window.__obFactory = [{ type: "mouse", buttons: 8 }, { type: "mouse", buttons: 8 }]; openDevice(devState.key); });
await page.waitForSelector(".mfig .others");
check(await page.locator('.others [data-spot="1"]').count() === 1, "a second button with the same role is listed beside the figure");
await page.evaluate(() => { delete window.__obName; delete window.__obFactory; openDevice(devState.key); });
await page.waitForSelector('.mfig [aria-label="G502 HERO のボタンの位置"]');
await page.click("#findBtn");
await page.waitForSelector("#findPad");
await page.dispatchEvent("#findPad", "mousedown", { button: 4 });
check((await page.textContent("#devMsg")).includes("ありません"), "a press no button produces says so");
await page.click("#findStop");
check((await page.locator("#findPad").count()) === 0, "find mode can be stopped");
// A key combination for a button is entered by pressing it (by key place, as the mouse stores it).
await page.selectOption('select[data-bsel="0"]', "keys");
await page.click('[data-bpress="0"]');
await page.keyboard.press("Control+BracketLeft");
await page.waitForFunction(() => document.querySelector('[data-bkeys="0"]').value !== "");
check((await page.inputValue('[data-bkeys="0"]')) === "Ctrl+[", "a button's key combination is entered by pressing it");
await page.waitForTimeout(200);
// A macro the mouse plays itself: recorded on the device page, then saved to the mouse.
await page.selectOption('select[data-bsel="0"]', "obmacro");
check(await page.locator('[data-bmrec="0"]').isVisible(), "choosing a mouse macro offers recording");
await page.click('[data-bmrec="0"]');
await page.keyboard.press("KeyQ");
await page.click('[data-bmrec="0"]');
await page.waitForFunction(() => document.querySelector('[data-msum="ob|0"]').textContent.includes("未保存"));
check((await page.inputValue('select[data-bsel="0"]')) === "obmacro", "a new recording keeps the mouse macro chosen");
// Its timing is edited like other macros before it is saved.
await page.click('[data-bmedit="0"]');
await page.waitForSelector('.medit [data-mwait="1"]');
await page.fill('.medit [data-mwait="1"]', "120");
await page.dispatchEvent('.medit [data-mwait="1"]', "change");
await page.waitForFunction(() => document.querySelector('[data-msum="ob|0"]').textContent.includes("120"));
check(!(await page.locator('.medit [data-mmode]').count()), "a mouse macro has no play modes (it plays once)");
// Hold times and gaps are set apart: the hold changes the wait before the release only.
await page.fill("#mHoldMs", "80");
await page.click('[data-mall="hold"]');
await page.waitForFunction(() => document.querySelector('[data-msum="ob|0"]').textContent.includes("80"));
await page.fill("#mGapMs", "300");
await page.click('[data-mall="gap"]');
await page.waitForTimeout(100);
check(!(await page.textContent('[data-msum="ob|0"]')).includes("300"), "the gap is not put before the first step");
await page.click('[data-bwrite="0"]'); await page.click('[data-bwrite="0"]');
await page.waitForFunction(() => window.__obMacro);
check((await page.evaluate(() => window.__obMacro.steps.map((x) => x.key + (x.up ? "^" : "v")).join(" "))) === "Qv Q^" && (await page.evaluate(() => window.__obMacro.steps[1].wait)) === 80 && (await page.evaluate(() => window.__obMacro.button)) === 0, "a recorded and edited mouse macro is saved to the mouse");
// Media keys are offered for buttons and saved as the button's media key.
await page.selectOption('select[data-bsel="0"]', "media:volume-up");
await page.click('[data-bwrite="0"]'); await page.click('[data-bwrite="0"]');
await page.waitForFunction(() => window.__btn);
check((await page.evaluate(() => window.__btn.value)) === "volume-up" && (await page.evaluate(() => window.__btn.kind)) === "spec", "a button can be saved as a media key");
await page.evaluate(() => { delete window.__btn; });
// A button handed to the PC gets a free F13..F24, then the key assignments open with it.
await page.selectOption('select[data-bsel="0"]', "pc");
check(await page.locator('[data-bpchint="0"]').isVisible(), "choosing macro / PC action says what saving will do");
await page.click('[data-bwrite="0"]'); await page.click('[data-bwrite="0"]');
await page.waitForFunction(() => window.__btn);
check((await page.evaluate(() => window.__btn.value)) === "F13" && (await page.evaluate(() => window.__btn.kind)) === "keys", "a button for macros is saved as F13");

// Migration: preview from a backup, then apply exactly the previewed request.
await page.waitForFunction(() => document.querySelectorAll("#mgSrc option").length > 1);
await page.selectOption("#mgSrc", "bak:2C3D4E5F-1.json");
await page.click("#mgPreview");
await page.waitForFunction(() => document.querySelector("#mgOut").textContent.includes("変わる割り当て"));
check((await page.textContent("#mgOut")).includes("変わる割り当て 1 個と DPI") && (await page.textContent("#mgOut")).includes("400 / 1600"), "migration preview lists changed buttons and DPI");
await page.click("#mgApply");
await page.click("#mgApply");
await page.waitForFunction(() => window.__migrateApplied === true);
check(true, "migration applies after confirmation");

// Key tester: counts presses, flags a quick second press as chatter, and stops on leaving.
await page.click('nav button[data-page="diag"]');
await page.click("#ktStart");
// Synthetic events in one task: the second press follows the release within microseconds.
await page.evaluate(() => {
  for (const t of ["keydown", "keyup", "keydown", "keyup"]) document.dispatchEvent(new KeyboardEvent(t, { code: "KeyA", key: "a", bubbles: true }));
});
// A press 60 ms after release is normal typing.
await page.evaluate(async () => {
  document.dispatchEvent(new KeyboardEvent("keydown", { code: "KeyB", bubbles: true }));
  document.dispatchEvent(new KeyboardEvent("keyup", { code: "KeyB", bubbles: true }));
  await new Promise((r) => setTimeout(r, 60));
  document.dispatchEvent(new KeyboardEvent("keydown", { code: "KeyB", bubbles: true }));
  document.dispatchEvent(new KeyboardEvent("keyup", { code: "KeyB", bubbles: true }));
});
check((await page.locator('.kbd .k.bad[data-code="KeyB"]').count()) === 0, "a press 60 ms after release is not chatter");
check((await page.textContent("#ktStats")).includes("4押下"), "key tester counts presses");
check((await page.locator('.kbd .k.bad[data-code="KeyA"]').count()) === 1, "a press right after release is flagged as chatter");
await page.click('nav button[data-page="home"]');
await page.click('nav button[data-page="diag"]');
check((await page.textContent("#ktStart")) === "始める", "leaving the page stops the key tester");

// Opened with --add-app (tray menu "create a profile for this app"): a draft profile.
const page2 = await browser.newPage();
page2.on("pageerror", (e) => errors.push(e.message));
await page2.setContent(
  html.replace("<script>", `<script>window.__startPage = "profiles"; window.__addApp = "D:\\\\Games\\\\Space Game\\\\space.exe";${mock}</script>\n<script>`)
);
await page2.waitForFunction(() => document.querySelector("#pName") && document.querySelector("#pName").value === "space");
check((await page2.textContent("#editor")).includes("D:\\Games\\Space Game\\space.exe"), "--add-app opens a draft profile with the app");
check(!(await page2.isDisabled("#saveBtn")), "the draft is ready to save");

// Opened from the tray's "check for updates": the diagnostics page, checking right away.
const page3 = await browser.newPage();
page3.on("pageerror", (e) => errors.push(e.message));
await page3.setContent(html.replace("<script>", `<script>window.__startPage = "update";${mock}</script>
<script>`));
await page3.waitForFunction(() => !document.querySelector("#diag").hidden && /1\.0\.2/.test(document.querySelector("#updState").textContent));
check(JSON.stringify(await page3.evaluate(() => window.__updForce)) === "[true]", "--page update opens the diagnostics and runs one forced check");

check((await page.textContent("#updateNote")).includes("v1.0.2"), "a newer release is announced at the top");
await page.click("#updOpen");
check(await page.evaluate(() => window.__calls.includes("openReleases")), "the button opens the releases page");
check(errors.length === 0, "no script errors" + (errors.length ? ": " + errors.join(" | ") : ""));
await browser.close();
console.log(failures ? `${failures} failed` : "all passed");
process.exit(failures ? 1 : 0);
