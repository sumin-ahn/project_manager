"""pm_bootstrap fresh-clone fail-soft 단위 테스트 (T-0023).

빈 repo(커밋 0 — `pm_import --new` 직후·초기 커밋 전 clone)에서 `_collect_git()` 가
**크래시 없이 degrade** 하는지 본다. 실 git 비의존 — run_git_fn 을 DI 로 갈아끼워
결정론적으로 검증한다 (test_pm_bootstrap_tz 의 _load_module + PmBootstrap DI 패턴 재사용).

검증 항목:
  - 빈 repo: rev-parse rc≠0 + symbolic-ref OK + log rc≠0 → no_commits=True·
    branch="main"·commits==[], sys.exit 하지 않음.
  - 렌더가 "초기 커밋 없음 — fresh clone" 표시.
  - 정상 repo: rev-parse OK → 기존 동작(no_commits=False) 보존.
  - 진짜 git repo 아님: symbolic-ref·status 전부 실패 → 명확히 sys.exit.
"""
from __future__ import annotations

from pm_engine.cli import bootstrap as bootstrap_cli
from pm_engine.cli import bootstrap_report
from pm_engine.infra import pm_paths
from pm_engine.infra import python_env

import importlib.util
from pathlib import Path

import pytest

# 검증 표시 사전 — 정하지 않은 저장소·보유 슬롯 없음.
_NO_VERIFY = {"unset_repos": [], "slots": []}

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"
BOOTSTRAP_PY = TOOLS / "pm_bootstrap.py"


def _load_module(name: str = "pm_bootstrap"):
    """pm_bootstrap 를 경로 로드한다 (도구는 패키지가 아니므로 importlib)."""
    spec = importlib.util.spec_from_file_location(name, BOOTSTRAP_PY)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _make_git_fn(responses: dict[str, tuple[int, str]]):
    """git argv 의 첫 토큰(서브커맨드)으로 (rc, out) 을 반환하는 fake run_git_fn."""
    def _fn(args: list[str]) -> tuple[int, str]:
        subcommand = args[0]
        if subcommand not in responses:
            raise AssertionError(f"예상치 못한 git 호출: {args}")
        return responses[subcommand]
    return _fn


_BOARD_LIST_OUTPUT = (
    "보드 목록 (T-NNNN)\n\n"
    "  [open   ] T-0010  어댑터  -  adapter\n"
)


def _make_board_fn(list_resp: tuple[int, str], lint_resp: tuple[int, str],
                    done_resp: tuple[int, str] | None = None):
    """board argv 의 첫 토큰(list/lint)으로 (rc, out) 을 반환하는 fake run_board_fn.

    `_collect_board` 가 lint 를 blocking 모드(`["lint", "--blocking"]`)로 부르는지도 함께 검증한다.
    `done_resp`(T-0198) 로 done 전용 재조회(`["list", "--status", "done", "--task", "t"]`)에
    별도 응답을 줄 수 있다 — 생략하면 `list_resp` 를 재사용(기존 테스트 호환·done count
    무관 케이스).
    """
    def _fn(args: list[str]) -> tuple[int, str]:
        if args[:3] == ["list", "--status", "done"]:
            return done_resp if done_resp is not None else list_resp
        if args[0] == "list":
            return list_resp
        if args[0] == "lint":
            assert args == ["lint", "--blocking"], f"lint 는 --blocking 으로 호출해야 함: {args}"
            return lint_resp
        raise AssertionError(f"예상치 못한 board 호출: {args}")
    return _fn


# ── _collect_board lint --blocking 일치 (T-0038) ─────────────────────────────────

def test_collect_board_advisory_only_does_not_abort(tmp_path):
    """advisory-only lint 출력(rc=0) → _collect_board 가 abort 안 함 · summary 정확.

    `lint --blocking` 은 advisory(unstable-ref-advice·status drift)만 있으면 rc=0 →
    부트스트랩이 sys.exit 하지 않고 통과하고, lint 요약은 헤더 제외 issue 수(2)다.
    """
    mod = _load_module()
    blocking_out = (
        "⚠️  2 lint issue(s) (0 blocking 차단):\n"
        "    [unstable-ref-advice] T-0001: 슬러그 참조 권고\n"
        "    [status-done-accum] T-0002: status drift\n"
    )
    board_fn = _make_board_fn((0, _BOARD_LIST_OUTPUT), (0, blocking_out))
    bootstrap = bootstrap_cli.PmBootstrap(pm_paths.home_at(tmp_path), run_board_fn=board_fn)

    # sys.exit 가 나면 SystemExit 으로 테스트 실패 — 발생하지 않아야 한다.
    board = bootstrap._collect_board()

    assert board["lint"] == "2 warnings"
    assert board["open_tickets"] == ["T-0010"]


