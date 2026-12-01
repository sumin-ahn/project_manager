"""PM-홈 기준 도구의 worktree cwd 오실행 가드 (T-0345).

board 계열 도구(`board.py new/promote/claim/complete`·`ticket_finish`)를 PM 홈(②)의 등록
worktree(`work/<repo>_<N>`) cwd 에서 실행하면 도구가 cwd 기준 자기 대상 저장소(REPO)로 그 worktree
트리에 조용히 착지해 stray 산출을 낸다 — PM 71 한 세션 3회 실측: (1) `board.py lint` 오경보
(2) `ticket_finish` 가 stray `wiki/log/current.md` (3) `board.py new` 가 잘못된 ID
네임스페이스의 stray `T-0001`. worktree(①)는 코드 전용·board 는 PM 홈(②) 소유(ADR-0027).

이 테스트는:
  - detector(`_pm_home_worktree_wrong_repo`·3중 conjunction)의 정확성(오탐 0),
  - 쓰기-경로 가드가 실측 3사례를 fail-loud 로 닫음(실 git worktree 재현 픽스처),
  - 읽기 경로(lint)·PM 홈·솔로/standalone·①-자체 board 사용 무회귀
를 검증한다. 도구는 패키지가 아니므로 importlib 동적 로드(관용구).
"""
from __future__ import annotations

from pm_engine.domain import board_command_rules


from pm_engine.cli import board_cmd
from pm_engine.cli import board_dispatch
from pm_engine.domain import board_command_rules
from pm_engine.infra import pm_paths


import argparse
import importlib.util
import json
import os
import subprocess
import sys
import types
from pathlib import Path

import pytest

from conftest import ensure_product_slot
from pm_engine.infra import git, pm_paths
from pm_engine.app import update_finish, wiki_lint
from pm_engine.cli import ticket_finish as ticket_finish_cli

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"
BOARD_PY = TOOLS / "board.py"


