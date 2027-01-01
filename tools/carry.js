// 前の版のデータの引き継ぎと、画面の操作を確かめる。**Python を使わない**(Python の無い Windows でも流せる)
//
//     node tools/carry.js seed  --exe <前の版の exe> --sample <見本データ> --data <フォルダ>
//     node tools/carry.js check --exe <この版の exe> --data <フォルダ> [--store] [--desktop]
//
// seed : 見本の台帳を置いた「共有」と、ふだんの PC と同じ形の手元(LOCALAPPDATA)を作り、前の版の画面を人と同じに操作する。
//        そのあとに読める答えを <データ>/期待.json に控える
// check: そのデータでこの版を起こし、同じ答えが読めるかを全部比べる → 画面の操作をもう一巡 → 記録が足されて前の記録も残るか
//        --store: 前の版を Microsoft Store の Python で使っていた PC の形(手元のデータが Packages の下にある)にしてから起こす
//        --desktop: 画面の操作のあとに、窓の版(デスクトップ版)も起こして止める
"use strict";
const fs = require("fs");
const http = require("http");
const path = require("path");
const { spawn, spawnSync } = require("child_process");

const WINDOWS = process.platform === "win32";
const APPS = ["CoilPackingTools", "PackingDetails", "PackingPenaLabel", "CoilMaterialTool"];
const arg = name => { const i = process.argv.indexOf("--" + name); return i < 0 ? "" : process.argv[i + 1]; };
const has = name => process.argv.includes("--" + name);
const wait = ms => new Promise(ok => setTimeout(ok, ms));
let wrong = 0;
function check(label, ok, detail) {
  if (!ok) wrong++;
  const more = detail === undefined || detail === "" ? "" : "  " + (typeof detail === "string" ? detail : JSON.stringify(detail)).slice(0, 1200);
  console.log(`  ${ok ? "OK" : "NG"}  ${label}${ok ? "" : more}`);
}

/** フォルダごと写す。fs.cpSync は、Windows で日本語の道を別の名前にしてしまう版の Node がある */
function copyTree(from, to) {
  fs.mkdirSync(to, { recursive: true });
  for (const one of fs.readdirSync(from, { withFileTypes: true })) {
    const [a, b] = [path.join(from, one.name), path.join(to, one.name)];
    one.isDirectory() ? copyTree(a, b) : fs.copyFileSync(a, b);
  }
}

/** アプリのフォルダ(exe と同じ決まり: exe の場所から上へ、config/app.json のある所) */
function appRoot() {
  if (process.env.COIL_PACKING_TOOLS_ROOT) return path.resolve(process.env.COIL_PACKING_TOOLS_ROOT);
  for (let at = path.dirname(path.resolve(arg("exe"))); ; at = path.dirname(at)) {
    if (fs.existsSync(path.join(at, "config", "app.json")) || at === path.dirname(at)) return at;
  }
}

/** 共有のファイルの更新時刻をそろえる(荷物にして運ぶと変わり、取り込み直しになって、取り込んだ時刻が違って見える) */
function setTimes(dir) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const at = path.join(dir, e.name);
    if (e.isDirectory()) setTimes(at); else if (!/梱包明細/.test(e.name)) fs.utimesSync(at, 1780000000, 1780000000);
  }
}