def test_collect_board_blocking_lint_carries_flag_not_abort(tmp_path):
    """차단 카테고리 lint 출력(rc=1) → _collect_board 는 **abort 하지 않고** `lint_blocking`
    플래그를 실어 반환한다 (dump-then-warn·T-0195·ADR-0038). abort-before-dump 폐기 —
    run() 이 board/git/log 전체 dump 를 출력한 *뒤* 경고 + 비-0 종료(그 계약은
    test_pm_bootstrap_parsers 가 별도 가드). 여기선 _collect_board 가 SystemExit 안 냄을 고정."""
    mod = _load_module()
    blocking_out = (
        "⚠️  1 lint issue(s) (1 blocking 차단):\n"
        "  ✗ [dangling-wikilink] T-0003: 깨진 링크\n"
    )
    board_fn = _make_board_fn((0, _BOARD_LIST_OUTPUT), (1, blocking_out))
    bootstrap = bootstrap_cli.PmBootstrap(pm_paths.home_at(tmp_path), run_board_fn=board_fn)

    # sys.exit 가 나면 SystemExit 으로 실패 — dump-then-warn 이라 여기서 abort 하지 않는다.
    board = bootstrap._collect_board()
    assert board["lint_blocking"] is True
    assert board["lint_blocking_output"] == blocking_out
    assert board["open_tickets"] == ["T-0010"]


def test_collect_board_clean_passes(tmp_path):
    """clean lint 출력(rc=0) → lint='clean' 으로 통과."""
    mod = _load_module()
    board_fn = _make_board_fn((0, _BOARD_LIST_OUTPUT), (0, "✓ no lint issues\n"))
    bootstrap = bootstrap_cli.PmBootstrap(pm_paths.home_at(tmp_path), run_board_fn=board_fn)

    board = bootstrap._collect_board()
    assert board["lint"] == "clean"


# ── done(mine) 카운트 — default 뷰 비의존 (T-0198 회귀 fix) ──────────────────

_BOARD_DONE_OUTPUT = (
    "보드 목록 (T-NNNN)\n\n"
    "  [done   ] T-0001  완료된 티켓 1  -  -\n"
    "  [done   ] T-0002  완료된 티켓 2  -  -\n"
)


def test_collect_board_done_count_positive_via_separate_query(tmp_path):
    """done(mine) > 0 인 실제 케이스 — default 뷰(무-status)가 done 을 빼도(T-0197)
    별도 done 전용 재조회(T-0198)가 정확한 카운트를 채운다(0 으로 고착되는 회귀 방지).

    default 뷰 응답(`_BOARD_LIST_OUTPUT`)엔 done 행이 없다(T-0197 이 접음) — 이것만
    파싱하면 done=0 이 되는 게 바로 T-0197→T-0194 무력화 회귀였다. done 전용 응답
    (`_BOARD_DONE_OUTPUT`)엔 done 2건이 있다 — `_collect_board` 가 이를 반영해야 한다.
    """
    mod = _load_module()
    board_fn = _make_board_fn(
        (0, _BOARD_LIST_OUTPUT), (0, "✓ no lint issues\n"),
        done_resp=(0, _BOARD_DONE_OUTPUT))
    bootstrap = bootstrap_cli.PmBootstrap(pm_paths.home_at(tmp_path), run_board_fn=board_fn)
    bootstrap._task_name = "t"

    board = bootstrap._collect_board()
    assert board["counts"]["done"] == 2, (
        f"done(mine) 이 별도 재조회를 반영 안 함 — counts: {board['counts']!r}")
    # open/claimed/blocked 는 default 뷰(첫 호출) 값 그대로 보존돼야 한다(재조회 불필요).
    assert board["counts"]["open"] == 1


def test_collect_board_done_query_failure_degrades_to_zero(tmp_path):
    """done 전용 재조회가 실패(rc≠0·구버전 board.py 등)해도 `_collect_board` 는 abort 안 하고
    done=0 으로 fail-soft — 핵심 list(default 뷰)가 이미 성공했으므로 전체를 막지 않는다."""
    mod = _load_module()

    def _fn(args: list[str]) -> tuple[int, str]:
        if args[:3] == ["list", "--status", "done"]:
            return (1, "unknown flag")
        if args[0] == "list":
            return (0, _BOARD_LIST_OUTPUT)
        return (0, "✓ no lint issues\n")

    bootstrap = bootstrap_cli.PmBootstrap(pm_paths.home_at(tmp_path), run_board_fn=_fn)
    board = bootstrap._collect_board()  # sys.exit 가 나면 여기서 실패.
    assert board["counts"]["done"] == 0
    assert board["counts"]["open"] == 1


