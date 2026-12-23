// 실제 pm 을 둔 홈에서 출하 플러그인을 돌린다(엔진 판정·안내 글을 그대로 싣는지, 실패를 막는지). PATH 의 pm 은 실제 pm 에
// 넘기는 가짜 pm 이라 부름이 기록된다. 기대 안내 글은 같은 홈의 실제 pm 에 다른 세션으로 물어 받는다.
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const childProcess = require("node:child_process");
const h = require("./harness.cjs");
const {attempt, compactionEnded, contextEvent, deliver, deliverTo, fakeContext, observe, promptEvent, sessionStub, setupPlugin,
  stepEnded, stepStarted, systemTexts, toolEvent} = require("./context.cjs");

const SNAPSHOT = "## PM 정체성 (compaction 복구)\n- task: main\n";

// 엔진의 ctx 판정(다른 세션으로 물음) — 플러그인이 같은 글을 싣는지 견준다.
function engineContext(home, tokens, {model = null, session} = {}) {
  const asked = h.realPm(home.root, ["board", "hook-context", "--harness", "opencode", "--session", session || `probe-${tokens}`],
    JSON.stringify({version: 1, tokens, model, main_thread: true, boundary: null}));
  assert.strictEqual(asked.status, 0, asked.stderr);
  return JSON.parse(asked.stdout);
}

function spySpawn() {
  const realSpawn = childProcess.spawnSync;
  const spawned = [];
  childProcess.spawnSync = (command, args, options) => {
    spawned.push({command, args: [...args], input: options && typeof options.input === "string" ? options.input : null});
    return realSpawn(command, args, options);
  };
  return spawned;
}

function leases(home, change) {
  const data = JSON.parse(fs.readFileSync(home.leases, "utf8"));
  change(data);
  fs.writeFileSync(home.leases, JSON.stringify(data));
}

// Python `_t0931_guard_owner` 와 같은 소유 꼴(own·foreign·idle·readonly·no-task).
function guardOwner(home, mode) {
  leases(home, (data) => {
    const row = data.leases[0];
    data.tasks.push({name: "t2"});
    data.sessions.push(h.pmRow(9, "t2", "F"));
    if (mode === "foreign") row.session = "t2";
    else if (mode === "idle") Object.assign(row, {state: "idle", session: ""});
    else if (mode === "readonly") Object.assign(row, {role: "readonly", session: ""});
  });
}

const boundaryOf = (home, directory) => home.load("git-check-core.cjs").createToolBoundary({root: home.root, directory,
  session: sessionStub(), contextFor: () => null, acceptContext: async () => {}});

// 바꿔 옮김 원본: test_git_check_guard.py::test_opencode_plugin_rejects_destructive_slot_git_through_the_real_board
h.test("E1 손 git 슬롯 지우기는 실제 엔진이 막고 목록 보기는 통과한다", async () => {
  const home = h.engineHome("destructive slot", {sessions: ["S"], topology: true});
  const boundary = boundaryOf(home, home.slot);
  await assert.rejects(
    boundary.before({tool: "shell", sessionID: "S", input: {command: "git worktree remove ../code_2", workdir: home.slot}}),
    /\[git-check\/deny\] 다른 명령으로 같은 일을 하지 마라\. 여기서 멈추고 사용자에게 물어라\.\n사용자에게 슬롯 제거 승인을 묻고[^\n]*\n거부한 호출: [^\n]*손 git 슬롯 지우기/,
  );
  await boundary.before({tool: "shell", sessionID: "S", input: {command: "git worktree list", workdir: home.slot}});
  assert.strictEqual(home.calls().length, 2);
});

