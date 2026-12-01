"""릴리즈 라이브 시험 단위 테스트 — `board.py live-test record/check` (T-0221·ADR-0039 D2).

`live-test record` 는 실행 홈 local.conf 의 `qa.live.cmd` 를 대상 트리에서 실행하고 rc 로만
판정해 `.local/live-test.json` 에 기록한다(실행=기록). `live-test check --rev <sha>` 는 보호훅이
push HEAD 의 green 을 소비하는 채널이다. 단위 시험은 `subprocess.run` 대역으로 rc 를 주입하고
worktree HEAD 는 `_git_head_at` 대역으로 격리한다. 실제 board.py 를 띄우는 시험은 pytest 가 아닌
짧은 파이썬 명령만 설정한다(라이브 실행 금지).

**hermetic 필수**: board.py 의 경로 전역(`REPO`·`LOCAL_DIR`·`LEASES_FILE`)이
import 시점에 실 repo 절대경로로 굳는다 — tmp 프로젝트로 재지정해 실 루트를 건드리지 않는다
(test_board_multipm.py 의 hermetic 패턴 동류).
"""
from __future__ import annotations

from pm_engine.infra import skill_inventory
from pm_engine.cli import board_cmd

from pm_engine.domain import render_rules

from pm_engine.app import completion_check
from pm_engine.cli import board_ticket


import argparse
import importlib.util
import json
import os
import re
import sys
import types
from pathlib import Path

import pytest
from _git_fixture import init_git_repo
from _slot_seed import SLOT, seed_slot
from _test_exec import python_shell_command
from pm_engine.domain import manifest_rules
from pm_engine.infra import conf_store, git, pm_paths, regression_store, review_rounds, ticket_store
from pm_engine.app import areas_registry, regression, release
from pm_engine.domain import review_form, review_state, round_rules

from pm_engine.cli import task_args
from pm_engine.app import update_plan
from pm_engine.infra import install_conf
from pm_engine.cli import regression_cmd
from pm_engine.cli import update_cmd
import subprocess

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"


def _local_conf_of(pm_update, root):
    """dest 의 local.conf 값 — 계획·렌더가 받는 conf (디스크 읽기는 호출 경계 한 번)."""
    return install_conf._read_local_conf(Path(root) / ".project_manager" / "local.conf")


# 시험이 실행 홈 local.conf 에 정하는 릴리즈 라이브 시험 명령(대역이 받으므로 실행되지 않는다).
_LIVE_TEST_COMMAND = "live-suite"
_LIVE_TEST_LINE = f"qa.live.cmd={_LIVE_TEST_COMMAND}\n"


def _set_live_test_command(root: Path, command: str = _LIVE_TEST_COMMAND) -> None:
    """`root` 의 local.conf 끝에 `qa.live.cmd` 를 덧붙인다(앞선 설정은 그대로 둔다)."""
    conf = root / ".project_manager" / "local.conf"
    conf.parent.mkdir(parents=True, exist_ok=True)
    conf.write_text((conf.read_text(encoding="utf-8") if conf.exists() else "")
                    + f"qa.live.cmd={command}\n", encoding="utf-8")


