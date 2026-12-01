"""세 하네스 에이전트가 pm-manager 스킬로 관리자 앱을 받아 띄우는지 (release tier · 기본 skip, T-1081).

PM 홈은 시험이 먼저 깐다(`pm_import --new`, upstream 은 이 PM 홈 모양의 가짜 사슬: 폴더 → 로컬 bare →
`git@github.com:example/project_manager.git`). 그 홈 엔진 사본의 `GITHUB_API` 한 줄만 시험 프로세스 안 가짜
릴리즈 서버 주소로 바꾸고(새 환경 변수·설정 키 없음), 자료 자리는 `XDG_DATA_HOME` 을 시험 폴더로 돌린다.
세션은 출하 권한 설정을 거쳐 돈다: Codex 는 workspace-write 와 출하 규칙, Claude Code 는 실제 로그인 그대로
`--setting-sources project --permission-mode dontAsk` 에 홈 settings.json 에서 읽은 출하 허용 항목 하나를
`--allowedTools` 로(인증 파일 복사·신뢰 기록 없음), OpenCode 는 출하 bash 허용 그대로다.
통과 여부는 세션이 끝난 뒤의 명령 결과(`_launch_problems`: 자료 자리 파일, 가짜 관리자 기록과 프로세스, 서버
요청)로만 정하고, 모델 출력은 실패 메시지에만 싣는다. 가짜 자산이 Linux 묶음이라 Linux 에서만 돈다.
"""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

import pytest

import pm_engine
from pm_engine.cli import config_manager

import _fake_release as fake
from _manager_home import known_ctx_env
from _opencode_model import LIVE_MODEL
from conftest import codex_auth_available, codex_live_env, drop_codex_auth, make_codex_home, run_codex_exec
from test_fresh_adopter_runtime_smoke import CLAUDE_MODEL, _live_env
from test_release_cluster import CODEX_MODEL, _run_opencode_live

REPO = Path(__file__).resolve().parents[1]
_RELEASE_LIVE = os.environ.get("PM_ORCH_LIVE_RELEASE") == "1"
_CLAUDE_TIMEOUT = int(os.environ.get("PM_ORCH_LIVE_RELEASE_CLAUDE_TIMEOUT", "600"))
_CODEX_TIMEOUT = int(os.environ.get("PM_ORCH_LIVE_RELEASE_CODEX_TIMEOUT", "600"))
_OPENCODE_TIMEOUT = int(os.environ.get("PM_ORCH_LIVE_RELEASE_TIMEOUT", "600"))
_LINUX = sys.platform == "linux"
_LINUX_REASON = "가짜 자산이 Linux 묶음"
_API_LINE = 'GITHUB_API = "https://api.github.com"\n'
_SKILL_COMMAND = "pm-config.sh manager"
TAG = pm_engine.ENGINE_REV
# 끝낸 프로세스가 사라질 때까지 기다리는 상한(부모가 거둬 갈 때까지).
_GONE_SECONDS = 5.0
_GONE_POLL_SECONDS = 0.05


def _git(*argv: str) -> None:
    env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull}
    subprocess.run(["git", *argv], check=True, capture_output=True, env=env)


def _upstream_chain(root: Path) -> Path:
    """이 PM 홈 모양의 사슬 — upstream 폴더의 origin 이 로컬 bare, 그 origin 이 GitHub 주소."""
    shared = root / "chain" / "shared.git"
    upstream = root / "chain" / "upstream"
    _git("init", "-q", "--bare", str(shared))
    _git("-C", str(shared), "remote", "add", "origin", f"git@github.com:{fake.OWNER}/{fake.REPO_NAME}.git")
    _git("init", "-q", str(upstream))
    _git("-C", str(upstream), "remote", "add", "origin", str(shared))
    return upstream


def _pm_home(root: Path, harness: str, api: str) -> Path:
    """하네스 하나로 PM 홈을 깔고 엔진 사본의 GitHub 주소 한 줄만 `api` 로 바꾼다."""
    home = root / f"home-{harness}"
    argv = [sys.executable, str(REPO / ".project_manager" / "tools" / "pm_import.py"), "--new", str(home),
            "--harness", harness, "--from", str(REPO), "--upstream", str(_upstream_chain(root)),
            "--name", "Adopter", "--fill", "manual"]
    proc = subprocess.run(argv, cwd=str(REPO), capture_output=True, text=True, encoding="utf-8", errors="replace",
                          env=known_ctx_env(native_bin=root / "known-ctx-native"), stdin=subprocess.DEVNULL)
    assert proc.returncode == 0, f"pm_import rc={proc.returncode}\n{proc.stdout[-2000:]}\n{proc.stderr[-2000:]}"
    engine = home / ".project_manager" / "tools" / "pm_engine" / "cli" / "config_manager.py"
    text = engine.read_text(encoding="utf-8")
    assert text.count(_API_LINE) == 1, f"{engine} 에 GitHub 주소 줄이 정확히 하나가 아니다"
    engine.write_text(text.replace(_API_LINE, f'GITHUB_API = "{api}"\n'), encoding="utf-8")
    return home