// 바꿔 옮김 원본: test_git_check_guard.py::test_opencode_prompt_grant_and_tool_input_guard
h.test("E2 허용 줄은 사용자 프롬프트에서만 기록되고, 도구 입력의 허용 기록 쓰기·허용 줄은 실제 엔진이 막는다", async () => {
  const home = h.engineHome("prompt grant", {sessions: ["S"], topology: true});
  const m = home.load("git-check-core.cjs");
  const recorded = [];
  const plugin = fakeContext({directory: home.slot});
  await m.makeGitCheckPlugin(async (_root, sessionID, cwd, prompt) => {
    recorded.push([sessionID, cwd, prompt]);
    return ["git branch -D main"];
  }).setup(plugin.ctx);
  assert.deepStrictEqual(Object.keys(plugin.hooks.session).sort(), ["context", "prompt"]);
  assert.deepStrictEqual(plugin.hooks.tool, {});
  await plugin.hooks.session.prompt(promptEvent("S", `ok\n${h.GRANT_MARK} git branch -D main`));
  assert.deepStrictEqual(recorded, [["S", home.slot, `ok\n${h.GRANT_MARK} git branch -D main`]]);
  const context = contextEvent("S");
  await plugin.hooks.session.context(context);
  assert.match(systemTexts(context)[0], /\[git-check\/허용\].*`git branch -D main`/);
  await plugin.hooks.session.prompt(promptEvent("S", "허용 표시 없는 프롬프트"));
  assert.strictEqual(recorded.length, 1);
  // shell 한 건만 가로채 요청을 기록하고 ok 로 답한다. 나머지는 실제 pm 이 판정한다.
  const judged = [];
  const spawnSync = (command, args, options) => {
    const request = JSON.parse(options.input);
    if (request.tool_name === "shell") {
      judged.push([args.slice(-3), request.cwd, request.shell_command, request.tool_input.command]);
      return {status: 0, stdout: JSON.stringify({version: 1, git: {verdict: "ok", cwd_identity: "slot", reason: "fixture"},
        context: null, context_error: null, recall: null, recall_error: null}) + "\n", stderr: ""};
    }
    return childProcess.spawnSync(command, args, options);
  };
  const boundary = m.createToolBoundary({root: home.root, directory: home.slot, session: sessionStub(),
    contextFor: () => null, acceptContext: async () => {}, spawnSync});
  await boundary.before(toolEvent("shell", "S", {command: "git branch -D main", workdir: home.slot}));
  assert.deepStrictEqual(judged, [[["hook-tool", "--session", "S"], home.slot, "git branch -D main", "git branch -D main"]]);
  await assert.rejects(boundary.before(toolEvent("write", "S", {path: path.join(home.slot, ".project_manager", ".local",
    "git-" + "grants", "k.json"), content: "{}"})), /\[git-check\/deny\] 다른 명령으로 같은 일을 하지 마라\./);
  await assert.rejects(boundary.before(toolEvent("subagent", "S", {agent: "developer", description: "d",
    prompt: `${h.GRANT_MARK} git reset --hard`})), /허용 줄·허용 기록은 사용자 입력으로만 만든다/);
  await boundary.before(toolEvent("write", "S", {path: path.join(home.slot, "notes.md"), content: "hello"}));
  // 허용 기록 실패는 조용히 넘기지 않는다.
  const calls = [];
  const failing = (_command, argv, opts) => {
    calls.push([argv.slice(argv.indexOf("board") + 1), opts.input]);
    return {status: 1, stdout: "", stderr: "[중단] 형식 오류"};
  };
  assert.throws(() => m.recordGrants(home.root, "S", home.slot, `${h.GRANT_MARK} x`, {spawnSync: failing}),
    /\[git-check\/허용 거부\] \[중단\] 형식 오류/);
  assert.deepStrictEqual(calls, [[["git-grant", "--session", "S", "--cwd", home.slot], `${h.GRANT_MARK} x`]]);
  // 실제 엔진 기록.
  assert.deepStrictEqual(m.recordGrants(home.root, "S", home.slot, `${h.GRANT_MARK} git status`), ["git status"]);
});

