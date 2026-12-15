"""T-0641 OpenCode native task delegation-channel adapter tests."""

from __future__ import annotations

from pm_engine.app import delegate_channel
from pm_engine.infra import pm_paths

from pm_engine.infra import pm_paths

import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest

from _opencode_plugin import FAKE_CONTEXT_JS


REPO = Path(__file__).resolve().parents[1]
OPEN_LIB = REPO / "templates" / "opencode" / ".opencode" / "lib"
OPEN_CORE = OPEN_LIB / "delegate-channel-core.cjs"
OPEN_WARNING = OPEN_LIB / "warning-channel-core.cjs"
OPEN_GIT_TARGET_REPO = OPEN_LIB / "git-check-core.cjs"
OPEN_PLUGIN = (
    REPO / "templates" / "opencode" / ".opencode" / "plugins" / "delegate-channel.js"
)
GUARD_PY = REPO / ".project_manager" / "tools" / "delegate_channel_guard.py"
ROLES = ("developer", "code-reviewer", "researcher", "architect")


def _node() -> str:
    node = shutil.which("node")
    if node is None:
        pytest.skip("node executable unavailable; OpenCode adapter coverage skipped")
    return node


def _install_core(root: Path, *, with_engine: bool) -> Path:
    """core 사본을 픽스처의 `<root>/.opencode/lib/` 에 둔다 — 설치 구성 그대로.

    core 는 엔진 루트를 자기 위치(`path.resolve(__dirname, "..", "..")`)에서 내므로, 판정
    엔진의 존재 여부는 이 픽스처 안에서 정해진다.
    """
    lib = root / ".opencode" / "lib"
    lib.mkdir(parents=True)
    for name in ("delegate-channel-core.cjs", "warning-channel-core.cjs"):
        shutil.copyfile(OPEN_LIB / name, lib / name)
    if with_engine:
        tools = root / ".project_manager" / "tools"
        tools.mkdir(parents=True)
        (tools / GUARD_PY.name).write_text("", encoding="utf-8")
        shutil.copyfile(GUARD_PY.with_name("python_floor.py"), tools / "python_floor.py")
    return lib


def test_opencode_plugin_shape_defaults_and_no_javascript_role_truth():
    assert OPEN_CORE.is_file() and OPEN_WARNING.is_file() and OPEN_PLUGIN.is_file()
    plugin = OPEN_PLUGIN.read_text(encoding="utf-8")
    core = OPEN_CORE.read_text(encoding="utf-8")
    git_target_repo = OPEN_GIT_TARGET_REPO.read_text(encoding="utf-8")
    assert "export const" not in plugin
    assert plugin.count("export default") == 1 and "export default core.DelegateChannelPlugin;" in plugin
    assert 'toolName: "subagent"' in core
    assert 'roleArgKey: "agent"' in core
    assert 'roleValuePrefix: ""' in core
    assert "enforceDeny: true" in core
    assert "OpenCode 2.3.0" in core
    assert "const cwd = ctx.location.directory;" in core
    assert 'require("./warning-channel-core.cjs")' in core
    assert 'require("./warning-channel-core.cjs")' in git_target_repo
    for role in ROLES:
        assert f'"{role}"' not in core, f"JS must not duplicate Python role literal {role}"


def test_opencode_non_delegation_agent_record_does_not_inject_context(tmp_path):
    """Unknown built-ins such as general are recorded by Python without alert fatigue."""
    judgment = delegate_channel._decide_agent_input(pm_paths.home_at(tmp_path), "general", "opencode")
    assert judgment["verdict"] == "allow"
    assert "delegate-channel/record" in judgment["reason"]
    assert "delegate-channel/warn" not in judgment["reason"]

    script = FAKE_CONTEXT_JS + r'''
const assert = require("node:assert");
const m = require("./delegate-channel-core.cjs");
const judgment = JSON.parse(process.env.QUIET_JUDGMENT);
(async () => {
  const hooks = await setupPlugin(m.makeDelegateChannelPlugin(() => judgment), {directory: "/repo"});
  await hooks.tool["execute.before"](toolEvent("subagent", "general-session", {agent: "general"}));
  const context = contextEvent("general-session");
  await hooks.session.context(context);
  assert.deepStrictEqual(context.system, []);
  console.log("QUIET_GENERAL_OK");
})().catch((error) => { console.error(error); process.exit(1); });
'''
    result = subprocess.run(
        [_node(), "-e", script],
        cwd=OPEN_LIB,
        env={**os.environ, "QUIET_JUDGMENT": json.dumps(judgment)},
        check=True,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert "QUIET_GENERAL_OK" in result.stdout


def test_opencode_delegate_channel_cwd_source_is_the_session_directory(tmp_path):
    """판정 대상 cwd 출처는 플러그인 컨텍스트의 세션 폴더(`ctx.location.directory`)다.

    opencode 2.x 상주 서비스는 플러그인 프로세스 폴더가 세션 폴더가 아니다(실측 2.3.0: $HOME) — 프로세스
    폴더를 쓰면 판정이 다른 폴더를 받는다. 엔진 루트는 자기 설치 위치에서 받는다.
    """
    lib = _install_core(tmp_path / "install", with_engine=True)
    script = FAKE_CONTEXT_JS + r"""
const assert = require("node:assert");
const m = require("./delegate-channel-core.cjs");
(async () => {
  const seen = [];
  const judge = (_root, cwd) => {
    seen.push(cwd);
    return {
      verdict: "allow", reason: "[delegate-channel/allow] fixture",
      harness: "opencode", model: "fixture",
    };
  };
  const hooks = await setupPlugin(m.makeDelegateChannelPlugin(judge), {directory: "/repo"});
  await hooks.tool["execute.before"](toolEvent("subagent", "cwd-source", {agent: "prober"}));
  assert.deepStrictEqual(seen, ["/repo"]);
  console.log("DELEGATE_CWD_SOURCE_OK");
})().catch((error) => { console.error(error); process.exit(1); });
"""
    result = subprocess.run(
        [_node(), "-e", script], cwd=lib, check=True,
        capture_output=True, text=True, encoding="utf-8",
    )
    assert "DELEGATE_CWD_SOURCE_OK" in result.stdout