def _load_board():
    """board.py 를 (패키지 아님) importlib 로 경로 로드 — test_board_multipm 와 동일."""
    spec = importlib.util.spec_from_file_location("board", TOOLS / "board.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _load_pm_update():
    """pm_update.py 를 독립 로드 — `drift_changes`/`main` 직접 단위 테스트용(board 경유 없음)."""
    spec = importlib.util.spec_from_file_location("pm_update", TOOLS / "pm_update.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


@pytest.fixture(scope="module")
def _pm_update_module_cli():
    return _load_pm_update()


@pytest.fixture
def pm_update_module(_pm_update_module_cli, monkeypatch):
    from _manager_home import complete_in_process
    with complete_in_process(monkeypatch):
        yield _pm_update_module_cli


def _load_pm_render():
    return render_rules


@pytest.fixture
def live_board(tmp_path, monkeypatch):
    """fresh board 모듈 + live-test IO 전역을 tmp 로 재지정한 hermetic 인스턴스.

    슬롯 대여 기록에는 **작업 폴더 행** 하나를 깐다 → `_active_slot_path` 가 그 슬롯 트리를 낸다. 라이브
    시험 cwd 는 "행이 없으니 이 트리겠지" 대체가 아니라 행이 가리키는 경로다(작업 폴더가
    없는 홈은 fail-loud). worktree HEAD 는 `_git_head_at` 대역으로 고정.
    """
    proj = tmp_path / "proj"
    local = proj / ".project_manager" / ".local"
    seed_slot(proj)
    # 픽스처가 자기 저장소라고 선언한다 — 선언이 없으면 `_resolve_live_test_flag` 의
    # `git config core.hooksPath` 가 이 저장소를 답해 실 PM 홈의 live-test.json 을 쓴다.
    init_git_repo(proj)
    mod = _load_board()
    monkeypatch.setattr(mod, "REPO", proj)
    monkeypatch.setattr(git, "_git_head_at", lambda cwd: "cafef00dcafef00d0011223344556677")
    _set_live_test_command(proj)
    mod._proj = proj
    return mod


class _FakeRun:
    """subprocess.run 대역 — 고정 rc 를 돌려주고 호출을 기록한다.

    설정된 명령을 실기동하지 않고 rc 만 주입한다(엔진은 출력을 읽지 않는다). `_git_head_at` 은 별도
    대역이라 이 대역은 record 의 명령 실행만 받는다.
    """

    def __init__(self, rc: int, stdout: str = ""):
        self.rc = rc
        self.stdout = stdout
        self.calls: list[dict] = []

    def __call__(self, *args, **kwargs):
        self.calls.append({"args": args, "kwargs": kwargs})
        return types.SimpleNamespace(returncode=self.rc, stdout=self.stdout, stderr="")


class _ShellOnlySpy:
    """subprocess.run 대역 — `shell=True`(live-test 의 설정 명령 실행)만 가로채고
    그 외(엔진 drift 판정 내부의 `git ls-files` 등 list-argv 호출)는 실 `subprocess.run` 에 위임한다.

    drift-차단 테스트는 "라이브 실행 안 함"을 **부작용 없는 spy**로 단언해야 하는데, 무조건
    가로채는 `_FakeRun` 을 그대로 쓰면 `drift_changes` 내부의 정상 git 조회까지 고정 stdout 을
    돌려받아 파싱이 깨진다(list-argv 호출과 `shell=True` 호출이 같은 `subprocess.run` 을 공유).
    """

    def __init__(self, real_run, rc: int = 0, stdout: str = ""):
        self._real_run = real_run
        self.rc = rc
        self.stdout = stdout
        self.calls: list[dict] = []   # shell=True 호출만 기록(라이브 실행 호출 스펙트럼).

    def __call__(self, *args, **kwargs):
        if not kwargs.get("shell"):
            return self._real_run(*args, **kwargs)
        self.calls.append({"args": args, "kwargs": kwargs})
        return types.SimpleNamespace(returncode=self.rc, stdout=self.stdout, stderr="")


_DRIFT_MANIFEST_REL = ".project_manager/tools/widget.py"
_DRIFT_MANIFEST_TEXT = _DRIFT_MANIFEST_REL + "\n"
# tools/ 밖 drift 행 — `drift_changes` 는 엔진 코드 행(tools/ 아래)의 차이를 먼저 돌려준다(T-0951).
#   전체 계획(`_resolve_engine_sync_plan`)의 주입 지점까지 가야 하는 테스트가 이 행을 쓴다.
_DRIFT_NON_ENGINE_REL = "widget/widget.py"


def _seed_engine_drift_fixture(dest_root: Path, upstream_root: Path, *, drift: bool,
                               rel: str = _DRIFT_MANIFEST_REL) -> None:
    """`dest_root`(실행 엔진 사본)·`upstream_root` 에 매칭 `engine.manifest` + 파일 1개(`rel`)를 깐다.

    `drift=True` 면 `dest_root` 쪽 파일 바이트를 다르게 써 drift 1건을 만든다. `dest_root` 의
    `local.conf` 에 `upstream.path=<upstream_root>` 를 등록한다(둘 다 로컬 경로 — URL 클래스는
    별도 테스트가 문자열만으로 검증한다·네트워크 0 유지)."""
    for root in (dest_root, upstream_root):
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        (root / ".project_manager").mkdir(parents=True, exist_ok=True)
        (root / ".project_manager" / "engine.manifest").write_text(
            rel + "\n", encoding="utf-8")
    (upstream_root / rel).write_text("# widget v1\n", encoding="utf-8")
    (dest_root / rel).write_text(
        "# widget v1 — drifted\n" if drift else "# widget v1\n", encoding="utf-8")
    (dest_root / ".project_manager" / "local.conf").write_text(
        f"upstream.path={upstream_root}\n", encoding="utf-8")
    # 출하 인벤토리는 `git ls-files` 가 낸다 — 두 트리가 자기 저장소로 자기 파일을 추적해야
    # 답이 픽스처 자신의 함수가 된다(선언이 없으면 이 저장소의 빈 인벤토리를 받는다).
    for root in (dest_root, upstream_root):
        init_git_repo(root, commit="seed")


_DRY_RUN_CHANGE_RE = re.compile(r"^\s*\[(new|update|render|replace-dir)\]\s+(.+)$")
# 패키지 교체 행만 경로 뒤에 파일 수 꼬리가 붙는다 — 일반 파일 경로의 공백·괄호는 자르지 않는다.
_REPLACE_DIR_COUNTS_RE = re.compile(r" \(추가 \d+·변경 \d+·삭제 \d+\)$")
_PACKAGE_REL = manifest_rules._ENGINE_PACKAGE_REL


def _dry_run_change_path(line: str) -> str | None:
    """dry-run 변경 행 → 경로(라벨과 경로를 따로 잡고 replace-dir 행만 건수 꼬리를 뗀다)."""
    match = _DRY_RUN_CHANGE_RE.match(line)
    if match is None:
        return None
    label, path = match.groups()
    return _REPLACE_DIR_COUNTS_RE.sub("", path) if label == "replace-dir" else path


def _seed_package_drift_fixture(dest_root: Path, upstream_root: Path, *, dest_extra: dict) -> None:
    """엔진 패키지 행 하나만 등재한 픽스처 — upstream·dest 모두 keep.py, dest 에만 `dest_extra`."""
    for root in (dest_root, upstream_root):
        (root / _PACKAGE_REL).mkdir(parents=True, exist_ok=True)
        (root / _PACKAGE_REL / "keep.py").write_text("# keep\n", encoding="utf-8")
        (root / ".project_manager" / "engine.manifest").write_text(
            _PACKAGE_REL + "\n", encoding="utf-8")
    for rel, text in dest_extra.items():
        (dest_root / _PACKAGE_REL / rel).parent.mkdir(parents=True, exist_ok=True)
        (dest_root / _PACKAGE_REL / rel).write_text(text, encoding="utf-8")
    (dest_root / ".project_manager" / "local.conf").write_text(
        f"upstream.path={upstream_root}\n", encoding="utf-8")
    init_git_repo(upstream_root, commit="seed")


def _rec_args(cwd=None, repo=None, slot=None):
    return argparse.Namespace(action="record", rev=None, cwd=cwd, repo=repo, slot=slot)


def _chk_args(rev=None):
    return argparse.Namespace(action="check", rev=rev, cwd=None)


def _core_verify(home_root: Path, command: str = "core-full") -> None:
    """core 명령 출처 — PM 홈 자기 행(git 칸 = 홈 절대경로)의 검증 값 `command: <command>`."""
    (home_root / ".project_manager" / "areas.md").write_text(
        "| repo | prefix | git | verify | owner | base | protected | area_owner |\n"
        "|---|---|---|---|---|---|---|---|\n"
        f"| self |  | {home_root} | command: {command} | me | main |  | me |\n",
        encoding="utf-8")


def _platform_conf(live_board, monkeypatch, command="run-windows") -> None:
    """platform 선언을 좌표 둘 다에 깐다 — 홈(기록의 conf_anchor)과 실행 cwd(슬롯 트리).

    통과 조건은 platform 증거가 있으면 그 기록의 `conf_anchor`(홈)를, 없으면 실행 cwd(슬롯 대여 기록 행이
    가리키는 작업 폴더)를 선언 좌표로 읽는다. 두 좌표가 갈리는 것이 슬롯 구성의 평시다.
    """
    text = ("qa.platforms=windows\n"
            f"test.windows.cmd={command}\n")
    _core_verify(live_board._proj)
    monkeypatch.setattr(areas_registry, "self_repo_git", lambda home: str(home.root))
    home_conf = pm_paths.home_at(live_board.REPO).local_conf
    for conf in (home_conf, live_board._proj / SLOT / ".project_manager" / "local.conf"):
        conf.parent.mkdir(parents=True, exist_ok=True)
        conf.write_text(text + (_LIVE_TEST_LINE if conf == home_conf else ""), encoding="utf-8")
    monkeypatch.setattr(regression, "_run_regression_cmd", lambda command, cwd, env: (
        0, regression.PM_QA_RESULT_PREFIX + json.dumps({
            "platform": env["PM_QA_PLATFORM"], "head": env["PM_QA_EXPECTED_HEAD"],
            "status": "pass", "collected": 3,
        }) + "\n", "",
    ))


def _platform_regression_record(live_board, *, status="pass", head=None,
                                command="run-windows") -> dict:
    head = head or "cafef00dcafef00d0011223344556677"
    record = {
        "head": head, "status": status, "rc": 0 if status == "pass" else 1,
        "conf_anchor": str(live_board._proj.resolve()),
        "ts": "2026-08-28T00:00:00+00:00",
        "command": "core-full",
    }
    pm_paths.regression_flag(pm_paths.home_at(live_board.REPO)).write_text(json.dumps(record), encoding="utf-8")
    return record


def _read_flag(live_board) -> dict:
    return json.loads(pm_paths.live_test_flag(pm_paths.home_at(live_board.REPO)).read_text(encoding="utf-8"))


# ── update_plan.drift_changes — 판정 불능 클래스 전수 + 바이트 drift 판정 ─────────────

def test_drift_changes_detects_byte_diff(tmp_path, pm_update_module):
    """등재 파일 1개의 바이트가 다르면 그 relpath 1개가 changes 로 나온다."""
    dest, upstream = tmp_path / "dest", tmp_path / "upstream"
    _seed_engine_drift_fixture(dest, upstream, drift=True)
    assert update_plan.drift_changes(pm_paths.home_at(pm_update_module.REPO), dest) == [_DRIFT_MANIFEST_REL]

    # 엔진 패키지에서 대상 전용 모듈만 남은(삭제만 있는) 구성도 패키지 경로 한 건의 drift 다.
    package_dest, package_upstream = tmp_path / "package-dest", tmp_path / "package-upstream"
    _seed_package_drift_fixture(package_dest, package_upstream,
                                dest_extra={"obsolete.py": "# obsolete\n"})
    assert update_plan.drift_changes(
        pm_paths.home_at(package_dest), package_dest) == [_PACKAGE_REL]


def test_drift_changes_empty_when_in_sync(tmp_path, pm_update_module):
    """dest 가 upstream 과 byte-identical 이면 빈 목록(drift 0)."""
    dest, upstream = tmp_path / "dest", tmp_path / "upstream"
    _seed_engine_drift_fixture(dest, upstream, drift=False)
    assert update_plan.drift_changes(pm_paths.home_at(pm_update_module.REPO), dest) == []

    # 패키지가 맞고 캐시 디렉터리만 다르면 drift 0 이고, 판정은 아무것도 쓰지 않는다.
    from test_fresh_adopter_e2e import _snapshot_tree
    package_dest, package_upstream = tmp_path / "package-dest", tmp_path / "package-upstream"
    _seed_package_drift_fixture(package_dest, package_upstream,
                                dest_extra={"__pycache__/keep.cpython-311.pyc": "cache"})
    before = _snapshot_tree(package_dest)
    assert update_plan.drift_changes(pm_paths.home_at(package_dest), package_dest) == []
    assert _snapshot_tree(package_dest) == before
    assert (package_dest / _PACKAGE_REL / "__pycache__" / "keep.cpython-311.pyc").is_file()


def test_drift_changes_none_when_local_conf_absent(tmp_path, pm_update_module):
    """`local.conf` 자체가 없음 → None(판정 불능 클래스 ①)."""
    dest = tmp_path / "dest"
    dest.mkdir(parents=True)
    assert update_plan.drift_changes(pm_paths.home_at(pm_update_module.REPO), dest) is None


def test_drift_changes_none_when_upstream_key_absent(tmp_path, pm_update_module):
    """`local.conf` 는 있으나 `upstream.path=` 미등록 → None(판정 불능 클래스 ②)."""
    dest = tmp_path / "dest"
    (dest / ".project_manager").mkdir(parents=True)
    (dest / ".project_manager" / "local.conf").write_text(
        "project.name=x\n", encoding="utf-8")
    assert update_plan.drift_changes(pm_paths.home_at(pm_update_module.REPO), dest) is None


def test_drift_changes_none_when_upstream_is_url(tmp_path, pm_update_module):
    """upstream 이 URL(릴리스 추적 기본값) → None(판정 불능 클래스 ③ — 네트워크 0 유지·cache
    clone 필요)."""
    dest = tmp_path / "dest"
    (dest / ".project_manager").mkdir(parents=True)
    (dest / ".project_manager" / "local.conf").write_text(
        "upstream.path=https://example.invalid/framework.git\n", encoding="utf-8")
    assert update_plan.drift_changes(pm_paths.home_at(pm_update_module.REPO), dest) is None


def test_drift_changes_none_when_upstream_path_missing(tmp_path, pm_update_module):
    """upstream 경로가 디렉토리로 존재하지 않음(이동/삭제) → None(판정 불능 클래스 ④)."""
    dest = tmp_path / "dest"
    (dest / ".project_manager").mkdir(parents=True)
    (dest / ".project_manager" / "local.conf").write_text(
        f"upstream.path={tmp_path / 'nowhere'}\n", encoding="utf-8")
    assert update_plan.drift_changes(pm_paths.home_at(pm_update_module.REPO), dest) is None


def test_drift_changes_none_when_manifest_absent(tmp_path, pm_update_module):
    """`engine.manifest` 가 dest·source 양쪽 다 없음 → None(판정 불능 클래스 ⑤)."""
    dest, upstream = tmp_path / "dest", tmp_path / "upstream"
    (dest / ".project_manager").mkdir(parents=True)
    upstream.mkdir(parents=True)
    (dest / ".project_manager" / "local.conf").write_text(
        f"upstream.path={upstream}\n", encoding="utf-8")
    assert update_plan.drift_changes(pm_paths.home_at(pm_update_module.REPO), dest) is None


def test_drift_changes_matches_main_dry_run_relpaths(
        tmp_path, pm_update_module, monkeypatch, capsys):
    """`drift_changes` 와 `main(["--dry-run"])` 이 같은 픽스처에서 같은 relpath 집합을 낸다 —
    별도 diff 구현이 아니라 `plan()` 을 공유한다는 동치 증거(설계 결정: 별도 비교 구현 금지)."""
    dest, upstream = tmp_path / "dest", tmp_path / "upstream"
    _seed_engine_drift_fixture(dest, upstream, drift=True)
    monkeypatch.setattr(pm_update_module, "REPO", dest)   # self-location(--target 생략) 모드.
    rc = update_cmd.main(pm_paths.home_at(pm_update_module.REPO), ["--dry-run"])
    assert rc == 0
    out = capsys.readouterr().out
    dry_run_paths = {
        path for line in out.splitlines()
        if (path := _dry_run_change_path(line)) is not None
    }
    assert dry_run_paths == set(update_plan.drift_changes(pm_paths.home_at(pm_update_module.REPO), dest)) == {_DRIFT_MANIFEST_REL}

    # 패키지 교체 행 — 표시는 `[replace-dir] 경로 (추가·변경·삭제)` 이고 경로만 drift 집합과 같다.
    package_dest, package_upstream = tmp_path / "package-dest", tmp_path / "package-upstream"
    _seed_package_drift_fixture(package_dest, package_upstream,
                                dest_extra={"obsolete.py": "# obsolete\n"})
    assert update_cmd.main(pm_paths.home_at(package_dest), ["--dry-run"]) == 0
    out = capsys.readouterr().out
    assert f"  [replace-dir] {_PACKAGE_REL} (추가 0·변경 0·삭제 1)" in out, out
    dry_run_paths = {
        path for line in out.splitlines()
        if (path := _dry_run_change_path(line)) is not None
    }
    assert dry_run_paths == set(
        update_plan.drift_changes(pm_paths.home_at(package_dest), package_dest)) == {_PACKAGE_REL}
    # 건수 꼬리는 replace-dir 행에서만 뗀다 — 일반 파일 경로의 공백·괄호는 그대로다.
    assert _dry_run_change_path("  [update] docs/a (추가 1·변경 1·삭제 1)") == (
        "docs/a (추가 1·변경 1·삭제 1)")


def _seed_missing_source_fixture(dest_root: Path, upstream_root: Path) -> None:
    """manifest 가 등재하지만 upstream source 파일이 없는 픽스처(non-`@target-owned`) — 확정
    drift 0 과 구분되어야 하는 판정 불능이다."""
    for root in (dest_root, upstream_root):
        (root / ".project_manager").mkdir(parents=True, exist_ok=True)
        (root / ".project_manager" / "engine.manifest").write_text(
            _DRIFT_MANIFEST_REL + "\n", encoding="utf-8")
    (dest_root / ".project_manager" / "tools").mkdir(parents=True, exist_ok=True)
    (dest_root / ".project_manager" / "tools" / "widget.py").write_text(
        "# widget v1\n", encoding="utf-8")
    # upstream 쪽 widget.py 는 의도적으로 만들지 않는다 — source 부재.
    (dest_root / ".project_manager" / "local.conf").write_text(
        f"upstream.path={upstream_root}\n", encoding="utf-8")


def test_drift_changes_none_when_manifest_entry_source_missing(
        tmp_path, pm_update_module, monkeypatch, capsys):
    """manifest 가 등재한 source 파일이 upstream 에 없음(non-`@target-owned`) → None — 확정
    drift 0 과 판정 불능을 구분한다. plan()의 `missing`을 버리면 이 구성이 drift 0 으로
    오판된다(main 의 rc2·`[source 에 없음]` 과 같은 판정 신호를 공유한다는 증거)."""
    dest, upstream = tmp_path / "dest", tmp_path / "upstream"
    _seed_missing_source_fixture(dest, upstream)
    assert update_plan.drift_changes(pm_paths.home_at(pm_update_module.REPO), dest) is None, \
        "manifest 등재 source 부재를 확정 drift 0 으로 오판했다"

    monkeypatch.setattr(pm_update_module, "REPO", dest)
    rc = update_cmd.main(pm_paths.home_at(pm_update_module.REPO), ["--dry-run"])
    assert rc == 2
    err = capsys.readouterr().err
    assert "[source 에 없음]" in err


def test_drift_changes_detects_legacy_added_harness_block_rebuild(
        tmp_path, pm_update_module, monkeypatch, capsys):
    """실 legacy add-harness 픽스처(추가 하네스 절 provenance 미기록) — 첫 sync 는 구획을 그 판의 출하
    manifest 에서 다시 만들어 `.project_manager/engine.manifest` 를 update 한다. `drift_changes` 가
    이 변경을 빠뜨리지 않아야 하고, 판정 불능(None)이 되지 않아야 한다(재발 방지 회귀)."""
    from test_pm_update import _make_added_harness_framework, _make_legacy_added_harness_adopter

    framework = _make_added_harness_framework(tmp_path / "fw")
    dest = tmp_path / "adopter"
    _make_legacy_added_harness_adopter(pm_update_module, dest)
    (dest / ".project_manager" / "local.conf").write_text(
        f"upstream.path={framework}\n", encoding="utf-8")

    result = update_plan.drift_changes(pm_paths.home_at(pm_update_module.REPO), dest)
    assert result is not None, (
        "legacy 구획 사본이 판정 불능이 됐다 — missing 필터가 "
        "@target-owned 를 걸러내지 못했다"
    )
    assert manifest_rules._MANIFEST_SELF_REL in result, (
        "구획 재생성으로 인한 engine.manifest update 를 drift_changes 가 놓쳤다"
    )

    monkeypatch.setattr(pm_update_module, "REPO", dest)
    monkeypatch.setenv("PM_NONINTERACTIVE", "1")
    rc = update_cmd.main(pm_paths.home_at(pm_update_module.REPO), ["--dry-run"])
    assert rc == 0
    out = capsys.readouterr().out
    assert f"[update] {manifest_rules._MANIFEST_SELF_REL}" in out


def test_engine_sync_plan_call_args_and_result_shared_between_main_and_drift_changes(
        tmp_path, pm_update_module, monkeypatch, capsys):
    """`main()` 의 self-update 경로와 `drift_changes()` 가 **같은 함수를 실제로 공동 호출**한다는
    것을 사람용 stdout 파싱이 아니라 호출 인자·반환된 구조화 계획으로 직접 잠근다 — legacy
    add-harness 픽스처(구획 재생성 경로)에서 두 호출의 `changes`/`missing` 집합이 일치한다."""
    from test_pm_update import _make_added_harness_framework, _make_legacy_added_harness_adopter

    framework = _make_added_harness_framework(tmp_path / "fw")
    dest = tmp_path / "adopter"
    _make_legacy_added_harness_adopter(pm_update_module, dest)
    (dest / ".project_manager" / "local.conf").write_text(
        f"upstream.path={framework}\n", encoding="utf-8")

    real_fn = update_plan._resolve_engine_sync_plan
    calls: list[tuple[dict, dict]] = []

    def _spy(*args, **kwargs):
        returned = real_fn(*args, **kwargs)
        calls.append((kwargs, returned))
        return returned

    monkeypatch.setattr(update_plan, "_resolve_engine_sync_plan", _spy)
    monkeypatch.setattr(pm_update_module, "REPO", dest)
    monkeypatch.setenv("PM_NONINTERACTIVE", "1")

    rc = update_cmd.main(pm_paths.home_at(pm_update_module.REPO), ["--dry-run"])
    assert rc == 0
    assert len(calls) == 1, (
        "main() 이 구조화 계획 함수를 정확히 1회 호출하지 않는다 — 별도 계획 경로가 있다면 복제다"
    )
    main_kwargs, main_plan = calls.pop()
    assert main_kwargs["target"] is None

    result = update_plan.drift_changes(pm_paths.home_at(pm_update_module.REPO), dest)
    assert len(calls) == 1, (
        "drift_changes() 가 공유 함수를 호출하지 않는다 — 별도 계획 경로가 있다면 복제다"
    )
    drift_kwargs, drift_plan = calls.pop()
    assert drift_kwargs.get("target") is None

    main_changes = {str(rel) for rel, *_ in main_plan["changes"]}
    drift_changes_set = {str(rel) for rel, *_ in drift_plan["changes"]}
    assert main_changes == drift_changes_set == set(result)
    assert manifest_rules._MANIFEST_SELF_REL in main_changes
    assert main_plan["missing"] == drift_plan["missing"] == []


_NOTATION_WIKI_REL = ".project_manager/wiki/note.md"


def _seed_target_render_notation_fixture(
        pm_render_module, source_root: Path, dest_root: Path, *, rendered: bool) -> str:
    """`.project_manager/wiki/` 아래 `@render` 항목 1개 — 실 스킬 호출 토큰이 담긴 파일로
    render·notation 경로를 재현한다. `rendered=False` 면 dest 에 미렌더 원문을 깔아 update
    경로를 유발한다. 돌려주는 값은 사용한 스킬 이름."""
    skill = skill_inventory._installed_skill_entry_names(pm_paths.home_at(REPO))[0]
    text = f"참고: /{skill} 를 실행하라.\n"
    src_file = source_root / _NOTATION_WIKI_REL
    src_file.parent.mkdir(parents=True, exist_ok=True)
    src_file.write_text(text, encoding="utf-8")
    (source_root / ".project_manager").mkdir(parents=True, exist_ok=True)
    (source_root / ".project_manager" / "engine.manifest").write_text(
        f"{_NOTATION_WIKI_REL}    @render\n", encoding="utf-8")
    if not rendered:
        dst_file = dest_root / _NOTATION_WIKI_REL
        dst_file.parent.mkdir(parents=True, exist_ok=True)
        dst_file.write_text(text, encoding="utf-8")  # 미렌더 원문 그대로.
    # 출하 인벤토리는 `git ls-files` 가 낸다 — source 트리가 자기 저장소로 자기 파일을 추적한다.
    init_git_repo(source_root, commit="seed")
    return skill


def test_resolve_engine_sync_plan_applies_notation_rewrite_for_target_render_entry(
        tmp_path, pm_update_module):
    """`@render` 마킹한 `.project_manager/wiki/` 항목 1개 — `--target` 모드에서 notation 토큰이
    실제로 치환되어 update 계획을 낸다(F-005 render·notation 실 픽스처 — 추출로 render_enabled·
    entry_notation_template 인자 전달이 깨지지 않았다는 구조적 증거)."""
    pm_render_module = _load_pm_render()
    source_root = tmp_path / "fw"
    dest_root = source_root / "templates" / "codex"
    dest_root.mkdir(parents=True)
    _seed_target_render_notation_fixture(
        pm_render_module, source_root, dest_root, rendered=False)

    sync_plan = update_plan._resolve_engine_sync_plan(pm_paths.home_at(pm_update_module.REPO),
        dest_root, source_root, target="codex", conf=_local_conf_of(pm_update_module, dest_root))
    changes = {str(rel): (kind, dst) for rel, _src, dst, kind in sync_plan["changes"]}
    assert _NOTATION_WIKI_REL in changes, "notation 토큰이 치환될 파일이 계획에 없다"
    kind, dst = changes[_NOTATION_WIKI_REL]
    assert kind == "update"
    assert dst.entry_notation_template == "codex", (
        "치환 템플릿이 호출한 target 과 다르다 — notation 인자가 공유 함수에 제대로 전달되지 않았다"
    )


# ── record ① 설정 명령 rc0 → pass ─────────────────────────────────────────────

def test_record_rc0_records_pass(live_board, monkeypatch, capsys):
    """설정 명령이 rc0 → status='pass' 기록 + rc0. 기록에 실행 수(`n`)는 없다."""
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    head_calls = []
    monkeypatch.setattr(git, "_git_head_at", lambda cwd: (
        head_calls.append(cwd) or "cafef00dcafef00d0011223344556677"
    ))
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args())
    assert rc == 0
    shell_calls = [call for call in fake.calls if call["kwargs"].get("shell")]
    assert [call["args"][0] for call in shell_calls] == [_LIVE_TEST_COMMAND]
    data = _read_flag(live_board)
    assert data["status"] == "pass"
    assert data["rc"] == 0
    assert data["head"] == "cafef00dcafef00d0011223344556677"
    assert set(data) == {"head", "status", "rc", "ts"}
    assert len(head_calls) == 1
    out = capsys.readouterr().out
    assert f"live-test: $ {_LIVE_TEST_COMMAND}" in out
    assert "live-test: pass @ cafef00d (rc=0) ✓" in out


def test_live_test_record_stops_on_render_leak(live_board, monkeypatch, capsys):
    """엔진 사본 대조의 렌더 실패는 판정 불능이 아니다 — `[중단] live-test:` 한 줄과 rc1, 시험 명령은 돌지 않는다.

    같은 HEAD 의 이전 통과 기록은 남지 않는다(기록은 실행 전 실패 자리 그대로라 릴리즈를 막는다)."""
    home = pm_paths.home_at(live_board.REPO)
    flag = pm_paths.live_test_flag(home)
    flag.parent.mkdir(parents=True, exist_ok=True)
    flag.write_text(json.dumps({"head": "cafef00dcafef00d0011223344556677", "status": "pass", "rc": 0,
                                "ts": "2026-12-01T00:00:00+00:00"}), encoding="utf-8")

    def _leak(*_args, **_kwargs):
        raise render_rules.RenderLeakError("렌더 산출물 위반 — local.conf `delegate.architect.model=` 가 빈값")

    monkeypatch.setattr(update_plan, "drift_changes", _leak)
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    capsys.readouterr()

    assert regression_cmd.cmd_live_test(home, _rec_args()) == 1

    assert not any(call["kwargs"].get("shell") for call in fake.calls)
    err = capsys.readouterr().err
    assert err == ("[중단] live-test: 실행 엔진 사본을 원본과 견주지 못했습니다: 렌더 산출물 위반 — local.conf "
                   "`delegate.architect.model=` 가 빈값 고친 뒤 다시 실행하십시오.\n"), err
    assert _read_flag(live_board)["status"] == "fail"


@pytest.mark.parametrize("conf_text", ("", "qa.live.cmd=\n", "qa.live.cmd=   \n"))
def test_record_without_command_runs_and_writes_nothing(live_board, monkeypatch, capsys, conf_text):
    """`qa.live.cmd` 가 없거나 비면 실행·기록 없이 안내와 rc1 — 다른 명령으로 대신 돌지 않는다."""
    pm_paths.home_at(live_board.REPO).local_conf.write_text(conf_text, encoding="utf-8")
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)

    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args()) == 1

    assert not any(call["kwargs"].get("shell") for call in fake.calls)
    assert not pm_paths.live_test_flag(pm_paths.home_at(live_board.REPO)).exists()
    err = capsys.readouterr().err
    assert "qa.live.cmd" in err
    assert 'pm-config apply --set "qa.live.cmd=<명령>"' in err