// ------------------------------------------------------------------ 起こす・止める
function envFor(data) {
  const env = {};
  for (const [k, v] of Object.entries(process.env)) if (!/^(COIL_|PACKING_|PPL_|PACKAGING_)/.test(k)) env[k] = v;
  const pc = path.join(data, "手元");
  env.LOCALAPPDATA = pc;
  env.COIL_PACKING_TOOLS_QUIET = "1";
  if (!WINDOWS) Object.assign(env, { XDG_DATA_HOME: pc, XDG_STATE_HOME: pc, COIL_PACKING_TOOLS_ROOT: process.env.COIL_PACKING_TOOLS_ROOT || "" });
  if (env.COIL_PACKING_TOOLS_ROOT === "") delete env.COIL_PACKING_TOOLS_ROOT;
  return env;
}
const started = [];
process.on("exit", () => started.forEach(p => { try { p.kill("SIGKILL"); } catch (e) { /* もう居ない */ } }));     // 途中で落ちても残さない
async function start(exe, env) {
  const proc = spawn(exe, ["--browser", "--launcher-protocol", "1"], { env, cwd: path.dirname(exe), stdio: ["ignore", "pipe", "ignore"] });
  started.push(proc);
  const said = [];
  let rest = "";
  proc.stdout.on("data", b => {
    const lines = (rest + b.toString("utf8")).split(/\r?\n/);
    rest = lines.pop();
    lines.filter(Boolean).forEach(l => said.push(JSON.parse(l)));
  });
  let code = null;
  proc.on("exit", c => { code = c; });
  for (let i = 0; i < 1800; i++) {
    const ready = said.find(e => e.event === "ready");
    if (ready) return { proc, base: ready.url.replace(/\/$/, ""), done: () => code };
    if (said.find(e => e.event === "error") || code !== null) break;
    await wait(100);
  }
  throw new Error("起動できません: " + JSON.stringify(said) + " 終了コード " + code);
}
function call(exe, env, ...args) {
  const got = spawnSync(exe, args, { env, cwd: path.dirname(exe), encoding: "utf8", timeout: 120000 });
  return { code: got.status, text: (got.stdout || "").trim() };
}
function ask(base, token, method, where, body) {
  const head = { "X-Tool-Token": token, "X-Tool-Screen": "carry", "X-App-Screen": "carry", "Content-Type": "application/json" };
  return new Promise((ok, no) => {
    const req = http.request(base + where, { method, headers: head }, res => {
      const parts = [];
      res.on("data", b => parts.push(b));
      res.on("end", () => ok({ status: res.statusCode, text: Buffer.concat(parts).toString("utf8") }));
    });
    req.on("error", no);
    req.end(method === "POST" ? JSON.stringify(body || {}) : undefined);
  });
}
const tokenOf = async base => (/token:\s*"([^"]+)"/.exec((await ask(base, "", "GET", "/")).text) || [])[1] || "";