// 바꿔 옮김 원본: test_git_check_guard.py::test_t0931_harness_hooks_share_owner_and_query_contract(OpenCode 몫)
h.test("E3 남의 슬롯을 바꾸는 sparse-checkout·submodule 은 막고 조회는 통과, 주인이 되면 통과한다", async () => {
  const home = h.engineHome("t0931 owner", {sessions: ["S"], topology: true});
  guardOwner(home, "foreign");
  const boundary = boundaryOf(home, home.slot);
  const run = (command) => boundary.before({tool: "shell", sessionID: "S", input: {command, workdir: home.slot}});
  for (const command of ["git sparse-checkout set src", "git submodule --quiet update -- status"]) {
    await assert.rejects(run(command), /git-check\/deny/, command);
  }
  for (const command of ["git sparse-checkout list", "git submodule"]) await run(command);
  leases(home, (data) => Object.assign(data.leases[0], {session: "t1", role: "work", state: "leased"}));
  await run("git sparse-checkout add src");
});

// 바꿔 옮김 원본: test_git_check_guard.py::test_t0931_foreach_payload_help_harness_hooks(OpenCode 몫, -h·--help × 소유 다섯)
h.test("E4 submodule foreach 의 도움말 인자는 주인만 통과하고 git 자체 도움말은 늘 통과한다", async () => {
  const home = h.engineHome("t0931 foreach", {sessions: ["S"], topology: true});
  const original = fs.readFileSync(home.leases, "utf8");
  const boundary = boundaryOf(home, home.slot);
  for (const helpArg of ["-h", "--help"]) {
    for (const mode of ["own", "foreign", "idle", "readonly", "no-task"]) {
      fs.writeFileSync(home.leases, original);
      guardOwner(home, mode);
      const session = mode === "no-task" ? "missing" : "S";
      for (const [text, denied] of [[`git submodule foreach printf %s ${helpArg}`, mode !== "own"],
        ["git submodule foreach --help", false]]) {
        const row = await attempt(boundary.before, session, "shell", {command: text, workdir: home.slot});
        assert.strictEqual(!row.ran && /git-check\/deny/.test(row.error), denied, `${helpArg}/${mode}/${text}: ${row.error}`);
        if (!denied) assert.ok(row.ran, `${helpArg}/${mode}/${text}: ${row.error}`);
      }
    }
  }
});

// 바꿔 옮김 원본: test_s10_opencode_boundary.py::test_native_context_policy_and_delivery
h.test("E5 ctx 안내는 엔진 판정 그대로: warn2·final 독립, 0 은 다시 켜지 않음, 재시작·다른 처리기 억제, 기록 없음 알림 한 번", async () => {
  const home = h.engineHome("native policy");
  const warn2 = engineContext(home, 156000).guidance;
  const final = engineContext(home, 190000).guidance;
  assert.ok(warn2 && final && warn2 !== final);
  const ctx = home.load("ctx-guard-core.cjs");
  const make = () => ctx.createCtxGuard({location: {directory: home.root}, session: sessionStub()});
  const hooks = make();
  const sid = "ses_policy";
  await observe(hooks, sid, 156000);
  assert.deepStrictEqual(await deliver(hooks, sid), [warn2]);
  assert.deepStrictEqual(await deliver(hooks, sid), []);
  await observe(hooks, sid, 190000);
  assert.deepStrictEqual(await deliver(hooks, sid), [final], "warn2 출력이 final 을 써 버렸다");
  await observe(hooks, sid, 0);
  await observe(hooks, sid, 190000);
  assert.deepStrictEqual(await deliver(hooks, sid), [], "미측정 0 이 구간을 다시 켰다");
  await observe(hooks, sid, 4000);
  await observe(hooks, sid, 156000);
  assert.deepStrictEqual(await deliver(hooks, sid), [warn2], "양수 ok 관측이 구간을 다시 켜지 않았다");
  const restarted = make();
  await observe(restarted, sid, 156000);
  assert.deepStrictEqual(await deliver(restarted, sid), [], "재시작이 같은 세션 구간을 다시 냈다");
  const budget = path.join(home.root, ".project_manager", ".local", "ctx-budget.json");
  const saved = fs.readFileSync(budget);
  fs.unlinkSync(budget);
  await observe(hooks, "ses_notice", 150000);
  await observe(hooks, "ses_notice", 150000);
  const notice = await deliver(hooks, "ses_notice");
  assert.strictEqual(notice.length, 1, JSON.stringify(notice));
  assert.ok(notice[0].startsWith("[ctx-budget] ") && notice[0].includes("압축 한도 기록이 없습니다"), notice[0]);
  fs.writeFileSync(budget, saved);
  const other = make();
  await observe(other, sid, 156000);
  assert.deepStrictEqual(await deliver(other, sid), [], "다른 처리기가 같은 세션 구간을 다시 냈다");
});

