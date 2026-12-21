// OpenCode subagent delegation-channel guard.
// The engine (`pm hook opencode delegate-channel`) owns normalization, roles,
// configuration, and decisions.  This module owns only the measured OpenCode hook
// surface and subprocess/warning wiring.
const fs = require("node:fs");
const path = require("node:path");
const childProcess = require("node:child_process");
const { createWarningChannel } = require("./warning-channel-core.cjs");

// The engine root comes from this file's own location: hooks always install at
// `<root>/.opencode/lib/*.cjs` (`pm import` fixes that depth).  Walking ancestors picks the
// outer project inside nested trees, which would pass the outer project as --home.
const ENGINE_ROOT = path.resolve(__dirname, "..", "..");

// A live probe on OpenCode 2.3.0 measured the tool `execute.before` event
// {tool:"subagent",sessionID,agent,messageID,id,input} with
// input={agent,description,prompt}.  input.agent is the bare agent name with no
// prefix, and throwing here blocks the spawn before the background child session
// exists (the error reaches the model as the tool result).
const DEFAULT_SURFACE = Object.freeze({
  toolName: "subagent",
  roleArgKey: "agent",
  roleValuePrefix: "",
  enforceDeny: true,
});

// 판정을 얻지 못한 도구 호출을 막는 오류 — 원인과 다음에 할 일을 싣는다. 판정 경계와 위임 채널이 함께 쓴다.
function noVerdict(guard, cause) {
  return new Error(
    `[${guard}/판정 실패] 이 도구 호출의 판정을 얻지 못해 실행하지 않았다(${cause}). 같은 호출을 한 번 다시 실행하라. `
    + "다시 실행해도 이 문구가 나오면 멈추고 사용자에게 이 문구를 그대로 보여라.",
  );
}

function validJudgment(value) {
  return value
    && ["allow", "deny"].includes(value.verdict)
    && ["reason", "harness", "model"].every((key) => typeof value[key] === "string");
}

// 엔진은 이 PC 의 pm 이고 PATH 에서 찾는다. 셸 없이 띄우고 홈은 --home 으로 넘긴다.
// 맨 이름을 그대로 띄우지 않는다: OpenCode 가 싣는 Bun 의 Windows spawnSync 는 맨 이름을 PATH 보다 자식의 현재
// 폴더에서 먼저 찾는다(2026-12-22 실측, OpenCode 2.3.0). 그래서 PATH 항목을 차례로 훑어(Windows 는 PATHEXT 확장자를
// 차례로) 찾은 절대 경로로 띄운다. 현재 폴더는 PATH 에 그 폴더가 들어 있을 때만 보고, 빈 항목은 보지 않는다.
const PM_PROGRAM = "pm";
// PATH 항목에서 건너뛰는 찾기 오류(그 자리에 실행할 파일이 없음).
const LOOKUP_MISS_CODES = new Set(["ENOENT", "ENOTDIR", "EACCES"]);

// 그 자리가 실행할 수 있는 파일인가. Windows 에는 실행 권한 비트가 없어 파일인지만 본다.
function executableFile(candidate, platform) {
  let stat;
  try {
    stat = fs.statSync(candidate);
  } catch (error) {
    if (LOOKUP_MISS_CODES.has(error.code)) return false;
    throw error;
  }
  if (!stat.isFile()) return false;
  if (platform === "win32") return true;
  try {
    fs.accessSync(candidate, fs.constants.X_OK);
    return true;
  } catch (error) {
    if (error.code === "EACCES") return false;
    throw error;
  }
}

// PATH 에서 처음 찾은 pm 의 절대 경로. 없으면 null. Windows 확장자는 소문자로 붙인다(파일 이름은 대소문자를 가리지 않는다).
function findPm(env = process.env, platform = process.platform, isExecutable = executableFile) {
  const paths = platform === "win32" ? path.win32 : path.posix;
  const names = platform === "win32"
    ? String(env.PATHEXT || "").split(";").filter(Boolean).map((extension) => PM_PROGRAM + extension.toLowerCase())
    : [PM_PROGRAM];
  for (const raw of String(env.PATH || "").split(paths.delimiter)) {
    const folder = platform === "win32" ? raw.replace(/^"(.*)"$/, "$1") : raw;
    if (!folder) continue;
    for (const name of names) {
      const candidate = paths.resolve(folder, name);
      if (isExecutable(candidate, platform)) return candidate;
    }
  }
  return null;
}

