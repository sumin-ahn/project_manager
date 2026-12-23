// OpenCode 플러그인 node 시험의 공용 틀. `tests/opencode_plugin.rs` 가 `node <시험 파일> <가짜 pm> <실제 pm> <출하 .opencode>
// <작업 폴더>` 로 띄운다. 시험은 출하 `.opencode/lib`·`plugins` 를 작업 폴더 아래 임시 홈(`<홈>/.opencode/…`)에 복사해 쓴다.
// 플러그인은 PATH 에서 찾은 `pm` 을 띄우고 홈은 `--home` 으로 넘긴다. 가짜 pm 을 둔 홈은 홈 밖 새 폴더에 가짜 pm 을 두고
// PATH 맨 앞에 그 폴더를 넣는다(`process.env.PATH`, 시험마다 불러올 때의 값으로 되돌린다). pm 폴더는 홈 뿌리·세션 폴더·작업
// 폴더(node 의 현재 폴더)가 아니다.
//
// 가짜 `pm`(`examples/hook_fake_pm.rs`)은 부를 때마다 `<pm>.calls` 에 인자 한 줄을 남기고, 거동 파일(`<pm>.<종류>`,
// 하위 명령마다 `<pm>.<열쇠>.<종류>`)로 답을 바꾸며, `<pm>.real` 이 있으면 실제 `pm` 에 넘긴다.
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const childProcess = require("node:child_process");

const [FAKE_PM, REAL_PM, OPENCODE_DIR, WORK_DIR] = process.argv.slice(2);
// 불러올 때의 PATH(node·git 폴더뿐, pm 없음).
const BASE_PATH = process.env.PATH;
// 이 OS 의 pm 파일 이름.
const PM_FILE = process.platform === "win32" ? "pm.exe" : "pm";
for (const [name, value] of Object.entries({FAKE_PM, REAL_PM, OPENCODE_DIR, WORK_DIR})) {
  if (!value) throw new Error(`인자 없음: ${name}`);
}
const LIB_FILES = ["ctx-guard-core.cjs", "delegate-channel-core.cjs", "git-check-core.cjs",
  "principle-recall-core.cjs", "warning-channel-core.cjs"];
const PLUGIN_FILES = ["ctx-guard.js", "delegate-channel.js", "git-check.js", "principle-recall.js"];
// 세 하네스 한도 200,000·비율 70/80/90 기록(`tests/hook_cli.rs` 의 `BUDGET_RECORD` 와 같은 값).
const BUDGET_RECORD = {
  applied_at: "2026-12-10T20:00:00+00:00",
  harnesses: {
    claude: {C: 200000, E: 200000, P: 180000, W: 200000, checkpoint: 140000,
      models: [{C: 200000, basis: {auto_compact_threshold: 200000, model_window: 200000}, id: "fixture-model",
        provider: "firstParty"}],
      precompact: 160000, settings: {autoCompactWindow: 180000, idleCompaction: false}},
    codex: {C: 200000, E: 200000, P: 180000, W: 200000, checkpoint: 140000,
      models: [{C: 200000, basis: {context_window: 1000000, max_context_window: null, model_context_window: null,
        percent: 100}, id: "fixture-model", provider: "openai"}],
      precompact: 160000, settings: {model_auto_compact_token_limit: 180000}},
    opencode: {C: 200000, E: 200000, P: 180000, W: 200000, checkpoint: 140000,
      models: [{C: 200000, basis: {context: 1000000, output: 32000, source: "fixture"}, id: "fixture-model",
        provider: "ollama"}],
      precompact: 160000, settings: {"compaction.reserved": 20000}},
  },
  inputs: {"ctx.checkpoint_at_pct": "70", "ctx.compact_at_pct": "90", "ctx.precompact_at_pct": "80",
    "harness.claude.ctx_window_tokens": "200000", "harness.codex.ctx_window_tokens": "200000",
    "harness.opencode.ctx_window_tokens": "200000"},
  schema: 5,
};
const FIXTURE_MODEL = "fixture-model";
// 압축 기록 marker 폴더(홈 기준 마디, 제품 `CTX_STOP_REL` 과 같은 자리).
const MARKER_DIR_PARTS = [".project_manager", ".local", "ctx-stop"];
// 판정을 얻지 못한 호출을 막는 글의 앞뒤(`delegate-channel-core.cjs` 의 `noVerdict`).
const NO_VERDICT_HEAD = (guard) => `[${guard}/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다(`;
const NO_VERDICT_TAIL = "). 같은 호출을 한 번 다시 실행하라. 다시 실행해도 이 문구가 나오면 멈추고 사용자에게 이 문구를 그대로 보여라.";
// 사용자 허용 표시 — 판정 대상 글로만 쓴다.
const GRANT_MARK = "git " + "허용" + ":";

const tests = [];
function test(name, fn) {
  tests.push({name, fn});
}

