// 일반 도구 판정 경계와 사용자 1회 허용(`git-check-core.cjs`) — `pm board hook-tool`·`hook-context`·`git-grant` 를 한 번 띄우고,
// 판정을 얻지 못한 도구 호출과 허용 기록 실패는 막는다(통과로 바꾸지 않는다).
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const childProcess = require("node:child_process");
const h = require("./harness.cjs");
const {attempt, contextEvent, deliver, fakeContext, observe, promptEvent, sessionStub, setupPlugin, systemTexts, toolEvent} =
  require("./context.cjs");

const goodReply = {version: 1, git: {verdict: "ok", cwd_identity: "non-repo", reason: "x"}, context: null,
  context_error: null, recall: null, recall_error: null};
const line = (value) => ({status: 0, signal: null, stdout: JSON.stringify(value) + "\n", stderr: ""});
const verdictReply = (verdict, reason = "x") => line({...goodReply, git: {verdict, cwd_identity: "slot", reason}});
// 모든 실행(spawnSync)을 기록한 뒤 실제로 실행한다(플러그인 함수의 기본 인자가 이 함수를 쓴다).
function spySpawn() {
  const realSpawn = childProcess.spawnSync;
  const spawned = [];
  childProcess.spawnSync = (command, args, options) => {
    spawned.push({command, args: [...args], options, input: options && typeof options.input === "string" ? options.input : null});
    return realSpawn(command, args, options);
  };
  return spawned;
}
const requestOf = (launch) => JSON.parse(launch.input);

