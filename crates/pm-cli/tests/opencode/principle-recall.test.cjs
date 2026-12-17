// 원칙 recall(`principle-recall-core.cjs`) — 프롬프트 판정은 `pm principles judge-recall` 한 번이고, 판정 실패는 막지 않고
// 세션 경고로 싣는다(Claude 의 같은 실패 글).
const assert = require("node:assert");
const h = require("./harness.cjs");
const {deliver, promptEvent, setupPlugin} = require("./context.cjs");

// 옮김 원본: test_pm_principles.py::test_opencode_principle_recall_core_pure_functions_selfcheck
h.test("P1 toolSignal 순수 함수와 플러그인 정의 모양", () => {
  const m = h.bareHome("recall pure").load("principle-recall-core.cjs");
  assert.deepStrictEqual(m.toolSignal("shell", {command: "git push"}), {on: "shell", text: "git push"});
  assert.deepStrictEqual(m.toolSignal("edit", {path: "tests/test_x.py"}), {on: "edit", text: "tests/test_x.py"});
  assert.deepStrictEqual(m.toolSignal("write", {path: "a"}), {on: "edit", text: "a"});
  assert.deepStrictEqual(m.toolSignal("subagent", {agent: "developer"}), {on: "delegate", text: "developer"});
  assert.strictEqual(m.toolSignal("shell", {}), null);
  assert.strictEqual(m.toolSignal("read", {}), null);
  assert.strictEqual(m.extractPromptText, undefined);
  assert.strictEqual(typeof m.makePrincipleRecallPlugin, "function");
  assert.strictEqual(m.PrincipleRecallPlugin.id, "pm.principle-recall");
  assert.strictEqual(typeof m.PrincipleRecallPlugin.setup, "function");
});

// 바꿔 옮김 원본: test_pm_principles.py::test_t0934_recall_spawn_once_runtime_and_infra_failure
h.test("P2 judgeRecall 은 홈의 pm 을 한 번 띄우고 실패는 다시 띄우지 않고 infra_error 로 돌려준다", () => {
  const home = h.bareHome("recall spawn");
  const m = home.load("principle-recall-core.cjs");
  const root = home.root;
  const expected = {count: 1, keys: ["K"], text: "원문\r\n회상"};
  const failures = {rc: /^engine rc$/, rcSilent: /^pm principles rc=7$/, missing: /^engine missing$/, timeout: /^engine timeout$/,
    throw: /^engine throw$/, null: /^판정 실행 실패$/, json: /^판정 JSON 파싱 실패\(/, scalar: /^판정 JSON 형태 불명$/};
  for (const platform of ["win32", "linux"]) {
    for (const outcome of ["success", ...Object.keys(failures)]) {
      const calls = [];
      const fake = (command, args, options) => {
        calls.push(command);
        assert.strictEqual(command, h.binaryPath(root, platform));
        assert.deepStrictEqual(args, ["--home", root, "principles", "judge-recall", "--on", "edit", "--text", "원문\r\n입력",
          "--session", "SID"]);
        assert.deepStrictEqual(options, {encoding: "utf8"});
        switch (outcome) {
          case "throw": throw new Error("engine throw");
          case "rc": return {status: 7, stderr: "engine rc"};
          case "rcSilent": return {status: 7, stderr: ""};
          case "missing": return {status: null, error: {code: "ENOENT", message: "engine missing"}};
          case "timeout": return {status: null, error: {code: "ETIMEDOUT", message: "engine timeout"}};
          case "null": return null;
          case "json": return {status: 0, stdout: "bad JSON"};
          case "scalar": return {status: 0, stdout: "7\n"};
          default: return {status: 0, stdout: JSON.stringify(expected) + "\r\n"};
        }
      };
      const got = m.judgeRecall(root, "edit", "원문\r\n입력", "SID", fake, platform);
      if (outcome === "success") assert.deepStrictEqual(got, expected);
      else {
        assert.strictEqual(got.text, "", outcome);
        assert.match(got.infra_error, failures[outcome], outcome);
      }
      assert.strictEqual(calls.length, 1, `${platform}/${outcome}: 한 번만 띄운다`);
    }
  }
  const seen = [];
  m.judgeRecall(root, "prompt", "", null, (command, args) => { seen.push(args); return {status: 0, stdout: "{}"}; });
  assert.deepStrictEqual(seen[0].slice(-4), ["--text", "", "--session", "unknown"]);
});

// 바꿔 옮김 원본: 설계 D14(원칙 recall 판정 실패는 세션 경고) — test_t0934_recall_spawn_once_runtime_and_infra_failure 의 실패 갈래
h.test("P3 프롬프트 판정이 실패해도 프롬프트를 막지 않고 원인을 세션 경고로 한 번 싣는다(실제 프로세스)", async () => {
  const missing = h.bareHome("recall missing pm");
  const hooks = await setupPlugin(missing.load("principle-recall-core.cjs").PrincipleRecallPlugin, {directory: missing.root});
  await hooks.session.prompt(promptEvent("S", "release now"));
  const warned = await deliver(hooks.session, "S");
  assert.strictEqual(warned.length, 1, JSON.stringify(warned));
  assert.ok(warned[0].startsWith("[principle-recall] 판정 실패(") && warned[0].includes("ENOENT")
    && warned[0].endsWith(") — 원칙 recall 없이 진행"), warned[0]);
  assert.deepStrictEqual(await deliver(hooks.session, "S"), []);
  for (const [label, kinds, reason] of [["rc", {rc: "2", silent: "", err: "[중단] 깨짐\n"}, "[중단] 깨짐"],
    ["broken", {out: "{broken"}, "판정 JSON 파싱 실패("]]) {
    const home = h.fakeHome(`recall ${label}`);
    home.behave(null, kinds);
    const plugin = await setupPlugin(home.load("principle-recall-core.cjs").PrincipleRecallPlugin, {directory: home.root});
    await plugin.session.prompt(promptEvent("S", "release now"));
    const texts = await deliver(plugin.session, "S");
    assert.ok(texts.length === 1 && texts[0].includes(reason), `${label}: ${JSON.stringify(texts)}`);
    assert.deepStrictEqual(home.calls(), [["--home", home.root, "principles", "judge-recall", "--on", "prompt", "--text",
      "release now", "--session", "S"]]);
  }
  const quiet = await setupPlugin(missing.load("principle-recall-core.cjs").makePrincipleRecallPlugin(
    () => ({count: 0, keys: [], text: ""})), {directory: missing.root});
  await quiet.session.prompt(promptEvent("S", "x"));
  await quiet.session.prompt(promptEvent("S", ""));
  assert.deepStrictEqual(await deliver(quiet.session, "S"), []);
});

h.run();