async function run() {
  let failed = 0;
  for (const {name, fn} of tests) {
    const restore = {spawnSync: childProcess.spawnSync, Date: global.Date};
    process.env.PATH = BASE_PATH;
    try {
      await fn();
      console.log(`ok - ${name}`);
    } catch (error) {
      failed += 1;
      console.log(`not ok - ${name}`);
      console.error(`--- ${name}\n${error && error.stack ? error.stack : error}`);
    } finally {
      childProcess.spawnSync = restore.spawnSync;
      global.Date = restore.Date;
      process.env.PATH = BASE_PATH;
    }
  }
  console.log(failed ? `SUITE_FAILED ${failed}/${tests.length}` : `SUITE_OK ${tests.length}`);
  process.exitCode = failed ? 1 : 0;
}

let homeCount = 0;
// 작업 폴더 아래 새 폴더(이름에 공백을 넣어 경로 인용을 함께 본다).
function freshDir(label) {
  homeCount += 1;
  const dir = path.join(WORK_DIR, `${String(homeCount).padStart(3, "0")} ${label}`);
  fs.mkdirSync(dir, {recursive: true});
  return dir;
}

// 실행 파일 옆 거동 파일 자리(`pm`·`pm.exe` 모두 `pm.<확장자>`).
function sibling(binary, extension) {
  return path.join(path.dirname(binary), `pm.${extension}`);
}

function installPlugin(root) {
  const lib = path.join(root, ".opencode", "lib");
  const plugins = path.join(root, ".opencode", "plugins");
  fs.mkdirSync(lib, {recursive: true});
  fs.mkdirSync(plugins, {recursive: true});
  for (const name of LIB_FILES) fs.copyFileSync(path.join(OPENCODE_DIR, "lib", name), path.join(lib, name));
  for (const name of PLUGIN_FILES) fs.copyFileSync(path.join(OPENCODE_DIR, "plugins", name), path.join(plugins, name));
  return lib;
}

// 홈 밖 새 폴더에 pm(`source` 는 가짜 pm)을 두고 PATH 를 그 폴더와 불러올 때의 PATH 로 바꾼다(앞 홈의 폴더를 쌓지 않는다).
function placePm(label, source) {
  const binary = path.join(freshDir(`${label} pm`), PM_FILE);
  fs.copyFileSync(source, binary);
  if (process.platform !== "win32") fs.chmodSync(binary, 0o755);
  process.env.PATH = [path.dirname(binary), BASE_PATH].join(path.delimiter);
  return binary;
}

function writeFile(file, text) {
  fs.mkdirSync(path.dirname(file), {recursive: true});
  fs.writeFileSync(file, text);
  return file;
}

// 가짜 pm 의 부름 기록(인자 배열).
function calls(binary) {
  const file = sibling(binary, "calls");
  if (!fs.existsSync(file)) return [];
  return fs.readFileSync(file, "utf8").split("\n").filter(Boolean).map((line) => JSON.parse(line).args);
}

// 가짜 pm 의 하위 명령 거동(열쇠마다 out·err·rc·silent·big). 값 null 은 그 파일을 지운다.
function behave(binary, key, kinds) {
  for (const [kind, value] of Object.entries(kinds)) {
    const file = sibling(binary, key ? `${key}.${kind}` : kind);
    if (value === null) fs.rmSync(file, {force: true});
    else fs.writeFileSync(file, value);
  }
}

// 플러그인 lib 만 둔 홈(PATH 에 pm 없음).
function bareHome(label) {
  process.env.PATH = BASE_PATH;
  const root = freshDir(label);
  const lib = installPlugin(root);
  return {root, lib, load: (name) => require(path.join(lib, name))};
}

// 가짜 pm 을 PATH 맨 앞 폴더에 둔 홈. `real` 이면 열쇠 거동이 없는 호출을 실제 pm 에 넘긴다(엔진 판정 그대로, 부름은 기록된다).
function fakeHome(label, {real = false} = {}) {
  const home = bareHome(label);
  home.pm = placePm(label, FAKE_PM);
  if (real) fs.writeFileSync(sibling(home.pm, "real"), REAL_PM);
  home.calls = () => calls(home.pm);
  home.behave = (key, kinds) => behave(home.pm, key, kinds);
  return home;
}