# ── 기본 보드 뷰 = --mine (T-0164·ADR-0033 ④) ────────────────────────────────

def test_collect_board_default_view_is_this_task(tmp_path):
    """_collect_board 가 list 를 `--task` 렌즈(이 task 스트림 + done 전용)로만 부른다 (T-0164·T-0198·ADR-0067).

    부트스트랩이 전체 contention 을 떠안지 않고 *이 task 스트림*만 surface 한다.

    `list` 호출은 **2 회**다(ADR-0067 — 옛 `["list", "--all"]` 접힘 모수·타 세션 claim 재조회 폐기):
    (1) 세션 뷰(`["list", "--task", <이름>]` — open/claimed/blocked, T-0197 이 done 을 접음)
    (2) done 전용(`["list", "--status", "done", "--task", <이름>]` — default 뷰가 done 을 안
    보여줘서 생긴 done 항상 0 회귀[T-0198] 를 메꿈)."""
    mod = _load_module()
    captured: list[list[str]] = []

    def _fn(args: list[str]) -> tuple[int, str]:
        captured.append(args)
        if args[0] == "list":
            return (0, _BOARD_LIST_OUTPUT)
        return (0, "✓ no lint issues\n")

    bootstrap = bootstrap_cli.PmBootstrap(pm_paths.home_at(tmp_path), run_board_fn=_fn)
    bootstrap._task_name = "t"
    bootstrap._collect_board()

    list_calls = [a for a in captured if a[0] == "list"]
    assert list_calls == [
        ["list", "--task", "t"],
        ["list", "--status", "done", "--task", "t"],
    ]
    assert not any("--all" in a for a in list_calls), "폐기된 --all 재조회(ADR-0067)"


# ── 빈 repo: rev-parse rc≠0 + symbolic-ref OK + log rc≠0 → fail-soft ──────────

def test_empty_repo_degrades_without_exit(tmp_path):
    """빈 repo서 _collect_git() 가 no_commits=True·branch="main"·commits==[] 로 degrade.

    rev-parse 는 빈 repo서 rc≠0(stdout 에 "HEAD" 를 찍기도 하므로 rc 로만 판정),
    symbolic-ref 는 rc 0 으로 브랜치명을 준다, log 는 rc≠0("아직 커밋 없음").
    어느 단계도 sys.exit 하지 않아야 한다.
    """
    mod = _load_module()
    git_fn = _make_git_fn({
        # rev-parse: 빈 repo서 fatal + stdout "HEAD" + rc 128.
        "rev-parse": (128, "fatal: ambiguous argument 'HEAD'\nHEAD\n"),
        # symbolic-ref: 빈 repo서도 rc 0 으로 브랜치명 반환.
        "symbolic-ref": (0, "main\n"),
        # log: 빈 repo서 "아직 커밋 없음" rc 128.
        "log": (128, "fatal: your current branch 'main' does not have any commits yet\n"),
        # status: 빈 repo서도 rc 0 (clean).
        "status": (0, ""),
    })
    bootstrap = bootstrap_cli.PmBootstrap(pm_paths.home_at(tmp_path), run_git_fn=git_fn)

    # sys.exit 가 발생하면 SystemExit 으로 테스트 실패 — 발생하지 않아야 한다.
    git = bootstrap._collect_git()

    assert git["no_commits"] is True
    assert git["branch"] == "main"
    assert git["commits"] == []
    assert git["working_tree"] == "clean"


