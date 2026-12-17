// ctx 처리기(`ctx-guard-core.cjs`) — 토큰 합산, 세션 소유·압축 사이클, `pm log snapshot`·`checkpoint` 호출과 snapshot
// generation·receipt 파일. ctx 판정은 실제 pm(`pm board hook-context`)이 하고 snapshot 글은 가짜 pm 의 `log-snapshot` 거동이 낸다.
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const {pathToFileURL} = require("node:url");
const h = require("./harness.cjs");
const {compactionEnded, deliver, deliverTo, fakeContext, sessionStub, stepEnded, toolEvent} = require("./context.cjs");

const SNAPSHOT = "## PM 정체성 (compaction 복구)\n- task: main\n";
const stepWith = (sessionID, input) => ({type: "session.step.ended", data: {sessionID, tokens: {input}}});

// 실제 ctx 판정 + 가짜 snapshot·checkpoint 홈. `snapshot` 이 null 이면 snapshot 은 출력 없이 0 으로 끝난다.
function ctxHome(label, {snapshot = SNAPSHOT} = {}) {
  const home = h.engineHome(label);
  home.behave("log-snapshot", snapshot === null ? {silent: ""} : {out: snapshot});
  home.behave("log-checkpoint", {silent: ""});
  home.markerDir = path.join(home.root, ...h.MARKER_DIR_PARTS);
  home.ctx = home.load("ctx-guard-core.cjs");
  home.guard = (session = sessionStub()) => home.ctx.createCtxGuard({location: {directory: home.root}, session});
  home.markers = (sid) => (fs.existsSync(home.markerDir) ? fs.readdirSync(home.markerDir) : [])
    .filter((name) => name.startsWith(`compact-snapshot.${sid}.`)).sort().map((name) => path.join(home.markerDir, name));
  home.receipts = (sid) => (fs.existsSync(home.markerDir) ? fs.readdirSync(home.markerDir) : [])
    .filter((name) => name.startsWith(`compact-snapshot-receipt.${sid}.`)).sort().map((name) => path.join(home.markerDir, name));
  home.marker = (sid, generation) => path.join(home.markerDir, `compact-snapshot.${sid}.${generation}`);
  home.receipt = (sid, generation) => path.join(home.markerDir, `compact-snapshot-receipt.${sid}.${generation}`);
  return home;
}

function writeMarker(file, text, seconds) {
  h.writeFile(file, text);
  if (seconds !== undefined) fs.utimesSync(file, seconds, seconds);
}

// 옮김 원본: test_opencode_ctx_guard.py::test_accumulate_tokens_sums_the_step_token_parts, test_plugin_pure_logic_node_selfcheck
h.test("C1 단계 토큰 합은 입력·출력·추론·캐시 합이고 total 을 따로 고르지 않으며, 판정 사본 내보내기는 없다", () => {
  const m = h.bareHome("tokens").load("ctx-guard-core.cjs");
  assert.strictEqual(m.accumulateTokens({total: 500, input: 1, output: 1}), 2);
  assert.strictEqual(m.accumulateTokens({input: 2, output: 3, reasoning: 0, cache: {read: 4, write: 5}}), 14);
  assert.strictEqual(m.accumulateTokens({input: 100, output: 20, reasoning: 5, cache: {read: 10, write: 3}}), 138);
  assert.strictEqual(m.accumulateTokens(null), 0);
  for (const fn of ["accumulateTokens", "createCtxGuard"]) assert.strictEqual(typeof m[fn], "function", fn);
  assert.strictEqual(m.CtxGuardPlugin.id, "pm.ctx-guard");
  assert.strictEqual(typeof m.CtxGuardPlugin.setup, "function");
  for (const removed of ["resolveThresholds", "resolveBudget", "CHECKPOINT_AT_PCT_DEFAULT", "CTX_WINDOW_TOKENS_DEFAULT",
    "parseLocalConf", "loadLocalConf", "readBudget", "computeCtxState", "buildEngineCtxGuidance"]) {
    assert.strictEqual(m[removed], undefined, removed);
  }
});