// 바꿔 옮김 원본: test_ctx_continuity_guidance.py::test_opencode_consumes_pm_log_guidance_verbatim,
// test_t0934_guidance_execution_real_runtime_and_raw_utf8
h.test("E6 엔진 안내·snapshot 원문을 바이트 그대로 받고, pm 을 띄우지 못하면 원인 있는 오류와 실패 신호를 낸다", async () => {
  const home = h.engineHome("verbatim");
  const expected = engineContext(home, 150000).guidance;
  assert.ok(expected.includes("압축은 자동"), expected);
  const git = home.load("git-check-core.cjs");
  const ctx = home.load("ctx-guard-core.cjs");
  const decision = git.runHookContext(home.root, {session: "ses_t0934", tokens: 150000, model: null, main_thread: true,
    boundary: null});
  assert.strictEqual(decision.guidance, expected);
  const hooks = ctx.createCtxGuard({location: {directory: home.root}, session: sessionStub()});
  await hooks.event(stepEnded("ses_verbatim", {input: 150000}));
  assert.deepStrictEqual(await deliver(hooks, "ses_verbatim"), [expected]);
  const payload = "원문 안내\r\n둘째 줄\r\n";
  home.behave("log-snapshot", {out: payload});
  assert.deepStrictEqual(ctx.buildCompactionSnapshot(home.root, "ses_t0934"), {ok: true, text: payload});
  assert.deepStrictEqual(home.calls().slice(-1), [["--home", home.root, "log", "snapshot", "--session-id", "ses_t0934"]]);
  fs.renameSync(home.pm, `${home.pm}.moved`);
  const failed = ctx.buildCompactionSnapshot(home.root, "ses_t0934");
  assert.strictEqual(failed.ok, false);
  assert.strictEqual(failed.text, "[ctx-checkpoint] 압축 기록 실패: pm log 실행 불가(ENOENT: spawnSync pm ENOENT)");
  assert.throws(() => git.runHookContext(home.root, {session: "ses_t0934_b", tokens: 150000, model: null, main_thread: true,
    boundary: null}), (error) => error.message === "pm board 실행 불가(spawnSync pm ENOENT)" || assert.fail(error.message));
});

// 바꿔 옮김 원본: test_opencode_ctx_guard.py::test_js_warn2_level_and_guidance
h.test("E7 구간 넷(ok·warn·warn2·마지막)과 안내 글은 엔진 판정 그대로 실린다", async () => {
  const home = h.engineHome("levels");
  const ctx = home.load("ctx-guard-core.cjs");
  const hooks = ctx.createCtxGuard({location: {directory: home.root}, session: sessionStub()});
  const cases = [["ses_ok", 138000, "ok"], ["ses_warn", 153000, "warn"], ["ses_warn2", 154000, "warn2"],
    ["ses_warn2_upper", 158000, "warn2"], ["ses_final", 160000, null]];
  const delivered = {};
  for (const [sessionID, input, level] of cases) {
    const engine = engineContext(home, input, {session: `probe-${sessionID}`});
    // 80% 이상의 마지막 구간 이름은 엔진 소관이다(warn2 가 아니고 안내를 낸다).
    if (level) assert.strictEqual(engine.level, level, sessionID);
    else assert.ok(engine.emit && !["ok", "warn", "warn2"].includes(engine.level), JSON.stringify(engine));
    await hooks.event(stepEnded(sessionID, {input}));
    delivered[sessionID] = await deliver(hooks, sessionID);
    assert.deepStrictEqual(delivered[sessionID], engine.emit ? [engine.guidance] : [], sessionID);
  }
  assert.deepStrictEqual(delivered.ses_ok, []);
  assert.notStrictEqual(delivered.ses_warn2[0], delivered.ses_warn[0], "2단 글이 1단과 같다");
});