// 실제 pm 이 판정할 수 있는 홈: 설치 기록, 로그, 압축 한도 기록, 대여 기록(슬롯 work/code_1 · task t<n> = 세션 sessions[n-1]),
// 원칙 기록과 git 슬롯. PATH 의 pm 은 실제 pm 에 넘기는 가짜 pm 이다(부름이 기록된다).
// `topology` 이면 홈도 git 저장소이고 슬롯은 홈 안 공용 저장소(`.repos/code.git`)의 작업 폴더다(Python `topology` 픽스처 꼴).
function engineHome(label, {sessions = ["S-main"], principles = null, budget = true, conf = "", topology = false} = {}) {
  const home = fakeHome(label, {real: true});
  const pm = path.join(home.root, ".project_manager");
  writeFile(path.join(pm, "install.json"), "{}");
  // 진짜 pm 은 홈을 읽기 전에 판 고정을 본다(R6-07). 글은 Rust 시험이 환경으로 넘긴다.
  if (!process.env.ENGINE_PIN_TEXT_FOR_TEST) throw new Error("ENGINE_PIN_TEXT_FOR_TEST 가 없다");
  writeFile(path.join(pm, "engine.pin"), process.env.ENGINE_PIN_TEXT_FOR_TEST);
  writeFile(path.join(pm, "wiki", "log", "current.md"), "# log\n");
  writeFile(path.join(pm, "local.conf"), conf);
  if (budget) writeFile(path.join(pm, ".local", "ctx-budget.json"), JSON.stringify(BUDGET_RECORD));
  const tasks = sessions.map((_, index) => ({name: `t${index + 1}`}));
  // 슬롯 주인 = task t1(대여 행의 session 칸은 task 이름), 그 task 를 연 세션 = sessions[0].
  writeFile(path.join(pm, ".local", "worktree-leases.json"), JSON.stringify({
    leases: [{slot: "work/code_1", repo: "code", state: "leased", session: "t1"}], tasks,
    sessions: sessions.map((session, index) => pmRow(index + 1, `t${index + 1}`, session))}));
  if (principles !== null) writeFile(path.join(pm, "wiki", "pm_principles.md"), principles);
  home.slot = path.join(home.root, "work", "code_1");
  if (topology) {
    git(home.root, ["init", "-q"]);
    git(home.root, ["commit", "-q", "--allow-empty", "-m", "seed"]);
    const source = freshDir("product source");
    git(source, ["init", "-q"]);
    git(source, ["commit", "-q", "--allow-empty", "-m", "seed"]);
    const bare = path.join(home.root, ".repos", "code.git");
    git(source, ["clone", "-q", "--bare", source, bare]);
    fs.mkdirSync(path.dirname(home.slot), {recursive: true});
    git(bare, ["worktree", "add", "-q", home.slot]);
  } else {
    fs.mkdirSync(home.slot, {recursive: true});
    git(home.slot, ["init", "-q"]);
  }
  home.leases = path.join(pm, ".local", "worktree-leases.json");
  return home;
}

// 대여 기록 `sessions` 의 `pm` 행 — 그 task 를 연 하네스 세션.
function pmRow(id, task, session) {
  return {id, name: "pm", formerly: [], task, harness: "opencode", session, opened_by: "user", model: null, reasoning: null, permission: null,
    work: [], forked_from: null, mail_to: 0, read_to: 0, woke_to: 0, joined: "t"};
}

function git(cwd, args) {
  const result = childProcess.spawnSync("git", ["-C", cwd, ...args], {encoding: "utf8"});
  if (result.status !== 0) throw new Error(`git ${args.join(" ")}: ${result.stderr || result.error}`);
  return result.stdout;
}

// 실제 pm 을 직접 부른다(기대값을 엔진에서 받을 때).
function realPm(root, args, input = "") {
  const result = childProcess.spawnSync(REAL_PM, ["--home", root, ...args], {encoding: "utf8", input});
  return {status: result.status, stdout: result.stdout, stderr: result.stderr};
}

// 홈의 lib 폴더에서 node 스크립트를 따로 띄운다(프로세스 종료를 보는 시험). 앞에 context.cjs 를 싣는다.
function nodeScript(lib, script, args = [], {expect = 0} = {}) {
  const prelude = `Object.assign(global, require(${JSON.stringify(path.join(__dirname, "context.cjs"))}));\n`;
  const result = childProcess.spawnSync(process.execPath, ["-e", prelude + script, ...args], {cwd: lib, encoding: "utf8"});
  assert.strictEqual(result.status, expect, `node 스크립트 종료 ${result.status}: ${result.stdout}\n${result.stderr}`);
  return result.stdout;
}

// 같은 스크립트를 두 프로세스로 함께 띄워 둘 다 끝나기를 기다린다.
function nodeScriptPair(lib, scripts) {
  const prelude = `Object.assign(global, require(${JSON.stringify(path.join(__dirname, "context.cjs"))}));\n`;
  return Promise.all(scripts.map((script) => new Promise((resolve, reject) => {
    const child = childProcess.spawn(process.execPath, ["-e", prelude + script], {cwd: lib});
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => { stdout += chunk; });
    child.stderr.on("data", (chunk) => { stderr += chunk; });
    child.on("error", reject);
    child.on("close", (code) => (code === 0 ? resolve(JSON.parse(stdout)) : reject(new Error(`code ${code}: ${stderr}`))));
  })));
}

module.exports = {
  BASE_PATH, BUDGET_RECORD, FAKE_PM, FIXTURE_MODEL, GRANT_MARK, MARKER_DIR_PARTS, NO_VERDICT_HEAD, NO_VERDICT_TAIL, OPENCODE_DIR, PM_FILE,
  REAL_PM, WORK_DIR, bareHome, behave, calls, engineHome, fakeHome, freshDir, git, nodeScript, nodeScriptPair, pmRow,
  realPm, run, sibling, test, writeFile,
};