def test_empty_repo_render_shows_fresh_clone(tmp_path):
    """no_commits 면 markdown 렌더가 "초기 커밋 없음 — fresh clone" 을 표시한다."""
    mod = _load_module()
    git_fn = _make_git_fn({
        "rev-parse": (128, "HEAD\n"),
        "symbolic-ref": (0, "main\n"),
        "log": (128, "no commits yet\n"),
        "status": (0, ""),
    })
    bootstrap = bootstrap_cli.PmBootstrap(pm_paths.home_at(tmp_path), run_git_fn=git_fn)
    git = bootstrap._collect_git()

    board = {"counts": {"done": 0, "open": 0, "claimed": 0, "blocked": 0},
             "open_tickets": [], "lint": "clean"}
    markdown = bootstrap_report._build_markdown(board, _NO_VERIFY, git, None, '2026-06-14 00:00 KST', environment=getattr(bootstrap, '_command_environment', None) or python_env._detect_command_environment(pm_paths.home_at(tmp_path)), task_name=getattr(bootstrap, '_task_name', None), state_path=bootstrap._pm_state_display_path())

    assert "초기 커밋 없음 — fresh clone" in markdown
    # 빈 repo면 "마지막 3 commit:" 헤더는 나오지 않는다.
    assert "마지막 3 commit" not in markdown


def test_empty_repo_json_carries_no_commits_flag(tmp_path):
    """JSON 렌더도 no_commits=True 를 그대로 실어 보낸다 (소비자 일관성)."""
    mod = _load_module()
    git_fn = _make_git_fn({
        "rev-parse": (128, "HEAD\n"),
        "symbolic-ref": (0, "main\n"),
        "log": (128, "no commits yet\n"),
        "status": (0, ""),
    })
    bootstrap = bootstrap_cli.PmBootstrap(pm_paths.home_at(tmp_path), run_git_fn=git_fn)
    git = bootstrap._collect_git()

    board = {"counts": {"done": 0, "open": 0, "claimed": 0, "blocked": 0},
             "open_tickets": [], "lint": "clean"}
    data = bootstrap_report._build_json(board, _NO_VERIFY, git, None, '2026-06-14 00:00 KST', environment=getattr(bootstrap, '_command_environment', None) or python_env._detect_command_environment(pm_paths.home_at(tmp_path)), task_name=getattr(bootstrap, '_task_name', None))

    assert data["git"]["no_commits"] is True
    assert data["git"]["commits"] == []


# ── 정상 repo: rev-parse OK → 기존 동작 보존 ──────────────────────────────────

def test_normal_repo_preserves_existing_behavior(tmp_path):
    """커밋이 있는 정상 repo는 symbolic-ref 대체 조회 없이 rev-parse 만으로 동작한다."""
    mod = _load_module()
    git_fn = _make_git_fn({
        "rev-parse": (0, "main\n"),
        "log": (0, "abc1234 first commit\ndef5678 second commit\n"),
        "status": (0, " M file.py\n"),
    })
    bootstrap = bootstrap_cli.PmBootstrap(pm_paths.home_at(tmp_path), run_git_fn=git_fn)
    git = bootstrap._collect_git()

    assert git["no_commits"] is False
    assert git["branch"] == "main"
    assert git["commits"] == [("abc1234", "first commit"), ("def5678", "second commit")]
    assert git["working_tree"] == "1 files modified"


# ── 진짜 git repo 아님: symbolic-ref·status 전부 실패 → 명확히 중단 ────────────

def test_non_git_repo_aborts_clearly(tmp_path):
    """git repo 자체가 아니면(rev-parse·symbolic-ref 둘 다 실패) sys.exit 로 중단.

    빈 repo 의 fail-soft 와 달리, 대체 branch 조회까지 실패하면 진짜 비-git 상태다.
    중단 메시지는 빈 repo 와 구분되도록 "git repo 아님" 을 담아야 한다.
    """
    mod = _load_module()
    git_fn = _make_git_fn({
        "rev-parse": (128, "fatal: not a git repository\n"),
        "symbolic-ref": (128, "fatal: not a git repository\n"),
    })
    bootstrap = bootstrap_cli.PmBootstrap(pm_paths.home_at(tmp_path), run_git_fn=git_fn)

    with pytest.raises(SystemExit) as exc:
        bootstrap._collect_git()
    assert exc.value.code == 1


def test_non_git_repo_status_failure_aborts(capsys, tmp_path):
    """rev-parse 정상이라도 status 가 실패하면(드문 비-git 신호) "git repo 아님" 중단."""
    mod = _load_module()
    git_fn = _make_git_fn({
        "rev-parse": (0, "main\n"),
        "log": (0, "abc1234 c\n"),
        "status": (128, "fatal: not a git repository\n"),
    })
    bootstrap = bootstrap_cli.PmBootstrap(pm_paths.home_at(tmp_path), run_git_fn=git_fn)

    with pytest.raises(SystemExit) as exc:
        bootstrap._collect_git()
    assert exc.value.code == 1
    err = capsys.readouterr().err
    assert "git repo 아님" in err
