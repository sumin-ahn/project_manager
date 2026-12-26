// 위임 채널(`delegate-channel-core.cjs`) — PATH 의 `pm` 으로 `pm hook opencode delegate-channel` 을 한 번 띄우고, 판정을 얻지 못한 subagent
// 호출은 막는다(통과로 바꾸지 않는다).
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const childProcess = require("node:child_process");
const h = require("./harness.cjs");
const {contextEvent, setupPlugin, systemTexts, toolEvent} = require("./context.cjs");

const judgment = (verdict, reason) => ({verdict, reason, harness: "claude", model: "fixture"});
const reply = (value) => ({status: 0, stdout: JSON.stringify(value) + "\n", stderr: ""});

// 옮김 원본: test_opencode_delegate_channel_guard.py::test_opencode_core_spawn_contract_deny_and_blocks_without_verdict(인자·옵션)
h.test("D1 judgeDelegation 은 PATH 에서 찾은 pm 을 셸 없이 한 번 띄우고 인자·표준 입력을 그대로 넘긴다", () => {
  const home = h.fakeHome("delegate spawn");
  const m = home.load("delegate-channel-core.cjs");
  for (const tier of [null, "hard"]) {
    const seen = [];
    const got = m.judgeDelegation("/repo", "/repo with space", "developer", tier, (command, args, options) => {
      seen.push({command, args, options});
      return reply(judgment("deny", "[delegate-channel/deny] fixture"));
    });
    assert.strictEqual(got.verdict, "deny");
    assert.strictEqual(seen.length, 1, "한 번만 띄운다(후보 돌기·다시 시도 없음)");
    assert.strictEqual(seen[0].command, home.pm, "PATH 에서 찾은 pm 의 절대 경로");
    assert.deepStrictEqual(seen[0].args, ["--home", "/repo", "hook", "opencode", "delegate-channel", "--role", "developer",
      "--cwd", "/repo with space", ...(tier ? ["--tier", tier] : [])]);
    assert.deepStrictEqual(seen[0].options, {encoding: "utf8", input: ""}, "시간 상한·셸 옵션 없음");
  }
  const roleless = [];
  m.judgeDelegation("/repo", "", null, null, (command, args) => { roleless.push(args); return reply(judgment("allow", "x")); });
  assert.deepStrictEqual(roleless[0].slice(-4), ["--role", "", "--cwd", "/repo"], "역할 없음·cwd 없음은 빈 역할과 홈");
  assert.strictEqual(m.PM_PROGRAM, "pm");
  for (const removed of ["MIN_PYTHON", "parseLocalConf", "pythonCandidates", "selectPython", "supportedPythonCandidates"]) {
    assert.strictEqual(m[removed], undefined, `Python 고르기 내보내기 남음: ${removed}`);
  }
});