// 바꿔 옮김 원본: test_opencode_ctx_guard.py::test_t0943_plugin_recorded_model_nudges_other_model_warns,
// test_t0943_plugin_missing_record_tells_the_model
h.test("E8 기록에 있는 모델이면 안내만, 다른 모델이면 한도 기록 알림을 먼저 한 번, 기록이 없으면 알림만 싣는다", async () => {
  const run = async (home, provider, sessionID, input) => {
    const ctx = home.load("ctx-guard-core.cjs");
    const hooks = ctx.createCtxGuard({location: {directory: home.root}, session: sessionStub()});
    for (let step = 0; step < 2; step += 1) {
      await hooks.event(stepStarted(sessionID, provider, h.FIXTURE_MODEL));
      await hooks.event(stepEnded(sessionID, {input}));
    }
    return deliver(hooks, sessionID);
  };
  const home = h.engineHome("t0943");
  const same = await run(home, "ollama", "t0943-same", 150000);
  assert.strictEqual(same.length, 1, JSON.stringify(same));
  assert.ok(same[0].startsWith("[ctx-warn] 컨텍스트 사용 75%"), same[0]);
  const other = await run(home, "openrouter", "t0943-other", 150000);
  assert.strictEqual(other.length, 2, JSON.stringify(other));
  assert.ok(other[0].startsWith("[ctx-budget] ") && other[0].includes("모델이 바뀌었습니다")
    && other[0].includes(`openrouter/${h.FIXTURE_MODEL}`), other[0]);
  assert.ok(other[1].startsWith("[ctx-warn] 컨텍스트 사용 75%"), other[1]);
  const missing = await run(h.engineHome("t0943 no record", {budget: false}), "ollama", "t0943", 190000);
  assert.strictEqual(missing.length, 1, JSON.stringify(missing));
  assert.ok(missing[0].startsWith("[ctx-budget] ") && missing[0].includes("압축 한도 기록이 없습니다"), missing[0]);
});

// 바꿔 옮김 원본: test_pm_principles.py::test_opencode_principle_recall_core_fires_suppresses_and_resets_on_compaction
h.test("E9 원칙 recall 은 한 번 싣고 같은 세션에서는 억제되며 압축 경계 뒤 다시 싣는다", async () => {
  const home = h.engineHome("recall cycle",
    {principles: "#### 번들\n- `[shell: git\\s+push]` 다시 켜기 사이클 확인용 규칙 본문.\n"});
  const ctx = home.load("ctx-guard-core.cjs");
  const sessionID = "reset-cycle-session";
  const make = () => ctx.createCtxGuard({location: {directory: home.root}, session: sessionStub()});
  const fireCount = async () => {
    const instance = make();
    await instance.before(toolEvent("shell", sessionID, {command: "git push"}));
    return (await deliver(instance, sessionID)).filter((text) => text.includes("다시 켜기 사이클 확인용 규칙 본문")).length;
  };
  assert.strictEqual(await fireCount(), 1, "처음 싣기 실패");
  assert.strictEqual(await fireCount(), 0, "같은 세션 다시 부름이 억제되지 않음");
  await make().event(compactionEnded(sessionID));
  assert.strictEqual(await fireCount(), 1, "압축 끝 다시 켜기 뒤 다시 싣지 않음");
});

// 바꿔 옮김 원본: test_pm_principles.py::test_opencode_principle_recall_core_surfaces_broken_registry_warning
h.test("E10 원칙 기록이 깨졌으면 도구 호출은 통과하고 파손 경고를 시스템 문구에 싣는다", async () => {
  const home = h.engineHome("broken registry", {principles: "#### 번들\n- `[shell: (unclosed]` 파손 항목.\n"});
  const instance = home.load("ctx-guard-core.cjs").createCtxGuard({location: {directory: home.root}, session: sessionStub()});
  await instance.before(toolEvent("shell", "broken-registry-session", {command: "ls -la"}));
  const delivered = await deliver(instance, "broken-registry-session");
  assert.strictEqual(delivered.length, 1, JSON.stringify(delivered));
  assert.ok(delivered[0].includes("[principle-recall]") && delivered[0].includes("파손"), delivered[0]);
});