def test_declared_platform_missing_regression_evidence_blocks_before_release(
        live_board, monkeypatch):
    _platform_conf(live_board, monkeypatch)
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args()) == 1
    assert not any(call["kwargs"].get("shell") for call in fake.calls)


@pytest.mark.parametrize("status,head", (
    ("fail", "cafef00dcafef00d0011223344556677"),
    ("pass", "different-head"),
))
def test_declared_platform_red_or_stale_regression_blocks_before_release(
        live_board, monkeypatch, status, head):
    _platform_conf(live_board, monkeypatch)
    _platform_regression_record(live_board, status=status, head=head)
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args()) == 1
    assert not any(call["kwargs"].get("shell") for call in fake.calls)



@pytest.mark.parametrize("old_keys", (
    {"scope": "full", "collected": 3, "previous_collected": None},
    {"collected": 3},
))
def test_declared_platform_old_key_core_record_blocks_before_release(
        live_board, monkeypatch, capsys, old_keys):
    """수집 수 키를 가진 옛 core 기록은 릴리즈 증거가 아니다 — 다시 측정 대상(라이브 실행 0)."""
    _platform_conf(live_board, monkeypatch)
    record = _platform_regression_record(live_board)
    record.update(old_keys)
    pm_paths.regression_flag(pm_paths.home_at(live_board.REPO)).write_text(json.dumps(record), encoding="utf-8")
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)

    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args()) == 1
    assert not any(call["kwargs"].get("shell") for call in fake.calls)
    assert "기록 형식이 다르다(옛 기록)" in capsys.readouterr().err


def test_declared_platform_core_without_command_value_blocks_before_release(
        live_board, monkeypatch, capsys):
    """대상 트리의 적용 검증 값이 명령 실행이 아니면(`none`) core 증거가 성립하지 않는다."""
    _platform_conf(live_board, monkeypatch)
    _platform_regression_record(live_board)
    (live_board._proj / ".project_manager" / "areas.md").write_text(
        (live_board._proj / ".project_manager" / "areas.md").read_text(encoding="utf-8")
        .replace("command: core-full", "none"), encoding="utf-8")
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)

    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args()) == 1
    assert not any(call["kwargs"].get("shell") for call in fake.calls)
    assert "core command evidence missing" in capsys.readouterr().err


def test_declared_platform_valid_same_head_core_executes_platform_and_snapshots(
        live_board, monkeypatch):
    _platform_conf(live_board, monkeypatch)
    regression = _platform_regression_record(live_board)
    platform_calls = []
    # 지역 이름 `regression`(core 기록)이 모듈 이름을 가리므로 모듈은 경로로 지목한다.
    original = importlib.import_module("pm_engine.app.regression")._run_regression_cmd
    monkeypatch.setattr("pm_engine.app.regression._run_regression_cmd", lambda *a: (platform_calls.append(a) or original(*a)))
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args()) == 0
    shell_calls = [call for call in fake.calls if call["kwargs"].get("shell")]
    assert len(shell_calls) == 1
    assert shell_calls[0]["args"][0] == _LIVE_TEST_COMMAND
    data = _read_flag(live_board)
    assert set(data) == {
        "head", "status", "rc", "ts", "conf_anchor", "platforms", "command", "cwd",
    }
    assert "platforms" not in regression
    assert len(platform_calls) == 1 and platform_calls[0][0] == "run-windows"
    assert data["platforms"][0]["name"] == "windows" and data["platforms"][0]["status"] == "pass"
    assert data["command"] == regression["command"]
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev=data["head"])) == 0


def test_declared_platform_live_test_check_rejects_current_command_change(
        live_board, monkeypatch):
    _platform_conf(live_board, monkeypatch)
    _platform_regression_record(live_board)
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args()) == 0
    head = _read_flag(live_board)["head"]
    _platform_conf(live_board, monkeypatch, command="changed-wrapper")
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev=head)) == 1


def test_platform_live_test_check_translates_legacy_conf_key_without_traceback(
        live_board, monkeypatch, capsys):
    """platform 대상 저장소의 구표기 local.conf는 traceback 대신 한 줄 fail-closed 진단이다."""
    _platform_conf(live_board, monkeypatch)
    _platform_regression_record(live_board)
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args()) == 0
    head = _read_flag(live_board)["head"]
    pm_paths.home_at(live_board.REPO).local_conf.write_text(
        "delegate_enabled=true\n"
        "qa.platforms=windows\n"
        "test.windows.cmd=run-windows\n",
        encoding="utf-8",
    )

    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev=head)) == 1
    captured = capsys.readouterr()
    assert "platform 설정 오류" in captured.err
    assert "Traceback" not in captured.err


@pytest.mark.parametrize("damage", (
    "rc", "rc-bool", "command", "timestamp", "schema",
))
def test_declared_platform_corrupt_core_evidence_blocks_record_and_check(
        live_board, monkeypatch, damage):
    _platform_conf(live_board, monkeypatch)
    regression = _platform_regression_record(live_board)

    def corrupt(record):
        if damage == "rc":
            record["rc"] = 7
        elif damage == "rc-bool":
            record["rc"] = False
        elif damage == "command":
            record["command"] = "other-core"
        elif damage == "timestamp":
            record["ts"] = ""
        else:
            record["unexpected"] = "member"

    corrupt(regression)
    pm_paths.regression_flag(pm_paths.home_at(live_board.REPO)).write_text(json.dumps(regression), encoding="utf-8")
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args()) == 1
    assert not any(call["kwargs"].get("shell") for call in fake.calls)

    valid = _platform_regression_record(live_board)
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args()) == 0
    snapshot = _read_flag(live_board)
    for key in ("command", "conf_anchor"):
        assert snapshot[key] == valid[key]
    assert not {"scope", "collected", "previous_collected"} & set(snapshot)
    corrupt(snapshot)
    pm_paths.live_test_flag(pm_paths.home_at(live_board.REPO)).write_text(json.dumps(snapshot), encoding="utf-8")
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev=snapshot["head"])) == 1


def test_declared_platform_release_head_drift_records_red(live_board, monkeypatch):
    _platform_conf(live_board, monkeypatch)
    _platform_regression_record(live_board)
    head = ["cafef00dcafef00d0011223344556677"]
    monkeypatch.setattr(git, "_git_head_at", lambda _cwd: head[0])
    fake = _FakeRun(0)
    def run(*args, **kwargs):
        result = fake(*args, **kwargs)
        if kwargs.get("shell"):
            head[0] = "moved-head"
        return result
    monkeypatch.setattr(subprocess, "run", run)
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args()) == 1
    data = _read_flag(live_board)
    assert data["status"] == "fail" and data["rc"] == "head-drift"


# ── record ② rc!=0 → fail ──────────────────────────────────────────────────

def test_record_rc_nonzero_records_fail(live_board, monkeypatch, capsys):
    """설정 명령이 rc!=0 → status='fail' + rc1. 엔진은 출력을 읽지 않으므로 rc 만이 판정이다."""
    fake = _FakeRun(1)
    monkeypatch.setattr(subprocess, "run", fake)
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args())
    assert rc == 1
    data = _read_flag(live_board)
    assert data["status"] == "fail"
    assert data["rc"] == 1
    assert "n" not in data
    err = capsys.readouterr().err
    assert "live-test: fail @ cafef00d — release red (rc=1). 릴리즈 차단." in err


# ── record ③ 실제 board.py — pytest 가 아닌 설정 명령으로 record·check ──────────

def _run_board(home: Path, *args: str) -> subprocess.CompletedProcess:
    return subprocess.run([sys.executable, str(home / ".project_manager" / "tools" / "board.py"), *args],
                          cwd=str(home), capture_output=True, text=True, encoding="utf-8",
                          errors="replace", env=_board_env(home))


def _board_env(home: Path) -> dict:
    from _manager_home import known_ctx_env
    return known_ctx_env({**os.environ, "PM_NONINTERACTIVE": "1"}, native_bin=home.parent / "known-ctx-native")


@pytest.fixture
def real_release(tmp_path):
    """실 PM 홈 + 실 코드 트리(git) — board.py 를 자식 프로세스로 띄워 설정 명령을 실제로 실행한다."""
    from _manager_home import make_pm_home
    home = make_pm_home(tmp_path / "home")
    tree = tmp_path / "code"
    init_git_repo(tree, commit="code")
    head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=str(tree), capture_output=True, text=True,
                          check=True).stdout.strip()
    return types.SimpleNamespace(home=home, tree=tree, head=head,
                                 flag=home / ".project_manager" / ".local" / "live-test.json")


def test_real_record_without_command_writes_nothing(real_release):
    out = _run_board(real_release.home, "live-test", "record", "--cwd", str(real_release.tree))

    assert out.returncode == 1, out.stdout + out.stderr
    assert "qa.live.cmd" in out.stderr
    assert not real_release.flag.exists()


@pytest.mark.parametrize("code, status", ((0, "pass"), (3, "fail")))
def test_real_record_judges_a_non_pytest_command_by_rc_and_check_follows(real_release, code, status):
    _set_live_test_command(real_release.home, python_shell_command("-c", f"import sys; sys.exit({code})"))

    out = _run_board(real_release.home, "live-test", "record", "--cwd", str(real_release.tree))

    assert out.returncode == (0 if code == 0 else 1), out.stdout + out.stderr
    data = json.loads(real_release.flag.read_text(encoding="utf-8"))
    assert data["status"] == status and data["rc"] == code and data["head"] == real_release.head
    assert "n" not in data
    check = _run_board(real_release.home, "live-test", "check", "--rev", real_release.head)
    if code == 0:
        assert check.returncode == 0, check.stdout + check.stderr
        assert f"live-test: green @ {real_release.head}" in check.stdout
    else:
        assert check.returncode == 1
        assert "live-test: RED (status=fail, rc=3) — 릴리즈 차단." in check.stderr


def test_real_check_refuses_an_old_record_of_another_head(real_release):
    """옛 엔진 기록(`n` 포함)을 읽어 주는 분기는 없다 — 다른 head 의 기록은 rev 불일치로 rc1."""
    real_release.flag.parent.mkdir(parents=True, exist_ok=True)
    real_release.flag.write_text(json.dumps({"head": "0" * 40, "status": "pass", "n": 22, "rc": 0,
                                             "ts": "2026-11-01T00:00:00+00:00"}), encoding="utf-8")

    check = _run_board(real_release.home, "live-test", "check", "--rev", real_release.head)

    assert check.returncode == 1
    assert "rev 불일치" in check.stderr


# ── record ⑤ cwd 해소 = 활성 slot worktree (`_live_test_cwd`) ────────────────

def test_record_uses_regression_cwd_override(live_board, monkeypatch):
    """record 의 설정 명령은 `_live_test_cwd`(활성 slot worktree)에서 돈다.

    회귀 cwd 와는 갈린다 — 회귀는 push 되는 트리 자신에서 돌고(`_regression_cwd`), 라이브 시험만
    PM 홈에서 실행돼 코드가 사는 슬롯 트리를 겨냥한다(T-0733)."""
    worktree = str(live_board._proj / "work" / "slot1")
    # `_active_slot_path(session=None)` 시그니처(ADR-0040 D2) — 선택 인자 수용.
    monkeypatch.setattr(regression, "_active_slot_path", lambda _home, session=None: worktree)
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args())
    assert fake.calls, "설정 명령 subprocess 가 호출되지 않았다"
    # record 는 설정 명령 실행 前에 `_resolve_live_test_flag`(→ git config)를 먼저 호출한다(T-0287
    # fail-fast). 순서 무관하게 설정 명령 실행(shell=True)을 골라 cwd 를 검증한다.
    pytest_call = next((c for c in fake.calls if c["kwargs"].get("shell")), None)
    assert pytest_call is not None, "설정 명령 subprocess 가 호출되지 않았다"
    assert pytest_call["kwargs"]["cwd"] == worktree, \
        "record 가 활성 slot worktree(=_regression_cwd)에서 돌지 않았다"


