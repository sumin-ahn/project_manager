// OpenCode 훅과 `pm hook opencode <이름>` 사이. 판정, 안내, 세션마다의 상태는 모두 `pm` 이 정한다. 이 파일은 훅의 값을 그대로 넘기고, 받은
// 글을 던지거나 넣기만 한다. 답의 글을 풀어 보지 않고 파일을 쓰지 않는다. `pm` 을 부르지 못한 도구 호출과 입력은 막는다.
const fs = require("node:fs");
const path = require("node:path");
const childProcess = require("node:child_process");

// 엔진 루트는 이 파일의 자리에서 나온다(`<홈>/.opencode/lib/`). 조상을 훑으면 겹친 홈에서 바깥 홈을 고른다.
const ENGINE_ROOT = path.resolve(__dirname, "..", "..");
const MAX_REPLY_BYTES = 1024 * 1024;
const LOOKUP_TIMEOUT_MS = 1000;
const PARENT_LIMIT = 32;
const EVENT_TYPES = Object.freeze(["session.step.ended", "session.compaction.ended"]);

// 판정을 얻지 못한 도구 호출을 막는 오류 — 원인과 다음에 할 일을 싣는다. 판정 경계와 위임 채널이 함께 쓴다.
function noVerdict(guard, cause) {
  return new Error(
    `[${guard}/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다(${cause}). 같은 호출을 한 번 다시 실행하라. `
    + "다시 실행해도 이 문구가 나오면 멈추고 사용자에게 이 문구를 그대로 보여라.",
  );
}

// 엔진은 PATH 의 pm 이다. 맨 이름을 띄우면 Bun 의 Windows spawnSync 가 자식의 현재 폴더에서 먼저 찾으므로(2026-12-22 실측, OpenCode 2.3.0)
// PATH 항목을 차례로 훑어 찾은 절대 경로로 띄운다. 빈 항목은 보지 않는다.
const PM_PROGRAM = "pm";
const LOOKUP_MISS_CODES = ["ENOENT", "ENOTDIR", "EACCES"];

// 그 자리가 실행할 수 있는 파일인가. Windows 에는 실행 권한 비트가 없어 파일인지만 본다.
function executableFile(candidate, platform) {
  try {
    if (!fs.statSync(candidate).isFile()) return false;
    if (platform !== "win32") fs.accessSync(candidate, fs.constants.X_OK);
    return true;
  } catch (error) {
    if (LOOKUP_MISS_CODES.includes(error.code)) return false;
    throw error;
  }
}

// PATH 에서 처음 찾은 pm 의 절대 경로. 없으면 null. Windows 는 PATHEXT 의 확장자를 소문자로 붙인다.
function findPm(env = process.env, platform = process.platform, isExecutable = executableFile) {
  const windows = platform === "win32";
  const paths = windows ? path.win32 : path.posix;
  const names = windows
    ? String(env.PATHEXT || "").split(";").filter(Boolean).map((extension) => PM_PROGRAM + extension.toLowerCase())
    : [PM_PROGRAM];
  const folders = String(env.PATH || "").split(paths.delimiter).map((raw) => (windows ? raw.replace(/^"(.*)"$/, "$1") : raw));
  const candidates = folders.filter(Boolean).flatMap((folder) => names.map((name) => paths.resolve(folder, name)));
  return candidates.find((candidate) => isExecutable(candidate, platform)) || null;
}

// pm 을 한 번 띄운다. 없으면 맨 이름을 띄우지 못했을 때와 같은 결과(ENOENT)다.
function spawnPm(spawnSync, args, options) {
  const program = findPm();
  if (program !== null) return spawnSync(program, args, options);
  return {error: Object.assign(new Error(`spawnSync ${PM_PROGRAM} ENOENT`), {code: "ENOENT", path: PM_PROGRAM}), status: null, signal: null};
}

const compactOutput = (value) => String(value || "").replace(/\s+/g, " ").trim();
const reasonOf = (error) => (error && error.message ? error.message : String(error));

// 부름의 실패 까닭. 성공이면 null. 종료 코드가 있으면 그것이 답이다(끝난 자식에 EPERM 이 붙어도 그렇다).
function processFailure(result, phase) {
  if (!result) return `${phase} subprocess 결과 없음`;
  if (result.error && (result.status === null || result.status === undefined)) {
    const detail = compactOutput(result.error.message || result.error);
    return `${phase} 실행 불가(${result.error.code || "오류"}${detail ? `: ${detail}` : ""})`;
  }
  if (result.status === 0) return null;
  const detail = compactOutput(result.stderr || result.stdout);
  return `${phase} rc=${result.status}${detail ? `(${detail})` : ""}`;
}