// 바꿔 옮김 원본: test_git_check_guard.py::test_t0934_board_spawn_once_prefix_input_and_failure
h.test("G1 pm board 하위 명령 셋은 홈의 pm 을 한 번 띄우고 인자·표준 입력·옵션을 지키며 실패는 다시 띄우지 않고 올린다", () => {
  const home = h.bareHome("board spawn");
  const m = home.load("git-check-core.cjs");
  const root = home.root;
  const decision = {version: 1, status: "ok", measured: true, used_pct: 78, level: "warn2", notice: null, guidance: "안내",
    emit: true, compaction_new: false, compaction_guidance: null, compaction_boundary_id: null};
  const toolRequest = {version: 1, cwd: root, tool_name: "write", tool_input: {path: "원문\r\n파일", content: "UTF-8 원문"},
    shell_command: null, context: null, recall: null};
  const operations = {
    tool: {argv: ["hook-tool", "--session", "ROOT"], input: JSON.stringify(toolRequest),
      reply: {...goodReply, git: {verdict: "deny", cwd_identity: "slot", reason: "원문\r\n거부"}},
      call: (options) => m.runHookTool(root, "ROOT", toolRequest, options).response},
    context: {argv: ["hook-context", "--harness", "opencode", "--session", "ses 1"],
      input: JSON.stringify({version: 1, tokens: 156000, model: null, main_thread: true, boundary: null}), reply: decision,
      call: (options) => m.runHookContext(root, {session: "ses 1", tokens: 156000, model: null, main_thread: true, boundary: null},
        options)},
    grant: {argv: ["git-grant", "--session", "SID", "--cwd", root], input: "허용 원문\r\n", reply: {granted: ["git reset --hard"]},
      call: (options) => m.recordGrants(root, "SID", root, "허용 원문\r\n", options)},
  };
  for (const platform of ["linux", "win32"]) {
    for (const [name, operation] of Object.entries(operations)) {
      for (const outcome of ["success", "rc", "rcSilent", "missing", "timeout", "nobufs", "signal", "throw", "json", "null",
        "diagnostic", "noLF", "shape"]) {
        const calls = [];
        const spawnSync = (command, args, options) => {
          calls.push(command);
          assert.strictEqual(command, h.binaryPath(root, platform));
          assert.deepStrictEqual(args, ["--home", root, "board", ...operation.argv]);
          assert.deepStrictEqual(options, {cwd: undefined, encoding: "utf8", maxBuffer: 1048576, input: operation.input});
          const reply = JSON.stringify(operation.reply) + "\n";
          switch (outcome) {
            case "throw": throw new Error("engine throw");
            case "null": return null;
            case "rc": return {status: 7, stderr: "engine rc"};
            case "rcSilent": return {status: 7, stderr: ""};
            case "missing": return {status: null, error: {code: "ENOENT", message: "engine missing"}};
            case "timeout": return {status: null, error: {code: "ETIMEDOUT", message: "engine timeout"}};
            case "nobufs": return {status: null, signal: "SIGTERM", error: {code: "ENOBUFS", message: "engine ENOBUFS"}};
            case "signal": return {status: null, signal: "SIGKILL", stdout: "", stderr: ""};
            case "json": return {status: 0, stdout: "bad JSON\n"};
            case "diagnostic": return {status: 0, stdout: "진단 출력\n" + reply};
            case "noLF": return {status: 0, stdout: reply.trimEnd()};
            case "shape": return {status: 0, stdout: JSON.stringify({version: 1}) + "\n"};
            default: return {status: 0, stdout: reply};
          }
        };
        const call = () => operation.call({spawnSync, platform});
        const label = `${platform}/${name}/${outcome}`;
        if (outcome === "success") {
          assert.deepStrictEqual(call(), name === "grant" ? ["git reset --hard"] : operation.reply, label);
        } else {
          const expected = {
            rc: /engine rc/, rcSilent: /pm board rc=7/, missing: /pm board 실행 불가\(engine missing\)/,
            timeout: /pm board 실행 불가\(engine timeout\)/, nobufs: /pm board 실행 불가\(engine ENOBUFS\)/,
            signal: /pm board rc=null/, throw: /engine throw/, null: /pm board 실행 결과 없음/,
            diagnostic: /JSON 한 줄이 아님/, noLF: /JSON 한 줄이 아님/,
            shape: name === "grant" ? /허용 기록 결과 JSON 형식 불명/ : /키 집합이 다름|JSON 객체가 아님/, json: /JSON/,
          }[outcome];
          assert.throws(call, (error) => expected.test(error.message) || assert.fail(`${label}: ${error.message}`));
          if (name === "grant") assert.throws(call, /^Error: \[git-check\/허용 거부\] /);
        }
        assert.ok(calls.length >= 1 && calls.every((command) => command === calls[0]), label);
        calls.length = 0;
        try { call(); } catch { /* 횟수만 본다 */ }
        assert.strictEqual(calls.length, 1, `${label}: 한 번만 띄운다(다시 시도 없음)`);
      }
    }
  }
});