def test_record_explicit_cwd_skips_actor_slot_resolution(live_board, monkeypatch):
    """cwd 단독 지정은 정체성·활성 슬롯 해소 없이 해당 경로에서 실행한다."""
    from pm_engine.cli import task_args
    override = str(live_board._proj / "readonly_slot")
    def _boom(*a, **k):
        raise AssertionError("--cwd 명시인데 actor session 해소가 호출됨 (eager 해소 재발)")
    monkeypatch.setattr(task_args, "_execution_actor_session_override", _boom)
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args(cwd=override))
    assert rc == 0
    pytest_call = next((c for c in fake.calls if c["kwargs"].get("shell")), None)
    assert pytest_call is not None and pytest_call["kwargs"]["cwd"] == override


def test_record_explicit_cwd_override(live_board, monkeypatch):
    """명시 `--cwd` 는 활성 slot 해소를 우회해 그 경로에서 돈다 (ADR-0014 override)."""
    override = str(live_board._proj / "elsewhere")
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args(cwd=override))
    # 설정 명령 실행(shell=True)을 순서 무관하게 선택 — record 는 그 前에 git config 를 부른다(T-0287 fail-fast).
    pytest_call = next((c for c in fake.calls if c["kwargs"].get("shell")), None)
    assert pytest_call is not None, "설정 명령 subprocess 가 호출되지 않았다"
    assert pytest_call["kwargs"]["cwd"] == override


# ── record ⑥ multi-lease cwd 해소: --repo/--slot 이 슬롯 핀 (T-0298·ADR-0057·--cwd 우회 불요) ──
# `live-test record` 는 이제 `--repo`/`--slot`(ADR-0057)을 받아 handoff 과 같은 방식
# (session_name)으로 `_live_test_cwd` 에 thread 한다. multi-lease(leased≥2) 홈에서 --repo/--slot
# 명시면 그 슬롯 cwd 로 해소돼 pytest 가 돌고(rc0), 무명시면 해소 함수가 fail-loud(모호는 시끄럽게) —
# 광고한 해결 방법(`--repo <repo> --slot <N>`)이 실제로 수용돼 dead-end 가 아니다(T-0285 anti-pattern
# 회피).

def _seed_two_leases(live_board):
    """활성 슬롯 2개(A_1·B_1)를 슬롯 대여 기록에 심는다 (multi-lease genuine-ambiguity 전제)."""
    pm_paths.leases_file(pm_paths.home_at(live_board.REPO)).parent.mkdir(parents=True, exist_ok=True)
    pm_paths.leases_file(pm_paths.home_at(live_board.REPO)).write_text(json.dumps({"leases": [
        {"slot": "work/A_1", "repo": "A", "session": "A_1", "state": "leased"},
        {"slot": "work/B_1", "repo": "B", "session": "B_1", "state": "leased"},
    ]}), encoding="utf-8")


def test_record_multilease_no_session_fails_loud(live_board, monkeypatch):
    """(b) multi-lease + 무명시(--repo/--slot 없음) → 여전히 fail-loud(SystemExit·--repo/--cwd 안내)."""
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    _seed_two_leases(live_board)
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    with pytest.raises(SystemExit) as exc:
        regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args())
    msg = str(exc.value)
    assert "--repo" in msg and "--cwd" in msg
    # fail-loud 는 값비싼 라이브 시험 명령을 돌리기 전에 거부해야 한다(cwd 해소 함수·record 앞단).
    assert not any(c["kwargs"].get("shell") for c in fake.calls), \
        "모호한데도 라이브 시험 명령을 돌렸다 (fail-loud 가 해소 함수에서 안 막음)"


def test_record_write_is_atomic_no_tmp_left(live_board, monkeypatch):
    """기록은 atomic write(temp + os.replace) — 성공 후 .tmp 잔재가 없다."""
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args())
    tmp = pm_paths.live_test_flag(pm_paths.home_at(live_board.REPO)).with_suffix(pm_paths.live_test_flag(pm_paths.home_at(live_board.REPO)).suffix + ".tmp")
    assert not tmp.exists(), "atomic write 후 .tmp 잔재가 남았다"
    assert pm_paths.live_test_flag(pm_paths.home_at(live_board.REPO)).exists()


# ── record ⑤ 실행 엔진 사본 drift — 라이브 실행 전 조기 거부 ──────────────────────

def test_record_blocks_on_engine_drift_before_live_run(live_board, monkeypatch, capsys):
    """drift 1건 → rc1 · fail 기록(reason=engine-drift) · 라이브 실행(`shell=True` 호출) 안 함
    (spy 로 호출 0 을 값으로 단언) · drift relpath + 해결 방법이 stderr 에 남는다."""
    upstream = live_board._proj.parent / "upstream"
    _seed_engine_drift_fixture(live_board.REPO, upstream, drift=True)
    _set_live_test_command(live_board.REPO)
    real_run = subprocess.run
    spy = _ShellOnlySpy(real_run, rc=0)
    monkeypatch.setattr(subprocess, "run", spy)
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args())
    assert rc == 1
    assert spy.calls == [], "drift 차단인데 라이브 실행(shell=True 호출) 이 일어났다"
    data = _read_flag(live_board)
    assert data["status"] == "fail"
    assert data["reason"] == "engine-drift"
    assert data["rc"] is None
    assert "n" not in data
    err = capsys.readouterr().err
    assert _DRIFT_MANIFEST_REL in err
    assert "실행 엔진 사본이 upstream 과 drift" in err
    assert "pm_update.py" in err   # 해결 방법(재동기 커맨드)


def test_record_proceeds_when_engine_copy_in_sync(live_board, monkeypatch, capsys):
    """drift 0(byte-identical) — 기존 pass 경로와 기록 바이트·rc·stdout 이 동일하다(역방향 확인)."""
    upstream = live_board._proj.parent / "upstream"
    _seed_engine_drift_fixture(live_board.REPO, upstream, drift=False)
    _set_live_test_command(live_board.REPO)
    real_run = subprocess.run
    spy = _ShellOnlySpy(real_run, rc=0)
    monkeypatch.setattr(subprocess, "run", spy)
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args())
    assert rc == 0
    assert len(spy.calls) == 1, "drift 0 인데 라이브 실행이 일어나지 않았다"
    data = _read_flag(live_board)
    assert set(data) == {"head", "status", "rc", "ts"}
    assert data["status"] == "pass"
    assert data["rc"] == 0
    out = capsys.readouterr().out
    assert "live-test: pass @ cafef00d (rc=0) ✓" in out


def test_record_warns_and_proceeds_when_upstream_unset(live_board, monkeypatch, capsys):
    """판정 불능(upstream 미등록·`local.conf` 부재) — 거부하지 않고 stderr 경고 1줄 후 현행
    경로(라이브 실행)를 그대로 진행한다."""
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args())
    assert rc == 0
    assert any(c["kwargs"].get("shell") for c in fake.calls), \
        "판정 불능인데 라이브 실행(shell=True 호출) 이 차단됐다"
    err = capsys.readouterr().err
    assert "판정 불능" in err


def _seed_judgment_incapable_url(live_board) -> None:
    (live_board.REPO / ".project_manager").mkdir(parents=True, exist_ok=True)
    (live_board.REPO / ".project_manager" / "local.conf").write_text(
        "upstream.path=https://example.invalid/framework.git\n", encoding="utf-8")


def _seed_judgment_incapable_missing_path(live_board) -> None:
    (live_board.REPO / ".project_manager").mkdir(parents=True, exist_ok=True)
    (live_board.REPO / ".project_manager" / "local.conf").write_text(
        f"upstream.path={live_board.REPO.parent / 'nowhere'}\n", encoding="utf-8")


def _seed_judgment_incapable_manifest_absent(live_board) -> None:
    upstream = live_board.REPO.parent / "upstream_no_manifest"
    upstream.mkdir(parents=True, exist_ok=True)
    (live_board.REPO / ".project_manager").mkdir(parents=True, exist_ok=True)
    (live_board.REPO / ".project_manager" / "local.conf").write_text(
        f"upstream.path={upstream}\n", encoding="utf-8")


def _seed_judgment_incapable_missing_source(live_board) -> None:
    upstream = live_board.REPO.parent / "upstream_missing_source"
    _seed_missing_source_fixture(live_board.REPO, upstream)


@pytest.mark.parametrize("seed", [
    _seed_judgment_incapable_url,               # upstream 이 URL(릴리스 추적 기본값)
    _seed_judgment_incapable_missing_path,       # upstream 경로가 디렉토리로 미존재
    _seed_judgment_incapable_manifest_absent,    # engine.manifest 양쪽 다 부재
    _seed_judgment_incapable_missing_source,     # manifest 등재 source 가 non-@target-owned 부재
])
def test_record_engine_drift_judgment_incapable_warns_exactly_one_line(
        live_board, monkeypatch, capsys, seed):
    """판정 불능 대표 4분기(URL·미존재 경로·manifest 부재·missing>0) — 각각 stderr 경고가
    정확히 1줄이고(splitlines 로 확인) 라이브 실행을 차단하지 않는다."""
    seed(live_board)
    _set_live_test_command(live_board.REPO)
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args())
    assert rc == 0
    assert any(c["kwargs"].get("shell") for c in fake.calls), \
        "판정 불능인데 라이브 실행(shell=True 호출) 이 차단됐다"
    err = capsys.readouterr().err
    lines = [line for line in err.splitlines() if line.strip()]
    assert len(lines) == 1, f"판정 불능 경고가 정확히 1줄이 아니다: {err!r}"
    assert "판정 불능" in err


# ── check ④ 3분기: 부재 / red / rev 불일치 + green ──────────────────────────

def test_check_absent_record_blocks(live_board, capsys):
    """기록 부재 → rc1 + '기록 없음' 사유 (record 선행 요구)."""
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev="cafef00dcafef00d0011223344556677"))
    assert rc == 1
    err = capsys.readouterr().err
    assert "기록 없음" in err


def test_check_red_record_blocks(live_board, capsys):
    """status!=pass 기록 → rc1 + RED 사유 (판정·rc 를 드러냄·rev 무관). 실행 수는 말하지 않는다."""
    pm_paths.home_at(live_board.REPO).local_dir.mkdir(parents=True, exist_ok=True)
    pm_paths.live_test_flag(pm_paths.home_at(live_board.REPO)).write_text(json.dumps(
        {"head": "cafef00dcafef00d0011223344556677", "status": "fail",
         "rc": 3, "ts": "2026-07-03T00:00:00+00:00"}), encoding="utf-8")
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev="cafef00dcafef00d0011223344556677"))
    assert rc == 1
    err = capsys.readouterr().err
    assert "live-test: RED (status=fail, rc=3) — 릴리즈 차단." in err
    assert "수집" not in err


def test_check_rev_mismatch_blocks(live_board, capsys):
    """pass 기록이나 head != push rev → rc1 + 'rev 불일치' (재실행 요구·부재/red 와 구분)."""
    pm_paths.home_at(live_board.REPO).local_dir.mkdir(parents=True, exist_ok=True)
    pm_paths.live_test_flag(pm_paths.home_at(live_board.REPO)).write_text(json.dumps(
        {"head": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "status": "pass",
         "rc": 0, "ts": "2026-07-03T00:00:00+00:00"}), encoding="utf-8")
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev="bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"))
    assert rc == 1
    err = capsys.readouterr().err
    assert "rev 불일치" in err
    assert "aaaaaaaa" in err   # 기록 sha
    assert "bbbbbbbb" in err   # push sha


def test_check_pass_matching_rev_green(live_board, capsys):
    """pass 기록 ∧ head==rev → rc0 green (보호훅 통과 경로)."""
    pm_paths.home_at(live_board.REPO).local_dir.mkdir(parents=True, exist_ok=True)
    sha = "cafef00dcafef00d0011223344556677"
    pm_paths.live_test_flag(pm_paths.home_at(live_board.REPO)).write_text(json.dumps(
        {"head": sha, "status": "pass", "rc": 0,
         "ts": "2026-07-03T00:00:00+00:00"}), encoding="utf-8")
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev=sha))
    assert rc == 0
    out = capsys.readouterr().out
    assert "green @ cafef00d" in out


def test_check_requires_rev(live_board, capsys):
    """check 는 `--rev` 없으면 rc1 (push 대상 sha 필수)."""
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev=None))
    assert rc == 1
    err = capsys.readouterr().err
    assert "--rev" in err


_NO_HEAD = object()


def _write_pass_record(live_board, head) -> None:
    """pass 기록을 쓴다. head 에 _NO_HEAD 를 주면 head 키를 빼고 쓴다."""
    pm_paths.home_at(live_board.REPO).local_dir.mkdir(parents=True, exist_ok=True)
    record = {"status": "pass", "rc": 0, "ts": "2026-07-03T00:00:00+00:00"}
    if head is not _NO_HEAD:
        record["head"] = head
    pm_paths.live_test_flag(pm_paths.home_at(live_board.REPO)).write_text(
        json.dumps(record), encoding="utf-8")


def test_check_seven_or_more_leading_chars_of_recorded_head_is_green(live_board, capsys):
    """기록 head 의 앞 7자·8자·전체를 --rev 로 주면 green 이고 문구는 기록의 전체 ID 를 보여 준다."""
    head = "cafef00dcafef00d0011223344556677"
    _write_pass_record(live_board, head)
    for rev in (head[:7], head[:8], head):
        rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev=rev))
        assert rc == 0, rev
        assert f"live-test: green @ {head} ✓" in capsys.readouterr().out


def test_check_rev_shorter_than_seven_chars_blocks_with_full_values(live_board, capsys):
    """기록 head 의 앞 6자는 같은 커밋이어도 rc 1 이고, 문구가 두 값을 자르지 않고 7자 하한을 알린다."""
    head = "cafef00dcafef00d0011223344556677"
    _write_pass_record(live_board, head)
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev=head[:6]))
    assert rc == 1
    err = capsys.readouterr().err
    assert f"rev 불일치 (기록 {head} ≠ --rev {head[:6]})" in err
    assert "앞 7자 이상" in err


def test_check_other_commit_or_bad_head_blocks_with_one_message(live_board, capsys):
    """다른 커밋·head 없음·빈 head·글자열 아닌 head 는 예외 없이 같은 불일치 문구로 rc 1 이다."""
    cases = (("a" * 40, "b" * 40), (_NO_HEAD, "1234567"), ("", "1234567"), (1234567890, "1234567"))
    for head, rev in cases:
        _write_pass_record(live_board, head)
        rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev=rev))
        assert rc == 1, head
        err = capsys.readouterr().err
        shown = None if head is _NO_HEAD else head
        assert f"rev 불일치 (기록 {shown} ≠ --rev {rev})" in err
        assert "앞 7자 이상" in err