def _bundle() -> dict[str, bytes]:
    return {config_manager.LINUX_ASSET: fake.linux_bundle(fake.started_manager_script(config_manager.READY_PREFIX))}


def _tag_dir(data: Path) -> Path:
    return data / "project_manager" / "manager" / TAG


def _alive(pid: int) -> bool:
    """그 pid 의 프로세스가 돌고 있는가 — 끝나고 거둬지지 않은 프로세스(Z)는 돌고 있지 않다."""
    stat = Path(f"/proc/{pid}/stat")
    if not stat.exists():
        return False
    return stat.read_text(encoding="utf-8").rsplit(")", 1)[1].split()[0] != "Z"


def _launch_problems(data: Path, server: fake.FakeRelease) -> list[str]:
    """명령이 받아 띄웠는지 결과로 본다 — 어긋난 항목 목록(빈 목록이면 통과)."""
    tag_dir = _tag_dir(data)
    problems = []
    archive = tag_dir / config_manager.LINUX_ASSET
    served = server.assets[config_manager.LINUX_ASSET]
    if not archive.is_file():
        problems.append(f"받은 묶음 없음: {archive}")
    elif hashlib.sha256(archive.read_bytes()).hexdigest() != hashlib.sha256(served).hexdigest():
        problems.append(f"받은 묶음이 서버가 준 바이트와 다르다: {archive}")
    if archive.with_name(archive.name + ".partial").exists():
        problems.append("받다 만 파일(.partial)이 남았다")
    pid = fake.started_pid(tag_dir)
    if pid is None:
        problems.append(f"가짜 관리자 기록 없음: {fake.started_record(tag_dir)}")
    elif not _alive(pid):
        problems.append(f"가짜 관리자 프로세스 없음: pid {pid}")
    elif os.getsid(pid) != pid:
        problems.append(f"가짜 관리자가 자기 세션의 첫 프로세스가 아니다: pid {pid}, sid {os.getsid(pid)}")
    log = tag_dir / config_manager.LOG_NAME
    if not log.is_file() or not any(line.startswith(config_manager.READY_PREFIX)
                                    for line in log.read_text(encoding="utf-8").splitlines()):
        problems.append(f"관리자 기록에 주소 줄 없음: {log}")
    if len(server.api_requests()) != 1:
        problems.append(f"API 요청 수 {len(server.api_requests())} (1회여야 한다): {server.requests}")
    return problems


def _assert_launched(data: Path, server: fake.FakeRelease, harness: str, proc) -> None:
    problems = _launch_problems(data, server)
    if proc.returncode != 0:
        problems.insert(0, f"{harness} rc={proc.returncode}")
    assert not problems, (
        "\n".join(problems)
        + f"\n--- {harness} rc={proc.returncode} stdout(tail) ---\n{proc.stdout[-3000:]}"
        + f"\n--- stderr(tail) ---\n{proc.stderr[-1500:]}")


def _shipped_claude_entry(home: Path) -> str:
    """홈에 깔린 `.claude/settings.json` 의 allow 에서 스킬 명령을 담은 출하 항목 하나."""
    allow = json.loads((home / ".claude" / "settings.json").read_text(encoding="utf-8"))["permissions"]["allow"]
    entries = [entry for entry in allow if _SKILL_COMMAND in entry]
    assert len(entries) == 1, f"출하 허용 목록에서 {_SKILL_COMMAND} 를 담은 항목이 1개가 아니다: {entries}"
    return entries[0]


@pytest.mark.release
@pytest.mark.skipif(not _RELEASE_LIVE or not _LINUX or not shutil.which("claude"),
                    reason="관리자 받기 라이브(claude) — PM_ORCH_LIVE_RELEASE=1 + Linux + claude CLI 필요.")
def test_pm_manager_live_claude(harness_tmp_path):
    data = harness_tmp_path / "data"
    with fake.FakeRelease(TAG, _bundle()) as server:
        home = _pm_home(harness_tmp_path, "claude", server.base)
        try:
            proc = subprocess.run(
                ["claude", "-p", "--model", CLAUDE_MODEL, "--setting-sources", "project",
                 "--permission-mode", "dontAsk", "--allowedTools", _shipped_claude_entry(home),
                 "--no-session-persistence", "/pm-manager"],
                cwd=str(home), capture_output=True, text=True, encoding="utf-8", errors="replace",
                env={**_live_env(CLAUDE_MODEL), "XDG_DATA_HOME": str(data)}, stdin=subprocess.DEVNULL,
                timeout=_CLAUDE_TIMEOUT)
            _assert_launched(data, server, "claude", proc)
        finally:
            fake.stop_started_manager(_tag_dir(data))


