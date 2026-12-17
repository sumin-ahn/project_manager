// OpenCode subagent delegation-channel guard.
// The engine (`pm hook opencode delegate-channel`) owns normalization, roles,
// configuration, and decisions.  This module owns only the measured OpenCode hook
// surface and subprocess/warning wiring.
const path = require("node:path");
const childProcess = require("node:child_process");
const { createWarningChannel } = require("./warning-channel-core.cjs");

// The engine root comes from this file's own location: hooks always install at
// `<root>/.opencode/lib/*.cjs` (pm_import fixes that depth), the same rule as the
// Python tools' `Path(__file__).resolve().parents[2]`.  Walking ancestors picks the
// outer project inside nested trees.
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

// 홈의 엔진 실행 파일 — 플러그인 위치에서 두 단계 위(ENGINE_ROOT)의 `.project_manager/bin/pm`(Windows `pm.exe`).
function pmCommand(root, platform = process.platform) {
  return path.join(root, ".project_manager", "bin", platform === "win32" ? "pm.exe" : "pm");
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
  platform = process.platform,
) {
  const args = [
    "--home", root, "hook", "opencode", "delegate-channel", "--role", String(agentName || ""),
    "--cwd", String(cwd || root),
  ];
  if (tier) args.push("--tier", String(tier));
  let result;
  try {
    result = spawnSync(pmCommand(root, platform), args, {encoding: "utf8", input: ""});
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
  noVerdict,
  pmCommand,
  processFailure,
  resolveSurface,
  validJudgment,
};
