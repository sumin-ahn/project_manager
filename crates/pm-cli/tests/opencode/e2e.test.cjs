// 출하 플러그인(`plugins/pm.js`, `lib/pm-hook.cjs`) — 훅의 값을 `pm hook opencode <이름>` 에 그대로 넘기고, 받은 글을 던지거나 넣는다.
// 판정과 글은 엔진의 것이라 여기서는 넘기기, 전하기, 부르지 못할 때를 본다. 훅마다의 판정은 `tests/hook_opencode.rs` 가 본다.
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const childProcess = require("node:child_process");
const h = require("./harness.cjs");
const {attempt, compactionEnded, contextEvent, deliver, fakeContext, promptEvent, stepEnded, systemTexts, toolEvent} = require("./context.cjs");

const NAMES = ["tool", "prompt", "context", "event"];
const PROMPT_REFUSED = (cause) => `[pm-hook/입력 거부] 입력을 처리하지 못했다(${cause}). pm 을 고친 뒤 다시 보낸다.`;

// 넷을 모두 조용히 답하게 둔 가짜 pm 의 홈.
function quietHome(label) {
  const home = h.fakeHome(label);
  for (const name of NAMES) home.behave(`hook-opencode-${name}`, {silent: ""});
  return home;
}

function hooksOf(home, options = {}) {
  const fake = fakeContext({directory: home.root, ...options});
  return {...home.load("pm-hook.cjs").createHooks({session: fake.ctx.session, directory: fake.ctx.location.directory}), synthetic: fake.synthetic};
}

function spySpawn() {
  const real = childProcess.spawnSync;
  const spawned = [];
  childProcess.spawnSync = (command, args, options) => {
    spawned.push({command, args, options});
    return real(command, args, options);
  };
  return spawned;
}

async function message(promise) {
  try {
    await promise;
    return null;
  } catch (error) {
    return error.message;
  }
}

// 서비스의 표준 오류에 남는 줄.
async function stderrOf(body) {
  const real = process.stderr.write;
  const lines = [];
  process.stderr.write = (text) => { lines.push(text); return true; };
  try {
    await body();
  } finally {
    process.stderr.write = real;
  }
  return lines;
}