@pytest.mark.release
@pytest.mark.skipif(not _RELEASE_LIVE or not _LINUX or not shutil.which("codex") or not codex_auth_available(),
                    reason="관리자 받기 라이브(codex) — PM_ORCH_LIVE_RELEASE=1 + Linux + codex auth 필요.")
def test_pm_manager_live_codex(harness_tmp_path):
    data = harness_tmp_path / "data"
    with fake.FakeRelease(TAG, _bundle()) as server:
        home = _pm_home(harness_tmp_path, "codex", server.base)
        codex_home = make_codex_home(harness_tmp_path)
        try:
            proc = run_codex_exec("$pm-manager", home, codex_home, model=CODEX_MODEL, timeout=_CODEX_TIMEOUT,
                                  env={**codex_live_env(codex_home), "XDG_DATA_HOME": str(data)})
            _assert_launched(data, server, "codex", proc)
        finally:
            drop_codex_auth(codex_home)
            fake.stop_started_manager(_tag_dir(data))


@pytest.mark.release
@pytest.mark.skipif(not _RELEASE_LIVE or not _LINUX or not shutil.which("opencode"),
                    reason="관리자 받기 라이브(opencode) — PM_ORCH_LIVE_RELEASE=1 + Linux + opencode CLI 필요.")
def test_pm_manager_live_opencode(harness_tmp_path):
    data = harness_tmp_path / "data"
    with fake.FakeRelease(TAG, _bundle()) as server:
        home = _pm_home(harness_tmp_path, "opencode", server.base)
        try:
            proc = _run_opencode_live(
                ["opencode", "run", "--standalone", "--agent", "build", "--auto", "-m", LIVE_MODEL, "/pm-manager"],
                cwd=home, env={**_live_env(LIVE_MODEL), "XDG_DATA_HOME": str(data)}, timeout=_OPENCODE_TIMEOUT)
            _assert_launched(data, server, "opencode", proc)
        finally:
            fake.stop_started_manager(_tag_dir(data))


# ── 모델 없이 매 회귀에 도는 확인 ──────────────────────────────────────────────


def _run_skill_command(home: Path, data: Path) -> subprocess.CompletedProcess:
    """스킬이 시키는 한 줄을 하네스 없이 홈에서 그대로 실행한다."""
    return subprocess.run(["./pm-config.sh", "manager"], cwd=str(home), capture_output=True, text=True,
                          encoding="utf-8", errors="replace", stdin=subprocess.DEVNULL,
                          env={**os.environ, "XDG_DATA_HOME": str(data)})


@pytest.mark.skipif(not _LINUX, reason=_LINUX_REASON)
def test_manager_fetch_judgement_passes_without_a_model(harness_tmp_path):
    data = harness_tmp_path / "data"
    with fake.FakeRelease(TAG, _bundle()) as server:
        home = _pm_home(harness_tmp_path, "claude", server.base)
        try:
            proc = _run_skill_command(home, data)
            assert proc.stdout.startswith(f"관리자 창을 띄웠다: {TAG} ("), proc.stdout + proc.stderr
            _assert_launched(data, server, "pm-config", proc)
        finally:
            fake.stop_started_manager(_tag_dir(data))


@pytest.mark.skipif(not _LINUX, reason=_LINUX_REASON)
def test_manager_fetch_judgement_catches_a_missing_launch(harness_tmp_path):
    data = harness_tmp_path / "data"
    with fake.FakeRelease(TAG, _bundle()) as server:
        home = _pm_home(harness_tmp_path, "claude", server.base)
        problems = _launch_problems(data, server)              # 명령을 돌리지 않은 홈
        assert any("받은 묶음 없음" in p for p in problems), problems
        assert any("가짜 관리자 기록 없음" in p for p in problems), problems
        assert any("API 요청 수 0" in p for p in problems), problems
        assert _run_skill_command(home, data).returncode == 0
        assert _launch_problems(data, server) == []
        pid = fake.started_pid(_tag_dir(data))
        os.kill(pid, signal.SIGTERM)                           # 띄운 뒤 그 프로세스가 끝난 홈(기록은 그대로)
        deadline = time.monotonic() + _GONE_SECONDS
        while _alive(pid) and time.monotonic() < deadline:
            time.sleep(_GONE_POLL_SECONDS)
        assert any(f"가짜 관리자 프로세스 없음: pid {pid}" in p for p in _launch_problems(data, server))
