// OpenCode subagent delegation-channel guard.
// The engine (`pm hook opencode delegate-channel`) owns normalization, roles,
// configuration, and decisions.  This module owns only the measured OpenCode hook
// surface and subprocess/warning wiring.
const path = require("node:path");
const childProcess = require("node:child_process");
const {PM_PROGRAM, findPm, noVerdict, processFailure, spawnPm} = require("./pm-hook.cjs");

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

// 세션별 경고 한 칸을 다음 모델 호출의 시스템 문구에 한 번 싣는다.
function sessionKey(value) {
  return value ? String(value) : "__global__";
}

function createWarningChannel() {
  const pending = new Map();

  function publish(sessionID, text) {
    pending.set(sessionKey(sessionID), String(text));
  }

  // session `context` 훅 이벤트: { sessionID, system: [{ type: "text", text }, ...] } 를 고쳐 쓴다.
  function inject(event) {
    const key = sessionKey(event.sessionID);
    const text = pending.get(key) || pending.get("__global__");
    if (!text) return;
    event.system.push({ type: "text", text });
    pending.delete(key);
    if (key !== "__global__") pending.delete("__global__");
  }

  return { inject, publish };
}

function validJudgment(value) {
  return value
    && ["allow", "deny"].includes(value.verdict)
    && ["reason", "harness", "model"].every((key) => typeof value[key] === "string");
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