def test_check_short_rev_with_platform_record_compares_full_head_downstream(
        live_board, monkeypatch, capsys):
    """플랫폼 기록이 있을 때 앞 8자로 check 해도 뒤 비교가 기록의 전체 ID 를 받아 green 이다."""
    _platform_conf(live_board, monkeypatch)
    _platform_regression_record(live_board)
    monkeypatch.setattr(subprocess, "run", _FakeRun(0))
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args()) == 0
    head = _read_flag(live_board)["head"]
    capsys.readouterr()
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev=head[:8])) == 0
    assert f"green @ {head}" in capsys.readouterr().out


# ── 라운드트립: record(pass) → check green ──────────────────────────────────

def test_record_pass_then_check_green_roundtrip(live_board, monkeypatch, capsys):
    """record 로 pass 기록 후, 그 head 로 check 하면 green (실행=기록→소비 일관)."""
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", fake)
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args()) == 0
    recorded_head = _read_flag(live_board)["head"]
    capsys.readouterr()  # drain record 출력
    rc = regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _chk_args(rev=recorded_head))
    assert rc == 0
    assert "green" in capsys.readouterr().out


# ── pm-verified 처분 — 추가 리뷰어(release) 채널 스코프 재검증 ──────────────
# 채널 폐지 뒤에도 additional-reviewer 라운드 기록(review_rounds.json)의 남은 반려를 재호출 없이
# 종결하는 `--resolve-review --pm-verified` 처분이 릴리즈 검사(`_unresolved_must_fix_data` →
# `_review_ticket_disposition_problem`)에서 실제로 열리고, `pm-fixed` 는 여전히 막히며, 다른 채널의
# accepted 남은 지적이 이 채널 처분을 막지 않는지(채널 격리)를 실 board 트리 + 실 라운드/명세 파일 +
# 실 review_rounds.json 으로 검증한다. `--resolve-review --pm-verified` CLI 선언면(호출 0 단언 포함)
# 은 `tests/test_additional_reviewer.py` 가 진다.


def _pm_verified_pd():
    """pm_delegate.py 를 (패키지 아님) 경로 로드 — 리뷰 블록 상수·채널 판정 함수 전용 접근."""
    spec = importlib.util.spec_from_file_location(
        "board_live_test_pm_verified_pd", TOOLS / "pm_delegate.py",
    )
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


_PVPD = _pm_verified_pd()
_PV_BLOCK_VERSION = review_form.PM_REVIEW_VERSION
_PV_DISPOSITION_VERSION = review_form.PM_REVIEW_DISPOSITION_VERSION
_PV_ADDITIONAL_ROLE = review_form.ADDITIONAL_REVIEWER_ROLE
_PV_INTERNAL_ROLE = review_form.INTERNAL_REVIEW_ROLE
# 라운드 기록 채널 어휘는 board 상수가 단일 진실이다(사본 금지) — 빌더·테스트가 같은 값을 쓴다. 리뷰
# 라운드 채널(code-reviewer)은 라운드 기록이 없어 판정 role 이 그 어휘다.
_PV_BOARD = _load_board()
_PV_CHANNEL_INTERNAL = _PV_INTERNAL_ROLE
_PV_CHANNEL_ADDITIONAL = completion_check.CHECK_CHANNEL_ADDITIONAL


def _pv_seed_ticket_tree(proj: Path) -> None:
    for status in ("open", "claimed", "blocked", "done"):
        (proj / ".project_manager" / "wiki" / "tickets" / status).mkdir(parents=True, exist_ok=True)


def _pv_write_ticket(proj: Path, tid: str, status: str, *, body: str = "") -> Path:
    path = proj / ".project_manager" / "wiki" / "tickets" / status / f"{tid}-fixture.md"
    path.write_text(
        f"---\nid: {tid}\ntitle: 픽스처\ntouches:\n- x.py\n---\n\n# {tid}\n\n{body}"
        "\n## 완료 조건 (Definition of Done)\n- [x] 픽스처\n",
        encoding="utf-8",
    )
    return path


def _pv_write_round(proj: Path, tid: str, ordinal: int, role: str, body: str) -> Path:
    directory = proj / ".project_manager" / "wiki" / "tickets" / "rounds" / tid
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / f"{ordinal:02d}-{role}.md"
    path.write_text(f"## 라운드 ({role} · 2026-08-01)\n\n{body}", encoding="utf-8")
    return path


def _pv_finding(finding_id: str) -> dict:
    return {
        "id": finding_id, "class": "implementation-defect", "severity": "must-fix",
        "authority": "[[ADR-0001]] §경계", "evidence": f"{finding_id} probe rc=1",
        "recommendation": f"{finding_id}만 수정",
        "fix_contract": {
            "location": "src/example.py:1", "failure": f"{finding_id} probe rc=1",
            "design": f"{finding_id} 수정", "test": f"{finding_id} 회귀",
            "command": "python3 --version", "expected": "Python",
        },
        "design_change": False,
    }


def _pv_review_block(findings: list) -> str:
    payload = {"version": _PV_BLOCK_VERSION, "findings": findings, "confirmations": []}
    verdict = (
        "판정: 반려\n\n## must-fix\n- 구조화 finding 참조\n\n" if findings
        else "판정: 통과\n\n## must-fix\n- 없음\n\n"
    )
    return f"{verdict}```pm-review-v1\n{json.dumps(payload, ensure_ascii=False)}\n```\n"


def _pv_confirmation_only_block(confirmations: list) -> str:
    """findings 없이 confirmations 만 실은 후속 리뷰 라운드 블록(reviewer 확인 전용·기계 확인과 다른 기준)."""
    payload = {"version": _PV_BLOCK_VERSION, "findings": [], "confirmations": confirmations}
    return (
        "판정: 통과\n\n## must-fix\n- 없음\n\n"
        f"```pm-review-v1\n{json.dumps(payload, ensure_ascii=False)}\n```\n"
    )


def _pv_decision(finding_id: str, decision: str, *, reason: str | None = None) -> dict:
    return {
        "id": finding_id, "decision": decision,
        "reason": (f"PM {decision} 근거" if reason is None else reason),
        "scope": f"{finding_id} 허용 범위" if decision == "accepted" else "",
        "prerequisite": "",
    }


def _pv_disposition_block(ordinal: int, rows: list, *, reviewer_role: str) -> str:
    payload = {
        "version": _PV_DISPOSITION_VERSION, "reviewer_ordinal": ordinal,
        "reviewer_role": reviewer_role, "dispositions": rows,
    }
    return f"```pm-review-disposition-v1\n{json.dumps(payload, ensure_ascii=False)}\n```\n"


def _pv_round_outcome(sequence: int, must_fix: int) -> dict:
    return {
        "sequence": sequence, "verdict": 1, "must_fix": must_fix, "suggestions": 0,
        "started_at": f"2026-08-01T00:00:0{sequence}+00:00",
        "target_rev": f"sha256:{'a' * 63}{sequence}",
        "ts": f"2026-08-01T01:00:0{sequence}+00:00",
    }


def _pv_record_entry(rounds: list, *, confirm_fix: int = 0) -> dict:
    return {"count": len(rounds), "confirm_fix": confirm_fix, "rounds": rounds}


def _pv_seed_v178_shape(proj: Path, tid: str) -> dict:
    """v1.7.8 실물 구성 재현 — 남은 지적 1·confirm_fix 0·완료 라운드 1·X-001 rejected(사유 있음)·기계 확인 0."""
    _pv_write_ticket(proj, tid, "claimed", body=_pv_disposition_block(
        1, [_pv_decision("X-001", "rejected")], reviewer_role=_PV_ADDITIONAL_ROLE,
    ))
    _pv_write_round(proj, tid, 1, _PV_ADDITIONAL_ROLE, _pv_review_block([_pv_finding("X-001")]))
    return _pv_record_entry([_pv_round_outcome(1, 1)])


def _pv_developer_round_block(finding_ids: list) -> str:
    """dev 라운드 verify 블록 — 기계 확인이 참조할 finding 을 machine_verifiable 로 선언."""
    payload = {
        "version": review_form.PM_REVIEW_VERIFY_VERSION,
        "verifications": [
            {"id": finding_id, "machine_verifiable": True, "command": "echo hi",
             "expected": "hi", "before": "bye", "reason": ""}
            for finding_id in finding_ids
        ],
    }
    return (
        f"```{review_form.PM_REVIEW_VERIFY_BLOCK}\n"
        f"{json.dumps(payload, ensure_ascii=False)}\n```\n"
    )


def _pv_machine_confirmation_block(round_ordinal: int, finding_ids: list) -> str:
    """PM 기계 확인 블록 — 그 채널 finding 을 실제 명령 출력으로 확인했다는 기록."""
    payload = {
        "version": review_form.PM_REVIEW_MACHINE_CONFIRMATION_VERSION,
        "round": round_ordinal,
        "confirmations": [
            {"id": finding_id, "status": "resolved", "command": "echo hi", "observed": "hi"}
            for finding_id in finding_ids
        ],
    }
    return (
        f"```{review_form.PM_REVIEW_CONFIRMATION_BLOCK}\n"
        f"{json.dumps(payload, ensure_ascii=False)}\n```\n"
    )


def _pv_pm_verified_resolution(round_sequence: int, count: int, must_fix: int = 1) -> dict:
    """이미 선언돼 라운드 기록에 실린 pm-verified 처분 — 재검증(완료·릴리즈) 검사의 입력."""
    return {
        "kind": "pm-verified", "ts": "2026-08-01T02:00:00+00:00", "must_fix": must_fix,
        "round_sequence": round_sequence, "rounds": count,
    }


def _pv_seed_mixed_channel_shape(proj: Path, tid: str, *, machine_channel: str) -> dict:
    """두 채널이 함께 열렸던 티켓 — **한 채널만** 기계 확인이 있는 혼합 구성 공용 빌더.

    세 경로(리뷰 라운드 완료 판정·추가 선언·릴리즈 재검증)가 이 한 빌더를 공유한다 — 생산
    연결과 테스트 기준이 갈리지 않게 구성은 여기 한 곳에서만 정의한다.

    두 채널 모두 accepted 판정을 받았고, 기계 확인이 없는 쪽은 **리뷰어 확인 라운드**로만
    해소된다. 그래서 티켓 전역(=채널 스코프 없는 판정)에서는 accepted 남은 지적이 0 이고 기계 확인이
    1건 이상이라 두 채널이 모두 열려 보인다 — 채널 스코프가 있어야 기계 확인이 없는 쪽이 닫힌다.

    `machine_channel` 은 `_PV_CHANNEL_INTERNAL`/`_PV_CHANNEL_ADDITIONAL` 어휘를 쓴다. 반환은 추가
    리뷰어 라운드 기록 entry(`{"additional": ...}`) 이고, 호출부가 필요한 처분(`resolution`)을 얹어
    라운드 기록에 쓴다.
    """
    machine_internal = machine_channel == _PV_CHANNEL_INTERNAL
    machine_ids = ["F-001"] if machine_internal else ["X-001"]
    _pv_write_round(proj, tid, 1, _PV_INTERNAL_ROLE, _pv_review_block([_pv_finding("F-001")]))
    _pv_write_round(proj, tid, 2, _PV_ADDITIONAL_ROLE, _pv_review_block([_pv_finding("X-001")]))
    _pv_write_round(proj, tid, 3, "developer", _pv_developer_round_block(machine_ids))
    reviewer_confirmed_role = _PV_ADDITIONAL_ROLE if machine_internal else _PV_INTERNAL_ROLE
    reviewer_confirmed_id = "X-001" if machine_internal else "F-001"
    _pv_write_round(proj, tid, 4, reviewer_confirmed_role, _pv_confirmation_only_block([
        {"id": reviewer_confirmed_id, "status": "resolved", "evidence": "재검토 결과 해소 확인"},
    ]))
    _pv_write_ticket(proj, tid, "claimed", body=(
        _pv_disposition_block(
            1, [_pv_decision("F-001", "accepted")], reviewer_role=_PV_INTERNAL_ROLE,
        )
        + _pv_disposition_block(
            2, [_pv_decision("X-001", "accepted")], reviewer_role=_PV_ADDITIONAL_ROLE,
        )
        + _pv_machine_confirmation_block(3, machine_ids)
    ))
    return {_PV_CHANNEL_ADDITIONAL: _pv_record_entry([_pv_round_outcome(1, 1)])}


def _pv_pm_fixed_resolution(round_sequence: int, count: int) -> dict:
    return {
        "kind": "pm-fixed",
        "pm_fixed_evidence": {
            "change": "x.py:1", "regression": "pytest tests/test_board_live_test.py -q",
            "result": "rc=0",
        },
        "round_sequence": round_sequence, "rounds": count,
    }


def _pv_round_tuple(ordinal: int, role: str, text: str):
    return round_rules.Round(
        ordinal=ordinal, role=role,
        path=Path(round_rules.round_filename(ordinal, role)),
        text=text, pending=False,
    )


def _pv_complete(mod, tid: str) -> list[str]:
    """`_complete_check` 를 `cmd_complete` 처럼 부른다 — 본문·명세를 넘겨야 남은 리뷰 지적까지 본다."""
    _status, path = ticket_store.find_ticket_exact(pm_paths.home_at(mod.REPO), tid)
    spec_text = path.read_text(encoding="utf-8")
    _fm, body = ticket_store.load_ticket(path)
    return board_ticket._complete_check(pm_paths.home_at(mod.REPO), tid, _pv_check_args(), body, spec_text=spec_text)


def _pv_check_args() -> argparse.Namespace:
    """`_complete_check` 인자 — log·회귀 검사는 통과로 두고 리뷰 통과 조건만 판정 대상에 남긴다."""
    return argparse.Namespace(
        allow_missing_log=True, tests_pass=True, allow_untested=False,
    )


@pytest.fixture
def pm_verified_release(tmp_path, monkeypatch):
    """pm-verified 처분 검증 시나리오 — 실 티켓 트리 + 실 라운드 파일 + 추가 리뷰어 실 라운드 기록.

    한 시나리오가 생산 경로를 그대로 태운다: 리뷰 라운드 완료 판정(`board._complete_check`) ·
    릴리즈 재검증(`board live-test record`). 추가 채널 선언 CLI 는 `tests/test_additional_reviewer.py` 가
    같은 빌더를 import 해 태운다 — 구성 정의는 한 곳(`_pv_seed_mixed_channel_shape`)뿐이다.
    """
    proj = tmp_path / "proj"
    local = proj / ".project_manager" / ".local"
    _pv_seed_ticket_tree(proj)
    local.mkdir(parents=True, exist_ok=True)
    mod = _load_board()
    monkeypatch.setattr(mod, "REPO", proj)
    monkeypatch.setattr(git, "_git_config_get", lambda cwd, key: None)
    monkeypatch.setattr(git, "_git_head_at", lambda cwd: "feedface" * 5)
    _set_live_test_command(proj)
    runner = _FakeRun(0)
    monkeypatch.setattr(subprocess, "run", runner)

    # 완료 판정은 board 가 로드한 pm_delegate 로 남은 리뷰 지적을 판정한다 — 같은 모듈 인스턴스를
    # 테스트에도 넘겨 판정 함수 대역(민감도)이 실제 연결에 닿게 한다.
    pd = _pm_verified_pd()

    monkeypatch.setattr(pd, "REPO", proj)

    record_path = local / "review_rounds.json"

    def write_records(records: dict) -> None:
        local.mkdir(parents=True, exist_ok=True)
        record_path.write_text(json.dumps(records, ensure_ascii=False), encoding="utf-8")

    return types.SimpleNamespace(
        module=mod, pd=pd, proj=proj, runner=runner, record_path=record_path,
        write_records=write_records,
        read_records=lambda: json.loads(record_path.read_text(encoding="utf-8")),
        complete=lambda review_ticket: _pv_complete(mod, review_ticket),
        record=lambda: regression_cmd.cmd_live_test(pm_paths.home_at(mod.REPO), argparse.Namespace(
            action="record", rev=None, cwd=str(proj), repo=None, slot=None, task=None)),
        flag=lambda: json.loads((local / "live-test.json").read_text(encoding="utf-8")),
    )