// 바꿔 옮김 원본: test_opencode_ctx_guard.py::test_plugin_entry_is_esm_default_plugin_definition
h.test("C2 plugins/ 진입점 넷은 ESM 이고 플러그인 정의 하나만 default 로 내보낸다(실제 import)", async () => {
  const home = h.bareHome("esm entry");
  const expected = {"ctx-guard.js": ["ctx-guard-core.cjs", "CtxGuardPlugin", "pm.ctx-guard"],
    "delegate-channel.js": ["delegate-channel-core.cjs", "DelegateChannelPlugin", "pm.delegate-channel"],
    "git-check.js": ["git-check-core.cjs", "GitCheckPlugin", "pm.git-check"],
    "principle-recall.js": ["principle-recall-core.cjs", "PrincipleRecallPlugin", "pm.principle-recall"]};
  for (const [file, [core, name, id]] of Object.entries(expected)) {
    const entry = path.join(home.root, ".opencode", "plugins", file);
    const source = fs.readFileSync(entry, "utf8");
    const code = source.split("\n").filter((line) => !line.trimStart().startsWith("//")).join("\n");
    assert.ok(!code.includes("module.exports"), file);
    assert.match(source, new RegExp(`import\\s+core\\s+from\\s+["']\\.\\./lib/${core.replace(/\./g, "\\.")}["']`), file);
    assert.deepStrictEqual(source.split("\n").filter((line) => /^\s*export\s/.test(line)), [`export default core.${name};`], file);
    const loaded = await import(pathToFileURL(entry).href);
    assert.deepStrictEqual(Object.keys(loaded), ["default"], file);
    assert.strictEqual(loaded.default.id, id, file);
    assert.strictEqual(typeof loaded.default.setup, "function", file);
    assert.strictEqual(loaded.default, home.load(core)[name], file);
  }
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_exempts_native_subsessions_and_caches_lookup_outcomes
h.test("C3 subagent 자식은 구간·압축·주입 모두 면제하고 세션 조회를 캐시하며 조회 실패·시간 초과는 경고 뒤 다시 조회한다", async () => {
  const home = ctxHome("subsessions");
  const childID = "ses_child_cache";
  let childCalls = 0;
  const childHooks = home.guard({get: async (opts) => {
    childCalls += 1;
    assert.deepStrictEqual(opts, {sessionID: childCalls === 1 ? childID : "ses_parent_cache"});
    return childCalls === 1 ? {id: childID, parentID: "ses_parent_cache"} : {id: "ses_parent_cache"};
  }});
  await childHooks.event(stepWith(childID, 145000));
  await childHooks.event(compactionEnded(childID));
  assert.deepStrictEqual(await deliver(childHooks, childID), []);
  assert.strictEqual(childCalls, 2, "같은 세션 조회는 캐시(자식·부모 한 번씩)");
  assert.deepStrictEqual(home.calls(), [], "자식 세션이 엔진을 띄웠다");
  let failureCalls = 0;
  const failureHooks = home.guard({get: async () => { failureCalls += 1; throw new Error("SDK unavailable"); }});
  await failureHooks.event(stepWith("ses_lookup_failure", 145000));
  const failure = await deliver(failureHooks, "ses_lookup_failure");
  assert.strictEqual(failure.length, 1);
  assert.ok(failure[0].includes("[ctx-guard] 세션 확인 실패(SDK unavailable)") && !failure[0].includes("[ctx-warn"), failure[0]);
  assert.strictEqual(failureCalls, 2, "실패한 조회는 다음 이벤트에서 다시 한다");
  let timeoutCalls = 0;
  const timeoutHooks = home.guard({get: async () => { timeoutCalls += 1; return new Promise(() => {}); }});
  const started = Date.now();
  await timeoutHooks.event(stepWith("ses_lookup_timeout", 145000));
  const timeout = await deliver(timeoutHooks, "ses_lookup_timeout");
  assert.ok(Date.now() - started < 4000, "끝나지 않는 session.get 이 시간 초과되지 않았다");
  assert.ok(timeout.length === 1 && timeout[0].includes("조회 시간 초과"), JSON.stringify(timeout));
  assert.strictEqual(timeoutCalls, 2);
});

// 바꿔 옮김 원본: test_opencode_ctx_guard.py::test_plugin_compacted_counts_resets_and_injects_post_notice
h.test("C4 압축 끝은 사이클을 넘겨 구간을 다시 켜고 횟수 없는 사후 안내(snapshot)를 싣는다", async () => {
  const home = ctxHome("compaction cycle");
  const sessionID = "ses_compaction_cycle";
  const hooks = home.guard();
  assert.deepStrictEqual(Object.keys(hooks).sort(), ["before", "context", "event"]);
  await hooks.event(stepWith(sessionID, 160000));
  let output = await deliver(hooks, sessionID);
  assert.ok(output.length === 1 && output[0].includes("[ctx-warn/최종]") && output[0].includes("pm log checkpoint"),
    JSON.stringify(output));
  await hooks.before(toolEvent("read", sessionID, {path: "README.md"}));
  await hooks.event(stepWith(sessionID, 145000));
  output = await deliver(hooks, sessionID);
  assert.ok(output.length === 1 && output[0].includes("pm log checkpoint"), "첫 사이클 warn 이 없다");
  await hooks.event(stepWith(sessionID, 145000));
  assert.deepStrictEqual(await deliver(hooks, sessionID), [], "같은 사이클에서 구간 안내가 다시 나갔다");
  await hooks.event(compactionEnded(sessionID));
  output = await deliver(hooks, sessionID);
  assert.deepStrictEqual(output, [SNAPSHOT]);
  assert.ok(!/compaction\s+\d+회/.test(output[0]));
  await hooks.event(stepWith(sessionID, 145000));
  output = await deliver(hooks, sessionID);
  assert.ok(output.length === 1 && output[0].startsWith("[ctx-warn] "), "압축 뒤 구간이 다시 켜지지 않았다");
});

// 바꿔 옮김 원본: test_opencode_ctx_guard.py::test_plugin_compaction_snapshot_failure_keeps_model_facing_fallback
h.test("C5 snapshot 이 비면 다음 모델 호출에 실패 사유와 엔진 압축 안내가 한 번 남는다", async () => {
  const home = ctxHome("snapshot empty", {snapshot: null});
  const hooks = home.guard();
  await hooks.event(compactionEnded("ses_snapshot_null"));
  const output = await deliver(hooks, "ses_snapshot_null");
  assert.strictEqual(output.length, 1);
  assert.ok(output[0].startsWith("[ctx-checkpoint] 압축 기록 실패: pm log status=0\n"), output[0]);
  assert.ok(output[0].includes("[ctx-checkpoint] compaction 경계가 감지됐다"), output[0]);
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_compaction_stages_builder_payload_in_durable_marker
h.test("C6 압축 끝은 snapshot 출력을 세션+generation marker 로 원자적으로 남긴다", async () => {
  const home = ctxHome("durable stage");
  assert.ok(!fs.existsSync(home.markerDir));
  await home.guard().event(compactionEnded("ses_durable_stage"));
  const markers = home.markers("ses_durable_stage");
  assert.strictEqual(markers.length, 1);
  assert.match(path.basename(markers[0]), /^compact-snapshot\.ses_durable_stage\.\d{8}T\d{9}Z-[0-9a-f-]{36}$/);
  assert.strictEqual(fs.readFileSync(markers[0], "utf8"), SNAPSHOT);
});

// 바꿔 옮김 원본: test_opencode_ctx_guard.py::test_engine_root_is_install_tree_not_ancestor_project
h.test("C7 중첩 트리에서 엔진 루트는 세션 폴더·조상이 아니라 자기 설치 트리다", async () => {
  const outer = h.fakeHome("outer project");
  outer.behave("log-snapshot", {out: "OUTER-PROJECT-SNAPSHOT\n"});
  const innerRoot = path.join(outer.root, "nested", "inner");
  fs.mkdirSync(innerRoot, {recursive: true});
  const lib = path.join(innerRoot, ".opencode", "lib");
  fs.mkdirSync(lib, {recursive: true});
  for (const name of fs.readdirSync(outer.lib)) fs.copyFileSync(path.join(outer.lib, name), path.join(lib, name));
  const innerPm = h.placePm(innerRoot, h.FAKE_PM);
  h.behave(innerPm, "log-snapshot", {out: "INNER-INSTALL-SNAPSHOT\n"});
  h.behave(innerPm, null, {silent: ""});
  const m = require(path.join(lib, "ctx-guard-core.cjs"));
  await m.createCtxGuard({location: {directory: outer.root}, session: sessionStub()}).event(compactionEnded("ses_root"));
  const markerDir = path.join(innerRoot, ...h.MARKER_DIR_PARTS);
  const markers = fs.readdirSync(markerDir).filter((name) => name.startsWith("compact-snapshot.ses_root."));
  assert.strictEqual(markers.length, 1);
  assert.strictEqual(fs.readFileSync(path.join(markerDir, markers[0]), "utf8"), "INNER-INSTALL-SNAPSHOT\n");
  assert.ok(!fs.existsSync(path.join(outer.root, ...h.MARKER_DIR_PARTS)), "바깥 프로젝트에 marker");
  assert.deepStrictEqual(outer.calls(), [], "바깥 프로젝트의 pm 을 띄웠다");
  assert.ok(h.calls(innerPm).every((args) => args[1] === innerRoot));
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_snapshot_session_key_cannot_escape_marker_directory
h.test("C8 경로를 벗어나려는 세션 ID 는 안전한 파일 이름 하나가 되거나 marker 를 건너뛴다", async () => {
  const home = ctxHome("sid escape");
  const escaped = h.writeFile(path.join(home.root, ".project_manager", ".local", "evil"), "sentinel");
  const sids = ["../../evil", path.join(home.root, "absolute target"), "session with spaces", "../../", " / "];
  const hooks = home.guard();
  for (const sid of sids) await hooks.event(compactionEnded(sid));
  const safe = (sid) => sid.trim().replace(/[^A-Za-z0-9_-]/g, "").slice(0, 96);
  const keys = new Set(sids.map(safe).filter(Boolean));
  const markers = fs.readdirSync(home.markerDir).filter((name) => name.startsWith("compact-snapshot."));
  assert.strictEqual(markers.length, keys.size);
  assert.ok(markers.every((name) => /^compact-snapshot\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$/.test(name)), markers.join());
  assert.deepStrictEqual(new Set(markers.map((name) => name.split(".")[1])), keys);
  assert.ok(!fs.readdirSync(home.markerDir).some((name) => fs.statSync(path.join(home.markerDir, name)).isDirectory()));
  assert.strictEqual(fs.readFileSync(escaped, "utf8"), "sentinel");
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_restarted_transform_consumes_durable_marker_exactly_once
h.test("C9 재시작한 처리기는 최신 generation 을 한 번 싣고 옛 generation 까지 지운다", async () => {
  const home = ctxHome("restart consume");
  const sid = "ses_durable_restart";
  home.behave("log-snapshot", {out: "snapshot-v1\n"});
  await home.guard().event(compactionEnded(sid));
  const first = home.markers(sid)[0];
  home.behave("log-snapshot", {out: "snapshot-v2\n"});
  await home.guard().event(compactionEnded(sid));
  const staged = home.markers(sid);
  assert.strictEqual(staged.length, 2);
  const second = staged.find((marker) => marker !== first);
  const secondGeneration = path.basename(second).slice(`compact-snapshot.${sid}.`.length);
  fs.utimesSync(first, new Date(1000), new Date(1000));
  fs.utimesSync(second, new Date(2000), new Date(2000));
  const restarted = home.guard();
  assert.deepStrictEqual(await deliver(restarted, sid), ["snapshot-v2\n"]);
  assert.deepStrictEqual(home.markers(sid), []);
  assert.deepStrictEqual(home.receipts(sid), [home.receipt(sid, secondGeneration)]);
  assert.deepStrictEqual(await deliver(restarted, sid), []);
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_in_memory_consumption_preserves_newer_foreign_generation
h.test("C10 메모리 안 안내를 쓴 처리기는 다른 처리기가 남긴 같은 세션 marker 를 지우지 않고 자기 receipt 만 남긴다", async () => {
  const home = ctxHome("memory precedence");
  const sid = "ses_memory_precedence";
  home.behave("log-snapshot", {out: "process-a\n"});
  const processA = home.guard();
  await processA.event(compactionEnded(sid));
  const markerA = home.markers(sid)[0];
  const generationA = path.basename(markerA).slice(`compact-snapshot.${sid}.`.length);
  home.behave("log-snapshot", {out: "process-b\n"});
  await home.guard().event(compactionEnded(sid));
  const markerB = home.markers(sid).find((marker) => marker !== markerA);
  const receiptA = home.receipt(sid, generationA);
  const original = fs.writeFileSync;
  const writes = [];
  fs.writeFileSync = (...args) => {
    if (path.resolve(String(args[0])) === receiptA) {
      assert.strictEqual(args[1], "");
      assert.strictEqual(args[2].mode, 0o600);
      assert.strictEqual(args[2].encoding, "utf8");
      assert.strictEqual(args[2].flag === undefined ? "w" : args[2].flag, "w");
      writes.push(receiptA);
    }
    return original(...args);
  };
  let output;
  try { output = await deliver(processA, sid); } finally { fs.writeFileSync = original; }
  assert.deepStrictEqual(writes, [receiptA]);
  assert.deepStrictEqual(output, ["process-a\n"]);
  assert.ok(!fs.existsSync(markerA));
  assert.strictEqual(fs.readFileSync(markerB, "utf8"), "process-b\n");
  assert.deepStrictEqual(home.receipts(sid), [receiptA]);
  assert.ok(fs.statSync(receiptA).isFile());
  if (process.platform !== "win32") assert.strictEqual(fs.statSync(receiptA).mode & 0o777, 0o600);
  assert.strictEqual(fs.readFileSync(receiptA, "utf8"), "");
});

// 바꿔 옮김 원본: test_opencode_ctx_guard.py::test_plugin_nudge_overwrite_preserves_snapshot_marker_for_next_transform
h.test("C11 warn2 가 메모리 칸을 덮어도 snapshot marker 는 다음 주입까지 남고 snapshot 은 정확히 한 번 나간다", async () => {
  const home = ctxHome("nudge overwrite");
  const sid = "ses_warn_snapshot_interference";
  const hooks = home.guard();
  await hooks.event(compactionEnded(sid));
  const staged = home.markers(sid);
  assert.strictEqual(staged.length, 1);
  await hooks.event(stepWith(sid, 155000));
  const first = await deliver(hooks, sid);
  assert.ok(first.length === 1 && first[0].includes("[ctx-warn/강화]"), JSON.stringify(first));
  assert.deepStrictEqual(home.markers(sid), staged);
  assert.deepStrictEqual(home.receipts(sid), []);
  assert.deepStrictEqual(await deliver(hooks, sid), [SNAPSHOT]);
  assert.deepStrictEqual(home.markers(sid), []);
  assert.strictEqual(home.receipts(sid).length, 1);
  assert.deepStrictEqual(await deliver(hooks, sid), []);
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_recompaction_replaces_owned_generation_with_latest_payload
h.test("C12 같은 처리기의 연속 압축은 새 generation 의 최신 출력만 남긴다", async () => {
  const home = ctxHome("recompaction");
  const sid = "ses_latest_snapshot";
  const hooks = home.guard();
  home.behave("log-snapshot", {out: "snapshot-v1\n"});
  await hooks.event(compactionEnded(sid));
  const first = home.markers(sid)[0];
  assert.strictEqual(fs.readFileSync(first, "utf8"), "snapshot-v1\n");
  home.behave("log-snapshot", {out: "snapshot-v2\n"});
  await hooks.event(compactionEnded(sid));
  const latest = home.markers(sid);
  assert.strictEqual(latest.length, 1);
  assert.notStrictEqual(latest[0], first);
  assert.strictEqual(fs.readFileSync(latest[0], "utf8"), "snapshot-v2\n");
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_recompaction_staging_failure_preserves_owned_generation
h.test("C13 다시 압축의 marker 쓰기가 실패하면 옛 marker 소유를 지키고 새 메모리 안내와 함께 정리한다", async () => {
  const home = ctxHome("restage failure");
  const sid = "ses_recompaction_stage_failure";
  const hooks = home.guard();
  home.behave("log-snapshot", {out: "snapshot-v1\n"});
  await hooks.event(compactionEnded(sid));
  const first = home.markers(sid)[0];
  const firstGeneration = path.basename(first).slice(`compact-snapshot.${sid}.`.length);
  home.behave("log-snapshot", {out: "snapshot-v2\n"});
  const original = fs.renameSync;
  let observed = false;
  fs.renameSync = (source, destination) => {
    if (path.basename(String(source)).endsWith(".tmp") && path.dirname(path.resolve(String(destination))) === home.markerDir
      && path.basename(String(destination)).startsWith(`compact-snapshot.${sid}.`)) {
      observed = true;
      throw new Error("synthetic recompaction staging failure");
    }
    return original(source, destination);
  };
  try { await hooks.event(compactionEnded(sid)); } finally { fs.renameSync = original; }
  assert.ok(observed);
  assert.deepStrictEqual(home.markers(sid), [first]);
  assert.deepStrictEqual(home.receipts(sid), []);
  assert.deepStrictEqual(await deliver(hooks, sid), ["snapshot-v2\n"]);
  assert.deepStrictEqual(home.markers(sid), []);
  assert.deepStrictEqual(home.receipts(sid), [home.receipt(sid, firstGeneration)]);
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_late_entry_never_observes_old_while_latest_claim_is_pending
h.test("C14 다른 소비자의 옛 정리 중간에 들어온 소비자는 [latest] 또는 [] 만 본다", async () => {
  const home = ctxHome("late entry");
  const before = "ses_late_entry_before_claim";
  const after = "ses_late_entry_after_claim";
  const beforeLatestGeneration = "20260811T000000001Z-00000000-0000-4000-8000-000000000012";
  writeMarker(home.marker(before, beforeLatestGeneration), "snapshot-latest-before-claim\n", 2);
  const afterLatest = home.marker(after, "20260811T000000001Z-00000000-0000-4000-8000-000000000014");
  writeMarker(afterLatest, "snapshot-latest-after-claim\n", 2);
  const afterClaimed = path.join(home.markerDir, `.${path.basename(afterLatest)}.claimed`);
  fs.linkSync(afterLatest, afterClaimed);
  const hooks = home.guard();
  assert.deepStrictEqual(await deliver(hooks, before), ["snapshot-latest-before-claim\n"]);
  assert.deepStrictEqual(await deliver(hooks, after), [], "차지된 뒤 들어온 소비자가 옛 snapshot 을 실었다");
  assert.deepStrictEqual(home.markers(before), []);
  assert.deepStrictEqual(home.receipts(before), [home.receipt(before, beforeLatestGeneration)]);
  assert.deepStrictEqual(home.markers(after), [afterLatest]);
  assert.deepStrictEqual(home.receipts(after), []);
  assert.strictEqual(fs.readFileSync(afterClaimed, "utf8"), "snapshot-latest-after-claim\n");
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_old_gc_failure_skips_latest_claim_until_retry
h.test("C15 옛 generation 지우기가 실패하면 latest 를 남기고, 풀린 뒤 latest 를 정확히 한 번 싣는다", async () => {
  const home = ctxHome("old gc failure");
  const sid = "ses_snapshot_old_gc_failure";
  const oldMarker = home.marker(sid, "20260811T000000000Z-00000000-0000-4000-8000-000000000031");
  const latestGeneration = "20260811T000000001Z-00000000-0000-4000-8000-000000000032";
  const latestMarker = home.marker(sid, latestGeneration);
  writeMarker(oldMarker, "snapshot-old-blocked-by-eperm\n", 1);
  writeMarker(latestMarker, "snapshot-latest-after-old-gc-retry\n", 2);
  const hooks = home.guard();
  const original = fs.unlinkSync;
  let observed = false;
  fs.unlinkSync = (target) => {
    if (path.resolve(String(target)) === oldMarker) {
      observed = true;
      throw Object.assign(new Error("synthetic old snapshot GC failure"), {code: "EPERM"});
    }
    return original(target);
  };
  let blocked;
  try { blocked = await deliver(hooks, sid); } finally { fs.unlinkSync = original; }
  assert.ok(observed);
  assert.deepStrictEqual(blocked, []);
  assert.deepStrictEqual(home.markers(sid), [oldMarker, latestMarker].sort());
  assert.deepStrictEqual(home.receipts(sid), []);
  assert.deepStrictEqual(fs.readdirSync(home.markerDir).filter((name) => name.endsWith(".claimed")), []);
  assert.deepStrictEqual(await deliver(hooks, sid), ["snapshot-latest-after-old-gc-retry\n"]);
  assert.deepStrictEqual(await deliver(hooks, sid), []);
  assert.deepStrictEqual(home.markers(sid), []);
  assert.deepStrictEqual(home.receipts(sid), [home.receipt(sid, latestGeneration)]);
});

// snapshot 차지 시험 자료(옛·최신 marker 와 고정 차지 자리).
function claimFixture(label, payload = "최신 원문\r\n둘째\r\n") {
  const home = ctxHome(label);
  const sid = "ses_snapshot_claim";
  const old = home.marker(sid, "20260811T000000000Z-00000000-0000-4000-8000-000000000001");
  const source = home.marker(sid, "20260811T000000001Z-00000000-0000-4000-8000-000000000002");
  writeMarker(old, "old\n", 1);
  writeMarker(source, payload, 2);
  return {home, data: {root: home.root, sid, old, source, payload, fence: path.join(home.markerDir, `.${path.basename(source)}.claimed`)}};
}

const CLAIM_IO_SCRIPT = String.raw`
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const m = require("./ctx-guard-core.cjs");
const d = JSON.parse(process.argv[1]);
const native = {link: fs.linkSync, unlink: fs.unlinkSync, read: fs.readFileSync, write: fs.writeFileSync};
const same = (a, b) => path.resolve(String(a)) === path.resolve(b);
const calls = {link: 0, read: 0, cleanup: 0, receipt: 0};
let injected = false;
const fail = (code) => { injected = true; const error = new Error("injected " + code); error.code = code; throw error; };
if (d.scenario === "link_EEXIST") native.link(d.source, d.fence);
fs.linkSync = (source, dest) => {
  calls.link += 1;
  assert.ok(same(source, d.source));
  assert.ok(same(dest, d.fence), "claim must use fixed generation path");
  if (d.scenario === "link_ENOENT") { injected = true; native.unlink(d.source); }
  if (["link_ENOTSUP", "link_EPERM", "link_EXDEV"].includes(d.scenario)) fail(d.scenario.slice(5));
  try { return native.link(source, dest); } catch (error) { injected = true; throw error; }
};
fs.unlinkSync = (target) => {
  if (same(target, d.old) && d.scenario === "old_gc") fail("EACCES");
  if (same(target, d.source) && d.scenario === "source_EACCES") fail("EACCES");
  if (same(target, d.source) && d.scenario === "source_ENOENT") { injected = true; native.unlink(target); }
  if (same(target, d.fence)) { calls.cleanup += 1; if (d.scenario === "cleanup") fail("EACCES"); }
  return native.unlink(target);
};
fs.readFileSync = (target, ...args) => {
  if (same(target, d.fence)) { calls.read += 1; if (d.scenario === "read") fail("EIO"); }
  return native.read(target, ...args);
};
fs.writeFileSync = (target, ...args) => {
  if (path.basename(String(target)).startsWith("compact-snapshot-receipt.")) {
    calls.receipt += 1;
    if (d.scenario === "receipt") fail("EIO");
  }
  return native.write(target, ...args);
};
(async () => {
  const hooks = await m.createCtxGuard({location: {directory: d.root}, session: {get: async ({sessionID: id}) => ({id})}});
  const output = {system: []};
  try { await deliverTo(hooks, d.sid, output); }
  finally { fs.linkSync = native.link; fs.unlinkSync = native.unlink; fs.readFileSync = native.read; fs.writeFileSync = native.write; }
  assert.strictEqual(calls.link, d.scenario === "old_gc" ? 0 : 1);
  if (d.scenario !== "empty") assert.strictEqual(injected, true, "failure override was not reached");
  const delivered = ["cleanup", "receipt"].includes(d.scenario);
  assert.deepStrictEqual(output.system, delivered ? [d.payload] : []);
  const receipts = fs.readdirSync(path.dirname(d.source)).filter((n) => n.startsWith("compact-snapshot-receipt."));
  assert.strictEqual(receipts.length, d.scenario === "cleanup" ? 1 : 0);
  if (d.scenario.startsWith("source_")) {
    assert.strictEqual(calls.read, 0); assert.strictEqual(calls.cleanup, 0); assert.strictEqual(calls.receipt, 0);
    assert.ok(fs.existsSync(d.fence), "source removal failure must preserve the fence");
    assert.strictEqual(fs.existsSync(d.source), d.scenario === "source_EACCES");
  } else if (d.scenario.startsWith("link_")) {
    assert.strictEqual(calls.read, 0); assert.strictEqual(calls.cleanup, 0); assert.strictEqual(calls.receipt, 0);
    assert.strictEqual(fs.existsSync(d.fence), d.scenario === "link_EEXIST");
    assert.strictEqual(fs.existsSync(d.source), d.scenario !== "link_ENOENT");
  } else if (d.scenario === "old_gc") {
    assert.ok(fs.existsSync(d.old)); assert.ok(fs.existsSync(d.source)); assert.ok(!fs.existsSync(d.fence));
  } else {
    assert.ok(!fs.existsSync(d.source));
    assert.strictEqual(fs.existsSync(d.fence), d.scenario === "cleanup");
    assert.strictEqual(calls.read, 1); assert.strictEqual(calls.cleanup, 1);
  }
  const retry = {system: []};
  await deliverTo(hooks, d.sid, retry);
  const retryAllowed = ["old_gc", "link_ENOTSUP", "link_EPERM", "link_EXDEV"].includes(d.scenario);
  assert.deepStrictEqual(retry.system, retryAllowed ? [d.payload] : []);
  if (["source_EACCES", "source_ENOENT", "link_EEXIST"].includes(d.scenario)) assert.ok(fs.existsSync(d.fence));
  console.log(JSON.stringify({scenario: d.scenario}));
})().catch((e) => { console.error(e); process.exitCode = 1; });
`;

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_snapshot_claim_io_failure_matrix(12 사례)
h.test("C16 snapshot 차지의 파일 입출력 실패 표 12 사례는 실패를 삼키되 중복 주입·잘못된 receipt 가 없다", () => {
  for (const scenario of ["old_gc", "link_EEXIST", "link_ENOENT", "link_ENOTSUP", "link_EPERM", "link_EXDEV", "source_EACCES",
    "source_ENOENT", "read", "empty", "cleanup", "receipt"]) {
    const {home, data} = claimFixture(`claim io ${scenario}`, scenario === "empty" ? "" : undefined);
    const out = h.nodeScript(home.lib, CLAIM_IO_SCRIPT, [JSON.stringify({...data, scenario})]);
    assert.strictEqual(JSON.parse(out).scenario, scenario);
  }
});

const CLAIM_CRASH_SCRIPT = String.raw`
const assert = require("node:assert"), fs = require("node:fs"), path = require("node:path");
const m = require("./ctx-guard-core.cjs"), d = JSON.parse(process.argv[1]);
const native = {link: fs.linkSync, unlink: fs.unlinkSync, read: fs.readFileSync};
const same = (a, b) => path.resolve(String(a)) === path.resolve(b);
const crash = () => { console.log(JSON.stringify({crash: d.scenario, source: fs.existsSync(d.source), fence: fs.existsSync(d.fence)})); process.exit(17); };
fs.linkSync = (source, dest) => {
  assert.ok(same(dest, d.fence));
  if (d.scenario === "pre_link") crash();
  const result = native.link(source, dest);
  if (d.scenario === "post_link") crash();
  if (d.scenario === "foreign") fs.writeFileSync(path.join(path.dirname(d.source), "compact-snapshot." + d.sid + ".foreign-generation"), "foreign\r\n");
  return result;
};
fs.unlinkSync = (target) => { const result = native.unlink(target); if (same(target, d.source) && d.scenario === "post_source") crash(); return result; };
fs.readFileSync = (target, ...args) => { const result = native.read(target, ...args); if (same(target, d.fence) && d.scenario === "post_read") crash(); return result; };
(async () => {
  const hooks = await m.createCtxGuard({location: {directory: d.root}, session: {get: async ({sessionID: id}) => ({id, parentID: d.scenario === "child" ? "parent" : undefined})}});
  const other = path.join(path.dirname(d.source), "compact-snapshot.other-session.foreign");
  fs.writeFileSync(other, "other\r\n");
  const otherFence = path.join(path.dirname(other), "." + path.basename(other) + ".claimed");
  native.link(other, otherFence);
  const output = {system: []};
  if (d.scenario === "memory") {
    fs.unlinkSync = native.unlink; fs.linkSync = native.link; fs.readFileSync = native.read;
    fs.unlinkSync(d.old); fs.unlinkSync(d.source);
    await hooks.event({type: "session.compaction.ended", data: {sessionID: d.sid}});
    const foreign = path.join(path.dirname(d.source), "compact-snapshot." + d.sid + ".foreign-generation");
    fs.writeFileSync(foreign, "foreign\r\n");
    let links = 0; fs.linkSync = () => { links += 1; throw new Error("memory must not claim"); };
    await deliverTo(hooks, d.sid, output);
    assert.strictEqual(links, 0); assert.deepStrictEqual(output.system, [d.snapshot]);
    assert.strictEqual(fs.readFileSync(foreign, "utf8"), "foreign\r\n");
  } else {
    await deliverTo(hooks, d.sid, output);
    assert.deepStrictEqual(output.system, d.scenario === "child" ? [] : [d.payload]);
    if (d.scenario === "foreign") assert.strictEqual(native.read(path.join(path.dirname(d.source), "compact-snapshot." + d.sid + ".foreign-generation"), "utf8"), "foreign\r\n");
    if (d.scenario === "child") { assert.ok(fs.existsSync(d.source)); assert.ok(!fs.existsSync(d.fence)); }
  }
  assert.strictEqual(native.read(other, "utf8"), "other\r\n"); assert.strictEqual(native.read(otherFence, "utf8"), "other\r\n");
  console.log(JSON.stringify({scenario: d.scenario, output: output.system}));
})().catch((e) => { console.error(e); process.exitCode = 1; });
`;

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_snapshot_claim_crash_and_owner_matrix(8 사례)
h.test("C17 snapshot 차지 도중 프로세스가 죽어도 다음 소비자가 중복 없이 이어 가고 남의 generation 은 건드리지 않는다", () => {
  for (const scenario of ["pre_link", "post_link", "post_source", "post_read", "other_session", "foreign", "memory", "child"]) {
    const {home, data} = claimFixture(`claim crash ${scenario}`);
    const crashed = ["pre_link", "post_link", "post_source", "post_read"].includes(scenario);
    const out = JSON.parse(h.nodeScript(home.lib, CLAIM_CRASH_SCRIPT, [JSON.stringify({...data, scenario, snapshot: SNAPSHOT})],
      {expect: crashed ? 17 : 0}));
    if (!crashed) continue;
    assert.strictEqual(out.fence, scenario !== "pre_link", scenario);
    assert.strictEqual(out.source, ["pre_link", "post_link"].includes(scenario), scenario);
    assert.deepStrictEqual(home.receipts(data.sid), [], scenario);
    const retry = JSON.parse(h.nodeScript(home.lib, String.raw`
const m = require("./ctx-guard-core.cjs"), d = JSON.parse(process.argv[1]);
(async () => { const hooks = await m.createCtxGuard({location: {directory: d.root}, session: {get: async ({sessionID: id}) => ({id})}});
const out = {system: []}; await deliverTo(hooks, d.sid, out); console.log(JSON.stringify(out.system)); })();
`, [JSON.stringify(data)]));
    assert.deepStrictEqual(retry, scenario === "pre_link" ? [data.payload] : [], scenario);
  }
});

const RACE_SCRIPT = String.raw`
const m = require("./ctx-guard-core.cjs"), fs = require("node:fs"), path = require("node:path");
const {root, sid, consumerID, oldMarker, latestMarker, schedule, rendezvousDir} = JSON.parse(process.argv[1] || "null") || DATA;
const fixed = path.join(path.dirname(latestMarker), "." + path.basename(latestMarker) + ".claimed");
const native = {link: fs.linkSync, unlink: fs.unlinkSync, write: fs.writeFileSync};
const trace = [], linkAttempts = [];
let receiptWrites = 0, wonLatest = false, lostLatest = false;
const same = (a, b) => path.resolve(String(a)) === path.resolve(b);
const observe = (event, extra = {}) => trace.push({event, source: fs.existsSync(latestMarker), fence: fs.existsSync(fixed), ...extra});
const sleep = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
const signal = (name) => native.write(path.join(rendezvousDir, name), "", "utf8");
const wait = (predicate, label) => { const deadline = Date.now() + 5000; while (!predicate()) { if (Date.now() >= deadline) throw new Error("rendezvous timeout: " + label); sleep(10); } };
const exists = (name) => fs.existsSync(path.join(rendezvousDir, name));
const both = (suffix) => fs.readdirSync(rendezvousDir).filter((n) => n.endsWith(suffix)).length === 2;
(async () => {
  const hooks = await m.createCtxGuard({location: {directory: root}, session: {get: async ({sessionID: id}) => ({id})}});
  fs.linkSync = (source, destination) => {
    if (!same(source, latestMarker) || !same(destination, fixed)) throw new Error("claim path differs from fixed generation");
    if (schedule !== "free_run") {
      signal(consumerID + ".ready"); wait(() => both(".ready"), "ready");
      if (consumerID === "consumer-b" && schedule !== "simultaneous") {
        const phase = {fence_held: "linked", source_removed: "source-removed", cleanup: "cleaned"}[schedule];
        wait(() => exists(phase), phase);
      }
    }
    observe("link-api-entry");
    let error = null;
    try { native.link(source, destination); wonLatest = true; linkAttempts.push({ok: true}); }
    catch (e) { lostLatest = true; error = e; linkAttempts.push({code: e.code}); }
    if (schedule !== "free_run") {
      signal(consumerID + ".attempted");
      if (wonLatest) { signal("linked"); if (schedule === "simultaneous" || schedule === "fence_held") wait(() => both(".attempted"), "attempted"); }
    }
    if (error) throw error;
  };
  fs.unlinkSync = (target) => {
    const result = native.unlink(target);
    if (schedule !== "free_run") {
      if (same(target, oldMarker)) signal("old-gc-done");
      if (same(target, latestMarker)) { signal("source-removed"); if (schedule === "source_removed") wait(() => both(".attempted"), "attempted"); }
      if (same(target, fixed)) { signal("cleaned"); if (schedule === "cleanup") wait(() => both(".attempted"), "attempted"); }
    }
    return result;
  };
  fs.writeFileSync = (target, ...args) => {
    const result = native.write(target, ...args);
    if (path.basename(String(target)).startsWith("compact-snapshot-receipt.")) receiptWrites += 1;
    return result;
  };
  if (schedule !== "free_run" && consumerID === "consumer-b") wait(() => exists("old-gc-done"), "old-gc-done");
  const output = {system: []};
  try { await deliverTo(hooks, sid, output); }
  finally { fs.linkSync = native.link; fs.unlinkSync = native.unlink; fs.writeFileSync = native.write; }
  console.log(JSON.stringify({consumerID, wonLatest, lostLatest, linkAttempts, receiptWrites, trace, output: output.system,
    oldExistsAfterTransform: fs.existsSync(oldMarker)}));
})().catch((e) => { console.error(e); process.exitCode = 1; });
`;

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_snapshot_claim_real_process_race_has_one_winner_and_loser_skips_without_receipt
// (일정 5 가지, free_run 은 세 번)
h.test("C18 두 프로세스가 같은 latest 를 다투면 승자는 하나이고 패자는 주입·receipt 없이 건너뛴다", async () => {
  for (const schedule of ["simultaneous", "fence_held", "source_removed", "cleanup", "free_run"]) {
    for (let iteration = 0; iteration < (schedule === "free_run" ? 3 : 1); iteration += 1) {
      const home = ctxHome(`race ${schedule} ${iteration}`);
      const sid = "ses_concurrent_snapshot_consumers";
      const oldMarker = home.marker(sid, "20260811T000000000Z-00000000-0000-4000-8000-000000000001");
      const latestGeneration = "20260811T000000001Z-00000000-0000-4000-8000-000000000002";
      const latestMarker = home.marker(sid, latestGeneration);
      const latestPayload = "최신 원문\r\n둘째\r\n";
      writeMarker(oldMarker, "snapshot-old\n", 1);
      writeMarker(latestMarker, latestPayload, 2);
      const rendezvousDir = h.freshDir("rendezvous");
      const scripts = ["consumer-a", "consumer-b"].map((consumerID) => `const DATA = ${JSON.stringify({root: home.root, sid,
        consumerID, oldMarker, latestMarker, schedule, rendezvousDir})};\n${RACE_SCRIPT}`);
      const results = await h.nodeScriptPair(home.lib, scripts);
      const label = `${schedule}/${iteration}: ${JSON.stringify(results)}`;
      assert.strictEqual(results.filter((row) => row.wonLatest).length, 1, label);
      if (schedule !== "free_run") {
        assert.strictEqual(results.filter((row) => row.lostLatest).length, 1, label);
        assert.strictEqual(results.reduce((sum, row) => sum + row.linkAttempts.length, 0), 2, label);
      }
      const winner = results.find((row) => row.wonLatest);
      const loser = results.find((row) => !row.wonLatest);
      assert.deepStrictEqual(winner.output, [latestPayload], label);
      assert.strictEqual(winner.oldExistsAfterTransform, false, label);
      assert.deepStrictEqual(loser.output, [], label);
      assert.strictEqual(loser.oldExistsAfterTransform, false, label);
      assert.strictEqual(loser.receiptWrites, 0, label);
      assert.strictEqual(winner.receiptWrites, 1, label);
      if (["fence_held", "source_removed", "cleanup"].includes(schedule)) {
        const late = results.find((row) => row.consumerID === "consumer-b");
        const entered = late.trace.find((event) => event.event === "link-api-entry");
        assert.strictEqual(entered.source, schedule === "fence_held", label);
        assert.strictEqual(entered.fence, schedule !== "cleanup", label);
        assert.strictEqual(late.lostLatest, true, label);
      }
      assert.deepStrictEqual(home.markers(sid), [], label);
      assert.deepStrictEqual(fs.readdirSync(home.markerDir).filter((name) => name.endsWith(".claimed")), [], label);
      assert.deepStrictEqual(home.receipts(sid), [home.receipt(sid, latestGeneration)], label);
    }
  }
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_consumer_recovers_latest_after_crash_between_old_gc_and_claim
h.test("C19 옛 정리 직후 죽은 소비자 뒤에도 다음 소비자가 latest 를 한 번 싣는다", async () => {
  const home = ctxHome("preclaim crash");
  const sid = "ses_snapshot_preclaim_crash";
  const latestGeneration = "20260811T000000001Z-00000000-0000-4000-8000-000000000022";
  writeMarker(home.marker(sid, latestGeneration), "snapshot-latest-after-preclaim-crash\n", 2);
  const hooks = home.guard();
  assert.deepStrictEqual(await deliver(hooks, sid), ["snapshot-latest-after-preclaim-crash\n"]);
  assert.deepStrictEqual(await deliver(hooks, sid), []);
  assert.deepStrictEqual(home.markers(sid), []);
  assert.deepStrictEqual(fs.readdirSync(home.markerDir).filter((name) => name.endsWith(".claimed")), []);
  assert.deepStrictEqual(home.receipts(sid), [home.receipt(sid, latestGeneration)]);
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_staging_prunes_receipts_to_latest_eight_without_new_receipt
h.test("C20 marker 쓰기가 성공하면 같은 세션 receipt 만 최신 8개로 줄이고 자기 receipt 는 만들지 않는다", async () => {
  const home = ctxHome("receipt prune");
  const sid = "ses_receipt_gc";
  for (let index = 0; index < 10; index += 1) {
    writeMarker(home.receipt(sid, `g${String(index).padStart(2, "0")}`), "", 100 - index);
  }
  const other = h.writeFile(home.receipt("ses_receipt_gc_other", "g00"), "");
  await home.guard().event(compactionEnded(sid));
  assert.deepStrictEqual(home.receipts(sid).map((file) => file.split(".").pop()),
    Array.from({length: 8}, (_, index) => `g${String(index + 2).padStart(2, "0")}`));
  assert.strictEqual(home.markers(sid).length, 1);
  assert.ok(fs.existsSync(other), "다른 세션 receipt 를 지웠다");
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_receipt_write_failure_does_not_block_in_memory_delivery
h.test("C21 receipt 쓰기 실패는 이미 한 주입과 marker 정리를 되돌리지 않는다", async () => {
  const home = ctxHome("receipt failure");
  const sid = "ses_receipt_io_failure";
  const hooks = home.guard();
  await hooks.event(compactionEnded(sid));
  assert.strictEqual(home.markers(sid).length, 1);
  const original = fs.writeFileSync;
  fs.writeFileSync = (...args) => {
    if (String(args[0]).includes("compact-snapshot-receipt.")) throw new Error("synthetic receipt write failure");
    return original(...args);
  };
  let output;
  try { output = await deliver(hooks, sid); } finally { fs.writeFileSync = original; }
  assert.strictEqual(output.length, 1);
  assert.deepStrictEqual(home.markers(sid), []);
  assert.deepStrictEqual(home.receipts(sid), []);
});

// 바꿔 옮김 원본: test_opencode_ctx_guard.py::test_plugin_snapshot_marker_io_failure_is_fail_soft
h.test("C22 압축 기록 marker 폴더 자리가 파일이어도 이벤트·주입은 예외 없이 메모리 길로 가고 원인 경고를 싣는다", async () => {
  const home = ctxHome("marker io failure");
  h.writeFile(home.markerDir, "directory collision");
  const sid = "ses_marker_io_failure";
  const hooks = home.guard();
  await hooks.event(compactionEnded(sid));
  const output = await deliver(hooks, sid);
  assert.strictEqual(output.length, 2, JSON.stringify(output));
  assert.ok(output[0].startsWith("[ctx-guard] 압축 경계 판정 실패("), output[0]);
  assert.deepStrictEqual(output.slice(1), [SNAPSHOT]);
  assert.deepStrictEqual(await deliver(home.guard(), sid), []);
  assert.ok(fs.statSync(home.markerDir).isFile());
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_child_session_neither_stages_nor_consumes_snapshot_marker,
// test_child_compaction_is_classified_before_any_snapshot_subprocess(바꿔 옮김: 가짜 pm 의 부름 기록으로 확인)
h.test("C23 면제 자식은 marker 를 만들지도 쓰지도 않고 snapshot·checkpoint 를 한 번도 띄우지 않는다", async () => {
  const home = ctxHome("child exempt");
  const preserved = h.writeFile(home.marker("ses_child_keep_marker", "20260811T000000000Z-00000000-0000-4000-8000-000000000000"),
    "must remain");
  const hooks = home.guard({get: async ({sessionID: id}) => ({id, parentID: "ses_parent"})});
  await hooks.event(compactionEnded("ses_child_no_marker"));
  assert.deepStrictEqual(home.markers("ses_child_no_marker"), []);
  assert.deepStrictEqual(await deliver(hooks, "ses_child_keep_marker"), []);
  assert.strictEqual(fs.readFileSync(preserved, "utf8"), "must remain");
  assert.deepStrictEqual(home.calls(), [], "자식 압축이 엔진을 띄웠다");
});

// 바꿔 옮김 원본: test_opencode_ctx_guard.py::test_create_compaction_checkpoint_passes_boundary_and_post_phase,
// test_t0953_compaction_snapshot_uses_session_id_and_stages_failure_reason, test_t0934_pm_log_spawn_once_options_and_raw_payload
h.test("C24 pm log snapshot·checkpoint 는 홈의 pm 을 한 번 띄우고 인자·옵션을 지키며 실패 사유를 싣는다", () => {
  const home = h.bareHome("pm log spawn");
  const m = home.load("ctx-guard-core.cjs");
  const root = home.root;
  const raw = "원문\r\n둘째\r\n";
  for (const platform of ["linux", "win32"]) {
    for (const capture of [true, false]) {
      for (const outcome of ["success", "rc", "missing", "timeout", "null", "throw"]) {
        const calls = [];
        const argv = capture ? ["snapshot", "--session-id", "ses with space"] : ["checkpoint", "--trigger", "compaction", "--phase", "post"];
        const expected = {success: {status: 0, stdout: raw, stderr: ""}, rc: {status: 7, stdout: "", stderr: "engine rc"},
          missing: {status: null, error: {code: "ENOENT", message: "missing"}},
          timeout: {status: null, error: {code: "ETIMEDOUT", message: "timeout"}}, null: null}[outcome];
        const fake = (command, args, options) => {
          calls.push(command);
          assert.strictEqual(command, h.binaryPath(root, platform));
          assert.deepStrictEqual(args, ["--home", root, "log", ...argv]);
          assert.deepStrictEqual(options, {cwd: root, encoding: "utf8", maxBuffer: 32768,
            stdio: capture ? ["ignore", "pipe", "ignore"] : ["ignore", "ignore", "ignore"]});
          if (outcome === "throw") throw new Error("engine throw");
          return expected;
        };
        if (outcome === "throw") assert.throws(() => m.runPmLog(root, argv, {capture, platform}, fake), /engine throw/);
        else assert.strictEqual(m.runPmLog(root, argv, {capture, platform}, fake), expected);
        assert.strictEqual(calls.length, 1);
      }
    }
  }
  const seen = [];
  m.createCompactionCheckpoint(root, " SID ", " boundary ", (command, args, options) => {
    seen.push({command, args, options});
    return {status: 9};
  });
  assert.strictEqual(seen.length, 1);
  assert.deepStrictEqual(seen[0].args, ["--home", root, "log", "checkpoint", "--trigger", "compaction", "--phase", "post",
    "--session-id", "SID", "--boundary-id", "boundary"]);
  assert.ok(!("timeout" in seen[0].options) && !seen[0].args.includes("--cwd"));
  assert.deepStrictEqual(seen[0].options.stdio, ["ignore", "ignore", "ignore"]);
  const snapshots = [];
  const snapshotWith = (result) => m.buildCompactionSnapshot(root, "ses_x", (command, args, options) => {
    snapshots.push({args, options});
    return result;
  });
  assert.deepStrictEqual(snapshotWith({status: 0, stdout: raw, stderr: ""}), {ok: true, text: raw});
  assert.deepStrictEqual(snapshots[0].args, ["--home", root, "log", "snapshot", "--session-id", "ses_x"]);
  assert.deepStrictEqual(snapshots[0].options.stdio, ["ignore", "pipe", "pipe"]);
  const prefix = "[ctx-checkpoint] 압축 기록 실패: ";
  const failures = [
    [{status: 1, stdout: "", stderr: "a\n[pm-snapshot] 세션 task 미해소: 이 세션이 연 task 없음 (세션 ses_x). 재주입 생략.\n"},
      "[pm-snapshot] 세션 task 미해소: 이 세션이 연 task 없음 (세션 ses_x). 재주입 생략."],
    [{status: null, error: {code: "ENOENT", message: "spawnSync pm ENOENT"}}, "pm log 실행 불가(ENOENT: spawnSync pm ENOENT)"],
    [{status: null, signal: "SIGTERM", error: {code: "ENOBUFS", message: "spawnSync pm ENOBUFS"}, stdout: "xx", stderr: ""},
      "pm log 실행 불가(ENOBUFS: spawnSync pm ENOBUFS)"],
    [{status: 3, stdout: "", stderr: ""}, "pm log status=3"],
    [{status: 0, stdout: "", stderr: ""}, "pm log status=0"],
    [null, "pm log status=null"],
  ];
  for (const [result, reason] of failures) assert.deepStrictEqual(snapshotWith(result), {ok: false, text: prefix + reason});
});

// 옮김 원본: test_opencode_ctx_guard.py::test_t007_fixture_payload_bytes_and_marker_consumption
h.test("C25 marker 원문(LF·CRLF)은 바이트 그대로 한 번 실리고 marker 는 지워진다", async () => {
  for (const [label, payload] of [["lf", "원문\n둘째\n"], ["crlf", "원문\r\n둘째\r\n"]]) {
    const home = ctxHome(`t007 ${label}`);
    const marker = h.writeFile(home.marker(label, "20260811T000000000Z-00000000-0000-4000-8000-000000000099"), payload);
    assert.deepStrictEqual(fs.readFileSync(marker), Buffer.from(payload, "utf8"));
    const hooks = home.ctx.createCtxGuard({location: {directory: home.root}, session: {get: async ({sessionID: id}) => ({id})}});
    assert.deepStrictEqual(await deliver(hooks, label), [payload]);
    assert.ok(!fs.existsSync(marker));
  }
});

// 옮김 원본: test_opencode_ctx_guard.py::test_compaction_boundary_id_remains_unique_after_plugin_restart
h.test("C26 같은 세션·같은 시각에도 다시 불러온 모듈의 압축 경계 ID 는 다르다", () => {
  const home = h.bareHome("boundary restart");
  const modulePath = path.join(home.lib, "ctx-guard-core.cjs");
  const RealDate = Date;
  global.Date = class extends RealDate { constructor() { super("2026-08-11T00:00:00.000Z"); } };
  const first = require(modulePath).createCompactionBoundaryID("same-session");
  delete require.cache[modulePath];
  const second = require(modulePath).createCompactionBoundaryID("same-session");
  global.Date = RealDate;
  assert.match(first, /^opencode-\d{8}T\d{6}\d{3}Z-[0-9a-f-]{36}-same-session$/);
  assert.notStrictEqual(first, second);
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_stages_compacted_notice_after_child_lookup_before_event_hook_settles
h.test("C27 기다리지 않은 압축 이벤트의 안내도 다음 context 훅이 싣고, 자식 판정이 snapshot 보다 먼저다", async () => {
  const home = ctxHome("unawaited compaction");
  const source = fs.readFileSync(path.join(home.lib, "ctx-guard-core.cjs"), "utf8");
  assert.ok(source.includes("for await (const value of events) void guard.event(value);"));
  const branch = source.indexOf("async function compacted(sessionID)");
  const childCheck = source.indexOf('if ((await sessionOwner(sessionID)) !== "main") return;', branch);
  const snapshot = source.indexOf("buildCompactionSnapshot(root, sessionID)", branch);
  assert.ok(branch >= 0 && childCheck > branch && childCheck < snapshot, "자식 판정 전에 snapshot 을 띄운다");
  const hooks = home.guard();
  const pending = hooks.event(compactionEnded("ses_unawaited_compacted"));
  await new Promise((resolve) => setImmediate(resolve));
  const output = await deliver(hooks, "ses_unawaited_compacted");
  assert.ok(output.length === 1 && output[0].includes("## PM 정체성 (compaction 복구)"), JSON.stringify(output));
  await pending;
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_cycle_epoch_rejects_old_message_after_compaction_reset
h.test("C28 세션 조회를 기다리는 동안 압축이 끼면 옛 관측은 새 사이클 상태를 덮지 않는다", async () => {
  const home = ctxHome("cycle epoch");
  const sid = "ses_cycle_epoch";
  let resolveLookup;
  const hooks = home.guard({get: () => new Promise((resolve) => { resolveLookup = resolve; })});
  const oldMessage = hooks.event(stepWith(sid, 145000));
  assert.strictEqual(typeof resolveLookup, "function");
  const compacted = hooks.event(compactionEnded(sid));
  resolveLookup({id: sid});
  await Promise.all([oldMessage, compacted]);
  const output = await deliver(hooks, sid);
  assert.ok(output.length === 1 && output[0].includes("## PM 정체성 (compaction 복구)"), JSON.stringify(output));
  await hooks.event(stepWith(sid, 145000));
  const fresh = await deliver(hooks, sid);
  assert.ok(fresh.length === 1 && fresh[0].includes("[ctx-warn]"), JSON.stringify(fresh));
});

// 옮김 원본: test_opencode_ctx_guard.py::test_plugin_attributes_pending_nudge_to_sid_captured_before_await
h.test("C29 조회 완료 차례가 뒤집혀도 대기 안내는 이벤트 진입 때 잡은 세션에 붙는다", async () => {
  const home = ctxHome("sid race");
  const resolvers = new Map();
  const hooks = home.guard({get: ({sessionID: id}) => new Promise((resolve) => resolvers.set(id, resolve))});
  const first = hooks.event(stepWith("ses_race_first", 145000));
  const second = hooks.event(stepWith("ses_race_second", 155000));
  assert.ok(resolvers.has("ses_race_first") && resolvers.has("ses_race_second"));
  resolvers.get("ses_race_second")({id: "ses_race_second"});
  await second;
  resolvers.get("ses_race_first")({id: "ses_race_first"});
  await first;
  const firstOut = await deliver(hooks, "ses_race_first");
  const secondOut = await deliver(hooks, "ses_race_second");
  assert.ok(firstOut.length === 1 && firstOut[0].includes("[ctx-warn] "), JSON.stringify(firstOut));
  assert.ok(secondOut.length === 1 && secondOut[0].includes("[ctx-warn/강화]"), JSON.stringify(secondOut));
});

// 바꿔 옮김 원본: test_opencode_ctx_guard.py::test_plugin_keeps_pending_nudge_per_session_and_exempts_child_injection
h.test("C30 메인 세션 안내는 자식 주입이 쓰지 않고 그 메인 호출에 한 번만 간다", async () => {
  const home = ctxHome("main child warn");
  const hooks = home.guard({get: async ({sessionID: id}) => ({id, ...(id === "ses_child_warn" ? {parentID: "ses_main_warn"} : {})})});
  await hooks.event(stepWith("ses_main_warn", 145000));
  assert.deepStrictEqual(await deliver(hooks, "ses_child_warn"), []);
  const main = await deliver(hooks, "ses_main_warn");
  assert.ok(main.length === 1 && main[0].includes("[ctx-warn]") && main[0].includes("pm log checkpoint"), JSON.stringify(main));
  assert.deepStrictEqual(await deliver(hooks, "ses_main_warn"), []);
  await hooks.event(stepWith("ses_child_warn", 145000));
  assert.deepStrictEqual(await deliver(hooks, "ses_child_warn"), []);
});

h.run();