h.test("N1 정의의 id 는 pm.hook 이고 훅 셋과 구독 하나를 등록하고 정리 함수가 구독을 끊는다", async () => {
  const home = quietHome("definition");
  const {PmHookPlugin} = home.load("pm-hook.cjs");
  assert.strictEqual(PmHookPlugin.id, "pm.hook");
  const fake = fakeContext({directory: home.root});
  const stop = await PmHookPlugin.setup(fake.ctx);
  assert.deepStrictEqual(Object.keys(fake.hooks.tool), ["execute.before"]);
  assert.deepStrictEqual(Object.keys(fake.hooks.session).sort(), ["context", "prompt"]);
  assert.strictEqual(fake.subscriptions.length, 1);
  assert.deepStrictEqual([...fake.subscriptions[0].types].sort(), ["session.compaction.ended", "session.step.ended"]);
  // 구독으로 온 이벤트가 엔진까지 간다.
  fake.emit(compactionEnded("ses_a"));
  for (let turn = 0; turn < 1000 && home.calls().length === 0; turn += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.deepStrictEqual(home.calls().map((args) => args.slice(2)), [["hook", "opencode", "event"]]);
  assert.strictEqual(fake.subscriptions[0].signal.aborted, false);
  stop();
  assert.strictEqual(fake.subscriptions[0].signal.aborted, true);
});

h.test("N2 훅마다 pm 을 절대 경로로 한 번 부르고 값을 그대로 넘긴다", async () => {
  const home = quietHome("pass through");
  const hooks = hooksOf(home);
  const spawned = spySpawn();
  const base = {session_id: "ses_a", root_id: "ses_a", cwd: home.root};
  const input = {command: "ls 한글\n\"둘째\"", workdir: "work/shop_1"};
  const tokens = {input: 9000, output: 300, reasoning: 0, cache: {read: 100, write: 0}};
  const rows = [
    ["tool", () => hooks.tool(toolEvent("shell", "ses_a", input)), {...base, tool_name: "shell", tool_input: input}],
    ["tool", () => hooks.tool(toolEvent("read", "ses_a", {path: "a"})), {...base, tool_name: "read", tool_input: {path: "a"}}],
    ["tool", () => hooks.tool(toolEvent("처음 보는 도구", "ses_a", {})), {...base, tool_name: "처음 보는 도구", tool_input: {}}],
    ["prompt", () => hooks.prompt(promptEvent("ses_a", "다음 일을 한다")), {...base, prompt: "다음 일을 한다"}],
    ["prompt", () => hooks.prompt(promptEvent("ses_a", "")), {...base, prompt: ""}],
    ["context", () => hooks.context(contextEvent("ses_a", "glm", "ollama")), {...base, model: {providerID: "ollama", id: "glm"}}],
    ["event", () => hooks.event(stepEnded("ses_a", tokens)), {...base, type: "session.step.ended", tokens}],
    ["event", () => hooks.event(compactionEnded("ses_a")), {...base, type: "session.compaction.ended"}],
  ];
  for (const [name, run, payload] of rows) {
    spawned.length = 0;
    await run();
    assert.strictEqual(spawned.length, 1, name);
    const [{command, args, options}] = spawned;
    assert.strictEqual(command, home.pm);
    assert.deepStrictEqual(args, ["--home", home.root, "hook", "opencode", name]);
    assert.deepStrictEqual(JSON.parse(options.input), payload);
    assert.deepStrictEqual(Object.keys(options).sort(), ["encoding", "input", "maxBuffer"], "셸, 시간 상한, 폴더를 주지 않는다");
  }
});

h.test("N3 받은 글은 글자 그대로 막거나 넣고, 판정을 얻지 못하면 도구 호출과 입력을 막는다", async () => {
  const home = quietHome("reply");
  const text = "첫 줄 \"따옴표\" {\"verdict\":\"deny\"}\n  둘째 줄";
  for (const name of NAMES) home.behave(`hook-opencode-${name}`, {silent: null, out: `${text}\n`});
  let hooks = hooksOf(home);
  assert.strictEqual(await message(hooks.tool(toolEvent("read", "S", {}))), text);
  assert.strictEqual(await message(hooks.prompt(promptEvent("S", "x"))), text);
  assert.deepStrictEqual(await deliver(hooks, "S"), [text]);
  await hooks.event(compactionEnded("S"));
  assert.deepStrictEqual(hooks.synthetic, [{sessionID: "S", text, resume: false}]);

  const quiet = hooksOf(quietHome("no reply"));
  assert.strictEqual(await message(quiet.tool(toolEvent("shell", "S", {command: "x"}))), null);
  assert.strictEqual(await message(quiet.prompt(promptEvent("S", "x"))), null);
  assert.deepStrictEqual(await deliver(quiet, "S"), []);
  await quiet.event(compactionEnded("S"));
  assert.deepStrictEqual(quiet.synthetic, []);

  const failures = [
    ["rc", {rc: "1", err: "[엔진 오류]\nboom\n", silent: ""}, /^판정 rc=1\(\[엔진 오류\] boom\)$/],
    ["big", {big: String(2 * 1024 * 1024)}, /^판정 실행 불가\(ENOBUFS: /],
    ["missing", null, /^판정 실행 불가\(ENOENT: spawnSync pm ENOENT\)$/],
    ["signal", "signal", /^판정 rc=null$/],
  ];
  for (const [label, kinds, expected] of failures) {
    const broken = kinds === null ? h.bareHome(`failure ${label}`) : h.fakeHome(`failure ${label}`);
    if (kinds === "signal") childProcess.spawnSync = () => ({status: null, signal: "SIGKILL", stdout: "", stderr: ""});
    else if (kinds) broken.behave(null, kinds);
    hooks = hooksOf(broken);
    const head = h.NO_VERDICT_HEAD("git-check");
    const blocked = await message(hooks.tool(toolEvent("read", "S", {})));
    assert.ok(blocked.startsWith(head) && blocked.endsWith(h.NO_VERDICT_TAIL), blocked);
    const cause = blocked.slice(head.length, -h.NO_VERDICT_TAIL.length);
    assert.match(cause, expected, label);
    assert.strictEqual(await message(hooks.prompt(promptEvent("S", "x"))), PROMPT_REFUSED(cause));
    assert.deepStrictEqual(await deliver(hooks, "S"), [`[pm-hook] ${cause}`]);
    const lines = await stderrOf(() => hooks.event(compactionEnded("S")));
    assert.deepStrictEqual(lines, [`[pm-hook] ${cause}\n`]);
    assert.deepStrictEqual(hooks.synthetic, []);
  }
});

h.test("N4 자식의 자식도 최상위 번호를 내고, 부모를 찾지 못하면 판정을 얻지 못한 것과 같다", async () => {
  const home = quietHome("parents");
  const spawned = spySpawn();
  const chain = (length) => Object.fromEntries(Array.from({length}, (_, index) => [`c${index}`, {parentID: `c${index + 1}`}]));
  const sent = async (sessions, sessionID) => {
    spawned.length = 0;
    await hooksOf(home, {sessions}).tool(toolEvent("read", sessionID, {}));
    const {session_id: own, root_id: root} = JSON.parse(spawned[0].options.input);
    return [own, root];
  };
  assert.deepStrictEqual(await sent({child: {parentID: "middle"}, middle: {parentID: "top"}}, "child"), ["child", "top"]);
  assert.deepStrictEqual(await sent({forked: {fork: {sessionID: "top"}}}, "forked"), ["forked", "forked"], "나눈 세션은 최상위 대화다");
  assert.deepStrictEqual(await sent(chain(31), "c0"), ["c0", "c31"]);
  const lookups = [
    [{sessions: chain(33)}, "c0", /부모가 32단을 넘는다/],
    [{sessions: {x: {parentID: "y"}, y: {parentID: "x"}}}, "x", /부모가 32단을 넘는다/],
    [{get: async () => { throw new Error("session down"); }}, "S", /session down/],
    [{get: () => new Promise(() => {})}, "S", /조회 시간 초과/],
  ];
  for (const [options, sessionID, expected] of lookups) {
    spawned.length = 0;
    const hooks = hooksOf(home, options);
    const blocked = await message(hooks.tool(toolEvent("read", sessionID, {})));
    assert.ok(blocked.startsWith(h.NO_VERDICT_HEAD("git-check")), blocked);
    assert.match(blocked, expected);
    assert.match(await message(hooks.prompt(promptEvent(sessionID, "x"))), expected);
    assert.match((await deliver(hooks, sessionID))[0], expected);
    assert.match((await stderrOf(() => hooks.event(stepEnded(sessionID, {input: 1}))))[0], expected);
    assert.strictEqual(spawned.length, 0, "부모를 모르면 엔진을 부르지 않는다");
  }
});

h.test("N5 이벤트는 온 차례대로 처리하고, 모델 호출 앞의 훅은 앞선 이벤트가 끝난 뒤에 부른다", async () => {
  const home = quietHome("order");
  home.behave("hook-opencode-event", {silent: null, out: "압축 뒤 글\n"});
  const order = [];
  const release = [];
  const get = ({sessionID}) => new Promise((resolve) => {
    order.push(sessionID);
    release.push(() => resolve({id: sessionID}));
  });
  const hooks = hooksOf(home, {get});
  const spawned = spySpawn();
  const first = hooks.event(compactionEnded("ses_1"));
  const second = hooks.event(compactionEnded("ses_2"));
  const third = hooks.context(contextEvent("ses_3"));
  const turn = () => new Promise((resolve) => setImmediate(resolve));
  await turn();
  assert.deepStrictEqual(order, ["ses_1"], "앞 이벤트가 끝나기 전에 다음을 시작했다");
  release[0]();
  await first;
  await turn();
  assert.deepStrictEqual(order, ["ses_1", "ses_2"]);
  release[1]();
  await second;
  await turn();
  release[2]();
  await third;
  assert.deepStrictEqual(spawned.map(({args}) => args[4]), ["event", "event", "context"]);
  assert.deepStrictEqual(hooks.synthetic.map(({sessionID, resume}) => [sessionID, resume]), [["ses_1", false], ["ses_2", false]]);
});

h.test("N6 실제 엔진으로 막는 것: 손 git 슬롯 지우기, 남의 슬롯 고치기와 셸 폴더. 허용 줄은 한 번만 지나가고 자식의 것은 기록하지 않는다", async () => {
  const home = h.engineHome("real guard", {sessions: ["S"], topology: true});
  const hooks = hooksOf(home, {sessions: {child: {parentID: "S"}}});
  const removed = await attempt(hooks.tool, "S", "shell", {command: "git worktree remove ../code_2", workdir: home.slot});
  assert.ok(!removed.ran && removed.error.startsWith("[git-check/deny] "), removed.error);
  assert.ok((await attempt(hooks.tool, "S", "shell", {command: "git -C $WHERE push origin main"})).ran);
  assert.match((await deliver(hooks, "S")).join("\n"), /^\[git-check\/warn\] 손 git 의 대상 폴더를 알 수 없어 /, "경고는 막지 않고 다음 모델 호출에 싣는다");
  assert.ok((await attempt(hooks.tool, "S", "shell", {command: "git status", workdir: home.slot})).ran);

  const removal = {command: "git branch -D gone", workdir: home.slot};
  const inSlot = hooksOf(home, {directory: home.slot, sessions: {child: {parentID: "S"}}});
  await inSlot.prompt(promptEvent("child", `${h.GRANT_MARK} ${removal.command}`));
  assert.ok(!(await attempt(inSlot.tool, "S", "shell", removal)).ran, "자식 세션의 허용 줄이 기록됐다");
  await inSlot.prompt(promptEvent("S", `${h.GRANT_MARK} ${removal.command}`));
  assert.match((await deliver(inSlot, "S")).join("\n"), /\[git-check\/허용\].*`git branch -D gone`/);
  assert.ok((await attempt(inSlot.tool, "S", "shell", removal)).ran, "허용한 명령이 막혔다");
  assert.ok(!(await attempt(inSlot.tool, "S", "shell", removal)).ran, "허용이 두 번 지나갔다");

  const data = JSON.parse(fs.readFileSync(home.leases, "utf8"));
  data.leases[0].session = "t2";
  data.tasks.push({name: "t2"});
  data.sessions.push(h.pmRow(9, "t2", "F"));
  fs.writeFileSync(home.leases, JSON.stringify(data));
  const file = path.join(home.slot, "a.txt");
  const patch = `*** Begin Patch\n*** Add File: ${file}\n+x\n*** End Patch`;
  for (const [tool, input] of [["write", {path: file, content: "x"}], ["edit", {path: file, oldString: "a", newString: "b"}],
    ["patch", {patchText: patch}], ["shell", {command: "git sparse-checkout set src", workdir: "work/code_1"}]]) {
    const row = await attempt(hooks.tool, "S", tool, input);
    assert.ok(!row.ran && row.error.startsWith("[git-check/deny] "), `${tool}: ${row.error}`);
  }
});

h.test("N7 실제 엔진으로 넣는 것: 찬 정도의 안내, 원칙, 압축 뒤 글과 그 뒤 다시 켜진 구간", async () => {
  const home = h.engineHome("real notes", {sessions: ["S"], topology: true, principles: "#### 번들\n- `[prompt: release]` 릴리즈 확인 규칙 본문.\n"});
  const hooks = hooksOf(home);
  await hooks.context(contextEvent("S", h.FIXTURE_MODEL));
  await hooks.prompt(promptEvent("S", "release now"));
  await hooks.event(stepEnded("S", {input: 156000}));
  const first = (await deliver(hooks, "S")).join("\n");
  assert.ok(first.includes("릴리즈 확인 규칙 본문") && first.includes("컨텍스트 사용 78%"), first);
  await hooks.prompt(promptEvent("S", "release now"));
  await hooks.event(stepEnded("S", {input: 156000}));
  assert.deepStrictEqual(await deliver(hooks, "S"), [], "같은 구간과 원칙을 두 번 넣었다");
  assert.deepStrictEqual(hooks.synthetic, []);
  await hooks.event(compactionEnded("S"));
  assert.strictEqual(hooks.synthetic.length, 1);
  assert.ok(hooks.synthetic[0].text.startsWith("## PM 정체성") && hooks.synthetic[0].resume === false, hooks.synthetic[0].text);
  await hooks.event(stepEnded("S", {input: 156000}));
  assert.ok((await deliver(hooks, "S")).join("\n").includes("컨텍스트 사용 78%"), "압축 뒤 구간이 다시 켜지지 않았다");
});

h.test("N8 홈이 겹쳐 있으면 플러그인이 놓인 쪽의 홈을 --home 에 준다", async () => {
  const outer = quietHome("nested outer");
  const inner = path.join(outer.root, "work", "inner home");
  const lib = h.installPlugin(inner);
  h.writeFile(path.join(outer.root, ".project_manager", "install.json"), "{}");
  h.writeFile(path.join(inner, ".project_manager", "install.json"), "{}");
  const {createHooks} = require(path.join(lib, "pm-hook.cjs"));
  const fake = fakeContext({directory: outer.root});
  await createHooks({session: fake.ctx.session, directory: outer.root}).tool(toolEvent("read", "S", {}));
  assert.deepStrictEqual(outer.calls(), [["--home", inner, "hook", "opencode", "tool"]]);
});

h.test("N9 플러그인은 파일을 쓰지 않는다", async () => {
  const home = quietHome("no writes");
  const user = h.freshDir("no writes user");
  const listing = (folder) => fs.readdirSync(folder, {recursive: true, withFileTypes: true}).filter((entry) => entry.isFile())
    .map((entry) => path.join(entry.parentPath || entry.path, entry.name)).sort()
    .map((file) => [file, fs.readFileSync(file).toString("base64")]);
  const before = [listing(home.root), listing(user)];
  const saved = [process.env.HOME, process.env.USERPROFILE];
  Object.assign(process.env, {HOME: user, USERPROFILE: user});
  try {
    const hooks = hooksOf(home);
    await hooks.tool(toolEvent("write", "S", {path: "a", content: "x"}));
    await hooks.prompt(promptEvent("S", "x"));
    await hooks.context(contextEvent("S"));
    await hooks.event(stepEnded("S", {input: 1}));
    await hooks.event(compactionEnded("S"));
  } finally {
    [["HOME", saved[0]], ["USERPROFILE", saved[1]]].forEach(([name, value]) => {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    });
  }
  assert.strictEqual(home.calls().length, 5);
  assert.deepStrictEqual([listing(home.root), listing(user)], before);
  assert.deepStrictEqual(systemTexts(contextEvent("S")), []);
});

h.run();