// 옮김 원본: test_opencode_core_spawn_contract_deny_and_blocks_without_verdict(실패 표),
// test_opencode_delegate_no_verdict_blocks_task_call(실패 글)
h.test("D2 judgeDelegation 은 실행 실패·비정상 종료·시간 초과·출력 한도·깨진 JSON 을 모두 예외로 올린다", () => {
  const m = h.fakeHome("delegate failures").load("delegate-channel-core.cjs");
  const cases = [
    [{status: 7, stdout: "", stderr: "bad\nrc"}, "판정 rc=7(bad rc)"],
    [{status: 1, stdout: "out only", stderr: ""}, "판정 rc=1(out only)"],
    [{status: null, signal: "SIGTERM", stdout: "", stderr: ""}, "판정 rc=null"],
    [{status: null, error: {code: "ENOENT", message: "spawn missing"}}, "판정 실행 불가(ENOENT: spawn missing)"],
    [{status: null, error: {code: "ETIMEDOUT", message: "spawnSync pm ETIMEDOUT"}}, "판정 실행 불가(ETIMEDOUT: spawnSync pm ETIMEDOUT)"],
    [{status: null, error: {code: "ENOBUFS", message: "spawnSync pm ENOBUFS"}}, "판정 실행 불가(ENOBUFS: spawnSync pm ENOBUFS)"],
    [null, "판정 subprocess 결과 없음"],
    [{status: 0, stdout: "", stderr: ""}, "판정 JSON 파싱 실패(한 줄 JSON 아님)"],
    [{status: 0, stdout: "진단\n{}\n", stderr: ""}, "판정 JSON 파싱 실패(한 줄 JSON 아님)"],
    [{status: 0, stdout: "not-json\n", stderr: ""}, /^판정 JSON 파싱 실패\(.*JSON/],
    [{status: 0, stdout: "{}\n", stderr: ""}, "판정 JSON 파싱 실패(판정 JSON 계약 불일치)"],
    [{status: 0, stdout: JSON.stringify({verdict: "maybe", reason: "x", harness: "", model: ""}) + "\n"},
      "판정 JSON 파싱 실패(판정 JSON 계약 불일치)"],
  ];
  for (const [result, expected] of cases) {
    let calls = 0;
    assert.throws(() => m.judgeDelegation("/repo", "/repo", "developer", null, () => { calls += 1; return result; }),
      (error) => (typeof expected === "string" ? error.message === expected : expected.test(error.message)) || assert.fail(error.message));
    assert.strictEqual(calls, 1, "실패 뒤 다시 띄우지 않는다");
  }
  assert.throws(() => m.judgeDelegation("/repo", "/repo", "developer", null, () => { throw new Error("spawn boom"); }),
    (error) => error.message === "판정 예외(spawn boom)");
  // 띄운 프로세스가 0 이고 sandbox 가 EPERM 을 붙여도 종료 상태가 우선이다(판정을 쓴다).
  const annotated = m.judgeDelegation("/repo", "/repo", "developer", null,
    () => ({...reply(judgment("allow", "[delegate-channel/allow] x")), error: {code: "EPERM", message: "eperm"}}));
  assert.strictEqual(annotated.verdict, "allow");
});

// 옮김 원본: test_opencode_core_spawn_contract_deny_and_blocks_without_verdict(플러그인 부분)
h.test("D3 플러그인은 subagent 만 판정하고 거부는 막고 판정 실패는 경고 없이 막으며 advisory 는 경고로 싣는다", async () => {
  const m = h.bareHome("delegate plugin").load("delegate-channel-core.cjs");
  const seenAgents = [];
  const plugin = m.makeDelegateChannelPlugin((_root, _cwd, agent) => {
    seenAgents.push(agent);
    return agent === "developer" ? judgment("deny", "[delegate-channel/deny] cross fixture")
      : judgment("allow", "[delegate-channel/allow] self fixture");
  });
  assert.strictEqual(plugin.id, "pm.delegate-channel");
  const hooks = await setupPlugin(plugin, {directory: "/repo"});
  assert.deepStrictEqual(Object.keys(hooks.tool), ["execute.before"]);
  assert.deepStrictEqual(Object.keys(hooks.session), ["context"]);
  await hooks.tool["execute.before"](toolEvent("shell", "ignored", {agent: "developer"}));
  await hooks.tool["execute.before"](toolEvent("subagent", "missing-role", {}));
  await assert.rejects(hooks.tool["execute.before"](toolEvent("subagent", "deny",
    {agent: "developer", description: "d", prompt: "p"})), /^Error: \[delegate-channel\/deny\] cross fixture$/);
  assert.deepStrictEqual(seenAgents, ["", "developer"]);

  const failing = await setupPlugin(m.makeDelegateChannelPlugin(() => { throw new Error("fixture boom"); }), {directory: "/repo"});
  await assert.rejects(failing.tool["execute.before"](toolEvent("subagent", "warn", {agent: "researcher"})),
    (error) => error.message === h.NO_VERDICT_HEAD("delegate-channel") + "fixture boom" + h.NO_VERDICT_TAIL);
  const broken = await setupPlugin(m.makeDelegateChannelPlugin(() => ({verdict: "allow"})), {directory: "/repo"});
  await assert.rejects(broken.tool["execute.before"](toolEvent("subagent", "warn", {agent: "researcher"})),
    (error) => error.message === h.NO_VERDICT_HEAD("delegate-channel") + "판정 결과 계약 불일치" + h.NO_VERDICT_TAIL);
  for (const hooksOf of [failing, broken]) {
    const context = contextEvent("warn");
    await hooksOf.session.context(context);
    assert.deepStrictEqual(context.system, [], "판정 실패를 경고로 낮추지 않는다");
  }

  let injectedAgent;
  const injected = await setupPlugin(m.makeDelegateChannelPlugin((_root, _cwd, agent) => {
    injectedAgent = agent;
    return judgment("deny", "[delegate-channel/deny] advisory fixture");
  }, {toolName: "measured-task", roleArgKey: "measured_agent", roleValuePrefix: "prefix:", enforceDeny: false}),
  {directory: "/repo"});
  await injected.tool["execute.before"](toolEvent("measured-task", "advisory", {measured_agent: "prefix:developer"}));
  assert.strictEqual(injectedAgent, "developer");
  const advisory = contextEvent("advisory");
  await injected.session.context(advisory);
  assert.match(systemTexts(advisory)[0], /advisory 로 수준 낮춤/);
  const warned = await setupPlugin(m.makeDelegateChannelPlugin(
    () => ({verdict: "allow", reason: "[delegate-channel/warn] engine fixture", harness: "", model: ""})), {directory: "/r"});
  await warned.tool["execute.before"](toolEvent("subagent", "W", {agent: "developer"}));
  const context = contextEvent("W");
  await warned.session.context(context);
  assert.deepStrictEqual(systemTexts(context), ["[delegate-channel/warn] engine fixture"]);
});

// 옮김 원본: test_opencode_delegate_channel_guard.py::test_opencode_delegate_channel_cwd_source_is_the_session_directory
h.test("D4 판정 cwd 는 플러그인 컨텍스트의 세션 폴더이고 엔진 루트는 설치 위치다", async () => {
  const home = h.bareHome("delegate cwd");
  const m = home.load("delegate-channel-core.cjs");
  const seen = [];
  const hooks = await setupPlugin(m.makeDelegateChannelPlugin((root, cwd) => {
    seen.push([root, cwd]);
    return judgment("allow", "[delegate-channel/allow] fixture");
  }), {directory: "/repo"});
  await hooks.tool["execute.before"](toolEvent("subagent", "cwd-source", {agent: "prober"}));
  assert.deepStrictEqual(seen, [[home.root, "/repo"]]);
});

// 바꿔 옮김 원본: test_opencode_delegate_no_verdict_blocks_task_call(실제 프로세스 실패 꼴)
h.test("D5 PATH 에 pm 이 없거나 pm 이 실패하면 등록된 위임 채널이 subagent 호출을 막는다(실제 프로세스)", async () => {
  const head = h.NO_VERDICT_HEAD("delegate-channel");
  const block = async (home, check) => {
    const m = home.load("delegate-channel-core.cjs");
    const hooks = await setupPlugin(m.DelegateChannelPlugin, {directory: home.root});
    await assert.rejects(hooks.tool["execute.before"](toolEvent("subagent", "S", {agent: "developer"})), (error) => {
      assert.ok(error.message.startsWith(head) && error.message.endsWith(h.NO_VERDICT_TAIL), error.message);
      check(error.message.slice(head.length, -h.NO_VERDICT_TAIL.length));
      return true;
    });
    const context = contextEvent("S");
    await hooks.session.context(context);
    assert.deepStrictEqual(context.system, []);
  };
  await block(h.bareHome("delegate missing pm"), (cause) => assert.strictEqual(cause, "판정 실행 불가(ENOENT: spawnSync pm ENOENT)"));
  const rc = h.fakeHome("delegate rc");
  rc.behave(null, {rc: "1", silent: "", err: "Traceback\nengine boom\n"});
  await block(rc, (cause) => assert.strictEqual(cause, "판정 rc=1(Traceback engine boom)"));
  const silent = h.fakeHome("delegate silent");
  silent.behave(null, {silent: ""});
  await block(silent, (cause) => assert.strictEqual(cause, "판정 JSON 파싱 실패(한 줄 JSON 아님)"));
  const broken = h.fakeHome("delegate broken json");
  broken.behave(null, {out: "{broken\n"});
  await block(broken, (cause) => assert.match(cause, /^판정 JSON 파싱 실패\(/));
  const big = h.fakeHome("delegate big");
  big.behave(null, {big: String(2 * 1024 * 1024)});
  await block(big, (cause) => assert.match(cause, /^판정 실행 불가\(ENOBUFS: /));
  for (const home of [rc, silent, broken, big]) {
    assert.deepStrictEqual(home.calls().map((args) => args.slice(2, 5)), [["hook", "opencode", "delegate-channel"]],
      "한 번만 띄운다");
  }
});

// 바꿔 옮김 원본: test_opencode_delegate_rerun_after_no_verdict_applies_verdict(실제 엔진)
h.test("D6 판정 실패로 막힌 호출을 다시 실행하면 실제 엔진 판정(위임 꺼짐 거부)대로 처리한다", async () => {
  const home = h.engineHome("delegate rerun", {conf: "delegate.enabled=false\n"});
  const m = home.load("delegate-channel-core.cjs");
  let calls = 0;
  const flaky = (command, argv, options) => {
    calls += 1;
    if (calls === 1) return {status: null, stdout: "", stderr: "", error: {code: "ETIMEDOUT", message: `spawnSync ${command} ETIMEDOUT`}};
    return childProcess.spawnSync(command, argv, options);
  };
  const hooks = await setupPlugin(m.makeDelegateChannelPlugin(
    (root, cwd, agent, tier) => m.judgeDelegation(root, cwd, agent, tier, flaky)), {directory: home.root});
  const call = () => hooks.tool["execute.before"](toolEvent("subagent", "S", {agent: "developer"}));
  await assert.rejects(call(), /^Error: \[delegate-channel\/판정 실패\] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다\(판정 실행 불가\(ETIMEDOUT/);
  await assert.rejects(call(), /^Error: \[delegate-channel\/deny\] 위임이 꺼져 있습니다/);
  const quiet = contextEvent("S");
  await hooks.session.context(quiet);
  assert.deepStrictEqual(quiet.system, []);
  assert.strictEqual(home.calls().length, 1, "실패한 첫 실행은 pm 을 띄우지 않았다(대역)");
});

// 바꿔 옮김 원본: test_opencode_partial_mapping_subagent_call_is_denied_by_the_real_engine
h.test("D7 역할 매핑이 일부만 있는 설정의 subagent 호출은 실제 엔진 판정으로 거부되고 경고는 없다", async () => {
  const home = h.engineHome("delegate partial", {conf: "delegate.developer.harness=opencode\n"});
  const hooks = await setupPlugin(home.load("delegate-channel-core.cjs").DelegateChannelPlugin, {directory: home.root});
  await assert.rejects(hooks.tool["execute.before"](toolEvent("subagent", "S", {agent: "developer"})),
    (error) => error.message === "[delegate-channel/deny] 위임 설정 오류: 역할 developer 의 모델을 정하지 않았다: pm config apply --set delegate.developer.harness=<하네스> --set delegate.developer.model=<모델>"
      || assert.fail(error.message));
  const context = contextEvent("S");
  await hooks.session.context(context);
  assert.deepStrictEqual(context.system, []);
  assert.deepStrictEqual(home.calls(), [["--home", home.root, "hook", "opencode", "delegate-channel", "--role", "developer",
    "--cwd", home.root]]);
});

// 바꿔 옮김 원본: test_opencode_delegate_channel_guard.py::test_opencode_non_delegation_agent_record_does_not_inject_context
h.test("D8 프레임워크 역할이 아닌 에이전트는 실제 엔진이 기록만 하고 경고를 싣지 않는다", async () => {
  const home = h.engineHome("delegate general");
  const engine = JSON.parse(h.realPm(home.root, ["hook", "opencode", "delegate-channel", "--role", "general", "--cwd", home.root]).stdout);
  assert.strictEqual(engine.verdict, "allow");
  assert.ok(engine.reason.includes("delegate-channel/record") && !engine.reason.includes("delegate-channel/warn"), engine.reason);
  const hooks = await setupPlugin(home.load("delegate-channel-core.cjs").DelegateChannelPlugin, {directory: home.root});
  await hooks.tool["execute.before"](toolEvent("subagent", "general-session", {agent: "general"}));
  const context = contextEvent("general-session");
  await hooks.session.context(context);
  assert.deepStrictEqual(context.system, []);
  assert.strictEqual(fs.existsSync(home.pm), true);
});

// W-4(2026-12-22 실측): Bun 의 Windows spawnSync("pm") 은 PATH 보다 현재 폴더의 pm.exe 를 먼저 띄운다. lib 는 PATH 만 훑는다.
h.test("D9 PATH 에 pm 이 없으면 현재 폴더와 세션 폴더의 가짜 pm 을 띄우지 않고 판정을 막는다(실제 프로세스)", async () => {
  const home = h.bareHome("delegate cwd pm");
  const decoy = path.join(h.freshDir("decoy pm folder"), h.PM_FILE);
  fs.copyFileSync(h.FAKE_PM, decoy);
  if (process.platform !== "win32") fs.chmodSync(decoy, 0o755);
  const folder = path.dirname(decoy);
  // 빈 PATH 항목(POSIX 셸에서는 현재 폴더)도 현재 폴더로 읽지 않는다.
  for (const pathValue of [h.BASE_PATH, ["", h.BASE_PATH].join(path.delimiter)]) {
    const script = `
      const m = require(${JSON.stringify(path.join(home.lib, "delegate-channel-core.cjs"))});
      let cause = "";
      try { m.judgeDelegation(${JSON.stringify(home.root)}, process.cwd(), "developer", null); } catch (error) { cause = error.message; }
      process.stdout.write(JSON.stringify({cause, found: m.findPm()}));`;
    // 자식은 이 프로세스의 환경을 물려받는다(Windows 의 환경 이름 대소문자를 겹쳐 만들지 않는다). run() 이 시험 뒤 PATH 를 되돌린다.
    process.env.PATH = pathValue;
    const result = childProcess.spawnSync(process.execPath, ["-e", script], {cwd: folder, encoding: "utf8"});
    assert.strictEqual(result.status, 0, result.stderr);
    assert.deepStrictEqual(JSON.parse(result.stdout), {cause: "판정 실행 불가(ENOENT: spawnSync pm ENOENT)", found: null});
  }
  process.env.PATH = h.BASE_PATH;
  // 세션 폴더(판정 cwd)에 가짜 pm 이 있어도 같다.
  const hooks = await setupPlugin(home.load("delegate-channel-core.cjs").DelegateChannelPlugin, {directory: folder});
  await assert.rejects(hooks.tool["execute.before"](toolEvent("subagent", "S", {agent: "developer"})),
    (error) => error.message.includes("판정 실행 불가(ENOENT: spawnSync pm ENOENT)") || assert.fail(error.message));
  assert.deepStrictEqual(h.calls(decoy), [], "현재 폴더의 pm 을 띄웠다");
  // 그 폴더가 PATH 에 들어 있으면 PATH 차례대로 찾는다.
  process.env.PATH = [folder, h.BASE_PATH].join(path.delimiter);
  assert.strictEqual(home.load("delegate-channel-core.cjs").findPm(), decoy);
});

h.test("D10 findPm 은 PATH 차례로 찾고 Windows 는 PATHEXT 확장자를 차례로(소문자로) 붙이며 따옴표·빈 항목을 다룬다", () => {
  const m = h.bareHome("delegate find pm").load("delegate-channel-core.cjs");
  const present = (files) => (candidate) => files.includes(candidate);
  const windows = (PATH, files, PATHEXT = ".COM;.EXE;.BAT") => m.findPm({PATH, PATHEXT}, "win32", present(files));
  assert.strictEqual(windows("C:\\a;C:\\b", ["C:\\b\\pm.exe", "C:\\a\\pm.bat"]), "C:\\a\\pm.bat", "앞 PATH 항목이 먼저");
  assert.strictEqual(windows("C:\\a", ["C:\\a\\pm.exe", "C:\\a\\pm.com"]), "C:\\a\\pm.com", "PATHEXT 차례");
  assert.strictEqual(windows("\"C:\\x y\";;C:\\b", ["C:\\x y\\pm.exe"]), "C:\\x y\\pm.exe", "따옴표 항목");
  assert.strictEqual(windows("C:\\a", ["C:\\a\\pm"]), null, "확장자 없는 이름은 보지 않는다");
  assert.strictEqual(windows("C:\\a", ["C:\\a\\pm.exe"], ""), null, "PATHEXT 없음");
  assert.strictEqual(m.findPm({PATH: ":/a::/b"}, "linux", present(["/b/pm"])), "/b/pm");
  assert.strictEqual(m.findPm({PATH: ""}, "linux", () => true), null, "빈 PATH");
  assert.strictEqual(m.findPm({}, "linux", () => true), null, "PATH 없음");
  if (process.platform !== "win32") {
    // 실행 권한 없는 pm 은 건너뛰고 다음 항목을 본다(POSIX 셸과 같다). 폴더 이름이 pm 이어도 건너뛴다.
    const noexec = h.freshDir("noexec pm");
    fs.writeFileSync(path.join(noexec, "pm"), "x");
    const dirNamed = h.freshDir("dir named pm");
    fs.mkdirSync(path.join(dirNamed, "pm"));
    const good = h.freshDir("exec pm");
    fs.copyFileSync(h.FAKE_PM, path.join(good, "pm"));
    fs.chmodSync(path.join(good, "pm"), 0o755);
    assert.strictEqual(m.findPm({PATH: [noexec, dirNamed, path.join(good, "missing"), good].join(":")}, "linux"), path.join(good, "pm"));
  }
});

h.run();