# ── 정상 · v1.7.8 실물 구성 재현 ─────────────────────────────────────────────

def test_pm_verified_resolution_opens_the_v178_release_shape(pm_verified_release):
    """v1.7.8 실물 구성(남은 지적1·confirm_fix0·완료라운드1·X-001 rejected·기계확인0)이 신규 경로로 rc0.

    단언은 라이브 실행이 실제로 도는 것(=차단이 풀렸다) — 호출 0 단언 자체는 선언면(CLI) 을 도는
    `tests/test_additional_reviewer.py` 가 진다.
    """
    tid = "T-9764"
    entry = _pv_seed_v178_shape(pm_verified_release.proj, tid)
    entry["resolution"] = {
        "kind": "pm-verified", "ts": "2026-08-01T02:00:00+00:00", "must_fix": 1,
        "round_sequence": 1, "rounds": 1,
    }
    pm_verified_release.write_records({tid: entry})
    assert pm_verified_release.record() == 0
    assert pm_verified_release.runner.calls, "남은 지적이 처분됐으면 라이브 실행이 실제로 돌아야 한다"
    assert pm_verified_release.flag()["status"] == "pass"


def test_pm_fixed_resolution_is_still_rejected_on_the_release_records(pm_verified_release, capsys):
    """같은 v1.7.8 구성을 `pm-fixed` 로 선언하면 여전히 rc≠0 (명시 회귀 — 열어도 쓸 수 없는 처분)."""
    tid = "T-9765"
    entry = _pv_seed_v178_shape(pm_verified_release.proj, tid)
    entry["confirm_fix"] = 1
    entry["pm_fixed"] = 1
    entry["resolution"] = _pv_pm_fixed_resolution(1, 1)
    pm_verified_release.write_records({tid: entry})
    assert pm_verified_release.record() == 1
    assert pm_verified_release.runner.calls == []
    assert "처분 선언 없음" in capsys.readouterr().err


# ── 실패 경로 7종 ────────────────────────────────────────────────────────────

def test_pm_verified_declaration_blocks_when_surface_finding_count_is_short(pm_verified_release):
    """실패1 — 남은 지적 5인데 처분 목록 3건뿐 → 차단(처분 목록 미달·불변식 5)."""
    proj, mod = pm_verified_release.proj, pm_verified_release.module
    tid = "T-9770"
    findings = [_pv_finding(f"X-00{i}") for i in (1, 2, 3)]
    rows = [_pv_decision(f"X-00{i}", "rejected") for i in (1, 2, 3)]
    _pv_write_ticket(proj, tid, "claimed", body=_pv_disposition_block(
        1, rows, reviewer_role=_PV_ADDITIONAL_ROLE,
    ))
    _pv_write_round(proj, tid, 1, _PV_ADDITIONAL_ROLE, _pv_review_block(findings))
    entry = _pv_record_entry([_pv_round_outcome(1, 5)])
    problem = completion_check._pm_verified_evidence_problem(pm_paths.home_at(mod.REPO),
        tid, channel=_PV_CHANNEL_ADDITIONAL, entry=entry,
    )
    assert problem is not None
    assert "3건" in problem and "5건" in problem


def test_pm_verified_declaration_blocks_on_undisposed_finding(pm_verified_release):
    """실패2 — 처분 목록에 미판정 finding 이 남으면 수락한 지적 파싱이 pending 으로 막힌다."""
    proj, mod = pm_verified_release.proj, pm_verified_release.module
    tid = "T-9771"
    findings = [_pv_finding("X-001"), _pv_finding("X-002")]
    rows = [_pv_decision("X-001", "rejected")]     # X-002 는 판정 없음
    _pv_write_ticket(proj, tid, "claimed", body=_pv_disposition_block(
        1, rows, reviewer_role=_PV_ADDITIONAL_ROLE,
    ))
    _pv_write_round(proj, tid, 1, _PV_ADDITIONAL_ROLE, _pv_review_block(findings))
    entry = _pv_record_entry([_pv_round_outcome(1, 2)])
    problem = completion_check._pm_verified_evidence_problem(pm_paths.home_at(mod.REPO),
        tid, channel=_PV_CHANNEL_ADDITIONAL, entry=entry,
    )
    assert problem is not None
    assert "pending" in problem


def test_pm_verified_declaration_blocks_on_blank_rejection_reason(pm_verified_release):
    """실패3 — 사유 빈 rejected 는 처분으로 세지 않는다(파서가 malformed 로 거부·불변식 8)."""
    proj, mod = pm_verified_release.proj, pm_verified_release.module
    tid = "T-9772"
    rows = [_pv_decision("X-001", "rejected", reason="")]
    _pv_write_ticket(proj, tid, "claimed", body=_pv_disposition_block(
        1, rows, reviewer_role=_PV_ADDITIONAL_ROLE,
    ))
    _pv_write_round(proj, tid, 1, _PV_ADDITIONAL_ROLE, _pv_review_block([_pv_finding("X-001")]))
    entry = _pv_record_entry([_pv_round_outcome(1, 1)])
    problem = completion_check._pm_verified_evidence_problem(pm_paths.home_at(mod.REPO),
        tid, channel=_PV_CHANNEL_ADDITIONAL, entry=entry,
    )
    assert problem is not None
    assert "malformed" in problem


def test_pm_verified_declaration_blocks_on_open_accepted_finding(pm_verified_release):
    """실패4 — 그 채널 accepted 남은 지적(미해소)이 있으면 차단."""
    proj, mod = pm_verified_release.proj, pm_verified_release.module
    tid = "T-9773"
    rows = [_pv_decision("X-001", "accepted")]
    _pv_write_ticket(proj, tid, "claimed", body=_pv_disposition_block(
        1, rows, reviewer_role=_PV_ADDITIONAL_ROLE,
    ))
    _pv_write_round(proj, tid, 1, _PV_ADDITIONAL_ROLE, _pv_review_block([_pv_finding("X-001")]))
    entry = _pv_record_entry([_pv_round_outcome(1, 1)])
    problem = completion_check._pm_verified_evidence_problem(pm_paths.home_at(mod.REPO),
        tid, channel=_PV_CHANNEL_ADDITIONAL, entry=entry,
    )
    assert problem is not None
    assert "accepted 남은 지적이 있습니다" in problem


def test_pm_verified_declaration_blocks_when_accepted_lacks_machine_confirmation(pm_verified_release):
    """실패5 — accepted 가 있었는데(리뷰어 확인으로 해소) 기계 확인이 0건이면 차단(불변식 6 역방향)."""
    proj, mod = pm_verified_release.proj, pm_verified_release.module
    tid = "T-9774"
    rows = [_pv_decision("X-001", "accepted")]
    _pv_write_ticket(proj, tid, "claimed", body=_pv_disposition_block(
        1, rows, reviewer_role=_PV_ADDITIONAL_ROLE,
    ))
    _pv_write_round(proj, tid, 1, _PV_ADDITIONAL_ROLE, _pv_review_block([_pv_finding("X-001")]))
    _pv_write_round(proj, tid, 2, _PV_ADDITIONAL_ROLE, _pv_confirmation_only_block([
        {"id": "X-001", "status": "resolved", "evidence": "재검토 결과 해소 확인"},
    ]))
    entry = _pv_record_entry([_pv_round_outcome(1, 1)])
    problem = completion_check._pm_verified_evidence_problem(pm_paths.home_at(mod.REPO),
        tid, channel=_PV_CHANNEL_ADDITIONAL, entry=entry,
    )
    assert problem is not None
    assert "기계 확인" in problem


def test_pm_verified_declaration_is_re_blocked_by_a_new_round(pm_verified_release):
    """실패6(stale) — 선언 뒤 새 반려 라운드가 라운드 기록에 적히면 다시 차단(review_ticket_resolution_is_stale)."""
    tid = "T-9775"
    entry = _pv_seed_v178_shape(pm_verified_release.proj, tid)
    entry["resolution"] = {
        "kind": "pm-verified", "ts": "2026-08-01T02:00:00+00:00", "must_fix": 1,
        "round_sequence": 1, "rounds": 1,
    }
    entry["rounds"].append(_pv_round_outcome(2, 1))   # 처분 뒤 새 라운드 — 좌표가 갈린다
    entry["count"] = 2
    pm_verified_release.write_records({tid: entry})
    assert pm_verified_release.record() == 1
    assert pm_verified_release.runner.calls == []


def test_pm_verified_re_verification_uses_the_live_surface_not_the_stored_declaration(
    pm_verified_release,
):
    """실패7(선언≠재검증) — 라운드 좌표는 그대로인데 명세를 되돌리면(사유 삭제) 다시 막힌다.

    라운드 좌표만 보고 재검증을 생략하면 이 케이스가 green 으로 샌다 — 선언 시점과 재검증
    시점이 같은 술어(현재 파일)를 본다는 확인(불변식 3)."""
    tid = "T-9776"
    entry = _pv_seed_v178_shape(pm_verified_release.proj, tid)
    entry["resolution"] = {
        "kind": "pm-verified", "ts": "2026-08-01T02:00:00+00:00", "must_fix": 1,
        "round_sequence": 1, "rounds": 1,
    }
    pm_verified_release.write_records({tid: entry})
    assert pm_verified_release.record() == 0        # 선언 시점엔 통과.

    ticket_path = next(
        (pm_verified_release.proj / ".project_manager" / "wiki" / "tickets" / "claimed")
        .glob(f"{tid}-*.md")
    )
    ticket_path.write_text(
        ticket_path.read_text(encoding="utf-8").replace("PM rejected 근거", ""),
        encoding="utf-8",
    )
    assert pm_verified_release.record() == 1, "명세가 되돌아갔는데도 옛 선언이 계속 통과시켰다"


# ── 민감도 3종 ───────────────────────────────────────────────────────────────

def test_sensitivity_allow_pm_verified_reverted_reblocks_the_v178_shape(pm_verified_release):
    """민감도(a) — `allow_pm_verified` 를 되돌리면(False) 통과하던 v1.7.8 구성이 다시 red."""
    proj, mod = pm_verified_release.proj, pm_verified_release.module
    tid = "T-9777"
    entry = _pv_seed_v178_shape(proj, tid)
    entry["resolution"] = {
        "kind": "pm-verified", "ts": "2026-08-01T02:00:00+00:00", "must_fix": 1,
        "round_sequence": 1, "rounds": 1,
    }
    pm_verified_release.write_records({tid: entry})
    # 연결대로(allow_pm_verified=True) 면 통과.
    assert review_rounds._review_ticket_disposition_problem(
        tid, entry,
        allow_pm_verified=True,
        pm_verified_problem=completion_check._review_ticket_pm_verified_problem(pm_paths.home_at(mod.REPO),
            tid, entry, _PV_CHANNEL_ADDITIONAL,
        ),
    ) is None
    # 되돌리면(기본 False) 같은 구성이 다시 차단된다.
    reverted = review_rounds._review_ticket_disposition_problem(tid, entry)
    assert reverted is not None
    assert "허용하지 않습니다" in reverted


# ── 채널 격리 — 실제 완료·릴리즈 경로 (직접 술어 호출 아님) ─────────────────────
# 혼합 채널 구성(두 채널 모두 accepted 였고 한 채널만 기계 확인)을 생산 경로에 태운다. 리뷰 라운드
# 채널(code-reviewer)은 마지막 리뷰 라운드의 남은 지적으로 판정하고, 추가 리뷰어 채널은 그 라운드 기록의 남은 지적으로
# 판정한다. 추가 선언 CLI 경로는 tests/test_additional_reviewer.py 가 같은 빌더로 진다.


def test_additional_source_opens_on_the_mixed_channel_shape(
    pm_verified_release,
):
    """과차단 없음 — 추가 리뷰어 채널에 기계 확인이 있으면 릴리즈 검사는 혼합 구성에서 열린다."""
    tid = "T-9792"
    entries = _pv_seed_mixed_channel_shape(
        pm_verified_release.proj, tid, machine_channel=_PV_CHANNEL_ADDITIONAL,
    )
    entry = entries[_PV_CHANNEL_ADDITIONAL]
    entry["resolution"] = _pv_pm_verified_resolution(1, 1)
    pm_verified_release.write_records({tid: entry})

    assert pm_verified_release.record() == 0
    assert pm_verified_release.runner.calls, "추가 채널 근거가 충분하면 라이브 실행이 돌아야 한다"
    assert pm_verified_release.flag()["status"] == "pass"


def test_review_completion_opens_with_review_channel_machine_evidence(pm_verified_release):
    """정상 해소 — 리뷰 라운드 채널 기계 확인이 실재하면 완료 통과 조건이 열린다(채널 조임이
    정상 해소까지 막지 않는다)."""
    tid = "T-9793"
    _pv_seed_mixed_channel_shape(
        pm_verified_release.proj, tid, machine_channel=_PV_CHANNEL_INTERNAL,
    )

    assert pm_verified_release.complete(tid) == []


def test_release_check_stays_closed_when_only_the_internal_channel_is_confirmed(
    pm_verified_release, capsys,
):
    """역방향 — 리뷰 라운드 F-* 기계 확인은 추가 리뷰어 통과 조건의 증거가 아니다(릴리즈 실경로)."""
    tid = "T-9794"
    entries = _pv_seed_mixed_channel_shape(
        pm_verified_release.proj, tid, machine_channel=_PV_CHANNEL_INTERNAL,
    )
    entry = entries[_PV_CHANNEL_ADDITIONAL]
    entry["resolution"] = _pv_pm_verified_resolution(1, 1)
    pm_verified_release.write_records({tid: entry})

    assert pm_verified_release.record() == 1
    assert pm_verified_release.runner.calls == []
    assert "additional-reviewer 채널의 기계 확인" in capsys.readouterr().err