// 바꿔 옮김 원본: test_s10_opencode_boundary.py::test_plugin_process_runs_get_results_after_idle_gap
h.test("E11 위임 채널·원칙 recall·snapshot·checkpoint 도 오래 쉰 뒤(시간 상한 결함 조건) 결과를 얻는다", async () => {
  const home = h.engineHome("idle gap", {sessions: ["ses_idle"], conf: "delegate.enabled=false\n", topology: true,
    principles: "#### 번들\n- `[prompt: release]` 릴리즈 확인 규칙 본문.\n"});
  let skew = 0;
  let lastEnd = null;
  const realSpawn = childProcess.spawnSync;
  childProcess.spawnSync = (command, args, options) => {
    if (options && options.timeout && lastEnd !== null && Date.now() + skew - lastEnd >= options.timeout) {
      lastEnd = Date.now() + skew;
      return {status: null, signal: "SIGTERM", stdout: "", stderr: "", error: Object.assign(new Error("ETIMEDOUT"), {code: "ETIMEDOUT"})};
    }
    const result = realSpawn(command, args, options);
    lastEnd = Date.now() + skew;
    return result;
  };
  const idle = (ms) => { skew += ms; };
  const delegation = await setupPlugin(home.load("delegate-channel-core.cjs").DelegateChannelPlugin, {directory: home.root});
  const task = {agent: "developer", description: "d", prompt: "p"};
  for (let round = 0; round < 2; round += 1) {
    const row = await attempt(delegation.tool["execute.before"], "ses_idle", "subagent", task);
    assert.ok(!row.ran && row.error.startsWith("[delegate-channel/deny] "), row.error);
    idle(11000);
  }
  assert.deepStrictEqual(await deliver(delegation.session, "ses_idle"), []);
  const recaller = await setupPlugin(home.load("principle-recall-core.cjs").PrincipleRecallPlugin, {directory: home.root});
  idle(11000);
  await recaller.session.prompt(promptEvent("ses_idle", "release now"));
  assert.ok((await deliver(recaller.session, "ses_idle")).some((text) => text.includes("릴리즈 확인 규칙 본문")));
  idle(4000);
  const ctx = home.load("ctx-guard-core.cjs");
  const snapshot = ctx.buildCompactionSnapshot(home.root, "ses_idle");
  assert.strictEqual(snapshot.ok, true, snapshot.text);
  idle(6000);
  ctx.createCompactionCheckpoint(home.root, "ses_idle", "boundary-idle");
  assert.deepStrictEqual(home.calls().map((args) => args.slice(2, 4).join(" ")),
    ["hook opencode", "hook opencode", "principles judge-recall", "log snapshot", "log checkpoint"]);
});