// 옮김 원본: test_git_check_guard.py::test_opencode_thin_plugin_and_core_node_selfcheck
h.test("G2 얇은 진입점과 판정 경계: 세션별 경고 1칸, 거부는 막음, 실행 예외는 경고 없이 막음", async () => {
  const home = h.bareHome("git thin");
  const plugin = fs.readFileSync(path.join(home.root, ".opencode", "plugins", "git-check.js"), "utf8");
  assert.ok(!plugin.includes("export const"));
  assert.strictEqual(plugin.split("export default").length - 1, 1);
  assert.ok(plugin.includes("export default core.GitCheckPlugin;"));
  const m = home.load("git-check-core.cjs");
  assert.strictEqual(m.GitCheckPlugin.id, "pm.git-check");
  for (const name of ["makeGitCheckPlugin", "createToolBoundary", "runHookTool", "runHookContext", "recordGrants"]) {
    assert.strictEqual(typeof m[name], "function", name);
  }
  const spawnSync = (_command, _args, options) => {
    assert.strictEqual(options.cwd, "/repo", "일반 도구 판정은 세션 폴더에서 돈다");
    const request = JSON.parse(options.input);
    return verdictReply(request.shell_command.includes("git add") ? "deny" : "warn",
      request.cwd.endsWith("slot") ? "slot fixture" : "home fixture");
  };
  const session = {get: async ({sessionID}) => ({id: sessionID})};
  const boundary = m.createToolBoundary({root: home.root, directory: "/repo", spawnSync, session,
    contextFor: () => null, acceptContext: async () => {}});
  await boundary.before({tool: "shell", sessionID: "A", input: {command: "git commit -m a", workdir: "/repo"}});
  await boundary.before({tool: "shell", sessionID: "B", input: {command: "git commit -m b", workdir: "/repo/slot"}});
  const a1 = contextEvent("A");
  boundary.inject(a1);
  assert.deepStrictEqual(a1.system.map((part) => part.type), ["text"]);
  assert.match(a1.system[0].text, /home fixture/);
  const a2 = contextEvent("A");
  boundary.inject(a2);
  assert.deepStrictEqual(a2.system, []);
  const b1 = contextEvent("B");
  boundary.inject(b1);
  assert.match(systemTexts(b1)[0], /slot fixture/);
  await assert.rejects(boundary.before({tool: "shell", sessionID: "A", input: {command: "git add x", workdir: "/repo"}}),
    /git-check\/deny/);
  const failing = m.createToolBoundary({root: home.root, directory: "/repo", spawnSync: () => { throw new Error("fixture boom"); },
    session, contextFor: () => null, acceptContext: async () => {}});
  await assert.rejects(failing.before({tool: "shell", sessionID: "ERR", input: {command: "git add x", workdir: "/repo"}}),
    /\[git-check\/판정 실패\] .*\(fixture boom\)/);
  const errorContext = contextEvent("ERR");
  failing.inject(errorContext);
  assert.deepStrictEqual(errorContext.system, []);
});

// T-1162(PM 확인 T2-2): hook-tool 이 0 으로 끝나며 표준 오류에 낸 글(판이 어긋난 홈의 경고)은 그 세션 경고 채널의 첫 줄로 실리고, 판정
// 경고는 그 뒤에 붙는다. 0 아닌 종료는 지금처럼 막는다.
h.test("G2b hook-tool 의 0 종료 표준 오류 글은 경고 채널 첫 줄로 실리고 0 아닌 종료는 막는다", async () => {
  const home = h.bareHome("git notice");
  const m = home.load("git-check-core.cjs");
  const notice = "[경고] 이 홈의 고정 판(a)과 이 실행 파일(b)이 다르다";
  const session = {get: async ({sessionID}) => ({id: sessionID})};
  const boundary = m.createToolBoundary({root: home.root, directory: "/repo", session, contextFor: () => null, acceptContext: async () => {},
    spawnSync: (_command, _args, options) => {
      const request = JSON.parse(options.input);
      const reply = verdictReply(request.shell_command.includes("warn") ? "warn" : "ok", "판정 경고");
      return {...reply, stderr: request.shell_command.includes("quiet") ? "  \n" : `${notice}\n`};
    }});
  await boundary.before({tool: "shell", sessionID: "N", input: {command: "git status --warn", workdir: "/repo"}});
  const first = contextEvent("N");
  boundary.inject(first);
  assert.deepStrictEqual(systemTexts(first)[0].split("\n"), [notice, "[git-check/warn] 판정 경고"]);
  await boundary.before({tool: "shell", sessionID: "Q", input: {command: "git status quiet", workdir: "/repo"}});
  const quiet = contextEvent("Q");
  boundary.inject(quiet);
  assert.deepStrictEqual(quiet.system, [], "빈 표준 오류는 싣지 않는다");
  const refusing = m.createToolBoundary({root: home.root, directory: "/repo", session, contextFor: () => null, acceptContext: async () => {},
    spawnSync: () => ({status: 1, stdout: "", stderr: notice})});
  await assert.rejects(refusing.before({tool: "shell", sessionID: "R", input: {command: "git status", workdir: "/repo"}}),
    /\[git-check\/판정 실패\] /);
});