// 표준 출력의 글(끝 줄바꿈 하나를 뗌). 빈 글은 낼 것이 없음이다. 실패는 까닭을 담은 Error 다.
// 시간 제한을 주지 않는다. Bun 의 Windows spawnSync 는 제한을 앞 부름이 끝난 때부터 재서, 오래 쉰 뒤에는 띄우자마자 끝낸다.
function call(name, payload) {
  const result = spawnPm(childProcess.spawnSync, ["--home", ENGINE_ROOT, "hook", "opencode", name],
    {encoding: "utf8", input: JSON.stringify(payload), maxBuffer: MAX_REPLY_BYTES});
  const failure = processFailure(result, "판정");
  if (failure) throw new Error(failure);
  return String(result.stdout).replace(/\r?\n$/, "");
}

async function lookUp(session, sessionID) {
  let timer;
  const late = new Promise((_resolve, reject) => {
    timer = setTimeout(() => reject(new Error(`세션 ${sessionID} 조회 시간 초과`)), LOOKUP_TIMEOUT_MS);
  });
  try {
    return await Promise.race([session.get({sessionID}), late]);
  } finally {
    clearTimeout(timer);
  }
}

// 부모를 끝까지 따라 올라간 세션 번호. 부모 고리도 단수 상한에서 실패로 끝난다.
async function rootOf(session, sessionID) {
  let current = sessionID;
  for (let depth = 0; depth < PARENT_LIMIT; depth += 1) {
    const found = await lookUp(session, current);
    if (!found.parentID) return current;
    current = found.parentID;
  }
  throw new Error(`세션 ${sessionID} 의 부모가 ${PARENT_LIMIT}단을 넘는다`);
}

function createHooks({session, directory}) {
  const ask = async (name, sessionID, fields) => call(name, {
    session_id: sessionID, root_id: await rootOf(session, sessionID), cwd: directory, ...fields,
  });
  let events = Promise.resolve();

  async function tool(event) {
    let text;
    try {
      text = await ask("tool", event.sessionID, {tool_name: event.tool, tool_input: event.input});
    } catch (error) {
      throw noVerdict("git-check", reasonOf(error));
    }
    if (text) throw new Error(text);
  }

  async function prompt(event) {
    let text;
    try {
      text = await ask("prompt", event.sessionID, {prompt: event.prompt.text || ""});
    } catch (error) {
      throw new Error(`[pm-hook/입력 거부] 입력을 처리하지 못했다(${reasonOf(error)}). pm 을 고친 뒤 다시 보낸다.`);
    }
    if (text) throw new Error(text);
  }

  async function context(event) {
    await events;
    const text = await ask("context", event.sessionID, {model: event.model}).catch((error) => `[pm-hook] ${reasonOf(error)}`);
    if (text) event.system.push({type: "text", text});
  }

  async function handle({type, data}) {
    const text = await ask("event", data.sessionID, {type, tokens: data.tokens});
    if (text) await session.synthetic({sessionID: data.sessionID, text, resume: false});
  }

  // 온 차례대로 하나씩 처리한다. 실패는 서비스의 표준 오류에 남고 다음 이벤트를 막지 않는다.
  function event(value) {
    events = events.then(() => handle(value)).catch((error) => { process.stderr.write(`[pm-hook] ${reasonOf(error)}\n`); });
    return events;
  }

  return {tool, prompt, context, event};
}

const PmHookPlugin = {
  id: "pm.hook",
  async setup(ctx) {
    const hooks = createHooks({session: ctx.session, directory: ctx.location.directory});
    await ctx.tool.hook("execute.before", hooks.tool);
    await ctx.session.hook("prompt", hooks.prompt);
    await ctx.session.hook("context", hooks.context);
    const controller = new AbortController();
    const received = ctx.event.subscribe({types: EVENT_TYPES, signal: controller.signal});
    (async () => { for await (const value of received) hooks.event(value); })();
    return () => controller.abort();
  },
};

module.exports = {PM_PROGRAM, PmHookPlugin, createHooks, findPm, noVerdict, processFailure, spawnPm};