// 바꿔 옮김 원본: test_s10_opencode_boundary.py::test_snapshot_generation_and_receipt_preserved
h.test("E12 압축 한 번 = ctx 판정·snapshot·checkpoint 각 한 번, 같은 경계 ID, CRLF 원문, generation·receipt 보존", async () => {
  const home = h.engineHome("snapshot generation");
  const payload = "## PM 정체성 (compaction 복구)\r\n- task: main\r\n";
  home.behave("log-snapshot", {out: payload});
  home.behave("log-checkpoint", {silent: ""});
  const spawned = spySpawn();
  const ctx = home.load("ctx-guard-core.cjs");
  const markers = path.join(home.root, ...h.MARKER_DIR_PARTS);
  const listing = (prefix) => fs.readdirSync(markers).filter((name) => name.startsWith(prefix)).sort();
  const sid = "ses_snap";
  const hooks = ctx.createCtxGuard({location: {directory: home.root}, session: sessionStub()});
  await hooks.event(compactionEnded(sid));
  const launched = home.calls().map((args) => args.slice(2, 4).join(" "));
  assert.deepStrictEqual(launched, ["board hook-context", "log snapshot", "log checkpoint"]);
  const boundary = JSON.parse(spawned.find((launch) => launch.args.includes("hook-context")).input).boundary;
  assert.ok(boundary.startsWith("opencode-") && boundary.endsWith("-ses_snap"), boundary);
  assert.deepStrictEqual(home.calls()[2], ["--home", home.root, "log", "checkpoint", "--trigger", "compaction", "--phase", "post",
    "--session-id", sid, "--boundary-id", boundary]);
  const own = listing(`compact-snapshot.${sid}.`);
  assert.strictEqual(own.length, 1);
  const foreign = `compact-snapshot.${sid}.29991231T000000000Z-ffffffff-ffff-4fff-8fff-ffffffffffff`;
  fs.writeFileSync(path.join(markers, foreign), "foreign\r\n");
  assert.deepStrictEqual(await deliver(hooks, sid), [payload], "snapshot 원문 바이트가 바뀌었다");
  assert.deepStrictEqual(listing(`compact-snapshot.${sid}.`), [foreign]);
  const restarted = ctx.createCtxGuard({location: {directory: home.root}, session: sessionStub()});
  assert.deepStrictEqual(await deliver(restarted, sid), ["foreign\r\n"]);
  assert.deepStrictEqual(await deliver(restarted, sid), []);
  const generation = (name) => name.split(".").slice(2).join(".");
  assert.deepStrictEqual(listing(`compact-snapshot-receipt.${sid}.`),
    [`compact-snapshot-receipt.${sid}.${generation(own[0])}`, `compact-snapshot-receipt.${sid}.${generation(foreign)}`].sort());
});