def _load(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _load_board():
    return _load("board_misanchor_test", BOARD_PY)


# ── fixture helpers ──────────────────────────────────────────────────────

def _git(args: list[str], cwd: Path) -> subprocess.CompletedProcess:
    env = {
        **os.environ,
        "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
        "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t",
    }
    # encoding 명시 — text=True 만 주면 로캘 코덱으로 디코딩해 CP949 콘솔(Windows)에서
    # 비-ASCII 경로/메시지가 UnicodeDecodeError 를 낼 수 있다(엔진 subprocess 관례와 동일).
    return subprocess.run(["git", *args], cwd=str(cwd), env=env,
                          capture_output=True, text=True,
                          encoding="utf-8", errors="replace", check=True)


def _make_real_board(pm_dir: Path, *, split: bool = True) -> Path:
    """`.project_manager`(pm_dir) 에 *실* board(T-*.md 1개)를 만든다.

    split=True → board/tickets (ADR-0033 ① 분리·submodule), False → wiki/tickets (legacy).
    """
    base = (pm_dir / "board" / "tickets") if split else (pm_dir / "wiki" / "tickets")
    for status in ("open", "claimed", "blocked", "done"):
        (base / status).mkdir(parents=True, exist_ok=True)
    (base / "done" / "T-0100-x.md").write_text("---\nid: T-0100\n---\n# x\n", encoding="utf-8")
    return base


def _make_area_registry(pm_dir: Path, *, split: bool = True) -> Path:
    """`.project_manager`(pm_dir) 에 저장소 등록부(areas.md)와 그 `merge=union` 선언을 만든다 — `board.py init` 이 만드는 PM 홈의 사실."""
    registry = (pm_dir / "board" / "areas.md") if split else (pm_dir / "areas.md")
    registry.parent.mkdir(parents=True, exist_ok=True)
    registry.write_text("# Area Registry\n", encoding="utf-8")
    (pm_dir.parent / ".gitattributes").write_text(".project_manager/areas.md merge=union\n", encoding="utf-8")
    return registry


def _make_scaffold_board(pm_dir: Path) -> None:
    """worktree 출하 구성: wiki/tickets 빈 scaffold (README/.gitkeep 만·실 티켓 0)."""
    base = pm_dir / "wiki" / "tickets"
    for status in ("open", "claimed", "blocked", "done"):
        (base / status).mkdir(parents=True, exist_ok=True)
        (base / status / ".gitkeep").write_text("", encoding="utf-8")
    (base / "README.md").write_text("scaffold\n", encoding="utf-8")


def _register_slot(pm_home: Path, worktree: Path, *, slot: str | None = None) -> Path:
    """worktree_pool 기록과 같은 구조로 슬롯 하나를 등록한다. 상태와 무관하게 경로 등록이 소유 증거다."""
    record_path = pm_home / ".project_manager" / ".local" / "worktree-leases.json"
    record_path.parent.mkdir(parents=True, exist_ok=True)
    if slot is None:
        slot = str(worktree.relative_to(pm_home))
    record_path.write_text(
        json.dumps(
            {
                "leases": [
                    {
                        "slot": slot,
                        "repo": "product",
                        "session": "dev",
                        "started": "",
                        "state": "leased",
                    }
                ]
            },
            ensure_ascii=False,
        )
        + "\n",
        encoding="utf-8",
    )
    return record_path


def _make_pm_home_with_worktree(
    tmp_path: Path, *, register: bool = True
) -> tuple[Path, Path]:
    """실측 재현 토폴로지: PM 홈(실 board 소유) + 등록 worktree(`work/<repo>_1`·*실* linked git
    worktree·빈 board scaffold). 반환 (pm_home, worktree)."""
    pm_home = tmp_path / "project_manager"
    (pm_home / ".project_manager").mkdir(parents=True)
    _make_real_board(pm_home / ".project_manager", split=True)
    _make_area_registry(pm_home / ".project_manager", split=True)
    # PM 홈은 자기 main checkout 이다 — 선언이 없으면 `git rev-parse` 가 픽스처를 감싼
    # 저장소(이 worktree)를 답해 PM 홈이 linked worktree 로 오판된다.
    _git(["init", "-q", "-b", "main"], pm_home)

    # ADR-0027 실 구성: 공유 bare 저장소는 PM 홈 안 `.repos/<repo>.git` 에 있다
    # (`worktree_pool.bare_repo_path`). 슬롯의 `.git` 포인터가 그 자리를 통해 소유 PM 홈을
    # 선언하므로, 소유 판정이 조상 추측 없이 성립한다.
    seed = tmp_path / "product-seed"
    seed.mkdir(parents=True)
    _git(["init", "-q", "-b", "main"], seed)
    (seed / "seed.txt").write_text("seed\n", encoding="utf-8")
    _git(["add", "-A"], seed)
    _git(["commit", "-qm", "seed"], seed)
    src = pm_home / ".repos" / "product.git"
    src.parent.mkdir(parents=True, exist_ok=True)
    _git(["clone", "-q", "--bare", str(seed), str(src)], tmp_path)
    worktree = pm_home / "work" / "product_1"
    _git(["worktree", "add", "-q", str(worktree)], src)

    # worktree 는 코드 전용·board 미소유 → 빈 scaffold 만(실 티켓 0).
    _make_scaffold_board(worktree / ".project_manager")
    if register:
        _register_slot(pm_home, worktree)
    return pm_home, worktree


def _fake_runner(git_dir: str, common_dir: str):
    """`_is_linked_worktree` 용 git runner 대역 — --git-dir/--git-common-dir 에 캔값 반환."""
    def run(cmd, **kwargs):
        arg = cmd[-1]
        val = {"--git-dir": git_dir, "--git-common-dir": common_dir}[arg]
        return types.SimpleNamespace(returncode=0, stdout=val + "\n", stderr="")
    return run


# board 모듈의 쓰기-타깃 module 상수(REPO 파생이 아니라 import 시점 고정) — REPO 만 monkeypatch
# 하면 이들은 여전히 실 트리를 가리켜, 검사가 (회귀로) 실행되지 않으면 실 worktree 를 오염시킨다
# (바로 이 티켓이 닫는 클래스가 테스트 자신을 물었던 실제 사례). 아래로 전부 fixture 트리로
# 재바인딩해 어떤 mutation 이 돌더라도 실 트리 오염 0(hermetic).
_WRITE_TARGET_CONSTS: dict[str, str] = {}


def _isolate_board_module(b, monkeypatch, root: Path) -> None:
    """board 모듈 REPO + 모든 쓰기-타깃 상수를 fixture `root` 로 격리한다(hermetic).

    검사가 정상 실행되면 명령이 아예 안 도므로 무의미하지만, 검사가 회귀로 실행되지 않아도
    실 트리 대신 fixture 로만 쓰게 해 테스트가 실 worktree 를 오염시키지 못하게 한다(방어)."""
    pm = root / ".project_manager"
    monkeypatch.setattr(b, "REPO", root)
    for name, rel in _WRITE_TARGET_CONSTS.items():
        monkeypatch.setattr(b, name, pm / rel, raising=False)
    # 재바인딩 대상 파일들이 쓰일 base 디렉토리를 미리 만든다(refresh=board.md·log append 등).
    for d in (pm, pm / "wiki", pm / "wiki" / "log", pm / ".local"):
        d.mkdir(parents=True, exist_ok=True)


@pytest.fixture
def pm_home_worktree(tmp_path):
    return _make_pm_home_with_worktree(tmp_path)


# ── _is_linked_worktree (runner 주입·hermetic) ────────────────────────────

def test_is_linked_worktree_differing_dirs_true():
    r = _fake_runner("/x/.git/worktrees/w1", "/x/.git")
    assert git._is_linked_worktree(Path("/anywhere"), runner=r) is True


def test_is_linked_worktree_same_dirs_false():
    r = _fake_runner("/x/.git", "/x/.git")
    assert git._is_linked_worktree(Path("/anywhere"), runner=r) is False


def test_is_linked_worktree_git_error_false():
    def r(cmd, **kwargs):
        return types.SimpleNamespace(returncode=128, stdout="", stderr="not a git repo")

    assert git._is_linked_worktree(Path("/anywhere"), runner=r) is False


def test_is_linked_worktree_runner_raises_false():
    def r(cmd, **kwargs):
        raise FileNotFoundError("git")

    assert git._is_linked_worktree(Path("/x"), runner=r) is False


def test_is_linked_worktree_real_worktree_true(pm_home_worktree):
    # 실 git worktree 는 default(실) runner 로도 linked True.
    _pm_home, worktree = pm_home_worktree
    assert git._is_linked_worktree(worktree) is True


def test_is_linked_worktree_real_pm_home_false(pm_home_worktree):
    # PM 홈(main checkout 아님·비-git tmp) → False.
    pm_home, _worktree = pm_home_worktree
    assert git._is_linked_worktree(pm_home) is False


# ── T-0465 read target repo display ───────────────────────────────────────────

def _read_argv(subcommand: str) -> list[str]:
    """각 read leaf의 최소 실행 argv. 새 read leaf는 이 표가 아니라 parametrize에 먼저 잡힌다."""
    argv = subcommand.split()
    if subcommand in {"show", "tier-signals"}:
        argv.append("T-0100")
    if subcommand == "cluster show":
        argv.append("cluster")
    return argv


@pytest.mark.parametrize("subcommand", sorted(board_command_rules._READ_SUBCOMMANDS))
def test_every_read_subcommand_surfaces_real_worktree_anchor(
        pm_home_worktree, monkeypatch, capsys, subcommand):
    """REPO가 정하는 실제 등록 worktree 대상 저장소를 모든 read dispatch가 첫 줄에 표시한다.

    cwd를 바꾸지 않는다. 이 검증 기준은 cwd가 아니라 dispatch의 `_READ_SUBCOMMANDS` 전수와
    실제 git worktree 판정이다.
    """
    b = _load_board()
    pm_home, worktree = pm_home_worktree
    _isolate_board_module(b, monkeypatch, worktree)

    b.main(_read_argv(subcommand))
    first_line = capsys.readouterr().out.splitlines()[0]
    assert first_line == (
        f"대상 저장소: {worktree} (worktree) → PM 입력 대상 저장소: {pm_home} "
        f"(PM 홈 대체 입력: {board_command_rules._READ_PM_INPUTS_BY_SUBCOMMAND[subcommand]})"
    )


def test_show_from_boardless_worktree_reads_single_record_owner(
        pm_home_worktree, monkeypatch, capsys):
    """실제 빈 worktree 트리에서 show가 PM 홈 티켓을 읽고 선택 홈을 첫 줄에 드러낸다."""
    b = _load_board()
    pm_home, worktree = pm_home_worktree
    local_tickets = worktree / ".project_manager" / "wiki" / "tickets"
    assert list(local_tickets.glob("*/*.md")) == [], "전제 붕괴 — worktree에 실 티켓이 있음"
    owner_ticket = (
        pm_home
        / ".project_manager"
        / "board"
        / "tickets"
        / "done"
        / "T-0100-x.md"
    )
    assert owner_ticket.is_file(), "전제 붕괴 — PM 홈의 조회 대상 티켓이 없음"

    _isolate_board_module(b, monkeypatch, worktree)
    assert b.main(["show", "T-0100"]) == 0
    captured = capsys.readouterr()
    assert captured.out.splitlines()[0] == (
        f"대상 저장소: {worktree} (worktree) → PM 입력 대상 저장소: {pm_home} "
        f"(PM 홈 대체 입력: {board_command_rules._READ_PM_INPUTS_BY_SUBCOMMAND['show']})"
    )
    assert "-- T-0100 (done/) --" in captured.out
    assert "ticket not found" not in (captured.out + captured.err)
    assert pm_paths.home_at(b.REPO) == pm_paths.home_at(worktree), "read dispatch 뒤 앵커 Home이 바뀜"


def test_read_dispatch_redirects_all_pm_owned_inputs_only_during_call(
        pm_home_worktree, monkeypatch, capsys):
    """read 호출 구간의 board/wiki/hooks/local 상태가 단일 PM 홈을 따르고 종료 뒤 원복된다."""
    b = _load_board()
    pm_home, worktree = pm_home_worktree
    _isolate_board_module(b, monkeypatch, worktree)
    observed: list[tuple[Path, ...]] = []
    args = argparse.Namespace(
        cmd="list",
        idea_cmd=None,
        prefix_cmd=None,
        fn=lambda home, _args: observed.append(
            (
                home.board_root, pm_paths.tickets_dir(home), pm_paths.areas_file(home),
                pm_paths.decisions_dir(home),
                pm_paths.ideas_dir(home), pm_paths.specs_dir(home), pm_paths.architecture_file(home),
                pm_paths.status_file(home),
                pm_paths.hooks_dir(home), home.local_conf, pm_paths.leases_file(home), pm_paths.domain_dir(home),
                *wiki_lint._scope_aware_dirs(home),
            )
        )
        or 0,
    )
    monkeypatch.setattr(
        board_cmd,
        "build_parser",
        lambda **_kwargs: types.SimpleNamespace(parse_args=lambda _argv: args),
    )

    assert b.main([]) == 0
    owner_board = pm_home / ".project_manager" / "board"
    owner_pm = pm_home / ".project_manager"
    assert observed == [
        (
            owner_board, owner_board / "tickets", owner_board / "areas.md",
            owner_pm / "wiki" / "decisions", owner_pm / "wiki" / "ideas",
            owner_pm / "wiki" / "specs", owner_pm / "wiki" / "architecture.md",
            owner_pm / "wiki" / "status.md", owner_pm / "hooks",
            owner_pm / "local.conf", owner_pm / ".local" / "worktree-leases.json",
            owner_pm / "wiki" / "domain",
            owner_pm / "wiki" / "decisions", owner_pm / "wiki" / "specs",
        )
    ]
    assert pm_paths.home_at(b.REPO).board_root == worktree / ".project_manager" / "wiki"
    assert pm_paths.home_at(b.REPO) == pm_paths.home_at(worktree)
    capsys.readouterr()


def test_worktree_lint_output_equals_pm_home_and_resolves_pm_wiki_targets(
        pm_home_worktree, monkeypatch, capsys):
    """대상 저장소를 반쪽만 바꿔 끼운 경우의 실제 오답을 고정한다.

    worktree에는 decisions/가 없고 PM 홈 티켓은 ADR을 참조한다. PM 홈 lint와 worktree
    대체 lint의 대상 저장소 첫 줄을 제외한 출력·rc가 완전히 같아야 하며, ADR dangling이 없어야 한다.
    board 없는 대상 저장소와 PM-only target을 명시 생성하므로 skip/vacuous 경로가 없다.
    """
    b = _load_board()
    pm_home, worktree = pm_home_worktree
    ticket = (
        pm_home / ".project_manager" / "board" / "tickets" / "done" / "T-0100-x.md"
    )
    ticket.write_text(
        "---\nid: T-0100\ntitle: x\ndepends_on: []\nblocks: []\n---\n"
        "# T-0100 — x\n\n참고: [[ADR-0001]]\n",
        encoding="utf-8",
    )
    decisions = pm_home / ".project_manager" / "wiki" / "decisions"
    decisions.mkdir(parents=True)
    (decisions / "0001-anchor.md").write_text(
        "---\ntitle: anchor\nauthor: dev/pm-1\nstatus: accepted\n---\n"
        "# ADR-0001 — anchor\n",
        encoding="utf-8",
    )
    assert not (
        worktree / ".project_manager" / "wiki" / "decisions"
    ).exists(), "전제 붕괴 — worktree에 decisions가 있어 반쪽 재앵커를 재현하지 못함"
    assert "[[ADR-0001]]" in ticket.read_text(encoding="utf-8")

    _isolate_board_module(b, monkeypatch, pm_home)
    pm_rc = b.main(["lint"])
    pm_result = capsys.readouterr()

    _isolate_board_module(b, monkeypatch, worktree)
    wt_rc = b.main(["lint"])
    wt_result = capsys.readouterr()

    assert wt_rc == pm_rc
    assert wt_result.out.splitlines()[1:] == pm_result.out.splitlines()[1:]
    assert wt_result.err == pm_result.err
    assert "[dangling-wikilink] ADR-0001" not in wt_result.out
    assert wt_result.out.splitlines()[0].endswith(
        f"(PM 홈 대체 입력: {board_command_rules._READ_PM_INPUTS_BY_SUBCOMMAND['lint']})"
    )
    assert pm_paths.home_at(b.REPO) == pm_paths.home_at(worktree)


def test_worktree_idea_list_reads_pm_home_idea_content(
        pm_home_worktree, monkeypatch, capsys):
    """idea list도 빈 worktree 디렉토리가 아니라 같은 PM 홈의 실제 idea 내용을 출력한다."""
    b = _load_board()
    pm_home, worktree = pm_home_worktree
    idea_dir = pm_home / ".project_manager" / "wiki" / "ideas" / "open"
    idea_dir.mkdir(parents=True)
    (idea_dir / "0001-anchor.md").write_text(
        "---\nid: '0001'\ntitle: PM home idea\nstatus: open\ntags: []\n---\n# idea\n",
        encoding="utf-8",
    )
    assert not (
        worktree / ".project_manager" / "wiki" / "ideas"
    ).exists(), "전제 붕괴 — worktree에 ideas가 있어 대체 내용을 검증할 수 없음"

    _isolate_board_module(b, monkeypatch, worktree)
    assert b.main(["idea", "list"]) == 0
    captured = capsys.readouterr()
    assert "PM home idea" in captured.out
    assert "(no ideas)" not in captured.out
    assert captured.out.splitlines()[0].endswith("(PM 홈 대체 입력: ideas)")


def _make_unresolvable_worktree(tmp_path: Path) -> Path:
    """어느 PM 홈의 worktree 도 아닌 대상 저장소 — 공용 저장소 자리가 `<X>/.repos/<repo>.git` 도
    `<X>/.git` 도 아니라 소유 PM 홈이 유도되지 않는다(실 board 없는 빈 scaffold)."""
    seed = tmp_path / "vendor-seed"
    seed.mkdir(parents=True)
    _git(["init", "-q", "-b", "main"], seed)
    (seed / "seed.txt").write_text("seed\n", encoding="utf-8")
    _git(["add", "-A"], seed)
    _git(["commit", "-qm", "seed"], seed)
    bare = tmp_path / "vendor" / "app.git"
    bare.parent.mkdir(parents=True)
    _git(["clone", "-q", "--bare", str(seed), str(bare)], tmp_path)
    target_repo = tmp_path / "vendor-worktree"
    _git(["worktree", "add", "-q", str(target_repo)], bare)
    _make_scaffold_board(target_repo / ".project_manager")
    return target_repo


def test_unresolvable_anchor_read_line_does_not_assert_worktree_role(
        tmp_path, monkeypatch, capsys):
    """소유 PM 홈이 유도되지 않는 대상 저장소의 read 조회는 `worktree` 역할을 단언하지 않는다.

    해소 실패는 확인된 사실이 아니라 확인의 부재다. 그 부재로 첫 줄이 `(worktree)` 라고
    말하면 확인되지 않은 소속을 양성 판정으로 바꾸는 것이다. 실패한 실행은 read dispatch 에
    들어오지 못하고 `main()` 이 `[중단] …` + rc1 로 번역한다.
    """
    b = _load_board()
    target_repo = _make_unresolvable_worktree(tmp_path)
    assert list(
        (target_repo / ".project_manager" / "wiki" / "tickets").glob("*/*.md")
    ) == [], "전제 붕괴 — 앵커에 실 티켓이 있음"

    _isolate_board_module(b, monkeypatch, target_repo)
    assert b.main(["show", "T-0100"]) == 1
    captured = capsys.readouterr()
    assert "(worktree)" not in captured.out
    assert "[중단] 소유 PM 홈을 확정할 수 없습니다" in captured.err
    assert "PM 홈을 찾지 못했습니다" in captured.err
    assert "ticket not found" not in (captured.out + captured.err)


def test_unresolvable_anchor_mutation_stops_with_guidance_not_traceback(
        tmp_path, monkeypatch, capsys):
    """같은 해소 실패가 mutation 경로에서도 안내 + rc1 이다 — 두 얼굴을 갖지 않는다.

    `main()` 은 CLI 최외곽이라 예외가 여기를 통과하면 사용자는 traceback 을 본다. 번역
    지점을 하나로 모아 read·mutation 이 같은 원인에서 같은 안내를 낸다. 실패는 여전히
    실패다 — rc1 이고 대상 저장소에 아무것도 쓰지 않는다.
    """
    b = _load_board()
    target_repo = _make_unresolvable_worktree(tmp_path)
    _isolate_board_module(b, monkeypatch, target_repo)

    assert b.main(["claim", "T-0100"]) == 1
    captured = capsys.readouterr()
    assert "[중단] 소유 PM 홈을 확정할 수 없습니다" in captured.err
    assert "PM 홈을 찾지 못했습니다" in captured.err
    assert list(
        (target_repo / ".project_manager" / "wiki" / "tickets").glob("*/*.md")
    ) == [], "미해소 앵커에서 mutation 이 티켓을 만들었다"


def test_boardless_worktree_owner_comes_from_its_own_git_declaration(
        tmp_path, monkeypatch, capsys):
    """다른 홈이 같은 슬롯을 자기 기록에 등재해도 소유자는 슬롯의 `.git` 선언이 정한다.

    옛 해소는 경로 조상 기준과 git 기준을 각각 후보로 세워 두 홈이 모두 '등록'을 주장하면 모호로
    막았다. 유도는 후보를 하나만 만든다 — 공용 저장소를 둔 홈이 소유자이고, 경로만 겹치는
    홈의 기록 등재는 소유권을 만들지 못한다(답이 하나이거나 예외).
    """
    b = _load_board()
    path_home = tmp_path / "path-home"
    git_home = tmp_path / "git-home"
    for home in (path_home, git_home):
        (home / ".project_manager").mkdir(parents=True)
        _make_real_board(home / ".project_manager", split=True)

    seed = tmp_path / "product-seed"
    seed.mkdir()
    _git(["init", "-q", "-b", "main"], seed)
    (seed / "seed.txt").write_text("seed\n", encoding="utf-8")
    _git(["add", "-A"], seed)
    _git(["commit", "-qm", "seed"], seed)
    src = git_home / ".repos" / "product.git"
    src.parent.mkdir(parents=True)
    _git(["clone", "-q", "--bare", str(seed), str(src)], tmp_path)
    worktree = path_home / "work" / "product_1"
    worktree.parent.mkdir(parents=True)
    _git(["worktree", "add", "-q", str(worktree)], src)
    _make_scaffold_board(worktree / ".project_manager")

    _register_slot(path_home, worktree)
    alias = git_home / "work" / "product_1"
    alias.parent.mkdir(parents=True)
    alias.symlink_to(worktree, target_is_directory=True)
    _register_slot(git_home, worktree, slot="work/product_1")
    assert alias.resolve() == worktree.resolve(), "전제 붕괴 — 두 번째 기록 슬롯이 대상과 다름"

    _isolate_board_module(b, monkeypatch, worktree)
    assert b.main(["show", "T-0100"]) == 0
    captured = capsys.readouterr()
    assert captured.out.splitlines()[0] == (
        f"대상 저장소: {worktree} (worktree) → PM 입력 대상 저장소: {git_home} "
        f"(PM 홈 대체 입력: {board_command_rules._READ_PM_INPUTS_BY_SUBCOMMAND['show']})"
    )
    assert f"PM 입력 대상 저장소: {path_home}" not in captured.out


def test_read_anchor_labels_only_registered_home_as_pm_home(
        pm_home_worktree, monkeypatch, capsys):
    """저장소 등록부를 가진 자기 소유 홈은 PM 홈, 일반 clone처럼 증거 없는 대상 저장소는 비단언으로 표시한다."""
    b = _load_board()
    pm_home, _worktree = pm_home_worktree
    _isolate_board_module(b, monkeypatch, pm_home)
    assert b.main(["list"]) == 0
    assert capsys.readouterr().out.splitlines()[0] == f"대상 저장소: {pm_home} (PM 홈)"

    plain_clone = pm_home.parent / "plain-clone"
    plain_clone.mkdir()
    _git(["init", "-q", "-b", "main"], plain_clone)
    _isolate_board_module(b, monkeypatch, plain_clone)
    assert b.main(["list"]) == 0
    assert capsys.readouterr().out.splitlines()[0] == f"대상 저장소: {plain_clone} (역할 미상)"


def test_read_anchor_labels_a_fresh_home_without_tickets_as_pm_home(tmp_path, monkeypatch, capsys):
    """티켓이 아직 없는 새 PM 홈도 첫 줄이 PM 홈이다 — 판정 사실은 저장소 등록부다."""
    b = _load_board()
    fresh = tmp_path / "fresh-home"
    (fresh / ".project_manager").mkdir(parents=True)
    _make_scaffold_board(fresh / ".project_manager")
    _make_area_registry(fresh / ".project_manager", split=False)
    _git(["init", "-q", "-b", "main"], fresh)
    _isolate_board_module(b, monkeypatch, fresh)
    assert b.main(["list"]) == 0
    assert capsys.readouterr().out.splitlines()[0] == f"대상 저장소: {fresh} (PM 홈)"


def test_old_home_without_registry_reads_as_pm_home_after_the_update_migration(tmp_path, monkeypatch, capsys):
    """등록부가 없던 옛 PM 홈(티켓은 있음)도 갱신의 등록부 옮기기를 거치면 PM 홈이다.

    옮기기(`update_finish.migrate_verify_settings` → `_migrate_areas_verify`)는 등록부가 없으면 새로 만들고 자기 행을
    넣는다. 판정 사실은 그 등록부이고 티켓 수가 아니다.
    """
    b = _load_board()
    old = tmp_path / "old-home"
    (old / ".project_manager").mkdir(parents=True)
    _make_real_board(old / ".project_manager", split=False)
    _git(["init", "-q", "-b", "main"], old)
    _git(["config", "user.email", "t@t"], old)
    assert pm_paths._has_area_registry(old) is False

    assert update_finish.migrate_verify_settings(old, write=True) is True
    capsys.readouterr()
    assert pm_paths._has_area_registry(old) is True
    _isolate_board_module(b, monkeypatch, old)
    assert b.main(["list"]) == 0
    assert capsys.readouterr().out.splitlines()[0] == f"대상 저장소: {old} (PM 홈)"


def test_read_from_slot_that_carries_committed_tickets_reads_the_owning_home(
        pm_home_worktree, monkeypatch, capsys):
    """홈 자기 저장소의 슬롯이 커밋된 티켓을 품어도 읽기는 소유 홈 board 다(슬롯의 묵은 사본을 PM 홈이라 부르지 않는다)."""
    b = _load_board()
    pm_home, worktree = pm_home_worktree
    _make_real_board(worktree / ".project_manager", split=False)
    _make_area_registry(worktree / ".project_manager", split=False)
    _isolate_board_module(b, monkeypatch, worktree)
    assert b.main(["list"]) == 0
    first = capsys.readouterr().out.splitlines()[0]
    assert first.startswith(f"대상 저장소: {worktree} (worktree) → PM 입력 대상 저장소: {pm_home.resolve()}"), first


@pytest.mark.parametrize("subcommand", sorted(board_command_rules._MUTATION_SUBCOMMANDS))
def test_mutation_dispatch_never_prints_read_anchor(monkeypatch, subcommand):
    """모든 mutation leaf는 display-only read 대상 저장소 표시를 타지 않는다(rc/차단 경로 불변)."""
    b = _load_board()
    args = _dispatch_namespace(b, subcommand, lambda _home, _args: 0)
    monkeypatch.setattr(board_cmd, "build_parser", lambda **_kwargs: types.SimpleNamespace(parse_args=lambda _argv: args))
    monkeypatch.setattr(board_dispatch, "_guard_worktree_wrong_repo", lambda _home, _action: False)
    monkeypatch.setattr(
        board_dispatch, "_print_read_target_repo",
        lambda _home: pytest.fail(f"mutation {subcommand!r} printed a read anchor"),
    )
    assert b.main([]) == 0


# ── _pm_home_worktree_wrong_repo (대상 저장소 자신의 `.git` 선언 유도) ──────────────
# 판정 입력은 대상 저장소의 `.git` 포인터와 유도된 홈의 슬롯 대여 기록뿐이다 — git subprocess 도,
# 조상 훑기도 없으므로 runner 주입 경로가 사라졌다. 아래는 유도 표의 행 전수다.

def test_detector_flags_registered_two_git_slot(pm_home_worktree):
    """`.repos/<repo>.git` 공용 저장소를 가리키는 등록 슬롯 → 소유 PM 홈."""
    b = _load_board()
    pm_home, worktree = pm_home_worktree
    assert pm_paths._pm_home_worktree_wrong_repo(pm_paths.home_at(worktree)) == pm_home.resolve()


def test_detector_none_when_anchor_is_plain_checkout(tmp_path):
    """`.git` 이 디렉토리면 이 트리는 아무의 linked worktree 도 아니다 → None."""
    b = _load_board()
    plain = tmp_path / "plain-clone"
    plain.mkdir()
    _git(["init", "-q", "-b", "main"], plain)
    _make_scaffold_board(plain / ".project_manager")
    assert pm_paths._pm_home_worktree_wrong_repo(pm_paths.home_at(plain)) is None


def test_detector_flags_registered_slot_that_carries_committed_tickets(tmp_path):
    """작업 폴더가 커밋된 티켓을 품어도(홈 자기 저장소의 슬롯) 소유 판정은 `.git` 선언이다 → PM 홈을 돌려준다."""
    b = _load_board()
    pm_home, worktree = _make_pm_home_with_worktree(tmp_path)
    _make_real_board(worktree / ".project_manager", split=False)
    assert pm_paths._pm_home_worktree_wrong_repo(pm_paths.home_at(worktree)) == pm_home.resolve()


def test_detector_none_for_markerless_tree_inside_a_pm_home(tmp_path):
    """`.git` 없는 합성 트리는 PM 홈 *안*에 있어도 자기 자신이다 → None(위치 불참)."""
    b = _load_board()
    pm_home, worktree = _make_pm_home_with_worktree(tmp_path)
    nested = worktree / ".project_manager" / ".local" / "tmp" / "anchor"
    nested.mkdir(parents=True)
    _make_scaffold_board(nested / ".project_manager")
    assert pm_paths._pm_home_worktree_wrong_repo(pm_paths.home_at(nested)) is None
    assert pm_paths._pm_home_worktree_wrong_repo(pm_paths.home_at(pm_home / 'vendor-tree')) is None


def test_detector_fails_loud_when_owning_pm_home_is_unresolvable(tmp_path):
    """소유 PM 홈을 확정 못 하는 linked worktree 는 자기 대상 저장소로 바꾸지 않고 터진다."""
    b = _load_board()
    source = tmp_path / "foreign-source"
    source.mkdir()
    _git(["init", "-q", "-b", "main"], source)
    (source / "seed.txt").write_text("seed\n", encoding="utf-8")
    _git(["add", "-A"], source)
    _git(["commit", "-qm", "seed"], source)
    stray = tmp_path / "unrelated_pm" / "vendor" / "someproj"
    stray.parent.mkdir(parents=True)
    _make_real_board(tmp_path / "unrelated_pm" / ".project_manager", split=True)
    _git(["worktree", "add", "-q", str(stray)], source)
    _make_scaffold_board(stray / ".project_manager")

    with pytest.raises(pm_paths.PmHomeResolutionError, match="PM 홈을 찾지 못했습니다"):
        pm_paths._pm_home_worktree_wrong_repo(pm_paths.home_at(stray))


def test_detector_flags_single_git_slot(tmp_path):
    """공용 저장소가 `<X>/.git` 인 단일-git 슬롯도 같은 유도로 소유 PM 홈을 낸다."""
    b = _load_board()
    pm_home = tmp_path / "single-git-home"
    pm_home.mkdir()
    _git(["init", "-q", "-b", "main"], pm_home)
    (pm_home / "seed.txt").write_text("seed\n", encoding="utf-8")
    _git(["add", "-A"], pm_home)
    _git(["commit", "-qm", "seed"], pm_home)
    # board 는 커밋 뒤에 만든다 — 커밋에 실으면 슬롯 checkout 도 실 board 를 갖게 돼
    # "대상 저장소가 자기 board 소유" 조기 반환이 먼저 걸린다(구성 전제 붕괴).
    _make_real_board(pm_home / ".project_manager", split=True)
    slot = pm_home / "work" / "product_1"
    slot.parent.mkdir()
    _git(["worktree", "add", "-q", str(slot)], pm_home)
    _make_scaffold_board(slot / ".project_manager")
    _register_slot(pm_home, slot)
    assert pm_paths._pm_home_worktree_wrong_repo(pm_paths.home_at(slot)) == pm_home.resolve()


def test_detector_flags_real_worktree_default_runner(pm_home_worktree):
    # 실 git worktree + default(실) runner 로 end-to-end detector 실행.
    b = _load_board()
    pm_home, worktree = pm_home_worktree
    assert pm_paths._pm_home_worktree_wrong_repo(pm_paths.home_at(worktree)) == pm_home


# ── mutation dispatch 검사: 전 mutation subcommand fail-loud (실 git worktree) ──

# 모든 mutation subcommand 의 최소 유효 argv — worktree cwd main() 실행 시 dispatch 검사가
# 전수 fail-loud 하는지 확인(실측 사례 2·3 은 이 중 new·ticket_finish; 나머지는 클래스 확장).
_MUTATION_ARGVS = [
    ["new", "stray 유발"],
    ["promote", "T-0100"],
    ["claim", "T-0100"],
    ["complete", "T-0100"],
    ["discard", "T-0100", "merged", "--reason", "T-0101 로 병합"],
    ["reopen", "T-0100", "--reason", "오처리 복구"],
    ["block", "T-0100", "--reason", "r"],
    ["unclaim", "T-0100"],
    ["unblock", "T-0100"],
    ["section-add", "T-0100", "--role", "developer"],
    ["tier", "T-0100", "hard"],
    ["design", "T-0100", "required"],
    ["init"],
    ["migrate-identity"],
    ["promote-scope", "somedoc.md", "--to", "shared"],
    ["reid", "T-0100", "T-0101"],
    ["refresh"],
    ["verified-at-repin", "--repo", "self"],
    ["idea", "new", "아이디어"],
    ["idea", "promote", "0001"],
    ["idea", "kill", "0001"],
    ["prefix", "rename", "AAA", "BBB"],
    ["prefix", "strip", "AAA"],
    ["prefix", "merge", "AAA", "--into", "BBB"],
    ["prefix", "delete", "AAA"],
    ["cluster", "new", "sample", "--tickets", "T-0100"],
]


def _dispatch_namespace(board, subcommand: str, fn):
    """분류 키(`<group> <leaf>` 점표기)를 그대로 되돌려주는 Namespace 를 만든다.

    서브그룹 dest 이름은 엔진의 단일 표에서 가져온다 — 여기에 dest 를 손으로 나열하면 새 그룹이
    생겼을 때 그 leaf 가 이 검사에서 조용히 top-level 로 바뀐다(검증 공회전).
    """
    parts = subcommand.split()
    values = {"cmd": parts[0], "fn": fn}
    dest = board_command_rules._SUBCOMMAND_GROUP_DESTS.get(parts[0])
    if dest is not None and len(parts) > 1:
        values[dest] = parts[1]
    return argparse.Namespace(**values)


def test_mutation_argv_list_covers_all_mutations():
    """_MUTATION_ARGVS 가 _MUTATION_SUBCOMMANDS 전수를 커버 — 신규 mutation 이 분류되면 여기도
    argv 를 추가하도록 강제(fail-loud 재현 테스트 누락 방지)."""
    b = _load_board()
    covered = {board_dispatch._resolved_subcommand(board_cmd.build_parser().parse_args(a)) for a in _MUTATION_ARGVS}
    assert covered == set(board_command_rules._MUTATION_SUBCOMMANDS)


@pytest.mark.parametrize("argv", _MUTATION_ARGVS, ids=lambda a: " ".join(a[:2]))
def test_mutation_dispatch_fails_loud_from_worktree(pm_home_worktree, monkeypatch, capsys, argv):
    """모든 mutation subcommand 를 worktree cwd(실 linked worktree)에서 main() 실행 → dispatch
    검사가 fail-loud(rc 1)·명령 로직 미실행(stray 산출 0).

    board 모듈을 fixture 로 완전 격리(_isolate_board_module) — 검사가 회귀로 실행되지 않아도 실
    트리 대신 fixture 로만 쓰게 해 테스트가 실 worktree 를 오염시키지 못하게 한다."""
    b = _load_board()
    pm_home, worktree = pm_home_worktree
    _isolate_board_module(b, monkeypatch, worktree)   # 호출 시점 대상 저장소 = worktree (오실행 재현)
    rc = b.main(argv)
    assert rc == 1
    err = capsys.readouterr().err
    assert "worktree" in err
    assert str(pm_home) in err   # 안내에 실제 PM 홈 경로
    # 명령 로직 미실행 확증: (격리된) worktree 트리에 stray 티켓/idea 생성 0
    pm = worktree / ".project_manager"
    assert list((pm / "wiki" / "tickets" / "open").glob("T-*.md")) == []
    assert list((pm / "wiki" / "ideas" / "open").glob("*.md")) == []


def test_new_from_worktree_creates_no_stray_ticket(pm_home_worktree, monkeypatch, capsys):
    # 실측 사례 (3): worktree cwd `board.py new` → stray `wiki/tickets/T-0001` 미생성.
    b = _load_board()
    pm_home, worktree = pm_home_worktree
    _isolate_board_module(b, monkeypatch, worktree)
    rc = b.main(["new", "stray 유발"])
    assert rc == 1
    open_dir = worktree / ".project_manager" / "wiki" / "tickets" / "open"
    assert list(open_dir.glob("T-*.md")) == []   # stray 티켓 0
    # 파생 board.md·드래프트도 안 생김(검사가 명령 진입 전 차단)
    assert not (worktree / ".project_manager" / "wiki" / "board.md").exists()
    capsys.readouterr()


def test_ticket_finish_from_worktree_fails_loud_no_stray_log(pm_home_worktree,
                                                             monkeypatch, capsys):
    # 실측 사례 (2): worktree cwd `ticket_finish` → stray `wiki/log/current.md` 미생성.
    pm_home, worktree = pm_home_worktree
    log_file = worktree / ".project_manager" / "wiki" / "log" / "current.md"
    rc = ticket_finish_cli.main(pm_paths.home_at(worktree), ["T-0100"])
    assert rc == 1
    err = capsys.readouterr().err
    assert "worktree" in err
    assert str(pm_home) in err
    assert not log_file.exists()   # stray log 0 (기록의 어떤 단계도 착지 전 중단)


# ── 실측 사례 (1) lint 오경보: 근본 detect·읽기 경로 무검사 ───────────────

def test_lint_falsealarm_root_detected_but_read_paths_ungated(pm_home_worktree, monkeypatch, capsys):
    # 실측 사례 (1·PM 70): worktree cwd `board.py lint` 가 render-leak 등 오경보.
    # 근본(엉뚱한 저장소)은 이제 detector 가 잡는다. 단 §결정: 읽기 경로(lint 등)는 무검사 —
    # read 는 _MUTATION_SUBCOMMANDS 밖이라 dispatch 검사가 실행되지 않고 그대로 read-only 동작.
    b = _load_board()
    pm_home, worktree = pm_home_worktree
    # (a) 근본 엉뚱한 저장소가 detector 로 식별됨(오경보 명령의 근본은 이제 잡힌다)
    assert pm_paths._pm_home_worktree_wrong_repo(pm_paths.home_at(worktree)) == pm_home
    # (b) lint(오경보 명령)·기타 read 는 mutation 분류 밖 → dispatch 검사 미실행(§결정: read 무변경)
    for name in ("lint", "list", "show"):
        assert name in board_command_rules._READ_SUBCOMMANDS and name not in board_command_rules._MUTATION_SUBCOMMANDS
    # (c) 행위 확증: worktree 에서 read 명령(list)은 검사 통과·엉뚱한 저장소 중단 메시지 없음
    _isolate_board_module(b, monkeypatch, worktree)
    rc = b.main(["list"])
    out = capsys.readouterr()
    assert "worktree(코드 전용) 트리에서 실행" not in (out.err + out.out)
    assert rc == 0


# ── 메타 가드: mutation 분류 전수·dispatch 결정 (미래 누락 클래스 폐쇄) ─────────

def _all_registered_subcommands(parser) -> set[str]:
    """argparse 파서에서 등록된 모든 subcommand(idea/prefix 서브그룹은 `<group> <sub>` 점표기)를
    전수 열거한다 — 분류 상수 대조용."""
    names: set[str] = set()
    for action in parser._actions:
        if not isinstance(action, argparse._SubParsersAction):
            continue
        for name, subparser in action.choices.items():
            nested = [a for a in subparser._actions
                      if isinstance(a, argparse._SubParsersAction)]
            if nested:
                for na in nested:
                    for sub_name in na.choices:
                        names.add(f"{name} {sub_name}")
            else:
                names.add(name)
    return names


def test_every_subcommand_is_classified():
    """신규 mutation subcommand 추가 시 가드 누락 클래스를 잡는다 — 실 등록 subcommand 전수가
    (mutation ∪ read ∪ sidecar) 와 정확히 일치해야 한다(미분류/유령분류 즉시 fail)."""
    b = _load_board()
    registered = _all_registered_subcommands(board_cmd.build_parser())
    classified = (set(board_command_rules._MUTATION_SUBCOMMANDS)
                  | set(board_command_rules._READ_SUBCOMMANDS) | set(board_command_rules._SIDECAR_SUBCOMMANDS))
    assert registered == classified, (
        f"미분류(신규 mutation 가능성): {sorted(registered - classified)} · "
        f"유령 분류(제거된 명령): {sorted(classified - registered)}"
    )


def test_read_input_inventory_covers_every_read_leaf():
    """read leaf별 PM 입력 표가 분류 집합과 정확히 일치해 신규 형제 surface 누락을 막는다."""
    b = _load_board()
    assert set(board_command_rules._READ_PM_INPUTS_BY_SUBCOMMAND) == set(board_command_rules._READ_SUBCOMMANDS)
    assert all(board_command_rules._READ_PM_INPUTS_BY_SUBCOMMAND.values())


def test_classification_sets_disjoint():
    b = _load_board()
    m, r, s = (set(board_command_rules._MUTATION_SUBCOMMANDS),
               set(board_command_rules._READ_SUBCOMMANDS), set(board_command_rules._SIDECAR_SUBCOMMANDS))
    assert m.isdisjoint(r) and m.isdisjoint(s) and r.isdisjoint(s)


def test_dispatch_check_decision_matches_classification():
    """dispatch 검사의 실행 결정(_resolved_subcommand ∈ _MUTATION_SUBCOMMANDS)이 분류대로인지 —
    mutation 은 실행·read/sidecar 는 미실행. sidecar(regression/live-test)는 *실행 없이* 결정만 확인."""
    b = _load_board()

    def _fires(argv):
        return board_dispatch._resolved_subcommand(board_cmd.build_parser().parse_args(argv)) in board_command_rules._MUTATION_SUBCOMMANDS

    for argv in (["new", "t"], ["claim", "T-0100"], ["refresh"], ["init"],
                 ["migrate-identity"], ["promote-scope", "f.md", "--to", "shared"],
                 ["reid", "T-0100", "T-0101"], ["idea", "new", "t"],
                 ["prefix", "rename", "AAA", "BBB"]):
        assert _fires(argv), argv
    for argv in (["regression", "run"],):
        assert board_dispatch._resolved_subcommand(board_cmd.build_parser().parse_args(argv)) == "regression"
    for argv in (["list"], ["show", "T-0100"], ["lint"],
                 ["regression", "check"], ["live-test", "check"],
                 ["idea", "list"], ["prefix", "list"]):
        assert not _fires(argv), argv


@pytest.mark.parametrize(
    "subcommand",
    sorted(
        board_command_rules._MUTATION_SUBCOMMANDS
        | board_command_rules._READ_SUBCOMMANDS
        | board_command_rules._SIDECAR_SUBCOMMANDS
    ),
)
def test_read_board_resolution_opens_only_read_dispatch(
        monkeypatch, subcommand):
    """실 등록 leaf 전수에서 PM 홈 board 해소는 read 쪽에만 열리고 mutation/sidecar는 닫힌다."""
    b = _load_board()
    args = _dispatch_namespace(b, subcommand, lambda _home, _args: 0)
    monkeypatch.setattr(board_cmd, "build_parser", lambda **_kwargs: types.SimpleNamespace(parse_args=lambda _argv: args))
    monkeypatch.setattr(board_dispatch, "_guard_worktree_wrong_repo", lambda _home, _action: False)
    calls: list[Path] = []

    def resolve(home):
        calls.append(home.root)
        return pm_paths._ReadBoardResolution(pm_paths._board_root_at(home.root), None)

    monkeypatch.setattr(pm_paths, "_resolve_read_board", resolve)
    monkeypatch.setattr(board_dispatch, "_print_read_target_repo", lambda _home,  **_kwargs: None)
    assert b.main([]) == 0
    assert bool(calls) is (subcommand in board_command_rules._READ_SUBCOMMANDS)


# ── 오탐 0: PM 홈·솔로/standalone 무회귀 ──────────────────────────────────

def test_pm_home_cwd_no_false_positive(tmp_path, monkeypatch, capsys):
    # PM 홈(실 board 소유·worktree 아님) → detector None·guard 미실행.
    b = _load_board()
    pm_home = tmp_path / "pmhome"
    _make_real_board(pm_home / ".project_manager", split=True)
    assert pm_paths._pm_home_worktree_wrong_repo(pm_paths.home_at(pm_home)) is None
    monkeypatch.setattr(b, "REPO", pm_home)
    assert board_dispatch._guard_worktree_wrong_repo(pm_paths.home_at(b.REPO), "board.py new") is False
    assert capsys.readouterr().err == ""


def test_solo_standalone_first_ticket_no_false_positive(tmp_path, monkeypatch, capsys):
    # 솔로/standalone: 일반 git repo(worktree 아님)·빈 board scaffold(첫 티켓 전) → None.
    b = _load_board()
    solo = tmp_path / "solo"
    (solo / ".project_manager").mkdir(parents=True)
    _make_scaffold_board(solo / ".project_manager")
    _git(["init", "-q", "-b", "main"], solo)
    assert git._is_linked_worktree(solo) is False
    assert pm_paths._pm_home_worktree_wrong_repo(pm_paths.home_at(solo)) is None
    monkeypatch.setattr(b, "REPO", solo)
    assert board_dispatch._guard_worktree_wrong_repo(pm_paths.home_at(b.REPO), "board.py new") is False
    assert capsys.readouterr().err == ""


def test_solo_board_in_same_repo_show_is_unchanged(tmp_path, monkeypatch, capsys):
    """board와 작업 트리가 같은 solo 구성은 동일 repo board를 읽고 대체 문구를 내지 않는다."""
    b = _load_board()
    solo = tmp_path / "solo"
    (solo / ".project_manager").mkdir(parents=True)
    _make_real_board(solo / ".project_manager", split=True)
    _make_area_registry(solo / ".project_manager", split=True)
    _git(["init", "-q", "-b", "main"], solo)
    _isolate_board_module(b, monkeypatch, solo)

    assert b.main(["show", "T-0100"]) == 0
    captured = capsys.readouterr()
    assert captured.out.splitlines()[0] == f"대상 저장소: {solo} (PM 홈)"
    assert "-- T-0100 (done/) --" in captured.out
    assert "PM 홈 대체 입력" not in captured.out
    assert captured.err == ""


def _non_git_runner(cmd, **kwargs):
    """git 이 "저장소 아님"으로 답하는 러너 — 비-git 트리라는 사실을 명시 입력으로 준다."""
    return types.SimpleNamespace(returncode=128, stdout="", stderr="not a git repository")


def test_non_git_tree_no_false_positive(tmp_path):
    # 비-git 트리(standalone) → fail-soft None (오탐 0).
    b = _load_board()
    plain = tmp_path / "plain"
    (plain / ".project_manager").mkdir(parents=True)
    _make_scaffold_board(plain / ".project_manager")
    assert git._is_linked_worktree(plain, runner=_non_git_runner) is False
    assert pm_paths._pm_home_worktree_wrong_repo(pm_paths.home_at(plain)) is None


def test_pm_home_cwd_new_proceeds_past_guard(tmp_path, monkeypatch, capsys):
    # 오탐 0 회귀(dispatch): PM 홈에서 `board.py new` 는 검사를 통과해 실제로 티켓을 발행한다.
    b = _load_board()
    pm_home = tmp_path / "pmhome"
    _make_real_board(pm_home / ".project_manager", split=True)
    _isolate_board_module(b, monkeypatch, pm_home)
    (pm_home / ".project_manager" / ".local").mkdir(parents=True, exist_ok=True)
    # 템플릿 배치 (cmd_new 가 load_ticket(template_file()) 로 읽음)
    tmpl = pm_home / ".project_manager" / "board" / "tickets" / "_template.md"
    tmpl.write_text("---\nid: T-NNNN\ntitle: <제목>\ntouches: []\n---\n# T-NNNN — <제목>\n\n## 목표\n채움.\n",
                    encoding="utf-8")
    # 발행은 `--task` 와 그 task 폴더(코드 트리·기준 브랜치)가 필요하다(T-0962).
    ensure_product_slot(b, task="pm-home-task")
    rc = b.main(["new", "정상 발행", "--task", "pm-home-task"])   # 실 CLI 경로(dispatch 검사 포함)
    out = capsys.readouterr()
    assert rc == 0   # 검사 통과 → 정상 발행
    assert "worktree(코드 전용) 트리에서 실행" not in (out.err + out.out)
    open_dir = pm_home / ".project_manager" / "board" / "tickets" / "open"
    assert len(list(open_dir.glob("T-*.md"))) == 1


def test_read_fallback_does_not_weaken_following_mutation_check(
        pm_home_worktree, monkeypatch, capsys):
    """같은 모듈에서 read 대체 직후 mutation을 실행해도 override는 닫히고 stray 생성은 차단된다."""
    b = _load_board()
    _pm_home, worktree = pm_home_worktree
    _isolate_board_module(b, monkeypatch, worktree)

    assert b.main(["show", "T-0100"]) == 0
    assert pm_paths.home_at(b.REPO) == pm_paths.home_at(worktree)
    assert b.main(["new", "stray 유발"]) == 1
    captured = capsys.readouterr()
    assert "worktree(코드 전용) 트리에서 실행" in captured.err
    assert list(
        (worktree / ".project_manager" / "wiki" / "tickets" / "open").glob("T-*.md")
    ) == []


def test_read_anchor_is_first_line_even_when_stderr_present(tmp_path):
    """대상 저장소 줄은 **실제 파이프 구성**에서도 첫 줄이다 — stdout 버퍼링 회귀 가드 (T-0465·codex 검사).

    in-process `capsys` 테스트는 stdout 버퍼링을 거치지 않아 이 클래스를 구조적으로 못 본다:
    stdout 은 파이프/리다이렉션에서 블록 버퍼링되는데 stderr 는 unbuffered 라, `print(...)` 에
    `flush=True` 가 없으면 stderr 가 대상 저장소 줄보다 먼저 흘러나온다(실측: `show T-9999 2>&1 | head` 가
    not-found 를 선행 출력). 그래서 이 테스트만 **subprocess + stderr 병합**으로 순서를 고정한다.
    """
    # 존재할 수 없는 ID 를 쓴다 — 실재하는 ID 를 쓰면 stderr 가 안 나와 이 테스트가 조용히
    # 무의미해진다(codex 검사 지적). 아래에서 rc≠0 과 stderr 비어있지 않음을 함께 단언해,
    # 전제가 깨지면 통과가 아니라 loud 실패가 되게 한다.
    missing_id = "T-0000-DOES-NOT-EXIST"
    result = subprocess.run(
        [sys.executable, str(BOARD_PY), "show", missing_id],
        cwd=REPO, capture_output=True, text=True, encoding="utf-8", errors="replace",
        check=False, stdin=subprocess.DEVNULL,
    )
    assert result.returncode != 0, "전제 붕괴 — 없는 ID 조회가 성공했다(테스트 무의미)"
    assert result.stderr.strip(), "전제 붕괴 — stderr 가 비어 순서 검증이 무의미하다"
    # 실제 병합 순서를 보려면 stdout·stderr 가 **한 파이프**로 들어와야 한다. `shell=True` +
    # `2>&1` 대신 `stderr=STDOUT` 을 쓴다 — 셸 무의존이라 Windows 에서도 같고 인자 인용 문제도 없다.
    # `encoding` 명시 필수: 자식은 UTF-8 을 내보내는데 text=True 만 주면 로캘 코덱으로 디코딩해
    # CP949 콘솔에서 한글 대상 저장소 줄이 UnicodeDecodeError 를 낸다(엔진 subprocess 관례와 동일).
    merged = subprocess.run(
        [sys.executable, str(BOARD_PY), "show", missing_id],
        cwd=REPO, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        text=True, encoding="utf-8", errors="replace",
        check=False, stdin=subprocess.DEVNULL,
    ).stdout
    assert result.stdout.splitlines()[0].startswith("대상 저장소: ")
    assert merged.splitlines()[0].startswith("대상 저장소: "), (
        f"stderr 가 앵커보다 먼저 나왔다(버퍼링 회귀) — 첫 줄: {merged.splitlines()[0]!r}"
    )