// ------------------------------------------------------------------ 読める答え
const READS = [
  ["画面の色", "GET", "/api/theme"],
  ["梱包明細: 設定", "GET", "/details/api/settings"],
  ["梱包明細: 画面(作業の途中・出力ずみ)", "GET", "/details/meisai"],
  ["梱包明細: 出力履歴", "POST", "/details/api/history/search", { from: "2026-01-01", to: "2099-12-31" }],
  ["梱包明細: 履歴の送り", "GET", "/details/api/history/status"],
  ["梱包明細: 作業の記録", "GET", "/details/report/records"],
  ["ペナラベル: いまの入力と結果", "POST", "/pena/api/state", { screenId: "carry" }],
  ["ペナラベル: 風袋計算の画面", "GET", "/pena/"],
  ["ペナラベル: 印刷履歴", "GET", "/pena/print-log"],
  ["ペナラベル: 設定", "GET", "/pena/settings"],
  ["資材計算: いまの計算", "GET", "/material/api/calc"],
  ["資材計算: チェックリスト", "GET", "/material/api/checklist"],
  ["資材計算: 発注票", "GET", "/material/api/order"],
  ["資材計算: 発注の履歴", "GET", "/material/api/order/history"],
  ["資材計算: 設定", "GET", "/material/api/settings"],
  ["資材計算: 上の帯(担当者・取り込み)", "GET", "/material/api/ribbon"],
  ["ログの設定", "GET", "/api/log/status"],
];
/** 起こすたび・版ごとに変わるもの(合言葉・いまの時刻・版・プロセス番号・アプリの場所)を印にする */
function steady(text, run, token) {
  const root = appRoot();
  for (const [from, to] of [[root, "<アプリ>"], [path.dirname(root), "<アプリの隣>"], [run.base, "<入口>"], [new URL(run.base).port, "<ポート>"], [token, "<合言葉>"]]) {
    const slashed = from.replace(/\\/g, "\\\\");
    const escaped = slashed.replace(/[^\x00-\x7f]/g, c => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"));      // JSON の中の日本語の道
    for (const form of [escaped, slashed, from, encodeURIComponent(from)]) if (form) text = text.split(form).join(to);
  }
  return text
    .replace(/\?v=[\w.-]+/g, "?v=<版>").replace(/\b\d+\.\d+\.\d{2,}\b/g, "<版>").replace(/(指紋 |中身: )[0-9a-f]{8}\b/g, "$1<指紋>")
    .replace(/"python":"[^"]*","python_exe":"[^"]*",/g, "")
    .replace(/("(?:codeStamp|stamp|pid|port|idle_sec|uptime\w*|elapsed|checked_at|last_sent_at|last_try_at)":)("[^"]*"|[\d.]+)/g, "$1<>")
    .replace(/VER\d+\.\d+\.\d+/g, "VER<版>")
    .replace(/("(?:確かめた日時|\\u78ba\\u304b\\u3081\\u305f\\u65e5\\u6642)": ?")[^"]*/g, "$1<いま>")
    .replace(/serverPid: \d+/g, "serverPid: <>")
    .replace(/(確かめた |確認 )\d\d:\d\d(:\d\d)?/g, "$1<いま>");
}
async function readAll(run) {
  const token = await tokenOf(run.base);
  const say = (m, p, b) => ask(run.base, token, m, p, b);
  await say("POST", "/details/api/screen/claim", { screen: "carry" });
  await say("POST", "/details/api/screen/take-over", {});
  await say("POST", "/details/api/screen/claim", { screen: "carry" });
  await say("POST", "/pena/api/screen/claim", { screenId: "carry", force: true });
  await say("POST", "/material/api/screen/claim", { screen: "carry", takeover: true });
  // 起動のときの取り込み直しが終わってから読む(途中の答えと、途中で止めた取り込みの時刻を比べない)
  check("起動のときの取り込みが終わる", await until(async () => (await say("GET", "/material/api/ribbon")).text.includes('"importing":false'), 90));
  const out = {};
  for (const [name, method, where, body] of READS) {
    const got = await say(method, where, body);
    out[name] = got.status + " " + steady(got.text, run, token);
  }
  // 持ち主をやめる(このあと開く画面が、待たずに使える)
  await say("POST", "/details/api/screen/release", { screen: "carry" });
  await say("POST", "/pena/api/screen/release", { screenId: "carry" });
  await say("POST", "/material/api/screen/release", { screen: "carry" });
  return out;
}
function firstDifference(a, b) {
  let i = 0;
  while (i < a.length && a[i] === b[i]) i++;
  return `${i} 文字目  前: …${a.slice(Math.max(0, i - 60), i + 90)}…  いま: …${b.slice(Math.max(0, i - 60), i + 90)}…`;
}

// ------------------------------------------------------------------ 画面の操作(人と同じ順)
async function until(work, sec = 15) {
  const end = Date.now() + sec * 1000;
  for (;;) {
    let got = false;
    try { got = await work(); } catch (e) { got = false; }
    if (got || Date.now() > end) return got;
    await wait(100);
  }
}
const textOf = (fr, sel) => fr.evaluate(s => { const e = document.querySelector(s); return e ? (e.value ?? e.textContent).trim() : ""; }, sel);
async function operate(run, { lot, kensa, theme }) {
  const { chromium } = require("playwright");
  const browser = await chromium.launch(WINDOWS ? { channel: "msedge" } : {});      // Windows に入っている Edge を使う
  const ctx = await browser.newContext({ viewport: { width: 1600, height: 1000 } });
  const broken = [];
  ctx.on("weberror", e => broken.push(String(e.error())));
  const page = await ctx.newPage();
  page.setDefaultTimeout(8000);
  await page.goto(run.base + "/");
  const frame = key => page.frame({ name: "cpt-" + key });
  const open = async key => { await page.click("#tab-" + key); await wait(300); return frame(key); };
  check("画面: 統合画面が開き、3機能の画面が入っている",
    await until(async () => frame("details") && frame("pena") && frame("material") && await textOf(page, "#conn") === "接続OK", 30), await textOf(page, "#conn"));

  let fr = await open("details");
  await fr.fill("#lotNo", "");
  await fr.type("#lotNo", lot, { delay: 20 });
  if (await until(() => fr.isVisible("#confirmDialog"), 3)) await fr.click('#confirmDialog button[value="yes"]');      // 前回の出力がまだ印刷されていない
  check(`梱包明細: ロット ${lot} が開く`, await until(() => fr.evaluate(l => window.APP?.state?.lot_no === l, lot)), await fr.evaluate(() => document.body.innerText.slice(-900).replace(/\s+/g, " ")));
  await fr.fill("#weight1", "250");
  await fr.fill("#weight2", "248");
  await fr.press("#weight2", "Tab");
  await wait(500);
  await fr.click("#btnStrands");
  check("梱包明細: 条番号が出る", await until(() => fr.isVisible("#strandCard")), await textOf(fr, "#notice"));
  const keys = await fr.$$eval("#grid button.coil", all => all.slice(0, 4).map(b => b.dataset.key));
  await fr.fill("#stackMax", String(keys.length));
  await fr.press("#stackMax", "Tab");
  await until(() => fr.evaluate(n => document.querySelectorAll("#stack button.slot").length === n, keys.length));
  for (const k of keys) { await fr.click(`#grid button.coil[data-key="${k}"]`); await wait(150); }
  await until(() => fr.isEnabled("#btnOutput"));
  await fr.click("#btnOutput");
  await wait(600);
  if (await fr.isVisible("#confirmDialog")) await fr.click('#confirmDialog button[value="yes"]');
  check("梱包明細: 積んで出力できる", await until(async () => (await textOf(fr, "#notice")).includes("出力しました")), await textOf(fr, "#notice"));

  fr = await open("pena");
  await until(async () => await textOf(fr, "#conn") === "接続OK");
  if (!await fr.isChecked("#cbMode")) await fr.check("#cbMode");
  await fr.click('input[name=size][data-kind=cb][data-cb="5"]');
  await until(async () => await textOf(fr, "#lblSize1") && await fr.isEnabled("#weight1"));
  const clear = () => fr.evaluate(() => { const t = document.querySelector("#toast"); if (t) t.hidden = true; });
  const toast = want => until(async () => (await textOf(fr, "#toast .toast-body")).includes(want) && await fr.isVisible("#toast"));
  await fr.fill("#kensaNo", kensa);
  await fr.fill("#weight1", "10");
  await fr.fill("#weight2", "12");
  await clear();
  await fr.click("button[data-act=applyWeight]");
  check("ペナラベル: 重量を反映できる", await toast("重量を反映しました"), await textOf(fr, "#toast"));
  for (const [i, n] of ["11", "11", "10", "10"].entries()) await fr.fill("#coilH" + (i + 1), n);
  await clear();
  await fr.click("button[data-act=calcTare]");
  const done = await toast("計算しました");
  const nw = [await textOf(fr, "#nw1"), await textOf(fr, "#gw1"), await textOf(fr, "#ta1")];
  check("ペナラベル: 風袋計算の NW・GW・合計が出る", done && nw.every(v => Number(v) > 0), nw);

  fr = await open("material");
  await until(() => fr.isVisible(".shell"));
  const worker = await fr.$$eval("#rb-worker option", all => all.map(o => o.value).filter(Boolean)[0] || "");
  if (worker) await fr.selectOption("#rb-worker", worker);
  await fr.fill("#lot", "");
  await fr.type("#lot", lot, { delay: 20 });
  check("資材計算: ロットが引ける", await until(async () => await textOf(fr, "#o-包装")), await textOf(fr, "#toast"));
  const sent = page.waitForResponse(r => r.url().includes("/api/calc/input"), { timeout: 15000 }).catch(() => null);
  await fr.fill("#ins", "1");
  await fr.press("#ins", "Tab");
  await sent;
  const again = page.waitForResponse(r => r.url().includes("/api/calc/input"), { timeout: 15000 }).catch(() => null);
  await fr.fill("#ins", "10");
  await fr.press("#ins", "Tab");
  await again;
  await fr.click("#run");
  const pallet = await until(async () => await textOf(fr, "#r-台数"));
  check("資材計算: 計算して台数が出る", pallet, await textOf(fr, "#toast"));

  await fr.evaluate(async t => {
    const s = window.parent;
    await s.fetch("/api/theme", { method: "POST", headers: { "Content-Type": "application/json", "X-Tool-Token": t.token }, body: JSON.stringify({ theme: t.theme }) });
  }, { theme, token: await tokenOf(run.base) });
  await fr.click("#add");
  check("資材計算: チェックリストへ入れる", await until(async () => (await textOf(fr, "#toast")).includes("チェックリスト")), await textOf(fr, "#toast"));

  const shots = arg("shots");
  if (shots) {
    fs.mkdirSync(shots, { recursive: true });
    for (const key of ["details", "pena", "material"]) { await open(key); await page.screenshot({ path: path.join(shots, `${process.argv[2]}-${key}.png`) }); }
  }
  for (const [name, where, mark] of [["梱包明細の作業の記録", "/details/report/records", lot], ["ペナラベルの印刷の画面", "/pena/tare/print", ""], ["資材計算のチェックリスト", "/material/report/checklist", ""],
                                     ["説明書", "/manual/", ""], ["ログ", "/log", ""]]) {
    const view = await ctx.newPage();
    const got = await view.goto(`${run.base}${where}?t=${await tokenOf(run.base)}`);
    const body = await view.evaluate(() => document.body.innerText);
    check(`画面: ${name}が開く`, got.status() === 200 && body.length > 20 && body.includes(mark), `${got.status()} ${body.slice(0, 100)}`);
    await view.close();
  }
  check("画面: スクリプトのエラーが1つも無い", broken.length === 0, broken);
  await browser.close();
}

// ------------------------------------------------------------------
async function stop(run, exe, env) {
  const said = call(exe, env, "--stop", "--force");
  check("止まる(--stop は 0)", said.code === 0, said);
  check("プロセスが残らない", await until(() => run.done() !== null, 30));
  check("止めたあとの --status は 1", call(exe, env, "--status").code === 1);
}
function put(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify(value, null, 2), "utf8");
}
async function seed() {
  const [data, exe] = [path.resolve(arg("data")), path.resolve(arg("exe"))];
  const share = path.join(data, "共有"), pc = path.join(data, "手元");
  copyTree(arg("sample"), share);
  const [lot, konpo, master] = ["lot", "konpo", "master"].map(n => path.join(share, n));
  // 現場の PC と同じく、置き場所は各機能の設定に入っている
  put(path.join(pc, "PackingDetails", "data", "user_config.json"), { lot_db_dir: lot, konpo_db_dir: konpo, shared_dir: master });
  put(path.join(pc, "CoilMaterialTool", "data", "user_config.json"), { lot_db_dir: lot, konpo_db_dir: konpo, master_db_dir: master });
  const weights = path.join(share, "資材重量.csv");
  fs.copyFileSync(path.join(appRoot(), "modules", "packing_pena_label", "data", "資材重量.csv"), weights);
  put(path.join(pc, "PackingPenaLabel", "config", "local.json"), { material_csv_file: weights });
  const env = envFor(data);
  setTimes(share);
  console.log("■ 前の版で、ふだんの仕事をひととおり");
  let run = await start(exe, env);
  await operate(run, { lot: "L5160Z0", kensa: "W111111", theme: "dark" });
  await stop(run, exe, env);
  setTimes(share);
  run = await start(exe, env);                          // 起こし直したあとに読める答え(手元のファイルから戻ったもの)
  put(path.join(data, "期待.json"), await readAll(run));
  await stop(run, exe, env);
}
async function verify() {
  const [data, exe] = [path.resolve(arg("data")), path.resolve(arg("exe"))];
  const pc = path.join(data, "手元");
  const want = JSON.parse(fs.readFileSync(path.join(data, "期待.json"), "utf8"));
  const env = envFor(data);
  setTimes(path.join(data, "共有"));
  const store = path.join(pc, "Packages", "PythonSoftwareFoundation.Python.3.12_qbz5n2kfra8p0", "LocalCache", "Local");
  if (has("store")) {
    fs.mkdirSync(store, { recursive: true });
    for (const name of APPS) if (fs.existsSync(path.join(pc, name))) fs.renameSync(path.join(pc, name), path.join(store, name));
  }
  console.log("■ 前の版のデータで起こす" + (has("store") ? "(Microsoft Store の Python で使っていた PC)" : ""));
  const run = await start(exe, env);
  const got = await readAll(run);
  for (const [name] of READS) check("同じ答えが読める: " + name, got[name] === want[name], firstDifference(want[name], got[name]));
  if (has("store")) check("元の場所のデータは消さない", fs.existsSync(path.join(store, "PackingDetails", "data", "packing_details.db")));
  console.log("■ この版で、画面をひととおり操作する");
  await operate(run, { lot: "A123456", kensa: "W222222", theme: "light" });
  const now = await readAll(run);
  for (const name of ["梱包明細: 出力履歴", "梱包明細: 作業の記録"]) {
    check(`前の記録も、いまの記録もある: ${name}`, now[name].includes("L5160Z0") && now[name].includes("A123456"), now[name].slice(0, 300));
  }
  await stop(run, exe, env);
  if (has("desktop")) {
    console.log("■ デスクトップ版(窓)");
    const window = spawn(exe, [], { env, cwd: path.dirname(exe), stdio: "ignore" });
    started.push(window);
    let over = null;
    window.on("exit", c => { over = c; });
    check("窓の版が使えるようになる(--status が 0)", await until(async () => { await wait(500); return call(exe, env, "--status").code === 0; }, 90));
    check("窓の版が止まる", call(exe, env, "--stop", "--force").code === 0 && await until(() => over !== null, 30));
  }
}
(process.argv[2] === "seed" ? seed() : verify()).then(() => {
  console.log(wrong ? `NG  ${wrong} 件` : "OK  全部合格");
  process.exit(wrong ? 1 : 0);
}, e => { console.log("NG  " + (e.stack || e)); process.exit(1); });