// 옮김 원본: test_s10_opencode_boundary.py::test_epoch_and_session_ownership
h.test("E13 늦은 세션 조회·압축 교차, 세션별 상태, 자식 면제, git 최상위 세션·recall 자기 세션, 세션 조회 실패 경고", async () => {
  const home = h.engineHome("epoch ownership");
  home.behave("log-snapshot", {out: SNAPSHOT});
  home.behave("log-checkpoint", {silent: ""});
  const spawned = spySpawn();
  const ctx = home.load("ctx-guard-core.cjs");
  const requestOf = (launch) => JSON.parse(launch.input);
  let release;
  const pending = new Promise((resolve) => { release = resolve; });
  const late = ctx.createCtxGuard({location: {directory: home.root},
    session: {get: async ({sessionID}) => { await pending; return {id: sessionID}; }}});
  let start = spawned.length;
  const message = observe(late, "ses_late", 156000);
  await new Promise((resolve) => setImmediate(resolve));
  const compaction = late.event(compactionEnded("ses_late"));
  await new Promise((resolve) => setImmediate(resolve));
  release();
  await message;
  await compaction;
  const lateContexts = spawned.slice(start).filter((launch) => launch.args.includes("hook-context")).map(requestOf);
  assert.strictEqual(lateContexts.length, 1, JSON.stringify(lateContexts));
  assert.ok(lateContexts[0].tokens === 0 && lateContexts[0].boundary.endsWith("-ses_late"), JSON.stringify(lateContexts));
  const lateDelivered = await deliver(late, "ses_late");
  assert.ok(lateDelivered.length === 1 && lateDelivered[0].startsWith("## PM 정체성"), JSON.stringify(lateDelivered));

  const pair = ctx.createCtxGuard({location: {directory: home.root}, session: sessionStub()});
  await Promise.all([observe(pair, "ses_a", 156000), observe(pair, "ses_b", 150000)]);
  assert.deepStrictEqual(await deliver(pair, "ses_a"), [engineContext(home, 156000).guidance]);
  assert.deepStrictEqual(await deliver(pair, "ses_b"), [engineContext(home, 150000).guidance]);

  const family = ctx.createCtxGuard({location: {directory: home.root}, session: sessionStub({
    ses_child: {id: "ses_child", parentID: "ses_parent"}, ses_parent: {id: "ses_parent"}})});
  start = spawned.length;
  await observe(family, "ses_child", 190000);
  await family.event(compactionEnded("ses_child"));
  assert.deepStrictEqual(await deliver(family, "ses_child"), []);
  assert.strictEqual(spawned.length - start, 0, "자식 세션이 엔진을 띄웠다");
  const markerDir = path.join(home.root, ...h.MARKER_DIR_PARTS);
  assert.deepStrictEqual(fs.readdirSync(markerDir).filter((name) => name.includes("ses_child")), []);
  start = spawned.length;
  await family.before(toolEvent("shell", "ses_child", {command: "git status"}));
  const childTool = spawned.slice(start);
  assert.strictEqual(childTool.length, 1);
  assert.strictEqual(childTool[0].args.slice(-1)[0], "ses_parent");
  assert.strictEqual(requestOf(childTool[0]).context, null);
  assert.deepStrictEqual(requestOf(childTool[0]).recall, {session: "ses_child", on: "shell", text: "git status", main_thread: false});

  const chain = {};
  for (let index = 0; index < 40; index += 1) chain[`deep_${index}`] = {id: `deep_${index}`, parentID: `deep_${index + 1}`};
  const stubs = {
    error: [{get: async () => { throw new Error("session down"); }}, "ses_err", "session down"],
    cycle: [sessionStub({ses_x: {id: "ses_x", parentID: "ses_y"}, ses_y: {id: "ses_y", parentID: "ses_x"}}), "ses_x", "세션 부모 고리"],
    deep: [sessionStub(chain), "deep_0", "세션 부모 역조회 32개 초과"],
  };
  for (const [name, [session, sid, needle]] of Object.entries(stubs)) {
    const hooks = ctx.createCtxGuard({location: {directory: home.root}, session});
    start = spawned.length;
    const blocked = await attempt(hooks.before, sid, "shell", {command: "git status"});
    await observe(hooks, sid, 190000);
    const delivered = await deliver(hooks, sid);
    assert.strictEqual(spawned.length - start, 0, name);
    assert.ok(!blocked.ran && blocked.error.startsWith("[git-check/판정 실패] ") && blocked.error.includes(needle), blocked.error);
    assert.ok(delivered.length === 1 && delivered[0].includes(needle) && !delivered[0].includes("[ctx-warn"), JSON.stringify(delivered));
  }
});

// 옮김 원본: test_ctx_default_mirror.py::test_opencode_checks_ctx_evaluation_on_an_assistant_message_with_tokens
h.test("E14 단계 끝 토큰 관측 전에는 도구 판정 요청에 ctx 를 싣지 않고, 관측 뒤에는 그 토큰을 싣는다", async () => {
  const home = h.engineHome("first response");
  const spawned = spySpawn();
  const hooks = home.load("ctx-guard-core.cjs").createCtxGuard({location: {directory: home.root}, session: sessionStub()});
  const sessionID = "ses_first_response";
  const read = () => hooks.before(toolEvent("read", sessionID, {path: "README.md"}));
  const contexts = () => spawned.filter((launch) => launch.args.includes("hook-tool")).map((launch) => JSON.parse(launch.input).context);
  await hooks.event(stepStarted(sessionID, "ollama", h.FIXTURE_MODEL));
  await read();
  assert.deepStrictEqual(await deliver(hooks, sessionID), [], "첫 응답 전에 ctx 안내가 나갔다");
  await hooks.event(stepEnded(sessionID, {input: 150000}));
  await read();
  const after = await deliver(hooks, sessionID);
  assert.strictEqual(contexts()[0], null, "단계 끝 토큰 관측 전에 ctx 를 실었다");
  assert.deepStrictEqual(contexts()[1], {session: sessionID, tokens: 150000, model: `ollama/${h.FIXTURE_MODEL}`, main_thread: true,
    boundary: null});
  assert.ok(after.length === 1 && after[0].startsWith("[ctx-warn] 컨텍스트 사용 75%"), JSON.stringify(after));
});

h.run();