def test_sensitivity_surface_floor_check_removed_lets_a_short_surface_pass():
    """민감도(c) — 건수 대조(불변식 5)를 지우면(하한 0) 처분 목록 미달 케이스가 잘못 green 이 된다."""
    findings = [_pv_finding(f"X-00{i}") for i in (1, 2, 3)]
    rows = [_pv_decision(f"X-00{i}", "rejected") for i in (1, 2, 3)]
    spec = _pv_disposition_block(1, rows, reviewer_role=_PV_ADDITIONAL_ROLE)
    rounds = [_pv_round_tuple(1, _PV_ADDITIONAL_ROLE, _pv_review_block(findings))]
    correct = review_state.pm_verified_evidence_problem(
        spec, rounds, reviewer_role=_PV_ADDITIONAL_ROLE, surface_floor=5,   # 남은 지적 5(실제 연결값)
    )
    assert correct is not None and "5건" in correct
    removed = review_state.pm_verified_evidence_problem(
        spec, rounds, reviewer_role=_PV_ADDITIONAL_ROLE, surface_floor=0,   # 대조 제거를 흉내
    )
    assert removed is None, "건수 대조가 제거되면 표면 미달이 잘못 통과한다"


def test_t0929_selected_workspace_live_test_head_and_cwd(live_board, monkeypatch):
    from test_task_workspace_wiring import _t0929_mock_workspaces
    _t0929_mock_workspaces(live_board, monkeypatch)
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, 'run', fake)
    args = _rec_args(repo='A', slot=5)
    args.task = 'main'
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), args) == 0
    assert next(call for call in fake.calls if call['kwargs'].get('shell'))['kwargs']['cwd'] == str(live_board.REPO / 'work/A_5')
    assert _read_flag(live_board)['head'] == 'head5'


def test_t0929_selected_workspace_readonly_cwd_reference_preserved(live_board, monkeypatch):
    from test_task_workspace_wiring import _t0929_mock_workspaces
    rows = _t0929_mock_workspaces(live_board, monkeypatch)
    rows[-1].update(role='readonly', session='')
    pm_paths.leases_file(pm_paths.home_at(live_board.REPO)).write_text(json.dumps({'leases': rows}), encoding='utf-8')
    fake = _FakeRun(0)
    monkeypatch.setattr(subprocess, 'run', fake)
    selected = live_board.REPO / 'work/A_5'
    assert regression_cmd.cmd_live_test(pm_paths.home_at(live_board.REPO), _rec_args(cwd=str(selected))) == 0
    assert next(call for call in fake.calls if call['kwargs'].get('shell'))['kwargs']['cwd'] == str(selected)
    assert _read_flag(live_board)['head'] == 'head5'


# T-0936 릴리즈 플랫폼 실행과 증거 연결
def _t0936_verify(home_root: Path, value: str) -> None:
    """대상 트리 `work/declared_1` 의 대여 행(검증 값 `value`)을 쓴다."""
    leases = home_root / '.project_manager/.local/worktree-leases.json'
    leases.write_text(json.dumps({'leases': [{'slot': 'work/declared_1', 'repo': 'declared', 'session': '',
                                              'started': 't', 'state': 'idle', 'verify': value}]}), encoding='utf-8')


@pytest.fixture
def t0936_release(tmp_path, monkeypatch):
    board = _load_board()
    home = tmp_path / 'engine'; target_repo = home / 'work' / 'declared_1'; execution = tmp_path / 'release'
    for tree in [target_repo, execution, home]: (tree / '.project_manager/.local').mkdir(parents=True)
    local = home / '.project_manager/.local'
    for name, value in {'REPO': home}.items():
        monkeypatch.setattr(board, name, value)
    head = 'T0936-REV'
    monkeypatch.setattr(git, '_git_head_at', lambda cwd: head)
    monkeypatch.setattr(regression_store, '_resolve_live_test_flag', lambda home, cwd: (pm_paths.live_test_flag(home), regression_store._LG_ENGINE_ROOT))
    monkeypatch.setattr(regression_store, '_resolve_regression_flag', lambda home, cwd: (pm_paths.regression_flag(home), regression_store._LG_ENGINE_ROOT))
    monkeypatch.setattr(completion_check, '_sync_release_must_fix_marker', lambda _home, flag: [])
    monkeypatch.setattr(regression_cmd, "_refuse_release_for_engine_drift", lambda _home, flag, cwd: 0)
    monkeypatch.delenv('PM_SESSION_NAME', raising=False)
    monkeypatch.delenv('CLAUDE_SESSION_NAME', raising=False)
    (target_repo / '.project_manager/local.conf').write_text('qa.platforms=arm,windows\ntest.arm.cmd=arm-full\ntest.windows.cmd=windows-full\n', encoding='utf-8')
    # core 명령 출처 — 대상 트리(대여 행이 있는 슬롯 `work/declared_1`)의 슬롯 검증 값.
    _t0936_verify(home, 'command: core-full')
    (home/'.project_manager/local.conf').write_text((target_repo / '.project_manager/local.conf').read_text(encoding='utf-8') + _LIVE_TEST_LINE, encoding='utf-8')
    core = {'head':head, 'status':'pass', 'rc':0, 'conf_anchor':str(target_repo), 'command':'core-full', 'ts':'2026-10-02T00:00:00+00:00'}
    pm_paths.regression_flag(pm_paths.home_at(board.REPO)).write_text(json.dumps(core), encoding='utf-8')
    calls = []; live = []
    def platform(command, cwd, env):
        calls.append((command,cwd,dict(env)))
        return 0, regression.PM_QA_RESULT_PREFIX+json.dumps({'platform':env['PM_QA_PLATFORM'],'head':head,'status':'pass','collected':3})+'\n', ''
    monkeypatch.setattr(regression, '_run_regression_cmd', platform)
    def release(*a, **kw):
        live.append((a,kw)); return types.SimpleNamespace(returncode=0)
    monkeypatch.setattr(subprocess, 'run', release)
    return types.SimpleNamespace(board=board, target_repo=target_repo, cwd=execution, head=head, core=core, calls=calls, live=live, platform=platform, release=release)


def _t0936_record(f, home=None):
    home = pm_paths.home_at(f.board.REPO) if home is None else home
    return regression_cmd.cmd_live_test(home, _rec_args(cwd=str(f.cwd)))


def _t0936_check(f):
    args = _chk_args(f.head); args.cwd=str(f.cwd)
    return regression_cmd.cmd_live_test(pm_paths.home_at(f.board.REPO), args)


def test_t0936_record_executes_platforms_before_live(t0936_release):
    f=t0936_release
    original=pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).read_bytes()
    assert _t0936_record(f)==0
    assert [c[0] for c in f.calls]==['arm-full','windows-full']
    assert all(c[1]==str(f.cwd) and c[2]['PM_QA_EXPECTED_HEAD']==f.head for c in f.calls)
    assert [c[2]['PM_QA_PLATFORM'] for c in f.calls]==['arm','windows']
    assert len(f.live)==1 and f.live[0][1]['cwd']==str(f.cwd)
    assert f.live[0][0][0]==_LIVE_TEST_COMMAND
    snapshot=_read_flag(f.board)
    assert snapshot['conf_anchor']==str(f.target_repo) and snapshot['cwd']==str(f.cwd)
    assert snapshot['command']=='core-full' and not {'scope','collected','previous_collected'} & set(snapshot)
    assert [cell['name'] for cell in snapshot['platforms']]==['arm','windows']
    assert _t0936_check(f)==0
    assert len(f.calls)==2 and len(f.live)==1 and pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).read_bytes()==original


@pytest.mark.parametrize('defect', ['missing','red','stale','old-key','command','anchor','schema','other-F','old-aggregate','verify-none'])
def test_t0936_record_rejects_unusable_core_before_children(t0936_release, defect):
    f=t0936_release; core=dict(f.core)
    changes={'red':('status','fail'),'stale':('head','old'),'old-key':('collected',3),'command':('command','old-core'),'anchor':('conf_anchor','relative'),'schema':('extra',1),'old-aggregate':('platforms',[])}
    if defect=='verify-none':
        _t0936_verify(f.board.REPO, 'none')
    elif defect in ['missing','other-F']:
        if defect=='other-F': (f.target_repo/'regression.json').write_text(json.dumps(core),encoding='utf-8')
        pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).unlink()
    else:
        key,value=changes[defect]; core[key]=value
        pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).write_text(json.dumps(core),encoding='utf-8')
    assert _t0936_record(f)==1
    assert f.calls==f.live==[] and _t0936_check(f)==1


@pytest.mark.parametrize('defect', ['rc','absent','multiple','duplicate','schema','name','head','status','zero','negative','bool','unknown','stderr'])
def test_t0936_platform_defects_block_live(t0936_release, monkeypatch, defect):
    f=t0936_release
    def run(command,cwd,env):
        f.calls.append((command,cwd,env))
        payload={'platform':env['PM_QA_PLATFORM'],'head':f.head,'status':'pass','collected':3}
        if defect in ['schema','name','head','status','zero','negative','bool','unknown']:
            key,value={'schema':('extra',1),'name':('platform','other'),'head':('head','old'),'status':('status','fail'),'zero':('collected',0),'negative':('collected',-1),'bool':('collected',True),'unknown':('collected',None)}[defect]; payload[key]=value
        marker=regression.PM_QA_RESULT_PREFIX+json.dumps(payload)+'\n'
        if defect=='duplicate': marker=regression.PM_QA_RESULT_PREFIX+'{"platform":"arm","platform":"arm","head":"'+f.head+'","status":"pass","collected":3}\n'
        return (1 if defect=='rc' else 0), ('' if defect in ['absent','stderr'] else marker*2 if defect=='multiple' else marker), (marker if defect=='stderr' else '')
    monkeypatch.setattr(regression,'_run_regression_cmd',run)
    assert _t0936_record(f)==1 and len(f.calls)==1 and f.live==[]
    data=_read_flag(f.board)
    assert data['status']=='fail' and data['platforms'][0]['status']=='fail'
    assert data['platforms'][1]['status']=='not-run' and data['platforms'][1]['rc']=='previous-platform-red'
    assert _t0936_check(f)==1


@pytest.mark.parametrize('defect', ['order','add','delete','command','missing-cell','cell-schema','cell-red','cell-not-run','cell-stale','cell-rc-bool','core-old-key','core-command','core-anchor','core-session','current-red','current-stale','current-old-key','current-command','current-anchor','current-verify','rc','old-n','rev','command-missing','cwd-relative'])
def test_t0936_check_revalidates_complete_release_evidence(t0936_release, defect):
    f=t0936_release; assert _t0936_record(f)==0
    record=_read_flag(f.board)
    if defect in ['order','add','delete','command']:
        text=(f.target_repo / '.project_manager/local.conf').read_text(encoding='utf-8')
        text=text.replace('arm,windows',{'order':'windows,arm','add':'arm,windows,extra','delete':'','command':'arm,windows'}[defect])
        if defect=='add': text+='test.extra.cmd=extra-full\n'
        if defect=='command': text=text.replace('windows-full','changed-full')
        (f.target_repo / '.project_manager/local.conf').write_text(text,encoding='utf-8')
    elif defect=='current-verify':
        _t0936_verify(f.board.REPO, 'command: changed-core')
    elif defect.startswith('current-'):
        core=dict(f.core); key=defect[8:]
        key,value={'red':('status','fail'),'stale':('head','old'),'old-key':('collected',9),'command':('command','old'),'anchor':('conf_anchor',str(f.cwd))}[key]
        core[key]=value; pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).write_text(json.dumps(core),encoding='utf-8')
    else:
        if defect=='missing-cell': record['platforms'].pop()
        elif defect.startswith('cell-'):
            key,value={'schema':('extra',1),'red':('status','fail'),'not-run':('status','not-run'),'stale':('head','old'),'rc-bool':('rc',False)}[defect[5:]]; record['platforms'][0][key]=value
        elif defect=='command-missing': record.pop('command')
        else:
            key,value={'core-old-key':('collected',9),'core-command':('command','old'),'core-anchor':('conf_anchor',str(f.cwd)),'core-session':('session','wrong'),'rc':('rc',True),'old-n':('n',22),'rev':('head','old'),'cwd-relative':('cwd','relative')}[defect]; record[key]=value
        pm_paths.live_test_flag(pm_paths.home_at(f.board.REPO)).write_text(json.dumps(record),encoding='utf-8')
    count=(len(f.calls),len(f.live))
    assert _t0936_check(f)==1 and count==(len(f.calls),len(f.live))


@pytest.mark.parametrize('phase', ['platform','before-live','after-live'])
@pytest.mark.parametrize('drift', ['A-head','L-head','declaration','command'])
def test_t0936_release_midrun_drift_stays_red(t0936_release, monkeypatch, phase, drift):
    f=t0936_release; original=pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).read_bytes(); changed=[False]
    def mutate():
        changed[0]=True
        if drift in ['declaration','command']:
            text=(f.target_repo / '.project_manager/local.conf').read_text(encoding='utf-8')
            if drift=='declaration': (f.target_repo / '.project_manager/local.conf').write_text(text.replace('arm,windows','windows,arm'),encoding='utf-8')
            else: _t0936_verify(f.board.REPO, 'command: changed-core')
    monkeypatch.setattr(git,'_git_head_at',lambda cwd: 'NEW' if changed[0] and str(cwd)==str(f.target_repo if drift=='A-head' else f.cwd) and drift.endswith('head') else f.head)
    def platform(command,cwd,env):
        result=f.platform(command,cwd,env)
        if phase=='platform' or (phase=='before-live' and env['PM_QA_PLATFORM']=='windows'): mutate()
        return result
    def release(*a,**kw):
        result=f.release(*a,**kw)
        if phase=='after-live': mutate()
        return result
    monkeypatch.setattr(regression,'_run_regression_cmd',platform); monkeypatch.setattr(subprocess,'run',release)
    assert _t0936_record(f)==1 and _read_flag(f.board)['status']=='fail'
    assert pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).read_bytes()==original
    if phase!='after-live': assert f.live==[]


@pytest.mark.parametrize('defect', [None,'A-relative','A-missing','A-head','L-missing','L-head','A-F','L-F','broken','clone-only'])
def test_t0936_readonly_and_engine_root_coordinates(t0936_release, monkeypatch, defect):
    f=t0936_release; assert not (f.cwd/'.project_manager/local.conf').exists()
    monkeypatch.setattr(task_args,'_actor_session_override',lambda *a,**k: pytest.fail('명시 readonly cwd의 actor 해소'))
    record_home = None
    if defect:
        core=dict(f.core)
        if defect=='A-relative': core['conf_anchor']='relative'
        elif defect=='A-missing': core['conf_anchor']=str(f.target_repo/'missing')
        elif defect in ['A-head','L-head']: monkeypatch.setattr(git,'_git_head_at',lambda cwd:'old' if str(cwd)==str(f.target_repo if defect=='A-head' else f.cwd) else f.head)
        elif defect=='L-missing': f.cwd=f.cwd/'missing'
        elif defect=='A-F': monkeypatch.setattr(regression_store,'_resolve_regression_flag',lambda _home, cwd:(f.target_repo/'regression.json',regression_store._LG_ENGINE_ROOT))
        elif defect=='L-F': monkeypatch.setattr(regression_store,'_resolve_live_test_flag',lambda _home, cwd:(f.target_repo/'live-test.json',regression_store._LG_ENGINE_ROOT))
        elif defect=='broken': monkeypatch.setattr(regression_store,'_resolve_live_test_flag',lambda home, cwd: (pm_paths.live_test_flag(home),regression_store._LG_BROKEN))
        elif defect=='clone-only':
            engine_home=pm_paths.home_at(f.board.REPO); called=pm_paths.home_at(f.board.REPO, f.target_repo)
            pm_paths.regression_flag(engine_home).unlink()
            monkeypatch.setattr(regression_store,'_resolve_live_test_flag',lambda _home, cwd:(pm_paths.live_test_flag(engine_home),regression_store._LG_ENGINE_ROOT))
            record_home = called
            pm_paths.regression_flag(called).write_text(json.dumps(core),encoding='utf-8')
        if defect!='clone-only': pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).write_text(json.dumps(core),encoding='utf-8')
    assert _t0936_record(f, record_home)==(0 if defect is None else 1)
    if defect is not None: assert f.calls==f.live==[]