// 바꿔 옮김 원본: test_git_check_guard.py::test_opencode_git_anchor_blocks_when_engine_absent_at_install_root
h.test("G3 설치 홈에 pm 이 없으면 세션 폴더에 pm 이 있어도 도구 호출과 허용 입력을 막는다(경고로 낮추지 않음)", async () => {
  const install = h.bareHome("git no pm");
  const elsewhere = h.fakeHome("git session folder with pm");
  const ctx = install.load("ctx-guard-core.cjs");
  const git = install.load("git-check-core.cjs");
  const guard = ctx.createCtxGuard(fakeContext({directory: elsewhere.root}).ctx);
  const missing = h.binaryPath(install.root);
  for (const command of ["echo hello", "git commit -m x"]) {
    await assert.rejects(guard.before(toolEvent("shell", "S", {command})), (error) => {
      assert.ok(error.message.startsWith(h.NO_VERDICT_HEAD("git-check") + "pm board 실행 불가("), error.message);
      assert.ok(error.message.includes("ENOENT") && error.message.includes(missing), error.message);
      return true;
    });
  }
  const plugin = fakeContext({directory: elsewhere.root});
  await git.GitCheckPlugin.setup(plugin.ctx);
  await assert.rejects(plugin.hooks.session.prompt(promptEvent("S", `${h.GRANT_MARK} git branch -D x`)),
    /^Error: \[git-check\/허용 거부\] pm board 실행 불가\(.*ENOENT/);
  const context = contextEvent("S");
  await guard.context(context);
  assert.deepStrictEqual(context.system, [], "막는 대신 경고로 낮췄다");
  assert.deepStrictEqual(elsewhere.calls(), [], "세션 폴더의 pm 을 띄웠다");
});

// 바꿔 옮김 원본: test_s10_opencode_boundary.py::test_hook_tool_json_contract_and_failures(JS 소비자 몫)
h.test("G4 hook-tool 응답 형식 검사: 어긋난 응답은 모두 예외, 실제 엔진 응답 한 번으로 ctx 판정까지 받는다", () => {
  const home = h.engineHome("hook-tool contract");
  const m = home.load("git-check-core.cjs");
  const context = {session: "native", tokens: 156000, model: null, main_thread: true, boundary: null};
  const request = {version: 1, cwd: home.root, tool_name: "shell", tool_input: {command: "git status"}, shell_command: "git status",
    shell: "unknown", main_thread: true, context, recall: null};
  const good = {...goodReply, context_error: "IsADirectoryError: x"};
  const reply = (stdout) => () => ({status: 0, stdout, stderr: ""});
  const cases = {
    malformed: reply("{bad\n"),
    noLF: reply(JSON.stringify(good)),
    twoLines: reply("진단\n" + JSON.stringify(good) + "\n"),
    missingKey: reply(JSON.stringify({...good, recall_error: undefined}) + "\n"),
    extraKey: reply(JSON.stringify({...good, extra: 1}) + "\n"),
    version: reply(JSON.stringify({...good, version: 2}) + "\n"),
    bothNull: reply(JSON.stringify({...good, context_error: null}) + "\n"),
    denyExtras: reply(JSON.stringify({...good, git: {verdict: "deny", cwd_identity: "slot", reason: "x"}}) + "\n"),
    badContext: reply(JSON.stringify({...good, context_error: null, context: {version: 1}}) + "\n"),
    rc: () => ({status: 3, stdout: "", stderr: "엔진 오류"}),
    nullResult: () => null,
    spawnError: () => ({status: null, error: new Error("spawn EACCES")}),
  };
  for (const [name, spawnSync] of Object.entries(cases)) {
    assert.throws(() => m.runHookTool(home.root, "ROOT", request, {spawnSync}), Error, name);
  }
  assert.throws(() => m.runHookTool(home.root, "ROOT", request, {spawnSync: cases.rc}), /엔진 오류/);
  assert.throws(() => m.runHookTool(home.root, "ROOT", request, {spawnSync: cases.spawnError}), /spawn EACCES/);
  assert.deepStrictEqual(m.runHookTool(home.root, "ROOT", request, {spawnSync: reply(JSON.stringify(good) + "\n")}),
    {response: good, notice: ""});
  const real = m.runHookTool(home.root, "ROOT", {...request, context: {...context, session: "js-real"}}).response;
  assert.strictEqual(real.context.level, "warn2");
  assert.deepStrictEqual(home.calls(), [["--home", home.root, "board", "hook-tool", "--session", "ROOT"]], "실행 한 번");
});

// 바꿔 옮김 원본: test_s10_opencode_boundary.py::test_judge_failure_blocks_tool_call
h.test("G5 판정을 얻지 못한 도구 호출은 원인과 다시 실행 안내를 담아 막고 경고를 싣지 않는다", async () => {
  const home = h.bareHome("judge failure");
  const git = home.load("git-check-core.cjs");
  const ctx = home.load("ctx-guard-core.cjs");
  const fixed = (result) => () => result;
  const cases = {
    launch: [fixed({status: null, signal: null, stdout: "", stderr: "", error: new Error("spawnSync pm ENOENT")}), "ENOENT"],
    startTimeout: [fixed({status: null, signal: "SIGTERM", stdout: "", stderr: "", error: new Error("spawnSync pm ETIMEDOUT")}),
      "ETIMEDOUT"],
    rc: [fixed({status: 1, signal: null, stdout: "", stderr: "엔진 오류"}), "엔진 오류"],
    noResult: [fixed(null), "실행 결과 없음"],
    notLine: [fixed({status: 0, stdout: "진단\n" + JSON.stringify(goodReply) + "\n"}), "JSON 한 줄이 아님"],
    keys: [fixed(line({...goodReply, extra: 1})), "키 집합이 다름"],
    verdict: [fixed(line({...goodReply, git: {verdict: "maybe", reason: "x"}})), "git 판정 형식 불명"],
    session: [fixed(line(goodReply)), "session down"],
  };
  for (const [name, [spawnSync, cause]] of Object.entries(cases)) {
    const session = name === "session" ? {get: async () => { throw new Error("session down"); }} : sessionStub();
    const boundary = git.createToolBoundary({root: home.root, directory: home.root, spawnSync, session,
      contextFor: () => null, acceptContext: async () => {}});
    const row = await attempt(boundary.before, "ses_fail", "shell", {command: "git status"});
    assert.strictEqual(row.ran, false, name);
    assert.ok(row.error.startsWith(h.NO_VERDICT_HEAD("git-check")) && row.error.includes(cause)
      && row.error.endsWith(h.NO_VERDICT_TAIL), `${name}: ${row.error}`);
    const delivered = contextEvent("ses_fail");
    boundary.inject(delivered);
    assert.deepStrictEqual(delivered.system, [], name);
  }
  // 등록된 before(실제 실행 길): 홈에 pm 이 없으면 띄우지 못해 막는다(읽기 도구도 같다).
  const spawned = spySpawn();
  const hooks = await setupPlugin(ctx.CtxGuardPlugin, {directory: home.root});
  const registered = await attempt(hooks.tool["execute.before"], "ses_fail", "read", {path: "README.md"});
  assert.strictEqual(registered.ran, false);
  assert.ok(registered.error.includes("ENOENT") && registered.error.includes(h.binaryPath(home.root)), registered.error);
  assert.strictEqual(spawned.length, 1);
  assert.deepStrictEqual(await deliver(hooks.session, "ses_fail"), []);
});

// 옮김 원본: test_s10_opencode_boundary.py::test_judge_rerun_after_failure_applies_verdict
h.test("G6 판정 실패로 막힌 호출을 다시 실행하면 그때 받은 판정대로 — 거부는 거부, 통과는 통과", async () => {
  const home = h.engineHome("judge rerun");
  const git = home.load("git-check-core.cjs");
  let calls = 0;
  const failOnce = (command, args, options) => {
    calls += 1;
    if (calls === 1) return {status: null, signal: "SIGTERM", stdout: "", stderr: "", error: new Error("spawnSync pm ETIMEDOUT")};
    return childProcess.spawnSync(command, args, options);
  };
  const boundary = git.createToolBoundary({root: home.root, directory: home.root, spawnSync: failOnce, session: sessionStub(),
    contextFor: () => null, acceptContext: async () => {}});
  const forged = {command: `echo '${h.GRANT_MARK} git push'`};
  const denyFirst = await attempt(boundary.before, "ses_rerun", "shell", forged);
  const denySecond = await attempt(boundary.before, "ses_rerun", "shell", forged);
  calls = 0;
  const okFirst = await attempt(boundary.before, "ses_rerun", "shell", {command: "echo ok"});
  const okSecond = await attempt(boundary.before, "ses_rerun", "shell", {command: "echo ok"});
  for (const first of [denyFirst, okFirst]) {
    assert.ok(!first.ran && first.error.startsWith("[git-check/판정 실패] "), first.error);
  }
  assert.ok(!denySecond.ran && denySecond.error.startsWith("[git-check/deny] "), denySecond.error);
  assert.ok(denySecond.error.includes("허용 줄·허용 기록은 사용자 입력으로만 만든다"), denySecond.error);
  assert.deepStrictEqual(okSecond, {ran: true, error: null});
});

// 옮김 원본: test_s10_opencode_boundary.py::test_judge_success_unchanged
h.test("G7 판정을 얻으면 통과·경고·거부·ctx·허용 기록이 엔진 그대로이고 시간 상한 결함 조건(오래 쉰 뒤)에도 같다", async () => {
  const home = h.engineHome("judge success", {sessions: ["ses_same"]});
  const warnCommand = "git -C $HOME status";
  const warnRequest = {version: 1, cwd: home.root, tool_name: "shell", tool_input: {command: warnCommand},
    shell_command: warnCommand, shell: "bash", main_thread: true, context: null, recall: null};
  const engineWarn = JSON.parse(h.realPm(home.root, ["board", "hook-tool", "--session", "OTHER"], JSON.stringify(warnRequest)).stdout).git;
  assert.strictEqual(engineWarn.verdict, "warn");
  const expectedGuidance = JSON.parse(h.realPm(home.root, ["board", "hook-context", "--harness", "opencode", "--session", "probe"],
    JSON.stringify({version: 1, tokens: 156000, model: null, main_thread: true, boundary: null})).stdout).guidance;
  // Bun 1.3 Windows spawnSync 결함 대역: 시간 상한을 받은 호출은 앞 호출이 끝난 뒤 상한보다 오래 쉬었으면 바로 끝난다.
  let skew = 0;
  let lastEnd = null;
  const clock = () => Date.now() + skew;
  const realSpawn = childProcess.spawnSync;
  childProcess.spawnSync = (command, args, options) => {
    if (options && options.timeout && lastEnd !== null && clock() - lastEnd >= options.timeout) {
      lastEnd = clock();
      return {pid: 1, status: null, signal: "SIGTERM", stdout: "", stderr: "",
        error: Object.assign(new Error(`spawnSync ${command} ETIMEDOUT`), {code: "ETIMEDOUT"})};
    }
    const result = realSpawn(command, args, options);
    lastEnd = clock();
    return result;
  };
  const idle = (ms) => { skew += ms; };
  const ctx = home.load("ctx-guard-core.cjs");
  const git = home.load("git-check-core.cjs");
  const hooks = ctx.createCtxGuard({location: {directory: home.root}, session: sessionStub()});
  assert.deepStrictEqual(await attempt(hooks.before, "ses_same", "shell", {command: "echo ok"}), {ran: true, error: null});
  assert.deepStrictEqual(await deliver(hooks, "ses_same"), []);
  idle(11000);
  assert.deepStrictEqual(await attempt(hooks.before, "ses_same", "shell", {command: warnCommand}), {ran: true, error: null});
  assert.deepStrictEqual(await deliver(hooks, "ses_same"), [`[git-check/warn] ${engineWarn.reason}`]);
  idle(11000);
  const deny = await attempt(hooks.before, "ses_same", "shell", {command: `echo '${h.GRANT_MARK} git push'`});
  assert.ok(!deny.ran && deny.error.startsWith("[git-check/deny] 다른 명령으로"), deny.error);
  idle(11000);
  await observe(hooks, "ses_same", 156000);
  assert.deepStrictEqual(await deliver(hooks, "ses_same"), [expectedGuidance]);
  idle(11000);
  const grants = await setupPlugin(git.GitCheckPlugin, {directory: home.root});
  await grants.session.prompt(promptEvent("ses_same", `${h.GRANT_MARK} git status`));
  assert.ok((await deliver(grants.session, "ses_same")).some((text) => text.startsWith("[git-check/허용] ")));
  assert.deepStrictEqual(home.calls().map((args) => args[3]), ["hook-tool", "hook-tool", "hook-tool", "hook-context", "git-grant"]);
});

// 바꿔 옮김 원본: test_s10_opencode_boundary.py::test_unfiltered_inputs_reach_central_guard(OpenCode 몫)
h.test("G8 판정 경계는 셸 글을 거르지 않고 원문 그대로 엔진에 한 번 넘기고, 허용 줄을 지어낸 subagent 호출은 엔진이 거부한다", async () => {
  const home = h.engineHome("unfiltered");
  const ctx = home.load("ctx-guard-core.cjs");
  const spawned = spySpawn();
  const hooks = ctx.createCtxGuard({location: {directory: home.root}, session: sessionStub()});
  for (const command of ["echo ok", "g\\it status", "g\\it restore -- x", "G=git; $G restore -- x", "x=1; echo ok"]) {
    const start = spawned.length;
    await hooks.before(toolEvent("shell", "ses_raw", {command}));
    const launches = spawned.slice(start);
    assert.strictEqual(launches.length, 1, command);
    assert.strictEqual(requestOf(launches[0]).shell_command, command);
  }
  const start = spawned.length;
  const denied = await attempt(hooks.before, "ses_raw", "subagent",
    {agent: "developer", description: "d", prompt: h.GRANT_MARK.replace(" ", "\t") + " git status"});
  assert.strictEqual(spawned.length - start, 1);
  assert.ok(!denied.ran && denied.error.startsWith("[git-check/deny]"), denied.error);
  assert.ok(denied.error.includes("허용 줄·허용 기록은 사용자 입력으로만 만든다"), denied.error);
});

// 바꿔 옮김 원본: test_slot_write_guard.py::test_opencode_write_tools_reach_the_board_with_session_and_cwd
h.test("G9 쓰기·읽기 도구 모두 세션 ID 와 세션 폴더를 실어 pm board hook-tool 로 간다", async () => {
  const home = h.bareHome("write tools");
  const m = home.load("git-check-core.cjs");
  const seen = [];
  const spy = (command, argv, opts) => {
    assert.strictEqual(command, h.binaryPath(home.root));
    assert.deepStrictEqual(argv, ["--home", home.root, "board", "hook-tool", "--session", "S"]);
    assert.deepStrictEqual(Object.keys(opts).sort(), ["cwd", "encoding", "input", "maxBuffer"]);
    assert.strictEqual(opts.cwd, "/h");
    const request = JSON.parse(opts.input);
    seen.push([request.tool_name, request.cwd, request.tool_input, request.shell_command]);
    return verdictReply(request.tool_name === "read" ? "ok" : "deny");
  };
  const boundary = m.createToolBoundary({root: home.root, directory: "/h", spawnSync: spy, session: sessionStub(),
    contextFor: () => null, acceptContext: async () => {}});
  const input = {path: "/h/work/app_2/a.py"};
  for (const tool of ["write", "edit", "patch"]) {
    await assert.rejects(boundary.before({tool, sessionID: "S", input}), /^Error: \[git-check\/deny\] x$/);
  }
  await boundary.before({tool: "read", sessionID: "S", input});
  assert.deepStrictEqual(seen, ["write", "edit", "patch", "read"].map((tool) => [tool, "/h", input, null]));
});

// 바꿔 옮김 원본: test_slot_write_guard.py::test_opencode_child_session_is_judged_as_its_root_session
h.test("G10 subagent 자식 세션은 최상위 세션 ID 와 main_thread=false 로, recall 은 자기 세션 ID 로 판정받는다", async () => {
  const home = h.bareHome("root session");
  const m = home.load("git-check-core.cjs");
  const sessions = {C: {id: "C", parentID: "B"}, B: {id: "B", parentID: "A"}, A: {id: "A"}};
  const lookups = [];
  const judged = [];
  const recalls = [];
  const threads = [];
  const boundary = m.createToolBoundary({root: home.root, directory: "/h",
    spawnSync: (_command, argv, opts) => {
      judged.push(argv[argv.length - 1]);
      recalls.push(JSON.parse(opts.input).recall);
      threads.push(JSON.parse(opts.input).main_thread);
      return verdictReply("ok");
    },
    session: {get: async ({sessionID}) => { lookups.push(sessionID); return sessions[sessionID]; }},
    contextFor: () => null, acceptContext: async () => {}});
  await boundary.before({tool: "write", sessionID: "C", input: {path: "/h/work/app_1/a.py"}});
  await boundary.before({tool: "shell", sessionID: "C", input: {command: "git commit -m x"}});
  assert.deepStrictEqual(judged, ["A", "A"]);
  assert.deepStrictEqual(lookups, ["C", "B", "A"]);
  assert.deepStrictEqual(recalls, [
    {session: "C", on: "edit", text: "/h/work/app_1/a.py", main_thread: false},
    {session: "C", on: "shell", text: "git commit -m x", main_thread: false},
  ]);
  assert.deepStrictEqual(threads, [false, false]);
  await boundary.before({tool: "write", sessionID: "A", input: {path: "/h/work/app_1/a.py"}});
  assert.deepStrictEqual(threads, [false, false, true]);
  const failing = m.createToolBoundary({root: home.root, directory: "/h",
    spawnSync: () => { throw new Error("판정까지 오면 안 됨"); },
    session: {get: async () => { throw new Error("session down"); }},
    contextFor: () => null, acceptContext: async () => {}});
  await assert.rejects(failing.before({tool: "write", sessionID: "C", input: {path: "/h/work/app_1/a.py"}}),
    /\[git-check\/판정 실패\] .*\(세션 확인 실패: session down\)/);
  const context = contextEvent("C");
  failing.inject(context);
  assert.deepStrictEqual(context.system, []);
});

// 바꿔 옮김 원본: test_s10_opencode_boundary.py::test_adapters_pass_the_shell_that_runs_the_command(OpenCode 몫)
h.test("G11 셸 값은 Windows 에서 unknown, 그 밖에서 bash 이고 실행 파일 이름도 OS 로 갈린다", async () => {
  const home = h.bareHome("shell value");
  const m = home.load("git-check-core.cjs");
  for (const [platform, shell] of [["win32", "unknown"], ["linux", "bash"], ["darwin", "bash"]]) {
    const launches = [];
    const boundary = m.createToolBoundary({root: home.root, directory: home.root, platform, session: sessionStub(),
      contextFor: () => null, acceptContext: async () => {},
      spawnSync: (command, _args, options) => { launches.push({command, request: JSON.parse(options.input)}); return line(goodReply); }});
    await boundary.before(toolEvent("shell", "ses_shell", {command: "git status"}));
    assert.strictEqual(launches.length, 1);
    assert.strictEqual(launches[0].request.shell, shell, platform);
    assert.strictEqual(launches[0].command, h.binaryPath(home.root, platform), platform);
  }
});

h.run();