// pm 을 한 번 띄운다. PATH 에 pm 이 없으면 띄우지 않고 맨 이름을 띄우지 못했을 때와 같은 결과(ENOENT)를 돌려준다.
function spawnPm(spawnSync, args, options) {
  const program = findPm();
  if (program === null) {
    const error = Object.assign(new Error(`spawnSync ${PM_PROGRAM} ENOENT`), {code: "ENOENT", path: PM_PROGRAM});
    return {error, status: null, signal: null};
  }
  return spawnSync(program, args, options);
}

function compactOutput(value) {
  return String(value || "").replace(/\s+/g, " ").trim();
}

function processFailure(result, phase) {
  if (!result) return `${phase} subprocess 결과 없음`;
  if (result.error && (result.status === null || result.status === undefined)) {
    const code = result.error.code ? String(result.error.code) : "오류";
    const detail = compactOutput(result.error.message || result.error);
    return `${phase} 실행 불가(${code}${detail ? `: ${detail}` : ""})`;
  }
  // A concrete status is authoritative even when a sandbox annotates the
  // completed child with EPERM.
  if (result.status !== 0) {
    const detail = compactOutput(result.stderr || result.stdout);
    return `${phase} rc=${result.status}${detail ? `(${detail})` : ""}`;
  }
  return null;
}

function judgeDelegation(
  root,
  cwd,
  agentName,
  tier,
  spawnSync = childProcess.spawnSync,
) {
  const args = [
    "--home", root, "hook", "opencode", "delegate-channel", "--role", String(agentName || ""),
    "--cwd", String(cwd || root),
  ];
  if (tier) args.push("--tier", String(tier));
  let result;
  try {
    result = spawnPm(spawnSync, args, {encoding: "utf8", input: ""});
  } catch (error) {
    throw new Error(`판정 예외(${error && error.message ? error.message : String(error)})`);
  }
  const failure = processFailure(result, "판정");
  if (failure) throw new Error(failure);
  try {
    const lines = String(result.stdout || "").trim().split(/\r?\n/);
    if (lines.length !== 1 || !lines[0]) throw new Error("한 줄 JSON 아님");
    const parsed = JSON.parse(lines[0]);
    if (!validJudgment(parsed)) throw new Error("판정 JSON 계약 불일치");
    return parsed;
  } catch (error) {
    throw new Error(`판정 JSON 파싱 실패(${error.message})`);
  }
}

function resolveSurface(overrides = {}) {
  return Object.freeze({
    ...DEFAULT_SURFACE,
    ...overrides,
  });
}

function agentNameFromArgs(args, surface) {
  const raw = args && args[surface.roleArgKey];
  if (typeof raw !== "string") return null;
  const prefix = String(surface.roleValuePrefix || "");
  if (prefix && raw.startsWith(prefix)) return raw.slice(prefix.length);
  return raw;
}

function makeDelegateChannelPlugin(
  judge = judgeDelegation,
  surfaceOverrides = {},
) {
  const surface = resolveSurface(surfaceOverrides);
  return {
    id: "pm.delegate-channel",
    async setup(ctx) {
      const cwd = ctx.location.directory;
      const root = ENGINE_ROOT;
      const warnings = createWarningChannel();

      await ctx.tool.hook("execute.before", async (event) => {
        const tool = String(event.tool || "").toLowerCase();
        if (tool !== String(surface.toolName).toLowerCase()) return;
        const agentName = agentNameFromArgs(event.input, surface);
        const sessionID = event.sessionID || "__global__";

        let judgment;
        try {
          // Tool name is the only prefilter.  Missing/unknown role values still
          // reach the engine so normalization and the allow+reason record stay in
          // the single decision truth.
          judgment = await judge(root, cwd, agentName === null ? "" : agentName, null);
          if (!validJudgment(judgment)) throw new Error("판정 결과 계약 불일치");
        } catch (error) {
          throw noVerdict("delegate-channel", error && error.message ? error.message : String(error));
        }

        if (judgment.verdict === "deny" && surface.enforceDeny) {
          throw new Error(judgment.reason);
        }
        if (
          judgment.reason.startsWith("[delegate-channel/warn]")
          || (judgment.verdict === "deny" && !surface.enforceDeny)
        ) {
          const text = judgment.verdict === "deny"
            ? `[delegate-channel/warn] advisory 로 수준 낮춤: ${judgment.reason}`
            : judgment.reason;
          warnings.publish(sessionID, text);
        }
      });
      await ctx.session.hook("context", (event) => warnings.inject(event));
    },
  };
}

const DelegateChannelPlugin = makeDelegateChannelPlugin();

module.exports = {
  DEFAULT_SURFACE,
  DelegateChannelPlugin,
  agentNameFromArgs,
  judgeDelegation,
  makeDelegateChannelPlugin,
  findPm,
  noVerdict,
  PM_PROGRAM,
  processFailure,
  resolveSurface,
  spawnPm,
  validJudgment,
};
