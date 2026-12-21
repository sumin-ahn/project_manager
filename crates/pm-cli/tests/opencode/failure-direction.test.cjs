// 실패 방향 — PATH 에 pm 이 없거나 비정상 종료·빈 출력·깨진 JSON·두 줄·출력 한도 초과일 때(실제 프로세스), 막는 호출(일반 도구
// 판정, 허용 기록)은 통과로 넘어가지 않고, 막지 않는 호출(ctx 안내, 압축 기록, 원칙 recall)은 도구 호출·이벤트를 막지 않는다.
// 시간 상한은 어느 호출에도 두지 않는다(Bun 1.3 Windows spawnSync 결함).
const assert = require("node:assert");
const childProcess = require("node:child_process");
const h = require("./harness.cjs");
const {attempt, compactionEnded, deliver, promptEvent, sessionStub, setupPlugin, stepEnded, toolEvent} = require("./context.cjs");

// 실패 꼴: 홈 만들기와 막는 호출 실패 글의 원인 꼴.
const FAILURES = {
  missing: [() => h.bareHome("fail missing pm"), /pm board 실행 불가\(spawnSync pm ENOENT\)/],
  rc: [(home) => home.behave(null, {rc: "1", silent: "", err: "[엔진 오류] boom\n"}), /\[엔진 오류\] boom/],
  rcSilent: [(home) => home.behave(null, {rc: "3", silent: ""}), /pm board rc=3/],
  empty: [(home) => home.behave(null, {silent: ""}), /JSON 한 줄이 아님/],
  broken: [(home) => home.behave(null, {out: "{broken\n"}), /JSON/],
  twoLines: [(home) => home.behave(null, {out: "진단\n{}\n"}), /JSON 한 줄이 아님/],
  big: [(home) => home.behave(null, {big: String(2 * 1024 * 1024)}), /pm board 실행 불가\(.*ENOBUFS/],
};

function failingHome(name) {
  const [make] = FAILURES[name];
  if (name === "missing") return make();
  const home = h.fakeHome(`fail ${name}`);
  make(home);
  return home;
}

// 바꿔 옮김 원본: test_opencode_delegate_no_verdict_blocks_task_call·test_judge_failure_blocks_tool_call 의 실제 프로세스 갈래
h.test("F1 막는 호출: 일반 도구 판정과 허용 기록은 pm 실패 꼴마다 막고 경고로 낮추지 않는다", async () => {
  for (const [name, [, cause]] of Object.entries(FAILURES)) {
    const home = failingHome(name);
    const ctx = home.load("ctx-guard-core.cjs");
    const git = home.load("git-check-core.cjs");
    const registered = await setupPlugin(ctx.CtxGuardPlugin, {directory: home.root});
    for (const tool of ["read", "shell", "write"]) {
      const row = await attempt(registered.tool["execute.before"], "S", tool, {command: "echo ok", path: "a.txt"});
      assert.strictEqual(row.ran, false, `${name}/${tool}`);
      assert.ok(row.error.startsWith(h.NO_VERDICT_HEAD("git-check")) && cause.test(row.error)
        && row.error.endsWith(h.NO_VERDICT_TAIL), `${name}/${tool}: ${row.error}`);
    }
    assert.deepStrictEqual(await deliver(registered.session, "S"), [], name);
    const grants = await setupPlugin(git.GitCheckPlugin, {directory: home.root});
    await assert.rejects(grants.session.prompt(promptEvent("S", `${h.GRANT_MARK} git status`)),
      (error) => (error.message.startsWith("[git-check/허용 거부] ") && cause.test(error.message)) || assert.fail(`${name}: ${error.message}`));
    assert.deepStrictEqual(await deliver(grants.session, "S"), [], name);
    if (home.calls) assert.strictEqual(home.calls().length, 4, `${name}: 호출마다 한 번`);
  }
});

// 바꿔 옮김 원본: test_opencode_ctx_guard.py 의 판정 실패 경고 갈래, test_pm_principles.py 의 infra 실패 갈래(설계 D14·D15)
h.test("F2 막지 않는 호출: ctx 안내·압축 기록·원칙 recall 은 pm 실패 꼴마다 예외 없이 원인을 경고로 싣는다", async () => {
  for (const name of Object.keys(FAILURES)) {
    const home = failingHome(name);
    const ctx = home.load("ctx-guard-core.cjs");
    const guard = ctx.createCtxGuard({location: {directory: home.root}, session: sessionStub()});
    await guard.event(stepEnded("S", {input: 150000}));
    const stepWarn = await deliver(guard, "S");
    assert.ok(stepWarn.length === 1 && stepWarn[0].startsWith("[ctx-guard] 판정 실패("), `${name}: ${JSON.stringify(stepWarn)}`);
    await guard.event(compactionEnded("C"));
    const compacted = await deliver(guard, "C");
    // snapshot 은 원문 글이라 0 으로 끝난 출력(깨진 JSON·두 줄)은 그대로 싣는다. 그 밖은 실패 신호.
    const snapshotText = {broken: "{broken\n", twoLines: "진단\n{}\n"}[name];
    assert.ok(compacted.length === 2 && compacted[0].startsWith("[ctx-guard] 압축 경계 판정 실패(")
      && (snapshotText ? compacted[1] === snapshotText : compacted[1].startsWith("[ctx-checkpoint] 압축 기록 실패: ")),
    `${name}: ${JSON.stringify(compacted)}`);
    assert.strictEqual(ctx.createCompactionCheckpoint(home.root, "C", "B"), undefined, name);
    const recall = await setupPlugin(home.load("principle-recall-core.cjs").PrincipleRecallPlugin, {directory: home.root});
    await recall.session.prompt(promptEvent("S", "release now"));
    const recalled = await deliver(recall.session, "S");
    // recall 은 마지막 줄을 판정 JSON 으로 읽는다(지금 갈래 그대로): 두 줄 출력의 마지막 줄 `{}` 은 일치 없음이다.
    if (name === "twoLines") assert.deepStrictEqual(recalled, [], name);
    else assert.ok(recalled.length === 1 && recalled[0].startsWith("[principle-recall] 판정 실패("), `${name}: ${JSON.stringify(recalled)}`);
  }
  const missing = failingHome("missing");
  const snapshot = missing.load("ctx-guard-core.cjs").buildCompactionSnapshot(missing.root, "S");
  assert.strictEqual(snapshot.text, "[ctx-checkpoint] 압축 기록 실패: pm log 실행 불가(ENOENT: spawnSync pm ENOENT)");
});

// 바꿔 옮김 원본: test_opencode_adapter_parity.py::test_opencode_plugin_sync_process_runs_take_no_time_limit
h.test("F3 엔진 호출 일곱 자리 모두 PATH 의 pm 을 셸·시간 상한 없이 띄우고 Python 을 찾지 않는다", async () => {
  const home = h.fakeHome("no time limit");
  const realSpawn = childProcess.spawnSync;
  const launches = [];
  childProcess.spawnSync = (command, args, options) => {
    launches.push({command, args, options});
    return realSpawn(command, args, options);
  };
  const ctx = home.load("ctx-guard-core.cjs");
  const git = home.load("git-check-core.cjs");
  const delegate = home.load("delegate-channel-core.cjs");
  const recall = home.load("principle-recall-core.cjs");
  const tryCall = (fn) => { try { fn(); } catch { /* 가짜 pm 의 답은 판정 꼴이 아니다 — 띄운 옵션만 본다 */ } };
  tryCall(() => git.runHookTool(home.root, "S", {version: 1, context: null}));
  tryCall(() => git.runHookContext(home.root, {session: "S", tokens: 1, model: null, main_thread: true, boundary: null}));
  tryCall(() => git.recordGrants(home.root, "S", home.root, "x"));
  tryCall(() => delegate.judgeDelegation(home.root, home.root, "developer", null));
  recall.judgeRecall(home.root, "prompt", "x", "S");
  ctx.buildCompactionSnapshot(home.root, "S");
  ctx.createCompactionCheckpoint(home.root, "S", "B");
  assert.strictEqual(launches.length, 7);
  for (const launch of launches) {
    assert.strictEqual(launch.command, home.pm, JSON.stringify(launch.args));
    assert.ok(!("timeout" in launch.options) && !("shell" in launch.options), JSON.stringify(launch.options));
    assert.deepStrictEqual(launch.args.slice(0, 2), ["--home", home.root]);
    assert.ok(!launch.args.some((arg) => /python|\.py$/.test(arg)), JSON.stringify(launch.args));
  }
  assert.deepStrictEqual(home.calls().map((args) => args.slice(2, 4).join(" ")), ["board hook-tool", "board hook-context",
    "board git-grant", "hook opencode", "principles judge-recall", "log snapshot", "log checkpoint"]);
});

h.run();