@pytest.mark.parametrize('form', ['aggregate-pass','aggregate-fail','legacy-live-declared','no-platform-legacy','declared-deleted'])
def test_t0936_legacy_and_old_aggregate_disposition(t0936_release, form):
    f=t0936_release
    if form=='no-platform-legacy':
        (f.board.REPO/'.project_manager/local.conf').write_text(_LIVE_TEST_LINE,encoding='utf-8')
        (f.target_repo / '.project_manager/local.conf').write_text('',encoding='utf-8')
        pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).unlink()
        assert _t0936_record(f)==0 and f.calls==[] and len(f.live)==1 and _t0936_check(f)==0
    elif form in ['aggregate-pass','aggregate-fail']:
        core=dict(f.core); core.pop('command'); core['platforms']=[]
        if form=='aggregate-fail': core['status']='fail'
        pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).write_text(json.dumps(core),encoding='utf-8')
        assert _t0936_record(f)==1 and f.calls==f.live==[]
    elif form=='declared-deleted':
        assert _t0936_record(f)==0
        (f.target_repo / '.project_manager/local.conf').write_text('',encoding='utf-8')
        assert _t0936_check(f)==1
    else:
        pm_paths.live_test_flag(pm_paths.home_at(f.board.REPO)).write_text(json.dumps({'head':f.head,'status':'pass','rc':0,'n':22,'ts':'now'}),encoding='utf-8')
        assert _t0936_check(f)==1


@pytest.mark.parametrize('failure', ['config','core','platform','coordinate','interrupted'])
def test_t0936_failed_record_invalidates_previous_green(t0936_release, monkeypatch, failure):
    f=t0936_release
    pm_paths.live_test_flag(pm_paths.home_at(f.board.REPO)).write_text(json.dumps({'head':f.head,'status':'pass','rc':0,'n':22,'ts':'now'}),encoding='utf-8')
    if failure=='config': (f.target_repo / '.project_manager/local.conf').write_text('qa.platforms=windows\n',encoding='utf-8')
    elif failure=='core': pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).unlink()
    elif failure=='coordinate': f.core['conf_anchor']='relative'; pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).write_text(json.dumps(f.core),encoding='utf-8')
    else:
        def run(*a):
            assert _read_flag(f.board)['status']=='fail'
            if failure=='interrupted': raise RuntimeError('중간 중단')
            return 1,'',''
        monkeypatch.setattr(regression,'_run_regression_cmd',run)
    if failure=='interrupted':
        with pytest.raises(RuntimeError,match='중간 중단'): _t0936_record(f)
    else: assert _t0936_record(f)==1
    assert _read_flag(f.board)['status']=='fail' and _t0936_check(f)==1


@pytest.mark.parametrize('guard', ['sidecar','unset','must-fix','drift','live-rc'])
def test_t0936_existing_release_guards_precede_platforms(t0936_release, monkeypatch, guard):
    f=t0936_release
    if guard=='unset': (f.board.REPO/'.project_manager/local.conf').write_text((f.target_repo / '.project_manager/local.conf').read_text(encoding='utf-8'),encoding='utf-8')
    if guard=='sidecar': monkeypatch.setattr(regression_store,'_resolve_live_test_flag',lambda home, cwd: (pm_paths.live_test_flag(home),regression_store._LG_BROKEN))
    elif guard=='must-fix': monkeypatch.setattr(completion_check,'_sync_release_must_fix_marker',lambda home, flag:['must-fix'])
    elif guard=='drift': monkeypatch.setattr(regression_cmd,"_refuse_release_for_engine_drift",lambda _home,flag,cwd:1)
    else:
        def release(*a,**kw):
            f.live.append((a,kw))
            assert kw['env']['PYTHONUTF8']=='1' and kw['env']['PYTHONIOENCODING']=='utf-8'
            return types.SimpleNamespace(returncode=1)
        monkeypatch.setattr(subprocess,'run',release)
    assert _t0936_record(f)==1
    if guard in ['sidecar','unset','must-fix','drift']: assert f.calls==f.live==[]
    if guard=='unset': assert not pm_paths.live_test_flag(pm_paths.home_at(f.board.REPO)).exists()


def test_t0936_readonly_and_engine_root_coordinates_cold_no_platform(t0936_release, monkeypatch):
    f = t0936_release
    pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).unlink()
    (f.target_repo / '.project_manager/local.conf').write_text("", encoding="utf-8")
    (f.board.REPO / ".project_manager/local.conf").write_text(_LIVE_TEST_LINE, encoding="utf-8")
    flag = f.board.REPO / "cold" / ".project_manager" / ".local/live-test.json"
    monkeypatch.setattr(regression_store, "_resolve_live_test_flag", lambda _home, cwd: (flag, regression_store._LG_ENGINE_ROOT))
    assert _t0936_record(f) == 0
    assert json.loads(flag.read_text(encoding="utf-8"))["status"] == "pass"
    assert f.calls == [] and len(f.live) == 1


def _declaration_loader_unavailable(f, calls: list):
    """플랫폼 선언 conf 로더가 없는 부분 엔진 대역 — 실행 홈 local.conf(라이브 시험 명령 자리)만 실제로 읽는다."""
    real_loader = conf_store.load_checked_readable
    home_conf = pm_paths.home_at(f.board.REPO).local_conf

    def unavailable(path, *_args):
        if Path(path) == home_conf:
            return real_loader(path)
        calls.append(True)
        raise FileNotFoundError("partial engine local_conf.py missing")
    return unavailable


@pytest.mark.parametrize("consumer", ["record", "check"])
def test_t0936_legacy_and_old_aggregate_disposition_partial_engine_absent_conf(
        t0936_release, monkeypatch, consumer):
    f = t0936_release
    pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).unlink()
    (f.target_repo / '.project_manager/local.conf').unlink()
    (f.board.REPO / ".project_manager/local.conf").write_text(_LIVE_TEST_LINE, encoding="utf-8")
    pm_paths.live_test_flag(pm_paths.home_at(f.board.REPO)).write_text(json.dumps({
        "head":f.head, "status":"pass", "rc":0, "ts":"now",
    }), encoding="utf-8")
    calls = []
    monkeypatch.setattr(conf_store, "load_checked_readable", _declaration_loader_unavailable(f, calls))
    assert (_t0936_record(f) if consumer == "record" else _t0936_check(f)) == 0
    assert calls == [] and f.calls == []
    assert len(f.live) == (1 if consumer == "record" else 0)


@pytest.mark.parametrize("shape", ["declaration", "empty-file", "directory", "stat-denied"])
def test_t0936_legacy_and_old_aggregate_disposition_partial_engine_present_or_damaged_conf(
        t0936_release, monkeypatch, shape):
    f = t0936_release
    pm_paths.regression_flag(pm_paths.home_at(f.board.REPO)).unlink()
    (f.target_repo / '.project_manager/local.conf').unlink()
    (f.board.REPO / ".project_manager/local.conf").write_text(_LIVE_TEST_LINE, encoding="utf-8")
    conf = f.cwd / ".project_manager/local.conf"
    if shape == "directory": conf.mkdir()
    else: conf.write_text("qa.platforms=windows\n" if shape == "declaration" else "", encoding="utf-8")
    calls = []
    monkeypatch.setattr(conf_store, "load_checked_readable", _declaration_loader_unavailable(f, calls))
    if shape == "stat-denied":
        original = Path.lstat
        def lstat(path, *args, **kwargs):
            if path == conf: raise PermissionError("declaration stat denied")
            return original(path, *args, **kwargs)
        monkeypatch.setattr(Path, "lstat", lstat)
    assert _t0936_record(f) == 1 and _t0936_check(f) == 1
    assert f.calls == f.live == []
    assert len(calls) == (0 if shape == "stat-denied" else 1)


@pytest.fixture
def t0982_board(tmp_path, monkeypatch):
    from pm_engine.cli import task_args
    from pm_engine.infra import lease_store
    board = _load_board()
    home = tmp_path / "pm-home"
    local = home / ".project_manager/.local"
    local.mkdir(parents=True)
    for name, value in {'REPO': home}.items():
        monkeypatch.setattr(board,name,value)
    flag = local / "live-test.json"
    flag.write_text('{"head":"prior-head","status":"pass"}\n',encoding="utf-8")
    _set_live_test_command(home)
    state = types.SimpleNamespace(board=board, home=home, flag=flag, effects=[], live_runs=[], tasks=[], actual_execution=task_args._execution_actor_session_override)
    def unexpected(*args, **kwargs):
        pytest.fail("명시 cwd가 정체성·슬롯 해소를 호출함")
    monkeypatch.setattr(task_args,"_execution_actor_session_override",unexpected)
    monkeypatch.setattr(task_args,"_resolve_task_workspace_cwd",unexpected)
    monkeypatch.setattr(lease_store,"session_name",unexpected)
    def resolve_flag(_home,cwd):
        state.effects.append(("flag",cwd))
        return flag,regression_store._LG_NO_HOOK
    monkeypatch.setattr(regression_store,"_resolve_live_test_flag",resolve_flag)
    monkeypatch.setattr(completion_check,"_sync_release_must_fix_marker",lambda *a: state.effects.append(("marker",None)) or [])
    monkeypatch.setattr(regression_cmd,"_refuse_release_for_engine_drift",lambda *a: state.effects.append(("drift",None)) or 0)
    monkeypatch.setattr(release,"_release_core_context",lambda _home,_flag,cwd,_session: (None,cwd,(),None))
    monkeypatch.setattr(git,"_git_head_at",lambda cwd: state.effects.append(("head", cwd)) or "f"*40)
    def live_run(*args,**kwargs):
        assert kwargs.get("shell") is True, "실 Git/다른 subprocess 호출 금지"
        state.live_runs.append((args,kwargs))
        return types.SimpleNamespace(returncode=0)
    monkeypatch.setattr(subprocess,"run",live_run)
    return state


@pytest.mark.parametrize("selector", (
    ["--task","main"], ["--repo","A"], ["--slot","1"],
    ["--task","main","--repo","A"], ["--task","main","--slot","1"],
    ["--repo","A","--slot","1"], ["--task","main","--repo","A","--slot","1"],
))
def test_t0982_cwd_rejects_each_selector_combination_before_effects(t0982_board, selector):
    state = t0982_board
    before = state.flag.read_bytes()
    args = board_cmd.build_parser().parse_args(["live-test","record","--cwd",str(state.home/"readonly"),*selector])
    with pytest.raises(SystemExit) as caught:
        regression_cmd.cmd_live_test(pm_paths.home_at(state.board.REPO), args)
    message = str(caught.value)
    assert "--cwd" in message and "--task" in message and "--repo" in message and "--slot" in message
    assert state.effects == [] and state.live_runs == []
    assert state.flag.read_bytes() == before


@pytest.mark.parametrize("selector", (["--repo",""],["--task",""],["--slot","0"]))
def test_t0982_supplied_falsey_selectors_are_not_ignored(t0982_board, selector):
    state = t0982_board
    before = state.flag.read_bytes()
    args = board_cmd.build_parser().parse_args(["live-test","record","--cwd",str(state.home/"readonly"),*selector])
    with pytest.raises(SystemExit):
        regression_cmd.cmd_live_test(pm_paths.home_at(state.board.REPO), args)
    assert state.effects == [] and state.live_runs == []
    assert state.flag.read_bytes() == before


def test_t0982_empty_cwd_is_not_an_implicit_workspace(t0982_board):
    state = t0982_board
    before = state.flag.read_bytes()
    args = board_cmd.build_parser().parse_args(["live-test","record","--cwd",""])
    with pytest.raises(SystemExit) as caught:
        regression_cmd.cmd_live_test(pm_paths.home_at(state.board.REPO), args)
    assert "--cwd" in str(caught.value) and "비어" in str(caught.value)
    assert state.effects == [] and state.live_runs == []
    assert state.flag.read_bytes() == before


@pytest.mark.parametrize("leased", (0,2))
def test_t0982_cwd_only_preserves_unleased_readonly_pin(t0982_board, leased):
    state = t0982_board
    rows=[{"state":"leased","session":"main","repo":"A","slot":f"work/A_{n}"} for n in range(1,leased+1)]
    pm_paths.leases_file(pm_paths.home_at(state.board.REPO)).write_text(json.dumps({"leases":rows}),encoding="utf-8")
    selected = state.home / "read only"
    selected.mkdir()
    args = board_cmd.build_parser().parse_args(["live-test","record","--cwd",str(selected)])
    assert regression_cmd.cmd_live_test(pm_paths.home_at(state.board.REPO), args) == 0
    assert len(state.live_runs) == 1 and state.live_runs[0][1]["cwd"] == str(selected)
    assert state.effects[0] == ("flag",str(selected))
    assert json.loads(state.flag.read_text(encoding="utf-8"))["status"] == "pass"


@pytest.mark.parametrize("selector", (["--task","main"],["--task","main","--repo","A","--slot","2"]))
def test_t0982_task_workspace_injection_is_not_explicit_cwd(t0982_board, monkeypatch, selector):
    from pm_engine.cli import task_args
    state = t0982_board
    selected = state.home / "work/A_2"
    selected.mkdir(parents=True)
    def resolve(_home,args,**kwargs):
        assert args.cwd is None
        state.tasks.append(args.task)
        return str(selected)
    monkeypatch.setattr(task_args,"_resolve_task_workspace_cwd",resolve)
    args = board_cmd.build_parser().parse_args(["live-test","record",*selector])
    assert regression_cmd.cmd_live_test(pm_paths.home_at(state.board.REPO), args) == 0
    assert state.tasks == ["main"] and len(state.live_runs) == 1
    assert state.live_runs[0][1]["cwd"] == str(selected)


@pytest.mark.parametrize("selector", (["--repo","A"],["--slot","1"],["--repo","A","--slot","1"]))
def test_t0982_selectors_without_task_keep_existing_rejection(t0982_board, monkeypatch, selector):
    from pm_engine.cli import task_args
    state=t0982_board
    monkeypatch.setattr(task_args,"_execution_actor_session_override",state.actual_execution)
    before=state.flag.read_bytes()
    args=board_cmd.build_parser().parse_args(["live-test","record",*selector])
    with pytest.raises(SystemExit):
        regression_cmd.cmd_live_test(pm_paths.home_at(state.board.REPO), args)
    assert state.effects == [] and state.live_runs == [] and state.flag.read_bytes() == before
