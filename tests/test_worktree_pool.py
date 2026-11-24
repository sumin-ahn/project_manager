"""worktree 풀 엔진 테스트 (T-0059 · ADR-0013).

repo별 worktree 풀의 슬롯 대여 라이프사이클을 검증한다:

  - alloc: task 명의(owner_task 필수) idle 슬롯 대여 · resume/branch 체크아웃 · 풀 소진 NeedsCreate.
  - release: 작업완료 반납 · 커밋 안 한 변경 거부(ReleaseRefused·stash 없음).
  - reclaim_stale: pid 죽은 leased 반납(dirty→stash) · pid 살아있으면 미반납.
  - force_release: 점유 무시 강제 idle 화 · 커밋 안 한 변경은 거부(stash 없음).
  - 대여 기록 동시쓰기 안전(공용 `file_lock` 모듈 배타락·경로 규약만 이 도구 소유) —
    부모 monkeypatch 비상속 자식 spawn.
  - sensitivity: stale 판정(pid)·풀소진 핵심 로직 무력화 시 fail 재현.
  - **실 git 통합**(hermetic·임시 git repo): create_slot 이 `git worktree add` 로 실제
    슬롯 생성·branch checkout·submodule init(임시 superproject+submodule)·반납.

**hermetic 필수**: worktree_pool 모듈 전역(`REPO`·`LEASES_FILE`·`LEASES_LOCK`·`WORK_DIR`)은
import 시점에 실 repo 절대경로로 굳는다 — tmp 프로젝트로 재지정해 실 `.project_manager` 를
절대 건드리지 않는다(test_board_concurrency.py 의 monkeypatch hermetic 패턴 동류). git DI
교체 지점(주입 가능 runner)으로 단위테스트는 mock git, 통합테스트만 실 임시 git repo 를 쓴다.
board.py 는 import 하지 않는다(touches 격리·병렬충돌 회피) — 배타락 자체는 board 와 *같은*
공용 모듈(`file_lock.py`)을 쓰지만 board 모듈 의존은 없다(공용 모듈은 형제를 로드하지 않는 leaf).
"""
from __future__ import annotations
from pm_engine.app import repo_protection
from pm_engine.domain import areas_rules
from pm_engine.infra import branch_store, fs, git, protected_hooks, pm_paths, areas_store

import ast
import contextlib
import importlib.util
import io
import json
import multiprocessing as mp
import os
import queue
import re
import shutil
import shlex
import subprocess
import sys
import threading
from pathlib import Path

import pytest

from _engine_tree import engine_python_files
from _git import commit_env, git_hook_path
from _textio import write_crlf, write_lf
from _win_skip import posix_mode_supported
from pm_engine.domain import areas_rules, identity_args, verify_rules
from pm_engine.infra import areas_store, lease_store, raw_output

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"
SYNC_TIMEOUT = 60

# live-test fixture 의 `n` — regression.LIVE_TEST_RELEASE_PIN(릴리즈 묶음 케이스 수)의 미러. 이 파일은
# 격리 원칙상 board.py 를 import 하지 않으므로(모듈 docstring) 값을 여기 둔다. 판정상 무관하다 —
# `_live_test_check` 는 status==pass ∧ head==rev 만 보고 n 은 안 보기 때문(check 채널·green 판정 무관).
# 값 자체는 regression.LIVE_TEST_RELEASE_PIN(=17·T-0278/T-0309/T-0349/T-0400/T-0397/T-0407) 과 schema 충실성 위해 맞춰 둔다(무관하나 혼란 방지).
_LIVE_TEST_RELEASE_PIN = 22


# ── 모듈 로드 + tmp 다시 연결 (부모·자식 공용) ─────────────────────────────────


def _load_wp_bound(proj: Path):
    """worktree_pool.py 를 새로 로드하고 경로 전역을 `proj` tmp 루트로 재바인딩한다.

    부모(monkeypatch)와 자식(프로세스 경계로 monkeypatch 미상속) 양쪽이 같은 연결을 쓰도록
    함수로 추출. import 시점에 굳은 실 REPO 경로를 tmp 로 전부 덮어쓴다 — 대여 기록·락·work/
    풀 루트 포함(동시성에 관여하는 전역 전부).
    """
    spec = importlib.util.spec_from_file_location("wp_test", TOOLS / "worktree_pool.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    local = proj / ".project_manager" / ".local"
    overrides = {
        "REPO": proj,
        "LEASES_FILE": local / "worktree-leases.json",
        "LEASES_LOCK": local / "worktree-leases.lock",
        "TASKS_DIR": local / "tasks",   # task 서술 공간 tmp 다시 연결(T-0353·⑮) — 다시 연결하지 않으면 실
                                        # repo `.local/tasks/` 로 누출(bind_task/end_task hermetic).
        "WORK_DIR": proj / "work",
        "REPOS_DIR": proj / ".repos",   # worktree 공유 .git 원(bare) tmp 다시 연결·ADR-0011 §31
        "REPO_HOOKS_DIR": local / "repo-hooks",  # 보호 pre-push 훅 디렉토리 tmp 다시 연결(T-0076)
    }
    for name, val in overrides.items():
        setattr(mod, name, val)
    return mod


def _install_for_test(wp, repo, protected, *, check_mode="release", git_runner=None):
    """직접 설치 시험에서 선택한 release 계약."""
    return protected_hooks.install_protected_hook(
        pm_paths.home_at(wp.REPO), repo, protected,
        check_mode=check_mode, git_runner=git_runner)


@pytest.fixture
def proj(tmp_path):
    """tmp 프로젝트 루트 — .project_manager/.local + work/ + .repos/ 빈 양식."""
    p = tmp_path / "proj"
    (p / ".project_manager" / ".local").mkdir(parents=True, exist_ok=True)
    wiki = p / ".project_manager" / "wiki"
    wiki.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(
        REPO / ".project_manager" / "wiki" / "pm_state.template.md",
        wiki / "pm_state.template.md",
    )
    (p / "work").mkdir(parents=True, exist_ok=True)
    (p / ".repos").mkdir(parents=True, exist_ok=True)
    return p


def _mk_bare_placeholder(wp, repo: str) -> Path:
    """`.repos/<repo>.git` 자리(디렉토리)를 만든다 — bare 부재 가드 통과용(mock git 경로).

    bare 가드(`create_slot`)는 *경로 존재*(exists) + *실 bare 검증*(rev-parse·T-0294) 둘 다 본다.
    이 헬퍼는 경로 존재만 채우고, 실 bare 여부는 mock git_runner(FakeGit·is_bare=True 기본)가
    `rev-parse --is-bare-repository`→"true" 로 모델링해 통과시킨다. 실 git 통합테스트는
    `git clone --bare` 로 진짜 bare 를 만든다(이 헬퍼 미사용).
    """
    bare = pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), repo)
    bare.mkdir(parents=True, exist_ok=True)
    return bare


@pytest.fixture
def wp(proj):
    """tmp-바인딩 worktree_pool 모듈."""
    return _load_wp_bound(proj)


def _patch_atomic_replace(monkeypatch, fake):
    """엔진이 원자 교체에 **실제로 부르는** 교체 지점(`file_lock.atomic_replace`)을 대역으로 바꾼다.

    `os.replace` 는 그 교체 지점의 POSIX 분기 구현 세부다 — Windows 분기는 Win32 rename 이라
    `os.replace` 에 건 주입을 지나지 않는다. 관측 지점이 엔진의 호출 지점과 같아야 두 OS 에서
    같은 성질이 고정된다. 보호 훅이 직접 호출하는 infra/fs 모듈에 주입한다. 반환값은 교체 지점 모듈 — 실패 주입이 Windows 분기와 같은 예외 클래스
    (`AtomicReplaceError`·`OSError` 서브클래스)를 쓸 수 있다.
    """
    override = fs
    monkeypatch.setattr(override, "atomic_replace", fake)
    return override


# ── mock git runner (단위테스트용 DI 교체 지점) ───────────────────────────────────


# FakeGit 의 `rev-parse HEAD` 기본 sha — 슬롯 git 상태 기록(T-0350·`_slot_head`)이 읽는 커밋 tip
# 모델값(40-hex). 실제 값은 판정에 무관(git 상태 기록 필드 존재/왕복만 검증)하나 그럴싸한 sha 로 둔다.
_DEFAULT_HEAD_SHA = "a1b2c3d4" * 5


def _answer_config(config: dict, args: list) -> tuple[int, str]:
    """git config 저장소 흉내 — `--get` 없으면 rc1·`--get-regexp <정규식>` 은 정규식에 맞는 키·없으면
    rc1·`--unset` 은 지우고 없으면 rc5·`<k> <v>` 는 저장."""
    if args[:1] == ["--unset"]:
        return (0, "") if config.pop(args[1], None) is not None else (5, "")
    if args[:1] == ["--get"]:
        value = config.get(args[1])
        return (1, "") if value is None else (0, value + "\n")
    if args[:1] == ["--get-regexp"]:
        lines = [f"{key} {value}" for key, value in config.items() if re.search(args[1], key)]
        return (0, "\n".join(lines) + "\n") if lines else (1, "")
    if len(args) == 2:
        config[args[0]] = args[1]
    return (0, "")


class FakeGit:
    """주입형 git runner — 호출을 기록하고 미리 정한 (rc, out)을 돌려준다.

    `clean` 이면 status --porcelain 이 빈 문자열(=clean), `dirty` 면 변경 1줄을 돌려준다.
    실 git 을 안 쓰고 dirty/stash/checkout/worktree-add/submodule 경로를 결정적으로 검증.

    **live branch 모델(ADR-0013 amend T-0072·T-0377)**: `head` 가 슬롯 worktree 의 현재 HEAD(브랜치)
    를 모델링한다 — `symbolic-ref HEAD` 가 `refs/heads/<head>`(full ref)를 돌려주고, `checkout
    <b>`/`-B <b>` 는 실 git 처럼 head 를 갱신한다(`current_branch(slot)` live 조회·alloc 매칭이 이걸
    본다). `head=None` 이면 detached(실 git 처럼 `symbolic-ref` 가 rc≠0 → current_branch None).

    **git 상태 기록 모델(T-0350·ADR-0060)**: `head_sha` = `rev-parse HEAD`(슬롯 tip·git 상태 기록 head 필드),
    `submodule_status_out` = `submodule status` 원문(빈=submodule 없음·git 상태 기록 pin 파싱), `ancestor_ok`
    = `merge-base --is-ancestor` rc(True=조상 rc0 → descendant·False=비조상 rc1 → diverged).

    **부모 기록 모델**: `config` 는 git config 저장소(dict)를 흉내 낸다 — `config <k> <v>` 는 저장,
    `config --get <k>` 는 없으면 rc1, `config --get-regexp <정규식>` 은 정규식에 맞는 키를 돌려주고
    없으면 rc1. `rev-parse --verify <ref>^{commit}` 은 `head_sha`, `rev-list --left-right --count` 는 `0\t0`.
    """

    def __init__(self, *, dirty: bool = False, head: "str | None" = None,
                 fetch_rc: int = 0, origin_has_base: bool = True,
                 is_bare: bool = True, head_resolves: bool = True,
                 head_sha: str = _DEFAULT_HEAD_SHA, submodule_status_out: str = "",
                 ancestor_ok: bool = True, config: "dict | None" = None):
        self.config: dict = dict(config or {})
        self.dirty = dirty
        self.head = head        # 슬롯 worktree 의 현재 브랜치(=HEAD)·checkout 으로 갱신.
        self.head_sha = head_sha                        # `rev-parse HEAD` — 슬롯 tip(T-0350 git 상태 기록 head).
        self.submodule_status_out = submodule_status_out  # `submodule status` 원문(T-0350 git 상태 기록 pin).
        self.ancestor_ok = ancestor_ok                  # `merge-base --is-ancestor` rc(㉒ head 판정).
        # base 파생 origin-freshness 모델(T-0274): `fetch origin` rc + `refs/remotes/origin/<base>`
        # 해소 여부(show-ref rc). origin_has_base=True = fetch 로 갱신된 최신 remote-tracking ref
        # 존재(→ origin/<base> 파생), False = 미해소(→ 로컬 <base> 대체).
        self.fetch_rc = fetch_rc
        self.origin_has_base = origin_has_base
        # bare 유효성 모델(T-0294·2조건 AND): (1) `rev-parse --is-bare-repository`=is_bare, (2)
        # `rev-parse --verify HEAD` rc=head_resolves. **유효 bare = is_bare=True AND head_resolves=
        # True** 둘 다. is_bare=True·head_resolves=False = core.bare=true 지만 HEAD 미해소(빈/부분
        # bare·objects 없는 죽은 clone) → 가드가 broken 으로 잡는다(codex must-fix 재현).
        self.is_bare = is_bare
        self.head_resolves = head_resolves
        self.calls: list[list] = []

    def __call__(self, argv: list) -> tuple[int, str]:
        self.calls.append(list(argv))
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            # 실 bare 형식 판정(T-0294) — `-C <bare>` 프리픽스 유무 무관 argv 스캔. 유효=rc0/"true".
            return (0, "true\n") if self.is_bare else (0, "false\n")
        if "rev-parse" in argv and "--verify" in argv and argv[-1] == "HEAD":
            # HEAD 해소 판정(T-0294) — 유효 bare 는 rc0, 빈/부분 bare 는 rc128(HEAD 미해소).
            return (0, "0123abc\n") if self.head_resolves else (128, "fatal: Needed a single revision\n")
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, self.head_sha + "\n")       # 분기 커밋 해소(부모 기록 pm-fork).
        if argv[:1] == ["config"]:
            return _answer_config(self.config, argv[1:])
        if argv[:3] == ["rev-list", "--left-right", "--count"]:
            return (0, "0\t0\n")
        if argv[:2] == ["stash", "list"]:
            return (0, "")
        if argv == ["rev-parse", "HEAD"]:
            return (0, self.head_sha + "\n")       # 슬롯 tip(T-0350 git 상태 기록 head·_slot_head).
        if argv == ["submodule", "status"]:
            return (0, self.submodule_status_out)  # git 상태 기록 pin 파싱(빈="submodule 없음"·T-0350).
        if argv[:2] == ["merge-base", "--is-ancestor"]:
            return (0, "") if self.ancestor_ok else (1, "")  # ㉒ head 후손 판정(rc0=조상).
        if argv[:2] == ["status", "--porcelain"]:
            return (0, " M file.py\n") if self.dirty else (0, "")
        if argv == ["symbolic-ref", "HEAD"]:
            # T-0377: full ref(`--short` 없이) 반환 — current_branch 가 refs/heads/ 접두를 벗긴다
            # (동명 태그 모호성 접두 회피). detached(head=None) → 실 git 처럼 rc≠0(symbolic ref 아님).
            return (1, "fatal: ref HEAD is not a symbolic ref\n") if self.head is None \
                else (0, "refs/heads/" + self.head + "\n")
        if argv[:1] == ["checkout"]:
            # `checkout <b>` 또는 `checkout -b <b> <start>` — 실 git 처럼 head 를 갱신(브랜치 전환).
            self.head = argv[argv.index("-b") + 1] if "-b" in argv else argv[-1]
            return (0, "")
        if argv[:2] == ["fetch", "origin"]:
            return (self.fetch_rc, "" if self.fetch_rc == 0 else "fatal: could not fetch\n")
        if argv[:3] == ["show-ref", "--verify", "--quiet"]:
            # refs/remotes/origin/<base> 해소 판정 — resolvable=rc0, 미해소=rc1(→ 로컬 대체).
            return (0, "") if self.origin_has_base else (1, "")
        return (0, "")

    def did(self, *prefix) -> bool:
        return any(c[: len(prefix)] == list(prefix) for c in self.calls)


def _seed(wp, *leases):
    """대여 기록에 엔트리를 직접 심는다(테스트 전제 구성)."""
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        pool_store._write_records(pm_paths.home_at(wp.REPO), list(leases))


def _seed_tasks(wp, *names):
    """기록의 `tasks` 컬렉션에 명명 task 레코드를 심는다 — reclaim/재부착 조인 제외 전제 구성.

    `_write_records`(형제 `leases`)와 별개 컬렉션(`_write_tasks`·같은 파일·같은 락). `_seed` 로
    leases 를 먼저 심은 뒤 이걸 호출하면 둘 다 보존된다(top-level round-trip). pid 는 판정 무관
    (reclaim 조인은 `session ∈ tasks 이름집합` 만 본다)라 임의(1)."""
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        pool_store._write_tasks(pm_paths.home_at(wp.REPO), [worktree_records.Task(name=n, started="t") for n in names])


def _lease(wp, *, slot, repo, session="s1", pid=None, state="leased"):
    # branch 는 더는 Lease 권위 필드가 아니다(ADR-0013 amend T-0072 — git=진실·기록 저장
    # 폐지). 슬롯의 live 브랜치는 FakeGit(head=...) 으로 모델링한다(current_branch 조회).
    return worktree_records.Lease(slot=slot, repo=repo, session=session,
                    started="t", state=state)


# ════════════════════════════════════════════════════════════════════════
# alloc
# ════════════════════════════════════════════════════════════════════════


def test_alloc_idle_slot_leases_it(wp):
    """idle 슬롯이 있으면 그걸 leased 로 전이해 대여한다."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="", state="idle"))
    git = FakeGit()
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="me", git_runner=git)
    assert lease.slot == "work/A_1"
    assert lease.state == "leased"
    assert lease.session == "me"
    assert worktree_records.lease_is_open(lease) is True      # 열림 기록
    # 기록에 반영됐는지.
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].state == "leased"


def test_t0962_alloc_requires_owner_task(wp):
    """[[T-0962]] 범위 편입 1 — owner_task 없는 대여는 거부되고 기록은 그대로다(세션 명의 대여 없음).

    빈 task 이름은 첫 기록 쓰기 전에 ValueError, 인자 자체가 없으면 호출이 성립하지 않는다(TypeError),
    옛 `session=` 명의 인자도 받지 않는다. idle 슬롯은 대여되지 않고 무소유 idle 로 남는다.
    """
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="", state="idle"))
    git = FakeGit()
    with pytest.raises(ValueError, match="owner_task"):
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="", git_runner=git)
    with pytest.raises(TypeError):
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", git_runner=git)
    with pytest.raises(TypeError):
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", session="me", git_runner=git)
    [lease] = pool_store.list_leases(pm_paths.home_at(wp.REPO))
    assert (lease.slot, lease.state, lease.session) == ("work/A_1", "idle", "")


def test_alloc_pool_exhausted_raises_needscreate(wp):
    """idle 슬롯이 없으면 NeedsCreate(호출부 bootstrap 사용자 승인)."""
    # 같은 세션 아닌 leased 슬롯만 있고 idle 없음 → 풀 소진.
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="other",
                     state="leased"))
    git = FakeGit()
    with pytest.raises(worktree_records.NeedsCreate) as ei:
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="me", git_runner=git)
    assert ei.value.repo == "A"


def test_alloc_empty_pool_raises_needscreate(wp):
    """기록이 비어있으면(슬롯 0) 풀 소진 → NeedsCreate."""
    git = FakeGit()
    with pytest.raises(worktree_records.NeedsCreate):
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "B", owner_task="me", git_runner=git)


# ── alloc checkout 실패 negative (codex must-fix 2·ADR-0013) ──────────────────
#
# checkout 실패(rc≠0)를 fail-soft 로 무시하면 기록의 branch/state/session 을 성공처럼
# 갱신해 기록↔실제 worktree branch 가 어긋난다. rc 확인 → 실패면 CheckoutFailed raise·
# 기존 대여 상태 보존(부분 갱신 차단)이 fix. 아래 세 케이스가 alloc 의 세 checkout 경로.


class _CheckoutFailGit:
    """checkout(및 -B 재시도) 만 rc≠0 으로 실패하는 주입 runner — 그 외는 성공.

    `git checkout <b>` 와 대체 `git checkout -B <b>` 둘 다 실패시켜 checkout 자체가
    실패한 상황을 모델링한다(브랜치 충돌·잠긴 worktree 등). `head` = 슬롯의 현재 live
    HEAD(symbolic-ref 가 돌려줌·alloc 의 live 매칭이 본다·ADR-0013 amend T-0072) — checkout 은
    실패하므로 head 를 *바꾸지 못한다*(부분 전이 negative 검증의 핵심).
    """

    def __init__(self, *, head: "str | None" = None):
        self.head = head
        self.calls: list[list] = []

    def __call__(self, argv: list) -> tuple[int, str]:
        self.calls.append(list(argv))
        if argv[:1] == ["checkout"]:
            return (1, "fatal: checkout failed")  # head 미갱신(실패).
        if argv[:2] == ["status", "--porcelain"]:
            return (0, "")
        if argv == ["symbolic-ref", "HEAD"]:
            # T-0377: full ref 반환 — current_branch 가 refs/heads/ 접두를 벗긴다.
            return (1, "fatal: ref HEAD is not a symbolic ref\n") if self.head is None \
                else (0, "refs/heads/" + self.head + "\n")
        return (0, "")


def test_alloc_idle_lease_checkout_failure_preserves_idle(wp):
    """case3(idle 대여·branch 변경) checkout 실패 → CheckoutFailed·idle 상태 보존(leased 전이 안 됨)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A",
                     session="", state="idle"))
    git = _CheckoutFailGit(head="a1-old")  # 슬롯 live HEAD = a1-old
    with pytest.raises(worktree_records.CheckoutFailed):
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", branch="a2-new", owner_task="me", git_runner=git)
    # idle 그대로 — 부분 leased 전이 차단.
    after = pool_store.list_leases(pm_paths.home_at(wp.REPO))[0]
    assert after.state == "idle"
    assert after.session == ""


def test_alloc_checkout_success_updates_record_sensitivity(wp):
    """sensitivity 대조 — checkout 성공(FakeGit rc0)이면 state/live HEAD 정상 갱신.

    위 실패 negative 와 대조: rc 확인 가드를 제거하면 실패 case 도 이렇게 갱신돼버려
    (부분 전이) negative 들이 fail 한다. checkout 이 슬롯 live HEAD 를 a2-new 로 전환(git=진실).
    """
    _seed(wp, _lease(wp, slot="work/A_1", repo="A",
                     session="", state="idle"))
    git = FakeGit(head="a1-old")  # 슬롯 live HEAD = a1-old·checkout rc0
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", branch="a2-new", owner_task="me", git_runner=git)
    assert lease.state == "leased"
    assert lease.session == "me"
    # checkout 이 슬롯 live HEAD 를 a2-new 로 전환(기록 저장 아님·ADR-0013 amend T-0072).
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) == "a2-new"


class _AllocElsewhereGit:
    """alloc 경로 — 대상 브랜치가 로컬에 존재하면서 타 worktree 가 점유(plain 실패)한 모델.

    plain checkout 은 점유로 rc≠0, 프리미티브 대체 동작(`-b`·create-or-fail)은 로컬 존재로 rc≠0 —
    어느 쪽도 성공하지 않아 `CheckoutFailed` 로 끝난다. 구 `-B`(create-or-reset) 대체 동작이었다면
    이 조합(plain 실패 + 로컬 존재)에서 checkout 이 **성공**해 그 브랜치 ref 를 이 슬롯 HEAD 로
    리셋했다 — `alloc` 의 세 checkout 분기(공유 프리미티브)에 남아 있던 같은 클래스 구멍의 회귀
    가드다.
    """

    def __init__(self, *, head: "str | None", locked_branch: str):
        self.head = head
        self.locked_branch = locked_branch
        self.calls: list[list] = []

    def __call__(self, argv: list) -> tuple[int, str]:
        self.calls.append(list(argv))
        if argv[:2] == ["checkout", "--no-recurse-submodules"]:
            name = argv[-1]
            if name != self.locked_branch:
                self.head = name
                return (0, "")
            if argv[2] == "-b":
                return (128, f"fatal: a branch named '{name}' already exists\n")
            return (128, f"fatal: '{name}' is already used by worktree at '/other/wt'\n")
        if argv[:2] == ["status", "--porcelain"]:
            return (0, "")
        if argv == ["symbolic-ref", "HEAD"]:
            return (1, "fatal: ref HEAD is not a symbolic ref\n") if self.head is None \
                else (0, "refs/heads/" + self.head + "\n")
        return (0, "")

    def did(self, *prefix) -> bool:
        return any(c[: len(prefix)] == list(prefix) for c in self.calls)


def test_alloc_idle_branch_checked_out_elsewhere_raises_checkoutfailed(wp):
    """(항목7) alloc case3(idle) — 타 worktree 점유 브랜치를 --branch 로 주면 CheckoutFailed·
    대여 상태/브랜치 ref 불변(불변식1 을 alloc 경로에서 실증)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="", state="idle"))
    git = _AllocElsewhereGit(head="a1-old", locked_branch="task/main")
    with pytest.raises(worktree_records.CheckoutFailed):
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", branch="task/main", owner_task="me", git_runner=git)
    after = pool_store.list_leases(pm_paths.home_at(wp.REPO))[0]
    assert after.state == "idle"
    assert after.session == ""
    assert not git.did("checkout", "--no-recurse-submodules", "-B", "task/main")


# ════════════════════════════════════════════════════════════════════════
# task-명의 alloc = 항상 신규 대여 (ADR-0068 I3·④·T-0398)
# owner_task 로 부르면 idempotent 1경로를 건너뛰어 같은 repo 복수 보유를 지원하고, task 소유
# 슬롯(session ∈ tasks 기록)은 reclaim_stale/재부착에서 조인 제외해 즉사 CLI pid 로도 보호한다
# (bound 마커가 아니라 tasks 기록 조인 — 구버전 bound-부재 lease 도 마이그레이션 0 으로 보호·R3).
# ════════════════════════════════════════════════════════════════════════


def test_task_alloc_always_new_lease_two_slots(wp):
    """같은 task 가 같은 repo 를 2연속 alloc(owner_task) → 서로 다른 2슬롯 대여(멱등 폐기·I3).

    idle 슬롯 2개를 심고 owner_task='job' 으로 두 번 alloc — 옛 idempotent 는 첫 슬롯을
    다시 반환(silent aliasing)했으나 I3 는 최소 번호부터 신규 슬롯을 대여한다(복수 보유).
    """
    _seed(wp,
          _lease(wp, slot="work/A_1", repo="A", session="", state="idle"),
          _lease(wp, slot="work/A_2", repo="A", session="", state="idle"))
    git = FakeGit()
    first = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="job", git_runner=git)
    second = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="job", git_runner=git)
    assert {first.slot, second.slot} == {"work/A_1", "work/A_2"}   # 2개 서로 다른 슬롯
    assert first.slot != second.slot                              # silent aliasing 아님
    # 둘 다 task 명의 leased(session=task·⑥) — slots_for_task 가 둘 다 본다.
    held = {l.slot for l in pool_store.slots_for_task(pm_paths.home_at(wp.REPO), "job")}
    assert held == {"work/A_1", "work/A_2"}


def test_task_alloc_lease_not_bound_protected_by_tasks_join(wp):
    """task-명의 alloc lease 는 bound 가 아니다 — reclaim/재부착 보호는 tasks 기록 조인이 담당(R3).

    bound 는 사람-bind 표시 그대로. task 소유 슬롯의 반납 제외 근거 = `session ∈ tasks 기록`.
    """
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="", state="idle"))
    _seed_tasks(wp, "job")
    git = FakeGit()
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="job", git_runner=git)
    assert lease.session == "job"
    assert lease.bound is False                # bound 값 오염 안 함(사람-bind 전용)
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].bound is False


def test_task_alloc_ignores_branch_reattach_path(wp):
    """owner_task + branch 가 함께 와도 재부착(2경로) 안 탄다 — 항상 신규 idle 대여(I3·codex must-fix ②).

    타 세션(other)이 그 브랜치를 체크아웃 중인 leased 슬롯이 있어도 그 session/pid 를 덮지 않고
    (탈취 차단) idle 슬롯을 신규 대여한다.
    """
    _seed(wp,
          _lease(wp, slot="work/A_1", repo="A", session="other", state="leased"),
          _lease(wp, slot="work/A_2", repo="A", session="", state="idle"))
    git = FakeGit(head="a5")   # 모든 슬롯 live HEAD = a5(2경로 재부착 후보 조건 성립)
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="job", branch="a5", git_runner=git)
    assert lease.slot == "work/A_2"          # idle 신규 대여(slot 1 재부착 안 함)
    assert lease.bound is False              # task-명의도 bound 값 오염 안 함(tasks 조인이 보호)
    s1 = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1")
    assert s1.session == "other" and s1.state == "leased"   # 타 lease 탈취 안 됨


def test_task_alloc_branch_no_idle_raises_needscreate(wp):
    """owner_task + branch 인데 idle 없음 → 재부착으로 도피하지 않고 NeedsCreate(I3·codex must-fix ②).

    구 버그: 2경로가 타 세션의 브랜치-매칭 leased 슬롯을 job 명의로 재부착(탈취)하며 신규처럼 반환.
    수정 후엔 idle 이 없으면 풀 소진으로 정직하게 NeedsCreate(호출부 사용자 승인).
    """
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="other", state="leased"))
    git = FakeGit(head="a5")   # slot 1 live HEAD = a5(브랜치-매칭 재부착 후보)
    with pytest.raises(worktree_records.NeedsCreate):
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="job", branch="a5", git_runner=git)
    # slot 1(other)은 그대로 — 탈취 안 됨.
    s1 = pool_store.list_leases(pm_paths.home_at(wp.REPO))[0]
    assert s1.session == "other" and s1.state == "leased"


# ════════════════════════════════════════════════════════════════════════
# selective submodule 재동기 (ADR-0051 파일럿 T-α · T-0275)
# 브랜치 전환(_checkout) 성공 후 detached(consume) submodule 만 superproject pin 으로
# 재동기 · on-branch(dev) 는 skip(작업 보호·크럭스 A) · dirty 는 skip+경고 · submodule
# 없는 repo 는 no-op. 역할은 submodule 의 live git HEAD 로 판별한다(별도 기록 없음·ADR-0051 §Decision 1).
# ════════════════════════════════════════════════════════════════════════


class _SubmoduleGit:
    """submodule 시나리오 주입 runner — superproject(슬롯) 바인딩 `git -C <slot>` 모델.

    `subs` = {path: (role, dirty)} — role="branch"(on-branch=dev·`symbolic-ref -q HEAD` rc0)
    또는 "detached"(consume·rc≠0), dirty=bool(sub 의 `status --porcelain` 변경 유무). `submodule
    status` 는 각 sub 를 ` <sha> <path>` 로 나열한다(플래그 무관·경로만 파싱). submodule
    컨텍스트 명령은 엔진의 다중 `-C` 방식대로 `["-C", <sub>, ...]` 로 온다(superproject cwd 기준
    sub 재진입). `status_rc≠0` 이면 `submodule status` 조회 실패(fail-soft no-op 검증용).
    """

    def __init__(self, subs=None, *, head="feat", status_rc=0, existing_branches=(),
                 checkout_b_hard_fail=False):
        self.subs = dict(subs or {})
        self.head = head
        self.status_rc = status_rc
        # `dev` 의 `checkout -b <branch>` 대체(이미 존재하는 브랜치) 검증용 — 이 집합에 든
        # 브랜치명은 실 git 처럼 `-b` rc≠0(already exists) + `show-ref refs/heads/<b>` rc0(존재)
        # → dev 가 plain `checkout <b>` 로 전환 대체. 목록 밖은 show-ref rc≠0(미존재).
        self.existing_branches = set(existing_branches)
        # `-b` 가 *기존 브랜치와 무관*하게 실패(충돌/lock 등)하는 경우 모델 — 미존재 브랜치의
        # `-b` 실패는 show-ref rc≠0 라 dev 가 대체하지 않고 원 rc≠0 를 전파해야(대체 정밀화 검증).
        self.checkout_b_hard_fail = checkout_b_hard_fail
        self.calls: list[list] = []

    def __call__(self, argv: list) -> tuple[int, str]:
        self.calls.append(list(argv))
        if argv == ["submodule", "status"]:
            if self.status_rc != 0:
                return (self.status_rc, "fatal: not a git repository\n")
            lines = "".join(
                f" 1111111111111111111111111111111111111111 {p}\n" for p in self.subs
            )
            return (0, lines)
        if argv[:2] == ["submodule", "update"]:
            return (0, "")
        if argv[:1] == ["checkout"]:
            self.head = argv[-1]          # 실 git 처럼 head 갱신(브랜치 전환).
            return (0, "")
        if argv == ["symbolic-ref", "HEAD"]:
            # T-0377: full ref 반환 — current_branch 가 refs/heads/ 접두를 벗긴다.
            return (0, "refs/heads/" + self.head + "\n") if self.head else (1, "")
        if argv[:1] == ["-C"] and len(argv) >= 3:
            sub, rest = argv[1], argv[2:]
            role, dirty = self.subs.get(sub, ("detached", False))
            if rest[:3] == ["symbolic-ref", "-q", "HEAD"]:
                # on-branch(dev) → rc0 · detached(consume) → rc≠0 (실 `symbolic-ref -q` 와 같은 방식).
                return (0, "refs/heads/x\n") if role == "branch" else (1, "")
            if rest[:2] == ["status", "--porcelain"]:
                return (0, " M f\n") if dirty else (0, "")
            if rest[:3] == ["show-ref", "--verify", "--quiet"]:
                # dev 대체 정밀화 — `refs/heads/<b>` 존재 판정(존재=rc0·미존재=rc≠0).
                ref = rest[3] if len(rest) > 3 else ""
                br = ref[len("refs/heads/"):] if ref.startswith("refs/heads/") else ref
                return (0, "") if br in self.existing_branches else (1, "")
            if rest[:1] == ["checkout"]:
                # `dev` — submodule 을 on-branch(dev)로. `-b <b>` 실패 모델: b 가 이미 존재하면
                # rc≠0(already exists·→ dev 가 show-ref 확인 후 plain checkout 대체), 또는
                # checkout_b_hard_fail 이면 무관하게 rc≠0(충돌/lock·→ 대체 안 함). 성공 시 role 을
                # "branch"로 뒤집어 이후 selective resync 가 dev 로 판별·skip 하게 한다(실 git 모델).
                if rest[:2] == ["checkout", "-b"] and len(rest) > 2:
                    if rest[2] in self.existing_branches:
                        return (128, f"fatal: a branch named '{rest[2]}' already exists\n")
                    if self.checkout_b_hard_fail:
                        return (1, "fatal: unable to create branch (index lock)\n")
                self.subs[sub] = ("branch", dirty)
                return (0, "")
        return (0, "")

    def did(self, *prefix) -> bool:
        return any(c[: len(prefix)] == list(prefix) for c in self.calls)

    def resynced(self) -> list:
        """selective 재동기(`submodule update ... -- <sub>`) 된 sub 경로 목록."""
        return [c[-1] for c in self.calls
                if c[:2] == ["submodule", "update"] and "--" in c]


def test_resync_detached_submodule_resyncs_to_pin(wp):
    """detached(consume) + clean submodule → superproject pin 으로 재동기(update 호출)."""
    git = _SubmoduleGit({"vendor/sub": ("detached", False)})
    submodule_git._resync_submodules_selective(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1"), git_runner=git)
    assert git.resynced() == ["vendor/sub"]
    assert git.did("submodule", "update", "--init", "--recursive", "--force", "--", "vendor/sub")


def test_resync_on_branch_submodule_skipped(wp):
    """on-branch(dev) submodule → skip(재동기 안 함) — dev 작업 보호(크럭스 A).

    비공허: skip 로직을 없애면 dev submodule 이 detached pin 으로 낚아채여 이 단언이 red.
    """
    git = _SubmoduleGit({"vendor/sub": ("branch", False)})
    submodule_git._resync_submodules_selective(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1"), git_runner=git)
    assert git.resynced() == [], "on-branch(dev) submodule 은 재동기하면 안 됨(작업 파괴)"


def test_resync_dirty_detached_submodule_skipped_with_warning(wp, capsys):
    """detached 이나 dirty(미커밋) submodule → skip + 경고(작업 유실 방지)."""
    git = _SubmoduleGit({"vendor/sub": ("detached", True)})
    submodule_git._resync_submodules_selective(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1"), git_runner=git)
    assert git.resynced() == [], "dirty submodule 재동기는 미커밋 작업을 날린다"
    err = capsys.readouterr().err
    assert "vendor/sub" in err and "dirty" in err


def test_resync_no_submodules_is_noop(wp):
    """submodule 없는 repo(status rc0·빈 출력) → no-op(update 0회·per-sub 조회 0회·예외 0)."""
    git = _SubmoduleGit({})
    submodule_git._resync_submodules_selective(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1"), git_runner=git)
    assert git.resynced() == []
    assert not any(c[:1] == ["-C"] for c in git.calls), "submodule 없는데 per-sub 조회 발생"


def test_resync_status_query_failure_is_noop(wp):
    """`submodule status` rc≠0(조회 불가) → no-op fail-soft(checkout 은 이미 성공·raise 금지)."""
    git = _SubmoduleGit({"vendor/sub": ("detached", False)}, status_rc=1)
    submodule_git._resync_submodules_selective(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1"), git_runner=git)
    assert git.resynced() == []
    assert not any(c[:1] == ["-C"] for c in git.calls)


def test_resync_mixed_selective_only_clean_detached(wp, capsys):
    """혼합 — detached-clean=재동기 · on-branch=skip · detached-dirty=skip+경고 (selective 비공허).

    셋 중 detached-clean 하나만 재동기돼야 한다. skip/dirty 가드 중 어느 하나라도 없으면
    다른 sub 가 재동기 목록에 섞여 이 단언이 red(가드 비공허 실증).
    """
    git = _SubmoduleGit({
        "vendor/consume": ("detached", False),   # 재동기 대상
        "libs/dev":       ("branch", False),     # dev → skip
        "vendor/wip":     ("detached", True),    # dirty → skip + 경고
    })
    submodule_git._resync_submodules_selective(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1"), git_runner=git)
    assert git.resynced() == ["vendor/consume"]
    assert "vendor/wip" in capsys.readouterr().err


def test_checkout_required_success_triggers_resync(wp):
    """연결 — `_checkout_required` 성공(브랜치 전환) 직후 slot 에 selective 재동기가 실행된다."""
    git = _SubmoduleGit({"vendor/sub": ("detached", False)}, head="old")
    branch_checkout._checkout_required(pm_paths.home_at(wp.REPO), "work/A_1", "feat", git_runner=git)
    assert git.did("checkout", "--no-recurse-submodules", "feat")
    assert git.resynced() == ["vendor/sub"], "checkout 성공 후 재동기 연결 안 됨"


def test_checkout_required_failure_skips_resync(wp):
    """연결 negative — checkout 실패면 CheckoutFailed raise·재동기 미실행(성공 후에만·비공허)."""
    git = _CheckoutFailGit(head="old")
    with pytest.raises(worktree_records.CheckoutFailed):
        branch_checkout._checkout_required(pm_paths.home_at(wp.REPO), "work/A_1", "feat", git_runner=git)
    assert not any(c[:1] == ["submodule"] for c in git.calls), \
        "checkout 실패인데 재동기(submodule status/update)를 시도함"


# ════════════════════════════════════════════════════════════════════════
# 운영중 관리 backbone: dev / sync (ADR-0049/0051 파일럿 T-γ·T-0277)
# ════════════════════════════════════════════════════════════════════════
# dev: submodule 을 on-branch(dev)로 만들어 이후 selective resync 가 skip 하게 한다("작업 중"
# 선언). sync: `_resync_submodules_selective` 수동 트리거(브랜치 전환 없이 명시 재동기).


def test_dev_makes_submodule_on_branch(wp):
    """dev 가 submodule 을 dev 브랜치로 지정(`-C <sub> checkout -b <branch>`) — on-branch 화."""
    git = _SubmoduleGit({"vendor/sub": ("detached", False)})
    rc, _out = branch_checkout.dev(pm_paths.home_at(wp.REPO), "work/A_1", "vendor/sub", "feat-x", git_runner=git)
    assert rc == 0
    assert git.did("-C", "vendor/sub", "checkout", "-b", "feat-x")
    # submodule 이 on-branch(dev)가 됐다 — 역할이 detached → branch 로 전이(실 git 모델).
    assert git.subs["vendor/sub"][0] == "branch"


def test_dev_then_selective_resync_skips_it(wp):
    """비공허 통합 — dev 로 on-branch 화한 submodule 을 이후 selective resync 가 skip(dev 보호).

    dev 가 detached 를 on-branch 로 뒤집으므로, 곧이은 `_resync_submodules_selective` 는 그
    submodule 을 dev 역할로 판별해 재동기하지 않는다. dev 의 on-branch 화가 안 먹으면(role 미전이)
    submodule 이 detached 로 남아 재동기 목록에 섞여 이 단언이 red(비공허).
    """
    git = _SubmoduleGit({"vendor/sub": ("detached", False)})
    branch_checkout.dev(pm_paths.home_at(wp.REPO), "work/A_1", "vendor/sub", "feat-x", git_runner=git)
    submodule_git._resync_submodules_selective(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1"), git_runner=git)
    assert git.resynced() == [], "dev 지정한 submodule 이 selective resync 에 낚아채임(dev 파괴)"


def test_dev_existing_branch_falls_back_to_plain_checkout(wp):
    """dev — `-b <branch>` 가 rc≠0(이미 존재)이고 show-ref 로 존재 확인되면 `checkout <branch>` 대체."""
    git = _SubmoduleGit({"vendor/sub": ("detached", False)}, existing_branches={"dev-old"})
    rc, _out = branch_checkout.dev(pm_paths.home_at(wp.REPO), "work/A_1", "vendor/sub", "dev-old", git_runner=git)
    assert rc == 0
    assert git.did("-C", "vendor/sub", "checkout", "-b", "dev-old"), "먼저 -b 를 시도해야"
    assert git.did("-C", "vendor/sub", "show-ref", "--verify", "--quiet", "refs/heads/dev-old"), \
        "대체 전 show-ref 로 브랜치 존재를 확인해야(대체 정밀화)"
    assert git.did("-C", "vendor/sub", "checkout", "dev-old"), "-b 실패 후 plain checkout 대체 안 됨"
    assert git.subs["vendor/sub"][0] == "branch"


def test_dev_checkout_b_hard_failure_propagates_without_fallback(wp):
    """dev — 브랜치 미존재인데 `-b` 가 실패(충돌/lock)하면 원 rc≠0 전파·plain checkout 대체 안 함.

    codex bundle(대체 정밀화·비공허) — show-ref rc≠0(미존재)이므로 대체하면 안 된다. `-b` 실패를
    무조건 "기존 브랜치"로 간주해 대체하던 옛 로직이면 checkout 이 한 번 더 불려 red.
    """
    git = _SubmoduleGit({"vendor/sub": ("detached", False)}, checkout_b_hard_fail=True)
    rc, out = branch_checkout.dev(pm_paths.home_at(wp.REPO), "work/A_1", "vendor/sub", "newbranch", git_runner=git)
    assert rc != 0, "미존재 브랜치의 -b 실패는 그대로 전파해야(진단 흐림 방지)"
    assert "lock" in out
    assert not git.did("-C", "vendor/sub", "checkout", "newbranch"), \
        "미존재(show-ref rc≠0)인데 plain checkout 대체를 실행함"
    assert git.subs["vendor/sub"][0] == "detached", "실패인데 on-branch(dev)로 전이됨"


def test_dev_rejects_submodule_outside_slot(wp):
    """dev — sub 가 슬롯 submodule 목록 밖(절대경로·traversal·오타)이면 거부·checkout 미실행 (must-fix 1).

    비공허: 목록 대조(allowlist)를 없애면 슬롯 밖 경로에 `-C <sub> checkout` 이 실행돼 이 단언들이
    red. 정상 submodule(vendor/sub)은 통과(대조군).
    """
    git = _SubmoduleGit({"vendor/sub": ("detached", False)})
    for bad in ("/etc/evil", "../other-repo", "vendor/unknown"):
        with pytest.raises(worktree_records.SubmoduleNotInSlot):
            branch_checkout.dev(pm_paths.home_at(wp.REPO), "work/A_1", bad, "feat", git_runner=git)
    # 거부 케이스는 그 경로에 checkout side-effect 를 내지 않았다(경계 보호·비공허).
    assert not any(c[:2] == ["-C", "/etc/evil"] for c in git.calls)
    assert not any(c[:2] == ["-C", "../other-repo"] for c in git.calls)
    assert not any(c[:2] == ["-C", "vendor/unknown"] for c in git.calls)
    # 정상 submodule 은 통과(대조군) — 검증이 정상 경로를 막지 않음.
    rc, _ = branch_checkout.dev(pm_paths.home_at(wp.REPO), "work/A_1", "vendor/sub", "feat", git_runner=git)
    assert rc == 0
    assert git.subs["vendor/sub"][0] == "branch"


def test_dev_rejects_when_status_query_fails(wp):
    """dev — `submodule status` rc≠0(조회 실패)면 빈 목록 → fail-closed 거부(검증 우회 금지·must-fix 1)."""
    git = _SubmoduleGit({"vendor/sub": ("detached", False)}, status_rc=1)
    with pytest.raises(worktree_records.SubmoduleNotInSlot):
        branch_checkout.dev(pm_paths.home_at(wp.REPO), "work/A_1", "vendor/sub", "feat", git_runner=git)
    assert not any(c[:1] == ["-C"] and c[2:3] == ["checkout"] for c in git.calls), \
        "status 조회 실패인데 checkout 을 실행함(fail-open)"


def test_sync_detached_submodule_resyncs_to_pin(wp):
    """sync — detached(consume) clean submodule 을 pin 에 수동 재동기(브랜치 전환 없이)."""
    git = _SubmoduleGit({"vendor/sub": ("detached", False)})
    branch_checkout.sync(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert git.resynced() == ["vendor/sub"]
    # 브랜치 전환(슬롯 checkout) 없이 재동기만 — sync 는 명시 트리거.
    assert not git.did("checkout", "--no-recurse-submodules"), "sync 는 브랜치 전환을 하지 않는다"


def test_sync_on_branch_submodule_skipped(wp):
    """sync — on-branch(dev) submodule 은 skip(작업 보호·크럭스 A·비공허)."""
    git = _SubmoduleGit({"vendor/sub": ("branch", False)})
    branch_checkout.sync(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert git.resynced() == [], "on-branch(dev) submodule 은 sync 로도 재동기하면 안 됨"


def test_sync_dirty_detached_submodule_skipped_with_warning(wp, capsys):
    """sync — detached 이나 dirty(미커밋) submodule 은 skip + 경고(작업 유실 방지)."""
    git = _SubmoduleGit({"vendor/sub": ("detached", True)})
    branch_checkout.sync(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert git.resynced() == []
    err = capsys.readouterr().err
    assert "vendor/sub" in err and "dirty" in err


def test_sync_delegates_to_resync_backbone(wp, monkeypatch):
    """연결 — sync 는 `_resync_submodules_selective`(T-0275 백본)를 슬롯 경로로 위임한다(중복 구현 X)."""
    seen = {}

    def spy(slot_path_, *, git_runner=None):
        seen["slot_path"] = slot_path_
        seen["git_runner"] = git_runner

    monkeypatch.setattr(submodule_git, "_resync_submodules_selective", spy)
    sentinel = FakeGit()
    branch_checkout.sync(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=sentinel)
    assert seen["slot_path"] == pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")
    assert seen["git_runner"] is sentinel


# ════════════════════════════════════════════════════════════════════════
# CLI 진입점 — argv 파싱 + 슬롯 해소 (dev/sync·--repo/--slot·ADR-0049 T-γ·T-0277·ADR-0057·T-0318)
# ════════════════════════════════════════════════════════════════════════


def test_resolve_current_slot_explicit_slot_normalized(wp):
    """`--slot` 명시 — `work/` 접두 유무 무관 정규형(`work/<repo>_<N>`) 반환."""
    assert slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), "work/A_1") == "work/A_1"
    assert slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), "A_1") == "work/A_1"


def test_resolve_current_slot_from_session_lease(wp, monkeypatch):
    """`--slot` 미지정 — 세션(PM_SESSION_NAME)이 보유한 단일 leased 슬롯으로 해소."""
    monkeypatch.setenv("PM_SESSION_NAME", "me")
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="me", state="leased"))
    assert slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), None) == "work/A_1"


def test_resolve_current_slot_no_lease_raises(wp, monkeypatch):
    """`--slot` 미지정·매칭 leased 슬롯 0개 → SlotResolutionError(명시 요구·비공허)."""
    monkeypatch.setenv("PM_SESSION_NAME", "me")
    # cwd 유입 차단 — 실제 cwd 는 tmp WORK_DIR 밖이라 _slot_from_cwd None(기본).
    with pytest.raises(worktree_records.SlotResolutionError):
        slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), None)


def test_resolve_current_slot_ambiguous_raises(wp, monkeypatch):
    """`--slot` 미지정·세션 leased 슬롯 ≥2(모호) → SlotResolutionError(명시 요구)."""
    monkeypatch.setenv("PM_SESSION_NAME", "me")
    _seed(
        wp,
        _lease(wp, slot="work/A_1", repo="A", session="me", state="leased"),
        _lease(wp, slot="work/A_2", repo="A", session="me", state="leased"),
    )
    with pytest.raises(worktree_records.SlotResolutionError):
        slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), None)


@pytest.mark.parametrize(
    "bad",
    [
        "../x", "work/../x", "work/x/../y", "..",          # 상위 traversal 마디
        "/abs/path", "C:/abs/path", "c:\\abs\\path",         # 절대경로·드라이브 표기
        "work\\A_1", "A_1\\..\\..\\etc",                     # 백슬래시 구분자 혼용
        "", "   ",                                         # 빈값
        "work/", "work/A_1/sub",                           # 슬롯 자리가 아님(부모·하위)
    ],
    ids=["dotdot-rel", "dotdot-mid", "dotdot-nested", "dotdot-bare",
         "absolute", "drive-posix", "drive-win",
         "backslash-sep", "backslash-traversal",
         "empty", "blank",
         "pool-root", "below-slot"],
)
def test_resolve_current_slot_rejects_out_of_boundary_values(wp, bad):
    """`--slot` 값-경계 — traversal·절대경로·구분자 혼용·슬롯 자리 아님은 SlotResolutionError.

    비공허: 값-경계를 없애면 `../x`·`work/../x` 가 `slot_path` 결합으로 PM 홈/슬롯 루트 밖을
    가리켜 side-effect 경계가 깨진다. 이름 **모양**은 더 이상 강제하지 않지만(아래 대조군)
    경계는 오히려 넓어졌다 — `..` 마디·드라이브 표기·백슬래시까지 값으로 거부한다.
    """
    with pytest.raises(worktree_records.SlotResolutionError):
        slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), bad)


def test_resolve_current_slot_rejects_symlink_escape(wp, tmp_path):
    """슬롯 자리가 PM 홈 **밖으로 나가는 symlink** 면 거부한다 — 옛 이름-정규식이 못 보던 부분."""
    outside = tmp_path / "outside-target"
    outside.mkdir()
    link = wp.WORK_DIR / "A_9"
    link.parent.mkdir(parents=True, exist_ok=True)
    try:
        link.symlink_to(outside, target_is_directory=True)
    except (OSError, NotImplementedError):  # pragma: no cover — symlink 미지원 플랫폼
        pytest.skip("symlink 미지원 환경")
    with pytest.raises(worktree_records.SlotResolutionError):
        slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), "work/A_9")


def test_resolve_current_slot_accepts_valid_slot_forms(wp):
    """정상 슬롯 자리는 통과·정규화 — 이름 모양은 강제하지 않는다(값-경계 대조군).

    `work/legacy-dir`(번호 없는 이름)·`.`(PM 홈 자신)이 통과하는 것이 값-경계 교체의 핵심이다 —
    슬롯 정체성은 기록 값이 주고, 이 층은 **경계**만 본다.
    """
    assert slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), "work/A_1") == "work/A_1"
    assert slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), "A_1") == "work/A_1"
    assert slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), "work/project_manager_2") == "work/project_manager_2"
    assert slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), "project_manager_2") == "work/project_manager_2"
    assert slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), "work/legacy-dir") == "work/legacy-dir"
    assert slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), ".") == "."
    assert slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), "./work/A_1") == "work/A_1"
    # 같은 자리를 가리키는 표기 변형은 한 값으로 정규화한다(문자열 두 개가 한 슬롯을 갈라
    # 부르는 drift 차단) — 경계를 넘지 않으므로 거부 대상이 아니다.
    assert slot_resolution._resolve_current_slot(pm_paths.home_at(wp.REPO), "work/A_1/") == "work/A_1"


def test_slot_from_cwd_derives_slot_when_inside_worktree(wp, monkeypatch):
    """cwd 유입 — cwd 가 `<WORK_DIR>/<repo>_<N>/...` 안이면 그 슬롯, 밖이면 None."""
    slot_dir = wp.WORK_DIR / "A_1" / "vendor" / "sub"
    slot_dir.mkdir(parents=True, exist_ok=True)
    monkeypatch.chdir(slot_dir)
    assert worktree_paths._slot_from_cwd(pm_paths.home_at(wp.REPO)) == "work/A_1"
    monkeypatch.chdir(wp.REPO)   # WORK_DIR 밖
    assert worktree_paths._slot_from_cwd(pm_paths.home_at(wp.REPO)) is None


def test_main_dev_dispatches_to_dev_backbone(wp, monkeypatch, capsys):
    """CLI — `dev <sub> <branch> --repo A --slot 1` 이 dev 백본을 해소된 슬롯/인자로 호출하고 rc 0."""
    seen = {}

    def spy_dev(_home, slot, sub, branch, *, git_runner=None):
        seen.update(slot=slot, sub=sub, branch=branch)
        return 0, ""

    monkeypatch.setattr(branch_checkout, "dev", spy_dev)
    rc = wp.main(["dev", "vendor/sub", "feat-x", "--repo", "A", "--slot", "1"])
    assert rc == 0
    assert seen == {"slot": "work/A_1", "sub": "vendor/sub", "branch": "feat-x"}
    assert "vendor/sub" in capsys.readouterr().out


def test_main_dev_failure_returns_rc1(wp, monkeypatch, capsys):
    """CLI — dev 백본 rc≠0 이면 main 이 rc 1 + stderr 에러 surface(침묵 성공 금지·비공허)."""
    monkeypatch.setattr(branch_checkout, "dev", lambda _home, *a, **k: (1, "boom"))
    rc = wp.main(["dev", "vendor/sub", "feat-x", "--repo", "A", "--slot", "1"])
    assert rc == 1
    assert "boom" in capsys.readouterr().err


def test_main_sync_dispatches_to_sync_backbone(wp, monkeypatch, capsys):
    """CLI — `sync --repo A --slot 1` 이 sync 백본을 해소된 슬롯으로 호출하고 rc 0."""
    seen = {}
    monkeypatch.setattr(branch_checkout, "sync", lambda _home, slot, *, git_runner=None: seen.update(slot=slot))
    rc = wp.main(["sync", "--repo", "A", "--slot", "1"])
    assert rc == 0
    assert seen == {"slot": "work/A_1"}
    assert "work/A_1" in capsys.readouterr().out


def test_main_sync_unresolvable_slot_returns_rc1(wp, monkeypatch, capsys):
    """CLI — 슬롯 자동해소 실패(SlotResolutionError)면 main 이 rc 1 + 안내(오타깃 금지·비공허)."""
    monkeypatch.setenv("PM_SESSION_NAME", "nobody")
    monkeypatch.setattr(branch_checkout, "sync", lambda _home, *a, **k: pytest.fail("슬롯 미해소인데 sync 를 호출함"))
    rc = wp.main(["sync"])   # 인자 전무(kind=none)·매칭 leased 0개
    assert rc == 1
    assert "슬롯" in capsys.readouterr().err


def test_main_rejects_traversal_repo_returns_rc1(wp, monkeypatch):
    """CLI — `--repo ../x --slot 1`(traversal)는 sync 백본 호출 전에 rc 1 로 거부 (must-fix 2·비공허)."""
    monkeypatch.setattr(branch_checkout, "sync", lambda _home, *a, **k: pytest.fail("형식 위반 슬롯인데 sync 를 호출함"))
    rc = wp.main(["sync", "--repo", "../x", "--slot", "1"])
    assert rc == 1


def test_main_dev_rejects_out_of_slot_submodule_returns_rc1(wp, monkeypatch, capsys):
    """CLI — dev 가 슬롯 밖 submodule(SubmoduleNotInSlot) 이면 rc 1 + stderr 안내 (must-fix 1)."""
    def boom(_home, *a, **k):
        raise worktree_records.SubmoduleNotInSlot("work/A_1", "/etc/evil", ["vendor/sub"])
    monkeypatch.setattr(branch_checkout, "dev", boom)
    rc = wp.main(["dev", "/etc/evil", "feat", "--repo", "A", "--slot", "1"])
    assert rc == 1
    assert "/etc/evil" in capsys.readouterr().err


# ── ADR-0057/T-0318 — --repo/--slot 통일 신규 형식 (구 alias 제거·actor repo-alone·bare --slot) ──


def test_main_bare_slot_without_repo_fails_loud(wp, monkeypatch, capsys):
    """CLI — bare `--slot`(--repo 없음)은 parse_identity 가 ValueError → main 이 rc 1(DoD)."""
    monkeypatch.setattr(branch_checkout, "sync", lambda _home, *a, **k: pytest.fail("bare --slot 인데 sync 를 호출함"))
    rc = wp.main(["sync", "--slot", "1"])
    assert rc == 1
    err = capsys.readouterr().err
    assert "--repo" in err


def test_main_repo_alone_resolves_single_active_slot(wp, monkeypatch, capsys):
    """CLI — `--repo A`(슬롯 무) 단독은 actor 해소 — 그 repo 활성 슬롯이 1개면 자동 해소."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="someone-else", state="leased"))
    seen = {}
    monkeypatch.setattr(branch_checkout, "sync", lambda _home, slot, *, git_runner=None: seen.update(slot=slot))
    rc = wp.main(["sync", "--repo", "A"])
    assert rc == 0
    assert seen == {"slot": "work/A_1"}


def test_main_repo_alone_ambiguous_active_slots_fails_loud(wp, monkeypatch, capsys):
    """CLI — `--repo A` 단독인데 활성 슬롯이 ≥2개면 rc 1 + `--slot` 안내(모호 거부)."""
    _seed(
        wp,
        _lease(wp, slot="work/A_1", repo="A", session="s1", state="leased"),
        _lease(wp, slot="work/A_2", repo="A", session="s2", state="leased"),
    )
    monkeypatch.setattr(branch_checkout, "sync", lambda _home, *a, **k: pytest.fail("모호한데 sync 를 호출함"))
    rc = wp.main(["sync", "--repo", "A"])
    assert rc == 1
    assert "--slot" in capsys.readouterr().err


def test_main_repo_alone_no_active_slot_fails_loud(wp, monkeypatch, capsys):
    """CLI — `--repo A` 단독인데 그 repo 의 활성 슬롯이 0개면 rc 1(오타깃 금지)."""
    monkeypatch.setattr(branch_checkout, "sync", lambda _home, *a, **k: pytest.fail("활성 슬롯 없는데 sync 를 호출함"))
    rc = wp.main(["sync", "--repo", "A"])
    assert rc == 1
    assert "--slot" in capsys.readouterr().err


def test_main_sync_rejects_legacy_session_flag(wp):
    """CLI `sync` 파서에 구 `--session` alias 가 없다 — argparse 가 미등록 인자로 거부 (ADR-0057 B-2)."""
    with pytest.raises(SystemExit):
        wp.main(["sync", "--session", "A_1"])


def test_main_dev_rejects_legacy_worktree_slot_flag(wp):
    """CLI `dev` 파서에 구 `--worktree-slot` alias 가 없다 — argparse 가 미등록 인자로 거부 (ADR-0057 B-2)."""
    with pytest.raises(SystemExit):
        wp.main(["dev", "vendor/sub", "feat", "--worktree-slot", "A_1"])


def test_resolve_actor_slot_for_repo_translates_identity_args_ambiguous(wp):
    """`_resolve_actor_slot_for_repo` — identity_args.SlotResolutionError(모호)를 이 모듈의
    SlotResolutionError 로 번역해 전파(main 의 단일 except 로 모음·B-1)."""
    _seed(
        wp,
        _lease(wp, slot="work/A_1", repo="A", session="s1", state="leased"),
        _lease(wp, slot="work/A_2", repo="A", session="s2", state="leased"),
    )
    with pytest.raises(worktree_records.SlotResolutionError):
        worktree_paths._resolve_actor_slot_for_repo(pm_paths.home_at(wp.REPO), "A")


def test_resolve_actor_slot_for_repo_single_active_normalizes(wp):
    """`_resolve_actor_slot_for_repo` — 활성 슬롯 1개면 정규형 `work/<repo>_<N>` 반환."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="s1", state="leased"))
    assert worktree_paths._resolve_actor_slot_for_repo(pm_paths.home_at(wp.REPO), "A") == "work/A_1"


def test_resolve_actor_slot_for_repo_none_active_fails_loud(wp):
    """`_resolve_actor_slot_for_repo` — 그 repo 활성 슬롯이 0개면 SlotResolutionError."""
    with pytest.raises(worktree_records.SlotResolutionError):
        worktree_paths._resolve_actor_slot_for_repo(pm_paths.home_at(wp.REPO), "A")


# 실 git 백스톱(dev/sync)은 `_git_required`·`_git`·`_init_repo` 헬퍼 정의 이후에 둔다(아래
# "실 git 통합" 구역·test_real_git_dev_and_sync_selective / test_real_git_dev_existing_branch_switches).


# ════════════════════════════════════════════════════════════════════════
# release
# ════════════════════════════════════════════════════════════════════════


def test_release_clean_slot_goes_idle(wp):
    """clean 슬롯 release → idle 전이·session 비움(=종료 기록·재사용 컨테이너로 풀 반납)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="me", state="leased"))
    git = FakeGit(dirty=False)
    lease = worktree_pool.release(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert lease.state == "idle"
    assert lease.session == ""
    assert worktree_records.lease_is_open(lease) is False      # 종료 기록 — 닫힘


def test_release_uncommitted_changes_refused_without_stash(wp, proj):
    """커밋 안 한 변경 → ReleaseRefused(작업 유실 방지) · 엔진은 stash 하지 않는다. 슬롯 폴더 존재 전제."""
    (proj / "work" / "A_1").mkdir(parents=True, exist_ok=True)  # _is_dirty 가 path.exists 봄
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="me", state="leased"))
    git = FakeGit(dirty=True)
    with pytest.raises(worktree_records.ReleaseRefused):
        worktree_pool.release(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    # 거부됐으니 여전히 leased·stash 호출 없음.
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].state == "leased"
    assert not git.did("stash")


def test_release_unknown_slot_raises(wp):
    """기록에 없는 슬롯 release → KeyError."""
    git = FakeGit()
    with pytest.raises(KeyError):
        worktree_pool.release(pm_paths.home_at(wp.REPO), "work/Z_9", git_runner=git)


# ════════════════════════════════════════════════════════════════════════
# reclaim_stale
# ════════════════════════════════════════════════════════════════════════


def test_shared_pid_alive_windows_uses_query_handle_and_absorbs_oserror(wp):
    """공용 함수의 Windows 분기는 OpenProcess 조회만 하고 WinError 계열을 부재로 본다."""
    calls = []

    class WindowsApi:
        def OpenProcess(self, access, inherit, pid):
            calls.append(("open", access, inherit, pid))
            return 73

        def CloseHandle(self, handle):
            calls.append(("close", handle))

    assert raw_output.pid_is_alive(
        4321, _platform_name="nt", _windows_api=WindowsApi(),
    ) is True
    assert calls == [("open", 0x1000, False, 4321), ("close", 73)]

    class DeadWindowsApi:
        def OpenProcess(self, access, inherit, pid):
            raise OSError(87, "invalid parameter")

    assert raw_output.pid_is_alive(
        999999, _platform_name="nt", _windows_api=DeadWindowsApi(),
    ) is False

    # NULL 핸들은 PID 부재만이 아니다 — GetLastError 로 갈라 접근 거부(5)는 생존,
    # 명백한 부재(87)만 사망으로 본다. 접근 거부 OSError 도 같은 규약(생존 보수).
    class NullHandleApi:
        def __init__(self, last_error):
            self._last_error = last_error

        def OpenProcess(self, access, inherit, pid):
            return 0

        def GetLastError(self):
            return self._last_error

    assert raw_output.pid_is_alive(
        4321, _platform_name="nt", _windows_api=NullHandleApi(5),
    ) is True, "접근 거부(NULL+5)는 생존 보수 판정"
    assert raw_output.pid_is_alive(
        999999, _platform_name="nt", _windows_api=NullHandleApi(87),
    ) is False, "명백한 PID 부재(NULL+87)만 사망"

    class DeniedWindowsApi:
        def OpenProcess(self, access, inherit, pid):
            raise OSError(5, "access denied")

    assert raw_output.pid_is_alive(
        4321, _platform_name="nt", _windows_api=DeniedWindowsApi(),
    ) is True, "접근 거부 OSError 는 생존 보수 판정"
    assert all(
        raw_output.pid_is_alive(value, _platform_name="nt", _windows_api=WindowsApi())
        is False
        for value in (True, False, 0, -1, "4321", None)
    )


# ════════════════════════════════════════════════════════════════════════
# force_release
# ════════════════════════════════════════════════════════════════════════


def test_force_release_idles_leased_slot(wp):
    """force_release — leased 슬롯을 강제로 idle 화(수동 백스톱)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="stuck", state="leased"))
    git = FakeGit()
    lease = worktree_pool.force_release(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert lease is not None and lease.state == "idle"


def test_force_release_uncommitted_changes_refused_without_stash(wp, proj):
    """force_release — 점유는 무시하지만 커밋 안 한 변경은 거부한다(stash 없음·기록 불변)."""
    (proj / "work" / "A_1").mkdir(parents=True, exist_ok=True)
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="stuck", state="leased"))
    git = FakeGit(dirty=True)
    with pytest.raises(worktree_records.ReleaseRefused):
        worktree_pool.force_release(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].state == "leased"
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].session == "stuck"
    assert not git.did("stash")


def test_force_release_unknown_slot_returns_none(wp):
    """기록에 없는 슬롯 force_release → None(이미 정리됨·무해)."""
    git = FakeGit()
    assert worktree_pool.force_release(pm_paths.home_at(wp.REPO), "work/Z_9", git_runner=git) is None


# ════════════════════════════════════════════════════════════════════════
# create_slot (풀 확장 — NeedsCreate 사용자 승인 뒤·mock git)
# ════════════════════════════════════════════════════════════════════════


def test_create_slot_adds_worktree_and_submodule_init(wp):
    """create_slot — worktree add + submodule init + 기록 idle 등록(번호 자동)."""
    _mk_bare_placeholder(wp, "A")
    git = FakeGit()
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    assert lease.slot == "work/A_1"
    assert lease.state == "idle"
    # 작업 슬롯은 브랜치 없이(--detach) base 끝 커밋에서 시작하고 git 설정을 쓰지 않는다.
    assert git.did("worktree", "add", "--detach")
    assert not [c for c in git.calls if c[:1] == ["config"]]
    # `--force`: bare 에서 만든 fresh 슬롯의 worktree+submodule edge 강제 init(T-0067).
    assert git.did("submodule", "update", "--init", "--recursive", "--force")
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].slot == "work/A_1"


def test_create_slot_owner_task_leases_under_task(wp):
    """create_slot(owner_task) → 생성분을 그 task 명의로 leased(ⓓB·ADR-0068).

    `worktree add <repo> --task <이름>` 경로 — 생성 직후 그 슬롯을 task 명의로 대여한다
    (min-idle 재탐색 없이 생성분 직결). session=task(⑥). reclaim/재부착 보호는 tasks 기록
    조인이 담당하고(bound 아님·R3), owner_task 는 기바인딩 task 라 항상 tasks 기록에 있다.
    """
    _mk_bare_placeholder(wp, "A")
    git = FakeGit()
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="develop", owner_task="job", git_runner=git)
    assert lease.state == "leased"
    assert lease.session == "job"     # task 명의(⑥)
    assert lease.bound is False       # bound 값 오염 안 함(사람-bind 전용·tasks 조인이 보호)
    # slots_for_task 가 생성분을 본다(생성+대여 한 흐름).
    assert [l.slot for l in pool_store.slots_for_task(pm_paths.home_at(wp.REPO), "job")] == [lease.slot]


def test_create_slot_owner_task_and_readonly_mutually_exclusive(wp):
    """create_slot(owner_task, readonly) → 엔진 fail-loud(무소유 vs task 명의 모순·codex suggestion).

    CLI 가드(cmd_worktree_add)만 믿지 않고 엔진 자체가 부작용(worktree add) 이전에 ValueError 로
    막는다 — 타 호출부/미래 경로 방어. 기록에 아무 것도 안 남는다.
    """
    _mk_bare_placeholder(wp, "A")
    git = FakeGit()
    with pytest.raises(ValueError):
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", owner_task="job", readonly=True, git_runner=git)
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []   # 부작용 이전 raise(provisional 도 안 남김)


def test_create_slot_picks_next_free_number(wp):
    """create_slot — 기존 슬롯 번호를 회피해 다음 빈 번호를 쓴다(`<repo>_<N>`)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="x", state="leased"),
          _lease(wp, slot="work/A_2", repo="A", session="y", state="idle"))
    _mk_bare_placeholder(wp, "A")
    git = FakeGit()
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    assert lease.slot == "work/A_3"


def test_create_slot_skip_submodule_when_disabled(wp):
    """init_submodules=False → submodule *init(update)* 호출 안 함.

    (git 상태 기록[T-0350]의 read-only `submodule status` 는 별개 문제 — init 이 아니라 pin 기록 조회라
    disabled 여도 호출된다. 여기선 init 억제만 검사한다.)
    """
    _mk_bare_placeholder(wp, "A")
    git = FakeGit()
    worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=False, git_runner=git)
    assert not git.did("submodule", "update")


def test_create_slot_worktree_add_failure_raises(wp):
    """worktree add 가 비0 → RuntimeError(불완전 슬롯 등록 방지)."""
    _mk_bare_placeholder(wp, "A")
    def failing(argv):
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n")   # 유효 bare 로 가드 통과 → worktree add 까지 도달(T-0294).
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, _DEFAULT_HEAD_SHA + "\n")   # 분기 커밋 해소(부모 기록 pm-fork).
        if argv[:2] == ["worktree", "add"]:
            return (1, "fatal: ...")
        return (0, "")
    with pytest.raises(RuntimeError):
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=failing)
    # 실패 시 기록에 슬롯 등록 안 됨.
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []


def test_create_slot_submodule_init_failure_raises_before_register(wp):
    """submodule init 이 비0 → leased 기록 등록 *전에* RuntimeError(불완전 슬롯 차단·ADR-0013).

    negative(codex must-fix 3): rc 무시(fail-soft)면 submodule 미초기화 슬롯이 leased 로
    등록돼 기록에 불완전 슬롯이 박힌다. rc 확인 → 등록 전 raise 가 그걸 막는다.
    """
    _mk_bare_placeholder(wp, "A")
    def failing(argv):
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n")   # 유효 bare 로 가드 통과(T-0294).
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, _DEFAULT_HEAD_SHA + "\n")   # 분기 커밋 해소(부모 기록 pm-fork).
        if argv[:1] == ["submodule"]:
            return (1, "fatal: submodule init failed")
        return (0, "")  # worktree add 등은 성공
    with pytest.raises(RuntimeError):
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=failing)
    # 등록 전 raise → 기록에 슬롯 0 (불완전 슬롯 미등록).
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []


def test_create_slot_submodule_init_success_registers(wp):
    """sensitivity 대조 — submodule rc0(성공)이면 슬롯이 정상 등록된다(무소유 idle).

    위 failure negative 와 대조: 같은 경로에서 rc 만 0/1 로 갈려 등록/raise 가 갈린다 →
    rc 확인이 유일한 방어선임을 보인다(가드 제거 시 failure case 도 등록돼 negative fail).
    """
    _mk_bare_placeholder(wp, "A")
    def succeeding(argv):
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n")   # 유효 bare 로 가드 통과(T-0294).
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, _DEFAULT_HEAD_SHA + "\n")   # 분기 커밋 해소(부모 기록 pm-fork).
        return (0, "")  # worktree add·submodule 모두 성공
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=succeeding)
    assert lease.state == "idle"
    assert len(pool_store.list_leases(pm_paths.home_at(wp.REPO))) == 1


def test_create_slot_submodule_init_uses_force(wp):
    """create_slot 의 submodule 명령은 정확히 `--init --recursive --force` 다(T-0067).

    bare 에서 만든 fresh 슬롯의 worktree+submodule edge 서 plain `--init` 이 체크아웃 못 하는
    상태를 강제 init(실 Windows multi-PM 파일럿 블로커·spike §8-4(d)). did() prefix 매칭이 아니라
    *정확한* argv 를 검사해 `--force` 누락이 회귀로 잡히게 한다.
    """
    _mk_bare_placeholder(wp, "A")
    git = FakeGit()
    worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    # git 상태 기록(T-0350)의 read-only `submodule status` 는 제외하고 *init(update)* 명령만 검사한다.
    sub_calls = [c for c in git.calls if c[:2] == ["submodule", "update"]]
    assert sub_calls == [["submodule", "update", "--init", "--recursive", "--force"]]


def test_create_slot_submodule_init_failure_message_surfaces_rc(wp):
    """rc≠0 + 빈 out(Windows 인코딩 캡처 유실) 에도 에러 메시지에 rc + argv 가 실린다(T-0067).

    plain 메시지가 `out` 만 실으면 빈 에러(`git submodule init failed: ''`)로 다음 사람이
    막힌다 — rc 와 실행한 git argv 를 surface 해 진단 가능하게 한다.
    """
    _mk_bare_placeholder(wp, "A")
    def failing_empty(argv):
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n")   # 유효 bare 로 가드 통과(T-0294).
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, _DEFAULT_HEAD_SHA + "\n")   # 분기 커밋 해소(부모 기록 pm-fork).
        if argv[:1] == ["submodule"]:
            return (1, "")  # 비0 + 빈 out (Windows 캡처 유실 재현)
        return (0, "")
    with pytest.raises(RuntimeError) as exc:
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=failing_empty)
    msg = str(exc.value)
    assert "rc=1" in msg
    assert "submodule" in msg  # 실행한 argv 가 메시지에 노출
    # 등록 전 raise → 불완전 슬롯 미등록(기존 계약 유지).
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []


# ════════════════════════════════════════════════════════════════════════
# create_slot bare 실검증 — 부분/깨진 bare 조용히 통과 근절 (T-0294)
# ════════════════════════════════════════════════════════════════════════


def test_create_slot_valid_bare_passes_guard(wp):
    """DoD(1) 유효 bare → 통과 — 경로 존재 + rev-parse "true" 면 슬롯 정상 생성 (T-0294).

    _is_valid_bare 가드가 유효 bare 를 막지 않음을 확증한다. sensitivity: 가드가 실제로
    `rev-parse --is-bare-repository` 를 물었는지(경로 존재만 안 봄) 호출 기록으로 확인한다.
    """
    _mk_bare_placeholder(wp, "A")
    git = FakeGit(is_bare=True)
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    assert lease.slot == "work/A_1"
    assert lease.state == "idle"
    # 가드가 rev-parse 로 실 bare 를 판정했다(경로 존재만이 아님).
    assert git.did("-C", str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), "rev-parse", "--is-bare-repository")
    assert git.did("worktree", "add")   # 유효 → worktree add 까지 도달


def test_create_slot_broken_bare_fails_loud(wp):
    """DoD(2) 경로존재 but 무효(rev-parse "false") → BareRepoMissing(broken=True) fail-loud (T-0294).

    중단된 clone 이 남긴 부분/깨진 bare 는 exists()=True 지만 rev-parse 가 "true" 가 아니다 →
    조용한 통과(worktree add 가 날 git 에러로 죽음) 대신 broken=True 진단으로 fail-loud 한다.
    worktree add 는 불리지 않고(가드가 앞) 기록에 슬롯 0(불완전 슬롯 0).
    """
    _mk_bare_placeholder(wp, "A")          # 경로는 존재 (부분 bare 잔존 모사)
    git = FakeGit(is_bare=False)           # rev-parse "false" = 무효 bare
    with pytest.raises(worktree_records.BareRepoMissing) as exc:
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    assert exc.value.broken is True
    msg = str(exc.value)
    assert "부분/깨진 bare" in msg          # exists-but-broken 진단(경로부재 메시지와 구별)
    assert "재hydrate" in msg or "repo add" in msg   # 다음 행동 힌트(수동 삭제 후 재생성)
    assert not git.did("worktree", "add"), "무효 bare 인데 worktree add 가 불림(조용한 통과 위험)"
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []


def test_create_slot_bare_valid_format_but_no_head_fails_loud(wp):
    """DoD(2·codex must-fix) is-bare "true" 지만 HEAD 미해소(빈/부분 bare) → fail-loud (T-0294).

    `git init --bare`(또는 objects fetch 전 죽은 clone)가 남긴 빈 bare 는 core.bare=true(is-bare
    "true")지만 `rev-parse --verify HEAD` rc≠0 — worktree add 의 base 로 못 쓴다(HEAD 체크아웃 실패).
    is-bare 형식만 보면 통과시키던 갭(audit #1 잔존)을 HEAD 해소 검사가 닫는다. sensitivity: HEAD
    검사를 빼면 이 케이스가 통과해 red — is_bare=True 인데 head_resolves=False 만으로 broken 판정.
    """
    _mk_bare_placeholder(wp, "A")
    git = FakeGit(is_bare=True, head_resolves=False)   # 형식은 bare 지만 HEAD 미해소(빈 bare)
    with pytest.raises(worktree_records.BareRepoMissing) as exc:
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    assert exc.value.broken is True
    assert not git.did("worktree", "add"), "HEAD 없는 bare 인데 worktree add 가 불림(조용한 통과)"
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []
    # 가드가 HEAD 해소를 실제로 물었다(is-bare 만 아님).
    assert git.did("-C", str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), "rev-parse", "--verify", "HEAD")


def test_create_slot_missing_vs_broken_bare_distinct(wp):
    """DoD(3) 경로부재 → BareRepoMissing(broken=False) — 부재와 exists-but-broken 을 구별한다 (T-0294).

    경로부재(placeholder 미생성)는 종전 broken=False(hydrate 안내), 경로존재+무효는 broken=True
    (재생성 안내)로 갈린다 — 같은 예외 타입이지만 broken 플래그·메시지가 다르다.
    """
    # 경로부재: placeholder 안 만듦 → exists()=False → broken=False.
    git = FakeGit(is_bare=True)
    with pytest.raises(worktree_records.BareRepoMissing) as exc_missing:
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    assert exc_missing.value.broken is False
    assert "hydrate" in str(exc_missing.value)   # 종전 부재 안내(T-0291)


def test_create_slot_bare_validation_uses_injected_runner(wp):
    """DoD(4) DI mock 경로 무영향 — 판정은 주입 runner 로만(실 git 안 탐), mock 이 verdict 을 뒤집는다 (T-0294).

    같은 경로(placeholder 존재)에서 주입 mock 의 is_bare 만 True/False 로 갈려 통과/fail-loud 가
    갈린다 → 가드가 실 git 이 아닌 *주입 runner* 의 rev-parse 로 판정함을 보인다(DI 교체 지점 보존).
    """
    _mk_bare_placeholder(wp, "A")
    # 유효 mock → 통과.
    ok = FakeGit(is_bare=True)
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=ok)
    assert lease.state == "idle"
    # 같은 placeholder, 무효 mock → fail-loud (판정이 mock 에서 옴·경로는 동일).
    bad = FakeGit(is_bare=False)
    with pytest.raises(worktree_records.BareRepoMissing):
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=bad)


# ════════════════════════════════════════════════════════════════════════
# create_slot base 브랜치 — 슬롯을 base 끝 커밋에서 브랜치 없이 시작 (T-0075·T-1065)
# ════════════════════════════════════════════════════════════════════════


def test_create_slot_base_starts_detached_at_origin_base(wp):
    """create_slot(base=) → fetch origin 후 `worktree add --detach <path> origin/<base>` (T-0075·T-0274·T-1065).

    base 가 주어지면 먼저 `fetch origin`(T-0274) 후 슬롯을 *`origin/<base>` 최신 커밋에서 브랜치 없이*
    시작한다 — bare HEAD 도 로컬 동결 head 도 아닌 origin 최신. 주입 git_runner 로 정확한 argv 를 검증한다.
    """
    _mk_bare_placeholder(wp, "A")
    git = FakeGit()   # fetch_rc=0·origin_has_base=True → origin/develop 해소
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="develop", git_runner=git)
    assert lease.slot == "work/A_1"
    # fetch 가 worktree add 전에 불렸다(origin 최신 갱신).
    assert git.did("fetch", "origin")
    # 정확한 argv — 브랜치 없이 시작 기준=origin/develop. 브랜치·git 설정을 만들지 않는다.
    add_calls = [c for c in git.calls if c[:2] == ["worktree", "add"]]
    assert add_calls == [["worktree", "add", "--detach",
                          str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")), "origin/develop"]]
    assert not [c for c in git.calls if c[:1] == ["config"]]


def test_create_slot_base_fetches_before_worktree_add(wp):
    """base 파생 — `fetch origin` 이 worktree add *보다 먼저* 불린다 (T-0274·origin 최신 선반영)."""
    _mk_bare_placeholder(wp, "A")
    git = FakeGit()
    worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="develop", git_runner=git)
    fetch_idx = next(i for i, c in enumerate(git.calls) if c[:2] == ["fetch", "origin"])
    add_idx = next(i for i, c in enumerate(git.calls) if c[:2] == ["worktree", "add"])
    assert fetch_idx < add_idx


def test_create_slot_base_fetch_failure_falls_back_to_local(wp, capsys):
    """base 파생 — fetch 실패(오프라인)면 경고 + 로컬 `<base>` 대체·슬롯 생성 성공 (T-0274·fail-soft).

    fetch rc≠0 이면 origin/<base> 를 신뢰하지 않고(stale/부재 가능) 로컬 `<base>`(동결 head)에서
    슬롯을 시작한다 — worktree add 핵심 부작용은 보존한다(슬롯 생성 계속).
    """
    _mk_bare_placeholder(wp, "A")
    git = FakeGit(fetch_rc=1)   # fetch 실패
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="develop", git_runner=git)
    assert lease.slot == "work/A_1"          # 슬롯 생성은 계속(fail-soft)
    add_calls = [c for c in git.calls if c[:2] == ["worktree", "add"]]
    assert add_calls == [["worktree", "add", "--detach",
                          str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")), "develop"]]   # 로컬 <base> 대체(origin/develop 아님)
    assert not git.did("show-ref")            # fetch 실패면 origin ref 판정 건너뜀
    assert "fetch origin" in capsys.readouterr().err


def test_create_slot_base_origin_ref_unresolvable_falls_back_to_local(wp):
    """base 파생 — fetch 성공해도 origin/<base> 미해소면 로컬 `<base>` 대체 (T-0274).

    refs/remotes/origin/<base> 가 없으면(구 bare·refspec 미보정 등) origin/<base> 파생이
    불가하므로 로컬 `<base>` 에서 시작한다 — 슬롯 생성은 계속(회귀 0).
    """
    _mk_bare_placeholder(wp, "A")
    git = FakeGit(fetch_rc=0, origin_has_base=False)   # fetch ok·origin ref 미해소
    worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="develop", git_runner=git)
    assert git.did("fetch", "origin")
    assert git.did("show-ref", "--verify", "--quiet", "refs/remotes/origin/develop")
    add_calls = [c for c in git.calls if c[:2] == ["worktree", "add"]]
    assert add_calls == [["worktree", "add", "--detach",
                          str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")), "develop"]]   # 로컬 대체


def test_create_slot_base_picks_next_free_number_in_slot_path(wp):
    """base 시작 슬롯 경로가 다음 빈 슬롯 번호를 따른다(`<repo>_<N>`·T-0075·T-0274)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="x", state="leased"))
    _mk_bare_placeholder(wp, "A")
    git = FakeGit()
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="develop", git_runner=git)
    assert lease.slot == "work/A_2"
    add_calls = [c for c in git.calls if c[:2] == ["worktree", "add"]]
    # 슬롯 번호 2 → 경로 `work/A_2`, 시작 기준=origin/develop(T-0274), 브랜치 없음.
    assert add_calls == [["worktree", "add", "--detach",
                          str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_2")), "origin/develop"]]


# ════════════════════════════════════════════════════════════════════════
# 대여 행의 옛 `test_cmd` 필드 — 읽지 않고 그대로 남긴다 (T-1077)
# 새 행에는 쓰지 않는다. 옛 행의 값은 모르는 키(`extra`)로 들고 다시 쓸 때 그대로 남는다.
# ════════════════════════════════════════════════════════════════════════


def test_new_lease_row_has_no_test_cmd(wp):
    """새 대여 행(`Lease(...)`·`create_slot`)의 `to_dict()` 에 `test_cmd` 키가 없다."""
    lease = worktree_records.Lease(slot="work/A_1", repo="A", session="me",
                                   started="t", state="leased")
    assert "test_cmd" not in lease.to_dict()
    _mk_bare_placeholder(wp, "A")
    created = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=FakeGit())
    assert "test_cmd" not in created.to_dict()
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        rows = [lease.to_dict() for lease in pool_store._read_records(pm_paths.home_at(wp.REPO))]
    assert rows and all("test_cmd" not in row for row in rows)


def test_old_test_cmd_field_is_kept_as_extra(wp):
    """옛 행의 `test_cmd` 는 정식 필드가 아니라 `extra` 로 들고, `to_dict()` 가 그 키와 값을 그대로 낸다."""
    old = {"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased",
           "test_cmd": "make slot-a"}
    lease = worktree_records.Lease.from_dict(old)
    assert lease.extra == {"test_cmd": "make slot-a"}
    assert not hasattr(lease, "test_cmd")
    assert lease.to_dict() == old


def test_old_test_cmd_field_survives_records_rewrite(wp):
    """옛 행의 `test_cmd` 값은 대여 기록 파일 왕복(`_write_records` → `_read_records`)에서 남는다."""
    import json
    records = {"leases": [
        {"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased",
         "test_cmd": "make slot-a"},
        {"slot": "work/A_2", "repo": "A", "session": "", "started": "t", "state": "idle"},
    ]}
    wp.LEASES_FILE.parent.mkdir(parents=True, exist_ok=True)
    wp.LEASES_FILE.write_text(json.dumps(records), encoding="utf-8")
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        pool_store._write_records(pm_paths.home_at(wp.REPO), pool_store._read_records(pm_paths.home_at(wp.REPO)))
        rewritten = json.loads(wp.LEASES_FILE.read_text(encoding="utf-8"))
        reloaded = pool_store._read_records(pm_paths.home_at(wp.REPO))
    assert rewritten["leases"][0]["test_cmd"] == "make slot-a"
    assert "test_cmd" not in rewritten["leases"][1]
    assert reloaded[0].extra == {"test_cmd": "make slot-a"}


def test_create_slot_worktree_add_runs_in_bare_context(wp, monkeypatch):
    """create_slot 의 worktree add 러너가 `.repos/<repo>.git` bare 를 가리키는지(컨텍스트 연결·ADR-0011 §31).

    DI 교체 지점 — git_runner 미주입이면 worktree add = `_real_git_runner_interactive(bare, ...)`(T-0292
    console-visible). 그 팩토리가 어떤 cwd 로 바인딩되는지 캡처해 family bare(multi-PM 루트 REPO 아님)
    인지 결정적으로 검증한다(`git -C <cwd>` 로 실행하므로 cwd=bare 면 add 가 bare 컨텍스트에서 일어난다).
    init_submodules=False 라 인터랙티브 팩토리는 worktree add 로만 불린다.
    """
    _mk_bare_placeholder(wp, "A")
    captured = []

    def spy_interactive(cwd, *, timeout=None):
        captured.append(cwd)
        return FakeGit()  # 모든 git 호출 성공 stub(add 성공)

    monkeypatch.setattr(worktree_git, "_real_git_runner_interactive", spy_interactive)
    # bare 실검증 가드(T-0294)는 captured 러너(`_real_git_runner`)로 rev-parse 한다 — placeholder
    # 는 실 bare 가 아니므로 실 러너면 무효 판정된다. FakeGit(is_bare=True)로 stub 해 가드 통과.
    monkeypatch.setattr(worktree_git, "_real_git_runner", lambda cwd: FakeGit())
    worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=False)
    assert captured[0] == pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A"), \
        f"worktree add 컨텍스트가 family bare 가 아님: {captured[0]!r}"


def test_create_slot_missing_bare_raises_guard(wp):
    """bare 부재 가드 — `.repos/<repo>.git` 없으면 BareRepoMissing(multi-PM 대체 금지·ADR-0011 §31).

    placeholder 를 안 만들고 create_slot → 명시 에러. mock git 이라도 가드(*경로 존재* 계약)가
    먼저 걸려 worktree add 호출 전에 막힌다 → 기록에 슬롯 0(침묵 대체·불완전 슬롯 0).
    """
    git = FakeGit()
    with pytest.raises(worktree_records.BareRepoMissing):
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    assert not git.did("worktree", "add"), "가드 전에 worktree add 가 불림(대체 위험)"
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []


def test_bare_repo_missing_message_guides_hydrate(wp):
    """BareRepoMissing 메시지가 hydrate 경로를 안내한다 (T-0291·오해 회귀 가드).

    2번째 사용자(등록됨·`.repos/` mirror 부재·multi-user 공유 채택 폴더)에게 `--git` 없는
    `repo add <repo>` 가 areas 등록 URL 로 mirror 를 hydrate 함을 안내해야 한다 — 진짜 원인은
    bare mirror 부재인데 "repo add 먼저"(URL 재제공 강제 오해)만 던지면 안 된다. 메시지 내용을
    단언해 재약화/오해 회귀를 가드한다.
    """
    exc = worktree_records.BareRepoMissing("svc", Path("/x/.repos/svc.git"))
    msg = str(exc)
    assert "svc" in msg and ".repos/svc.git" in msg   # 진짜 원인=bare mirror 부재 명시
    assert "hydrate" in msg                            # hydrate 경로 안내(핵심·T-0291)
    assert "--git 불요" in msg                          # URL 재제공 불요(오해 해소)
    assert "areas" in msg.lower()                      # areas 등록 URL 로 hydrate


# ════════════════════════════════════════════════════════════════════════
# set_verify — 슬롯 대여 행의 검증 값(`verify`) 쓰기·지우기 (T-1069)
# flock(_lease_lock) + atomic write(_write_records) · slot 부재 KeyError · 값이 있을 때만 기록.
# ════════════════════════════════════════════════════════════════════════


def _lease_verify(wp, *, slot, repo, verify=None, session="s1", state="leased"):
    """verify 를 실은 Lease 미리 넣기 헬퍼."""
    return worktree_records.Lease(slot=slot, repo=repo, session=session,
                    started="t", state=state, verify=verify)


def test_set_verify_writes_rendered_value(wp):
    """set_verify 는 render 결과를 대여 행에 쓰고 갱신된 Lease 를 돌려준다(기록 파일 왕복)."""
    _seed(wp, _lease_verify(wp, slot="work/A_1", repo="A"))
    value = verify_rules.parse("command :  make test  ", layer="slot")
    updated = worktree_pool.set_verify(pm_paths.home_at(wp.REPO), "work/A_1", value)
    assert updated.verify == "command: make test"
    raw = json.loads(pm_paths.leases_file(pm_paths.home_at(wp.REPO)).read_text(encoding="utf-8"))
    row = next(r for r in raw["leases"] if r["slot"] == "work/A_1")
    assert row["verify"] == "command: make test"


def test_set_verify_none_removes_the_field(wp):
    """None 은 값을 지운다 — 기록 행에 `verify` 키가 남지 않는다."""
    _seed(wp, _lease_verify(wp, slot="work/A_1", repo="A", verify="none"))
    updated = worktree_pool.set_verify(pm_paths.home_at(wp.REPO), "work/A_1", None)
    assert updated.verify is None
    raw = json.loads(pm_paths.leases_file(pm_paths.home_at(wp.REPO)).read_text(encoding="utf-8"))
    assert "verify" not in next(r for r in raw["leases"] if r["slot"] == "work/A_1")


def test_set_verify_leaves_other_slots_untouched(wp):
    """다른 슬롯의 verify 는 그대로다."""
    _seed(
        wp,
        _lease_verify(wp, slot="work/A_1", repo="A"),
        _lease_verify(wp, slot="work/A_2", repo="A", verify="command: b"),
    )
    worktree_pool.set_verify(pm_paths.home_at(wp.REPO), "work/A_1", verify_rules.VerifyValue("none"))
    by_slot = {l.slot: l.verify for l in pool_store.list_leases(pm_paths.home_at(wp.REPO))}
    assert by_slot == {"work/A_1": "none", "work/A_2": "command: b"}


def test_set_verify_missing_slot_raises_keyerror(wp):
    """기록에 슬롯이 없으면 KeyError."""
    _seed(wp, _lease_verify(wp, slot="work/A_1", repo="A"))
    with pytest.raises(KeyError):
        worktree_pool.set_verify(pm_paths.home_at(wp.REPO), "work/Z_9", verify_rules.VerifyValue("none"))


def test_set_verify_empty_records_raises_keyerror(wp):
    """빈 기록(슬롯 0)에서도 KeyError."""
    with pytest.raises(KeyError):
        worktree_pool.set_verify(pm_paths.home_at(wp.REPO), "work/A_1", verify_rules.VerifyValue("none"))


def test_lease_reads_verify_as_attribute_not_extra():
    """from_dict 는 verify 를 속성으로 읽고 extra 에 넣지 않는다. 값이 없으면 to_dict 에 키가 없다."""
    row = {"slot": "work/A_1", "repo": "A", "session": "", "started": "t", "state": "idle",
           "verify": "command: make"}
    lease = worktree_records.Lease.from_dict(row)
    assert lease.verify == "command: make"
    assert "verify" not in lease.extra
    assert lease.to_dict() == row
    del row["verify"]
    bare = worktree_records.Lease.from_dict(row)
    assert bare.verify is None
    assert "verify" not in bare.to_dict()


# ════════════════════════════════════════════════════════════════════════
# _default_session — lease_store.session_name 과 같은 방식 count-based 유도 (ADR-0040 D1·T-0073)
# env > lease 기록 leased 1개면 그 session(단일-lease 유도) > <host>-<pid>. per-clone
# local.conf `session=` 층은 T-0779 가 폐지했다. board 와 tail 만
# 다르다 — 여기는 lease *취득*의 국소 임시 명명이라 미해소를 <host>-<pid> 로 대체한다
# (host-pid 는 세션-귀속 아닌 국소 용처에만 잔존·ADR-0040). 저장측(이 모듈)과 매칭측
# (lease_store.session_name)이 어긋나면 슬롯 대여 행 매칭이 미스된다(T-0066 must-fix).
# ════════════════════════════════════════════════════════════════════════

def _write_local_conf(proj, text):
    (proj / ".project_manager" / "local.conf").write_text(text, encoding="utf-8")


def test_default_session_prefers_pm_env(wp, proj, monkeypatch):
    """`$PM_SESSION_NAME` 가 최우선 — alias·lease 무시 (T-0073)."""
    monkeypatch.setenv("PM_SESSION_NAME", "from-pm-env")
    monkeypatch.setenv("CLAUDE_SESSION_NAME", "from-alias")
    _write_local_conf(proj, "session=from-conf\n")
    assert lease_store._default_session(pm_paths.home_at(wp.REPO)) == "from-pm-env"


def test_default_session_claude_env_is_alias(wp, proj, monkeypatch):
    """`$CLAUDE_SESSION_NAME` 단독 → deprecated alias 로 조용히 동작 (T-0073 back-compat).

    `PM_SESSION_NAME` 미설정·구 변수만 설정된 기존 환경(dogfooding·채택자)이 깨지지
    않아야 한다 — alias 우선순위 2번, lease 유도보다 우선.
    """
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.setenv("CLAUDE_SESSION_NAME", "from-alias")
    _write_local_conf(proj, "session=from-conf\n")
    assert lease_store._default_session(pm_paths.home_at(wp.REPO)) == "from-alias"


def test_default_session_pm_wins_over_claude(wp, proj, monkeypatch):
    """둘 다 설정 시 `PM_SESSION_NAME` 승 (T-0073 마이그레이션 중 명시 우선)."""
    monkeypatch.setenv("PM_SESSION_NAME", "new")
    monkeypatch.setenv("CLAUDE_SESSION_NAME", "old")
    assert lease_store._default_session(pm_paths.home_at(wp.REPO)) == "new"


def test_default_session_ignores_local_conf_session(wp, proj, monkeypatch):
    """env·lease 없음 + local.conf `session=foo` → `<host>-<pid>` (대체 폐지·board 와 같은 방식).

    저장측(이 모듈)이 conf 를 읽고 매칭측(board)이 안 읽으면 그 자체가 미스이므로, 두 모듈이
    같이 그 층을 버린다(T-0779). 여기 tail 만 국소 임시 명명으로 남는다.
    """
    import socket
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    _write_local_conf(proj, "session=foo\n")
    assert lease_store._default_session(pm_paths.home_at(wp.REPO)) == f"{socket.gethostname()}-{os.getpid()}"


def test_default_session_single_lease_derives_session(wp, proj, monkeypatch):
    """env·conf 없음·leased 슬롯 1개 → 그 session 유도 (ADR-0040 count-based·board 와 같은 방식)."""
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    _seed(wp, _lease(wp, slot="work/project_manager_1", repo="project_manager",
                     session="project_manager_1", state="leased"))
    assert lease_store._default_session(pm_paths.home_at(wp.REPO)) == "project_manager_1"


def test_default_session_single_lease_wins_over_local_conf(wp, proj, monkeypatch):
    """단일-lease 값과 local.conf 값이 다르면 유도값(lease) 승 (저장 쪽지보다 파생 진실)."""
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    _write_local_conf(proj, "session=stale-conf\n")
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="derived-1", state="leased"))
    assert lease_store._default_session(pm_paths.home_at(wp.REPO)) == "derived-1"


def test_default_session_idle_leases_not_counted(wp, proj, monkeypatch):
    """idle 행은 count 대상 아님 — leased 1개(+idle)면 그 leased session 유도."""
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="live_1", state="leased"),
          _lease(wp, slot="work/A_2", repo="A", session="", state="idle"))
    assert lease_store._default_session(pm_paths.home_at(wp.REPO)) == "live_1"


def test_default_session_two_leases_falls_back_host_pid(wp, proj, monkeypatch):
    """leased ≥2 (모호) → `<host>-<pid>` (board 는 None·여긴 국소 대체).

    host-pid 최종 대체는 세션-귀속 아닌 국소 용처(lease 취득 임시 명명)에만 잔존한다(ADR-0040)
    — lease_store.session_name 은 같은 조건에서 None(surface)/fail-loud(required)로 간다(tail 상이).
    """
    import socket
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    _write_local_conf(proj, "session=some-conf\n")   # 있어도 무시(읽는 층 없음)
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="a_1", state="leased"),
          _lease(wp, slot="work/B_1", repo="B", session="b_1", state="leased"))
    assert lease_store._default_session(pm_paths.home_at(wp.REPO)) == f"{socket.gethostname()}-{os.getpid()}"


def test_default_session_falls_back_to_host_pid(wp, proj, monkeypatch):
    """env(둘 다)·lease 모두 없음 → `<host>-<pid>` (국소 대체 잔존)."""
    import socket
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    # 기록 없음(leased 0)·local.conf 없음.
    assert lease_store._default_session(pm_paths.home_at(wp.REPO)) == f"{socket.gethostname()}-{os.getpid()}"


def test_no_local_conf_session_parser_remains(wp):
    """conf `session=` 자체 파서(`_local_conf_session`)가 모듈에서 사라졌다 (T-0779)."""
    assert not hasattr(wp, "_local_conf_session")


# ════════════════════════════════════════════════════════════════════════
# 단일-등록 유도 (F-002 · 리뷰 라운드 03 PM 재승인 — 공유 술어와 같은 방식으로 연결)
# 격리 실측(F-002 재현)에서 lease_store.session_name()='solo_1' 인데 worktree_pool._default_session()
# ='<host>-<pid>' 로 갈려, bare claim 뒤 무명시 첫 slot 생성이 다른 session 을 저장해 claim 이
# "mine" 필터에서 사라졌다. `_load_board()`(REPO 일치 가드 포함) → `identity_args.
# single_registration_session` 공유 술어로 board 와 동일 유도가 되는지 여기서 고정한다.
# ════════════════════════════════════════════════════════════════════════

def _board_stub(repo_names, *, repo_path):
    """단일-등록 유도 테스트용 board 대역 — `.REPO`(REPO 일치 가드 통과용)·`.registered_repos()`."""
    names = set(repo_names)
    return type("_BoardStub", (), {
        "REPO": repo_path,
        "registered_repos": staticmethod(lambda: names),
    })()


def test_default_session_no_rows_does_not_derive_from_registration(wp, proj, monkeypatch):
    """등록 repo 1개 + 기록 행 0 → 유도 없이 host-pid. 등록은 기록 행이 하는 것이라 "행이 없다"
    에서 세션 이름을 만들지 않는다(그 층을 되살리면 이 단언이 red)."""
    import socket
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)

    assert lease_store._default_session(pm_paths.home_at(wp.REPO)) == f"{socket.gethostname()}-{os.getpid()}"


def test_default_session_single_lease_layer_resolves(wp, proj, monkeypatch):
    """단일-lease 값이 있으면(기록 leased 1행) 그 값이 세션이다(체인 순서 불변)."""
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)

    _seed(wp, _lease(wp, slot="work/other_1", repo="other", session="other_1", state="leased"))
    assert lease_store._default_session(pm_paths.home_at(wp.REPO)) == "other_1"


def test_default_session_two_registered_falls_back_host_pid(wp, proj, monkeypatch):
    import socket
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)

    assert lease_store._default_session(pm_paths.home_at(wp.REPO)) == f"{socket.gethostname()}-{os.getpid()}"


def test_default_session_pool_row_present_falls_back_host_pid_despite_single_registration(
        wp, proj, monkeypatch):
    """역가드: 등록 1개라도 기록에 idle 행이 있으면(풀 보유 상태) 여전히 host-pid 대체."""
    import socket
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)

    _seed(wp, _lease(wp, slot="work/A_2", repo="A", session="", state="idle"))
    assert lease_store._default_session(pm_paths.home_at(wp.REPO)) == f"{socket.gethostname()}-{os.getpid()}"


# ════════════════════════════════════════════════════════════════════════
# 대여 기록 동시쓰기 안전 (자체 파일락) — spawn 워커
# ════════════════════════════════════════════════════════════════════════


def _worker_create(proj_str, idx, ready, go, out_q):
    """각 워커가 고유 repo(R{idx}) 슬롯을 create_slot — 동시 기록 write 안전 검증.

    **준비 단계(모듈 로드·bare 자리 생성)의 실패도 보고한다.** 그 구간에서 그냥 죽으면 부모는
    내용 없는 `queue.Empty` 만 받고 사유를 한 줄도 읽지 못한다 — 판정 불능은 통과가 아니라
    진단 실패다([[guard-must-cover-its-own-surface]]). 준비 실패 시에도 `ready` 를 채워 부모가
    준비 대기에서 멈추지 않고 사유가 실린 결과로 넘어가게 한다.
    """
    try:
        proj = Path(proj_str)
        wp = _load_wp_bound(proj)
        _mk_bare_placeholder(wp, f"R{idx}")  # bare 부재 가드 통과(ADR-0011 §31)
        git = FakeGit()
    except BaseException as e:  # noqa: BLE001
        import traceback
        out_q.put(("EXC", f"워커 준비 단계 실패: {e!r}\n{traceback.format_exc()}"))
        ready.put(idx)
        return
    ready.put(idx)
    go.wait()
    try:
        lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), f"R{idx}", base="main", git_runner=git)
        out_q.put(("OK", lease.slot))
    except BaseException as e:  # noqa: BLE001
        import traceback
        out_q.put(("EXC", f"{e!r}\n{traceback.format_exc()}"))


def _collect_from_workers(source, count, procs, label):
    """자식 큐에서 `count` 개를 받는다 — 못 받으면 자식 상태를 실은 진단으로 실패한다.

    `queue.Empty` 는 "자식이 결과를 못 냈다"만 말하고 왜인지는 말하지 않는다(Windows 실측이
    그 침묵에 막혔다). exitcode·생존 여부를 진단에 실어 "락 대기 데드락"과 "자식이 죽음"을
    부모 쪽에서 바로 가른다.
    """
    received = []
    for _ in range(count):
        try:
            received.append(source.get(timeout=SYNC_TIMEOUT))
        except queue.Empty:
            states = ", ".join(
                f"pid={p.pid} alive={p.is_alive()} exitcode={p.exitcode}" for p in procs)
            raise AssertionError(
                f"{label}: {len(received)}/{count} 만 수신 — 자식 상태: {states} · "
                f"수신분: {received}"
            ) from None
    return received


def test_concurrent_create_slot_no_lost_record_writes(proj):
    """N 워커가 동시에 create_slot(고유 repo) → 모든 엔트리 보존(lost update 0·자체 락).

    대여 기록 read-modify-write 는 자체 _lease_lock(OS 파일락)으로 직렬화된다. 락이 없으면
    동시 write 가 서로의 엔트리를 덮어써 일부 슬롯이 유실된다 → 자체 락으로 전 엔트리 보존.
    """
    n = 4
    ctx = mp.get_context("spawn")  # 부모 monkeypatch 비상속 — 자식이 명시 다시 연결
    ready = ctx.Queue()
    go = ctx.Event()
    out_q = ctx.Queue()
    procs = [ctx.Process(target=_worker_create, args=(str(proj), i, ready, go, out_q))
             for i in range(n)]
    for p in procs:
        p.start()
    try:
        _collect_from_workers(ready, n, procs, "워커 준비 신호")
        go.set()
        results = _collect_from_workers(out_q, n, procs, "워커 결과")
    finally:
        for p in procs:
            if p.is_alive():
                p.terminate()
        for p in procs:
            p.join(timeout=SYNC_TIMEOUT)

    excs = [d for tag, d in results if tag == "EXC"]
    assert not excs, "create_slot 워커 예외:\n" + "\n".join(excs)

    # 모든 워커의 슬롯이 기록에 보존됐는지(lost update 0).
    wp = _load_wp_bound(proj)
    slots = {l.slot for l in pool_store.list_leases(pm_paths.home_at(wp.REPO))}
    expected = {f"work/R{i}_1" for i in range(n)}
    assert slots == expected, f"lost record writes: {expected - slots}"


# 대역이 fd 대신 돌려주는 가짜 OS 핸들의 기준값 — fd 와 구분돼야 "핸들로 변환해 넘긴다"를
# 판정할 수 있다.
_FAKE_OS_HANDLE_BASE = 9000


def test_lease_lock_burns_the_windows_branch_through_the_real_consumer(
    wp, proj, monkeypatch,
):
    """대여 기록 락이 **Windows 분기**를 지나는지 POSIX 개발기에서 태운다 (T-0725).

    공용 잠금 함수 단위 회귀(`tests/test_file_lock_windows_branch.py`)는 분기 자체를 고정하고, 이 케이스는
    *소비자* 경로가 그 분기에 실제로 닿는지를 고정한다 — 기록 op 가 락을 우회하면 공용 잠금 함수가 아무리
    옳아도 멀티-PM 환경에서 lost update 가 난다. 주입이 no-op 이면 아무것도 시험되지 않으므로
    대역 호출 여부를 먼저 단언한다.
    """
    lock_module = fs
    acquired: list[tuple[int, int, int]] = []
    released: list[tuple[int, int]] = []
    api = lock_module.WindowsLockApi(
        lambda fd: _FAKE_OS_HANDLE_BASE + fd,
        lambda handle, flags, length: acquired.append((handle, flags, length)) or 0,
        lambda handle, length: released.append((handle, length)) or 0,
    )
    monkeypatch.setattr(
        lock_module, "lock_backend", lambda: lock_module.WINDOWS_LOCK_BACKEND)
    monkeypatch.setattr(lock_module, "_windows_lock_api", lambda: api)

    _mk_bare_placeholder(wp, "W")
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "W", base="main", git_runner=FakeGit())

    assert acquired, "주입이 no-op — 기록 락이 Windows 분기를 지나지 않았다"
    assert len(acquired) == len(released), "획득/해제 짝이 안 맞는다(락 누수)"
    assert {flags for _handle, flags, _length in acquired} == {
        lock_module.LOCKFILE_EXCLUSIVE_LOCK
    }, "배타·블로킹(FAIL_IMMEDIATELY 없음)이 아닌 플래그로 기록 락을 걸었다"
    assert {length for _handle, _flags, length in acquired} == {
        lock_module.LOCK_REGION_BYTES
    }
    assert all(handle >= _FAKE_OS_HANDLE_BASE for handle, _flags, _length in acquired), \
        "fd 를 OS 핸들로 변환하지 않고 원시 호출에 넘겼다"
    assert lease.slot in {l.slot for l in pool_store.list_leases(pm_paths.home_at(wp.REPO))}


# ════════════════════════════════════════════════════════════════════════
# 실 git 통합 (hermetic·임시 git repo) — DI 교체 지점 미주입·실 git 경로
# ════════════════════════════════════════════════════════════════════════

_GIT = shutil.which("git")
_git_required = pytest.mark.skipif(_GIT is None, reason="git 바이너리 없음")


class GitCommandError(subprocess.CalledProcessError):
    """실 git 헬퍼의 실패 — 명령 출력(stdout·stderr)을 진단 본문에 싣는다.

    `subprocess.run(check=True)` 가 던지는 기본 `CalledProcessError` 는 캡처한 출력을 속성으로만
    들고 있고 `str()` 에는 rc 와 명령줄만 넣는다. 그래서 실 git e2e 가 rc≠0 로 죽으면 pytest
    트레이스백에 사유가 한 줄도 안 남아 원인 미상으로 남는다(Windows 보호 push 실측 — 훅이
    거부했는지 push 자체가 실패했는지조차 구분 불가). 여기서 출력을 진단에 실어 그 침묵을 닫는다.
    """

    def __str__(self) -> str:
        parts = [super().__str__()]
        for label, stream in (("stdout", self.stdout), ("stderr", self.stderr)):
            text = (stream or "").strip()
            if text:
                parts.append(f"--- git {label} ---\n{text}")
        return "\n".join(parts)


def _seat_on_work_branch(wp, slot: str, parent: str, branch: str = "A_1") -> None:
    """시험 준비 — 브랜치 없이 만든 슬롯을 작업 브랜치 `branch`(부모=`parent`·갈라진 커밋=현재 HEAD)에 앉힌다.

    슬롯 생성은 브랜치를 만들지 않는다(T-1065). 작업 브랜치 위 동작을 보는 시험이 그 전제를 세운다 —
    `git checkout -b` + 부모 기록(`record_branch_parent`) + 대여 기록의 git 상태 재기록."""
    home = pm_paths.home_at(wp.REPO)
    slot_dir = pm_paths.slot_path(home, slot)
    _git(slot_dir, "checkout", "-q", "-b", branch)
    fork = _git(slot_dir, "rev-parse", "HEAD").stdout.strip()
    branch_store.record_branch_parent(branch, parent, fork, git_runner=worktree_git._real_git_runner(slot_dir))
    slot_snapshot.record_git_snapshot(home, slot)


def _git(cwd, *argv, env=None):
    """테스트용 실 git 헬퍼 — 실패는 rc·출력을 실은 `GitCommandError`·UTF-8 캡처."""
    e = _protection_env()
    e = commit_env(e)
    if env:
        e.update(env)
    completed = subprocess.run([_GIT, "-C", str(cwd), *argv], check=False,
                               capture_output=True, text=True, encoding="utf-8",
                               errors="replace", env=e)
    if completed.returncode != 0:
        raise GitCommandError(completed.returncode, completed.args,
                              output=completed.stdout, stderr=completed.stderr)
    return completed


def _init_repo(path):
    """초기 커밋 있는 git repo 를 만든다(worktree add 가 가능하도록)."""
    path.mkdir(parents=True, exist_ok=True)
    _git(path, "init", "-q", "-b", "main")
    (path / "README.md").write_text("seed\n", encoding="utf-8")
    _git(path, "add", "README.md")
    _git(path, "commit", "-q", "-m", "init")
    return path


def _mk_real_bare(wp, repo: str, tmp_path: Path, *, marker: str = "FAMILY") -> Path:
    """실 bare repo `.repos/<repo>.git` 를 만든다 — `pm-config repo add` 가 만든 것과 같은 방식.

    family repo origin(고유 marker 파일 커밋) → `git clone --bare` 로 `.repos/<repo>.git`
    (ADR-0011 §31·T-0061 규약). 슬롯이 *family repo 내용*(multi-PM이 아닌)을 체크아웃하는지
    검증할 수 있게 multi-PM README 와 구별되는 marker 파일을 둔다.
    """
    origin = _init_repo(tmp_path / f"{repo}-origin")
    (origin / "FAMILY_MARKER.txt").write_text(f"{marker}:{repo}\n", encoding="utf-8")
    _git(origin, "add", "FAMILY_MARKER.txt")
    _git(origin, "commit", "-q", "-m", f"family {repo}")
    bare = pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), repo)
    bare.parent.mkdir(parents=True, exist_ok=True)
    _git(tmp_path, "clone", "--bare", "-q", str(origin), str(bare))
    return bare


@_git_required
def test_real_git_helper_failure_carries_command_output(tmp_path):
    """실 git 헬퍼가 실패하면 그 git 의 stdout/stderr 를 진단 본문에 싣는다 (T-0721).

    옛 헬퍼는 `check=True` 가 던지는 기본 `CalledProcessError` 를 그대로 올려 rc 와 명령줄만
    남겼다 — 실 git e2e 가 rc≠0 로 죽었을 때 훅이 막은 것인지 push 자체가 실패한 것인지조차
    구분할 수 없어 Windows 실패가 원인 미상으로 이월됐다. 사유 문구가 아니라 **그때 캡처한
    stderr 가 진단에 포함되는지**를 단언한다(로케일 무관·값 대조)."""
    repo = _init_repo(tmp_path / "diagnosis")

    with pytest.raises(subprocess.CalledProcessError) as caught:
        _git(repo, "rev-parse", "--verify", "no-such-ref-for-diagnosis")

    captured = (caught.value.stderr or "").strip()
    assert captured, "git 이 stderr 를 내지 않아 이 케이스로는 진단 전달을 시험할 수 없다"
    assert captured in str(caught.value), \
        f"실패 진단이 git stderr 를 삼켰다: {str(caught.value)!r}"


@_git_required
def test_real_git_is_valid_bare_requires_head_resolution(wp, tmp_path):
    """실 git — `_is_valid_bare`: 빈 bare(HEAD 미해소)=False · 커밋 있는 bare=True (T-0294·codex must-fix·#3).

    전 검증이 mock(FakeGit/GitFake)이라 codex 가 잡은 실 케이스(is-bare "true" 지만 HEAD 없는 빈
    bare)를 mock 가정이 놓쳤다 — 그 갭을 실 git 로 고정한다. `git init --bare` 는 core.bare=true
    (is-bare "true")지만 objects/HEAD 가 없어 `worktree add` base 로 못 쓴다(실측: `rev-parse
    --verify HEAD` rc128). is-bare 형식만 보던 판정을 HEAD 해소(rc0) 검사가 닫음을 실 git 로 증명.
    비네트워크·짧은 로컬 op(기존 실-git 테스트 관례). sensitivity: HEAD 검사를 빼면 (1) 이 True 로
    뒤집혀 red(빈-bare 통과 회귀 재현).
    """
    # (1) 빈 bare — `git init --bare`(커밋/HEAD 없음) → is-bare "true" 지만 HEAD 미해소 → False.
    empty_bare = tmp_path / "empty.git"
    _git(tmp_path, "init", "--bare", "-q", str(empty_bare))
    assert worktree_git._is_valid_bare(empty_bare, runner=worktree_git._real_git_runner(empty_bare)) is False, \
        "빈 bare(HEAD 미해소)를 유효로 오판(is-bare 형식만 봄·codex must-fix)"
    # (2) 커밋 있는 real repo → `clone --bare` → is-bare "true" + HEAD rc0 → True.
    valid_bare = _mk_real_bare(wp, "A", tmp_path)
    assert worktree_git._is_valid_bare(valid_bare, runner=worktree_git._real_git_runner(valid_bare)) is True, \
        "정상 bare(HEAD 해소)를 broken 오판"


@_git_required
def test_real_git_dev_and_sync_selective(proj, tmp_path):
    """실 git 백스톱 — dev 가 submodule 을 on-branch 로 만들고, sync 는 detached=재동기·dev=skip (T-0277).

    실 superproject + 2 submodule(consume·dev)로: (1) dev 로 dev submodule 을 브랜치화 →
    on-branch 확인, (2) consume submodule 을 pin 과 어긋난 detached 로 만든 뒤 sync → consume 은
    pin 으로 재동기되고 dev(on-branch)는 그대로(skip)임을 검증한다. mock 이 못 잡는 다중 `-C`
    연결·실 `symbolic-ref`/`submodule update` 거동을 백스톱한다.
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)

    # 두 submodule origin(각 2커밋 — pin 을 뒤로 되돌려 detached drift 를 만들 수 있게).
    def _mk_sub_origin(name):
        o = _init_repo(tmp_path / f"{name}-origin")
        (o / "v.txt").write_text("v1\n", encoding="utf-8")
        _git(o, "add", "v.txt"); _git(o, "commit", "-q", "-m", "v1")
        c1 = _git(o, "rev-parse", "HEAD").stdout.strip()
        (o / "v.txt").write_text("v2\n", encoding="utf-8")
        _git(o, "add", "v.txt"); _git(o, "commit", "-q", "-m", "v2")
        return o, c1

    consume_origin, consume_c1 = _mk_sub_origin("consume")
    dev_origin, _dev_c1 = _mk_sub_origin("dev")

    # superproject 슬롯(실 git·submodule 은 로컬 file:// origin·-c protocol.file.allow=always).
    slot = proj / "work" / "A_1"
    slot.mkdir(parents=True, exist_ok=True)
    _git(slot, "init", "-q", "-b", "main")
    (slot / "README.md").write_text("super\n", encoding="utf-8")
    _git(slot, "add", "README.md"); _git(slot, "commit", "-q", "-m", "super init")
    allow = ["-c", "protocol.file.allow=always"]
    _git(slot, *allow, "submodule", "add", str(consume_origin), "vendor/consume")
    _git(slot, *allow, "submodule", "add", str(dev_origin), "libs/dev")
    _git(slot, "commit", "-q", "-m", "add submodules")

    # (1) dev — libs/dev 를 dev 브랜치로 지정 → on-branch.
    rc, _out = branch_checkout.dev(pm_paths.home_at(wp.REPO), "work/A_1", "libs/dev", "mywork")
    assert rc == 0
    dev_head = _git(slot / "libs" / "dev", "symbolic-ref", "--short", "HEAD").stdout.strip()
    assert dev_head == "mywork", f"dev submodule on-branch 아님: {dev_head!r}"

    # consume 을 pin 과 어긋난 detached 로 — 워킹트리를 c1(구 커밋)으로 checkout(detached).
    _git(slot / "vendor" / "consume", "checkout", "-q", consume_c1)
    assert _git(slot / "vendor" / "consume", "rev-parse", "HEAD").stdout.strip() == consume_c1

    # (2) sync — consume(detached)은 pin(v2)으로 재동기·dev(on-branch)는 skip(mywork 유지).
    branch_checkout.sync(pm_paths.home_at(wp.REPO), "work/A_1")
    consume_after = _git(slot / "vendor" / "consume", "rev-parse", "HEAD").stdout.strip()
    assert consume_after != consume_c1, "detached consume 이 pin 으로 재동기 안 됨(sync 실패)"
    dev_after = _git(slot / "libs" / "dev", "symbolic-ref", "--short", "HEAD").stdout.strip()
    assert dev_after == "mywork", "on-branch dev submodule 이 sync 로 낚아채임(skip 실패)"


@_git_required
def test_real_git_dev_existing_branch_switches(proj, tmp_path):
    """실 git 백스톱 — dev 가 *이미 존재하는* submodule 브랜치엔 `-b` 실패 후 plain checkout 전환 (대체 정밀화·T-0277).

    submodule 에 브랜치 b1·b2 를 만든 뒤 b1 로 다시 dev — `checkout -b b1` 이 실 git 에서 rc≠0
    (already exists)이고 `show-ref refs/heads/b1` rc0(존재)이라 plain `checkout b1` 로 전환된다.
    mock-only 이던 대체 경로를 실 git 으로 백스톱한다(reviewer suggestion).
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)

    sub_origin = _init_repo(tmp_path / "sub-origin")
    (sub_origin / "v.txt").write_text("v1\n", encoding="utf-8")
    _git(sub_origin, "add", "v.txt"); _git(sub_origin, "commit", "-q", "-m", "v1")

    slot = proj / "work" / "A_1"
    slot.mkdir(parents=True, exist_ok=True)
    _git(slot, "init", "-q", "-b", "main")
    (slot / "README.md").write_text("super\n", encoding="utf-8")
    _git(slot, "add", "README.md"); _git(slot, "commit", "-q", "-m", "super init")
    _git(slot, "-c", "protocol.file.allow=always", "submodule", "add",
         str(sub_origin), "vendor/sub")
    _git(slot, "commit", "-q", "-m", "add submodule")

    # b1·b2 생성(각각 on-branch 로 전이) → 현재 b2.
    assert branch_checkout.dev(pm_paths.home_at(wp.REPO), "work/A_1", "vendor/sub", "b1")[0] == 0
    assert branch_checkout.dev(pm_paths.home_at(wp.REPO), "work/A_1", "vendor/sub", "b2")[0] == 0
    assert _git(slot / "vendor" / "sub", "symbolic-ref", "--short", "HEAD").stdout.strip() == "b2"

    # b1 은 이미 존재 → `-b` 실패·show-ref 존재확인 후 plain checkout 전환.
    rc, _out = branch_checkout.dev(pm_paths.home_at(wp.REPO), "work/A_1", "vendor/sub", "b1")
    assert rc == 0, "기존 브랜치 전환 대체가 실패(rc≠0)"
    head = _git(slot / "vendor" / "sub", "symbolic-ref", "--short", "HEAD").stdout.strip()
    assert head == "b1", f"기존 브랜치로 전환 안 됨: {head!r}"


@_git_required
def test_real_git_create_slot_branch_checkout_and_release(proj, tmp_path):
    """실 git — create_slot 이 `.repos/<repo>.git` bare 컨텍스트로 슬롯 생성·branch checkout·반납.

    family bare(`.repos/A.git`)를 실제로 만들고(ADR-0011 §31), create_slot 이 그 bare 의
    worktree 로 work/A_1 을 실제 만든다 — 폴더 존재·HEAD 가 브랜치 없음(T-1065)·**family 내용
    (multi-PM 아님)** 체크아웃·반납 후 idle 을 검증.
    """
    _init_repo(proj)  # proj = REPO(multi-PM) — bare 가 따로라 multi-PM은 worktree base 가 아님
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)  # .repos/A.git bare = worktree base

    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=False)
    assert lease.slot == "work/A_1"
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")
    assert slot_dir.is_dir(), "worktree 폴더가 실제로 안 생김"

    # 그 worktree 는 브랜치 없이 시작한다(슬롯 이름 브랜치를 만들지 않는다).
    head = _git(slot_dir, "rev-parse", "--abbrev-ref", "HEAD").stdout.strip()
    assert head == "HEAD", f"worktree HEAD branch={head!r}"

    # 슬롯이 *family repo*(bare) 내용을 체크아웃했는지 — multi-PM이 아닌 family marker 가 보여야 한다.
    marker = slot_dir / "FAMILY_MARKER.txt"
    assert marker.exists(), "슬롯이 family bare 의 worktree 가 아님(multi-PM 대체·ADR-0011 §31 위반)"
    assert marker.read_text(encoding="utf-8") == "FAMILY:A\n"

    # 슬롯 = work/A_1 (브랜치 폴더명에 안 박힘·ADR-0013).
    assert slot_dir.name == "A_1"

    # 그 worktree 의 .git 원이 family bare 인지(공유 .git 원 = .repos/A.git·ADR-0011 §31).
    common = _git(slot_dir, "rev-parse", "--git-common-dir").stdout.strip()
    assert Path(common).resolve() == pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A").resolve(), \
        f"worktree 공유 .git 원이 family bare 가 아님: {common!r}"

    # clean 반납 → idle.
    released = worktree_pool.release(pm_paths.home_at(wp.REPO), "work/A_1")
    assert released.state == "idle"


@_git_required
def test_real_git_list_git_worktrees_and_reconcile(proj, tmp_path):
    """실 git 백스톱 — list_git_worktrees porcelain 파싱 + reconcile orphan/stale (T-0295).

    porcelain 파싱은 mock 이 포맷을 틀리게 인코딩할 수 있는 파서라 실 git 출력으로 백스톱한다.
    실 bare + 실 `worktree add` 로: (1) list_git_worktrees 가 슬롯을 branch 와 함께 열거(bare 원은
    slot=None), (2) 기록만 비우면 그 worktree 를 orphan 으로, (3) worktree 를 실제 remove 하고
    기록만 남기면 stale 로 reconcile 이 잡는지 검증한다.
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=False)
    assert lease.slot == "work/A_1"
    _seat_on_work_branch(wp, lease.slot, "main")

    # (1) list_git_worktrees — 슬롯 worktree 를 branch 와 함께 열거(bare 원은 slot=None).
    wts = worktree_git.list_git_worktrees(pm_paths.home_at(wp.REPO), "A")
    by_slot = {w.slot: w for w in wts if w.slot}
    assert "work/A_1" in by_slot, f"실 worktree 가 열거 안 됨: {[w.path for w in wts]!r}"
    assert by_slot["work/A_1"].branch == "A_1"
    assert by_slot["work/A_1"].bare is False
    assert any(w.bare and w.slot is None for w in wts), "bare 원 엔트리(slot=None) 누락"

    # (2) 기록만 비우면(worktree 는 disk 에 남음) → orphan.
    _seed(wp)   # 빈 기록
    recon = worktree_pool.reconcile_worktrees(pm_paths.home_at(wp.REPO))
    assert {w.slot for w in recon.orphans} == {"work/A_1"}, "disk worktree·기록 없음이 orphan 미판정"
    assert recon.stale == []

    # (3) worktree 를 실제 remove(disk+등록 정리) 후 기록만 남김 → stale.
    worktree_git._rollback_worktree(pm_paths.home_at(wp.REPO), "A", pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1"))   # git worktree remove --force
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", state="idle"))
    recon2 = worktree_pool.reconcile_worktrees(pm_paths.home_at(wp.REPO))
    assert {l.slot for l in recon2.stale} == {"work/A_1"}, "기록만 남고 worktree 없음이 stale 미판정"
    assert recon2.orphans == []


@_git_required
def test_real_git_switch_refuses_branch_checked_out_by_other_worktree(proj, tmp_path, capsys):
    """실 git 두 worktree — CLI `switch` 진입점이 타 worktree 점유 브랜치 전환을 rc 1·부작용 0 으로 거부.

    구 프리미티브(`-B` 대체)는 plain checkout 이 타 worktree 점유로 rc 128 이면 무조건 `-B` 로
    재시도해 그 브랜치 ref 를 이 슬롯 HEAD 로 리셋했다(idle 슬롯에 통합 브랜치 `switch` 를 연속
    실행하면 브랜치가 되감기는 실사고 클래스). holder(A_1)에 커밋을 하나 더해 holder tip 을
    caller(A_2) HEAD 와 다른 커밋으로 갈라놓는다 — 갈라놓지 않으면 둘 다 같은 bare 초기 커밋을
    가리켜, 리셋 회귀가 나도 holder tip 이 우연히 그 값 그대로라 before==after 검사가 공허해진다.
    실제 CLI 진입점 `wp.main(["switch", ...])` 로 rc 1 · holder tip · caller HEAD · 기록 파일
    바이트가 모두 불변인지 백스톱한다(선-검사 `checked-out-elsewhere`(진단) + 프리미티브 plain
    checkout 고정(불변식1) 두 층).
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)

    holder = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=False)
    other = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=False)
    assert holder.slot == "work/A_1" and other.slot == "work/A_2"
    _seat_on_work_branch(wp, holder.slot, "main")
    _seat_on_work_branch(wp, other.slot, "main", branch="A_2")

    # holder 에 커밋 1개를 더해 holder tip 을 caller HEAD 와 다른 커밋으로 만든다(검사 공허화 방지).
    holder_path = pm_paths.slot_path(pm_paths.home_at(wp.REPO), holder.slot)
    (holder_path / "advance.txt").write_text("holder advance\n", encoding="utf-8")
    _git(holder_path, "add", "advance.txt")
    _git(holder_path, "commit", "-q", "-m", "holder advance")

    other_path = pm_paths.slot_path(pm_paths.home_at(wp.REPO), other.slot)
    before_holder_sha = _git(holder_path, "rev-parse", "A_1").stdout.strip()
    before_caller_sha = _git(other_path, "rev-parse", "HEAD").stdout.strip()
    assert before_holder_sha != before_caller_sha, \
        "holder tip 과 caller HEAD 가 갈라지지 않음(before==after 검사가 공허해짐)"
    before_records = wp.LEASES_FILE.read_bytes()

    rc = wp.main(["switch", other.slot, "A_1"])
    err = capsys.readouterr().err

    assert rc == 1, f"CLI 진입점 wp.main(['switch', ...]) 이 rc 1 을 내지 않음(rc={rc})"
    assert "다른 worktree 가 이미 checkout 중인" in err, \
        f"checked-out-elsewhere 사유가 stderr 에 안 실림: {err!r}"
    assert "A_1" in err, f"보유 worktree 경로가 stderr 에 안 실림: {err!r}"

    # 보유 브랜치 ref 불변(리셋 0).
    after_holder_sha = _git(holder_path, "rev-parse", "A_1").stdout.strip()
    assert after_holder_sha == before_holder_sha, "타 worktree 보유 브랜치 ref 가 움직임(리셋 회귀)"

    # 피해(호출) 슬롯도 전환 시도 없이 원래 브랜치·HEAD 그대로(부작용 0).
    after_caller_sha = _git(other_path, "rev-parse", "HEAD").stdout.strip()
    assert after_caller_sha == before_caller_sha, "피해 슬롯 HEAD 가 움직임(부작용 0 위반)"
    other_head = _git(other_path, "symbolic-ref", "--short", "HEAD").stdout.strip()
    assert other_head == "A_2", "피해 슬롯이 실제로 전환됨(부작용 0 위반)"

    # 기록도 바이트 단위로 불변(선-검사 거부는 재기록을 하지 않는다).
    after_records = wp.LEASES_FILE.read_bytes()
    assert after_records == before_records, "기록 파일이 바이트 단위로 바뀜(재기록이 실행됨=부작용)"


@_git_required
def test_real_git_create_slot_base_starts_detached_at_base(proj, tmp_path):
    """실 git — create_slot(base=develop) 이 슬롯을 *develop tip 에서* 브랜치 없이 시작한다 (T-0075·T-1065).

    family origin 에 `develop` 브랜치(main 보다 앞선 고유 커밋·DEV_ONLY 파일)를 만들고 bare
    로 clone 한다. create_slot(base="develop") 후 슬롯 HEAD 는 브랜치가 없고(detached) develop tip
    이며 develop-only 커밋이 슬롯에 보인다.
    base 가 무시되면(bare HEAD=main) DEV_ONLY 가 안 보이고 HEAD 가 main 일 것 → 회귀 포착.
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)

    # family origin: main + develop(앞선 고유 커밋).
    origin = _init_repo(tmp_path / "A-origin")
    (origin / "FAMILY_MARKER.txt").write_text("FAMILY:A\n", encoding="utf-8")
    _git(origin, "add", "FAMILY_MARKER.txt")
    _git(origin, "commit", "-q", "-m", "family A main")
    _git(origin, "checkout", "-q", "-b", "develop")
    (origin / "DEV_ONLY.txt").write_text("on develop\n", encoding="utf-8")
    _git(origin, "add", "DEV_ONLY.txt")
    _git(origin, "commit", "-q", "-m", "develop-only commit")
    develop_tip = _git(origin, "rev-parse", "develop").stdout.strip()
    _git(origin, "checkout", "-q", "main")   # origin HEAD = main(develop 아님)
    bare = pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")
    bare.parent.mkdir(parents=True, exist_ok=True)
    _git(tmp_path, "clone", "--bare", "-q", str(origin), str(bare))

    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="develop", init_submodules=False)
    assert lease.slot == "work/A_1"
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")

    # 브랜치 없는 슬롯 — HEAD 는 브랜치를 가리키지 않는다.
    head = _git(slot_dir, "rev-parse", "--abbrev-ref", "HEAD").stdout.strip()
    assert head == "HEAD", f"슬롯이 브랜치 {head!r} 위에 있다(브랜치 없이 시작해야)"

    # develop tip 에서 시작.
    assert _git(slot_dir, "rev-parse", "HEAD").stdout.strip() == develop_tip
    # develop-only 파일이 슬롯에 보인다(bare HEAD=main 이면 안 보임 → base 무시 회귀 포착).
    assert (slot_dir / "DEV_ONLY.txt").exists(), \
        "develop-only 파일이 슬롯에 없음 — base=develop 이 무시되고 main(bare HEAD)에서 땄다"


@_git_required
def test_real_git_create_slot_base_derives_from_origin_when_advanced(proj, tmp_path):
    """실 git — origin 이 clone 이후 앞서면 create_slot(base=) 이 *origin 최신*에서 슬롯을 시작한다 (T-0274).

    T-0152 refspec 은 origin/* 만 갱신하고 로컬 `refs/heads/<base>` 는 clone 시점 동결이라,
    로컬 base 에서 파면 슬롯이 stale 하게 시작한다. 이 테스트는 clone 후 origin develop 을
    앞서게(origin-only 커밋 D2) 만들고, create_slot 이 fetch 로 origin/develop 을 D2 로 갱신한 뒤
    거기서 슬롯을 파 — 슬롯 HEAD == origin develop tip 이고 origin-only 파일이 보이는지 고정한다
    (동결 로컬 develop=D1 에서 팠다면 D2 커밋/파일이 안 보임 → 회귀 포착).
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)

    # family origin: main + develop(초기 커밋 D1).
    origin = _init_repo(tmp_path / "A-origin")
    _git(origin, "checkout", "-q", "-b", "develop")
    (origin / "DEV1.txt").write_text("d1\n", encoding="utf-8")
    _git(origin, "add", "DEV1.txt")
    _git(origin, "commit", "-q", "-m", "develop D1")
    _git(origin, "checkout", "-q", "main")   # origin HEAD = main

    # bare = clone --bare + refspec 보정(T-0152 와 같은 방식) + fetch → origin/develop = D1(로컬도 D1 동결).
    bare = pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")
    bare.parent.mkdir(parents=True, exist_ok=True)
    _git(tmp_path, "clone", "--bare", "-q", str(origin), str(bare))
    _git(bare, "config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*")
    _git(bare, "fetch", "-q", "origin")

    # origin develop 앞서기 — D2(origin-only 커밋). bare 로컬 refs/heads/develop 는 D1 동결 유지.
    _git(origin, "checkout", "-q", "develop")
    (origin / "DEV2.txt").write_text("d2\n", encoding="utf-8")
    _git(origin, "add", "DEV2.txt")
    _git(origin, "commit", "-q", "-m", "develop D2 (origin-only)")
    develop_tip = _git(origin, "rev-parse", "develop").stdout.strip()
    # 전제 확인 — 갱신 전 bare 로컬 refs/heads/develop 는 아직 D2 가 아니다(동결).
    local_frozen = _git(bare, "rev-parse", "refs/heads/develop").stdout.strip()
    assert local_frozen != develop_tip, "전제 위반 — 로컬 develop 이 이미 origin tip"

    # create_slot(base=develop) — fetch 로 origin/develop→D2 갱신 후 거기서 슬롯 파생.
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="develop", init_submodules=False)
    assert lease.slot == "work/A_1"
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")

    # 슬롯 HEAD == origin develop tip(D2) — 동결 로컬(D1) 이 아니다.
    slot_head = _git(slot_dir, "rev-parse", "HEAD").stdout.strip()
    assert slot_head == develop_tip, \
        f"슬롯이 origin 최신(D2)에서 안 시작: HEAD={slot_head!r} origin_tip={develop_tip!r} frozen={local_frozen!r}"
    # origin-only 커밋의 파일이 슬롯에 보인다(동결 로컬 D1엔 없음).
    assert (slot_dir / "DEV2.txt").exists(), \
        "origin-only 파일 DEV2 가 슬롯에 없음 — 동결 로컬 develop(D1)에서 팠다(T-0274 회귀)"


@_git_required
def test_real_git_create_slot_makes_no_branch(proj, tmp_path):
    """실 git — 작업 슬롯 생성은 공용 저장소에 브랜치와 `branch.*` 설정을 만들지 않는다 (T-1065 불변식 1).

    슬롯 HEAD 는 브랜치가 없고(`symbolic-ref HEAD` rc≠0) `origin/main` 끝 커밋이다. `refs/heads/A_*` 는 0개이고
    `branch.` 설정 줄 수는 생성 전과 같다(`autoSetupMerge=true` 여도 만들 브랜치가 없다). 옛 엔진은 여기서
    `A_1` 브랜치와 `branch.A_1.pm-parent`·`pm-fork` 를 만들었다.
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    origin = _init_repo(tmp_path / "A-origin")
    bare = pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")
    bare.parent.mkdir(parents=True, exist_ok=True)
    _git(tmp_path, "clone", "--bare", "-q", str(origin), str(bare))
    _git(bare, "config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*")
    _git(bare, "fetch", "-q", "origin")
    _git(bare, "config", "branch.autoSetupMerge", "true")
    config_before = _branch_config_lines(bare)

    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=False)

    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)
    assert lease.slot == "work/A_1"
    assert subprocess.run([_GIT, "-C", str(slot_dir), "symbolic-ref", "-q", "HEAD"],
                          capture_output=True).returncode != 0
    assert _git(slot_dir, "rev-parse", "HEAD").stdout.strip() == \
        _git(bare, "rev-parse", "refs/remotes/origin/main").stdout.strip()
    assert _git(bare, "for-each-ref", "--format=%(refname:short)", "refs/heads/A_*").stdout.strip() == ""
    assert _branch_config_lines(bare) == config_before


@_git_required
def test_real_git_create_slot_failure_leaves_no_branch(proj, tmp_path):
    """실 git — 생성이 하위 모듈 초기화에서 실패해 되돌린 뒤 공용 저장소에 브랜치·`branch.*` 설정이 0개이고,
    재시도의 실패 사유는 원래 원인(`submodule init failed`)이다 (T-1065 불변식 1·둘째 도달 경로).

    옛 엔진은 되돌리기가 작업 폴더만 지워 `A_1` 브랜치와 `branch.A_1.pm-parent`·`pm-fork` 가 남았고,
    재시도가 "슬롯 전용 브랜치가 이미 존재" 로 막혔다(원래 원인이 가려짐)."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    origin = _init_repo(tmp_path / "A-origin")
    head = _git(origin, "rev-parse", "HEAD").stdout.strip()
    missing = tmp_path / "missing-sub-origin"
    (origin / ".gitmodules").write_text(
        f'[submodule "vendor/sub"]\n\tpath = vendor/sub\n\turl = {missing.as_posix()}\n', encoding="utf-8")
    _git(origin, "add", ".gitmodules")
    _git(origin, "update-index", "--add", "--cacheinfo", f"160000,{head},vendor/sub")
    _git(origin, "commit", "-q", "-m", "broken submodule")
    bare = pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")
    bare.parent.mkdir(parents=True, exist_ok=True)
    _git(tmp_path, "clone", "--bare", "-q", str(origin), str(bare))
    config_before = _branch_config_lines(bare)
    home = pm_paths.home_at(wp.REPO)

    for _attempt in range(2):
        with pytest.raises(RuntimeError) as exc:
            worktree_pool.create_slot(home, "A", base="main", init_submodules=True)
        assert "submodule init failed" in str(exc.value)
        assert "이미 존재" not in str(exc.value)
        assert _git(bare, "for-each-ref", "--format=%(refname:short)", "refs/heads/A_*").stdout.strip() == ""
        assert _branch_config_lines(bare) == config_before
        assert not pm_paths.slot_path(home, "work/A_1").exists()
        assert pool_store.list_leases(home) == []


def _branch_config_lines(git_dir: Path) -> "list[str]":
    """공용 저장소의 `branch.*` 설정 줄(없으면 빈 목록)."""
    out = subprocess.run([_GIT, "-C", str(git_dir), "config", "--get-regexp", r"^branch\."],
                         capture_output=True, text=True, encoding="utf-8")
    return sorted(out.stdout.splitlines())


@_git_required
def test_real_git_create_slot_base_fetch_offline_falls_back_to_local(proj, tmp_path):
    """실 git — origin remote 소실(오프라인 시뮬)이면 fetch 실패 후 로컬 `<base>` 대체·슬롯 생성 성공 (T-0274·fail-soft).

    origin repo 를 삭제해 `git fetch origin` 이 실패하게 만들고, create_slot 이 경고 후
    로컬 develop(동결 head)에서 슬롯을 파 — 슬롯이 실제로 생성되고 로컬 develop 내용을 갖는지
    고정한다(네트워크 실패가 슬롯 생성을 막지 않는다).
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)

    origin = _init_repo(tmp_path / "A-origin")
    _git(origin, "checkout", "-q", "-b", "develop")
    (origin / "DEV_LOCAL.txt").write_text("local\n", encoding="utf-8")
    _git(origin, "add", "DEV_LOCAL.txt")
    _git(origin, "commit", "-q", "-m", "develop local")
    _git(origin, "checkout", "-q", "main")
    bare = pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")
    bare.parent.mkdir(parents=True, exist_ok=True)
    _git(tmp_path, "clone", "--bare", "-q", str(origin), str(bare))

    # origin 삭제 → `git fetch origin` 이 실패한다(오프라인/소실 시뮬).
    # git object·packfile 은 read-only 라 맨 rmtree 는 Windows 에서 `[WinError 5]` 로 실패한다 —
    # 엔진 공용 삭제 함수을 그대로 쓴다(속성 해제 후 재시도·못 지우면 loud).
    fs.force_rmtree(origin)

    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="develop", init_submodules=False)
    assert lease.slot == "work/A_1"           # fetch 실패해도 슬롯 생성 계속(fail-soft)
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")
    assert slot_dir.is_dir()
    # 로컬 develop(동결 head)에서 팜 — develop 내용이 보인다.
    assert (slot_dir / "DEV_LOCAL.txt").exists()
    head = _git(slot_dir, "rev-parse", "--abbrev-ref", "HEAD").stdout.strip()
    assert head == "HEAD"                      # 브랜치 없는 슬롯


@_git_required
def test_real_git_create_slot_missing_bare_raises(proj, tmp_path):
    """실 git — `.repos/<repo>.git` bare 가 없으면 BareRepoMissing(multi-PM 루트 worktree 침묵 대체 금지).

    bare 부재 가드(ADR-0011 §31·ADR-0013 fail-soft): bare 없이 create_slot 하면 명시 에러로
    `pm-config repo add` 선행을 안내해야 한다 — multi-PM 루트 worktree 를 조용히 만들면 안 된다.
    """
    _init_repo(proj)  # multi-PM은 git repo 지만 .repos/A.git 은 없음
    wp = _load_wp_bound(proj)
    with pytest.raises(worktree_records.BareRepoMissing):
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=False)
    # 가드가 worktree add 전에 막아 슬롯 폴더도·기록도 안 생김(침묵 대체 0).
    assert not pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1").exists()
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []


@_git_required
def test_real_git_reattach_resume_preserves_dirty(proj, tmp_path):
    """실 git — resume re-alloc 이 같은 슬롯에 재부착하고 dirty 작업이 보존된다(회전 연속성).

    create_slot 후 dirty 파일을 남기고 stale 반납 없이 resume 으로 재부착하면 같은 슬롯이고
    dirty 파일이 그대로 있어야 한다(file-handoff 보다 강한 연속성·ADR-0013 §6-6).
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)

    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=False)
    _seat_on_work_branch(wp, lease.slot, "main")
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)
    # dirty 작업 — 미커밋 파일.
    (slot_dir / "wip.txt").write_text("work in progress\n", encoding="utf-8")

    # 같은 세션 resume(branch A_1) → 같은 슬롯 재부착(dirty 그대로·checkout 은 같은 브랜치라 무해).
    reattached = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", resume="A_1", owner_task="me")
    assert reattached.slot == lease.slot
    assert (slot_dir / "wip.txt").exists(), "dirty 작업이 재부착 후 유실됨"
    assert (slot_dir / "wip.txt").read_text(encoding="utf-8") == "work in progress\n"


@_git_required
def test_real_git_submodule_init_in_new_slot(proj, tmp_path, monkeypatch):
    """실 git — create_slot 이 worktree add 후 submodule 을 init 한다(ADR-0013 §8-4(d)).

    임시 superproject(submodule 포함)를 만들고 worktree 슬롯을 생성하면, `git worktree add`
    는 submodule 을 자동 init 안 하므로 create_slot 이 `submodule update --init --recursive`
    로 채운다 — 슬롯 worktree 의 submodule 작업트리에 파일이 실제로 채워졌는지 검증.

    테스트 픽스처는 *로컬 file:// 경로* submodule 을 쓴다 — git 은 보안상(CVE-2022-39253)
    file 프로토콜 submodule clone 을 기본 차단하므로, GIT_CONFIG_* 환경으로 모든 git 호출에
    `protocol.file.allow=always` 를 주입해 그 차단을 푼다(실 ssh/https submodule 엔 무관한
    테스트-전용 우회 — 엔진 코드는 `-c` 를 안 박아 실전 동작에 영향 0).
    """
    # 모든 git 호출(엔진의 un-injected 실 runner 포함)에 file 프로토콜 허용 주입.
    monkeypatch.setenv("GIT_CONFIG_COUNT", "1")
    monkeypatch.setenv("GIT_CONFIG_KEY_0", "protocol.file.allow")
    monkeypatch.setenv("GIT_CONFIG_VALUE_0", "always")

    # 1) submodule 이 될 별도 repo (한 파일 커밋).
    sub_origin = _init_repo(tmp_path / "sub-origin")
    (sub_origin / "lib.txt").write_text("shared lib\n", encoding="utf-8")
    _git(sub_origin, "add", "lib.txt")
    _git(sub_origin, "commit", "-q", "-m", "lib")

    # 2) family repo origin 에 submodule 추가 + 커밋 → bare clone(.repos/A.git) = worktree base.
    #    (multi-PM이 아니라 family repo 가 submodule 을 갖는다 — ADR-0011 §31·spike §8-4(d) 패밀리
    #    repo *내부* 컴포넌트용 submodule.)
    family_origin = _init_repo(tmp_path / "A-origin")
    _git(family_origin, "submodule", "add", str(sub_origin), "vendor/sub")
    _git(family_origin, "commit", "-q", "-m", "add submodule")
    _init_repo(proj)  # multi-PM도 git repo(전역 일관)지만 worktree base 는 family bare
    wp = _load_wp_bound(proj)
    bare = pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")
    bare.parent.mkdir(parents=True, exist_ok=True)
    _git(tmp_path, "clone", "--bare", "-q", str(family_origin), str(bare))

    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=True)
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)

    # worktree add 만 했다면 vendor/sub 가 비어있다 — create_slot 의 submodule init(슬롯 cwd)
    # 후엔 그 안에 submodule 파일(lib.txt)이 채워져 있어야 한다(family bare 의 worktree 내부).
    sub_file = slot_dir / "vendor" / "sub" / "lib.txt"
    assert sub_file.exists(), "submodule 이 슬롯 worktree 에 init 안 됨(ADR-0013 §8-4(d) 위반)"
    assert sub_file.read_text(encoding="utf-8") == "shared lib\n"


def _allow_file_submodules(monkeypatch):
    """모든 git 호출에 `protocol.file.allow=always` 주입 — file:// submodule clone 차단 해제.

    git 은 보안상(CVE-2022-39253) file 프로토콜 submodule clone 을 기본 차단한다. 실 git
    submodule 테스트 픽스처는 로컬 file:// 경로를 쓰므로 GIT_CONFIG_* 환경으로 그 차단을
    푼다(테스트-전용·엔진 코드는 `-c` 를 안 박아 실전 동작에 영향 0·기존 submodule 테스트와 일치).
    """
    monkeypatch.setenv("GIT_CONFIG_COUNT", "1")
    monkeypatch.setenv("GIT_CONFIG_KEY_0", "protocol.file.allow")
    monkeypatch.setenv("GIT_CONFIG_VALUE_0", "always")


def _mk_family_versioned_submodule(wp, tmp_path):
    """family repo(main→sub v1 pin·feature→sub v2 pin) + bare `.repos/A.git` 를 만든다.

    ADR-0051 selective 재동기 실 git 테스트 공용 픽스처 — submodule origin 에 v1→v2 두 커밋을
    두고 superproject `main` 은 v1, `feature` 는 v2 를 pin 한다. 호출부가 슬롯을 main 에서
    만들고 feature 로 전환하면 detached submodule 은 v2 로 재동기(consume)·on-branch 는
    skip(dev)이어야 한다. 반환: sub_origin 경로(submodule URL — 테스트 존속 필요).
    호출 전제: 이미 `_init_repo(proj)` + `wp = _load_wp_bound(proj)` 수행됨.
    """
    # submodule origin: v1(→ main pin), 이후 v2(→ feature pin).
    sub_origin = _init_repo(tmp_path / "sub-origin")
    (sub_origin / "lib.txt").write_text("v1\n", encoding="utf-8")
    _git(sub_origin, "add", "lib.txt")
    _git(sub_origin, "commit", "-q", "-m", "lib v1")

    # family main: submodule add(현재 sub HEAD=v1 pin) + 커밋.
    family = _init_repo(tmp_path / "A-origin")
    _git(family, "submodule", "add", str(sub_origin), "vendor/sub")
    _git(family, "commit", "-q", "-m", "main pins sub v1")

    # sub-origin 에 v2 추가 → family feature 가 v2 를 pin.
    (sub_origin / "lib.txt").write_text("v2\n", encoding="utf-8")
    _git(sub_origin, "add", "lib.txt")
    _git(sub_origin, "commit", "-q", "-m", "lib v2")
    _git(family, "checkout", "-q", "-b", "feature")
    _git(family / "vendor" / "sub", "fetch", "-q", "origin")
    _git(family / "vendor" / "sub", "checkout", "-q", "origin/main")  # sub 최신(v2)
    _git(family, "add", "vendor/sub")
    _git(family, "commit", "-q", "-m", "feature pins sub v2")
    _git(family, "checkout", "-q", "main")

    bare = pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")
    bare.parent.mkdir(parents=True, exist_ok=True)
    _git(tmp_path, "clone", "--bare", "-q", str(family), str(bare))
    return sub_origin


@_git_required
def test_real_git_resync_detached_submodule_follows_new_branch_pin(proj, tmp_path, monkeypatch):
    """실 git — 브랜치 전환 시 detached(consume) submodule 이 새 브랜치 pin 으로 재동기된다 (ADR-0051).

    슬롯을 main(sub v1 pin)에서 만들면 submodule 은 v1·detached 다. feature(sub v2 pin)로
    `_checkout_required` 전환하면 detached=consume 이라 selective 재동기가 submodule 을 v2 로
    올린다. 재동기 없이 plain checkout 만이면 submodule 워킹트리는 v1 그대로(drift)라 red.
    """
    _allow_file_submodules(monkeypatch)
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_family_versioned_submodule(wp, tmp_path)

    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=True)
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)
    sub_lib = slot_dir / "vendor" / "sub" / "lib.txt"
    assert sub_lib.read_text(encoding="utf-8") == "v1\n", "슬롯 초기 submodule 이 main pin(v1) 아님"

    # feature 로 전환(브랜치 전환 경로) → detached submodule 이 feature pin(v2)로 재동기.
    branch_checkout._checkout_required(pm_paths.home_at(wp.REPO), "work/A_1", "feature")
    assert sub_lib.read_text(encoding="utf-8") == "v2\n", \
        "detached submodule 이 새 브랜치 pin(v2)로 재동기 안 됨(drift·ADR-0051)"


@_git_required
def test_real_git_resync_on_branch_submodule_preserved(proj, tmp_path, monkeypatch):
    """실 git — 브랜치 전환 시 on-branch(dev) submodule 은 skip·작업이 보존된다 (ADR-0051·크럭스 A).

    슬롯 submodule 을 브랜치(devwork)로 전환해 dev 역할로 만든 뒤 superproject 를 feature(sub
    v2 pin)로 바꾼다. on-branch=dev 라 selective 재동기가 skip 하므로 submodule 은 v1·devwork
    그대로 보존된다(전역 submodule.recurse 였다면 detached pin 으로 낚아채 파괴됐을 것).
    """
    _allow_file_submodules(monkeypatch)
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_family_versioned_submodule(wp, tmp_path)

    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=True)
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)
    sub_dir = slot_dir / "vendor" / "sub"
    sub_lib = sub_dir / "lib.txt"
    assert sub_lib.read_text(encoding="utf-8") == "v1\n"

    # submodule 을 브랜치로 전환(dev 역할·on-branch) — 여전히 v1.
    _git(sub_dir, "checkout", "-q", "-b", "devwork")

    # feature 로 전환 → on-branch(dev) submodule 은 skip → v1·devwork 유지.
    branch_checkout._checkout_required(pm_paths.home_at(wp.REPO), "work/A_1", "feature")
    assert sub_lib.read_text(encoding="utf-8") == "v1\n", \
        "on-branch(dev) submodule 이 재동기돼 작업이 파괴됨(크럭스 A·ADR-0051 위반)"
    head = _git(sub_dir, "symbolic-ref", "--short", "HEAD").stdout.strip()
    assert head == "devwork", "dev 브랜치가 detached 로 낚아채짐(재동기 skip 안 됨)"


@_git_required
def test_real_git_resync_on_branch_submodule_preserved_under_recurse_true(proj, tmp_path, monkeypatch):
    """실 git — `submodule.recurse=true` ambient config 여도 on-branch(dev) submodule 보존 (ADR-0051 크럭스 A·codex 리뷰).

    사용자 전역 `~/.gitconfig`(또는 repo config)에 `submodule.recurse=true` 가 있으면 plain
    `git checkout` 이 selective resync *전에* submodule 을 재귀 갱신해 dev 브랜치를 detached pin
    으로 낚아챈다. `_checkout` 이 양 checkout 에 `--no-recurse-submodules` 를 박아 이 ambient
    recurse 를 override → selective resync 가 submodule 상태의 유일 권위가 된다. dev submodule 의
    devwork 브랜치·v1 작업이 보존돼야 한다.

    비공허: `--no-recurse-submodules` 를 빼면 recurse=true 가 dev submodule 을 detached(v2)로
    낚아채 이 단언이 red(크럭스 A 회귀 재현) — mutation 으로 확인.
    """
    _allow_file_submodules(monkeypatch)
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_family_versioned_submodule(wp, tmp_path)

    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=True)
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)
    sub_dir = slot_dir / "vendor" / "sub"
    sub_lib = sub_dir / "lib.txt"
    assert sub_lib.read_text(encoding="utf-8") == "v1\n"

    # ambient `submodule.recurse=true` — 사용자 전역/repo config 재현(슬롯 worktree config 에 설정).
    _git(slot_dir, "config", "submodule.recurse", "true")

    # submodule 을 브랜치로 전환(dev 역할·on-branch) — 여전히 v1.
    _git(sub_dir, "checkout", "-q", "-b", "devwork")

    # feature 로 전환 → recurse=true 여도 `--no-recurse-submodules` 로 checkout 이 submodule 무건드림,
    # selective resync 는 on-branch=dev 를 skip → v1·devwork 보존(recurse=true 낚아챔 차단).
    branch_checkout._checkout_required(pm_paths.home_at(wp.REPO), "work/A_1", "feature")
    assert sub_lib.read_text(encoding="utf-8") == "v1\n", \
        "recurse=true 가 dev submodule 을 detached pin 으로 낚아챔(--no-recurse-submodules 누락·크럭스 A 회귀)"
    head = _git(sub_dir, "symbolic-ref", "--short", "HEAD").stdout.strip()
    assert head == "devwork", "dev 브랜치가 detached 로 낚아채짐(ambient recurse override 실패)"


# ════════════════════════════════════════════════════════════════════════
# T-0070 — submodule 인터랙티브 러너 + 원자적 롤백 + 런너 stderr surface
# 실 Windows multi-PM 파일럿 블로커 3종(submodule clone 600s 타임아웃·댕글링 worktree·
# stderr 유실로 빈 에러). 단위테스트는 git_runner 주입(mock)이라 실 인터랙티브 안 탐.
# ════════════════════════════════════════════════════════════════════════


# ── (1) submodule init = 인터랙티브 러너 (교체 지점·실행 없이) ─────────────────────


def test_create_slot_worktree_add_and_submodule_use_interactive_on_real_path(wp, monkeypatch):
    """git_runner 미주입 실경로면 worktree add(T-0292)·submodule(T-0070) 둘 다 console-visible 러너.

    교체 지점으로 검증 — `_real_git_runner_interactive`/`_real_git_runner` 팩토리를 (cwd, timeout)
    캡처 spy 로 교체해 *어느 러너가 어느 cwd·timeout 으로 불렸는지* 본다. 실 인터랙티브
    subprocess(stdin 블록)는 절대 실행하지 않는다 — spy 가 FakeGit 을 돌려줘 rc0 으로 흐른다.
    """
    _mk_bare_placeholder(wp, "A")
    interactive_calls: list = []   # (cwd, timeout)
    capture_cwds: list = []

    def spy_interactive(cwd, *, timeout=None):
        interactive_calls.append((cwd, timeout))
        return FakeGit()  # 모든 git 호출 성공 stub(실 인터랙티브 subprocess 안 탐)

    def spy_capture(cwd):
        capture_cwds.append(cwd)
        return FakeGit()

    monkeypatch.setattr(worktree_git, "_real_git_runner_interactive", spy_interactive)
    monkeypatch.setattr(worktree_git, "_real_git_runner", spy_capture)

    worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main")  # git_runner 미주입 = 실경로

    bare = pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")
    slot_p = pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")
    # worktree add(자체) = bare 컨텍스트 + GIT_TIMEOUT_SECONDS (T-0292 console-visible).
    assert (bare, worktree_git.GIT_TIMEOUT_SECONDS) in interactive_calls, \
        "worktree add 가 console-visible 러너(GIT_TIMEOUT_SECONDS)를 안 탐"
    # submodule = 슬롯 경로 + 기본 timeout(=SUBMODULE_TIMEOUT·미지정) (T-0070 인터랙티브).
    assert (slot_p, None) in interactive_calls, \
        "submodule 단계가 인터랙티브 러너(기본 timeout)를 안 탐"
    # 이 pin 의 **의도 = interactive vs capture 러너 구분**(worktree add/submodule=console-visible
    # 인터랙티브·짧은 read-only op=capture) — 그 의도를 보존하며 프로파일만 갱신한다. branch 경로엔
    # base 파생 prep(fetch/show-ref)이 없고, capture 러너는 bare 컨텍스트에서 (a) bare 실검증 가드
    # (T-0294·rev-parse) + (b) 슬롯번호용 `git worktree list --porcelain`(T-0295·orphan 병합) +
    # (c) branch-존재 검사 `git branch --list <branch>`(T-0343·기존 브랜치면 checkout·부재면 -B)만
    # 만든다 — 셋 다 bare 컨텍스트·짧은 read-only op(인터랙티브 아님). worktree add/submodule 은
    # 인터랙티브다(위 두 단언).
    assert capture_cwds == [bare, bare, bare], \
        f"capture 러너는 bare 실검증(T-0294)+worktree list(T-0295)+branch --list(T-0343)만이어야 하는데: {capture_cwds!r}"


def test_create_slot_worktree_add_injected_runner_preserves_di_override(wp, monkeypatch):
    """git_runner 주입 시 worktree add 도 그 주입 runner — 인터랙티브 러너 안 탐(DI 교체 지점·T-0292).

    인터랙티브 팩토리를 호출하면 즉시 실패하는 trap 으로 바꿔 — 주입 모드에서 worktree add 가
    그걸 안 타는지(현행 테스트 무영향·교체 지점 보존) 결정적으로 입증한다.
    """
    _mk_bare_placeholder(wp, "A")

    def trap(cwd, *, timeout=None):  # 주입 모드에서 인터랙티브가 불리면 안 됨.
        raise AssertionError("git_runner 주입인데 worktree add 가 인터랙티브 러너를 탐(DI 교체 지점 깨짐)")

    monkeypatch.setattr(worktree_git, "_real_git_runner_interactive", trap)
    git = FakeGit()
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    assert lease.state == "idle"
    # 주입 runner 가 worktree add·submodule 둘 다 처리(인터랙티브 우회).
    assert git.did("worktree", "add", "--detach")
    assert git.did("submodule", "update", "--init", "--recursive", "--force")


def test_create_slot_worktree_add_failure_trip_message(wp):
    """worktree add rc≠0 → 트립 안내(PM_GIT_TIMEOUT·터미널 직접 실행·`none` 무제한) surface (T-0292).

    인터랙티브 실패(rc≠0·빈 out)를 주입 runner 로 재현 — 하네스 자동 호출이 죽었을 때
    사용자에게 다음 행동을 주는 메시지 shape 을 본다(rc 기반·out 은 인터랙티브면 빈 문자열).
    """
    _mk_bare_placeholder(wp, "A")

    def failing(argv):
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n")   # 유효 bare 로 가드 통과 → worktree add 도달(T-0294).
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, _DEFAULT_HEAD_SHA + "\n")   # 분기 커밋 해소(부모 기록 pm-fork).
        if argv[:2] == ["worktree", "add"]:
            return (1, "")  # 인터랙티브 실패 재현: rc≠0·빈 out
        return (0, "")

    with pytest.raises(RuntimeError) as exc:
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=failing)
    msg = str(exc.value)
    assert "rc=1" in msg                       # rc 기반 진단(빈 out 에도)
    assert "PM_GIT_TIMEOUT" in msg             # env 노브 안내
    assert "pm-config worktree add A" in msg   # repo 이름 실린 직접-실행 안내
    assert "먼저 사용자에게" in msg and "승인을 요청" in msg
    assert "--user-ack A" in msg and "승인한 사용자만" in msg
    assert "PM_GIT_TIMEOUT=none" in msg        # 무제한 opt-in 안내
    # 실패 시 기록 미등록(기존 동작 유지).
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []


# ── T-0292: _resolve_git_timeout env override (PM_GIT_TIMEOUT·_resolve_submodule_timeout 미러) ──


def test_resolve_git_timeout_default_when_unset(wp, monkeypatch):
    """env 미설정 → 기본 1800(30분·유한 관대)."""
    monkeypatch.delenv("PM_GIT_TIMEOUT", raising=False)
    assert worktree_git._resolve_git_timeout() == 1800


def test_resolve_git_timeout_positive_int(wp, monkeypatch):
    """양의 정수 → 그 초."""
    monkeypatch.setenv("PM_GIT_TIMEOUT", "600")
    assert worktree_git._resolve_git_timeout() == 600


def test_resolve_git_timeout_strips_whitespace_and_case(wp, monkeypatch):
    """앞뒤 공백 strip + 대소문자 무시 후 파싱."""
    monkeypatch.setenv("PM_GIT_TIMEOUT", "  900  ")
    assert worktree_git._resolve_git_timeout() == 900
    monkeypatch.setenv("PM_GIT_TIMEOUT", "  NONE  ")
    assert worktree_git._resolve_git_timeout() is None


def test_resolve_git_timeout_unlimited_sentinels(wp, monkeypatch):
    """`0`/`none`/`unlimited`/빈값 → None(무제한·env opt-in·console-visible 이라 안전)."""
    for raw in ("0", "none", "unlimited", ""):
        monkeypatch.setenv("PM_GIT_TIMEOUT", raw)
        assert worktree_git._resolve_git_timeout() is None, f"{raw!r} → None 이어야"


def test_resolve_git_timeout_non_numeric_falls_back_to_default(wp, monkeypatch):
    """비정상(비숫자) env → 기본 1800 대체(무해)."""
    monkeypatch.setenv("PM_GIT_TIMEOUT", "soon")
    assert worktree_git._resolve_git_timeout() == 1800


def test_git_timeout_seconds_reflects_env_at_module_load(proj, monkeypatch):
    """모듈 로드 시 `GIT_TIMEOUT_SECONDS = _resolve_git_timeout()` — env 를 로드시점에 반영(SUBMODULE 와 같은 방식)."""
    monkeypatch.setattr(worktree_git, "GIT_TIMEOUT_SECONDS", worktree_git.GIT_TIMEOUT_SECONDS)
    monkeypatch.setenv("PM_GIT_TIMEOUT", "300")
    import importlib
    mod = _load_wp_bound(proj)
    importlib.reload(worktree_git)
    assert worktree_git.GIT_TIMEOUT_SECONDS == 300
    monkeypatch.setenv("PM_GIT_TIMEOUT", "none")
    mod2 = _load_wp_bound(proj)
    importlib.reload(worktree_git)
    assert worktree_git.GIT_TIMEOUT_SECONDS is None


# ── (2) create_slot 원자적 롤백 ─────────────────────────────────────────────


class _SubmoduleFailRollbackGit:
    """worktree add 성공·submodule 실패(rc≠0)·worktree remove 기록 — 롤백 호출 검증용.

    submodule 만 실패시켜 worktree add *성공 후* 롤백 경로를 유도한다. `worktree remove
    ... --force` 가 불렸는지 호출 기록으로 확인한다(같은 주입 runner 가 add·submodule·
    remove 전부 처리).
    """

    def __init__(self):
        self.calls: list[list] = []

    def __call__(self, argv: list) -> tuple[int, str]:
        self.calls.append(list(argv))
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n")   # 유효 bare 로 가드 통과(T-0294) → worktree add·submodule 도달.
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, _DEFAULT_HEAD_SHA + "\n")   # 분기 커밋 해소(부모 기록 pm-fork).
        if argv[:1] == ["submodule"]:
            return (1, "fatal: submodule clone failed")
        return (0, "")  # worktree add·remove 등은 성공

    def did(self, *prefix) -> bool:
        return any(c[: len(prefix)] == list(prefix) for c in self.calls)


def test_create_slot_submodule_failure_rolls_back_worktree(wp):
    """worktree add 성공 + submodule 실패 → `worktree remove --force` 롤백·대여 0·raise(T-0070).

    add 성공 후 단계 실패는 *부분 슬롯* — 롤백 안 하면 댕글링 worktree("슬롯 없음"+재시도
    "이미 존재")가 남는다(ADR-0013 "불완전 슬롯 차단"의 fs 완성). 주입 runner 의 remove
    호출 기록으로 롤백을, list_leases==[] 로 등록 0 을 검증한다.
    """
    _mk_bare_placeholder(wp, "A")
    git = _SubmoduleFailRollbackGit()
    with pytest.raises(RuntimeError):
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    # 롤백: `git worktree remove <slot> --force` 가 불렸다(주입 runner 경로).
    assert git.did("worktree", "remove"), "submodule 실패 후 worktree 롤백(remove)이 안 불림(댕글링)"
    remove_calls = [c for c in git.calls if c[:2] == ["worktree", "remove"]]
    assert any("--force" in c for c in remove_calls), "롤백 remove 가 --force 없이 불림"
    # 등록 0 — 불완전 슬롯 미등록(기존 계약 유지).
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []


def test_create_slot_rollback_failure_still_raises_original(wp):
    """롤백 remove 가 rc≠0 이면 원래 submodule 에러로 raise 하고, remove 가 예외를 던지면 그
    예외가 전파되며 원래 에러는 `__context__` 로 남는다.
    """
    _mk_bare_placeholder(wp, "A")

    def remove_rc_fail(argv):
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n")   # 유효 bare 로 가드 통과(T-0294).
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, _DEFAULT_HEAD_SHA + "\n")   # 분기 커밋 해소(부모 기록 pm-fork).
        if argv[:1] == ["submodule"]:
            return (1, "submodule failed")
        if argv[:2] == ["worktree", "remove"]:
            return (1, "remove failed")  # 롤백 실패(rc≠0)
        return (0, "")
    with pytest.raises(RuntimeError, match="submodule init failed"):
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=remove_rc_fail)
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []

    def remove_raises(argv):
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n")   # 유효 bare 로 가드 통과(T-0294).
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, _DEFAULT_HEAD_SHA + "\n")   # 분기 커밋 해소(부모 기록 pm-fork).
        if argv[:1] == ["submodule"]:
            return (1, "submodule failed")
        if argv[:2] == ["worktree", "remove"]:
            raise OSError("remove blew up")  # 롤백이 예외
        return (0, "")
    with pytest.raises(OSError, match="remove blew up") as raised:
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=remove_raises)
    assert isinstance(raised.value.__context__, RuntimeError)
    assert "submodule init failed" in str(raised.value.__context__)
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []


def test_create_slot_worktree_add_failure_does_not_rollback(wp):
    """worktree add *실패* 면 만들어진 worktree 가 없으니 롤백(remove) 안 함(T-0070).

    롤백은 worktree add *성공 후* 단계 실패에만 — add 자체가 실패하면 지울 게 없다.
    remove 가 안 불리는지로 롤백 범위(add 성공 후만)를 기록한다.
    """
    _mk_bare_placeholder(wp, "A")
    calls: list = []

    def add_fail(argv):
        calls.append(list(argv))
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n")   # 유효 bare 로 가드 통과(T-0294) → worktree add 실패 경로 도달.
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, _DEFAULT_HEAD_SHA + "\n")   # 분기 커밋 해소(부모 기록 pm-fork).
        if argv[:2] == ["worktree", "add"]:
            return (1, "fatal: add failed")
        return (0, "")
    with pytest.raises(RuntimeError):
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=add_fail)
    assert not any(c[:2] == ["worktree", "remove"] for c in calls), \
        "worktree add 실패인데 롤백 remove 가 불림(지울 worktree 없음)"
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []


def test_rollback_worktree_uses_bare_context(wp, monkeypatch):
    """`_rollback_worktree` 의 remove 컨텍스트가 `.repos/<repo>.git` bare 다(add 와 동일·ADR-0011 §31).

    add 가 bare 컨텍스트에서 일어나므로 remove 도 같은 컨텍스트라야 한다 —
    `_real_git_runner(cwd)` 가 어떤 cwd 로 만들어지는지 캡처해 family bare 인지 본다.
    """
    _mk_bare_placeholder(wp, "A")
    captured = []

    def spy(cwd):
        captured.append(cwd)
        return FakeGit()

    monkeypatch.setattr(worktree_git, "_real_git_runner", spy)
    worktree_git._rollback_worktree(pm_paths.home_at(wp.REPO), "A", pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1"))
    assert captured and captured[0] == pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A"), \
        f"롤백 remove 컨텍스트가 family bare 가 아님: {captured!r}"


# ════════════════════════════════════════════════════════════════════════
# T-0295: list_git_worktrees · reconcile · 슬롯번호 git 병합 · provisional lease
# ════════════════════════════════════════════════════════════════════════


def _porcelain(*entries) -> str:
    """`git worktree list --porcelain` 텍스트 픽스처.

    각 entry = (path, branch_or_None, *flags). flags 에 "bare" 있으면 bare 엔트리, branch=None
    이면 detached(HEAD 만), 아니면 `branch refs/heads/<branch>`. 실 git 포맷(빈 줄 구분)을 모사.
    """
    blocks = []
    for path, branch, *flags in entries:
        lines = [f"worktree {path}"]
        if "bare" in flags:
            lines.append("bare")
        elif branch is None:
            lines.append("HEAD " + "0" * 40)
            lines.append("detached")
        else:
            lines.append("HEAD " + "1" * 40)
            lines.append(f"branch refs/heads/{branch}")
        blocks.append("\n".join(lines))
    return "\n\n".join(blocks) + "\n"


class _WorktreeListGit:
    """`worktree list --porcelain` 에 미리 정한 porcelain 을 돌려주는 mock runner (T-0295)."""

    def __init__(self, porcelain: str, *, list_rc: int = 0):
        self.porcelain = porcelain
        self.list_rc = list_rc
        self.calls: list[list] = []

    def __call__(self, argv):
        self.calls.append(list(argv))
        if argv[:3] == ["worktree", "list", "--porcelain"]:
            return (self.list_rc, self.porcelain)
        return (0, "")


def test_list_git_worktrees_parses_porcelain(wp):
    """list_git_worktrees — porcelain 파싱: branch·detached·bare + WORK_DIR 하위 slot 파생 (T-0295)."""
    _mk_bare_placeholder(wp, "A")
    porc = _porcelain(
        (str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), None, "bare"),        # bare 원 → slot None
        (str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")), "A_1"),             # on-branch
        (str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_2")), None),              # detached
    )
    git = _WorktreeListGit(porc)
    wts = worktree_git.list_git_worktrees(pm_paths.home_at(wp.REPO), "A", git_runner=git)
    by_slot = {w.slot: w for w in wts}
    assert by_slot["work/A_1"].branch == "A_1"
    assert by_slot["work/A_1"].bare is False and by_slot["work/A_1"].detached is False
    assert by_slot["work/A_2"].detached is True and by_slot["work/A_2"].branch is None
    bare_entry = next(w for w in wts if w.bare)
    assert bare_entry.slot is None, "bare 원(WORK_DIR 밖)은 slot=None 이어야 함"


def test_list_git_worktrees_failsoft_on_rc_and_raise(wp):
    """list_git_worktrees — rc≠0 은 빈 리스트, runner 예외는 전파한다."""
    _mk_bare_placeholder(wp, "A")
    assert worktree_git.list_git_worktrees(pm_paths.home_at(wp.REPO), "A", git_runner=_WorktreeListGit("", list_rc=1)) == []

    def boom(argv):
        raise OSError("git gone")
    with pytest.raises(OSError, match="git gone"):
        worktree_git.list_git_worktrees(pm_paths.home_at(wp.REPO), "A", git_runner=boom)


def test_reconcile_flags_orphan(wp):
    """DoD(1) — git worktree 있고 기록 없음 → orphan (T-0295·audit #2/#3)."""
    _mk_bare_placeholder(wp, "A")
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", state="leased"))
    porc = _porcelain(
        (str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), None, "bare"),
        (str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")), "A_1"),
        (str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_2")), "A_2"),   # orphan(기록 미등록)
    )
    recon = worktree_pool.reconcile_worktrees(pm_paths.home_at(wp.REPO), git_runner=_WorktreeListGit(porc))
    assert {w.slot for w in recon.orphans} == {"work/A_2"}
    assert recon.stale == [] and recon.incomplete == []


def test_reconcile_flags_stale(wp):
    """DoD(2) — 기록 있고 git worktree 없음 → stale (T-0295·audit #3)."""
    _mk_bare_placeholder(wp, "A")
    _seed(wp,
          _lease(wp, slot="work/A_1", repo="A", state="leased"),
          _lease(wp, slot="work/A_2", repo="A", state="idle"))
    porc = _porcelain(
        (str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), None, "bare"),
        (str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")), "A_1"),   # A_2 는 dir 삭제/prune → 목록에 없음
    )
    recon = worktree_pool.reconcile_worktrees(pm_paths.home_at(wp.REPO), git_runner=_WorktreeListGit(porc))
    assert {l.slot for l in recon.stale} == {"work/A_2"}
    assert recon.orphans == [] and recon.incomplete == []


def test_reconcile_flags_incomplete_creating(wp):
    """provisional('creating') 대여는 incomplete 로 잡히고 stale 로 이중계상 안 함 (T-0295)."""
    _mk_bare_placeholder(wp, "A")
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", state="creating"))
    porc = _porcelain(
        (str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), None, "bare"),
        (str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")), "A_1"),   # add 성공 후 확정 전 SIGKILL 재현(worktree 존재)
    )
    recon = worktree_pool.reconcile_worktrees(pm_paths.home_at(wp.REPO), git_runner=_WorktreeListGit(porc))
    assert {l.slot for l in recon.incomplete} == {"work/A_1"}
    assert recon.stale == []       # creating 은 stale 로 이중계상 안 함
    assert recon.orphans == []     # 기록에 있으니 orphan 도 아님


def test_reconcile_clean_when_records_matches_git(wp):
    """sensitivity 대조 — 기록과 git 이 일치하면 drift 0(orphan/stale/incomplete 전부 빈 리스트)."""
    _mk_bare_placeholder(wp, "A")
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", state="leased"))
    porc = _porcelain(
        (str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), None, "bare"),
        (str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")), "A_1"),
    )
    recon = worktree_pool.reconcile_worktrees(pm_paths.home_at(wp.REPO), git_runner=_WorktreeListGit(porc))
    assert recon.orphans == [] and recon.stale == [] and recon.incomplete == []


def test_create_slot_avoids_orphan_slot_number(wp):
    """DoD(3) — 슬롯번호가 git worktree(orphan) 번호를 병합 회피한다 (T-0295·audit #4).

    기록은 비었지만 git 엔 orphan work/A_1 이 등록돼 있다 — 기록만 보면 A_1 재사용 →
    `git worktree add` "already exists" 충돌. git 병합으로 A_2 를 판다.
    """
    _mk_bare_placeholder(wp, "A")
    orphan_porc = _porcelain(
        (str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), None, "bare"),
        (str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")), "A_1"),   # orphan(기록엔 없음)
    )

    def git(argv):
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n")
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, _DEFAULT_HEAD_SHA + "\n")   # 분기 커밋 해소(부모 기록 pm-fork).
        if "rev-parse" in argv and "--verify" in argv and argv and argv[-1] == "HEAD":
            return (0, "abc\n")
        if argv[:3] == ["worktree", "list", "--porcelain"]:
            return (0, orphan_porc)
        return (0, "")   # worktree add·submodule 성공
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    assert lease.slot == "work/A_2", "orphan A_1 을 회피해 A_2 를 파야 함(git 병합·audit #4)"


def test_create_slot_writes_provisional_before_worktree_add(wp):
    """DoD(4)·SIGKILL 커버 — provisional('creating')이 worktree add *전에* disk 에 기록된다 (T-0295).

    add 시점에 기록을 (create_slot 이 이미 락 보유·같은 스레드라 무락) 읽어 provisional 유무를
    캡처한다 — 이게 SIGKILL(except/finally 안 도는 kill -9)에도 흔적이 남아 reconcile 이 청소할 수
    있는 근거다. 성공 시 leased 로 확정(2차 write).
    """
    _mk_bare_placeholder(wp, "A")
    seen = {}

    def git(argv):
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n")
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, _DEFAULT_HEAD_SHA + "\n")   # 분기 커밋 해소(부모 기록 pm-fork).
        if "rev-parse" in argv and "--verify" in argv and argv and argv[-1] == "HEAD":
            return (0, "abc\n")
        if argv[:2] == ["worktree", "add"]:
            seen["at_add"] = [(l.slot, l.state) for l in pool_store._read_records(pm_paths.home_at(wp.REPO))]
            return (0, "")
        return (0, "")
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    assert seen["at_add"] == [("work/A_1", "creating")], \
        "provisional('creating')이 worktree add 전에 disk 기록에 없음(SIGKILL 흔적 상실)"
    assert lease.state == "idle"
    assert [(l.slot, l.state) for l in pool_store.list_leases(pm_paths.home_at(wp.REPO))] == [("work/A_1", "idle")]


def test_create_slot_keyboard_interrupt_rolls_back_and_removes_provisional(wp):
    """KeyboardInterrupt(add 성공 후 submodule 중) → worktree 롤백 + provisional 제거 + 재raise (T-0295).

    except 가 **BaseException**(KeyboardInterrupt 포함)을 잡아 청소함을 입증 — `except Exception`
    만이면 Ctrl-C 가 orphan worktree + provisional 을 남긴다(finally-rollback 보조 경로).
    """
    _mk_bare_placeholder(wp, "A")
    removed = []

    def git(argv):
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n")
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, _DEFAULT_HEAD_SHA + "\n")   # 분기 커밋 해소(부모 기록 pm-fork).
        if "rev-parse" in argv and "--verify" in argv and argv and argv[-1] == "HEAD":
            return (0, "abc\n")
        if argv[:1] == ["submodule"]:
            raise KeyboardInterrupt()               # add 성공 후 submodule 중 Ctrl-C
        if argv[:2] == ["worktree", "remove"]:
            removed.append(list(argv))
            return (0, "")
        return (0, "")                              # worktree add·list 성공
    with pytest.raises(KeyboardInterrupt):
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    assert removed, "KeyboardInterrupt 인데 worktree 롤백(remove)이 안 불림(orphan 잔존)"
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == [], "provisional('creating')이 제거 안 됨(Ctrl-C 후 기록 잔존)"


def test_create_slot_already_exists_error_hints_orphan(wp):
    """DoD(4) — worktree add "already exists" 실패에 orphan 진단 힌트가 실린다 (T-0295·#4-충돌)."""
    _mk_bare_placeholder(wp, "A")

    def git(argv):
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n")
        if argv[:2] == ["rev-parse", "--verify"] and argv[-1].endswith("^{commit}"):
            return (0, _DEFAULT_HEAD_SHA + "\n")   # 분기 커밋 해소(부모 기록 pm-fork).
        if "rev-parse" in argv and "--verify" in argv and argv and argv[-1] == "HEAD":
            return (0, "abc\n")
        if argv[:2] == ["worktree", "add"]:
            return (1, "fatal: '.../work/A_1' already exists")
        return (0, "")
    with pytest.raises(RuntimeError) as exc:
        worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)
    msg = str(exc.value)
    assert "orphan" in msg
    assert "pm-config status" in msg
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []   # provisional 제거(불완전 슬롯 미등록)


# ── T-0295 리뷰: 안전 prune · alloc 위험차단 · resume creating 제외 · 이중계상 가드 ──


def test_reconcile_creating_without_worktree_is_incomplete_not_stale(wp):
    """should-fix(3) — creating lease 인데 worktree 부재(add 전 SIGKILL): incomplete 1·stale 0 (T-0295).

    `l.state != "creating"` 이중계상 가드의 load-bearing 시나리오 — worktree 없는 creating 은
    git_slots 에 없어(slot not in git_slots) 가드 없으면 stale 로도 잡혀 이중 surface 된다. 이
    케이스가 이전엔 무테스트였다(reviewer).
    """
    _mk_bare_placeholder(wp, "A")
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", state="creating"))
    # git worktree 목록에 A_1 없음(add 전 SIGKILL = worktree 미생성).
    porc = _porcelain((str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), None, "bare"))
    recon = worktree_pool.reconcile_worktrees(pm_paths.home_at(wp.REPO), git_runner=_WorktreeListGit(porc))
    assert {l.slot for l in recon.incomplete} == {"work/A_1"}
    assert recon.stale == []       # 가드가 stale 이중계상 차단(load-bearing)
    assert recon.orphans == []


def test_prune_stale_leases_removes_absent_worktree_entries(wp):
    """must-fix(1) cleanup — worktree dir 확정 부재(stale idle + worktree 없는 creating) 엔트리 제거 (T-0295).

    이미 사라진 worktree 의 dangling 기록만 정리(사용자 데이터 삭제 아님). worktree dir 이 존재하는
    엔트리는 손대지 않는다. sensitivity: prune 이 no-op 이면 A_1/A_2 남은 항목으로 red.
    """
    _seed(wp,
          _lease(wp, slot="work/A_1", repo="A", state="idle"),        # dir 부재 → 제거
          _lease(wp, slot="work/A_2", repo="A", state="creating"),    # dir 부재 → 제거
          _lease(wp, slot="work/A_3", repo="A", state="leased"))      # dir 존재 → 유지
    pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_3").mkdir(parents=True, exist_ok=True)
    pruned = worktree_pool.prune_stale_leases(pm_paths.home_at(wp.REPO))
    assert set(pruned) == {"work/A_1", "work/A_2"}
    assert {l.slot for l in pool_store.list_leases(pm_paths.home_at(wp.REPO))} == {"work/A_3"}


def test_prune_stale_leases_keeps_present_worktree(wp):
    """sensitivity — worktree dir 이 존재하면 어떤 state(creating 포함)든 prune 이 안 건드린다 (T-0295)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", state="creating"))
    pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1").mkdir(parents=True, exist_ok=True)
    assert worktree_pool.prune_stale_leases(pm_paths.home_at(wp.REPO)) == []
    assert {l.slot for l in pool_store.list_leases(pm_paths.home_at(wp.REPO))} == {"work/A_1"}


def test_alloc_skips_idle_slot_with_missing_worktree(wp):
    """must-fix(1) 위험차단 — worktree dir 없는 idle 슬롯을 alloc 이 leased 로 안 넘긴다 (T-0295·실경로).

    stale 엔트리가 force_release 로 idle 이 되면 이 재사용 루프가 *없는 worktree* 를 leased 로
    할당하던 위험(codex 실측). 실경로(git_runner 미주입) fs 가드가 부재 슬롯을 skip → NeedsCreate.
    sensitivity: 가드 제거 시 leased 승격돼 red(alloc-nonexistent 재현).
    """
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="", state="idle"))
    # work/A_1 dir 미생성 = worktree 부재.
    with pytest.raises(worktree_records.NeedsCreate):
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="me")   # git_runner 미주입 = 실경로 fs 가드
    assert [(l.slot, l.state) for l in pool_store.list_leases(pm_paths.home_at(wp.REPO))] == [("work/A_1", "idle")], \
        "부재 worktree idle 이 leased 로 승격됨(위험차단 실패)"


def test_alloc_reuses_idle_slot_with_present_worktree(wp):
    """sensitivity 대조 — worktree dir 이 존재하는 idle 슬롯은 실경로에서도 정상 재사용 (T-0295)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="", state="idle"))
    pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1").mkdir(parents=True, exist_ok=True)   # worktree 존재 모델
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="me")   # 실경로·target_branch 없음 → checkout 불요·git 안 탐
    assert lease.slot == "work/A_1" and lease.state == "leased"


def test_alloc_resume_does_not_reattach_creating_orphan(wp):
    """should-fix(2) — creating orphan(worktree 존재·브랜치 체크아웃)을 alloc(resume=)이 재부착 안 함 (T-0295).

    worktree add 성공 후~submodule init 전 SIGKILL 로 남은 creating lease 는 worktree 가 그 브랜치를
    체크아웃 중이라 live HEAD 로 매칭되지만, resume 재부착 루프가 state=="creating" 을 제외해 조용한
    creating→leased 승격(submodule 미초기화·incomplete surface 우회)을 막는다 → NeedsCreate.
    sensitivity: 제외 가드 없으면 leased 로 재부착돼 red.
    """
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="", state="creating"))
    git = FakeGit(head="a5-pay")   # 슬롯 live HEAD = a5-pay (creating 이지만 브랜치 체크아웃됨)
    with pytest.raises(worktree_records.NeedsCreate):
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", resume="a5-pay", owner_task="new", git_runner=git)
    assert [(l.slot, l.state) for l in pool_store.list_leases(pm_paths.home_at(wp.REPO))] == [("work/A_1", "creating")], \
        "creating orphan 이 resume 으로 leased 재부착됨(should-fix 실패)"


# ── (3) _real_git_runner stdout+stderr surface + except → (1, str(exc)) ──────


def test_real_git_runner_wires_combined_output_shared_policy(wp, monkeypatch):
    """captured factory/DI 교체 지점을 유지하며 동적 유한 cap과 결합 출력을 공용 구현에 전달한다."""
    captured = {}
    sentinel = lambda _argv: (0, "sentinel")

    class _RepoFiles:
        @staticmethod
        def real_git_runner(cwd, **kwargs):
            captured["cwd"] = cwd
            captured["kwargs"] = kwargs
            return sentinel

    monkeypatch.setattr(worktree_git, "repo_files", _RepoFiles)
    monkeypatch.setattr(worktree_git, "GIT_TIMEOUT_SECONDS", None)

    assert worktree_git._real_git_runner(wp.REPO) is sentinel
    assert captured["cwd"] == wp.REPO
    assert captured["kwargs"]["missing_binary_rc"] == 1
    assert captured["kwargs"]["timeout"] == worktree_git._GIT_TIMEOUT_DEFAULT
    assert captured["kwargs"]["output_mode"] == "stdout_stderr"


def test_real_git_runner_combines_stdout_and_stderr(wp, monkeypatch):
    """`_real_git_runner` 가 stdout + stderr 를 합쳐 반환한다(T-0070·pm_config 와 일치).

    옛 코드는 stdout 만 돌려 stderr(에러 본문)를 버렸다 — 빈 에러로 진단 불가. mock
    subprocess.run 으로 stdout/stderr 를 갖춘 결과를 주고 합쳐지는지 본다.
    """
    class _Result:
        returncode = 0
        stdout = "out-line\n"
        stderr = "warning: detached HEAD\n"

    monkeypatch.setattr(worktree_git.shutil, "which", lambda _name: "/usr/bin/git")
    monkeypatch.setattr(worktree_git.subprocess, "run", lambda *a, **k: _Result())
    runner = worktree_git._real_git_runner(wp.REPO)
    rc, out = runner(["status"])
    assert rc == 0
    assert "out-line" in out and "warning: detached HEAD" in out, \
        f"stdout+stderr 결합 안 됨: {out!r}"


def test_real_git_runner_exception_surfaces_message(wp, monkeypatch):
    """`_real_git_runner` 의 실행 예외(시간 초과)는 rc 로 접지 않고 그대로 전파한다."""
    def boom(*a, **k):
        raise subprocess.TimeoutExpired(cmd="git submodule", timeout=600)

    monkeypatch.setattr(worktree_git.shutil, "which", lambda _name: "/usr/bin/git")
    monkeypatch.setattr(worktree_git.subprocess, "run", boom)
    runner = worktree_git._real_git_runner(wp.REPO)
    with pytest.raises(subprocess.TimeoutExpired, match="600"):
        runner(["submodule", "update"])


def test_real_git_runner_missing_git_returns_message(wp, monkeypatch):
    """git 바이너리 부재 → (1, 안내 메시지)(빈 문자열 아님·진단 가능·T-0070)."""
    monkeypatch.setattr(worktree_git.shutil, "which", lambda _name: None)
    runner = worktree_git._real_git_runner(wp.REPO)
    rc, out = runner(["status"])
    assert rc == 1
    assert out.strip() != "", "git 부재가 빈 out 으로 삼켜짐"


# ── (1) _real_git_runner_interactive 자체 단위테스트 (stdin 블록 없음) ─────────


@_git_required
def test_real_git_runner_interactive_runs_short_git(wp, proj):
    """`_real_git_runner_interactive` 가 짧은 비-네트워크 git 을 실행·rc 반환(stdin 블록 없음·T-0070).

    submodule clone(stdin 블록·네트워크)은 절대 안 돌리고, `git rev-parse --git-dir`
    같은 즉시 끝나는 명령으로 인터랙티브 러너 자체가 동작하고 (rc, "")를 돌려주는지 본다.
    stdio 콘솔 상속이라 캡처 문자열은 빈 문자열이다.
    """
    _init_repo(proj)
    runner = worktree_git._real_git_runner_interactive(proj)
    rc, out = runner(["rev-parse", "--git-dir"])
    assert rc == 0
    assert out == "", "인터랙티브 러너는 출력을 콘솔로 보내 캡처 문자열이 빈 문자열이어야 함"
    # 실패 경로도 rc 로(존재하지 않는 ref).
    rc2, _ = runner(["rev-parse", "--verify", "no-such-branch-xyz"])
    assert rc2 != 0


def test_real_git_runner_interactive_missing_git_failsoft(wp, monkeypatch):
    """git 부재 → (1, 메시지)(fail-soft·실 subprocess 안 탐·T-0070)."""
    monkeypatch.setattr(worktree_git.shutil, "which", lambda _name: None)
    runner = worktree_git._real_git_runner_interactive(wp.REPO)
    rc, out = runner(["submodule", "update"])
    assert rc == 1
    assert out.strip() != ""


def test_real_git_runner_interactive_uses_submodule_timeout(wp, monkeypatch):
    """인터랙티브 러너가 SUBMODULE_TIMEOUT 을 subprocess timeout 으로 쓴다(capture 안 함·T-0070).

    mock subprocess.run 으로 호출 kwargs 를 캡처 — capture_output 을 주지 않고(stdio 상속)
    timeout=SUBMODULE_TIMEOUT 를 넘기는지 본다(짧은 GIT_TIMEOUT_SECONDS 가 아니라).
    """
    captured = {}

    class _Result:
        returncode = 0

    def fake_run(cmd, **kwargs):
        captured["kwargs"] = kwargs
        return _Result()

    monkeypatch.setattr(worktree_git.shutil, "which", lambda _name: "/usr/bin/git")
    monkeypatch.setattr(worktree_git.subprocess, "run", fake_run)
    runner = worktree_git._real_git_runner_interactive(wp.REPO)
    rc, out = runner(["submodule", "update", "--init"])
    assert rc == 0
    assert out == ""
    assert captured["kwargs"].get("timeout") == worktree_git.SUBMODULE_TIMEOUT
    # stdio 상속 = capture_output 미지정(콘솔로 직접).
    assert "capture_output" not in captured["kwargs"], "인터랙티브가 capture 함(stdio 상속 깨짐)"


def test_real_git_runner_interactive_forwards_explicit_timeout(wp, monkeypatch):
    """`_real_git_runner_interactive(cwd, timeout=X)` 가 X 를 subprocess.run(timeout=X) 로 넘긴다 (T-0292).

    sensitivity(reviewer should-fix): 명시 timeout forwarding 이 없으면(예 line 을 항상
    SUBMODULE_TIMEOUT 로) worktree-add 가 GIT_TIMEOUT_SECONDS 대신 기본값을 써도 안 잡힌다
    (false-green 갭). 기본값 forwarding 은 위 테스트가 덮으므로 여기선 *명시값*(999)을 덮는다.
    """
    captured = {}

    class _Result:
        returncode = 0

    def fake_run(cmd, **kwargs):
        captured["kwargs"] = kwargs
        return _Result()

    monkeypatch.setattr(worktree_git.shutil, "which", lambda _name: "/usr/bin/git")
    monkeypatch.setattr(worktree_git.subprocess, "run", fake_run)
    runner = worktree_git._real_git_runner_interactive(wp.REPO, timeout=999)
    rc, out = runner(["worktree", "add", "x"])
    assert rc == 0
    assert out == ""
    assert captured["kwargs"].get("timeout") == 999, "명시 timeout 이 subprocess 로 forwarding 안 됨"
    assert "capture_output" not in captured["kwargs"], "인터랙티브가 capture 함(stdio 상속 깨짐)"


def test_real_git_runner_interactive_none_timeout_forwards_none(wp, monkeypatch):
    """console-visible 러너는 timeout=None(무제한)도 그대로 넘긴다 — 진행 가시라 안전(T-0292).

    captured 러너와 대조: worktree-add 인터랙티브 러너는 GIT_TIMEOUT_SECONDS=None(PM_GIT_TIMEOUT=
    none)이면 무제한이어야 한다(캡 안 함). captured 는 유한 캡(아래 대조 테스트)·visible 은 none 허용.
    """
    captured = {}

    class _Result:
        returncode = 0

    def fake_run(cmd, **kwargs):
        captured["kwargs"] = kwargs
        return _Result()

    monkeypatch.setattr(worktree_git.shutil, "which", lambda _name: "/usr/bin/git")
    monkeypatch.setattr(worktree_git.subprocess, "run", fake_run)
    runner = worktree_git._real_git_runner_interactive(wp.REPO, timeout=None)
    rc, out = runner(["worktree", "add", "x"])
    assert rc == 0
    assert captured["kwargs"].get("timeout") is None, "console-visible 러너가 None(무제한)을 캡함"


# ── T-0292: captured 러너는 절대 무제한이 안 됨 (codex 리뷰·silent-hang 차단) ──


def test_real_git_runner_caps_none_timeout_to_finite(wp, monkeypatch):
    """captured 러너는 GIT_TIMEOUT_SECONDS=None(PM_GIT_TIMEOUT=none)이어도 유한 캡(silent-hang 차단·codex).

    captured 러너는 콘솔에 진행이 안 보여(silent) 무제한이면 network stall(base 파생 `fetch origin`)
    시 silent hang 한다. None → `_GIT_TIMEOUT_DEFAULT`(유한)를 대신 써 상한을 건다. 무제한은 진행이 보이는
    console-visible worktree-add 러너에만 허용(위 대조 테스트).
    """
    captured = {}

    class _Result:
        returncode = 0
        stdout = ""
        stderr = ""

    def fake_run(cmd, **kwargs):
        captured["kwargs"] = kwargs
        return _Result()

    monkeypatch.setattr(worktree_git.shutil, "which", lambda _name: "/usr/bin/git")
    monkeypatch.setattr(worktree_git.subprocess, "run", fake_run)
    monkeypatch.setattr(worktree_git, "GIT_TIMEOUT_SECONDS", None)  # PM_GIT_TIMEOUT=none 재현
    runner = worktree_git._real_git_runner(wp.REPO)
    rc, out = runner(["fetch", "origin"])
    assert rc == 0
    assert captured["kwargs"].get("timeout") is not None, \
        "captured 러너가 None(무제한)으로 감 — silent hang 위험(codex 리뷰)"
    assert captured["kwargs"].get("timeout") == worktree_git._GIT_TIMEOUT_DEFAULT


def test_real_git_runner_honors_finite_timeout(wp, monkeypatch):
    """captured 러너가 유한 GIT_TIMEOUT_SECONDS 는 그대로 쓴다(캡은 None 만·env 값 존중·sensitivity).

    None 만 캡하고 유한값은 통과시킨다 — 항상 `_GIT_TIMEOUT_DEFAULT` 로 하드코딩하면(env 무시)
    이 테스트가 fail 한다(양방향 존중 회귀 가드).
    """
    captured = {}

    class _Result:
        returncode = 0
        stdout = ""
        stderr = ""

    def fake_run(cmd, **kwargs):
        captured["kwargs"] = kwargs
        return _Result()

    monkeypatch.setattr(worktree_git.shutil, "which", lambda _name: "/usr/bin/git")
    monkeypatch.setattr(worktree_git.subprocess, "run", fake_run)
    monkeypatch.setattr(worktree_git, "GIT_TIMEOUT_SECONDS", 300)  # 유한 env 값
    runner = worktree_git._real_git_runner(wp.REPO)
    rc, out = runner(["status", "--porcelain"])
    assert rc == 0
    assert captured["kwargs"].get("timeout") == 300, "유한 GIT_TIMEOUT_SECONDS 가 존중 안 됨(캡 오작동)"


# ── (3-가드) _is_dirty stderr 오탐 회귀 0 ────────────────────────────────────


def test_is_dirty_ignores_stderr_warning_lines(wp):
    """status 출력에 stderr 경고가 섞여도 dirty 오탐 0(T-0070·_real_git_runner stderr surface 회귀).

    `_real_git_runner` 가 stdout+stderr 를 합치게 바뀌어, clean worktree 인데 git 경고
    (`warning: ...`)가 status 출력에 섞이면 옛 `out.strip()!=""` 판정이 dirty 오탐을 냈다.
    porcelain 엔트리 형식 라인만 보는 가드로 경고에 안 흔들리는지 본다.
    """
    class _WarnGit:
        def __call__(self, argv):
            if argv[:2] == ["status", "--porcelain"]:
                # clean(엔트리 0) + stderr 경고가 섞인 출력.
                return (0, "warning: CRLF will be replaced by LF in file.txt\n"
                           "warning: in the working copy of 'x'\n")
            return (0, "")
    git = _WarnGit()
    assert worktree_git._is_dirty(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1"), git_runner=git) is False, \
        "stderr 경고만 있는데 dirty 오탐(porcelain 라인 필터 안 됨)"


def test_is_dirty_detects_real_change_amid_stderr_warning(wp):
    """sensitivity 대조 — 진짜 porcelain 엔트리가 있으면(경고 섞여도) dirty 로 본다(T-0070).

    위 오탐 가드와 대조: 경고를 거르되 *실제 변경 라인*(` M file`)은 dirty 로 잡아야 한다 —
    경고 필터가 진짜 dirty 까지 삼키면(false clean) stash 없이 작업이 날아간다.
    """
    class _DirtyWithWarnGit:
        def __call__(self, argv):
            if argv[:2] == ["status", "--porcelain"]:
                return (0, "warning: CRLF will be replaced by LF\n M file.py\n")
            return (0, "")
    git = _DirtyWithWarnGit()
    assert worktree_git._is_dirty(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1"), git_runner=git) is True, \
        "경고 필터가 진짜 변경 라인까지 삼킴(false clean·작업 유실 위험)"


def test_is_dirty_rc_nonzero_is_conservatively_dirty(wp):
    """status rc≠0 → 보수적으로 dirty(상태 불명·기존 계약 불변·T-0070 회귀 0)."""
    class _StatusFailGit:
        def __call__(self, argv):
            if argv[:2] == ["status", "--porcelain"]:
                return (1, "fatal: not a git repository")
            return (0, "")
    assert worktree_git._is_dirty(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1"), git_runner=_StatusFailGit()) is True


# ── 등록 조회 — 파괴 판단의 입력(T-0902) ──────────────────────────────────────


def test_worktree_registered_matches_by_path_value_and_fails_loud(wp):
    """등록 조회는 경로 값으로 판정하고, 조회 실패는 값으로 접지 않고 raise 한다.

    이 판정이 `remove_slot` 에서 디렉터리를 지울지 말지를 가른다 — 등록 여부를 모르는 채
    "미등록" 으로 접으면 git 이 아직 쥐고 있는 트리를 날린다. 슬롯 식별자가 아니라 경로 값을
    보므로 bare 엔트리·다른 슬롯은 자기 자신이 아니다.
    """
    target = pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")
    listing = (f"worktree /nowhere/A.git\nbare\n\n"
               f"worktree {target}\nHEAD 0123abc\nbranch refs/heads/A_1\n")

    def _listed(argv):
        return (0, listing) if argv == ["worktree", "list", "--porcelain"] else (0, "")

    assert worktree_git._worktree_registered(pm_paths.home_at(wp.REPO), target, git_runner=_listed) is True
    assert worktree_git._worktree_registered(pm_paths.home_at(wp.REPO), pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_2"), git_runner=_listed) is False

    def _failing(argv):
        return (128, "fatal: not a git repository\n")

    with pytest.raises(RuntimeError) as exc:
        worktree_git._worktree_registered(pm_paths.home_at(wp.REPO), target, git_runner=_failing)
    assert "worktree list" in str(exc.value)


def test_porcelain_status_lines_filters_warnings(wp):
    """`_porcelain_status_lines` 가 porcelain 엔트리만 추리고 경고/빈 줄을 거른다(T-0070)."""
    out = (
        "warning: CRLF will be replaced by LF\n"
        " M modified.py\n"
        "\n"
        "?? untracked.txt\n"
        "warning: trailing\n"
    )
    lines = worktree_git._porcelain_status_lines(out)
    assert lines == [" M modified.py", "?? untracked.txt"], \
        f"porcelain 필터가 경고를 안 거름/엔트리를 빠뜨림: {lines!r}"


# ── hermetic 입증 ────────────────────────────────────────────────────────


def test_real_root_local_untouched_by_tmp(wp):
    """tmp-바인딩 wp 가 실 루트 .local 을 안 건드리는지 가드(경로 다시 연결 확인)."""
    real_leases = REPO / ".project_manager" / ".local" / "worktree-leases.json"
    assert wp.LEASES_FILE != real_leases, "LEASES_FILE 가 tmp 로 다시 연결 안 됨"
    assert wp.REPO != REPO, "REPO 가 tmp 로 다시 연결 안 됨"


def test_does_not_import_board(wp):
    """worktree_pool 은 board.py 를 import 하지 않는다(touches 격리·자체 파일락·병렬충돌 회피)."""
    import sys
    # 모듈 로드 후에도 board 가 sys.modules 에 없거나, 적어도 wp 가 board 심볼에 의존하지 않음.
    assert not hasattr(wp, "board_lock"), "board.board_lock 을 들고 있으면 안 됨(import 금지)"
    assert not hasattr(wp, "board"), "board 모듈을 참조하면 안 됨"
    # 소스에 board import 가 없음을 직접 확인.
    src = (TOOLS / "worktree_pool.py").read_text(encoding="utf-8")
    assert "import board" not in src and "from board" not in src, "board.py import 금지 위반"


# ════════════════════════════════════════════════════════════════════════
# current_branch — 슬롯 worktree 의 git HEAD live 조회 (T-0072 · ADR-0013 amend)
# 브랜치는 git 단일 진실 — 기록 저장 폐지. DI 교체 지점(git_runner) 으로 hermetic·실경로는
# slot_path 부재 가드 + _real_git_runner. detached/rc≠0/경로부재 → None(fail-soft).
# ════════════════════════════════════════════════════════════════════════


class _SymbolicRefGit:
    """`symbolic-ref HEAD`(full ref·`--short` 없이)를 (rc, out) 으로 모델링하는 주입 runner (T-0072·T-0377·codex 리뷰).

    detached(rc≠0)/조회불가/정상·unborn 브랜치(rc0+`refs/heads/<name>`)를 결정적으로 친다 —
    current_branch 의 분기(rc≠0→None·refs/heads/ 접두 strip·비-브랜치 ref→None)를 hermetic
    하게 검증한다(실 git 없이·DI 교체 지점). 그 외 git 호출은 (0, ""). `out` 은 full ref 를 준다
    (`--short` 를 안 쓰는 이유=동명 태그 모호성 접두 회피·T-0377).
    """

    def __init__(self, *, rc: int = 0, out: str = "refs/heads/main\n"):
        self.rc = rc
        self.out = out
        self.calls: list[list] = []

    def __call__(self, argv: list) -> tuple[int, str]:
        self.calls.append(list(argv))
        if argv == ["symbolic-ref", "HEAD"]:
            return (self.rc, self.out)
        return (0, "")


def test_current_branch_returns_live_head(wp):
    """정상 — symbolic-ref 가 full ref 를 돌려주면 refs/heads/ 접두를 벗겨 브랜치명 반환(live 조회)."""
    git = _SymbolicRefGit(rc=0, out="refs/heads/a5-pay\n")
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) == "a5-pay"
    # symbolic-ref HEAD(full ref·`--short` 없이·T-0377)를 실제로 호출했다(live·저장 복사본 아님).
    assert ["symbolic-ref", "HEAD"] in git.calls


def test_current_branch_detached_head_returns_none(wp):
    """detached HEAD — symbolic-ref 가 rc≠0(symbolic ref 아님)이면 None(브랜치 아님)."""
    git = _SymbolicRefGit(rc=1, out="fatal: ref HEAD is not a symbolic ref\n")
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) is None


def test_current_branch_non_branch_ref_returns_none(wp):
    """`refs/heads/` 로 시작 안 하는 이상 출력(브랜치 아님) → 보수적 None (T-0377)."""
    git = _SymbolicRefGit(rc=0, out="refs/tags/v1.3.0\n")
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) is None


def test_current_branch_unborn_branch_returns_name(wp):
    """unborn 브랜치(아직 커밋 0) — symbolic-ref HEAD 가 `refs/heads/<name>` 을 rc0 으로 준다 → 이름 반환.

    codex T-0072 리뷰의 must-fix 회귀: rev-parse --abbrev-ref 는 unborn 을 rc≠0 으로 줘
    detached 로 *오판*(→ None="미지정")했으나, symbolic-ref HEAD 는 unborn 도 full ref 를 그대로
    준다(git=진실·ADR-0013 amend — 이름이 있으면 보여야 한다·`--short` 없어도 unborn 거동 보존).
    """
    git = _SymbolicRefGit(rc=0, out="refs/heads/main\n")
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) == "main"


def test_current_branch_rc_nonzero_returns_none(wp):
    """git 호출 실패(rc≠0) → None(fail-soft·예외 raise 금지·손상/락/git부재 말없이 넘김)."""
    git = _SymbolicRefGit(rc=128, out="fatal: not a git repository\n")
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) is None


def test_current_branch_empty_output_returns_none(wp):
    """빈 출력(rc0 이지만 브랜치명 없음) → None(보수적·이상 출력 말없이 넘김)."""
    git = _SymbolicRefGit(rc=0, out="\n")
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) is None


def test_current_branch_tag_collision_returns_pure_name(wp):
    """동명 태그+브랜치(릴리즈 `v1.3.0` 브랜치+태그) → `symbolic-ref HEAD` 는 full ref 라
    태그 존재와 무관하게 `refs/heads/v1.3.0` 을 주고, 접두를 벗겨 순수명 반환 (T-0377·가짜 외부개입 해소).

    `--short` 는 동명 태그 시 모호성 회피로 `heads/v1.3.0` 을 돌려줘 대여 기록 값(`v1.3.0`)과 불일치→
    0단계 가짜 diverged FAIL-LOUD 로 차단됐다(PM 76 실측). full ref 로 바꾸면 모호성 자체가 사라져
    (`refs/heads/<정확한명>` 고정) 태그와 무관하게 순수명이 나온다.
    """
    git = _SymbolicRefGit(rc=0, out="refs/heads/v1.3.0\n")
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) == "v1.3.0"


def test_current_branch_real_heads_prefixed_branch_preserved(wp):
    """진짜 이름이 `heads/x` 인 브랜치(합법·`git check-ref-format --branch heads/v1.3.0` 통과)를
    `x` 로 오인하지 않는다 — full ref `refs/heads/heads/v1.3.0` → `heads/v1.3.0` (T-0377·codex must-fix 회귀).

    사후 `heads/` strip 방식은 이 브랜치를 `v1.3.0` 으로 오인했다 — `refs/heads/` 접두만 정확히
    벗기면 나머지 `heads/v1.3.0` 이 온전히 보존된다.
    """
    git = _SymbolicRefGit(rc=0, out="refs/heads/heads/v1.3.0\n")
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) == "heads/v1.3.0"


def test_current_branch_missing_slot_path_returns_none_real_path(wp):
    """실경로(git_runner 미주입) + 슬롯 폴더 부재 → None (slot_path 부재 가드·fail-soft).

    git_runner 미주입이라 실경로 가드를 탄다 — tmp proj 에 work/A_9 폴더가 없으므로 git
    호출 전에 None(실 git 미접촉). hermetic — 실 git 안 부른다(폴더 부재로 단락).
    """
    assert not pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_9").exists()
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_9") is None


def test_current_branch_never_raises_failsoft(wp):
    """git_runner 가 (1,...) 을 돌려주면 None, runner 가 예외를 던지면 그 예외를 전파한다."""
    def rc_fail(argv):
        return (1, "boom: timeout")
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=rc_fail) is None

    def raiser(argv):
        raise RuntimeError("git exploded")
    with pytest.raises(RuntimeError, match="git exploded"):
        worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=raiser)


@_git_required
def test_current_branch_real_git_reads_checked_out_branch(proj, tmp_path):
    """실 git — 슬롯 worktree 의 실제 체크아웃 브랜치를 live 로 읽는다(미주입 실경로·통합).

    family bare 의 worktree 슬롯을 실제로 만들고(branch=a1-feature) current_branch 가 실
    git symbolic-ref 로 그 브랜치를 돌려주는지 검증. 그 뒤 슬롯서 직접 `git checkout` 으로
    브랜치를 바꾸면 current_branch 가 *즉시* 새 브랜치를 반영한다(드리프트 0·git=진실).
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=False)

    # 미주입(실경로) current_branch 가 실 worktree HEAD 를 읽는다 — 새 슬롯은 브랜치가 없다(None).
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), lease.slot) is None

    # 사용자가 슬롯서 직접 git checkout — current_branch 가 즉시 반영(기록 갱신 없이·드리프트 0).
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)
    _git(slot_dir, "checkout", "-q", "-b", "a2-hotfix")
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), lease.slot) == "a2-hotfix"


@_git_required
def test_current_branch_real_git_tag_collision_returns_pure_name(proj, tmp_path):
    """실 git — 브랜치명과 같은 이름의 태그가 있어도 current_branch 는 순수 브랜치명 반환 (T-0377·PM 76 재현).

    릴리즈가 `v1.3.0` 브랜치를 그대로 `v1.3.0` 태그로 찍은 상황을 실제로 만들어(`git tag v1.3.0`),
    `symbolic-ref HEAD`(full ref) 방식이 `--short` 의 모호성 접두(`heads/v1.3.0`) 없이 순수명
    `v1.3.0` 을 준다는 걸 실 git 으로 백스톱한다 — 부트스트랩 0단계 가짜 "외부 개입" 차단 해소.
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=False)
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)

    # 슬롯을 `v1.3.0` 브랜치로 옮긴 뒤 동명 태그 생성 — 이 상태에서 `symbolic-ref --short HEAD` 는
    # heads/v1.3.0 을 준다(모호성 회피).
    _git(slot_dir, "checkout", "-q", "-b", "v1.3.0")
    _git(slot_dir, "tag", "v1.3.0")
    # full ref 방식이라 태그와 무관하게 순수 브랜치명(대여 기록 값과 일치).
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), lease.slot) == "v1.3.0"


# ════════════════════════════════════════════════════════════════════════
# alloc live 매칭 — 저장 필드 없이 live HEAD 로 resume 재부착 (T-0072 · ADR-0013 amend)
# ════════════════════════════════════════════════════════════════════════


def test_alloc_resume_matches_on_live_head_not_stored_field(wp):
    """resume re-alloc 매칭이 *저장 필드*가 아니라 슬롯 live HEAD 로 일어난다(드리프트 불가능).

    기록엔 branch 가 없다(권위 제거·ADR-0013 amend T-0072). 같은 슬롯이 a5-pay 를 체크아웃
    중(FakeGit head)이면 resume="a5-pay" 가 그 슬롯을 live HEAD 매칭으로 재부착한다.
    """
    _seed(wp, _lease(wp, slot="work/A_2", repo="A",
                     session="", state="idle"))
    # 기록엔 branch 필드가 없다(직렬화 폐지) — 매칭은 오직 live HEAD.
    assert "branch" not in pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].to_dict()
    git = FakeGit(head="a5-pay")  # 슬롯 worktree 가 a5-pay 를 체크아웃 중(live)
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", resume="a5-pay", owner_task="new", git_runner=git)
    assert lease.slot == "work/A_2"
    assert lease.state == "leased"
    assert lease.session == "new"
    # live HEAD 가 a5-pay 그대로(같은 브랜치 재부착·checkout 무해).
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_2", git_runner=git) == "a5-pay"


def test_alloc_resume_no_live_match_falls_through_to_idle_or_needscreate(wp):
    """슬롯 live HEAD 가 resume 브랜치와 다르면 live 매칭 안 됨 → idle 대여 경로로 대체.

    저장 필드라면 어긋난 복사본으로 잘못 매칭할 수 있으나, live HEAD(다른 브랜치)면 분기2
    가 안 잡고 분기3(idle 대여 + 재체크아웃)으로 간다 — 드리프트 매칭 0 의 sensitivity.
    """
    _seed(wp, _lease(wp, slot="work/A_2", repo="A",
                     session="", state="idle"))
    git = FakeGit(head="other-branch")  # 슬롯 live HEAD ≠ resume 브랜치
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", resume="a5-pay", owner_task="new", git_runner=git)
    # 분기3(idle 대여) 경로 — 슬롯을 leased 로 잡고 a5-pay 로 재체크아웃(live HEAD 전환).
    assert lease.slot == "work/A_2"
    assert lease.state == "leased"
    assert git.did("checkout", "--no-recurse-submodules", "a5-pay")
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_2", git_runner=git) == "a5-pay"


# ════════════════════════════════════════════════════════════════════════
# Lease.from_dict — 구 기록 legacy `branch` 키 관용 무시 (T-0072 · ADR-0013 amend)
# branch 는 권위 필드 아님 — 정확성은 git 에서만 온다. 하위호환 read(로드 무파손).
# ════════════════════════════════════════════════════════════════════════


def test_from_dict_ignores_legacy_branch_key(wp):
    """구 기록의 legacy `branch` 키를 관용적으로 무시한다(하위호환·권위 필드 아님)."""
    legacy = {"slot": "work/A_1", "repo": "A", "branch": "stale-copy",
              "session": "me", "started": "t", "state": "leased"}
    lease = worktree_records.Lease.from_dict(legacy)
    # 로드는 깨지지 않고(하위호환), branch 는 Lease 권위 상태에 없다.
    assert lease.slot == "work/A_1"
    assert not hasattr(lease, "branch"), "legacy branch 키가 Lease 권위 필드로 들어옴(무시 위반)"
    # 재직렬화에도 branch 가 안 실린다(기록 저장 폐지·드리프트 원천 제거).
    assert "branch" not in lease.to_dict()


def test_read_records_legacy_file_with_branch_key_loads_clean(wp):
    """파일 레벨 하위호환 — branch 키 있는 구 기록 *파일* 을 _read_records 로 무파손 로드."""
    import json
    legacy = {"leases": [
        {"slot": "work/A_1", "repo": "A", "branch": "stale-copy", "session": "me",
         "started": "t", "state": "leased"},
    ]}
    wp.LEASES_FILE.parent.mkdir(parents=True, exist_ok=True)
    wp.LEASES_FILE.write_text(json.dumps(legacy), encoding="utf-8")
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        leases = pool_store._read_records(pm_paths.home_at(wp.REPO))
    assert len(leases) == 1
    assert leases[0].slot == "work/A_1"
    assert "branch" not in leases[0].to_dict()  # 재직렬화에도 legacy branch 안 실림


# ════════════════════════════════════════════════════════════════════════
# 보호 브랜치 pre-push 훅 (T-0076) — 설치(idempotent·core.hooksPath·sidecar·bare 부재 no-op)
#   + 생성된 훅을 직접 실행(보호 ref 거부 / feature 허용 / override 통과 / sidecar 읽기).
# ════════════════════════════════════════════════════════════════════════


def _run_hook_result(hook_path: Path, stdin: str, *, env_override: bool = False,
                     skip_live_test: bool = False, cwd: Path | None = None,
                     env_extra: dict[str, str] | None = None):
    """생성된 pre-push 훅을 `sh`로 실행하고 CompletedProcess를 반환한다."""
    env = _protection_env()
    if env_override:
        env["PM_ALLOW_PROTECTED_PUSH"] = "1"
    else:
        env.pop("PM_ALLOW_PROTECTED_PUSH", None)
    if skip_live_test:
        env["PM_SKIP_LIVE_TEST"] = "1"
    else:
        env.pop("PM_SKIP_LIVE_TEST", None)
    env.pop("PM_SKIP_SELF_TEST", None)
    env.pop("PM_SELF_TEST_BYPASS_REASON", None)
    if env_extra:
        env.update(env_extra)
    return subprocess.run(
        ["sh", git_hook_path(hook_path)],
        input=stdin, capture_output=True, text=True, env=env, cwd=cwd,
    )


def _run_hook(hook_path: Path, stdin: str, *, env_override: bool = False,
              skip_live_test: bool = False, cwd: Path | None = None) -> int:
    """생성된 pre-push 훅을 `sh` 로 직접 실행하고 종료코드를 반환한다 (T-0076·T-0223).

    훅은 stdin 으로 `<localref> <localsha> <remoteref> <remotesha>` 줄들을 받는다(실 git
    pre-push 계약). `env_override` 면 `PM_ALLOW_PROTECTED_PUSH=1`, `skip_live_test` 면
    `PM_SKIP_LIVE_TEST=1` 을 환경에 둔다. 라이브 시험 통과 조건 board.py 는 훅 옆 sidecar `engine-root`
    로 해소되므로(cwd 무관·codex r2) 통과 조건 분기는 sidecar 유무/내용으로 제어한다.
    """
    return _run_hook_result(
        hook_path, stdin, env_override=env_override,
        skip_live_test=skip_live_test, cwd=cwd).returncode


# 실 git pre-push stdin 한 줄 — remote ref 만 보호 판정에 쓰인다(나머지는 sha placeholder).
def _push_line(remote_ref: str, local_sha: str = "0000") -> str:
    return f"refs/heads/local {local_sha} {remote_ref} 1111\n"


def _protection_env(**overrides: str) -> dict[str, str]:
    """보호훅 escape가 외부 실행 환경에서 테스트로 새지 않게 격리한다."""
    env = dict(os.environ)
    for name in (
        "PM_ALLOW_PROTECTED_PUSH",
        "PM_SKIP_LIVE_TEST",
        "PM_SKIP_SELF_TEST",
        "PM_SELF_TEST_BYPASS_REASON",
        "PM_ALLOW_PROTECTED_COMMIT",
    ):
        env.pop(name, None)
    env.update(overrides)
    return env


def _isolated_command_path(root: Path, *commands: str) -> Path:
    """요청한 명령만 노출하는 PATH 디렉터리를 만든다."""
    root.mkdir()
    for command in commands:
        executable = shutil.which(command)
        if executable is None:
            pytest.skip(f"{command} 명령 부재")
        (root / command).symlink_to(executable)
    return root


# PATH 로 훅의 명령(`cat`, `git`)을 숨기거나 가짜로 바꾸는 시험의 Windows 건너뜀. Git for Windows 의
# sh 는 PATH 앞에 /mingw64/bin:/usr/bin 을 붙이고 git 이 훅을 부를 때의 PATH 도 그렇게 시작하므로,
# 그 입력은 Windows 의 실제 훅 실행에서 생기지 않는다. 재는 성질은 POSIX 실행이 잰다.
_SKIP_ON_WINDOWS_GIT_SH_PATH = pytest.mark.skipif(
    os.name == "nt",
    reason="Windows Git sh 는 PATH 앞에 /mingw64/bin:/usr/bin 을 붙여 PATH 로 훅의 명령을 숨기거나 바꿀 수 없음",
)


def _write_must_fix_marker(engine_root: Path, state: str = "clear") -> Path:
    """훅이 shell 단독으로 읽는 must-fix 남음 표시를 **기록 writer 와 같은 바이트로** 심는다.

    엔진 writer(board.py)는 `newline="\\n"` 로 `clear`/`blocked` 정확 한 줄을 원자 기록한다.
    픽스처가 맨 `write_text` 로 쓰면 Windows 에서 `\\n` 이 `os.linesep`(=`\\r\\n`)으로 번역돼
    훅이 `clear\\r` 를 읽고 형식 오류로 fail-closed 한다 — 보호 push e2e 가 Windows 에서만 rc1 로
    죽던 실측 원인이다. 표시 픽스처는 이 공용 함수만 쓴다(플랫폼 개행이 섞일 자리를 없앤다).
    """
    marker = engine_root / ".project_manager" / ".local" / "release-must-fix"
    marker.parent.mkdir(parents=True, exist_ok=True)
    write_lf(marker, f"{state}\n", encoding="ascii")
    # 바이트로 확인한다 — `read_text` 는 universal newline 이라 CRLF 도 같아 보인다(판정 무력화).
    assert marker.read_bytes() == f"{state}\n".encode("ascii"), \
        f"표시 픽스처가 플랫폼 개행으로 번역됨: {marker.read_bytes()!r}"
    return marker


def test_install_protected_hook_writes_hook_sidecar_and_sets_hookspath(wp):
    """install_protected_hook — 훅+sidecar write + bare core.hooksPath set (T-0076)."""
    _mk_bare_placeholder(wp, "A")
    git = FakeGit()
    ok = _install_for_test(wp, "A", ["main", "develop"], git_runner=git)
    assert ok is True
    hook_dir = wp.REPO_HOOKS_DIR / "A"
    hook = hook_dir / "pre-push"
    sidecar = hook_dir / "protected"
    assert hook.exists() and hook.read_text(encoding="utf-8").startswith("#!/bin/sh")
    # sidecar = 보호목록(줄당 1브랜치).
    assert sidecar.read_text(encoding="utf-8").splitlines() == ["main", "develop"]
    # engine-root sidecar = PM 홈 절대경로 1줄 (T-0223 — 훅의 board.py 해소 단일 진실).
    engine_root = hook_dir / "engine-root"
    assert engine_root.read_text(encoding="utf-8").strip() == str(wp.REPO.resolve())
    # core.hooksPath 를 bare 에 set — 절대경로(슬롯 push 통과 조건 wiring).
    config_calls = [c for c in git.calls if c[2:4] == ["config", "core.hooksPath"]]
    assert len(config_calls) == 1
    assert config_calls[0][4] == str(hook_dir.resolve())


def test_install_protected_hook_atomically_replaces_every_hook_and_sidecar(wp, monkeypatch):
    """A1 — 훅 2종과 sidecar 전수가 같은 디렉터리 완성본에서 원자 교체된다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    old = {
        artifact.path: artifact.path.read_text(encoding="utf-8")
        for artifact in protected_hooks.protected_hook_artifacts(pm_paths.home_at(wp.REPO),
            "A", ["main"], check_mode="release")
    }
    expected = protected_hooks.protected_hook_artifacts(pm_paths.home_at(wp.REPO),
        "A", ["main", "release"], check_mode="self-test")
    replaced = []
    real_replace = fs.atomic_replace

    def inspect_then_replace(src, dst):
        src, dst = Path(src), Path(dst)
        assert src.parent == dst.parent, "원자 rename과 다른 filesystem의 임시파일"
        assert dst.read_text(encoding="utf-8") == old[dst], "replace 전 기존 산출물을 제자리 변경"
        expected_mode = 0o755 if next(a for a in expected if a.path == dst).executable else 0o644
        if posix_mode_supported():
            assert src.stat().st_mode & 0o777 == expected_mode, "권한 설정 전 산출물 노출"
        replaced.append(dst)
        real_replace(src, dst)

    _patch_atomic_replace(monkeypatch, inspect_then_replace)
    assert _install_for_test(wp,
        "A", ["main", "release"], check_mode="self-test",
        git_runner=FakeGit()) is True
    assert replaced == [artifact.path for artifact in expected]
    assert not list((wp.REPO_HOOKS_DIR / "A").glob(".*.tmp"))


@pytest.mark.parametrize(
    ("fail_at", "expected_contract"),
    [
        ("gate-contract", "self-test\n"),
        ("pre-push", "release\n"),
    ],
    ids=["before-contract-replace", "after-contract-replace"],
)
def test_install_protected_hook_contract_remains_whole_on_intermediate_failure(
        wp, monkeypatch, fail_at, expected_contract):
    """A4 — 재설치 중 어느 단계에서 멈춰도 계약은 한 버전의 mode 한 줄이다.

    gate-contract replace 전 실패는 옛 self-test 를, 교체 후 훅 본문 실패는 새 release 를
    노출한다. 반쪽 계약이나 두 버전이 섞인 계약은 없다.
    """
    _mk_bare_placeholder(wp, "A")
    assert _install_for_test(wp,
        "A", ["main"], check_mode="self-test", git_runner=FakeGit()) is True
    contract = wp.REPO_HOOKS_DIR / "A" / "gate-contract"
    override = fs
    real_replace = override.atomic_replace

    def fail_once(src, dst):
        if Path(dst).name == fail_at:
            # Windows 분기가 실패에서 내는 클래스 그대로(OSError 서브클래스).
            raise override.AtomicReplaceError(f"injected failure at {fail_at}")
        real_replace(src, dst)

    _patch_atomic_replace(monkeypatch, fail_once)
    with pytest.raises(OSError, match="injected failure"):
        _install_for_test(wp, "A", ["main"], check_mode="release", git_runner=FakeGit())

    assert contract.read_text(encoding="utf-8") == expected_contract


def test_install_protected_hook_check_contract_is_keyword_required_and_centralized():
    """A1 메타가드 — 기본값 회귀와 resolver 우회 프로덕션 호출부를 소스 구조로 차단한다."""
    wp_tree = ast.parse(Path(protected_hooks.__file__).read_text(encoding="utf-8"))
    install_def = next(
        node for node in wp_tree.body
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef))
        and node.name == "install_protected_hook")
    kw_defaults = dict(zip(
        (arg.arg for arg in install_def.args.kwonlyargs), install_def.args.kw_defaults))
    assert kw_defaults["check_mode"] is None

    pc_tree = ast.parse(Path(repo_protection.__file__).read_text(encoding="utf-8"))
    funnel = next(
        node for node in pc_tree.body
        if isinstance(node, ast.FunctionDef) and node.name == "_install_protected_hook")
    install_calls = [
        node for node in ast.walk(funnel)
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute)
        and node.func.attr == "install_protected_hook"
    ]
    assert len(install_calls) == 1
    keywords = {kw.arg for kw in install_calls[0].keywords}
    assert "check_mode" in keywords

    # behavior 테스트가 본체다. 이 AST 가드는 정적 direct attribute 호출과 과거 실제 회귀였던
    # getattr 문자열 DI 두 형태의 resolver 우회만 빠르게 잡는다(동적 문자열/alias까지 증명하진 않음).
    for name in ("pm_bootstrap.py", "pm_update.py"):
        tree = ast.parse((TOOLS / name).read_text(encoding="utf-8"))
        raw_calls = [
            node for node in ast.walk(tree)
            if isinstance(node, ast.Call)
            and isinstance(node.func, ast.Attribute)
            and node.func.attr == "install_protected_hook"
        ]
        raw_getattrs = [
            node for node in ast.walk(tree)
            if isinstance(node, ast.Call)
            and isinstance(node.func, ast.Name) and node.func.id == "getattr"
            and len(node.args) >= 2
            and isinstance(node.args[1], ast.Constant)
            and node.args[1].value == "install_protected_hook"
        ]
        assert raw_calls == [] and raw_getattrs == [], \
            f"{name}이 검사 resolver를 우회해 raw installer를 호출/주입함"


def test_install_protected_hook_idempotent_updates_sidecar(wp):
    """재설치(목록 변경) → sidecar 갱신·중복 무해 (멱등 자가치유·T-0076)."""
    _mk_bare_placeholder(wp, "A")
    git = FakeGit()
    _install_for_test(wp, "A", ["main"], git_runner=git)
    _install_for_test(wp, "A", ["main", "release"], git_runner=git)  # 목록 변경 재설치
    sidecar = wp.REPO_HOOKS_DIR / "A" / "protected"
    assert sidecar.read_text(encoding="utf-8").splitlines() == ["main", "release"]
    # engine-root 도 재설치마다 갱신(멱등 — stale PM 홈 경로 잔존 방지·T-0223).
    engine_root = wp.REPO_HOOKS_DIR / "A" / "engine-root"
    assert engine_root.read_text(encoding="utf-8").strip() == str(wp.REPO.resolve())
    # 훅은 단일(중복 파일 0)·core.hooksPath 매 호출 set(멱등).
    assert (wp.REPO_HOOKS_DIR / "A" / "pre-push").exists()
    assert sum(1 for c in git.calls if c[2:4] == ["config", "core.hooksPath"]) == 2


@pytest.mark.parametrize(
    "protected",
    [[], [""], ["main branch"], ["main\tbranch"], ["main\nrelease"]],
    ids=["empty-list", "empty-name", "space", "tab", "newline"],
)
def test_install_protected_hook_rejects_invalid_protected_list(wp, protected):
    """빈 목록·빈 이름·공백 문자가 든 이름은 손상 sidecar를 쓰기 전에 거부한다."""
    _mk_bare_placeholder(wp, "A")

    with pytest.raises(ValueError, match="보호 브랜치 목록"):
        _install_for_test(wp, "A", protected, git_runner=FakeGit())

    assert not (wp.REPO_HOOKS_DIR / "A" / "protected").exists()


def test_install_protected_hook_config_failure_returns_false(wp):
    """core.hooksPath config 실패(rc≠0) → False (설치 성공 오인 차단·codex T-0076 리뷰).

    훅/sidecar 가 써졌어도 `git config core.hooksPath` 가 실패하면 슬롯 push 가 훅을 안 타 보호가
    *침묵 무력화* 된다 → install 이 False 를 돌려 호출부(pm-config)가 성공 보고를 안 하게 한다.
    """
    _mk_bare_placeholder(wp, "A")

    def config_fails(argv):
        if argv[2:4] == ["config", "core.hooksPath"]:
            return (1, "fatal: config write failed")
        return (0, "")

    ok = _install_for_test(wp, "A", ["main"], git_runner=config_fails)
    assert ok is False, "core.hooksPath config 실패인데 설치 성공(True) 보고"


def test_install_protected_hook_bare_absent_is_noop(wp):
    """bare 부재 → no-op·False (통과 조건 대상 없음·훅/sidecar 미생성·config 미호출·T-0076)."""
    git = FakeGit()  # bare placeholder 안 만듦
    ok = _install_for_test(wp, "A", ["main"], git_runner=git)
    assert ok is False
    assert not (wp.REPO_HOOKS_DIR / "A").exists()   # 훅 디렉토리 미생성
    assert git.calls == []                          # core.hooksPath 미호출(회사 repo 무영향)


def test_install_protected_hook_no_company_repo_mutation(wp):
    """훅/config 는 `.project_manager/.local` + bare config 에만 — 서버 ref 시뮬 무변경 (T-0076).

    회사 repo 무영향 계약: install 이 건드리는 건 (a) `.local/repo-hooks/<repo>/` 안의 훅·
    sidecar, (b) bare 의 `core.hooksPath` config 1줄(client-side)뿐이다. 가짜 "서버 ref"
    파일을 두고 install 후 무변경임을 단언한다(서버/사용자 클론 무변경 시뮬).
    """
    bare = _mk_bare_placeholder(wp, "A")
    server_ref = bare / "refs" / "heads" / "main"  # 가짜 서버 ref(설치가 절대 안 건드림)
    server_ref.parent.mkdir(parents=True, exist_ok=True)
    server_ref.write_text("deadbeef\n", encoding="utf-8")
    git = FakeGit()
    _install_for_test(wp, "A", ["main"], git_runner=git)
    # 서버 ref 무변경 — install 은 .local 훅 + core.hooksPath config 만(ref 안 만짐).
    assert server_ref.read_text(encoding="utf-8") == "deadbeef\n"
    # git 호출은 config core.hooksPath 하나뿐(push/ref 조작 0).
    assert git.calls == [["--git-dir", str(bare), "config", "core.hooksPath",
                          str((wp.REPO_HOOKS_DIR / "A").resolve())]]


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_rejects_protected_push(wp):
    """생성 훅 직접 실행 — remote ref 가 보호목록(main)이면 거부(rc≠0) (T-0076)."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main", "develop"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    assert _run_hook(hook, _push_line("refs/heads/main")) != 0


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_allows_feature_push(wp):
    """생성 훅 직접 실행 — feature 브랜치(보호목록 아님)는 통과(rc 0) (T-0076)."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main", "develop"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    assert _run_hook(hook, _push_line("refs/heads/feat-x")) == 0


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_pm_allow_with_skip_passes_protected(wp):
    """생성 훅 직접 실행 — PM_ALLOW_PROTECTED_PUSH=1 + PM_SKIP_LIVE_TEST=1 이면 보호목록(main)도
    통과 (T-0223 — 라이브 시험 통과 조건 승격 후 우회 경로·라이브-무관·긴급 변경 한정).

    skip 은 라이브 check 만 생략하되, 기록 writer가 남긴 must-fix 남은 것 없음 표시는 shell로 확인한다.
    """
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    _write_must_fix_marker(wp.REPO)
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    assert _run_hook(hook, _push_line("refs/heads/main"),
                     env_override=True, skip_live_test=True) == 0


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_rejects_crlf_must_fix_marker(wp):
    """CRLF 로 끝나는 표시는 `clear` 로 오인하지 않고 형식 오류로 거부한다 (T-0721).

    기록 writer 는 표시를 LF 정확 한 줄로만 쓴다 — CRLF 표시는 그 writer 의 산출이 아니므로
    우회를 열어 주지 않는다(부재·손상과 같은 fail-closed 처리). 이 판정이 Windows 실패의 모양
    자체였다: 픽스처가 플랫폼 개행으로 표시를 써 훅이 `clear\\r` 를 읽고 보호 push 를 rc1 로
    막았다. LF 환경에서도 그 경우를 태워, 판정을 개행 관용으로 푸는 변경이나 픽스처 개행 퇴행이
    조용히 통과하지 못하게 한다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    marker = wp.REPO / ".project_manager" / ".local" / "release-must-fix"
    marker.parent.mkdir(parents=True, exist_ok=True)
    write_crlf(marker, "clear\n", encoding="ascii")
    assert marker.read_bytes() == b"clear\r\n", "CRLF 주입 실패(이 경우를 시험 못 함)"

    result = _run_hook_result(
        wp.REPO_HOOKS_DIR / "A" / "pre-push", _push_line("refs/heads/main"),
        env_override=True, skip_live_test=True)

    assert result.returncode != 0, "CRLF 표시를 clear 로 받아들여 보호 push 를 통과시킴"
    assert "형식 오류" in result.stderr, result.stderr


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
@pytest.mark.parametrize(
    "protected_state", ["absent", "empty", "blank", "partial", "malformed"])
def test_generated_hook_rejects_when_protected_registry_is_unavailable(
        wp, protected_state):
    """보호목록 부재·빈 파일·부분 기록·형식 손상은 비보호로 오인하지 않고 거부한다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    protected_file = wp.REPO_HOOKS_DIR / "A" / "protected"
    if protected_state == "absent":
        protected_file.unlink()
    elif protected_state == "empty":
        protected_file.write_text("", encoding="utf-8")
    elif protected_state == "blank":
        protected_file.write_text("\n\n", encoding="utf-8")
    elif protected_state == "partial":
        protected_file.write_text("main", encoding="utf-8")
    else:
        protected_file.write_text("main branch\n", encoding="utf-8")

    result = _run_hook_result(
        wp.REPO_HOOKS_DIR / "A" / "pre-push",
        _push_line("refs/heads/main"),
    )

    assert result.returncode != 0
    assert "보호 브랜치 목록" in result.stderr
    if protected_state == "absent":
        assert "보호 브랜치 목록을 찾을 수 없어 push 거부" in result.stderr
    else:
        assert "손상됐거나 훅 재설치 중일 수 있음" in result.stderr
    assert "pm-config repo protected A <목록>" in result.stderr
    assert "pm-update" in result.stderr


@pytest.mark.skipif(
    os.name == "nt" or shutil.which("sh") is None
    or (hasattr(os, "geteuid") and os.geteuid() == 0),
    reason="POSIX 권한 적용 사용자/sh 부재(보호목록 읽기 실패 재현 불가)",
)
def test_generated_hook_unreadable_protected_registry_fails_closed(wp):
    """보호목록 파일을 열 권한이 없으면 목록 없음으로 통과하지 않고 거부한다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    protected_file = wp.REPO_HOOKS_DIR / "A" / "protected"
    protected_file.chmod(0)
    try:
        result = _run_hook_result(
            wp.REPO_HOOKS_DIR / "A" / "pre-push",
            _push_line("refs/heads/main"),
        )
    finally:
        protected_file.chmod(0o644)

    assert result.returncode != 0
    assert "보호 브랜치 목록" in result.stderr


@_SKIP_ON_WINDOWS_GIT_SH_PATH
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_rejects_after_registry_reader_fails_after_one_line(wp, tmp_path):
    """cat이 첫 줄을 낸 뒤 실패하면 부분 git 상태 기록을 판정에 쓰지 않고 거부한다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["feature"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    isolated_bin = _isolated_command_path(tmp_path / "partial-reader-bin", "sh")
    partial_cat = isolated_bin / "cat"
    partial_cat.write_text(
        "#!/bin/sh\n"
        "IFS= read -r first < \"$1\"\n"
        "printf '%s\\n' \"$first\"\n"
        "exit 74\n",
        encoding="utf-8",
    )
    partial_cat.chmod(0o755)

    result = subprocess.run(
        [shutil.which("sh"), git_hook_path(hook)], input=_push_line("refs/heads/main"),
        capture_output=True, text=True,
        env=_protection_env(PATH=str(isolated_bin)),
    )

    assert result.returncode != 0
    assert "손상됐거나 훅 재설치 중일 수 있음" in result.stderr


@_SKIP_ON_WINDOWS_GIT_SH_PATH
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_registry_content_comes_from_single_cat_snapshot(wp, tmp_path):
    """rc0 cat이 낸 문자열이 유일한 목록 git 상태 기록이며 파일을 다시 읽지 않는다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook_dir = wp.REPO_HOOKS_DIR / "A"
    isolated_bin = _isolated_command_path(tmp_path / "altered-reader-bin", "sh")
    altered_cat = isolated_bin / "cat"
    altered_cat.write_text(
        "#!/bin/sh\n"
        "printf 'feature\\n'\n"
        "exit 0\n",
        encoding="utf-8",
    )
    altered_cat.chmod(0o755)

    result = subprocess.run(
        [shutil.which("sh"), git_hook_path(hook_dir / "pre-push")],
        input=_push_line("refs/heads/main"), capture_output=True, text=True,
        env=_protection_env(PATH=str(isolated_bin)),
    )

    assert result.returncode == 0, result.stderr


def test_generated_hook_reads_registry_once_into_snapshot(wp):
    """pre-push는 목록 파일을 cat 한 번으로만 git 상태 기록화하고 다시 열지 않는다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    body = (wp.REPO_HOOKS_DIR / "A" / "pre-push").read_text(encoding="utf-8")

    assert body.count('cat "$protected_file"') == 1
    assert 'done < "$protected_file"' not in body
    assert "protected_source_rc" not in body


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
@pytest.mark.parametrize(
    ("remote_ref", "expected_rc"),
    [("refs/tags/v1.0", 0), ("refs/heads/feature", 1)],
    ids=["tag-does-not-need-registry", "branch-needs-registry"],
)
def test_generated_hook_loads_damaged_registry_only_for_branch_refs(
        wp, remote_ref, expected_rc):
    """tag-only push는 손상 목록과 무관하고 branch push는 목록 미해소 시 거부된다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook_dir = wp.REPO_HOOKS_DIR / "A"
    (hook_dir / "protected").write_text("main", encoding="utf-8")

    result = _run_hook_result(hook_dir / "pre-push", _push_line(remote_ref))

    assert (result.returncode == 0) is (expected_rc == 0)
    if expected_rc:
        assert "보호 브랜치 목록" in result.stderr


@_SKIP_ON_WINDOWS_GIT_SH_PATH
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_does_not_reread_after_cat_snapshot_at_line_boundary(
        wp, tmp_path):
    """rc0 cat git 상태 기록 뒤 파일 재읽기가 없어 뒤쪽 행은 판정에 섞이지 않는다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["feature", "main"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    isolated_bin = _isolated_command_path(tmp_path / "short-reader-bin", "sh")
    partial_cat = isolated_bin / "cat"
    partial_cat.write_text(
        "#!/bin/sh\n"
        "IFS= read -r first < \"$1\"\n"
        "printf '%s\\n' \"$first\"\n"
        "exit 0\n",
        encoding="utf-8",
    )
    partial_cat.chmod(0o755)

    result = subprocess.run(
        [shutil.which("sh"), git_hook_path(hook)], input=_push_line("refs/heads/main"),
        capture_output=True, text=True,
        env=_protection_env(PATH=str(isolated_bin)),
    )

    assert result.returncode == 0, result.stderr


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_rejects_multiline_registry_with_partial_last_row(wp):
    """완성 행 뒤 마지막 행의 종료 개행이 없으면 목록 일부로 판정하지 않고 거부한다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main", "release"], git_runner=FakeGit())
    hook_dir = wp.REPO_HOOKS_DIR / "A"
    (hook_dir / "protected").write_text("main\nrelease", encoding="utf-8")

    result = _run_hook_result(
        hook_dir / "pre-push", _push_line("refs/heads/release"),
        env_override=True, skip_live_test=True,
    )

    assert result.returncode != 0
    assert "손상됐거나 훅 재설치 중일 수 있음" in result.stderr


# 보호 훅 self-test 가 부르는 PM 홈 엔진 대역. 훅은 `engine-root`(= wp.REPO) 아래 board.py 를
# PATH 의 실제 python3 로 실행한다(하한 probe 는 실물 복사). 대역은 호출 한 줄마다
# `<인자>\t<새어 들어온 git 지시 환경 이름들>\t<stdin 첫 줄 repr>` 을 기록 파일에 덧붙이고
# check·run 마다 정한 rc 로 끝난다.
_STUB_WATCHED_GIT_ENV = (
    "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX",
    "GIT_CONFIG_COUNT", "GIT_IMPLICIT_WORK_TREE",
)


def _install_engine_stub(engine_root: Path, log: Path, *, check_rc: int = 0,
                         run_rc: int = 0) -> None:
    tools = engine_root / ".project_manager" / "tools"
    tools.mkdir(parents=True, exist_ok=True)
    shutil.copy(str(TOOLS / "python_floor.py"), str(tools / "python_floor.py"))
    (tools / "board.py").write_text(
        "import os, sys\n"
        f"watched = {_STUB_WATCHED_GIT_ENV!r}\n"
        "leaked = ','.join(name for name in watched if name in os.environ)\n"
        "line = sys.stdin.readline()\n"
        f"with open({str(log)!r}, 'a', encoding='utf-8') as handle:\n"
        "    handle.write(' '.join(sys.argv[1:]) + '\\t' + leaked + '\\t' + repr(line) + '\\n')\n"
        "action = sys.argv[2] if len(sys.argv) > 2 else ''\n"
        f"raise SystemExit({check_rc} if action == 'check' else {run_rc})\n",
        encoding="utf-8")


def _stub_calls(log: Path) -> list[list[str]]:
    """엔진 대역 기록 — 호출마다 [인자, 새어 든 git 환경 이름들, stdin 첫 줄 repr]."""
    if not log.exists():
        return []
    return [line.split("\t") for line in log.read_text(encoding="utf-8").splitlines()]


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
@pytest.mark.parametrize(
    ("missing", "available", "bypass", "unique_message"),
    [
        pytest.param("cat", ("sh", "git"), False, "보호 브랜치 목록을 읽을 cat 명령을 찾을 수 없어",
                     marks=_SKIP_ON_WINDOWS_GIT_SH_PATH),
        ("git", ("sh", "cat", "tr", "date"), False,
         "채택자 자기 검증에 필요한 git 명령을 찾을 수 없어"),
        ("tr", ("sh", "cat", "git", "date"), True,
         "우회 감사에 필요한 tr/date 명령을 찾을 수 없어"),
        ("date", ("sh", "cat", "git", "tr"), True,
         "우회 감사에 필요한 tr/date 명령을 찾을 수 없어"),
        ("python", ("sh", "cat", "git"), False, "Python 3.11+ 필요, 발견: 없음"),
    ],
)
def test_generated_hook_external_command_absence_fails_closed(
        wp, tmp_path, missing, available, bypass, unique_message):
    """pre-push 자식 프로세스 전수 중 self-test 명령 부재는 모두 보호 push를 거부한다.

    전수표: `cat` 보호목록 I/O 건전성→거부, `git` HEAD/clean 판정→거부(단, 명시 우회의
    status만 dirty=unknown), `tr`·`date` 감사 증거→거부, 엔진 판정의 Python launcher→거부
    (PATH 가 `sh`·`cat`·`git` 뿐이라 `dirname` 도 없다). 경로 계산에 쓰이던 `dirname`과
    감사 repo 계산의 `basename`은 제거돼 PATH 의존이 없다.
    """
    adopter = _init_repo(tmp_path / f"missing-{missing}")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    isolated_bin = _isolated_command_path(tmp_path / f"bin-{missing}", *available)
    log = tmp_path / "engine-calls"
    _install_engine_stub(wp.REPO, log)
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit(), check_mode="self-test")
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    env = _protection_env(
        PATH=str(isolated_bin), PM_ALLOW_PROTECTED_PUSH="1")
    if bypass:
        env.update({
            "PM_SKIP_SELF_TEST": "1",
            "PM_SELF_TEST_BYPASS_REASON": "incident",
        })
    else:
        env.pop("PM_SKIP_SELF_TEST", None)
        env.pop("PM_SELF_TEST_BYPASS_REASON", None)

    result = subprocess.run(
        [shutil.which("sh"), git_hook_path(hook)], input=_push_line("refs/heads/main", head),
        capture_output=True, text=True, cwd=adopter, env=env,
    )

    assert result.returncode != 0
    assert unique_message in result.stderr
    if missing == "python":
        assert "채택자 자기 검증 실행 불가" in result.stderr
    assert _stub_calls(log) == []


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_empty_audit_repo_name_fails_closed(wp, tmp_path):
    """감사 직전에 repo 이름이 빈 값이면 로그를 익명 기록하지 않고 고유 진단으로 거부한다."""
    adopter = _init_repo(tmp_path / "empty-audit-repo")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    isolated_bin = _isolated_command_path(
        tmp_path / "empty-audit-repo-bin", "sh", "cat", "git", "tr", "date")
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp,
        "A", ["main"], git_runner=FakeGit(), check_mode="self-test")
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    body = hook.read_text(encoding="utf-8")
    marker = '                if [ -z "$repo_name" ]; then\n'
    assert body.count(marker) == 1
    hook.write_text(
        body.replace(marker, "                repo_name=\n" + marker),
        encoding="utf-8",
    )

    result = subprocess.run(
        [shutil.which("sh"), git_hook_path(hook)],
        input=_push_line("refs/heads/main", head), capture_output=True, text=True,
        cwd=adopter,
        env=_protection_env(
            PATH=str(isolated_bin), PM_ALLOW_PROTECTED_PUSH="1",
            PM_SKIP_SELF_TEST="1", PM_SELF_TEST_BYPASS_REASON="incident"),
    )

    assert result.returncode != 0
    assert "우회 감사 repo 이름을 해소할 수 없어" in result.stderr


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
@pytest.mark.parametrize("failure", ["tr-rc", "date-rc", "date-empty"])
def test_generated_hook_bypass_audit_command_failure_fails_closed(
        wp, tmp_path, failure):
    """우회 감사 명령이 존재해도 비정상 종료하면 보호 push를 거부한다."""
    failing_command = failure.split("-", 1)[0]
    adopter = _init_repo(tmp_path / f"broken-{failure}")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    isolated_bin = _isolated_command_path(
        tmp_path / f"broken-{failing_command}-bin", "sh", "cat", "git", "tr", "date")
    broken = isolated_bin / failing_command
    broken.unlink()
    broken.write_text(
        "#!/bin/sh\nexit 0\n" if failure == "date-empty"
        else "#!/bin/sh\nexit 73\n",
        encoding="utf-8",
    )
    broken.chmod(0o755)
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp,
        "A", ["main"], git_runner=FakeGit(), check_mode="self-test")

    result = subprocess.run(
        [shutil.which("sh"), git_hook_path(wp.REPO_HOOKS_DIR / "A" / "pre-push")],
        input=_push_line("refs/heads/main", head), capture_output=True, text=True,
        cwd=adopter,
        env=_protection_env(
            PATH=str(isolated_bin), PM_ALLOW_PROTECTED_PUSH="1",
            PM_SKIP_SELF_TEST="1", PM_SELF_TEST_BYPASS_REASON="incident"),
    )

    assert result.returncode != 0
    assert ("정규화" if failing_command == "tr" else "시각") in result.stderr


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_python_launcher_absence_fails_closed(wp, tmp_path):
    """release 통과 조건의 Python launcher가 전부 없으면 board가 있어도 보호 push를 거부한다."""
    engine_tools = wp.REPO / ".project_manager" / "tools"
    engine_tools.mkdir(parents=True, exist_ok=True)
    (engine_tools / "board.py").write_text("raise SystemExit(0)\n", encoding="utf-8")
    (engine_tools / "python_floor.py").write_text("raise SystemExit(0)\n", encoding="utf-8")
    isolated_bin = _isolated_command_path(tmp_path / "no-python-bin", "sh", "cat")
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    env = _protection_env(
        PATH=str(isolated_bin), PM_ALLOW_PROTECTED_PUSH="1")

    result = subprocess.run(
        [shutil.which("sh"), git_hook_path(hook)], input=_push_line("refs/heads/main"),
        capture_output=True, text=True, env=env,
    )

    assert result.returncode != 0
    assert "Python 3.11+ 필요" in result.stderr


def test_generated_hooks_do_not_depend_on_path_utilities(wp):
    """두 보호훅의 위치·repo 이름 해소는 셸 확장만 사용해 유틸리티 부재에 영향받지 않는다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    for hook_name in ("pre-push", "pre-commit"):
        body = (wp.REPO_HOOKS_DIR / "A" / hook_name).read_text(encoding="utf-8")
        assert "$(dirname " not in body
        assert "$(basename " not in body
        assert "${0%/*}" in body


def _backslash_hook_dir(wp, tmp_path: Path) -> Path:
    """폴더 경로 안의 구분자가 역슬래시인 훅 폴더. Windows 의 git 이 `core.hooksPath` 로 훅을 부르는 모양.

    Windows 에서는 설치된 훅 폴더 자체가 그 모양이다. POSIX 에서는 역슬래시가 이름 글자라,
    이름에 역슬래시가 든 폴더 하나에 설치된 훅 폴더를 복사해 같은 문자열 모양을 만든다.
    """
    installed = wp.REPO_HOOKS_DIR / "A"
    if os.sep == "\\":
        return installed
    shaped = tmp_path / "C:\\pm\\.project_manager\\.local\\repo-hooks\\A"
    shutil.copytree(installed, shaped)
    return shaped


@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(채택자 자기 검증 훅 실행 불가)")
@pytest.mark.parametrize(
    ("site", "expected_line"),
    [
        ("registry-absent", "    pm-config repo protected A <목록>"),
        ("registry-damaged", "    pm-config repo protected A <목록>"),
        ("self-test-red", "  검증 방법 보기·정하기: pm-config verify A"),
        ("bypass-audit", None),
    ],
    ids=["registry-absent", "registry-damaged", "self-test-red", "bypass-audit"],
)
def test_generated_hook_names_the_repo_from_a_backslash_hook_folder(
        wp, tmp_path, site, expected_line):
    """훅 폴더 경로의 구분자가 역슬래시여도 훅이 내는 저장소 이름은 폴더의 마지막 이름이다.

    쓰는 자리 넷(보호목록 안내 두 곳, self-test 실패의 `pm-config verify` 안내, 우회 감사 기록의
    `repo=` 칸)을 모두 잰다. 훅은 git 모양(`<폴더>/pre-push`)으로 부른다.
    """
    adopter = _init_repo(tmp_path / "adopter")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    _install_engine_stub(wp.REPO, tmp_path / "engine-calls", check_rc=1, run_rc=1)
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit(), check_mode="self-test")
    hook_dir = _backslash_hook_dir(wp, tmp_path)
    if site == "registry-absent":
        (hook_dir / "protected").unlink()
    elif site == "registry-damaged":
        (hook_dir / "protected").write_text("main", encoding="utf-8")
    skip = ({"PM_SKIP_SELF_TEST": "1", "PM_SELF_TEST_BYPASS_REASON": "incident"}
            if site == "bypass-audit" else None)

    result = _run_hook_result(hook_dir / "pre-push", _push_line("refs/heads/main", head),
                              cwd=adopter, env_override=True, env_extra=skip)

    if site == "bypass-audit":
        assert result.returncode == 0, result.stderr
        logged = (hook_dir / "self-test-bypass.log").read_text(encoding="utf-8")
        assert "\trepo=A\tbranch=main\t" in logged, logged
    else:
        assert result.returncode != 0
        assert expected_line in result.stderr.splitlines(), result.stderr


@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(채택자 자기 검증 훅 실행 불가)")
@pytest.mark.parametrize(
    ("check_rc", "expected_actions"),
    [(0, ["check"]), (1, ["check", "run"])],
    ids=["green-record", "check-fails-then-run-passes"],
)
def test_generated_hook_adopter_self_test_passes_without_release_marker_or_skip(
        wp, tmp_path, check_rc, expected_actions):
    """release marker 없는 adopter는 PM_ALLOW만으로 엔진 판정이 green이면 통과한다.

    판정은 PM 홈 엔진의 `regression check --cwd <트리>` 이고, 그것이 rc≠0 일 때만
    `regression run --cwd <트리>` 를 부른다.
    """
    adopter = _init_repo(tmp_path / "adopter-no-release")
    assert not (adopter / "tests" / "test_release_cluster.py").exists()
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    log = tmp_path / "engine-calls"
    _install_engine_stub(wp.REPO, log, check_rc=check_rc, run_rc=0)
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit(), check_mode="self-test")
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"

    result = _run_hook_result(hook, _push_line("refs/heads/main", head),
                              env_override=True, cwd=adopter)

    assert result.returncode == 0, result.stderr
    # 훅은 트리를 `git rev-parse --show-toplevel` 값으로 넘긴다. Windows 에서 그 값은 `C:/…` 라
    # 문자열이 아니라 가리키는 폴더로 비교한다.
    calls = [call[0].split(" --cwd ", 1) for call in _stub_calls(log)]
    assert [command for command, _ in calls] == [
        f"regression {action}" for action in expected_actions]
    assert all(Path(tree).resolve() == adopter.resolve() for _, tree in calls), calls
    assert "채택자 자기 검증: board.py regression check --cwd" in result.stderr


@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(채택자 자기 검증 훅 실행 불가)")
def test_generated_hook_adopter_self_test_red_blocks_even_with_live_skip(wp, tmp_path):
    """adopter 자기 검증은 release skip 플래그로 꺼지지 않고 엔진 판정 RED를 fail-closed 차단한다."""
    adopter = _init_repo(tmp_path / "adopter-red")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    log = tmp_path / "engine-calls"
    _install_engine_stub(wp.REPO, log, check_rc=1, run_rc=23)
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit(), check_mode="self-test")
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"

    result = _run_hook_result(
        hook, _push_line("refs/heads/main", head), env_override=True,
        skip_live_test=True, cwd=adopter)
    assert result.returncode != 0
    assert "채택자 자기 검증 통과 못 함(rc=23)" in result.stderr
    assert "pm-config verify A" in result.stderr
    assert "PM_SKIP_SELF_TEST=1" in result.stderr
    assert "PM_SELF_TEST_BYPASS_REASON='사유'" in result.stderr
    assert [call[0].split()[1] for call in _stub_calls(log)] == ["check", "run"]


@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(채택자 자기 검증 훅 실행 불가)")
@pytest.mark.parametrize(
    ("broken", "reason"),
    [
        ("engine-root", "PM 엔진 board.py 를 못 찾았다 (engine-root sidecar='')"),
        ("board", "PM 엔진 board.py 를 못 찾았다 (engine-root sidecar="),
        ("python_floor", "Python 하한 probe를 못 찾았다 (engine-root sidecar="),
    ],
)
def test_generated_hook_adopter_self_test_unresolved_engine_fails_closed(
        wp, tmp_path, broken, reason):
    """self-test 도 release 와 같은 해소 함수로 PM 홈 엔진을 찾고, 못 찾으면 사유와 함께 거부한다."""
    adopter = _init_repo(tmp_path / f"adopter-no-{broken}")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    log = tmp_path / "engine-calls"
    _install_engine_stub(wp.REPO, log)
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit(), check_mode="self-test")
    tools = wp.REPO / ".project_manager" / "tools"
    if broken == "engine-root":
        (wp.REPO_HOOKS_DIR / "A" / "engine-root").unlink()
    elif broken == "board":
        (tools / "board.py").unlink()
    else:
        (tools / "python_floor.py").unlink()

    result = _run_hook_result(
        wp.REPO_HOOKS_DIR / "A" / "pre-push", _push_line("refs/heads/main", head),
        env_override=True, cwd=adopter)

    assert result.returncode != 0
    assert "채택자 자기 검증 실행 불가 — fail-closed 거부." in result.stderr
    assert reason in result.stderr
    assert "PM_SKIP_SELF_TEST=1" in result.stderr
    assert _stub_calls(log) == []


@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(채택자 자기 검증 훅 실행 불가)")
def test_generated_hook_adopter_self_test_requires_checkout_at_push_sha(wp, tmp_path):
    """다른 ref SHA를 push할 때 현재 checkout 검증으로 false-green을 만들지 않고 거부한다."""
    adopter = _init_repo(tmp_path / "adopter-sha-mismatch")
    log = tmp_path / "engine-calls"
    _install_engine_stub(wp.REPO, log)
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp,
        "A", ["main"], git_runner=FakeGit(), check_mode="self-test")
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"

    assert _run_hook(
        hook, _push_line("refs/heads/main", "deadbeef" * 5),
        env_override=True, cwd=adopter,
    ) != 0
    assert _stub_calls(log) == []


@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(채택자 자기 검증 훅 실행 불가)")
def test_generated_hook_adopter_missing_contract_fails_closed(wp, tmp_path):
    """gate-contract 부재는 명시 사유로 거부한다(엔진을 부르지 않는다)."""
    adopter = _init_repo(tmp_path / "adopter-contract-absent")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    log = tmp_path / "engine-calls"
    _install_engine_stub(wp.REPO, log)
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit(), check_mode="self-test")
    (wp.REPO_HOOKS_DIR / "A" / "gate-contract").unlink()

    result = _run_hook_result(
        wp.REPO_HOOKS_DIR / "A" / "pre-push",
        _push_line("refs/heads/main", head), env_override=True, cwd=adopter)
    assert result.returncode != 0
    assert "repo 통과 조건 스코프 미해소" in result.stderr
    assert _stub_calls(log) == []


@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(채택자 자기 검증 훅 실행 불가)")
def test_generated_hook_adopter_dirty_worktree_is_rejected_with_exact_reason(wp, tmp_path):
    """HEAD가 push SHA와 같아도 dirty 현재 트리는 그 SHA의 증거가 아니므로 명시 거부한다."""
    adopter = _init_repo(tmp_path / "adopter-dirty")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    (adopter / "README.md").write_text("dirty masking change\n", encoding="utf-8")
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp,
        "A", ["main"], git_runner=FakeGit(), check_mode="self-test")

    result = _run_hook_result(
        wp.REPO_HOOKS_DIR / "A" / "pre-push",
        _push_line("refs/heads/main", head), env_override=True, cwd=adopter)
    assert result.returncode != 0
    assert "dirty 워킹트리" in result.stderr
    assert "clean checkout" in result.stderr


@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(채택자 자기 검증 훅 실행 불가)")
def test_generated_hook_adopter_multi_ref_same_sha_runs_self_test_once(wp, tmp_path):
    """C — 같은 SHA의 보호 ref 두 개는 SHA memoization으로 엔진 판정을 1회만 부른다."""
    adopter = _init_repo(tmp_path / "adopter-multi-ref")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    log = tmp_path / "engine-calls"
    _install_engine_stub(wp.REPO, log, check_rc=0)
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp,
        "A", ["main", "release"], git_runner=FakeGit(), check_mode="self-test")
    stdin = (
        _push_line("refs/heads/main", head)
        + _push_line("refs/heads/release", head)
    )

    result = _run_hook_result(
        wp.REPO_HOOKS_DIR / "A" / "pre-push", stdin,
        env_override=True, cwd=adopter)
    assert result.returncode == 0, result.stderr
    calls = _stub_calls(log)
    assert len(calls) == 1 and calls[0][0].startswith("regression check --cwd ")


@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(채택자 자기 검증 훅 실행 불가)")
def test_generated_hook_adopter_engine_cannot_steal_next_push_ref(wp, tmp_path):
    """엔진 호출의 stdin 은 막혀 있어 다음 보호 ref 줄을 읽지 못하고, 그 ref 도 따로 검사된다."""
    adopter = _init_repo(tmp_path / "adopter-stdin-isolation")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    different_sha = "deadbeef" * 5
    log = tmp_path / "engine-calls"
    _install_engine_stub(wp.REPO, log, check_rc=0)
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp,
        "A", ["main", "release"], git_runner=FakeGit(), check_mode="self-test")
    stdin = (
        _push_line("refs/heads/main", head)
        + _push_line("refs/heads/release", different_sha)
    )

    result = _run_hook_result(
        wp.REPO_HOOKS_DIR / "A" / "pre-push", stdin,
        env_override=True, cwd=adopter)

    assert result.returncode != 0
    assert "채택자 자기 검증 기준을 push SHA에 고정할 수 없어 거부" in result.stderr
    calls = _stub_calls(log)
    assert len(calls) == 1 and calls[0][2] == repr("")


@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(채택자 자기 검증 훅 실행 불가)")
def test_generated_hook_adopter_bypass_requires_approval_reason_and_audits(wp, tmp_path):
    """신규 self-test 우회는 PM_ALLOW와 사유를 모두 요구하고 성공 시 loud+영속 기록한다."""
    adopter = _init_repo(tmp_path / "adopter-bypass")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp,
        "A", ["main"], git_runner=FakeGit(), check_mode="self-test")
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    hook_text = hook.read_text(encoding="utf-8")
    assert "printf '%s\\trepo=%s\\tbranch=%s\\tsha=%s\\tdirty=%s\\treason=%s\\n'" in hook_text
    bypass_sha = "deadbeef" * 5  # 현재 HEAD와 일부러 다름 — 우회는 pin 증거 생성도 건너뛴다.
    line = _push_line("refs/heads/main", bypass_sha)
    skip = {"PM_SKIP_SELF_TEST": "1", "PM_SELF_TEST_BYPASS_REASON": "incident INC-42"}
    (adopter / "untracked-during-incident").write_text("dirty\n", encoding="utf-8")

    no_approval = _run_hook_result(hook, line, cwd=adopter, env_extra=skip)
    assert no_approval.returncode != 0
    assert "보호 브랜치 'main' 로의 push 거부" in no_approval.stderr

    no_reason = _run_hook_result(
        hook, line, cwd=adopter, env_override=True,
        env_extra={"PM_SKIP_SELF_TEST": "1", "PM_SELF_TEST_BYPASS_REASON": "   "})
    assert no_reason.returncode != 0
    assert "PM_SELF_TEST_BYPASS_REASON" in no_reason.stderr

    bypassed = _run_hook_result(
        hook, line, cwd=adopter, env_override=True, env_extra=skip)
    assert bypassed.returncode == 0, bypassed.stderr
    assert "[pm 보호 가드·감사]" in bypassed.stderr
    assert "incident INC-42" in bypassed.stderr
    audit = wp.REPO_HOOKS_DIR / "A" / "self-test-bypass.log"
    logged = audit.read_text(encoding="utf-8")
    assert "repo=A" in logged and "branch=main" in logged
    assert f"sha={bypass_sha}" in logged and "dirty=true" in logged
    assert "reason=incident INC-42" in logged


@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(채택자 우회 감사 검사 불가)")
def test_generated_hook_adopter_bypass_neutralizes_tab_in_reason(wp, tmp_path):
    """C — 우회 사유 TAB은 공백으로 중화해 감사 필드를 위조하지 못한다."""
    adopter = _init_repo(tmp_path / "adopter-bypass-tab")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp,
        "A", ["main"], git_runner=FakeGit(), check_mode="self-test")

    result = _run_hook_result(
        wp.REPO_HOOKS_DIR / "A" / "pre-push", _push_line("refs/heads/main", head),
        cwd=adopter, env_override=True,
        env_extra={
            "PM_SKIP_SELF_TEST": "1",
            "PM_SELF_TEST_BYPASS_REASON": "incident\tdirty=false",
        })
    assert result.returncode == 0, result.stderr
    logged = (wp.REPO_HOOKS_DIR / "A" / "self-test-bypass.log").read_text(
        encoding="utf-8")
    assert "reason=incident dirty=false" in logged
    assert "reason=incident\tdirty=false" not in logged


@_SKIP_ON_WINDOWS_GIT_SH_PATH
@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(채택자 우회 status 검사 불가)")
def test_generated_hook_adopter_bypass_status_failure_is_quiet_unknown(wp, tmp_path):
    """C — 우회 status 실패 stderr는 숨기고 감사 dirty=unknown만 남긴다."""
    adopter = _init_repo(tmp_path / "adopter-bypass-status-failure")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    real_git = shutil.which("git")
    bin_dir = tmp_path / "status-fail-bin"
    bin_dir.mkdir()
    wrapper = bin_dir / "git"
    wrapper.write_text(
        "#!/bin/sh\n"
        "case \" $* \" in *\" status \"*)\n"
        "  echo 'fatal: injected status failure' >&2\n"
        "  exit 77\n"
        "esac\n"
        f"exec {shlex.quote(real_git)} \"$@\"\n",
        encoding="utf-8",
    )
    wrapper.chmod(0o755)
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp,
        "A", ["main"], git_runner=FakeGit(), check_mode="self-test")

    result = _run_hook_result(
        wp.REPO_HOOKS_DIR / "A" / "pre-push", _push_line("refs/heads/main", head),
        cwd=adopter, env_override=True,
        env_extra={
            "PATH": f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}",
            "PM_SKIP_SELF_TEST": "1", "PM_SELF_TEST_BYPASS_REASON": "incident",
        })
    assert result.returncode == 0, result.stderr
    assert "fatal: injected status failure" not in result.stderr
    assert "dirty=unknown" in result.stderr
    logged = (wp.REPO_HOOKS_DIR / "A" / "self-test-bypass.log").read_text(
        encoding="utf-8")
    assert "dirty=unknown" in logged


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_adopter_bypass_without_git_records_unknown(wp, tmp_path):
    """git이 없어도 명시 우회는 통과하고 status 불명은 dirty=unknown으로 감사한다."""
    adopter = tmp_path / "adopter-bypass-no-git"
    adopter.mkdir()
    isolated_bin = _isolated_command_path(
        tmp_path / "bypass-no-git-bin", "sh", "cat", "tr", "date")
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp,
        "A", ["main"], git_runner=FakeGit(), check_mode="self-test")
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"

    result = subprocess.run(
        [shutil.which("sh"), git_hook_path(hook)], input=_push_line("refs/heads/main", "deadbeef"),
        capture_output=True, text=True, cwd=adopter,
        env=_protection_env(
            PATH=str(isolated_bin), PM_ALLOW_PROTECTED_PUSH="1",
            PM_SKIP_SELF_TEST="1", PM_SELF_TEST_BYPASS_REASON="incident"),
    )

    assert result.returncode == 0, result.stderr
    logged = (wp.REPO_HOOKS_DIR / "A" / "self-test-bypass.log").read_text(
        encoding="utf-8")
    assert "dirty=unknown" in logged
    assert "dirty=unknown" in result.stderr


@pytest.mark.skipif(shutil.which("sh") is None or not hasattr(os, "symlink"),
                    reason="POSIX sh/symlink 부재(감사 로그 모양 검사 불가)")
def test_generated_hook_adopter_bypass_rejects_symlink_audit_log(wp, tmp_path):
    """B1 — /dev/null 등 symlink 감사 채널에는 성공/기록을 거짓 주장하지 않는다."""
    adopter = _init_repo(tmp_path / "adopter-bypass-symlink")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp,
        "A", ["main"], git_runner=FakeGit(), check_mode="self-test")
    audit = wp.REPO_HOOKS_DIR / "A" / "self-test-bypass.log"
    audit.symlink_to(os.devnull)

    result = _run_hook_result(
        wp.REPO_HOOKS_DIR / "A" / "pre-push", _push_line("refs/heads/main", head),
        cwd=adopter, env_override=True,
        env_extra={"PM_SKIP_SELF_TEST": "1", "PM_SELF_TEST_BYPASS_REASON": "incident"})
    assert result.returncode != 0
    assert "감사 로그가 일반 파일이 아님" in result.stderr
    assert "  기록:" not in result.stderr


@pytest.mark.skipif(os.name == "nt" or shutil.which("sh") is None,
                    reason="POSIX 파일 권한/sh 부재(감사 append 실패 재현 불가)")
def test_generated_hook_adopter_bypass_rejects_unwritable_audit_log(wp, tmp_path):
    """C — 일반 파일이어도 append 실패하면 우회를 fail-closed 거부한다."""
    adopter = _init_repo(tmp_path / "adopter-bypass-unwritable")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp,
        "A", ["main"], git_runner=FakeGit(), check_mode="self-test")
    audit = wp.REPO_HOOKS_DIR / "A" / "self-test-bypass.log"
    audit.write_text("existing audit\n", encoding="utf-8")
    audit.chmod(0)
    try:
        result = _run_hook_result(
            wp.REPO_HOOKS_DIR / "A" / "pre-push", _push_line("refs/heads/main", head),
            cwd=adopter, env_override=True,
            env_extra={"PM_SKIP_SELF_TEST": "1", "PM_SELF_TEST_BYPASS_REASON": "incident"})
    finally:
        audit.chmod(0o600)
    assert result.returncode != 0
    assert "감사 로그 기록 실패" in result.stderr


@_SKIP_ON_WINDOWS_GIT_SH_PATH
@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(Git local env 파생 검사 불가)")
def test_generated_hook_derives_and_unsets_git_local_env_for_status_and_test(wp, tmp_path):
    """A2 — Git 권위 목록의 확장 변수도 status와 엔진 호출 양쪽 전에 제거한다."""
    adopter = _init_repo(tmp_path / "adopter-derived-git-env")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    real_git = shutil.which("git")
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    status_seen = tmp_path / "status-env-clean"
    wrapper = bin_dir / "git"
    wrapper.write_text(
        "#!/bin/sh\n"
        "case \" $* \" in *\" status \"*)\n"
        "  test -z \"${GIT_CONFIG_COUNT-}${GIT_IMPLICIT_WORK_TREE-}\" || exit 79\n"
        f"  printf ok > {shlex.quote(str(status_seen))}\n"
        "esac\n"
        f"exec {shlex.quote(real_git)} \"$@\"\n",
        encoding="utf-8",
    )
    wrapper.chmod(0o755)
    log = tmp_path / "engine-calls"
    _install_engine_stub(wp.REPO, log, check_rc=0)
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit(), check_mode="self-test")

    result = _run_hook_result(
        wp.REPO_HOOKS_DIR / "A" / "pre-push", _push_line("refs/heads/main", head),
        cwd=adopter, env_override=True,
        env_extra={
            "PATH": f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}",
            "GIT_CONFIG_COUNT": "0", "GIT_IMPLICIT_WORK_TREE": "1",
        })
    assert result.returncode == 0, result.stderr
    assert status_seen.read_text(encoding="utf-8") == "ok"
    calls = _stub_calls(log)
    assert len(calls) == 1
    leaked = calls[0][1].split(",")
    assert "GIT_CONFIG_COUNT" not in leaked and "GIT_IMPLICIT_WORK_TREE" not in leaked


@_SKIP_ON_WINDOWS_GIT_SH_PATH
@pytest.mark.skipif(shutil.which("sh") is None or shutil.which("git") is None,
                    reason="POSIX sh/git 부재(Git local env 대체 검사 불가)")
def test_generated_hook_git_local_env_query_failure_uses_legacy_fallback(wp, tmp_path):
    """A2 — `--local-env-vars` 실패 시 기존 7개 대체로 status/엔진 호출을 계속 안전 실행한다."""
    adopter = _init_repo(tmp_path / "adopter-git-env-fallback")
    head = _git(adopter, "rev-parse", "HEAD").stdout.strip()
    real_git = shutil.which("git")
    bin_dir = tmp_path / "fallback-bin"
    bin_dir.mkdir()
    status_seen = tmp_path / "fallback-status-clean"
    wrapper = bin_dir / "git"
    wrapper.write_text(
        "#!/bin/sh\n"
        "if [ \"$1 $2\" = \"rev-parse --local-env-vars\" ]; then exit 91; fi\n"
        "case \" $* \" in *\" status \"*)\n"
        "  test -z \"${GIT_PREFIX-}\" || exit 79\n"
        f"  printf ok > {shlex.quote(str(status_seen))}\n"
        "esac\n"
        f"exec {shlex.quote(real_git)} \"$@\"\n",
        encoding="utf-8",
    )
    wrapper.chmod(0o755)
    log = tmp_path / "engine-calls"
    _install_engine_stub(wp.REPO, log, check_rc=0)
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit(), check_mode="self-test")

    result = _run_hook_result(
        wp.REPO_HOOKS_DIR / "A" / "pre-push", _push_line("refs/heads/main", head),
        cwd=adopter, env_override=True,
        env_extra={
            "PATH": f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}",
            "GIT_PREFIX": "sentinel/",
        })
    assert result.returncode == 0, result.stderr
    assert status_seen.read_text(encoding="utf-8") == "ok"
    calls = _stub_calls(log)
    assert len(calls) == 1 and "GIT_PREFIX" not in calls[0][1].split(",")


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_install_protected_hook_rejects_legacy_unresolved_mode(wp):
    """신규 설치는 B1 낮춤 전의 unresolved sidecar를 더 만들 수 없다."""
    _mk_bare_placeholder(wp, "A")
    with pytest.raises(ValueError, match="알 수 없는 보호 push 검사 모드"):
        _install_for_test(wp,
            "A", ["main"], git_runner=FakeGit(), check_mode="unresolved")


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_pm_allow_engine_absent_fail_closed(wp):
    """생성 훅 직접 실행 — PM_ALLOW=1·PM_SKIP 없음인데 engine-root 가 가리키는 PM 홈에 board.py 가
    없으면 fail-closed 거부 (T-0223·codex r2).

    라이브 시험 통과 조건 승격: PM_ALLOW 만으론 더는 보호 push 를 통과시키지 않는다. engine-root sidecar 는
    PM 홈(=proj)을 가리키는데 이 fixture proj 엔 `.project_manager/tools/board.py` 가 없으므로 통과 조건을
    못 돌려 fail-closed(rc≠0)한다 — 무력화 방지. (board.py 는 슬롯 아닌 PM 홈 소유임을 반영·codex r2.)
    """
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    # engine-root sidecar 는 PM 홈(proj)을 가리키지만 proj 엔 board.py 없음.
    assert (wp.REPO_HOOKS_DIR / "A" / "engine-root").exists()
    assert not (wp.REPO / ".project_manager" / "tools" / "board.py").exists()
    assert _run_hook(hook, _push_line("refs/heads/main"), env_override=True) != 0


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_engine_root_sidecar_absent_fail_closed(wp):
    """생성 훅 직접 실행 — engine-root sidecar 자체가 없으면 PM_ALLOW=1 이어도 fail-closed 거부 (T-0223 DoD ③).

    sidecar 부재/경로 무효 = board.py 미해소 → 기존 fail-closed 2분기 메시지 유지. 설치 후 sidecar 를
    지워 재현(설치자가 안 썼거나 유실된 경우) — 통과 조건을 못 돌리면 무력화 방지로 거부한다.
    """
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    (wp.REPO_HOOKS_DIR / "A" / "engine-root").unlink()   # sidecar 제거.
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    assert _run_hook(hook, _push_line("refs/heads/main"), env_override=True) != 0


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_skip_alone_without_pm_allow_hard_blocks(wp):
    """생성 훅 직접 실행 — PM_SKIP_LIVE_TEST=1 단독(PM_ALLOW 없음)은 여전히 T-0076 하드 차단 (reviewer 권고 가드).

    승인(PM_ALLOW)과 검증 스킵(PM_SKIP)은 별개 스위치 — skip 만으론 보호 push 를 열지 못한다. 이 가드가
    없으면 향후 PM_SKIP 체크가 하드차단보다 앞으로 이동해도(통과 조건 조용히 무력화) 안 잡힌다. skip 만 켜고
    PM_ALLOW 를 안 주면 하드 차단(rc≠0)을 직접 단언한다.
    """
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    assert _run_hook(hook, _push_line("refs/heads/main"),
                     env_override=False, skip_live_test=True) != 0


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_tag_push_unaffected(wp):
    """생성 훅 직접 실행 — tag push 는 보호 브랜치가 아니라 통과(rc 0)·PM_ALLOW/라이브 시험 통과 조건 무관 (T-0076·T-0223).

    remote ref 가 `refs/tags/*` 면 보호 판정 대상이 아니다 → PM_ALLOW=1 이어도 라이브 시험 통과 조건을
    타지 않고 통과(board.py 미호출·hermetic). tag 시맨틱 회귀 무변경 단언.
    """
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    assert _run_hook(hook, _push_line("refs/tags/v1.0"), env_override=True) == 0


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_reads_sidecar_protected_list(wp):
    """생성 훅 직접 실행 — 보호 판정은 sidecar(`protected`)를 읽는다 (generic 훅·T-0076).

    같은 훅 본문이라도 sidecar 목록에 따라 거부/통과가 갈린다 → 훅이 sidecar 를 읽음을 증명.
    `release` 만 보호 목록이면 main push 는 통과(목록에 없음)·release push 는 거부.
    """
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["release"], git_runner=FakeGit())  # main 은 목록에 없음
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    assert _run_hook(hook, _push_line("refs/heads/main")) == 0       # 목록에 없으니 통과
    assert _run_hook(hook, _push_line("refs/heads/release")) != 0    # 목록에 있으니 거부


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_hook_multi_ref_rejects_if_any_protected(wp):
    """생성 훅 직접 실행 — 여러 ref push 중 하나라도 보호목록이면 거부 (T-0076)."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-push"
    stdin = _push_line("refs/heads/feat-x") + _push_line("refs/heads/main")
    assert _run_hook(hook, stdin) != 0


# ════════════════════════════════════════════════════════════════════════
# 보호 브랜치 pre-commit 가드 (T-0415·ADR-0071) — 설치(같은 등록) + 훅 직접 실행
# ════════════════════════════════════════════════════════════════════════
# pre-push 와 **같은 훅 디렉토리·같은 sidecar(`protected`)·같은 hooksPath 등록**을 탄다(신규
# 신규 장치 0). 판정은 `git symbolic-ref --short HEAD` 이므로 훅 직접 실행도 *실 git 작업트리*
# 안에서 돌려야 한다(`cwd` = 그 브랜치가 체크아웃된 repo) — 그래서 `_git_required`.


def _run_commit_hook(hook_path: Path, cwd: Path, *, allow: bool = False) -> int:
    """생성된 pre-commit 훅을 `sh` 로 직접 실행하고 종료코드를 반환한다 (T-0415).

    pre-push 와 달리 stdin 계약이 없다 — 판정 입력은 **cwd 의 현재 브랜치**(git symbolic-ref)와
    훅 옆 sidecar `protected` 뿐이다. `allow` 면 `PM_ALLOW_PROTECTED_COMMIT=1`(사용자 명시 OK
    escape)을 환경에 둔다(아니면 부모 env 에서 제거해 오염 차단·`_run_hook` 와 같은 방식).
    """
    env = _protection_env()
    if allow:
        env["PM_ALLOW_PROTECTED_COMMIT"] = "1"
    else:
        env.pop("PM_ALLOW_PROTECTED_COMMIT", None)
    result = subprocess.run(
        ["sh", git_hook_path(hook_path)], cwd=str(cwd),
        capture_output=True, text=True, env=env,
    )
    return result.returncode


def test_install_protected_hook_writes_pre_commit_too(wp):
    """install_protected_hook — pre-push 옆에 pre-commit 훅도 쓴다(0755·POSIX sh·T-0415).

    엔진 업그레이드 자가치유가 성립하려면 *설치자*가 두 훅을 다 깔아야 한다 — 재설치 트리거
    (repo add·worktree add·pm_update sync)는 이 함수 하나만 부르기 때문이다."""
    _mk_bare_placeholder(wp, "A")
    assert _install_for_test(wp, "A", ["main"], git_runner=FakeGit()) is True
    commit_hook = wp.REPO_HOOKS_DIR / "A" / "pre-commit"
    assert commit_hook.exists(), "pre-commit 훅이 설치되지 않음(T-0415 미배포)"
    assert commit_hook.read_text(encoding="utf-8").startswith("#!/bin/sh")
    # 실행권한 없으면 git 이 훅을 조용히 건너뛴다(침묵 무력화) — pre-push 와 같은 0755.
    if posix_mode_supported():
        assert commit_hook.stat().st_mode & 0o111, "pre-commit 훅에 실행권한 없음"
    # sidecar 는 두 훅 공용(별도 목록 파일 신설 0).
    assert (wp.REPO_HOOKS_DIR / "A" / "protected").read_text(
        encoding="utf-8").splitlines() == ["main"]


def test_install_protected_hook_bare_absent_writes_no_pre_commit(wp):
    """bare 부재 → pre-commit 도 미생성(no-op·회사 repo 무영향 계약과 같은 방식·T-0415)."""
    assert _install_for_test(wp, "A", ["main"], git_runner=FakeGit()) is False
    assert not (wp.REPO_HOOKS_DIR / "A" / "pre-commit").exists()


# ── 설치 산출물 명세 = 단일 진실 (T-0415·메타가드) ────────────────────────────
# 설치와 일치 판정(pm_update)이 각자 목록을 들면 한쪽만 자라 조용히 갈라진다 — 실제로 그 클래스가
# 연달아 났다(읽기 실패 항목 누락 → 실행 비트 항목 누락). 아래 가드는 "install 이 쓰는 것" 과
# "명세가 말하는 것" 을 **실행/소스 양쪽에서** 묶어, 다음에 install 이 뭔가를 더 쓰면 명세를
# 고칠 수밖에 없게 한다(그러면 판정은 명세를 읽으므로 자동으로 따라간다).


def test_installed_files_match_artifact_spec(wp):
    """**메타가드(실행)** — install 이 실제로 만든 파일 집합 == `protected_hook_artifacts` 명세.

    install 이 명세 밖 파일을 하나 더 쓰면(또는 명세에 있는 걸 안 쓰면) 여기서 깨진다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main", "release"], git_runner=FakeGit())
    on_disk = {p.name for p in (wp.REPO_HOOKS_DIR / "A").iterdir()}
    spec = {a.path.name for a in protected_hooks.protected_hook_artifacts(pm_paths.home_at(wp.REPO), "A", ["main", "release"])}
    assert on_disk == spec, (
        "install 산출물과 명세(protected_hook_artifacts)가 어긋난다 — 판정(pm_update)이 명세를 "
        f"읽으므로 그 차이는 곧 미검사 항목이다: 디스크={sorted(on_disk)} 명세={sorted(spec)}")


def test_installed_artifact_contents_and_modes_match_spec(wp):
    """**메타가드(실행)** — 각 산출물의 *내용*과 *실행권한*이 명세대로다(판정이 보는 그 값)."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    for artifact in protected_hooks.protected_hook_artifacts(pm_paths.home_at(wp.REPO), "A", ["main"]):
        assert artifact.path.read_text(encoding="utf-8") == artifact.content, \
            f"{artifact.path.name} 내용이 명세와 다름"
        is_executable = bool(artifact.path.stat().st_mode & 0o111)
        if artifact.executable and posix_mode_supported():
            assert is_executable, \
                f"{artifact.path.name} 실행권한 없음 — git 이 훅을 조용히 건너뛴다"
        # sidecar 는 0644로 설치되며 실행권한을 *요구하지 않는다* — 명세 flag 와 일치.


def test_install_protected_hook_writes_only_through_artifact_spec():
    """**메타가드(소스)** — install은 명세 순회+공용 atomic writer만 쓴다.

    실행 메타가드는 "결과 집합" 을 보고, 이건 "경로" 를 본다 — 누군가 명세를 우회해 파일을
    직접 쓰면(다음 항목 누락의 씨앗) 여기서 잡힌다."""
    src = Path(protected_hooks.__file__).read_text(encoding="utf-8")
    body = src.split("def install_protected_hook(", 1)[1].split("\ndef ", 1)[0]
    writes = [line.strip() for line in body.splitlines()
              if ".write_text(" in line or ".chmod(" in line or "os.replace(" in line]
    assert writes == [], f"install 이 atomic writer 밖에서 파일을 쓴다: {writes}"
    assert body.count("_atomic_write_protected_artifact(artifact)") == 1

    writer = src.split("def _atomic_write_protected_artifact(", 1)[1].split("\ndef ", 1)[0]
    assert "tempfile.mkstemp(" in writer and "dir=artifact.path.parent" in writer
    assert "tmp.chmod(" in writer
    assert "fs.atomic_replace(tmp, artifact.path)" in writer


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_commit_hook_rejects_protected_branch(wp, tmp_path):
    """생성 pre-commit 훅 직접 실행 — 현재 브랜치가 보호목록(main)이면 거부(rc≠0) (T-0415)."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main", "develop"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-commit"
    wc = _init_repo(tmp_path / "wc")          # `main` 체크아웃 상태
    assert _run_commit_hook(hook, wc) != 0


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_commit_hook_rejects_without_dirname_in_path(wp, tmp_path):
    """pre-commit도 경로 유틸리티 없이 훅 옆 보호목록을 찾아 main commit을 거부한다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-commit"
    wc = _init_repo(tmp_path / "wc-no-dirname")
    isolated_bin = _isolated_command_path(tmp_path / "commit-bin", "sh", "git")
    assert not (isolated_bin / "dirname").exists()

    result = subprocess.run(
        [shutil.which("sh"), git_hook_path(hook)], cwd=wc, capture_output=True, text=True,
        env=_protection_env(PATH=str(isolated_bin)),
    )

    assert result.returncode != 0
    assert "보호 브랜치 'main'" in result.stderr


@_SKIP_ON_WINDOWS_GIT_SH_PATH
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_commit_hook_missing_git_fails_closed(wp, tmp_path):
    """git 부재를 detached HEAD로 오인하지 않고 현재 브랜치 판정 불가로 거부한다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-commit"
    isolated_bin = _isolated_command_path(tmp_path / "commit-no-git-bin", "sh")

    result = subprocess.run(
        [shutil.which("sh"), git_hook_path(hook)], cwd=tmp_path,
        capture_output=True, text=True, env=_protection_env(PATH=str(isolated_bin)),
    )

    assert result.returncode != 0
    assert "git 명령" in result.stderr


@_SKIP_ON_WINDOWS_GIT_SH_PATH
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_commit_hook_empty_branch_name_fails_closed(wp, tmp_path):
    """symbolic-ref가 rc0이지만 빈 이름이면 비보호 브랜치로 흘려보내지 않는다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-commit"
    isolated_bin = _isolated_command_path(tmp_path / "commit-empty-branch-bin", "sh")
    empty_git = isolated_bin / "git"
    empty_git.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    empty_git.chmod(0o755)

    result = subprocess.run(
        [shutil.which("sh"), git_hook_path(hook)], cwd=tmp_path,
        capture_output=True, text=True, env=_protection_env(PATH=str(isolated_bin)),
    )

    assert result.returncode != 0
    assert "브랜치 없는 HEAD" in result.stderr


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_commit_hook_real_git_rc128_fails_closed(wp, tmp_path):
    """실제 git의 브랜치 판정 rc128을 정상 detached로 오인하지 않는다.

    `git symbolic-ref` 는 detached(rc1) 와 "저장소가 아님"(rc128) 을 둘 다 rc≠0 으로 답한다.
    훅은 둘 다 차단한다(T-1065 — 브랜치 없는 HEAD 와 판정 불가는 한 분기). rc128 을 내는 자리는 **깨진 gitfile** 이다 —
    `.git` 이 없는 곳을 찾아 올라가는 대신, 자기 트리가 스스로 "내 저장소는 여기"라고
    가리킨 곳이 없다고 선언한다. 실 git 이 실제로 rc128 로 답하므로 이 테스트가 지키는
    "실제 git 의 rc 규약" 검사가 그대로 남는다(PATH 대역·경계 env 를 쓰지 않는다).
    """
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-commit"
    outside_repo = tmp_path / "not-a-repository"
    outside_repo.mkdir()
    (outside_repo / ".git").write_text(
        f"gitdir: {tmp_path / 'no-such-git-dir'}\n", encoding="utf-8",
    )
    probe = subprocess.run(
        [_GIT, "symbolic-ref", "-q", "--short", "HEAD"], cwd=outside_repo,
        capture_output=True, text=True, env=_protection_env(),
    )
    assert probe.returncode == 128, probe.stderr

    result = subprocess.run(
        [shutil.which("sh"), git_hook_path(hook)], cwd=outside_repo,
        capture_output=True, text=True, env=_protection_env(),
    )

    assert result.returncode != 0
    assert "브랜치 없는 HEAD" in result.stderr


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_commit_hook_allows_feature_branch(wp, tmp_path):
    """생성 pre-commit 훅 직접 실행 — 비보호 브랜치는 통과(rc 0) (T-0415·정상 작업 경로)."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main", "develop"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-commit"
    wc = _init_repo(tmp_path / "wc")
    _git(wc, "checkout", "-q", "-b", "work/x")
    assert _run_commit_hook(hook, wc) == 0


def _run_commit_hook_result(hook_path: Path, cwd: Path, *, allow: bool) -> subprocess.CompletedProcess:
    """생성 pre-commit 훅을 sh 로 직접 실행한 결과(rc·stderr) — `_run_commit_hook` 과 같은 env 규칙."""
    env = _protection_env()
    if allow:
        env["PM_ALLOW_PROTECTED_COMMIT"] = "1"
    else:
        env.pop("PM_ALLOW_PROTECTED_COMMIT", None)
    return subprocess.run(["sh", git_hook_path(hook_path)], cwd=str(cwd), capture_output=True, text=True, env=env)


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_commit_hook_refuses_branchless_head(wp, tmp_path):
    """생성 pre-commit 훅 직접 실행 — 브랜치 없는 HEAD 의 commit 을 거부한다 (T-1065 보정 R2·ADR-0071 개정).

    새 슬롯은 브랜치 없이 만들어지고, 그 HEAD 에서 한 커밋은 뒤의 `task branch`·`switch`·슬롯 제거 때
    어느 브랜치에도 남지 않는다. 보호 브랜치가 아닌 sha 위 detached 도 거부한다. 거부 문구는 작업 브랜치를
    만드는 명령·기존 브랜치로 옮기는 명령·승인값을 싣는다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-commit"
    wc = _init_repo(tmp_path / "wc")
    _git(wc, "checkout", "-q", "-b", "work/x")
    _git(wc, "commit", "-q", "--allow-empty", "-m", "feature tip")
    _git(wc, "checkout", "-q", "--detach", "HEAD")   # 비보호 sha 위 detached
    assert subprocess.run([_GIT, "-C", str(wc), "symbolic-ref", "-q", "HEAD"],
                          capture_output=True).returncode != 0

    result = _run_commit_hook_result(hook, wc, allow=False)

    assert result.returncode == 1, result.stderr
    assert "브랜치 없는 HEAD" in result.stderr
    assert "task branch" in result.stderr
    assert "worktree_pool.py switch" in result.stderr
    assert "PM_ALLOW_PROTECTED_COMMIT=1" in result.stderr


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_commit_hook_branchless_head_passes_with_user_ack(wp, tmp_path):
    """역방향 — 브랜치 없는 HEAD 라도 `PM_ALLOW_PROTECTED_COMMIT=1`(사용자 명시 OK)이면 통과하고,
    같은 트리를 작업 브랜치에 앉히면 승인값 없이 통과한다 (T-1065 보정 R2)."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-commit"
    wc = _init_repo(tmp_path / "wc")
    _git(wc, "checkout", "-q", "--detach", "HEAD")

    acked = _run_commit_hook_result(hook, wc, allow=True)
    assert acked.returncode == 0, acked.stderr
    assert acked.stderr == ""

    _git(wc, "checkout", "-q", "-b", "work/x")
    assert _run_commit_hook(hook, wc) == 0


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_commit_hook_pm_allow_passes_protected(wp, tmp_path):
    """생성 pre-commit 훅 직접 실행 — `PM_ALLOW_PROTECTED_COMMIT=1` 이면 보호 브랜치도 통과 (T-0415).

    `PM_ALLOW_PROTECTED_PUSH` 와 같은 방식 시맨틱의 단일 escape — 사용자 명시 OK 용이고 PM 이 스스로
    쓰지 않는다(pm_role §보호 브랜치 가드). commit 단계엔 검증할 라이브 시험 통과 조건이 없어 2단
    분리(PM_SKIP_LIVE_TEST 식)는 두지 않는다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-commit"
    wc = _init_repo(tmp_path / "wc")
    assert _run_commit_hook(hook, wc, allow=True) == 0


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_commit_hook_reads_sidecar_protected_list(wp, tmp_path):
    """생성 pre-commit 훅 직접 실행 — 보호 판정은 sidecar(`protected`)를 읽는다 (generic 훅·T-0415).

    같은 훅 본문이라도 sidecar 목록에 따라 거부/통과가 갈린다 → 훅이 목록을 하드코딩하지 않고
    pre-push 와 **같은 sidecar** 를 읽음을 증명(`release` 만 보호면 main 커밋은 통과)."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["release"], git_runner=FakeGit())
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-commit"
    wc = _init_repo(tmp_path / "wc")
    assert _run_commit_hook(hook, wc) == 0            # main 은 목록에 없음 → 통과
    _git(wc, "checkout", "-q", "-b", "release")
    assert _run_commit_hook(hook, wc) != 0            # release 는 목록에 있음 → 거부


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 직접 실행 불가)")
def test_generated_commit_hook_sidecar_absent_passes(wp, tmp_path):
    """생성 pre-commit 훅 직접 실행 — sidecar 부재면 의도적으로 통과한다.

    pre-commit은 우발 방지 가드라 목록 미해소 때 모든 commit을 막는 blast radius를 피한다.
    하드 백스톱인 pre-push는 같은 sidecar 부재를 fail-closed로 거부하므로 이 비대칭이
    commit 단계의 의도적 예외를 안전하게 한정한다."""
    _mk_bare_placeholder(wp, "A")
    _install_for_test(wp, "A", ["main"], git_runner=FakeGit())
    (wp.REPO_HOOKS_DIR / "A" / "protected").unlink()
    hook = wp.REPO_HOOKS_DIR / "A" / "pre-commit"
    wc = _init_repo(tmp_path / "wc")
    assert _run_commit_hook(hook, wc) == 0


# ════════════════════════════════════════════════════════════════════════
# 보호훅 hooksPath 실행 — 실 git push e2e (T-0096·T-0076 후속)
# ════════════════════════════════════════════════════════════════════════
# 위 단위테스트는 훅을 *직접 실행*(_run_hook)하거나 core.hooksPath set 을 *FakeGit 호출
# 기록*으로만 본다 — `install_protected_hook` 의 wiring(bare core.hooksPath)을 거쳐 git 이
# 실 push 때 훅을 *자동 실행*시키는 end-to-end 경로는 단언하지 않는다. 여기선 실 git 으로
# bare(.repos/<repo>.git)+슬롯 worktree 를 만들고 install_protected_hook 후 슬롯에서 별도
# server bare 로 실제 `git push` 를 시도해 — config wiring 경유 실행·차단·override 를 못박는다.
#
# ⚠️ pre-push 훅 실행 전제: push 가 *실제 ref 갱신*을 해야 한다(없으면 "Everything up-to-date"
# 로 훅이 안 탄다). 그래서 각 push 전에 슬롯에 새 커밋을 만들어 ref 를 전진시킨다.


def _create_slot_on_main(wp):
    """보호훅 e2e 전제 — base=main 슬롯을 만든 뒤 슬롯을 `main` 브랜치에 앉힌다(훅 판정 대상 브랜치).

    슬롯 생성은 슬롯 전용 브랜치 `A_<N>` 을 판다 — 보호 브랜치 위 커밋·push 를 재현하려면 슬롯을
    `main` 으로 옮겨야 한다(bare 의 main 은 어느 worktree 도 점유하지 않는다)."""
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", init_submodules=False)
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)
    _git(slot_dir, "checkout", "-q", "main")
    return lease, slot_dir


@_git_required
def test_real_git_protected_push_blocked_via_hookspath(proj, tmp_path):
    """실 git e2e — install_protected_hook 의 core.hooksPath wiring 을 거쳐 보호 main push 가
    실제로 차단되고(rc≠0) server bare 의 main 이 무변경임을 단언한다 (T-0096).

    이게 T-0076 의 빈틈을 메운다: 단위테스트는 훅을 직접 호출하거나 config set 을 호출
    기록으로만 봤다 — 여기선 `git push` 가 bare 의 core.hooksPath 를 해석해 훅을 자동
    실행시키는 *진짜 wiring 경로*를 실 push 로 증명한다.
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)  # .repos/A.git bare = 슬롯 worktree base

    # push 대상 server bare(별도) — 슬롯이 여기로 push 한다. 무변경 검증 대상.
    server = tmp_path / "A-server.git"
    _git(tmp_path, "clone", "--bare", "-q", str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), str(server))

    lease, slot_dir = _create_slot_on_main(wp)

    # 보호훅 설치 — bare core.hooksPath 를 훅 디렉토리(절대경로)로 wiring(실 git config).
    assert _install_for_test(wp, "A", ["main"]) is True
    # wiring 단언: bare 의 core.hooksPath 가 훅 디렉토리 절대경로를 가리킨다.
    hooks_path = _git(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A"), "config", "core.hooksPath").stdout.strip()
    expected = str((wp.REPO_HOOKS_DIR / "A").resolve())
    assert Path(hooks_path) == Path(expected), \
        f"core.hooksPath wiring 안 됨: {hooks_path!r} != {expected!r}"

    # 슬롯에 server remote 추가 + 새 커밋(ref 갱신 — 없으면 훅 미실행). 셋업 커밋이 보호
    # main 위라 pre-commit 가드(T-0415)를 escape 로 통과시킨다 — 여기 검증 대상은 push 통과 조건.
    _git(slot_dir, "remote", "add", "server", str(server))
    (slot_dir / "change.txt").write_text("slot work on main\n", encoding="utf-8")
    _git(slot_dir, "add", "change.txt")
    _git(slot_dir, "commit", "-q", "-m", "slot change on main",
         env={"PM_ALLOW_PROTECTED_COMMIT": "1"})
    slot_main = _git(slot_dir, "rev-parse", "main").stdout.strip()
    server_main_before = _git(server, "rev-parse", "main").stdout.strip()

    # 보호 main push — 훅이 hooksPath 경유 실행해 차단(rc≠0)해야 한다(_git 의 check=True
    # 미사용·rc 를 직접 본다).
    rc = subprocess.run(
        [_GIT, "-C", str(slot_dir), "push", "server", "main"],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
        env=_protection_env(),
    ).returncode
    assert rc != 0, "보호 main push 가 hooksPath 훅에 차단되지 않음(rc=0)"
    # server bare 의 main 무변경(슬롯 새 커밋이 안 올라감).
    server_main_after = _git(server, "rev-parse", "main").stdout.strip()
    assert server_main_after == server_main_before, "차단됐는데 server main 이 갱신됨"
    assert server_main_after != slot_main, "server main 이 슬롯 main 으로 전진함(차단 실패)"


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 실행 불가)")
def test_real_git_protected_push_blocked_without_dirname_in_path(proj, tmp_path):
    """dirname 없는 축소 PATH의 실 git push도 훅 옆 목록을 찾아 보호 main을 거부한다."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)
    server = tmp_path / "A-no-dirname-server.git"
    _git(tmp_path, "clone", "--bare", "-q", str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), str(server))

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"]) is True
    _git(slot_dir, "remote", "add", "server", str(server))
    _stage(slot_dir, "no-dirname.txt", "protected change\n")
    assert _commit(slot_dir, "protected change", allow=True).returncode == 0
    slot_main = _git(slot_dir, "rev-parse", "main").stdout.strip()
    server_before = _git(server, "rev-parse", "main").stdout.strip()

    isolated_bin = _isolated_command_path(
        tmp_path / "push-bin", "sh", "cat", "git", "git-receive-pack")
    assert not (isolated_bin / "dirname").exists()
    pushed = subprocess.run(
        [_GIT, "-C", str(slot_dir), "push", "server", "main"],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
        env=_protection_env(PATH=str(isolated_bin)),
    )

    assert pushed.returncode != 0
    assert "보호 브랜치 'main' 로의 push 거부" in pushed.stderr
    assert _git(server, "rev-parse", "main").stdout.strip() == server_before
    assert server_before != slot_main


@_git_required
def test_real_git_feature_push_allowed_via_hookspath(proj, tmp_path):
    """실 git e2e — 비보호 브랜치(work/x) push 는 hooksPath 훅을 거쳐도 허용(rc 0)·server 반영 (T-0096)."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)
    server = tmp_path / "A-server.git"
    _git(tmp_path, "clone", "--bare", "-q", str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), str(server))

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"]) is True

    _git(slot_dir, "remote", "add", "server", str(server))
    # 비보호 브랜치 work/x 에서 새 커밋 → push(허용돼야).
    _git(slot_dir, "checkout", "-q", "-b", "work/x")
    (slot_dir / "feat.txt").write_text("feature work\n", encoding="utf-8")
    _git(slot_dir, "add", "feat.txt")
    _git(slot_dir, "commit", "-q", "-m", "feature commit")
    slot_feat = _git(slot_dir, "rev-parse", "work/x").stdout.strip()

    rc = subprocess.run(
        [_GIT, "-C", str(slot_dir), "push", "server", "work/x"],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
        env=_protection_env(),
    ).returncode
    assert rc == 0, "비보호 work/x push 가 허용되지 않음(rc≠0)"
    # server bare 에 work/x 가 실제로 반영됐다.
    server_feat = _git(server, "rev-parse", "work/x").stdout.strip()
    assert server_feat == slot_feat, "work/x push 가 server 에 반영 안 됨"


@_git_required
def test_real_git_protected_push_pm_allow_with_skip_allowed(proj, tmp_path):
    """실 git e2e — PM_ALLOW_PROTECTED_PUSH=1 + PM_SKIP_LIVE_TEST=1 이면 hooksPath 훅을 거쳐도
    보호 main push 허용·전진 (T-0096·T-0223 DoD ③).

    T-0223 승격 후 PM_ALLOW 만으론 보호 push 가 라이브 시험 통과 조건에 막힌다 — PM_SKIP_LIVE_TEST=1
    (라이브-무관·긴급 변경 우회)이 붙어야 통과한다. skip 은 board.py 호출 자체는 생략하지만
    기록 writer가 남긴 must-fix `clear` 표시는 요구한다(부재/손상은 fail-closed).
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)
    server = tmp_path / "A-server.git"
    _git(tmp_path, "clone", "--bare", "-q", str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), str(server))

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"]) is True

    _git(slot_dir, "remote", "add", "server", str(server))
    (slot_dir / "change.txt").write_text("skip work on main\n", encoding="utf-8")
    _git(slot_dir, "add", "change.txt")
    # 셋업 커밋이 보호 main 위 — pre-commit 가드(T-0415)는 escape 로 통과(검증 대상은 push).
    _git(slot_dir, "commit", "-q", "-m", "skip change on main",
         env={"PM_ALLOW_PROTECTED_COMMIT": "1"})
    slot_main = _git(slot_dir, "rev-parse", "main").stdout.strip()
    _write_must_fix_marker(proj)

    # PM_ALLOW + PM_SKIP — _git 헬퍼가 env 를 merge 한다(check=True·통과 기대).
    _git(slot_dir, "push", "server", "main",
         env={"PM_ALLOW_PROTECTED_PUSH": "1", "PM_SKIP_LIVE_TEST": "1"})
    # server bare 의 main 이 슬롯 main 으로 전진(승인+skip 이 차단을 풀었다).
    server_main = _git(server, "rev-parse", "main").stdout.strip()
    assert server_main == slot_main, "PM_ALLOW+PM_SKIP push 후 server main 이 전진 안 됨"


# ── 보호 push self-test 의 실제 엔진 판정 (T-1074) ─────────────────────────────
# 슬롯 → bare `core.hooksPath` 보호 훅 → PM 홈(proj) 실제 엔진 사본의 `regression check`·`run`.
# 저장소 값은 proj `areas.md` 의 `verify` 칸, 슬롯 값은 대여 행 `verify`(set_verify)다.
_VERIFY_AREAS_HEADER = (
    "| repo | prefix | git | verify | owner | base | protected | area_owner |\n"
    "|---|---|---|---|---|---|---|---|\n")
_GREEN_COMMAND = f'command: "{sys.executable}" -c "raise SystemExit(0)"'
_RED_COMMAND = f'command: "{sys.executable}" -c "raise SystemExit(1)"'


def _python3_first_path(tmp_path: Path) -> str:
    """PATH 맨 앞에 이 시험의 인터프리터로 가는 `python3` 를 둔다(훅 후보 첫째가 엔진 의존성을 갖게)."""
    bin_dir = tmp_path / "python3-first-bin"
    bin_dir.mkdir()
    shim = bin_dir / "python3"
    shim.write_text(f'#!/bin/sh\nexec "{sys.executable}" "$@"\n', encoding="utf-8")
    shim.chmod(0o755)
    return f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}"


def _real_self_test_slot(proj: Path, tmp_path: Path, *, repo_verify: str | None):
    """실제 엔진 사본을 둔 PM 홈(proj) · 등록 저장소 A(보호 main, self-test 계약) · main 위 슬롯."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _install_engine(proj)
    bare = _mk_real_bare(wp, "A", tmp_path)
    (proj / ".project_manager" / "areas.md").write_text(
        _VERIFY_AREAS_HEADER
        + f"| A |  | {tmp_path / 'A-origin'} | {repo_verify or ''} | me | main | main | me |\n",
        encoding="utf-8")
    server = tmp_path / "A-self-test-server.git"
    _git(tmp_path, "clone", "--bare", "-q", str(bare), str(server))
    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"], check_mode="self-test") is True
    _git(slot_dir, "remote", "add", "server", str(server))
    return wp, lease, slot_dir, server


def _approved_push(slot_dir: Path, path: str):
    return subprocess.run(
        [_GIT, "-C", str(slot_dir), "push", "server", "main"],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
        env=_protection_env(PM_ALLOW_PROTECTED_PUSH="1", PATH=path),
    )


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 실행 불가)")
@pytest.mark.parametrize(
    ("repo_verify", "slot_verify", "accepted", "expected_text"),
    [
        (None, None, False, "검증 방법을 정하지 않았다(work/A_1)"),
        ("none", None, True, "regression: 검증 없음(출처: 저장소)"),
        (_GREEN_COMMAND, None, True, "regression: pass (rc=0)"),
        (_RED_COMMAND, None, False, "regression: fail (rc=1)"),
        (_RED_COMMAND, "none", True, "regression: 검증 없음(출처: 슬롯)"),
        (_GREEN_COMMAND, _RED_COMMAND, False, "regression: fail (rc=1)"),
    ],
    ids=["unset", "repo-none", "repo-green", "repo-red", "slot-none-over-repo-red",
         "slot-red-over-repo-green"],
)
def test_real_git_adopter_self_test_judges_by_engine_verify_value(
        proj, tmp_path, repo_verify, slot_verify, accepted, expected_text):
    """실 git 보호 push — self-test 는 그 슬롯의 적용 검증 값(슬롯 → 저장소)을 엔진이 판정한다."""
    wp, lease, slot_dir, server = _real_self_test_slot(proj, tmp_path, repo_verify=repo_verify)
    if slot_verify is not None:
        worktree_pool.set_verify(pm_paths.home_at(proj), lease.slot,
                                 verify_rules.parse(slot_verify, layer=verify_rules.LAYER_SLOT))
    before = _git(server, "rev-parse", "main").stdout.strip()
    pushed = _slot_commit_on(slot_dir, "main", "self-test push\n")

    result = _approved_push(slot_dir, _python3_first_path(tmp_path))

    output = result.stdout + result.stderr
    assert expected_text in output, output
    assert "[pm 보호 가드] 채택자 자기 검증: board.py regression check --cwd" in result.stderr
    if accepted:
        assert result.returncode == 0, output
        assert _git(server, "rev-parse", "main").stdout.strip() == pushed
    else:
        assert result.returncode != 0
        assert "채택자 자기 검증 통과 못 함(rc=1)" in result.stderr
        assert "pm-config verify A" in result.stderr
        assert _git(server, "rev-parse", "main").stdout.strip() == before


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 실행 불가)")
def test_real_git_adopter_self_test_reuses_a_green_record_of_the_same_head(proj, tmp_path):
    """같은 HEAD·같은 명령의 green 기록이 있으면 보호 push 는 명령을 다시 실행하지 않는다."""
    count = tmp_path / "verify-runs"
    command = (f'command: "{sys.executable}" -c '
               f'"open(r\'{count}\', \'a\').write(\'x\')"')
    wp, lease, slot_dir, server = _real_self_test_slot(proj, tmp_path, repo_verify=command)
    pushed = _slot_commit_on(slot_dir, "main", "recorded push\n")
    path = _python3_first_path(tmp_path)
    recorded = subprocess.run(
        [sys.executable, str(proj / ".project_manager" / "tools" / "board.py"),
         "regression", "run", "--cwd", str(slot_dir)],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
        env=_protection_env(PATH=path))
    assert recorded.returncode == 0, recorded.stdout + recorded.stderr
    assert count.read_text(encoding="utf-8") == "x"

    result = _approved_push(slot_dir, path)

    assert result.returncode == 0, result.stdout + result.stderr
    assert f"regression: green @ {pushed[:8]}" in result.stdout + result.stderr
    assert "regression: $ " not in result.stdout + result.stderr
    assert count.read_text(encoding="utf-8") == "x"
    assert _git(server, "rev-parse", "main").stdout.strip() == pushed


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 실행 불가)")
def test_real_git_adopter_self_test_refuses_while_the_pm_home_hook_is_stale(proj, tmp_path):
    """PM 홈 훅이 rev 4 인 동안 그 PM 홈 슬롯의 self-test 보호 push 도 거부되고 `board.py init` 을 안내한다.

    엔진 `regression` 의 첫 판정(낡은 훅 거부)이 PM 홈 `.git/hooks/pre-push` 를 보므로, 보호 훅은
    그 rc 를 받아 push 를 막는다(PM 결정 1). 저장소 값이 green 명령이어도 실행 전에 막힌다.
    """
    from pm_engine.infra import pre_push_hook

    wp, lease, slot_dir, server = _real_self_test_slot(proj, tmp_path, repo_verify=_GREEN_COMMAND)
    rev4 = next(body for body in pre_push_hook._legacy_pre_push_hook_bodies("python3")
                if "# pm-hook-rev: 4" in body)
    home_hook = proj / ".git" / "hooks" / "pre-push"
    home_hook.parent.mkdir(parents=True, exist_ok=True)
    home_hook.write_text(rev4, encoding="utf-8")
    home_hook.chmod(0o755)
    before = _git(server, "rev-parse", "main").stdout.strip()
    _slot_commit_on(slot_dir, "main", "stale home hook push\n")

    result = _approved_push(slot_dir, _python3_first_path(tmp_path))

    output = result.stdout + result.stderr
    assert result.returncode != 0, output
    assert "구버전" in output and "board.py init" in output
    assert "채택자 자기 검증 통과 못 함(rc=1)" in output
    assert _git(server, "rev-parse", "main").stdout.strip() == before


@_git_required
@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재(훅 실행 불가)")
def test_real_git_adopter_self_test_unsets_hook_git_environment(proj, tmp_path):
    """실 bare+linked worktree push에서 엔진이 실행한 검증 명령의 git fixture가 슬롯 gitdir/index를 건드리지 않는다."""
    fixture = tmp_path / "nested-git-fixture"
    fixture.mkdir()
    marker = tmp_path / "self-test-env-clean"
    # 검증 명령은 POSIX 에서 sh, Windows 에서 cmd.exe 가 실행한다. 두 셸에서 같은 뜻이도록
    # 검사는 파이썬 스크립트 하나에 두고 명령은 그 스크립트를 부르기만 한다.
    check = tmp_path / "self_test_env_check.py"
    check.write_text(
        "import os, subprocess, sys\n"
        "names = ('GIT_DIR', 'GIT_WORK_TREE', 'GIT_INDEX_FILE', 'GIT_PREFIX',\n"
        "         'GIT_QUARANTINE_PATH', 'GIT_OBJECT_DIRECTORY', 'GIT_ALTERNATE_OBJECT_DIRECTORIES')\n"
        "leaked = [name for name in names if os.environ.get(name)]\n"
        "if leaked:\n"
        "    sys.exit('leaked git env: ' + ','.join(leaked))\n"
        f"fixture = {str(fixture)!r}\n"
        "subprocess.run(['git', 'init', '-q', '.'], cwd=fixture, check=True)\n"
        "if not os.path.isdir(os.path.join(fixture, '.git')):\n"
        "    sys.exit('fixture has no .git')\n"
        f"with open({str(marker)!r}, 'w', encoding='utf-8') as handle:\n"
        "    handle.write('ok')\n",
        encoding="utf-8")
    command = f'command: "{sys.executable}" "{check}"'
    wp, lease, slot_dir, server = _real_self_test_slot(proj, tmp_path, repo_verify=None)
    worktree_pool.set_verify(pm_paths.home_at(proj), lease.slot,
                             verify_rules.parse(command, layer=verify_rules.LAYER_SLOT))
    pushed = _slot_commit_on(slot_dir, "main", "self-test push\n")

    result = _approved_push(slot_dir, _python3_first_path(tmp_path))

    assert result.returncode == 0, result.stdout + result.stderr
    assert marker.read_text(encoding="utf-8") == "ok"
    assert (fixture / ".git").is_dir(), "git init이 fixture 대신 슬롯 gitdir을 재초기화함"
    assert _git(slot_dir, "status", "--porcelain").stdout == ""
    assert _git(server, "rev-parse", "main").stdout.strip() == pushed


# ════════════════════════════════════════════════════════════════════════
# 보호 브랜치 commit 차단 — 실 git commit e2e (T-0415·ADR-0071)
# ════════════════════════════════════════════════════════════════════════
# 위 push e2e 의 commit 판(같은 hooksPath 등록·같은 sidecar). 여기서 못박는 것:
#   ① 슬롯이 보호 브랜치면 `git commit` 이 실제로 차단되고 HEAD 가 안 움직인다
#   ② 비보호 브랜치 커밋은 정상 통과   ③ `PM_ALLOW_PROTECTED_COMMIT=1` escape 통과
#   ④ **비커버 실측 기록** — `--no-verify` 통과 · merge 커밋 미실행(= "release 에서 커밋 →
#      main 으로 merge" 라는 pm_role 릴리즈 flow 가 escape 없이 통과한다).
# 문서(ADR-0071·pm_role)가 코드보다 앞서지 않도록 ④ 를 *테스트로* 고정한다.


def _commit(cwd: Path, message: str, *argv, allow: bool = False):
    """슬롯에서 `git commit` 을 시도하고 CompletedProcess 를 반환한다 (차단 기대라 check=True 미사용).

    rc 뿐 아니라 stderr 도 본다 — rc≠0 만 보면 *다른 이유*(빈 스테이지·identity 미설정)의
    실패를 "훅이 막았다" 로 오독할 수 있다(false-green 의 거울상)."""
    env = _protection_env()
    env.update({
        "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
        "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t",
    })
    if allow:
        env["PM_ALLOW_PROTECTED_COMMIT"] = "1"
    else:
        env.pop("PM_ALLOW_PROTECTED_COMMIT", None)
    return subprocess.run(
        [_GIT, "-C", str(cwd), "commit", "-q", "-m", message, *argv],
        capture_output=True, text=True, encoding="utf-8", errors="replace", env=env,
    )


def _stage(slot_dir: Path, name: str, text: str) -> None:
    """슬롯에 파일 하나를 쓰고 stage 한다 (커밋 시도의 전제)."""
    (slot_dir / name).write_text(text, encoding="utf-8")
    _git(slot_dir, "add", name)


@_git_required
def test_commit_helper_strips_inherited_protection_environment(tmp_path, monkeypatch):
    """commit helper는 부모 프로세스의 보호훅 escape/skip 값을 자식에 전달하지 않는다."""
    repo = _init_repo(tmp_path / "commit-env-isolation")
    hook = repo / ".git" / "hooks" / "pre-commit"
    hook.write_text(
        "#!/bin/sh\n"
        "test -z \"${PM_ALLOW_PROTECTED_PUSH-}${PM_SKIP_LIVE_TEST-}"
        "${PM_SKIP_SELF_TEST-}${PM_SELF_TEST_BYPASS_REASON-}"
        "${PM_ALLOW_PROTECTED_COMMIT-}\"\n",
        encoding="utf-8",
    )
    hook.chmod(0o755)
    for name in (
        "PM_ALLOW_PROTECTED_PUSH", "PM_SKIP_LIVE_TEST", "PM_SKIP_SELF_TEST",
        "PM_SELF_TEST_BYPASS_REASON", "PM_ALLOW_PROTECTED_COMMIT",
    ):
        monkeypatch.setenv(name, "leaked")
    _stage(repo, "isolated.txt", "isolated\n")

    result = _commit(repo, "isolated environment")

    assert result.returncode == 0, result.stderr


@_git_required
def test_real_git_protected_commit_blocked_via_hookspath(proj, tmp_path):
    """실 git e2e — 보호 브랜치(main) 슬롯에서 `git commit` 이 차단되고 HEAD 무변경 (T-0415).

    v1.4.0 묶음 11커밋이 전부 `main` 에서 이뤄진 실측(ADR-0071 Context)이 이 가드의 근거다 —
    진입 검사(0단계)는 세션 시작만 보므로 세션 중 이탈은 이 훅만 본다."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"]) is True

    head_before = _git(slot_dir, "rev-parse", "HEAD").stdout.strip()
    _stage(slot_dir, "change.txt", "work on main\n")
    done = _commit(slot_dir, "on main")
    assert done.returncode != 0, "보호 main 커밋이 pre-commit 훅에 안 막힘"
    assert "[pm 보호 가드]" in done.stderr, \
        f"차단 사유가 우리 훅이 아님(다른 실패를 오독): {done.stderr!r}"
    assert _git(slot_dir, "rev-parse", "HEAD").stdout.strip() == head_before, \
        "차단됐는데 HEAD 가 전진함(커밋이 실제로 만들어짐)"


@_git_required
def test_real_git_feature_commit_allowed_via_hookspath(proj, tmp_path):
    """실 git e2e — 비보호 브랜치 커밋은 통과·HEAD 전진 (T-0415·정상 작업 경로 무영향)."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"]) is True

    _git(slot_dir, "checkout", "-q", "-b", "work/x")
    head_before = _git(slot_dir, "rev-parse", "HEAD").stdout.strip()
    _stage(slot_dir, "feat.txt", "feature work\n")
    assert _commit(slot_dir, "on feature").returncode == 0, "비보호 브랜치 커밋이 막힘(오차단)"
    assert _git(slot_dir, "rev-parse", "HEAD").stdout.strip() != head_before


@_git_required
def test_real_git_protected_commit_allowed_with_escape(proj, tmp_path):
    """실 git e2e — `PM_ALLOW_PROTECTED_COMMIT=1` 이면 보호 main 커밋 통과 (T-0415 escape)."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"]) is True

    head_before = _git(slot_dir, "rev-parse", "HEAD").stdout.strip()
    _stage(slot_dir, "change.txt", "approved work on main\n")
    assert _commit(slot_dir, "approved", allow=True).returncode == 0, \
        "escape 가 보호 커밋을 못 열음"
    assert _git(slot_dir, "rev-parse", "HEAD").stdout.strip() != head_before


@_git_required
def test_real_git_protected_commit_no_verify_is_uncovered(proj, tmp_path):
    """실 git e2e — `--no-verify` 는 훅 자체를 건너뛴다(비커버·ADR-0071 정직한 한계).

    막아준다는 오해를 막기 위해 *실측을 기록*한다: 이건 우발 방지 가드지 적대적 통제가 아니다.
    하드 백스톱은 pre-push(라이브 시험 통과 조건 포함)가 유지한다."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"]) is True

    _stage(slot_dir, "change.txt", "bypass\n")
    assert _commit(slot_dir, "no-verify", "--no-verify").returncode == 0, \
        "--no-verify 가 차단됨 — ADR-0071 이 명시한 비커버 실측과 다름(문서/코드 불일치)"


@_git_required
def test_real_git_merge_into_protected_branch_not_checked(proj, tmp_path):
    """실 git e2e — release 에서 커밋 → main 으로 merge 는 escape 없이 통과 (T-0415·pm_role 릴리즈 flow).

    merge 커밋은 `pre-merge-commit` 소관이라 이 훅이 실행하지 않는다(비커버·설계상 이득).
    pm_role §릴리즈 절차의 "릴리즈 커밋은 release 브랜치에서·main 은 merge" 가 실제로 막히지
    않음을 못박는다 — 통과 조건은 push 단계(pre-push 라이브 시험 통과 조건)가 맡는다."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"]) is True

    # 릴리즈 커밋은 비보호 release 브랜치에서(훅 통과).
    _git(slot_dir, "checkout", "-q", "-b", "release")
    _stage(slot_dir, "release.txt", "release commit\n")
    assert _commit(slot_dir, "release commit").returncode == 0
    release_head = _git(slot_dir, "rev-parse", "HEAD").stdout.strip()

    # main 으로 merge — pre-commit 미실행이라 escape 없이 통과해야 한다.
    _git(slot_dir, "checkout", "-q", "main")
    rc = subprocess.run(
        [_GIT, "-C", str(slot_dir), "merge", "--no-ff", "-q", "-m", "merge release", "release"],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
        env={**os.environ, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
             "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t"},
    ).returncode
    assert rc == 0, "main 으로의 merge 가 차단됨 — 정상 릴리즈 flow 가 escape 를 요구하게 됨"
    # merge 결과가 실제로 main 에 담겼다(release 커밋이 조상).
    assert _git(slot_dir, "merge-base", "--is-ancestor", release_head, "HEAD").returncode == 0


@_git_required
def test_real_git_sequencer_commands_are_uncovered(proj, tmp_path):
    """실 git e2e — `revert`/`cherry-pick`(sequencer 클래스)은 보호 브랜치에서도 통과 (비커버 실측).

    ADR-0071·pm_role·CHANGELOG 의 비커버 열거를 *클래스로* 못박는다 — 이 둘은 `pre-commit` 을
    호출하지 않는다(실측). 문서가 코드보다 앞서지 않게 하는 가드이고, 동시에 "막아준다"는
    오해도 막는다(하드 백스톱은 pre-push)."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _mk_real_bare(wp, "A", tmp_path)

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"]) is True

    # 되돌릴/집어올 커밋을 비보호 브랜치에서 만들고 main 에 merge 로 올린다(셋업·훅 통과 경로).
    _git(slot_dir, "checkout", "-q", "-b", "work/x")
    _stage(slot_dir, "b.txt", "y\n")
    assert _commit(slot_dir, "target commit").returncode == 0
    target = _git(slot_dir, "rev-parse", "HEAD").stdout.strip()
    _git(slot_dir, "checkout", "-q", "main")
    _git(slot_dir, "merge", "--no-ff", "-q", "-m", "merge work/x", "work/x")

    # main(보호) 위에서 revert — 통과(비커버).
    assert _git(slot_dir, "revert", "--no-edit", target).returncode == 0

    _git(slot_dir, "checkout", "-q", "-b", "work/y")
    _stage(slot_dir, "c.txt", "z\n")
    assert _commit(slot_dir, "pick me").returncode == 0
    pick = _git(slot_dir, "rev-parse", "HEAD").stdout.strip()
    _git(slot_dir, "checkout", "-q", "main")
    # main(보호) 위에서 cherry-pick — 통과(비커버·같은 클래스).
    assert _git(slot_dir, "cherry-pick", pick).returncode == 0


# ════════════════════════════════════════════════════════════════════════
# 라이브 시험 통과 조건 승격 — protected push 에 live-test check green 요구 (T-0223·ADR-0039 D2/D3)
# ════════════════════════════════════════════════════════════════════════
# 위 e2e 는 board.py 를 안 태우는 경로(차단·override+skip)만 본다. 여기선 승격 경로를 실 실행시킨다:
# 훅이 sidecar `engine-root`(설치자가 쓴 PM 홈 REPO 절대경로)에서 board.py 를 해소 → `live-test check
# --rev <push sha>`. **슬롯 worktree(family/회사 checkout)엔 PM 엔진 파일이 없다**(T-0076 무영향) —
# board.py·live-test.json 은 **PM 홈(proj)** 소유다. 그래서 표준 family bare(`_mk_real_bare`·엔진 없음)를
# 쓰고, PM 홈에 board.py 를 심고(_install_engine), live-test.json 은 PM 홈 .local(_write_live_test)에 쓴다.
#   ① 라이브 시험 통과 조건 pass 기록 + PM_ALLOW → 통과(전진)   ② 기록 부재 / rev 불일치 → 거부(server 무변경)
#   ④ 비보호 브랜치 → 라이브 시험 통과 조건 무관(기록 없어도 통과)   codex r2: 슬롯엔 엔진 없음(회사 repo 무영향)
# ⚠️ live-test record 자체는 실 LLM 릴리즈 묶음(pytest -m release)라 여기서 안 돌린다 — board 테스트가
#    mock 으로 record 를 검증한다. 여기선 결과 JSON(live-test.json)을 직접 심어 훅↔check 통합만 태운다
#    (check 채널=T-0221·[[dcf3abf]]).


def _install_engine(engine_root: Path) -> None:
    """PM 홈(engine_root=wp.REPO)에 실 board.py 를 심는다 — 훅이 sidecar 로 해소하는 엔진 (T-0223 codex r2).

    슬롯 worktree(family/회사 checkout)엔 엔진 파일이 없다(회사 repo 무영향) — board.py 는 PM 홈에만
    존재하고 훅은 sidecar `engine-root`(=이 engine_root)로 그걸 찾는다. board.py 와 엔진 패키지
    `pm_engine/`(콘솔·공용 잠금·repo 파일 열거)와 실제 script 디스패치 하한 probe인 `python_floor.py`를 복사하면
    `live-test check` 가 standalone 동작(yaml=런타임 의존·테스트 env 보유). board.py
    REPO=Path(__file__).parents[2]=engine_root → live-test.json 을 engine_root/.project_manager/.local 에서 읽는다.

    (T-0397 rev 스탬프는 board 소스의 baked 리터럴이고 패키지 모듈에는 없다 — engine_rev.py 는
    런타임 verify 가 읽지 않으므로 이 최소 격리 엔진엔 불요.)
    """
    tools = engine_root / ".project_manager" / "tools"
    tools.mkdir(parents=True, exist_ok=True)
    shutil.copy(str(TOOLS / "board.py"), str(tools / "board.py"))
    shutil.copytree(TOOLS / "pm_engine", tools / "pm_engine",
                    ignore=shutil.ignore_patterns("__pycache__"), dirs_exist_ok=True)
    shutil.copy(str(TOOLS / "python_floor.py"), str(tools / "python_floor.py"))


def _write_live_test(engine_root: Path, *, head: str, status: str = "pass",
                    rc: int = 0) -> None:
    """PM 홈(engine_root)의 `.project_manager/.local/live-test.json` 에 라이브 시험 결과를 심는다 (T-0223 e2e).

    `board.py live-test record` 가 쓰는 것과 같은 스키마·같은 위치(board.py REPO=engine_root →
    LOCAL_DIR=engine_root/.project_manager/.local). record 는 실 LLM 이라 안 돌리고 JSON 만 직접 심어
    훅↔check 통합을 hermetic 히 태운다(head 가 push sha 와 일치하면 green). `n` = regression.LIVE_TEST_RELEASE_PIN
    (릴리즈 묶음 케이스 수)로 스키마 충실 — 단 `_live_test_check` 는 status==pass ∧ head==rev 만 보고 n 은
    안 보므로(check 채널) green 판정엔 무관하다.
    """
    local_dir = engine_root / ".project_manager" / ".local"
    local_dir.mkdir(parents=True, exist_ok=True)
    (local_dir / "live-test.json").write_text(
        json.dumps({"head": head, "status": status, "n": _LIVE_TEST_RELEASE_PIN,
                    "rc": rc, "ts": "t"}),
        encoding="utf-8")


def _slot_commit_on(slot_dir: Path, branch: str, marker: str) -> str:
    """슬롯에서 새 커밋을 만들어 ref 를 전진시키고 그 sha 를 돌려준다 (pre-push 실행 전제).

    pre-push 훅은 *실제 ref 갱신* push 에만 실행한다 — 각 push 전 새 커밋으로 ref 를 전진시킨다.
    `PM_ALLOW_PROTECTED_COMMIT=1` 은 이 **셋업 커밋**이 보호 브랜치(main) 위에서 만들어지기
    때문이다(T-0415 pre-commit 가드가 같은 hooksPath 로 실행한다). 여기서 검증하는 건 *push*
    단계 통과 조건이므로 셋업은 escape 로 통과시킨다 — pre-commit 가드 자체는 T-0415 e2e 가 본다.
    """
    (slot_dir / "change.txt").write_text(marker, encoding="utf-8")
    _git(slot_dir, "add", "change.txt")
    _git(slot_dir, "commit", "-q", "-m", marker.strip() or "change",
         env={"PM_ALLOW_PROTECTED_COMMIT": "1"})
    return _git(slot_dir, "rev-parse", branch).stdout.strip()


@_git_required
def test_real_git_live_test_green_allows_protected_push(proj, tmp_path):
    """실 git e2e — 라이브 시험 통과 조건 pass 기록(head=push sha) + PM_ALLOW → 보호 main push 통과·전진 (T-0223 DoD ①).

    훅이 engine-root sidecar 로 PM 홈 board.py 를 해소 → `live-test check --rev <push sha>` rc0 → 통과.
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _install_engine(proj)             # PM 홈 엔진 board.py (슬롯엔 없음·codex r2)
    _mk_real_bare(wp, "A", tmp_path)   # 표준 family bare — 엔진 파일 없음(회사 repo 무영향)
    server = tmp_path / "A-server.git"
    _git(tmp_path, "clone", "--bare", "-q", str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), str(server))

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"]) is True
    _git(slot_dir, "remote", "add", "server", str(server))

    slot_main = _slot_commit_on(slot_dir, "main", "release change\n")
    _write_live_test(proj, head=slot_main)   # PM 홈 .local 에 라이브 시험 통과 조건 pass @ push sha.

    # PM_ALLOW + 라이브 시험 통과 조건 green — check=True(통과 기대).
    _git(slot_dir, "push", "server", "main", env={"PM_ALLOW_PROTECTED_PUSH": "1"})
    assert _git(server, "rev-parse", "main").stdout.strip() == slot_main, \
        "라이브 시험 통과 조건 green 인데 보호 push 가 전진 안 됨"


@_git_required
def test_real_git_live_test_record_absent_blocks_protected_push(proj, tmp_path):
    """실 git e2e — 라이브 시험 통과 조건 기록 부재면 PM_ALLOW 여도 보호 main push 거부·server 무변경 (T-0223 DoD ②).

    board.py live-test check 가 "기록 없음"(rc1) → 훅 fail·거부. record 없이 릴리즈 못 나감을 못박는다.
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _install_engine(proj)             # PM 홈 엔진 board.py (슬롯엔 없음·codex r2)
    _mk_real_bare(wp, "A", tmp_path)   # 표준 family bare — 엔진 파일 없음(회사 repo 무영향)
    server = tmp_path / "A-server.git"
    _git(tmp_path, "clone", "--bare", "-q", str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), str(server))

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"]) is True
    _git(slot_dir, "remote", "add", "server", str(server))

    slot_main = _slot_commit_on(slot_dir, "main", "unrecorded change\n")
    server_before = _git(server, "rev-parse", "main").stdout.strip()
    # 라이브 시험 통과 조건 기록을 심지 않음 → check "기록 없음" rc1.

    rc = subprocess.run(
        [_GIT, "-C", str(slot_dir), "push", "server", "main"],
        env=_protection_env(
            PM_ALLOW_PROTECTED_PUSH="1",
            GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@t",
            GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@t"),
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    ).returncode
    assert rc != 0, "라이브 시험 통과 조건 기록 부재인데 보호 push 가 차단 안 됨(rc=0)"
    server_after = _git(server, "rev-parse", "main").stdout.strip()
    assert server_after == server_before, "차단됐는데 server main 이 갱신됨"
    assert server_after != slot_main, "server main 이 슬롯 main 으로 전진함(차단 실패)"


@_git_required
def test_real_git_live_test_rev_mismatch_blocks_protected_push(proj, tmp_path):
    """실 git e2e — 라이브 시험 통과 조건 기록 head ≠ push sha 면 PM_ALLOW 여도 거부·server 무변경 (T-0223 DoD ②).

    check 가 "rev 불일치"(rc1) → 훅 fail. 다른(stale) 커밋에서 돈 통과 조건으로 새 커밋을 밀 수 없음.
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _install_engine(proj)             # PM 홈 엔진 board.py (슬롯엔 없음·codex r2)
    _mk_real_bare(wp, "A", tmp_path)   # 표준 family bare — 엔진 파일 없음(회사 repo 무영향)
    server = tmp_path / "A-server.git"
    _git(tmp_path, "clone", "--bare", "-q", str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), str(server))

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"]) is True
    _git(slot_dir, "remote", "add", "server", str(server))

    slot_main = _slot_commit_on(slot_dir, "main", "new change\n")
    server_before = _git(server, "rev-parse", "main").stdout.strip()
    # 통과 조건 기록은 pass 지만 head 가 엉뚱한 sha(=push sha 아님) → rev 불일치.
    _write_live_test(proj, head="deadbeefdeadbeefdeadbeefdeadbeefdeadbeef")

    rc = subprocess.run(
        [_GIT, "-C", str(slot_dir), "push", "server", "main"],
        env=_protection_env(
            PM_ALLOW_PROTECTED_PUSH="1",
            GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@t",
            GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@t"),
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    ).returncode
    assert rc != 0, "라이브 시험 통과 조건 rev 불일치인데 보호 push 가 차단 안 됨(rc=0)"
    server_after = _git(server, "rev-parse", "main").stdout.strip()
    assert server_after == server_before, "차단됐는데 server main 이 갱신됨"
    assert server_after != slot_main, "server main 이 슬롯 main 으로 전진함(차단 실패)"


@_git_required
def test_real_git_live_test_non_protected_push_unaffected(proj, tmp_path):
    """실 git e2e — 비보호 브랜치 push 는 라이브 시험 통과 조건 기록이 없어도 통과·전진 (T-0223 DoD ④).

    PM 홈 엔진+engine-root sidecar 로 승격 경로가 연결돼 있어도 비보호 브랜치 push 는 통과 조건을 타지
    않는다 — 라이브 시험 통과 조건 무관을 실 push 로 단언(비보호 시맨틱 회귀 무변경).
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _install_engine(proj)             # PM 홈 엔진 board.py (슬롯엔 없음·codex r2)
    _mk_real_bare(wp, "A", tmp_path)   # 표준 family bare — 엔진 파일 없음(회사 repo 무영향)
    server = tmp_path / "A-server.git"
    _git(tmp_path, "clone", "--bare", "-q", str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), str(server))

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main"]) is True   # main 만 보호
    _git(slot_dir, "remote", "add", "server", str(server))

    # 비보호 브랜치 work/x — 라이브 시험 통과 조건 기록 없음.
    _git(slot_dir, "checkout", "-q", "-b", "work/x")
    slot_feat = _slot_commit_on(slot_dir, "work/x", "feature change\n")

    _git(slot_dir, "push", "server", "work/x")   # check=True·통과 기대(통과 조건 무관).
    assert _git(server, "rev-parse", "work/x").stdout.strip() == slot_feat, \
        "비보호 브랜치 push 가 server 에 반영 안 됨(라이브 시험 통과 조건이 비보호를 막음)"


@_git_required
def test_real_git_live_test_multi_protected_ref_all_or_nothing(proj, tmp_path):
    """실 git e2e — 한 push 에 보호 ref 여러 개(main green·release 기록 불일치)면 push 전체가 거부되고
    server 가 **둘 다** 미갱신 (T-0223 codex must-fix — all-or-nothing·미검증 ref 편승 차단).

    pre-push 는 push 전체에 한 번 돈다 → 훅이 보호 ref 를 *전부* 검증한다. live-test.json 은
    main 커밋에서만 green(head=main sha)이라 main check 는 통과하지만 release check 는 rev 불일치로
    fail → `git push server main release` 한 번이 통째로 거부되고 server main 도 release 도 안 올라간다.
    (첫 ref 만 보고 break 하는 옛 구현이면 main green 이 release 를 편승시켜 이 단언이 깨진다.)
    """
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _install_engine(proj)             # PM 홈 엔진 board.py (슬롯엔 없음·codex r2)
    _mk_real_bare(wp, "A", tmp_path)   # 표준 family bare — 엔진 파일 없음(회사 repo 무영향)
    server = tmp_path / "A-server.git"
    _git(tmp_path, "clone", "--bare", "-q", str(pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")), str(server))

    lease, slot_dir = _create_slot_on_main(wp)
    assert _install_for_test(wp, "A", ["main", "release"]) is True   # main·release 둘 다 보호
    _git(slot_dir, "remote", "add", "server", str(server))

    # main 전진(새 커밋) + release 브랜치(main 에서 갈라 별도 커밋 — main sha 와 다른 tip).
    main_new = _slot_commit_on(slot_dir, "main", "main release change\n")
    _git(slot_dir, "checkout", "-q", "-b", "release")
    release_tip = _slot_commit_on(slot_dir, "release", "release-only change\n")
    _git(slot_dir, "checkout", "-q", "main")
    assert release_tip != main_new

    server_main_before = _git(server, "rev-parse", "main").stdout.strip()
    # 라이브 시험 통과 조건 pass @ main sha 만 → main check green·release check 는 rev 불일치.
    _write_live_test(proj, head=main_new)

    # 한 push 로 두 보호 ref — release 가 미green 이라 push 전체 거부(rc≠0).
    rc = subprocess.run(
        [_GIT, "-C", str(slot_dir), "push", "server", "main", "release"],
        env=_protection_env(
            PM_ALLOW_PROTECTED_PUSH="1",
            GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@t",
            GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@t"),
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    ).returncode
    assert rc != 0, "release 미green 인데 다중 보호 ref push 가 차단 안 됨(rc=0)"

    # server main 무갱신(green 이던 main 도 release 실패에 all-or-nothing 으로 함께 거부).
    server_main_after = _git(server, "rev-parse", "main").stdout.strip()
    assert server_main_after == server_main_before, "차단됐는데 server main 이 갱신됨(편승)"
    assert server_main_after != main_new, "server main 이 슬롯 main 으로 전진함(all-or-nothing 실패)"
    # server 에 release ref 미생성(미검증 ref 가 안 올라감).
    release_on_server = subprocess.run(
        [_GIT, "-C", str(server), "rev-parse", "--verify", "--quiet", "refs/heads/release"],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    ).returncode
    assert release_on_server != 0, "미검증 release ref 가 server 에 올라감(편승 차단 실패)"


# ════════════════════════════════════════════════════════════════════════
# Lease git 필드 additive + 미지 키 보존 라운드트립 (T-0350 · ADR-0060 · spike §F9)
# 슬롯 git 상태를 *기대* 값으로 기계 기록 + additive 스키마 클래스 폐쇄(구·신 엔진 왕복 무손실).
# ════════════════════════════════════════════════════════════════════════

_OLD_SHA = "a" * 40      # 기록된 head(과거 git 상태 기록).
_NEW_SHA = "b" * 40      # live head(전진/변경).


def _seed_git_lease(wp, *, slot="work/A_1", repo="A", branch="a1", head=_OLD_SHA,
                    submodules=None, base=None, session="s1", state="leased", pid=None):
    """git 필드가 실린 leased 엔트리를 기록에 심는다(compare 전제 구성). pid=None → 살아있는 os.getpid()."""
    git = {"branch": branch, "head": head,
           "submodules": submodules if submodules is not None else [], "recorded_at": "t"}
    if base is not None:
        git = {"base": base, **git}
    _seed(wp, worktree_records.Lease(slot=slot, repo=repo, session=session,
                       started="t", state=state, git=git))


def test_from_dict_preserves_unknown_keys_round_trip(wp):
    """미지 최상위 키(task·future)를 `extra` 로 보존해 to_dict 가 재방출한다 — 구·신 엔진 왕복 무손실(T-0350).

    핵심: 신규 키를 모르는 엔진 버전이 read-modify-write(from_dict→to_dict) 하나만 돌려도
    *모든 슬롯*의 신규 키(git·task)가 소실되면 drift 감지가 가짜 기준 위에서 돈다. extra 보존이
    그 왕복을 무손실로 닫는다(additive 스키마 클래스 폐쇄).
    """
    payload = {
        "slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased",
        "test_cmd": "make slot-a",          # 옛 필드 — 엔진이 읽지 않는 모르는 키
        "git": {"base": {"branch": "main", "commit": "abc"}, "branch": "A_1",
                "head": "def", "submodules": [{"path": "v", "pin": "p"}],
                "recorded_at": "2026-07-17T14:27:00+09:00"},
        "task": "myjob",                    # T-035x 미구현 키(이 엔진 버전이 모름)
        "future_key": {"nested": [1, 2]},   # 향후 additive 키
    }
    lease = worktree_records.Lease.from_dict(payload)
    # 구 키(canonical)+신규 키(git)+미지 키(task/future) 전부 무손실 재방출.
    assert lease.to_dict() == payload
    assert lease.extra == {"test_cmd": "make slot-a", "task": "myjob", "future_key": {"nested": [1, 2]}}
    assert lease.git == payload["git"]


def test_read_records_preserves_unknown_keys_through_rewrite(wp):
    """파일 레벨 — 미지 키 포함 기록을 _read_records→_write_records 왕복해도 키 무손실(silent drop 0·T-0350).

    기록 지속은 이 read-modify-write 왕복 하나로 모이므로(모든 생명주기 op 이 전 대여를 이렇게
    다룸), 이 왕복이 무손실이어야 버전 skew(adopter#0 import 사본 lag)에서 신규 키가 안 날아간다.
    """
    records = {"leases": [{
        "slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased",
        "git": {"branch": "A_1", "head": "def", "submodules": [], "recorded_at": "t"},
        "task": "myjob",
    }]}
    wp.LEASES_FILE.parent.mkdir(parents=True, exist_ok=True)
    wp.LEASES_FILE.write_text(json.dumps(records), encoding="utf-8")
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        leases = pool_store._read_records(pm_paths.home_at(wp.REPO))
        pool_store._write_records(pm_paths.home_at(wp.REPO), leases)   # read-modify-write 왕복(모든 op 이 이 형태)
        rewritten = json.loads(wp.LEASES_FILE.read_text(encoding="utf-8"))
    entry = rewritten["leases"][0]
    assert entry["task"] == "myjob"           # 미지 키 생존(구 엔진이 op 해도 안 날아감)
    assert entry["git"]["head"] == "def"      # git 필드 생존


def test_from_dict_old_records_without_git_round_trips_lossless(wp):
    """하위호환 — git 필드 없는 구 기록(T-0072 이후·7 canonical) 로드·재기록 무손실(`git: null` 미삽입·T-0350)."""
    old = {"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}
    lease = worktree_records.Lease.from_dict(old)
    assert lease.git is None
    d = lease.to_dict()
    assert "git" not in d      # git=None 이면 키 자체를 안 넣는다(구 기록 왕복 byte-무손실)
    assert d == old            # 추가/손실 0


def test_read_records_old_file_without_git_rewrite_lossless(wp):
    """파일 레벨 하위호환 — git 없는 구 기록 *파일* 을 read→write 왕복해도 git 키가 안 생긴다(T-0350)."""
    records = {"leases": [{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}]}
    wp.LEASES_FILE.parent.mkdir(parents=True, exist_ok=True)
    wp.LEASES_FILE.write_text(json.dumps(records), encoding="utf-8")
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        pool_store._write_records(pm_paths.home_at(wp.REPO), pool_store._read_records(pm_paths.home_at(wp.REPO)))
        rewritten = json.loads(wp.LEASES_FILE.read_text(encoding="utf-8"))
    assert "git" not in rewritten["leases"][0]


def test_lease_git_field_round_trip_including_unknown_subkeys(wp):
    """git 필드 자체가 to_dict/from_dict 왕복 보존된다 — 미지 *서브키* 까지 raw dict blob 으로 무손실(T-0350)."""
    git = {"base": {"branch": "main", "commit": "c"}, "branch": "A_1", "head": "h",
           "submodules": [{"path": "v", "pin": "p"}], "recorded_at": "t",
           "future_subkey": 1}     # git 안의 미지 서브키도 blob 으로 살아남는다
    lease = worktree_records.Lease(slot="work/A_1", repo="A", session="me", started="t",
                     state="leased", git=git)
    restored = worktree_records.Lease.from_dict(lease.to_dict())
    assert restored.git == git
    assert restored == lease       # __eq__(to_dict 동등)이 git 을 포함


def test_from_dict_still_drops_legacy_top_level_branch_with_extra_preservation(wp):
    """extra 보존을 심어도 legacy 최상위 `branch` 는 여전히 드롭한다(T-0072 무시 유지·git 안 branch 서브키와 별개)."""
    payload = {"slot": "work/A_1", "repo": "A", "branch": "stale-copy", "session": "me",
               "started": "t", "state": "leased", "task": "myjob"}
    lease = worktree_records.Lease.from_dict(payload)
    d = lease.to_dict()
    assert "branch" not in d                 # legacy 최상위 branch = 드롭(extra 로도 안 실림)
    assert "branch" not in lease.extra
    assert d["task"] == "myjob"               # 다른 미지 키는 보존


# ════════════════════════════════════════════════════════════════════════
# git 상태 기록 write 프리미티브 — _snapshot_slot_git / record_git_snapshot / bind·alloc·create 연결 (T-0350)
# ════════════════════════════════════════════════════════════════════════


def test_snapshot_slot_git_records_branch_head_submodules(wp):
    """_snapshot_slot_git — live branch(symbolic-ref)·head(rev-parse)·submodule pin 을 기록한다."""
    git = FakeGit(head="a5-pay", head_sha=_NEW_SHA,
                  submodule_status_out=" 47da353aa vendor/lib\n")
    snap = slot_snapshot._snapshot_slot_git(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert snap["branch"] == "a5-pay"
    assert snap["head"] == _NEW_SHA
    assert snap["submodules"] == [{"path": "vendor/lib", "pin": "47da353aa"}]
    assert snap["recorded_at"]          # ISO 타임스탬프 존재
    assert "base" not in snap           # base 는 git 상태 기록이 안 넣는다(호출부가 결정)


def test_snapshot_slot_git_absent_slot_returns_none(wp):
    """실경로(runner 미주입)에서 슬롯 worktree 부재면 None(git 상태 기록 불가·기존 git 유지 위임)."""
    assert slot_snapshot._snapshot_slot_git(pm_paths.home_at(wp.REPO), "work/A_404", git_runner=None) is None


def test_snapshot_submodule_pins_strips_flag(wp):
    """`submodule status` 선두 flag(공백/+/-/U)를 제거하고 sha 만 pin 으로 뽑는다."""
    git = FakeGit(submodule_status_out=" aaa111 vendor/clean\n+bbb222 vendor/drift\n-ccc333 vendor/uninit\n")
    pins = slot_snapshot._snapshot_submodule_pins(git)
    assert pins == [{"path": "vendor/clean", "pin": "aaa111"},
                    {"path": "vendor/drift", "pin": "bbb222"},
                    {"path": "vendor/uninit", "pin": "ccc333"}]


def test_snapshot_submodule_pins_preserves_space_path(wp):
    """공백 경로 submodule 도 전체 경로로 기록한다 — 경로는 공용 파서 재사용."""
    sha = "47da353aa9d261e231ec9b6bbaf1a1cbc7626d9c"
    git = FakeGit(submodule_status_out=f"+{sha} vendor/my lib (heads/master)\n")
    pins = slot_snapshot._snapshot_submodule_pins(git)
    assert pins == [{"path": "vendor/my lib", "pin": sha}]


def test_parse_submodule_entries_preserves_flags_and_space_paths(wp):
    """공용 파서 — describe 를 걷고 공백 경로·미초기화 flag/괄호 경로를 손실 없이 보존한다."""
    status_out = (
        f" {'a' * 40} vendor/my lib (heads/main)\n"
        f"+{'b' * 40} nested/space child (v1-2-gabc1234)\n"
        f"-{'c' * 40} vendor/uninitialized (archive)\n"
        f"U{'d' * 40} vendor/conflict (archive)\n"
    )

    entries = submodule_git._parse_submodule_entries(status_out)

    assert entries == [
        (" ", "vendor/my lib"),
        ("+", "nested/space child"),
        ("-", "vendor/uninitialized (archive)"),
        ("U", "vendor/conflict (archive)"),
    ]
    assert submodule_git._parse_submodule_paths(status_out) == [path for _flag, path in entries]


def test_record_git_snapshot_writes_to_records(wp):
    """record_git_snapshot(standalone·핸드오프) — 슬롯 git 을 기록하고 기록에 영속한다."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="s", state="leased"))
    git = FakeGit(head="a1", head_sha=_NEW_SHA)
    lease = slot_snapshot.record_git_snapshot(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert lease.git["branch"] == "a1"
    assert lease.git["head"] == _NEW_SHA
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["head"] == _NEW_SHA     # 기록 영속


def test_record_git_snapshot_base_branch_sets_base(wp):
    """base_branch 주면 base 를 새로 기록(commit=방금 기록한 head·readonly 슬롯이 따라가는 브랜치)."""
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="", started="t",
                       state="leased", role="readonly"))
    git = FakeGit(head=None, head_sha=_NEW_SHA)
    lease = slot_snapshot.record_git_snapshot(pm_paths.home_at(wp.REPO), "work/A_1", base_branch="develop", git_runner=git)
    assert lease.git["base"] == {"branch": "develop", "commit": _NEW_SHA}


def test_record_git_snapshot_readonly_preserves_existing_base(wp):
    """readonly 슬롯은 base_branch 미지정 재기록에서도 기존 base 를 보존하고 head 만 갱신한다."""
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="", started="t",
                       state="leased", role="readonly",
                       git={"base": {"branch": "main", "commit": _OLD_SHA}, "branch": None,
                            "head": _OLD_SHA, "submodules": [], "recorded_at": "t"}))
    git = FakeGit(head=None, head_sha=_NEW_SHA)
    lease = slot_snapshot.record_git_snapshot(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert lease.git["base"] == {"branch": "main", "commit": _OLD_SHA}   # base 보존
    assert lease.git["head"] == _NEW_SHA                                 # head 갱신


def test_record_git_snapshot_work_slot_drops_record_base(wp):
    """작업 슬롯 재기록은 기록 base 를 남기지 않는다 — 작업 브랜치 부모의 단일 진실은 git config."""
    _seed_git_lease(wp, base={"branch": "main", "commit": _OLD_SHA}, head=_OLD_SHA)
    git = FakeGit(head="a1", head_sha=_NEW_SHA)
    lease = slot_snapshot.record_git_snapshot(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert "base" not in lease.git
    assert lease.git["head"] == _NEW_SHA


def test_record_git_snapshot_unknown_slot_returns_none(wp):
    """기록에 없는 슬롯 → None(무해)."""
    assert slot_snapshot.record_git_snapshot(pm_paths.home_at(wp.REPO), "work/A_9", git_runner=FakeGit()) is None


# ── read_lease + record CLI (0단계 diverged 정당 판단 시 명시 재동기·T-0391) ─────


def test_read_lease_returns_matching_lease_or_none(wp):
    """read_lease — 슬롯 lease 조회(순수 기록 read·record_git_snapshot 짝)·미등록은 None (T-0391)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="s", state="leased"))
    lease = pool_store.read_lease(pm_paths.home_at(wp.REPO), "work/A_1")
    assert lease is not None and lease.slot == "work/A_1"
    assert pool_store.read_lease(pm_paths.home_at(wp.REPO), "work/A_9") is None


def test_cmd_record_success_reports_updated_snapshot(wp, monkeypatch, capsys):
    """record CLI — git 상태 기록 갱신 성공 시 재기록 branch/head surface·rc 0 (감지=기계·해소=사용자·T-0391)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="s", state="leased"))
    before = type("_L", (), {"git": {"branch": "old", "head": "aaaaaaaa"}})()
    after = type("_L", (), {"git": {"branch": "v1.3.3", "head": "bbbbbbbbbbbb"}})()
    monkeypatch.setattr(pool_store, "read_lease_strict", lambda _home, slot: before)
    monkeypatch.setattr(slot_snapshot, "record_git_snapshot", lambda _home, slot: after)
    rc = wp.main(["record", "A_1"])   # 접두 생략도 _normalize_slot 이 work/ 붙임.
    assert rc == 0
    out = capsys.readouterr().out
    assert "도착 상태 다시 기록" in out and "v1.3.3" in out


def test_cmd_record_cp949_stdout_does_not_crash_on_checkmark(wp, monkeypatch):
    """T-0481: cp949 strict stdout에서도 ``✓`` 성공 출력이 UTF-8 로 다시 설정되어 크래시하지 않는다."""
    before = type("_L", (), {"git": {"branch": "old", "head": "aaaaaaaa"}})()
    after = type("_L", (), {"git": {"branch": "v1.4.4", "head": "bbbbbbbbbbbb"}})()
    monkeypatch.setattr(pool_store, "read_lease_strict", lambda _home, slot: before)
    monkeypatch.setattr(slot_snapshot, "record_git_snapshot", lambda _home, slot: after)

    raw = io.BytesIO()
    cp949_stdout = io.TextIOWrapper(raw, encoding="cp949", errors="strict")
    monkeypatch.setattr(sys, "stdout", cp949_stdout)

    rc = wp.main(["record", "work/A_1"])
    cp949_stdout.flush()

    assert rc == 0
    assert cp949_stdout.encoding.lower().replace("-", "") == "utf8"
    assert cp949_stdout.errors == "replace"
    assert "✓ 슬롯 work/A_1" in raw.getvalue().decode("utf-8")
    cp949_stdout.detach()


def test_cmd_record_records_missing_slot_fails(wp, monkeypatch, capsys):
    """record CLI — 기록 미등록(record None)이면 rc 1 명시 실패(silent 무변경 방지)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="s", state="leased"))
    monkeypatch.setattr(pool_store, "read_lease_strict", lambda _home, slot: None)
    monkeypatch.setattr(slot_snapshot, "record_git_snapshot", lambda _home, slot: None)
    rc = wp.main(["record", "A_1"])
    assert rc == 1
    assert "대여 기록에 없다" in capsys.readouterr().err


def test_cmd_record_no_change_fails_loud(wp, monkeypatch, capsys):
    """record CLI — git 상태 기록 불가로 before==after(무변경)면 rc 1(성공 위장 금지·기존 git 보존 인지)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="s", state="leased"))
    same = {"branch": "v1.3.3", "head": "bbbbbbbb"}
    monkeypatch.setattr(pool_store, "read_lease_strict", lambda _home, slot: type("_L", (), {"git": same})())
    monkeypatch.setattr(slot_snapshot, "record_git_snapshot", lambda _home, slot: type("_L", (), {"git": same})())
    rc = wp.main(["record", "A_1"])
    assert rc == 1
    assert "상태를 기록할 수 없다" in capsys.readouterr().err


def test_cmd_record_bad_slot_rejected(wp, capsys):
    """record CLI — traversal/부적격 슬롯 형식은 rc 1(슬롯 경계 보호·_normalize_slot)."""
    rc = wp.main(["record", "../evil"])
    assert rc == 1
    assert "형식 오류" in capsys.readouterr().err


# ── switch — 브랜치 전환 + git 상태 기록 재기록 원자(0단계 main-참조 해결 방법·T-0414·§F9) ─────
# 엔진-매개 전환은 전부 git 상태 기록을 재기록하는데 0단계 해결 방법 만 엔진 밖 raw git 이라, 안내대로
# 해소하면 **곧바로** '기록↔live diverged' 2차 차단이 떴다(PM 4차 실측). switch 는 그 둘을 한
# 호출에 담는다 — diverged 검사 자체는 무변경(raw git 은 여전히 FAIL-LOUD).


class _SwitchGit(FakeGit):
    """switch 경로 git 대역 — 로컬 ref 집합·`check-ref-format`·브랜치 전환을 모델한다 (T-0414).

    `refs` = 이미 존재하는 로컬 브랜치(`show-ref --verify refs/heads/<b>` rc 0) · `bad_refs` =
    `check-ref-format --branch` 가 거부하는 이름 · `checkout_rc` ≠ 0 = 전환 자체 실패(git-error).
    성공 전환은 실 git 처럼 head 를 갱신하고 생성 전환이면 ref 집합에 편입한다(이후 git 상태 기록 조회가
    새 브랜치를 본다). 그 밖의 argv 는 FakeGit 본체 모델(status/rev-parse/symbolic-ref…)로 위임.

    **`expand` = revspec 확장 모델**(`{"@{-1}": "main"}`·실 git 실측): `check-ref-format --branch`
    는 유효성 rc 만 주는 게 아니라 **정규화된 이름을 stdout 으로 뱉는다** — `@{-1}`(이전 브랜치)은
    rc 0 + `main` 이다. 원문 기준으로 보호목록을 비교하면 이 확장이 검사를 통째로 우회한다
    (codex 리뷰 must-fix). `emit` 로 비정상 출력(빈 문자열 등)도 모델할 수 있다.

    **전환은 기존 프리미티브 경로**(`_checkout_required` → `_checkout` + selective resync·T-0414
    로 다시 연결)이라 `checkout --no-recurse-submodules <b>`(미존재면 rc≠0) / `… -b <b> <start>`
    (`create_task_branch` 생성·이름이 이미 있으면 rc≠0)를 실 git 처럼 모델한다. submodule 계열
    (`submodule status`·`-C <sub> …`)은 **기존 `_SubmoduleGit` 모델에 위임**한다(대역 로직 중복 0·`subs`={path:(role,dirty)}·호출 기록 리스트 공유). raw `git switch`
    핸들러는 **사람이 손으로 전환하는 경로**(diverged 재현)용으로 남긴다 — 엔진은 안 쓴다.

    **`worktree_list_porcelain`/`worktree_list_rc`**: `checked-out-elsewhere` 선-검사가 부르는
    `worktree list --porcelain` 을 모델한다. 기본값(None·rc 0)은 빈 목록(보유자 없음)이라 기존
    switch 테스트는 무영향. `_porcelain(...)` 픽스처로 값을 준다."""

    def __init__(self, *, refs=(), bad_refs=(), checkout_rc: int = 0, expand=None,
                 emit=None, subs=None, remote_refs=(), tags=(),
                 worktree_list_porcelain: "str | None" = None, worktree_list_rc: int = 0,
                 **kwargs):
        super().__init__(**kwargs)
        self.refs = set(refs)
        self.remote_refs = set(remote_refs)  # `refs/remotes/<x>` 존재(예 "origin/main").
        self.tags = set(tags)                # `refs/tags/<x>` 존재.
        self.bad_refs = set(bad_refs)
        self.checkout_rc = checkout_rc     # ≠0 이면 어떤 전환 형태든 실패(git-error 경로).
        self.expand = dict(expand or {})   # 원문 → 정규화 실명(`@{-1}` → `main`).
        self.emit = emit                   # None 아니면 check-ref-format stdout 을 이 값으로 고정.
        self._sub = _SubmoduleGit(subs)    # submodule 판정/재동기 모델 재사용.
        self._sub.calls = self.calls       # 호출 기록 공유(did/resynced 가 한 목록을 본다).
        # `checked-out-elsewhere` 선-검사 모델 — `_porcelain(...)` 픽스처 문자열.
        # None(기본)이면 빈 목록(보유자 없음) → 기존 모든 switch 테스트 무영향.
        self.worktree_list_porcelain = worktree_list_porcelain
        self.worktree_list_rc = worktree_list_rc  # ≠0 = 선-검사 fail-open 모델(불변식4).

    def __call__(self, argv: list) -> tuple[int, str]:
        if argv[:3] == ["worktree", "list", "--porcelain"]:
            self.calls.append(list(argv))
            return (self.worktree_list_rc, self.worktree_list_porcelain or "")
        if argv[:3] == ["show-ref", "--verify", "--quiet"]:
            self.calls.append(list(argv))
            ref = argv[3]
            for prefix, names in (("refs/heads/", self.refs),
                                  ("refs/remotes/", self.remote_refs),
                                  ("refs/tags/", self.tags)):
                if ref.startswith(prefix):
                    return (0, "") if ref[len(prefix):] in names else (1, "")
            return 1, ""
        if argv[:2] == ["check-ref-format", "--branch"]:
            self.calls.append(list(argv))
            if argv[2] in self.bad_refs:
                return 1, "fatal: '%s' is not a valid branch name\n" % argv[2]
            if self.emit is not None:
                return 0, self.emit
            return 0, self.expand.get(argv[2], argv[2]) + "\n"
        if argv[:2] == ["checkout", "--no-recurse-submodules"]:
            self.calls.append(list(argv))
            if self.checkout_rc != 0:
                return self.checkout_rc, "fatal: cannot checkout\n"
            flag = argv[2] if argv[2] in ("-b", "-B") else None
            name = argv[3] if flag else argv[-1]
            if flag == "-b" and name in self.refs:
                # 비파괴 생성(`-b`)은 이미 있으면 실패(`-B` 의 create-or-reset 과 다른 지점).
                return 128, f"fatal: a branch named '{name}' already exists\n"
            if flag is None and name not in self.refs:
                # plain checkout — 로컬 브랜치가 있어야 성공(DWIM/detached 는 대역 밖·엔진이 안 탄다).
                return 1, f"error: pathspec '{name}' did not match any file(s) known to git\n"
            self.head = name              # 실 git 처럼 HEAD 전환.
            self.refs.add(name)           # 생성 전환이면 ref 가 생긴다.
            return 0, ""
        if argv[:1] == ["submodule"] or (argv[:1] == ["-C"] and len(argv) >= 3):
            return self._sub(argv)        # submodule 계열은 기존 모델에 위임(공유 calls 에 기록됨).
        if argv[:1] == ["switch"]:
            self.calls.append(list(argv))
            self.head = argv[-1]          # 사람이 손으로 raw 전환한 경우(엔진 경로 아님).
            self.refs.add(argv[-1])
            return 0, ""
        return super().__call__(argv)

    def resynced(self) -> list:
        """selective 재동기된 sub 경로 목록(`_SubmoduleGit` 와 같은 방식·공유 calls 기준)."""
        return [c[-1] for c in self.calls
                if c[:2] == ["submodule", "update"] and "--" in c]


def _switch_lease(wp, *, branch="main", head=_OLD_SHA, **kwargs):
    """switch 대상 슬롯 전제 — 대여 기록의 git 상태(branch/head)가 실린 leased 엔트리."""
    _seed_git_lease(wp, branch=branch, head=head, **kwargs)


def test_switch_existing_branch_without_dash_c(wp):
    """(b) 기존 브랜치는 `-c` 없이 전환한다(`switch -c` 는 이미 있는 이름에 실패)."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", head_sha=_NEW_SHA, refs=["work-x"])
    branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "work-x", protected=["main"], git_runner=git)
    assert git.did("checkout", "--no-recurse-submodules", "work-x")
    assert not git.did("checkout", "--no-recurse-submodules", "-b", "work-x")
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "work-x"


def test_switch_missing_branch_refused_not_found(wp):
    """로컬에 없는 브랜치로의 switch 는 `not-found` — 브랜치를 만들지 않고 task branch 안내를 싣는다.

    `origin/<b>` 만 있어도 plain checkout DWIM 으로 tracking 브랜치가 생기지 않게 checkout 자체를 안 한다."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", head_sha=_NEW_SHA, remote_refs=["origin/task/main"])
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert ei.value.reason == "not-found"
    assert "pm-config task branch" in str(ei.value)
    assert not git.did("checkout")                                # 부작용 0
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "main"            # 기록 불변


def test_checkout_plain_only_never_creates(wp):
    """`_checkout` 은 plain checkout 만 — 없는 브랜치는 rc≠0 이고 `-b`·`-B` 로 만들지 않는다(불변식1)."""
    git = _SwitchGit(head="old")
    rc, _out = submodule_git._checkout(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1"), "brand-new", git_runner=git)
    assert rc != 0
    assert git.did("checkout", "--no-recurse-submodules", "brand-new")
    assert not git.did("checkout", "--no-recurse-submodules", "-b", "brand-new")
    assert not git.did("checkout", "--no-recurse-submodules", "-B", "brand-new")


# ── switch — checked-out-elsewhere 선-검사(공유 통합 브랜치 clobber 거부) ──────────────────
# 실사고 클래스: idle 슬롯에 `switch <slot> task/main` 을 연속 실행하면 통합 브랜치가 되감긴다.
# 원인은 `_checkout` 의 무조건 `-B` 재시도(위에서 닫음) — 여기는 그 앞단, 선-검사가 전환 시도
# 전에 부작용 0 으로 거부하는지(진단·명시 사유 포함)를 검증한다.


def test_switch_self_held_branch_passes_hermetic(wp):
    """(항목1) 자기 슬롯이 이미 보유한 브랜치로의 재-switch 는 통과 — porcelain 에 self 경로만
    보유자로 등장하면 `_branch_checked_out_elsewhere` 가 self 를 제외하고 None(현존 자산 pin)."""
    _switch_lease(wp, branch="task/main", head="task/main")
    porc = _porcelain((str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")), "task/main"))
    git = _SwitchGit(head="task/main", head_sha=_NEW_SHA, refs=["task/main"],
                     worktree_list_porcelain=porc)
    result = branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert result.branch == "task/main"
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "task/main"


def test_switch_branch_checked_out_elsewhere_refused(wp):
    """(항목4) 타 worktree 보유 브랜치로 switch 거부 — 보유 경로 표시·전환 시도 0·기록 불변.

    실사고 재현(idle 슬롯 → 통합 브랜치 switch). 구 프리미티브(`-B` 대체)라면 이 선-검사 없이도
    checkout 이 성공해 `task/main` ref 를 리셋했다."""
    _switch_lease(wp, branch="dev/x", head="dev/x")
    other_path = "/repo/work/A_9"
    porc = _porcelain((other_path, "task/main"))
    git = _SwitchGit(head="dev/x", refs=["task/main"], worktree_list_porcelain=porc)
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert ei.value.reason == "checked-out-elsewhere"
    assert other_path in str(ei.value)
    assert not git.did("checkout")                              # 전환 시도 0(부작용 0)
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "dev/x"          # 기록 불변


def test_switch_worktree_list_failure_failopen_but_primitive_blocks_reset(wp):
    """(항목6) 선-검사 fail-open 백스톱 — `worktree list` rc≠0 이면 선-검사는 통과시키지만
    `_checkout` 프리미티브(plain checkout 만)가 리셋을 막는다(불변식4 — 두 층 중 하나가 죽어도 유실 0)."""
    _switch_lease(wp, branch="dev/x", head="dev/x")
    git = _SwitchGit(head="dev/x", refs=["task/main"], checkout_rc=1, worktree_list_rc=1)
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert ei.value.reason == "git-error"          # 선-검사가 아니라 프리미티브가 잡음(fail-open 실증)
    assert git.did("checkout", "--no-recurse-submodules", "task/main")
    assert not git.did("checkout", "--no-recurse-submodules", "-b", "task/main")
    assert not git.did("checkout", "--no-recurse-submodules", "-B", "task/main")
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "dev/x"          # 기록 불변


def test_switch_protected_branch_refused(wp):
    """(c) 보호목록 브랜치로의 전환은 거부 — 이 커맨드는 main-참조를 *벗어나는* 전환용."""
    _switch_lease(wp, branch="feature-x")
    git = _SwitchGit(head="feature-x")
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "main", protected=["main", "master"], git_runner=git)
    assert ei.value.reason == "protected"
    assert not git.did("checkout")                       # 부작용 0(전환 시도조차 안 함)
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "feature-x"   # 기록 불변


def test_switch_dirty_slot_refused(wp):
    """(d-1) dirty 슬롯 거부 — 브랜치 전환이 미커밋 WIP 를 흔든다(rebase 선-검사와 같은 방식)."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", dirty=True)
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert ei.value.reason == "dirty"
    assert not git.did("checkout")


def test_switch_readonly_slot_refused(wp):
    """(d-2) readonly 공유 슬롯은 mutation 거부(⑬·T-0358 와 같은 방식 가드)."""
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="", started="t",
                       state="leased", role="readonly"))
    git = _SwitchGit(head=None)
    with pytest.raises(pool_store.ReadonlySlotMutation):
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert not git.did("checkout")


def test_switch_unregistered_slot_refused(wp):
    """(d-3) 기록 미등록 슬롯 거부 — git 상태 기록 대상이 아니다(`record` 와 같은 방식 메시지)."""
    git = _SwitchGit(head="main")
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_9", "task/main", protected=["main"], git_runner=git)
    assert ei.value.reason == "unregistered"
    assert "대여 기록에 없다" in str(ei.value)
    assert not git.did("checkout")


def test_switch_rebase_in_progress_refused(wp, monkeypatch):
    """rebase 진행 중 슬롯 거부 — `_rebase_one` 선-검사와 **같은 프리미티브**(계약 우회 0)."""
    _switch_lease(wp)
    git = _SwitchGit(head="main")
    monkeypatch.setattr(branch_checkout, "_rebase_in_progress", lambda _home, slot, **kw: True)
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert ei.value.reason == "rebase-in-progress"
    assert "rebase --abort" in str(ei.value)
    assert not git.did("checkout")


def test_switch_invalid_ref_name_refused(wp):
    """(g) git ref 규칙 위반 이름(`fix^2`)은 거부 — 판정은 git 자신(`check-ref-format --branch`)."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", bad_refs=["fix^2"])
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "fix^2", protected=["main"], git_runner=git)
    assert ei.value.reason == "invalid-ref"
    assert not git.did("checkout")


def test_switch_revspec_expanding_to_protected_is_refused(wp, capsys):
    """revspec `@{-1}` 이 보호브랜치로 확장되면 거부 — 원문 문자열 비교 우회 폐쇄(codex must-fix).

    실 git: `check-ref-format --branch '@{-1}'` → rc 0 + `main`, `git switch '@{-1}'` → main 전환.
    원문 기준 비교면 `@{-1}` ∉ 보호목록이라 통과해 이 커맨드가 스스로 슬롯을 보호브랜치에 앉히고
    기록까지 `main` 으로 기록한다(이 티켓이 막으려던 상태를 해결 방법이 생성)."""
    _switch_lease(wp, branch="feature-x")
    git = _SwitchGit(head="feature-x", expand={"@{-1}": "main"})
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "@{-1}", protected=["main"], git_runner=git)
    assert ei.value.reason == "protected"
    assert "main" in str(ei.value)                      # 무엇으로 해소됐는지 실값 고지
    assert not git.did("checkout")                        # 전환 없음
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "feature-x"   # 대여 기록 갱신 없음
    assert "해소됨" in capsys.readouterr().err          # 조용한 오전환 방지(loud 고지)


def test_switch_records_expanded_branch_name(wp, capsys):
    """비보호 revspec 은 정상 전환하되 **확장된 실명**으로 전환·기록한다(원문 `@{-1}` 아님)."""
    _switch_lease(wp, branch="main")
    git = _SwitchGit(head="main", head_sha=_NEW_SHA, refs=["feature"],
                     expand={"@{-1}": "feature"})
    result = branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "@{-1}", protected=["main"], git_runner=git)
    assert result.branch == "feature" and result.requested == "@{-1}" and result.expanded
    assert git.did("checkout", "--no-recurse-submodules", "feature")   # git 인자도 정규화 이름
    # 원문은 정규화 조회(`check-ref-format`)에만 등장하고 **전환 인자로는 안 쓰인다**.
    assert not any(call[:1] == ["checkout"] and "@{-1}" in call for call in git.calls)
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "feature"   # 기록도 실명
    assert "해소됨" in capsys.readouterr().err


def test_switch_unnormalizable_ref_refused(wp):
    """정규화 불가(빈/이상 출력)는 fail-closed 거부 — 안전검사 못 하는 이름을 통과시키지 않는다."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", emit="")              # rc 0 인데 출력이 빔(예상 밖 형태)
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert ei.value.reason == "invalid-ref"
    assert not git.did("checkout")


def test_switch_git_error_is_loud(wp):
    """`git switch` 자체 실패(rc≠0)는 loud — 기록은 옛 git 상태 기록 그대로(거짓 기록 금지)."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", refs=["task/main"], checkout_rc=1)
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert ei.value.reason == "git-error"
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "main"


def test_switch_record_failure_is_loud(wp, monkeypatch):
    """git 상태 기록 재기록 실패(전환만 성공)는 loud + `record` 안내 — 원자성 깨진 채 성공 보고 금지."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", refs=["task/main"])
    monkeypatch.setattr(slot_snapshot, "record_git_snapshot", lambda _home, slot, **kw: None)  # git 상태 기록 불가 모델
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert ei.value.reason == "record-failed"
    assert "record work/A_1" in str(ei.value)


def test_switch_record_exception_converges_to_record_failed(wp, monkeypatch):
    """기록 쓰기 **예외**(IO·권한·락)도 `record-failed` 로 모음 — 원시 traceback 금지(내부 리뷰 must-fix).

    라이브 재현: 기록 디렉터리 쓰기권한 제거 → `PermissionError: …worktree-leases.json.tmp` 가 그대로
    올라오고 사용자는 `record <slot>` 안내를 못 봤다(문서가 코드보다 앞선 상태)."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", refs=["task/main"])

    def boom(_home, slot, **kwargs):
        raise PermissionError("worktree-leases.json.tmp")

    monkeypatch.setattr(slot_snapshot, "record_git_snapshot", boom)
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert ei.value.reason == "record-failed"
    assert "record work/A_1" in str(ei.value)          # 해소 커맨드 실값 안내
    assert "worktree-leases.json.tmp" in str(ei.value)  # 원인도 실린다(진단 손실 0)


def test_switch_record_exception_preserves_cause(wp, monkeypatch):
    """안내 예외로 변환해도 원래 기록 실패 예외를 원인으로 보존한다."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", refs=["task/main"])
    cause = RuntimeError("injected record failure")

    def fail_record(_home, *_args, **_kwargs):
        raise cause

    monkeypatch.setattr(slot_snapshot, "record_git_snapshot", fail_record)
    with pytest.raises(worktree_records.SwitchRefused) as raised:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)

    assert raised.value.__cause__ is cause


def test_switch_record_no_change_with_same_branch_is_not_success(wp, monkeypatch):
    """기록 branch 가 이미 target 과 같아도 **무변경 git 상태 기록**은 실패 — branch 만 보면 stale head 통과.

    기록=`task/main`·live=`main`(diverged) 상태에서 `switch <slot> task/main` 을 하면, git 상태 기록이
    실패해도 기록 branch 는 target 과 일치해 옛 판정이 성공으로 통과했다(`_cmd_record` 의 before/
    after 비교와 비대칭·내부 리뷰 should-fix)."""
    _switch_lease(wp, branch="task/main", head=_OLD_SHA)
    before = pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git
    git = _SwitchGit(head="main", head_sha=_NEW_SHA, refs=["task/main"])
    # git 상태 기록 불가 → `_apply_git_snapshot` 이 기존 git 을 보존(무변경)하는 상황 모델.
    monkeypatch.setattr(slot_snapshot, "record_git_snapshot",
                        lambda _home, slot, **kw: type("_L", (), {"git": before})())
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert ei.value.reason == "record-failed"
    assert "무변경" in str(ei.value)


def test_switch_existing_branch_tracking_protected_remote_refused(wp):
    """§F9 조건 2 — 보호브랜치 원격을 origin-추적하는 기존 브랜치로의 전환 거부(다음 0단계 재차단 방지)."""
    _switch_lease(wp, branch="main")

    class _TrackingGit(_SwitchGit):
        def __call__(self, argv):
            if argv[:2] == ["rev-parse", "--abbrev-ref"] and argv[2].endswith("@{upstream}"):
                self.calls.append(list(argv))
                return (0, "origin/main\n") if argv[2].startswith("old-work") else (1, "fatal: no upstream\n")
            return super().__call__(argv)

    git = _TrackingGit(head="main", refs=["old-work"])
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "old-work", protected=["main"], git_runner=git)
    assert ei.value.reason == "protected-upstream"
    assert "origin/main" in str(ei.value)
    assert not git.did("checkout")                        # 부작용 0(전환 없음)
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "main"  # 기록 불변


def test_switch_feature_tracking_branch_still_allowed(wp):
    """조건 2 오탐 0 — 자기 feature 브랜치 추적(`origin/a5`)은 정상 작업 슬롯이라 통과(sensitivity)."""
    _switch_lease(wp, branch="main")

    class _TrackingGit(_SwitchGit):
        def __call__(self, argv):
            if argv[:2] == ["rev-parse", "--abbrev-ref"] and argv[2].endswith("@{upstream}"):
                self.calls.append(list(argv))
                return 0, "origin/a5\n"
            return super().__call__(argv)

    git = _TrackingGit(head="main", head_sha=_NEW_SHA, refs=["a5"])
    result = branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "a5", protected=["main"], git_runner=git)
    assert result.branch == "a5"
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "a5"


def test_switch_record_failed_leaves_diverged_state_with_record_fix(wp, monkeypatch):
    """record-failed **남는 전이** — 다음 0단계가 diverged 로 잡고 해소는 `record <slot>` 로 해소한다.

    이 티켓의 존재 이유가 해결 방법이 일으키는 상태전이라, 그 남는 전이(전환 성공 + 기록 실패)에도 탈출
    경로가 실재하는지 못 박는다(내부 리뷰 지적). 0단계 diverged 의 해소 문구가 `worktree_pool.py
    record <slot>` 인 것은 부트스트랩 쪽 테스트가 단언한다(`test_pm_bootstrap_task_slot_set.py`
    ::test_diverged_slot_blocks_with_reason_and_record_cmd) — 여기선 그 판정 입력(compare)이 실제로
    diverged 인지를 본다."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", head_sha=_NEW_SHA, refs=["task/main"])

    def boom(_home, slot, **kwargs):
        raise OSError("기록 쓰기 실패(대역)")

    monkeypatch.setattr(slot_snapshot, "record_git_snapshot", boom)
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert ei.value.reason == "record-failed"
    # 전환은 일어났고(live=task/main) 기록은 옛 git 상태 기록(main) → 다음 0단계 입력이 diverged.
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) == "task/main"
    result = slot_snapshot.compare_slot_git(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert result.fail_loud is True and result.branch_match is False


def test_switch_preserves_on_branch_dev_submodule(wp):
    """switch 는 **on-branch(dev) submodule 을 파괴하지 않는다** — ADR-0051 크럭스 A(codex must-fix).

    전환을 raw git 으로 하면 ambient `submodule.recurse=true` 가 작업 중 submodule 을 detached pin
    으로 낚아챈다. 기존 프리미티브 조합(`_checkout_required` = `_checkout --no-recurse-submodules`
    + selective resync)을 타야 dev 가 보존된다."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", head_sha=_NEW_SHA, refs=["task/main"], subs={"libs/dev": ("branch", False)})
    branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert git.did("checkout", "--no-recurse-submodules", "task/main")  # ambient recurse override
    assert git.resynced() == [], "on-branch(dev) submodule 을 재동기하면 작업이 파괴된다"


def test_switch_resyncs_detached_submodule_to_new_pin(wp):
    """detached(consume) submodule 은 새 브랜치 pin 으로 재동기된다(전환 후 drift 방치 금지)."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", head_sha=_NEW_SHA, refs=["task/main"], subs={"vendor/sub": ("detached", False)})
    branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert git.resynced() == ["vendor/sub"]


def test_switch_skips_dirty_submodule_with_warning(wp, capsys):
    """dirty detached submodule 은 skip + 경고 — 재동기가 미커밋 작업을 날리지 않는다(fail-soft)."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", head_sha=_NEW_SHA, refs=["task/main"], subs={"vendor/wip": ("detached", True)})
    result = branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    assert result.branch == "task/main"          # resync 실패/skip 이 전환·기록을 되돌리지 않는다
    assert git.resynced() == []
    assert "vendor/wip" in capsys.readouterr().err
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "task/main"


def test_switch_records_snapshot_after_resync(wp):
    """순서 계약 — 전환 → selective resync → git 상태 기록(대여 기록의 git 상태가 resync 뒤 상태를 담는다)."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", head_sha=_NEW_SHA, refs=["task/main"], subs={"vendor/sub": ("detached", False)})
    branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    order = [i for i, c in enumerate(git.calls)
             if c[:2] == ["submodule", "update"] or c == ["submodule", "status"]]
    snap_at = max(i for i, c in enumerate(git.calls) if c == ["submodule", "status"])
    assert order, "selective resync 가 안 돌았다"
    # git 상태 기록(`_snapshot_slot_git`)의 `submodule status` 가 재동기(update) 뒤에 온다.
    assert snap_at > max(i for i, c in enumerate(git.calls) if c[:2] == ["submodule", "update"])


def test_switch_then_phase0_compare_is_clean(wp):
    """(e) 전환 직후 0단계 재진입 정상 — `compare_slot_git` 이 diverged 로 막지 않는다(2차 차단 폐쇄)."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", head_sha=_NEW_SHA, refs=["task/main"])
    branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=git)
    result = slot_snapshot.compare_slot_git(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert result.fail_loud is False and result.ok is True
    assert result.branch_match is True


def test_raw_git_switch_still_diverges(wp):
    """(f) raw git 전환(엔진 밖)은 **여전히** diverged FAIL-LOUD — 외부 개입 탐지력 손실 0."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", head_sha=_NEW_SHA)
    git(["switch", "-c", "task/main"])                 # 사람이 직접 — 대여 기록의 git 상태 미갱신
    result = slot_snapshot.compare_slot_git(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert result.fail_loud is True
    assert result.branch_match is False


def test_repo_protected_uses_registry_then_defaults(wp, monkeypatch):
    """등록부 판독 값을 그대로 쓰고 판독 실패는 전파한다."""
    monkeypatch.setattr(areas_store, "_parse_areas", lambda home: (["repo", "protected"], [{"repo": "A", "protected": "trunk"}]))
    assert areas_store._repo_protected(pm_paths.home_at(wp.REPO), "A") == ["trunk"]
    monkeypatch.setattr(areas_store, "_parse_areas", lambda home: ([], []))
    assert areas_store._repo_protected(pm_paths.home_at(wp.REPO), "A") == list(areas_rules.DEFAULT_PROTECTED)
    def ordinary_failure(home):
        raise RuntimeError("ordinary parser failure")
    monkeypatch.setattr(areas_store, "_parse_areas", ordinary_failure)
    with pytest.raises(RuntimeError, match="ordinary parser failure"):
        areas_store._repo_protected(pm_paths.home_at(wp.REPO), "A")




def test_cmd_switch_success_reports_what_happened(wp, monkeypatch, capsys):
    """switch CLI — 성공 시 전환 형태·재기록 head 를 surface(rc 0·무엇을 했는지 stdout)."""
    _switch_lease(wp)
    git = _SwitchGit(head="main", head_sha=_NEW_SHA, refs=["task/main"])
    monkeypatch.setattr(areas_store, "_repo_protected", lambda _home, repo, **kw: ["main"])
    monkeypatch.setattr(worktree_git, "_real_git_runner", lambda path: git)
    (wp.REPO / "work" / "A_1").mkdir(parents=True, exist_ok=True)
    rc = wp.main(["switch", "A_1", "task/main"])       # 접두 생략도 _normalize_slot 이 work/ 붙임
    assert rc == 0
    out = capsys.readouterr().out
    assert "task/main" in out and "상태 다시 기록" in out
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "task/main"


def test_cmd_switch_refusal_is_rc1_loud(wp, monkeypatch, capsys):
    """switch CLI — 선-검사 거부는 rc 1 + 사유(보호목록 브랜치로의 전환)."""
    _switch_lease(wp, branch="feature-x")
    git = _SwitchGit(head="feature-x")
    monkeypatch.setattr(areas_store, "_repo_protected", lambda _home, repo, **kw: ["main"])
    monkeypatch.setattr(worktree_git, "_real_git_runner", lambda path: git)
    (wp.REPO / "work" / "A_1").mkdir(parents=True, exist_ok=True)
    rc = wp.main(["switch", "A_1", "main"])
    assert rc == 1
    assert "보호 브랜치로 전환" in capsys.readouterr().err


def test_switch_preserved_record_clear_failure_is_record_failed(wp, monkeypatch, capsys):
    """전환 뒤 보존 기록 지우기(`config --unset`) 실패 → traceback 이 아니라 `SwitchRefused("record-failed")`
    (전환은 이미 일어났다) · CLI 는 rc 1 + 사유."""
    def locked(git):
        def runner(argv):
            if argv[:2] == ["config", "--unset"]:
                return (255, "error: could not lock config file\n")
            return git(argv)
        return runner

    _switch_lease(wp)
    git = _SwitchGit(head="main", head_sha=_NEW_SHA, refs=["task/main"])
    with pytest.raises(worktree_records.SwitchRefused) as ei:
        branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "task/main", protected=["main"], git_runner=locked(git))
    assert ei.value.reason == "record-failed"
    assert "보존 기록 지우기 실패" in str(ei.value)
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) == "task/main"   # 전환은 일어났다

    _switch_lease(wp)
    cli_git = _SwitchGit(head="main", head_sha=_NEW_SHA, refs=["task/main"])
    monkeypatch.setattr(areas_store, "_repo_protected", lambda _home, repo, **kw: ["main"])
    monkeypatch.setattr(worktree_git, "_real_git_runner", lambda path: locked(cli_git))
    (wp.REPO / "work" / "A_1").mkdir(parents=True, exist_ok=True)
    rc = wp.main(["switch", "A_1", "task/main"])
    assert rc == 1
    err = capsys.readouterr().err
    assert "보존 기록 지우기 실패" in err and "Traceback" not in err


def test_cmd_switch_bad_slot_rejected(wp, capsys):
    """switch CLI — traversal/부적격 슬롯 형식은 rc 1(슬롯 경계 보호·record 와 같은 방식)."""
    rc = wp.main(["switch", "../evil", "task/x"])
    assert rc == 1
    assert "형식 오류" in capsys.readouterr().err


def test_alloc_records_arrival_git_snapshot(wp):
    """alloc(idle 대여 경로) 이 arrival git 상태를 기록한다(부트스트랩 bind/alloc 시 git 상태 기록·interface)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="", state="idle"))
    git = FakeGit(head="a1", head_sha=_NEW_SHA)
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="new", git_runner=git)
    assert lease.git is not None
    assert lease.git["branch"] == "a1" and lease.git["head"] == _NEW_SHA
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["head"] == _NEW_SHA


def test_create_slot_work_slot_writes_no_parent_and_no_record_base(wp):
    """작업 슬롯 create_slot(base=) → 브랜치가 없어 부모 기록을 쓰지 않고 기록 git.base 도 비운다.

    기록 base 는 readonly 슬롯이 따라가는 브랜치 전용이다 — 작업 브랜치의 부모는 `task branch` 가 기록한다.
    """
    _mk_bare_placeholder(wp, "A")
    git = FakeGit(head=None, head_sha=_NEW_SHA)   # 브랜치 없는 슬롯 (head 모델)
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="develop", git_runner=git)
    assert "base" not in lease.git
    assert lease.git["head"] == _NEW_SHA
    assert git.config == {}


def test_release_clears_git_snapshot(wp):
    """release → idle 전이 시 git 을 정리(None)한다 — idle 슬롯은 활성 git 기대가 없다(interface: release 시 정리)."""
    _seed_git_lease(wp, head=_OLD_SHA)
    lease = worktree_pool.release(pm_paths.home_at(wp.REPO), "work/A_1")   # slot 경로 부재(hermetic) → clean 경로 → idle
    assert lease.state == "idle"
    assert lease.git is None
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git is None


def test_force_release_clears_git_snapshot(wp):
    """force_release 백스톱도 git 을 정리(None)한다."""
    _seed_git_lease(wp, head=_OLD_SHA)
    lease = worktree_pool.force_release(pm_paths.home_at(wp.REPO), "work/A_1")
    assert lease.state == "idle" and lease.git is None


# ════════════════════════════════════════════════════════════════════════
# merge-base --is-ancestor 판정 헬퍼 + head relation (㉒ crash 후 재개 완화 · T-0350)
# ════════════════════════════════════════════════════════════════════════


def test_is_ancestor_rc0_true_rc1_false(wp):
    """_is_ancestor — `merge-base --is-ancestor` rc0=조상(True)·rc1=아님(False)."""
    assert slot_snapshot._is_ancestor(FakeGit(ancestor_ok=True), _OLD_SHA, _NEW_SHA) is True
    assert slot_snapshot._is_ancestor(FakeGit(ancestor_ok=False), _OLD_SHA, _NEW_SHA) is False


def test_head_relation_match_same_head(wp):
    assert slot_snapshot._head_relation("a1", _OLD_SHA, "a1", _OLD_SHA, git_runner=None) == worktree_records.HEAD_MATCH


def test_head_relation_unknown_when_head_missing(wp):
    assert slot_snapshot._head_relation("a1", None, "a1", _OLD_SHA, git_runner=None) == worktree_records.HEAD_UNKNOWN
    assert slot_snapshot._head_relation("a1", _OLD_SHA, "a1", None, git_runner=None) == worktree_records.HEAD_UNKNOWN


def test_head_relation_branch_change_is_diverged(wp):
    """브랜치 변경 = 사고(FAIL-LOUD) — head 후손 여부 안 봄."""
    assert slot_snapshot._head_relation("a1", _OLD_SHA, "a2", _NEW_SHA,
                             git_runner=FakeGit(ancestor_ok=True)) == worktree_records.HEAD_DIVERGED


def test_head_relation_descendant_is_notice(wp):
    """같은 branch·head 다름·live 가 기록 head 의 후손 → descendant(crash 후 재개·통과·㉒)."""
    assert slot_snapshot._head_relation("a1", _OLD_SHA, "a1", _NEW_SHA,
                             git_runner=FakeGit(ancestor_ok=True)) == worktree_records.HEAD_DESCENDANT


def test_head_relation_nonancestor_is_diverged(wp):
    """같은 branch·head 다름·비후손(리셋·되감기·divergent) → diverged(FAIL-LOUD)."""
    assert slot_snapshot._head_relation("a1", _OLD_SHA, "a1", _NEW_SHA,
                             git_runner=FakeGit(ancestor_ok=False)) == worktree_records.HEAD_DIVERGED


# ════════════════════════════════════════════════════════════════════════
# compare 프리미티브 — 기록(기대) vs live (0단계 소비·T-0351 · T-0350)
# ════════════════════════════════════════════════════════════════════════


def test_compare_slot_git_unrecorded_when_no_git_field(wp):
    """git 미기록(구 슬롯) → unrecorded(drift 감지 비활성·ok/fail 아닌 별도 상태·결정 ⑪)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", state="leased"))   # git=None
    res = slot_snapshot.compare_slot_git(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=FakeGit(head="a1"))
    assert res.unrecorded is True
    assert res.ok is False and res.fail_loud is False


def test_compare_slot_git_match_passes(wp):
    """기록 branch@head == live → match·통과(ok·not fail)."""
    _seed_git_lease(wp, branch="a1", head=_OLD_SHA)
    res = slot_snapshot.compare_slot_git(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=FakeGit(head="a1", head_sha=_OLD_SHA))
    assert res.branch_match is True and res.head_relation == worktree_records.HEAD_MATCH
    assert res.ok is True and res.fail_loud is False


def test_compare_slot_git_head_descendant_is_notice_not_fail(wp):
    """live 가 기록 head 의 후손(같은 branch) → descendant = 통과(crash 후 재개를 경보로 안 만든다·㉒)."""
    _seed_git_lease(wp, branch="a1", head=_OLD_SHA)
    res = slot_snapshot.compare_slot_git(pm_paths.home_at(wp.REPO),
        "work/A_1", git_runner=FakeGit(head="a1", head_sha=_NEW_SHA, ancestor_ok=True))
    assert res.head_relation == worktree_records.HEAD_DESCENDANT
    assert res.fail_loud is False and res.ok is True


def test_compare_slot_git_branch_change_is_fail_loud(wp):
    """브랜치 변경 = 사고 → FAIL-LOUD."""
    _seed_git_lease(wp, branch="a1", head=_OLD_SHA)
    res = slot_snapshot.compare_slot_git(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=FakeGit(head="a2", head_sha=_OLD_SHA))
    assert res.branch_match is False
    assert res.fail_loud is True and res.ok is False


def test_compare_slot_git_head_nonancestor_is_fail_loud(wp):
    """같은 branch·head 비후손(리셋·되감기) → diverged = FAIL-LOUD."""
    _seed_git_lease(wp, branch="a1", head=_OLD_SHA)
    res = slot_snapshot.compare_slot_git(pm_paths.home_at(wp.REPO),
        "work/A_1", git_runner=FakeGit(head="a1", head_sha=_NEW_SHA, ancestor_ok=False))
    assert res.head_relation == worktree_records.HEAD_DIVERGED
    assert res.fail_loud is True


def test_compare_slot_git_submodule_drift_is_warning_not_fail(wp):
    """기록 pin ≠ live pin → submodule_drift 목록에 오르되 fail_loud 는 아니다(경고 수준·T-0275/0276 대칭)."""
    _seed_git_lease(wp, branch="a1", head=_OLD_SHA,
                    submodules=[{"path": "vendor/lib", "pin": "OLDPIN"}])
    res = slot_snapshot.compare_slot_git(pm_paths.home_at(wp.REPO),
        "work/A_1",
        git_runner=FakeGit(head="a1", head_sha=_OLD_SHA,
                           submodule_status_out=" NEWPIN vendor/lib\n"))
    assert res.submodule_drift == ["vendor/lib"]
    assert res.fail_loud is False    # submodule drift 는 경고(branch/head 만 FAIL 수준)


def test_compare_slot_git_no_submodule_drift_when_pins_match(wp):
    """기록 pin == live pin → drift 없음(sensitivity — drift 판정이 공허하지 않다)."""
    _seed_git_lease(wp, branch="a1", head=_OLD_SHA,
                    submodules=[{"path": "vendor/lib", "pin": "SAMEPIN"}])
    res = slot_snapshot.compare_slot_git(pm_paths.home_at(wp.REPO),
        "work/A_1",
        git_runner=FakeGit(head="a1", head_sha=_OLD_SHA,
                           submodule_status_out=" SAMEPIN vendor/lib\n"))
    assert res.submodule_drift == []


def test_compare_slot_git_tag_collision_branch_is_not_fail_loud(wp):
    """동명 태그+브랜치 — live current_branch 가 full ref 로 순수명 `v1.3.0` 을 주므로 match·통과 (T-0377).

    릴리즈가 `v1.3.0` 브랜치를 그대로 `v1.3.0` 태그로 찍은 슬롯: current_branch 가 `symbolic-ref
    HEAD`(full ref)로 태그와 무관하게 순수명 `v1.3.0` 을 돌려줘 대여 기록 값(`v1.3.0`)과 일치 → 가짜
    diverged FAIL-LOUD 미실행(PM 76 0단계 차단 회귀). 정규화는 current_branch 단일 지점에서만
    일어나고 compare 는 손대지 않는다(비교측 fallback 없음).
    """
    _seed_git_lease(wp, branch="v1.3.0", head=_OLD_SHA)
    # FakeGit(head="v1.3.0") → symbolic-ref HEAD 가 refs/heads/v1.3.0 → current_branch "v1.3.0".
    res = slot_snapshot.compare_slot_git(pm_paths.home_at(wp.REPO),
        "work/A_1", git_runner=FakeGit(head="v1.3.0", head_sha=_OLD_SHA))
    assert res.branch_match is True and res.head_relation == worktree_records.HEAD_MATCH
    assert res.fail_loud is False and res.ok is True


def test_compare_slot_git_polluted_recorded_heads_prefix_stays_mismatch(wp):
    """오염 기록(`heads/v1.3.0` 기록) vs live 순수명(`v1.3.0`) → branch mismatch 유지·FAIL-LOUD (T-0377).

    compare 는 비교측 fallback 정규화를 하지 않는다 — recorded 의 `heads/v1.3.0` 은 live `v1.3.0`
    과 진짜 다른 이름일 수 있어(진짜 `heads/` 브랜치) mismatch 로 남아야 한다. 정규화 배포 전
    오염된 기록은 비교측이 조용히 삼키지 않고, PM 이 `record_git_snapshot` 일회 재기록으로 원천
    정정한다([[prefer-data-migration-over-fallback]] — fallback 누적 금지·codex must-fix).
    """
    _seed_git_lease(wp, branch="heads/v1.3.0", head=_OLD_SHA)   # 정규화 전 오염된 recorded.
    res = slot_snapshot.compare_slot_git(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=FakeGit(head="v1.3.0", head_sha=_OLD_SHA))
    assert res.branch_match is False
    assert res.fail_loud is True and res.ok is False


# ════════════════════════════════════════════════════════════════════════
# reclaim_stale git 보존 (crash-resume 계약·release/force_release 와 의도적 비대칭 · T-0350 dual-review)
# ════════════════════════════════════════════════════════════════════════


def test_apply_git_snapshot_preserves_existing_git_when_snap_fails(wp):
    """_apply_git_snapshot — git 상태 기록 불가(슬롯 부재 → _snapshot None)면 기존 git 을 clobber 안 하고 보존(T-0350·silent 손실 방지)."""
    existing = {"base": {"branch": "main", "commit": _OLD_SHA}, "branch": "a1",
                "head": _OLD_SHA, "submodules": [], "recorded_at": "t"}
    lease = worktree_records.Lease(slot="work/A_404", repo="A", session="s", started="t",
                     state="leased", git=dict(existing))
    # git_runner 미주입 + 슬롯 worktree 부재 → _snapshot_slot_git None → 기존 git 유지(no-op).
    slot_snapshot._apply_git_snapshot(pm_paths.home_at(wp.REPO), lease, git_runner=None)
    assert lease.git == existing


# ════════════════════════════════════════════════════════════════════════
# _resolve_base_commit · status 렌더
# ════════════════════════════════════════════════════════════════════════

_BASE_TIP = "c" * 40      # 부모 브랜치 끝 커밋(슬롯 HEAD 와 구별되는 값).


class _BaseGit:
    """`_resolve_base_commit` 커스텀 runner — `rev-parse --verify <ref>^{commit}` 해소 모델.

    ⚠️ 이름이 같은 `tips` 를 쓰는 fake 가 둘이다 — **모델링 대상이 다르다**: 이 `_BaseGit.tips` 는
    `rev-parse --verify` 해소 모델(미등록=rc128)이고, refresh 절의 `_RefTipGit.tips` 는
    `checkout --detach`/`show-ref` 모델(미등록=checkout rc≠0·착지 sha 모델)이다. 한쪽 fake 로
    다른 모델의 회귀를 쓰면 검증이 조용히 빗나가므로 대상 op 에 맞는 fake 를 고른다."""

    def __init__(self, *, tips=None):
        self.tips = tips or {}
        self.calls: list[list] = []

    def __call__(self, argv):
        self.calls.append(list(argv))
        if argv[:2] == ["rev-parse", "--verify"]:
            ref = argv[-1]
            key = ref[: -len("^{commit}")] if ref.endswith("^{commit}") else ref
            sha = self.tips.get(key)
            return (0, sha + "\n") if sha else (128, "fatal: bad revision\n")
        return (0, "")

    def did(self, *prefix) -> bool:
        return any(c[: len(prefix)] == list(prefix) for c in self.calls)


# ── _resolve_base_commit ──────────────────────────────────


def test_resolve_base_commit_uses_rev_parse_verify(wp):
    """_resolve_base_commit — `rev-parse --verify <ref>^{commit}` 로 브랜치 tip sha 를 해소."""
    git = _BaseGit(tips={"origin/main": _BASE_TIP})
    assert branch_store._resolve_base_commit(pm_paths.home_at(wp.REPO), "work/A_1", "origin/main", git_runner=git) == _BASE_TIP
    assert git.did("rev-parse", "--verify", "origin/main^{commit}")


def test_resolve_base_commit_unresolvable_ref_returns_none(wp):
    """해소 불가 ref(rc≠0)면 None(fail-soft → 상위가 slot HEAD 대체 또는 `-`)."""
    git = _BaseGit(tips={})
    assert branch_store._resolve_base_commit(pm_paths.home_at(wp.REPO), "work/A_1", "nope", git_runner=git) is None


def test_apply_git_snapshot_base_branch_records_snapshot_head(wp):
    """readonly 생성 경로 — base_branch 를 주면 base.commit 은 방금 기록한 head(따라가는 브랜치 착지점)."""
    lease = worktree_records.Lease(slot="work/A_1", repo="A", session="", started="t", state="leased",
                     role="readonly")
    git = FakeGit(head=None, head_sha=_NEW_SHA)
    slot_snapshot._apply_git_snapshot(pm_paths.home_at(wp.REPO), lease, base_branch="develop", git_runner=git)
    assert lease.git["base"] == {"branch": "develop", "commit": _NEW_SHA}


def test_apply_git_snapshot_work_slot_never_records_base(wp):
    """작업 슬롯은 base_branch 를 줘도 base 를 쓰지 않고 옛 base 도 버린다 — 부모는 git 설정 기록이 진실."""
    lease = worktree_records.Lease(slot="work/A_1", repo="A", session="job", started="t", state="leased",
                     git={"base": {"branch": "main", "commit": _OLD_SHA}, "branch": "feat",
                          "head": _OLD_SHA, "submodules": [], "recorded_at": "t"})
    git = FakeGit(head="feat", head_sha=_NEW_SHA)
    slot_snapshot._apply_git_snapshot(pm_paths.home_at(wp.REPO), lease, base_branch="develop", git_runner=git)
    assert "base" not in lease.git
    assert lease.git["head"] == _NEW_SHA


# ── CLI (main) — status 렌더 ──────────────────────────────────────


def _mk_slot_dir(wp, slot="work/A_1"):
    """tmp 슬롯 worktree 디렉토리를 만든다(실경로 CLI 가 slot_path.exists() 로 git 상태 기록 진입하도록)."""
    p = pm_paths.slot_path(pm_paths.home_at(wp.REPO), slot)
    p.mkdir(parents=True, exist_ok=True)
    return p


def _status_row(slot, *, parent, branch="feat", children=(), stashes=0):
    """`slot_git_status` 반환 모양 대역(렌더 검증용)."""
    return {"slot": slot, "branch": branch, "head": _NEW_SHA, "parent": parent,
            "children": list(children), "stashes": stashes, "submodules": [], "dirty": False}


def test_cli_status_without_worktree_shows_no_parent_record(wp, capsys):
    """CLI `status <slot>` — 슬롯 worktree 가 없으면 부모 기록 없음·자식 없음·stash 0 으로 렌더."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="s", state="leased"))
    rc = wp.main(["status", "work/A_1"])
    assert rc == 0
    out = capsys.readouterr().out
    assert "parent: (부모 기록 없음)" in out
    assert "children: (없음)" in out and "stashes: 0" in out


def test_cli_status_renders_parent_children_stashes(wp, monkeypatch, capsys):
    """CLI status — 부모 `<이름>@<fork 12자> · 앞 N · 뒤 M`·자식 목록·stash 수를 렌더한다."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="s", state="leased"))
    parent = {"name": "main", "fork": _BASE_TIP, "ref": "origin/main", "ahead": 1, "behind": 2}
    monkeypatch.setattr(worktree_status, "slot_git_status", lambda _home, slot, **k: _status_row(
        slot, parent=parent, children=["feat-a", "feat-b"], stashes=3))
    rc = wp.main(["status", "work/A_1"])
    assert rc == 0
    out = capsys.readouterr().out
    assert f"parent: main@{_BASE_TIP[:12]} · 앞 1 · 뒤 2" in out
    assert "children: feat-a, feat-b" in out
    assert "stashes: 3" in out


def test_cli_status_parent_branch_deleted(wp, monkeypatch, capsys):
    """CLI status — 부모 브랜치가 지워져 비교 ref 가 없으면 `<이름>@<fork> (부모 브랜치 없음)`."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="s", state="leased"))
    parent = {"name": "gone", "fork": _BASE_TIP, "ref": None, "ahead": None, "behind": None}
    monkeypatch.setattr(worktree_status, "slot_git_status", lambda _home, slot, **k: _status_row(slot, parent=parent))
    rc = wp.main(["status", "work/A_1"])
    assert rc == 0
    assert f"parent: gone@{_BASE_TIP[:12]} (부모 브랜치 없음)" in capsys.readouterr().out


def test_cli_status_no_arg_resolves_session_slot(wp, monkeypatch, capsys):
    """CLI `status`(무인자) → cwd/세션 leased 슬롯으로 해소(`_resolve_current_slot(None)`·suggestion ③).

    위치인자 생략 경로(무인자=내 슬롯)를 직접 커버한다 — 세션 해소를 고정하고 그 슬롯이 조회됨을 확인."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="A_1", state="leased"))
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "A_1")   # 세션 해소 고정
    monkeypatch.setattr(worktree_paths, "_slot_from_cwd", lambda _home: None)      # cwd 유입 없음 → 세션 경로
    rc = wp.main(["status"])
    assert rc == 0
    out = capsys.readouterr().out
    assert "work/A_1" in out and "부모 기록 없음" in out    # 세션 슬롯 해소 + 부모 기록 없음


# ════════════════════════════════════════════════════════════════════════
# top-level `tasks` 컬렉션 + task 바인딩 (⑥·㉑·T-0353)
# ════════════════════════════════════════════════════════════════════════


def test_task_serialization_round_trip(wp):
    """Task 가 to_dict/from_dict 왕복 보존(prefix·open·started + 미지 키 extra·Lease 와 같은 방식)."""
    t = worktree_records.Task(name="job1", prefix="PAY", session="s-test", started="t",
                extra={"future": {"k": 1}})
    d = t.to_dict()
    assert d["name"] == "job1" and d["prefix"] == "PAY" and d["session"] == "s-test"
    assert "pid" not in d and "open" not in d                   # 옛 필드 잔존 0
    assert d["future"] == {"k": 1}          # 미지 키 재방출
    restored = worktree_records.Task.from_dict(d)
    assert restored == t                    # __eq__ = to_dict 동등


def test_task_default_prefix_none(wp):
    """prefix 미지정 = None(기본 없음·①ⓑ)."""
    t = worktree_records.Task(name="job1", started="t")
    assert t.prefix is None
    assert t.to_dict()["prefix"] is None


def test_write_records_preserves_sibling_tasks_collection(wp):
    """`_write_records`(leases 만 쓰는 모든 생명주기 op)가 형제 top-level `tasks` 를 보존한다.

    옛 `{"leases": [...]}` 통짜 쓰기는 tasks 를 조용히 드롭했다(silent drop) — top-level round-trip
    (T-0353)이 이를 닫는다. alloc/release/reclaim 등 어떤 leases op 도 tasks 를 안 날려야 한다."""
    records = {
        "leases": [{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}],
        "tasks": [{"name": "job1", "prefix": "PAY", "started": "t"}],
        "future_top_level": {"x": 1},   # 미지 최상위 키도 보존돼야 한다.
    }
    wp.LEASES_FILE.parent.mkdir(parents=True, exist_ok=True)
    wp.LEASES_FILE.write_text(json.dumps(records), encoding="utf-8")
    # leases-only 재기록(모든 대여 op 이 이 형태) — tasks·미지 키가 살아남아야.
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        pool_store._write_records(pm_paths.home_at(wp.REPO), pool_store._read_records(pm_paths.home_at(wp.REPO)))
        rewritten = json.loads(wp.LEASES_FILE.read_text(encoding="utf-8"))
    assert rewritten["tasks"][0]["name"] == "job1"
    assert rewritten["tasks"][0]["prefix"] == "PAY"
    assert rewritten["future_top_level"] == {"x": 1}
    assert rewritten["leases"][0]["slot"] == "work/A_1"


def test_write_tasks_preserves_sibling_leases_collection(wp):
    """대칭 — `_write_tasks` 가 형제 `leases` 를 보존한다(둘은 같은 파일·같은 락·독립 컬렉션)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="me", state="leased"))
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        pool_store._write_tasks(pm_paths.home_at(wp.REPO), [worktree_records.Task(name="job1", started="t")])
        data = json.loads(wp.LEASES_FILE.read_text(encoding="utf-8"))
    assert data["leases"][0]["slot"] == "work/A_1"   # 대여 생존
    assert data["tasks"][0]["name"] == "job1"


def test_bind_task_creates_new_record_with_zero_workspaces(wp):
    """`--task` 신규 — 슬롯 0개여도 task 기록과 pm_state를 함께 즉시 생성한다."""
    record, action = task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "newjob", session="s-test")
    assert action == "created"
    assert record.name == "newjob" and record.prefix is None
    assert record.open is True
    # 기록에 영속 + task 연속성 state 즉시 생성(첫 handoff까지 지연 금지).
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "newjob").name == "newjob"
    assert pm_paths.task_dir(pm_paths.home_at(wp.REPO), "newjob").exists()
    state = pm_paths.task_pm_state_file(pm_paths.home_at(wp.REPO), "newjob")
    assert state.exists()
    state_text = state.read_text(encoding="utf-8")
    assert identity_args.TASK_PM_STATE_EMPTY_MARKER in state_text
    assert "{{DATE}}" not in state_text
    assert "task 생성/재개 시 자동 생성" in state_text
    # 슬롯 대여는 0개(task 는 슬롯과 직교·⑥).
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []


def test_bind_task_rejects_corrupt_tasks_collection_without_rewrite(wp):
    """task mutation은 fail-soft 빈 목록으로 축약하지 않고 손상 원본을 byte 그대로 보존한다."""
    payload = '{"leases":[],"tasks":"broken"}\n'
    wp.LEASES_FILE.write_text(payload, encoding="utf-8")

    # 조회/진단 API는 가용성 계약상 fail-soft지만, 같은 상태에서 mutation은 strict여야 한다.
    assert pool_store.list_tasks(pm_paths.home_at(wp.REPO)) == []
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []
    with pytest.raises(ValueError, match="'tasks'.*list"):
        task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "newjob", session="s-test")

    assert wp.LEASES_FILE.read_text(encoding="utf-8") == payload
    assert not pm_paths.task_dir(pm_paths.home_at(wp.REPO), "newjob").exists()


def test_bind_task_refuses_archived_identity_without_creating_state(wp):
    archive = wp.TASKS_DIR / "_ended" / "job-20260827"
    archive.mkdir(parents=True)
    (archive / "pm_state.md").write_text("old-state", encoding="utf-8")
    with pytest.raises(worktree_records.TaskArchived) as exc_info:
        task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job", session="s-test")
    assert exc_info.value.archives == (archive,)
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "job") is None and not pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job").exists()
    assert (archive / "pm_state.md").read_text(encoding="utf-8") == "old-state"


def test_bind_task_open_record_refuses_second_entry(wp):
    """열린 기록이 있으면 같은 창에서 다시 불러도 거부한다 — 세션명·프로세스 번호로 가르지 않는다."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")                             # created (열림)
    with _pytest_task.raises(worktree_records.TaskActiveElsewhere):
        task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-other")
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "job1").open is True         # 거부는 기록을 바꾸지 않는다


def test_bind_task_resume_backfills_missing_task_state(wp):
    """구 엔진 task가 디렉토리만 남긴 경우에도 resume이 pm_state를 즉시 복구한다."""
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        pool_store._write_tasks(pm_paths.home_at(wp.REPO), [worktree_records.Task(name="job1", started="t")])
    pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job1").mkdir(parents=True, exist_ok=True)
    assert not pm_paths.task_pm_state_file(pm_paths.home_at(wp.REPO), "job1").exists()

    record, action = task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")

    assert action == "resumed"
    assert record.open is True
    assert pm_paths.task_pm_state_file(pm_paths.home_at(wp.REPO), "job1").exists()


def test_bind_task_rejects_open_record(wp):
    """열림 기록(종료 기록 없음)이면 TaskActiveElsewhere — 정체 표시용 시작 시각을 싣는다."""
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        pool_store._write_tasks(pm_paths.home_at(wp.REPO), [worktree_records.Task(name="job1", session="s-test", started="2026-09-09T01:02:03+00:00")])
    with _pytest_task.raises(worktree_records.TaskActiveElsewhere) as exc_info:
        task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-other")
    assert exc_info.value.started == "2026-09-09T01:02:03+00:00"


def test_bind_task_moves_the_session_off_its_other_task(wp):
    """한 세션이 여는 task 는 하나다 — 같은 세션이 다른 task 를 열면 앞 task 가 같은 task 기록 쓰기에서 닫힌다."""
    home = pm_paths.home_at(wp.REPO)
    task_lifecycle.bind_task(home, "a", session="s-1")
    _record, action = task_lifecycle.bind_task(home, "b", session="s-1")
    assert action == "created"
    assert (pool_store.find_task(home, "a").open, pool_store.find_task(home, "b").open) == (False, True)
    assert session_identity.resolve_session_task(home, "s-1") == ("b", None)
    _record, action = task_lifecycle.bind_task(home, "a", session="s-1")
    assert action == "resumed"
    assert (pool_store.find_task(home, "a").open, pool_store.find_task(home, "b").open) == (True, False)
    assert session_identity.resolve_session_task(home, "s-1") == ("a", None)
    # 다른 세션이 연 task 를 열려다 거부되면 task 기록은 바이트 그대로다(s-1 의 a 도 닫히지 않는다).
    task_lifecycle.bind_task(home, "c", session="s-2")
    before = wp.LEASES_FILE.read_bytes()
    with _pytest_task.raises(worktree_records.TaskActiveElsewhere):
        task_lifecycle.bind_task(home, "c", session="s-1")
    assert wp.LEASES_FILE.read_bytes() == before


def test_bind_task_does_not_touch_slots_dir(wp):
    """task 바인딩은 `.local/slots/` 를 건드리지 않는다(마이그레이션 0·DoD·⑥ 직교)."""
    slots_dir = pm_paths.home_at(wp.REPO).local_dir / "slots"
    slots_dir.mkdir(parents=True, exist_ok=True)
    (slots_dir / "sentinel").write_text("x", encoding="utf-8")
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")
    assert (slots_dir / "sentinel").read_text(encoding="utf-8") == "x"   # 무변경
    # 신설된 건 tasks 디렉토리뿐.
    assert pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job1").exists()


def test_list_tasks_and_find_task(wp):
    """list_tasks 전체·find_task 이름 조회(부재 None)."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "a", session="s-test")
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "b", session="s-test")
    names = {t.name for t in pool_store.list_tasks(pm_paths.home_at(wp.REPO))}
    assert names == {"a", "b"}
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "a").name == "a"
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "nope") is None


# ── set_task_prefix — task prefix 지정/변경/해제 (F5·T-0357·기록 단일 소유·중간 변경 자유) ──


import datetime as _dt_task   # todo 표시(등록일·묵은 일수) 단언 전용 (`_pytest_task` 와 같은 방식)


def test_add_task_todo_appends_with_created_stamp_and_id(wp):
    """`add_task_todo` 가 열린 할 일을 쌓고 등록 시각·ID 를 엔진이 박는다(사용자 입력 아님)."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")
    updated = task_lifecycle.add_task_todo(pm_paths.home_at(wp.REPO), "job1", "  주입 교체  ", now=lambda: "2026-09-10T03:00:00+00:00")
    assert updated == [
        {"id": 1, "text": "주입 교체", "created": "2026-09-10T03:00:00+00:00"}], \
        "앞뒤 공백이 그대로 저장됐거나 ID·등록 시각이 빠졌다"
    assert task_store.read_task_todos(pm_paths.home_at(wp.REPO), "job1") == updated      # 영속(파일 write)


def test_task_todo_ids_are_never_reused(wp):
    """지운 ID 는 다시 쓰지 않는다 — 사람이 화면에서 읽은 번호가 다른 일을 가리키면 안 된다."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")
    for text in ("첫째", "둘째", "셋째"):
        task_lifecycle.add_task_todo(pm_paths.home_at(wp.REPO), "job1", text)
    task_lifecycle.close_task_todo(pm_paths.home_at(wp.REPO), "job1", 2)
    assert [t["id"] for t in task_store.read_task_todos(pm_paths.home_at(wp.REPO), "job1")] == [1, 3]
    assert [t["id"] for t in task_lifecycle.add_task_todo(pm_paths.home_at(wp.REPO), "job1", "넷째")] == [1, 3, 4]


def test_task_todos_live_in_the_task_file_and_survive_session_close(wp):
    """할 일은 기록이 아니라 task 폴더에 산다 — 세션 종료·재개가 그대로 승계한다."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")
    task_lifecycle.add_task_todo(pm_paths.home_at(wp.REPO), "job1", "남은 일")
    assert pm_paths.task_todo_file(pm_paths.home_at(wp.REPO), "job1").is_file()
    row = json.loads(wp.LEASES_FILE.read_text(encoding="utf-8"))["tasks"][0]
    assert "todos" not in row, "기록에 할 일이 남았다 — 자리가 둘로 갈린다"
    task_lifecycle.close_task_session(pm_paths.home_at(wp.REPO), "job1")
    _resumed, action = task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-next")
    assert action == "resumed"
    assert [t["text"] for t in task_store.read_task_todos(pm_paths.home_at(wp.REPO), "job1")] == ["남은 일"], \
        "세션이 바뀌며 할 일이 사라졌다"


def test_close_task_todo_removes_by_id(wp):
    """완료 = 목록에서 제거. 지목은 `task todo list` 가 보여준 ID 다."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")
    task_lifecycle.add_task_todo(pm_paths.home_at(wp.REPO), "job1", "첫째")
    task_lifecycle.add_task_todo(pm_paths.home_at(wp.REPO), "job1", "둘째")
    updated, removed = task_lifecycle.close_task_todo(pm_paths.home_at(wp.REPO), "job1", 1)
    assert removed["text"] == "첫째"
    assert [t["text"] for t in updated] == ["둘째"]
    assert [t["text"] for t in task_store.read_task_todos(pm_paths.home_at(wp.REPO), "job1")] == ["둘째"]


def test_close_task_todo_unknown_id_raises_without_write(wp):
    """없는 ID 는 LookupError — 조용히 무시하면 지운 줄 알고 넘어간다(파일 불변)."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")
    task_lifecycle.add_task_todo(pm_paths.home_at(wp.REPO), "job1", "하나")
    before = pm_paths.task_todo_file(pm_paths.home_at(wp.REPO), "job1").read_bytes()
    for bad in (0, 2, -1):
        with _pytest_task.raises(LookupError):
            task_lifecycle.close_task_todo(pm_paths.home_at(wp.REPO), "job1", bad)
    assert pm_paths.task_todo_file(pm_paths.home_at(wp.REPO), "job1").read_bytes() == before


def test_add_task_todo_empty_text_raises_without_write(wp):
    """빈 내용은 ValueError — 가리키는 일이 없는 할 일 하나로 쓰기 경고가 꺼진다(파일 불변)."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")
    with _pytest_task.raises(ValueError):
        task_lifecycle.add_task_todo(pm_paths.home_at(wp.REPO), "job1", "   ")
    assert not pm_paths.task_todo_file(pm_paths.home_at(wp.REPO), "job1").exists()


def test_task_todo_entries_validate_name_before_touching_disk(wp):
    """이름을 받는 세 진입점 — 불법 task 명은 디스크 접근 이전 InvalidTaskName(부작용 0)."""
    with _pytest_task.raises(worktree_records.InvalidTaskName):
        task_lifecycle.add_task_todo(pm_paths.home_at(wp.REPO), "../evil", "x")
    with _pytest_task.raises(worktree_records.InvalidTaskName):
        task_lifecycle.close_task_todo(pm_paths.home_at(wp.REPO), "../evil", 1)
    with _pytest_task.raises(worktree_records.InvalidTaskName):
        task_store.read_task_todos(pm_paths.home_at(wp.REPO), "../evil")
    assert pool_store.list_tasks(pm_paths.home_at(wp.REPO)) == []


def test_task_todo_missing_task_returns_none(wp):
    """부재 task → None(호출부가 rc1 안내) — 할 일이 task 를 만들지 않는다."""
    assert task_lifecycle.add_task_todo(pm_paths.home_at(wp.REPO), "absent", "x") is None
    assert task_lifecycle.close_task_todo(pm_paths.home_at(wp.REPO), "absent", 1) is None
    assert pool_store.list_tasks(pm_paths.home_at(wp.REPO)) == []


def test_task_todo_write_leaves_the_lease_records_untouched(wp):
    """할 일 쓰기는 기록을 건드리지 않는다 — 잦은 쓰기가 대여 기록 락을 잡지 않는다."""
    records = {
        "leases": [{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t",
                    "state": "leased"}],
        "tasks": [{"name": "job1", "prefix": None, "started": "t"},
                  {"name": "job2", "prefix": "acc", "started": "t"}],
        "future_top_level": {"x": 1},
    }
    wp.LEASES_FILE.parent.mkdir(parents=True, exist_ok=True)
    wp.LEASES_FILE.write_text(json.dumps(records), encoding="utf-8")
    before = wp.LEASES_FILE.read_bytes()
    task_lifecycle.add_task_todo(pm_paths.home_at(wp.REPO), "job1", "일")
    assert wp.LEASES_FILE.read_bytes() == before
    assert task_store.read_task_todos(pm_paths.home_at(wp.REPO), "job2") == [], "다른 task 의 할 일이 섞였다"


def test_read_task_todos_creates_nothing(wp):
    """조회는 파일도 락도 만들지 않는다 — 쓰기 판정이 파일 수정마다 부르는 자리다."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")
    assert task_store.read_task_todos(pm_paths.home_at(wp.REPO), "job1") == []
    assert not pm_paths.task_todo_file(pm_paths.home_at(wp.REPO), "job1").exists()
    assert not (pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job1") / "todo.lock").exists()
    # 기록에 없는 이름도 폴더를 만들지 않는다(빈 목록일 뿐이다).
    assert task_store.read_task_todos(pm_paths.home_at(wp.REPO), "absent") == []
    assert not pm_paths.task_dir(pm_paths.home_at(wp.REPO), "absent").exists()


def test_malformed_todo_file_is_raised_not_read_as_empty(wp):
    """어긋난 행을 조용히 버리지 않는다 — 버리면 열린 일이 사라지고 쓰기 경고가 함께 꺼진다."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")
    task_lifecycle.add_task_todo(pm_paths.home_at(wp.REPO), "job1", "일")
    path = pm_paths.task_todo_file(pm_paths.home_at(wp.REPO), "job1")

    path.write_text(json.dumps({"next_id": 2, "todos": [{"text": "ID 가 없다"}]}),
                    encoding="utf-8")
    with _pytest_task.raises(ValueError, match=r"todos\[0\]"):
        task_store.read_task_todos(pm_paths.home_at(wp.REPO), "job1")

    # 이미 내준 ID 보다 낮은 next_id 도 올린다 — 그대로 두면 같은 번호가 다른 일을 가리킨다.
    path.write_text(
        json.dumps({"next_id": 1, "todos": [{"id": 1, "text": "일", "created": ""}]}),
        encoding="utf-8")
    with _pytest_task.raises(ValueError, match="next_id"):
        task_store.read_task_todos(pm_paths.home_at(wp.REPO), "job1")


def test_format_todo_line_shows_id_date_and_age(wp):
    """표시 단일 진실 — ID·내용·등록일·묵은 일수. 등록일이 없으면 나이를 지어내지 않는다."""
    now = _dt_task.datetime(2026, 9, 17, tzinfo=_dt_task.timezone.utc)
    line = task_store.format_todo_line(
        {"id": 3, "text": "일", "created": "2026-09-10T03:00:00+00:00"}, now=now)
    assert line == "#3 일 (등록 2026-09-10 · 6일째)"
    assert task_store.format_todo_line({"id": 1, "text": "일", "created": ""}) == "#1 일 (등록일 없음)"
    assert task_store.todo_age_days("") is None and task_store.todo_age_days("not-a-date") is None


def test_set_task_prefix_sets_and_reads_back(wp):
    """`set_task_prefix` 가 task 레코드 prefix 를 지정하고 find_task 로 되읽힌다 (F5·지정)."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")                             # created·prefix=None(기본 없음)
    updated = task_lifecycle.set_task_prefix(pm_paths.home_at(wp.REPO), "job1", "pay")
    assert updated is not None and updated.prefix == "pay"
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "job1").prefix == "pay"      # 영속(기록 write)


def test_set_task_prefix_none_clears(wp):
    """prefix=None → 해제(무prefix). 지정 후 해제하면 다시 None (F5·`none` 해제)."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")
    task_lifecycle.set_task_prefix(pm_paths.home_at(wp.REPO), "job1", "pay")
    updated = task_lifecycle.set_task_prefix(pm_paths.home_at(wp.REPO), "job1", None)
    assert updated.prefix is None
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "job1").prefix is None


def test_set_task_prefix_mid_change_is_free(wp):
    """중간 변경 자유(①ⓒ) — 진행 중 prefix 를 pay→acc→해제 로 자유롭게 바꾼다(task 종속 없음)."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")
    assert task_lifecycle.set_task_prefix(pm_paths.home_at(wp.REPO), "job1", "pay").prefix == "pay"
    assert task_lifecycle.set_task_prefix(pm_paths.home_at(wp.REPO), "job1", "acc").prefix == "acc"   # 변경
    assert task_lifecycle.set_task_prefix(pm_paths.home_at(wp.REPO), "job1", None).prefix is None     # 해제
    assert task_lifecycle.set_task_prefix(pm_paths.home_at(wp.REPO), "job1", "pay").prefix == "pay"   # 재지정


def test_set_task_prefix_missing_task_returns_none(wp):
    """부재 task → None(호출부가 rc1 안내·생성은 F1 단일 지점) — 새 레코드 만들지 않음."""
    assert task_lifecycle.set_task_prefix(pm_paths.home_at(wp.REPO), "absent", "pay") is None
    assert pool_store.list_tasks(pm_paths.home_at(wp.REPO)) == []                     # task 생성 안 함(부작용 0)


def test_set_task_prefix_validates_task_name_before_write(wp):
    """write-capable 엔진 진입점 — 불법 task 명은 기록 write 이전 InvalidTaskName(부작용 0·must-fix)."""
    with _pytest_task.raises(worktree_records.InvalidTaskName):
        task_lifecycle.set_task_prefix(pm_paths.home_at(wp.REPO), "../evil", "pay")
    assert pool_store.list_tasks(pm_paths.home_at(wp.REPO)) == []


def test_set_task_prefix_preserves_sibling_leases_and_tasks(wp):
    """prefix 변경이 형제 `leases`·다른 task·미지 최상위 키를 보존(top-level round-trip·flock 단일 소유)."""
    records = {
        "leases": [{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}],
        "tasks": [{"name": "job1", "prefix": None, "started": "t"},
                  {"name": "job2", "prefix": "acc", "started": "t"}],
        "future_top_level": {"x": 1},
    }
    wp.LEASES_FILE.parent.mkdir(parents=True, exist_ok=True)
    wp.LEASES_FILE.write_text(json.dumps(records), encoding="utf-8")
    task_lifecycle.set_task_prefix(pm_paths.home_at(wp.REPO), "job1", "pay")
    data = json.loads(wp.LEASES_FILE.read_text(encoding="utf-8"))
    by_name = {t["name"]: t for t in data["tasks"]}
    assert by_name["job1"]["prefix"] == "pay"        # 대상만 변경
    assert by_name["job2"]["prefix"] == "acc"        # 형제 task 보존
    assert data["leases"][0]["slot"] == "work/A_1"   # 대여 보존
    assert data["future_top_level"] == {"x": 1}      # 미지 최상위 키 보존


def test_set_task_prefix_read_by_identity_args_task_prefix(wp):
    """소비측 통합 — `set_task_prefix` 가 쓴 값을 `lease_store.task_prefix`(board.py new F5 소비)가 읽는다."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")
    task_lifecycle.set_task_prefix(pm_paths.home_at(wp.REPO), "job1", "pay")
    assert lease_store.task_prefix("job1", wp.LEASES_FILE) == "pay"
    task_lifecycle.set_task_prefix(pm_paths.home_at(wp.REPO), "job1", None)
    assert lease_store.task_prefix("job1", wp.LEASES_FILE) is None   # 해제도 소비측에 반영


# ── close_task_session — task 종료 기록(open=False) + 재개 (핸드오프 "두고 간다"·`task close`) ──
#
# 종료 기록이 없으면 다음 부트스트랩이 그 task 를 "열려 있음"으로 보고 거부한다. 닫아 두면
# 그대로 재개(resumed)한다 — 값은 열림/닫힘 둘뿐이고 자동 반납은 없다.


def test_bind_task_closed_record_resumes(wp):
    """닫힌 기록(종료 기록 있음) 재개 = resumed — 다른 필드는 무접촉."""
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        pool_store._write_tasks(pm_paths.home_at(wp.REPO), [worktree_records.Task(name="job1", prefix="PAY", session="", started="t")])
    record, action = task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")
    assert action == "resumed"
    assert record.open is True                  # 다시 열림
    assert record.prefix == "PAY"               # prefix 유지(바인딩 무접촉)


def test_close_task_session_closes_record_and_returns_it(wp):
    """close_task_session 가 task 레코드를 닫고(open=False) 갱신 레코드를 돌려준다(종료 기록)."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")                         # created (열림)
    updated = task_lifecycle.close_task_session(pm_paths.home_at(wp.REPO), "job1")
    assert updated is not None and updated.open is False
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "job1").open is False    # 영속(기록 write)


def test_close_task_session_then_bind_resumes_clean(wp):
    """라운드트립 — 종료 기록 뒤 재개 = resumed(거부 없음). 종료 기록이 다음 진입의 열쇠다."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")                         # created (열림)
    released = task_lifecycle.close_task_session(pm_paths.home_at(wp.REPO), "job1")        # 종료 기록 → 닫힘
    assert released is not None and released.open is False
    record, action = task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")        # 재개
    assert action == "resumed"
    assert record.open is True


def test_close_task_session_missing_task_returns_none(wp):
    """부재 task → None(fail-soft·무해) — 새 레코드 만들지 않음(부작용 0·솔로/슬롯 모드 무해)."""
    assert task_lifecycle.close_task_session(pm_paths.home_at(wp.REPO), "absent") is None
    assert pool_store.list_tasks(pm_paths.home_at(wp.REPO)) == []                 # task 생성 안 함


def test_close_task_session_validates_task_name_before_write(wp):
    """write-capable 엔진 진입점 — 불법 task 명은 기록 write 이전 InvalidTaskName(부작용 0·must-fix·set_task_prefix 와 같은 방식)."""
    with _pytest_task.raises(worktree_records.InvalidTaskName):
        task_lifecycle.close_task_session(pm_paths.home_at(wp.REPO), "../evil")
    assert pool_store.list_tasks(pm_paths.home_at(wp.REPO)) == []


def test_close_task_session_preserves_sibling_leases_and_tasks(wp):
    """닫기가 형제 `leases`·다른 task·미지 최상위 키를 보존(top-level round-trip·flock 단일 소유)."""
    records = {
        "leases": [{"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}],
        "tasks": [{"name": "job1", "prefix": "PAY", "pid": 111, "started": "t"},
                  {"name": "job2", "prefix": "acc", "pid": 222, "started": "t"}],
        "future_top_level": {"x": 1},
    }
    wp.LEASES_FILE.parent.mkdir(parents=True, exist_ok=True)
    wp.LEASES_FILE.write_text(json.dumps(records), encoding="utf-8")
    task_lifecycle.close_task_session(pm_paths.home_at(wp.REPO), "job1")
    data = json.loads(wp.LEASES_FILE.read_text(encoding="utf-8"))
    by_name = {t["name"]: t for t in data["tasks"]}
    assert by_name["job1"]["session"] == ""      # 대상만 닫힘
    assert "pid" not in by_name["job1"] and "open" not in by_name["job1"]          # 옛 필드 잔존 0(읽기 1회 이주)
    assert by_name["job1"]["prefix"] == "PAY"    # 다른 필드는 무접촉
    assert by_name["job2"]["session"] == ""      # 옛 열림 기록은 연 세션을 몰라 닫힘으로 이주
    assert "pid" not in by_name["job2"]
    assert data["leases"][0]["slot"] == "work/A_1"   # 대여 보존
    assert data["future_top_level"] == {"x": 1}      # 미지 최상위 키 보존


# ── task 명 검증 (엔진층·traversal/절대경로/빈 이름/예약패턴 거부·must-fix·T-0353) ──


import pytest as _pytest_task
from pm_engine.app import branch_checkout
from pm_engine.infra import branch_store
from pm_engine.infra import clock
from pm_engine.infra import pm_paths
from pm_engine.infra import pool_store
from pm_engine.app import session_identity
from pm_engine.app import slot_resolution
from pm_engine.infra import slot_snapshot
from pm_engine.infra import submodule_git
from pm_engine.app import task_lifecycle
from pm_engine.infra import task_store
from pm_engine.infra import worktree_git
from pm_engine.infra import worktree_paths
from pm_engine.app import worktree_pool
from pm_engine.domain import worktree_records
from pm_engine.app import worktree_status


@_pytest_task.mark.parametrize("bad", [
    "../../evil", "..", ".hidden", ".", "a/b", "a\\b", "/tmp/x", "", "   ",
    " leading", "trailing ",
    # 문자 도메인 협소화(T-0356 codex 2건) — 하류 구문 자리 파손 방지:
    "my task",      # 내부 공백 → CLI/relay `--task <이름>` 인자 경계 파손.
    "a\tb",         # 탭(임의 whitespace) → 동상.
    "foo)bar",      # `)` → log 헤더 태그 `(task:…)` delimiter 조기 종료 → 파서 bound 불일치.
    "foo(bar",      # `(` → 동상(태그 delimiter).
])
def test_bind_task_rejects_unsafe_name_in_engine(wp, bad):
    """엔진 진입점(bind_task)이 부적합 task 명을 fail-loud 거부 — mkdir·기록 write 미발생(must-fix).

    `task_dir(name)` 무검증 조인이 traversal/절대경로/빈 이름을 작업트리 밖에 만들던 클래스
    (reviewer 실측 `--task ../../evil` → git-tracked). 엔진층 검증이라 CLI 우회(T-0354~0357)도 못 뚫는다.
    문자 도메인은 하류 구문 자리(CLI 인자 경계·log 태그 delimiter)에 맞춰 협소화한다(whitespace·괄호 거부·
    T-0356 codex 2건의 단일 불변식·per-surface 이스케이프 회피)."""
    with _pytest_task.raises(worktree_records.InvalidTaskName):
        task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), bad, session="s-test")
    # 부작용 0 — 기록에 tasks 미기록, tasks 디렉토리 미생성.
    assert pool_store.list_tasks(pm_paths.home_at(wp.REPO)) == []
    assert not (pm_paths.home_at(wp.REPO).local_dir / "tasks").exists() or list((pm_paths.home_at(wp.REPO).local_dir / "tasks").iterdir()) == []


def test_bind_task_valid_name_passes(wp):
    """정상 이름은 통과(오탐 0) — 대시·언더스코어·정수-접미·한글 자유 포맷 허용(협소화가 정상 명을 안 막음)."""
    for ok in ("payments-refactor", "job_v2", "hotfix3", "task2", "한글작업"):
        record, action = task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), ok, session="s-test")
        assert record.name == ok and action == "created"


def test_bind_task_rejects_reserved_pattern_when_repos_given(wp):
    """예약명 이중화(should-fix) — 엔진 진입점이 registered_repos 로 `<repo>_<N>` 거부(primitive 자기완결)."""
    with _pytest_task.raises(worktree_records.InvalidTaskName):
        task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "project_manager_1", registered_repos=["project_manager"], session="s-test")
    # 미등록 repo 형태는 자유 포맷 허용(실재 슬롯과만 충돌 방지).
    record, _ = task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "sikdan_2", registered_repos=["project_manager"], session="s-test")
    assert record.name == "sikdan_2"


def test_validate_task_name_is_load_bearing_before_writes(wp):
    """검증이 write/mkdir *이전* — 거부 시 기록·디렉토리 흔적 0(부작용 순서 핀)."""
    with _pytest_task.raises(worktree_records.InvalidTaskName):
        task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "../escape", session="s-test")
    assert not (pm_paths.home_at(wp.REPO).local_dir / "tasks").exists()
    assert pool_store.list_tasks(pm_paths.home_at(wp.REPO)) == []


# ════════════════════════════════════════════════════════════════════════
# create_task — 정체성만 생성 (pid 0·세션 묶기 없음·T-0909)
#
# `bind_task` 의 신규 가지와 **같은 락 안쪽 헬퍼**(`_create_task_locked`)를 쓴다. 여기서
# 재는 항목: 생성 산출(기록 행·pm_state)이 bind 신규분과 같은가 · 생성 뒤 bind 가 resume 으로
# 이어받는가 · 거부가 기록을 안 건드리는가 · 락을 한 호출에 한 번만 잡는가(재진입 없음).
# ════════════════════════════════════════════════════════════════════════


def test_create_task_creates_unoccupied_record_and_state(wp):
    """정체성만 — `pid 0`·`prefix None` 기록 행 + pm_state 즉시 생성 + 슬롯 대여 0."""
    task = task_lifecycle.create_task(pm_paths.home_at(wp.REPO), "newjob")

    assert task is not None
    assert task.name == "newjob" and task.prefix is None
    assert task.open is False, "세션에 묶지 않는 생성인데 열림으로 기록됐다"
    assert task.started

    data = json.loads(wp.LEASES_FILE.read_text(encoding="utf-8"))
    assert [row["name"] for row in data["tasks"]] == ["newjob"]
    assert data["tasks"][0]["session"] == "" and data["tasks"][0]["prefix"] is None
    state = pm_paths.task_pm_state_file(pm_paths.home_at(wp.REPO), "newjob")
    assert state.exists()
    assert identity_args.TASK_PM_STATE_EMPTY_MARKER in state.read_text(encoding="utf-8")
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []          # 슬롯 대여는 alloc 소관(직교)


def test_create_task_pm_state_matches_bind_task_output(wp, tmp_path):
    """pm_state 는 `bind_task` 신규 생성분과 **바이트 동일**(같은 `ensure_task_pm_state`)."""
    other = tmp_path / "proj_bind"
    (other / ".project_manager" / ".local").mkdir(parents=True)
    wiki = other / ".project_manager" / "wiki"
    wiki.mkdir(parents=True)
    shutil.copyfile(
        REPO / ".project_manager" / "wiki" / "pm_state.template.md",
        wiki / "pm_state.template.md",
    )
    wp_bind = _load_wp_bound(other)

    task_lifecycle.create_task(pm_paths.home_at(wp.REPO), "twin")
    task_lifecycle.bind_task(pm_paths.home_at(wp_bind.REPO), "twin", session="s-test")

    assert (
        pm_paths.task_pm_state_file(pm_paths.home_at(wp.REPO), "twin").read_bytes()
        == pm_paths.task_pm_state_file(pm_paths.home_at(wp_bind.REPO), "twin").read_bytes()
    )


def test_create_task_then_bind_task_is_clean_resume(wp):
    """생성 뒤 bootstrap 진입은 **resumed** — 신규 생성 아님(생성은 닫힘으로 만든다)."""
    task_lifecycle.create_task(pm_paths.home_at(wp.REPO), "job1")

    record, action = task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")

    assert action == "resumed"
    assert record.open is True
    assert len(json.loads(wp.LEASES_FILE.read_text(encoding="utf-8"))["tasks"]) == 1


def test_create_task_duplicate_returns_none_without_record_change(wp):
    """이미 있는 이름은 `None` — 기록 바이트 불변(재개는 bootstrap 몫·열림 표시 무접촉)."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")                       # 열림
    before = wp.LEASES_FILE.read_bytes()

    assert task_lifecycle.create_task(pm_paths.home_at(wp.REPO), "job1") is None

    assert wp.LEASES_FILE.read_bytes() == before
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "job1").open is True


def test_create_task_refuses_archived_identity_without_side_effects(wp):
    """동명 종료 archive → 기존 `TaskArchived`(새 예외 0) · 기록/서술 폴더 무생성."""
    archive = wp.TASKS_DIR / "_ended" / "job-20260901"
    archive.mkdir(parents=True)
    (archive / "pm_state.md").write_text("old-state", encoding="utf-8")

    with _pytest_task.raises(worktree_records.TaskArchived) as exc_info:
        task_lifecycle.create_task(pm_paths.home_at(wp.REPO), "job")

    assert exc_info.value.archives == (archive,)
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "job") is None and not pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job").exists()
    assert (archive / "pm_state.md").read_text(encoding="utf-8") == "old-state"


def test_create_task_rejects_unsafe_name_before_writes(wp):
    """부적합 이름은 mkdir·기록 write 이전 fail-loud(`bind_task` 와 같은 방식 must-fix)."""
    with _pytest_task.raises(worktree_records.InvalidTaskName):
        task_lifecycle.create_task(pm_paths.home_at(wp.REPO), "../escape")
    assert not (pm_paths.home_at(wp.REPO).local_dir / "tasks").exists()
    assert pool_store.list_tasks(pm_paths.home_at(wp.REPO)) == []


def test_create_task_rejects_reserved_pattern_when_repos_given(wp):
    """예약명(`<repo>_<N>`)은 registered_repos 를 받으면 엔진 진입점에서 거부(bind_task 와 같은 방식)."""
    with _pytest_task.raises(worktree_records.InvalidTaskName):
        task_lifecycle.create_task(pm_paths.home_at(wp.REPO), "project_manager_1", registered_repos=["project_manager"])
    assert pool_store.list_tasks(pm_paths.home_at(wp.REPO)) == []


def test_create_task_preserves_sibling_leases_collection(wp):
    """생성 write 가 형제 `leases` 를 보존한다(둘은 같은 파일·같은 락·독립 컬렉션)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="me", state="leased"))

    task_lifecycle.create_task(pm_paths.home_at(wp.REPO), "job1")

    data = json.loads(wp.LEASES_FILE.read_text(encoding="utf-8"))
    assert data["leases"][0]["slot"] == "work/A_1"
    assert data["tasks"][0]["name"] == "job1"


def _count_lease_lock_entries(wp, monkeypatch) -> list[int]:
    """`_lease_lock` 획득 횟수 카운터를 건다 — 반환 리스트의 len 이 획득 횟수."""
    entries: list[int] = []
    real_lock = pool_store._lease_lock

    @contextlib.contextmanager
    def counting_lock(_home):
        entries.append(1)
        with real_lock(_home):
            yield

    monkeypatch.setattr(pool_store, "_lease_lock", counting_lock)
    return entries


def test_create_task_acquires_lease_lock_once(wp, monkeypatch):
    """한 호출에 락 1회 — 락 안쪽 헬퍼를 쓰므로 재진입이 없다."""
    entries = _count_lease_lock_entries(wp, monkeypatch)

    task_lifecycle.create_task(pm_paths.home_at(wp.REPO), "job1")

    assert len(entries) == 1, f"락 획득 {len(entries)}회 — 재진입(중첩 획득) 의심"


def test_bind_task_create_branch_acquires_lease_lock_once(wp, monkeypatch):
    """`bind_task` 신규 가지도 락 1회 — 공개 `create_task` 를 안에서 부르지 않는다."""
    entries = _count_lease_lock_entries(wp, monkeypatch)

    _record, action = task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job1", session="s-test")

    assert action == "created"
    assert len(entries) == 1, f"락 획득 {len(entries)}회 — bind_task 안에서 공개 API 재진입 의심"


def test_create_task_blocks_while_lease_lock_is_held(wp):
    """공개 `create_task` 는 **자기가 락을 잡는다** — 실 `file_lock` 로 블로킹을 실측한다.

    이 성질이 `bind_task` 안에서 공개 `create_task` 를 부르면 안 되는 이유다(같은 락 파일을 두
    fd 로 잡아 그 자리에서 멈춘다). 락을 쥔 채 다른 스레드가 부르면 끝나지 않고, 락을 놓으면
    끝난다 — 두 방향을 다 잰다.
    """
    done = threading.Event()
    outcome = {}

    def run_create():
        try:
            outcome["task"] = task_lifecycle.create_task(pm_paths.home_at(wp.REPO), "job1")
        except Exception as exc:  # noqa: BLE001 — 스레드 결과를 본 스레드에서 단언.
            outcome["error"] = exc
        finally:
            done.set()

    thread = threading.Thread(target=run_create)
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        thread.start()
        finished_while_locked = done.wait(0.3)
    thread.join(SYNC_TIMEOUT)

    assert not finished_while_locked, "락을 쥐고 있는데 create_task 가 통과했다(락 미획득)"
    assert not thread.is_alive()
    assert "error" not in outcome
    assert outcome["task"].open is False
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "job1") is not None


# ════════════════════════════════════════════════════════════════════════
# alloc 최소 번호 대여 (결정론 ⓒ·T-0354·F2)
# ════════════════════════════════════════════════════════════════════════


def test_alloc_leases_minimal_idle_number(wp):
    """idle 후보가 여럿이면 **최소 번호**를 대여한다(기록 파일 순서 무관·결정론 ⓒ).

    기록을 일부러 역순(3·1·2)으로 심어 first-in-records 선택이 아님을 강제 — 정렬이 없으면
    work/A_3 를 골라 이 테스트가 fail 한다(sensitivity)."""
    _seed(wp,
          _lease(wp, slot="work/A_3", repo="A", session="", state="idle"),
          _lease(wp, slot="work/A_1", repo="A", session="", state="idle"),
          _lease(wp, slot="work/A_2", repo="A", session="", state="idle"))
    git = FakeGit()
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="task-x", git_runner=git)
    assert lease.slot == "work/A_1"     # 최소 번호
    assert lease.session == "task-x"    # task 정체성이 session 칸에 실림(⑥)


def test_alloc_task_session_is_release_ownership_key(wp):
    """alloc(session=task) 로 대여한 슬롯은 그 task 의 release 소유검사를 통과한다(왕복·F2↔F3)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="", state="idle"))
    git = FakeGit(dirty=False)
    worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="job", git_runner=git)
    lease = worktree_pool.release(pm_paths.home_at(wp.REPO), "work/A_1", owner_task="job", git_runner=git)  # 같은 task → 통과
    assert lease.state == "idle"


# ════════════════════════════════════════════════════════════════════════
# release --task 소유검사 (F3·T-0354)
# ════════════════════════════════════════════════════════════════════════


def test_release_owner_task_match_releases(wp):
    """release owner_task 일치 → 정상 idle 반납."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="job", state="leased"))
    git = FakeGit(dirty=False)
    lease = worktree_pool.release(pm_paths.home_at(wp.REPO), "work/A_1", owner_task="job", git_runner=git)
    assert lease.state == "idle"


def test_release_owner_task_mismatch_raises_not_task_owner(wp):
    """release owner_task 불일치 → NotTaskOwner(다른 task 슬롯 보호·부작용 0)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="other", state="leased"))
    git = FakeGit(dirty=False)
    with pytest.raises(worktree_records.NotTaskOwner) as ei:
        worktree_pool.release(pm_paths.home_at(wp.REPO), "work/A_1", owner_task="job", git_runner=git)
    assert ei.value.holder == "other"
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].state == "leased"     # 거부 — 여전히 leased


def test_release_owner_task_precedes_dirty_check(wp, proj):
    """소유검사가 dirty 판정보다 먼저 — 남의 dirty 슬롯도 stash 시도 없이 NotTaskOwner(부작용 0)."""
    (proj / "work" / "A_1").mkdir(parents=True, exist_ok=True)
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="other", state="leased"))
    git = FakeGit(dirty=True)
    with pytest.raises(worktree_records.NotTaskOwner):
        worktree_pool.release(pm_paths.home_at(wp.REPO), "work/A_1", owner_task="job", git_runner=git)
    assert not git.did("stash", "push")      # 소유검사 먼저라 stash 조차 안 함


def test_release_no_owner_task_skips_ownership_check(wp):
    """owner_task=None(백스톱·현행) → 소유검사 우회(session 무관 slot-only 반납)."""
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="whoever", state="leased"))
    git = FakeGit(dirty=False)
    lease = worktree_pool.release(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)   # owner_task 미지정
    assert lease.state == "idle"


# ════════════════════════════════════════════════════════════════════════
# slots_for_task (조회·소유검사 근거·T-0354)
# ════════════════════════════════════════════════════════════════════════


def test_slots_for_task_returns_only_leased_owned(wp):
    """slots_for_task = session==name 이고 leased 인 슬롯만(idle·타 session 제외)."""
    _seed(wp,
          _lease(wp, slot="work/A_1", repo="A", session="job", state="leased"),
          _lease(wp, slot="work/A_2", repo="A", session="job", state="idle"),
          _lease(wp, slot="work/B_1", repo="B", session="other", state="leased"))
    slots = sorted(l.slot for l in pool_store.slots_for_task(pm_paths.home_at(wp.REPO), "job"))
    assert slots == ["work/A_1"]


@pytest.mark.parametrize(
    ("slot", "repo"),
    [
        ("../escape", "A"),
        ("/tmp/A_1", "A"),
        ("work/A_1", "B"),
    ],
    ids=["traversal", "absolute", "repo-mismatch"],
)
def test_slots_for_task_strict_rejects_noncanonical_slot(wp, slot, repo):
    """strict task 슬롯 조회는 cwd 소비 전에 상대 canonical 형식과 repo 일치를 강제한다."""
    records = {
        "leases": [
            {
                "slot": slot,
                "repo": repo,
                "session": "job",
                "started": "t",
                "state": "leased",
            }
        ],
        "tasks": [{"name": "job", "prefix": None, "started": "t"}],
    }
    wp.LEASES_FILE.write_text(json.dumps(records), encoding="utf-8")

    with pytest.raises(ValueError, match="슬롯"):
        pool_store.slots_for_task_strict(pm_paths.home_at(wp.REPO), "job")


# ════════════════════════════════════════════════════════════════════════
# task reopen + end_task — 동일 정체성 복원·종료 통과 조건
# ════════════════════════════════════════════════════════════════════════


def _archive_task(wp, basename="job-20260827", content=b"old-state\x00"):
    archive = wp.TASKS_DIR / "_ended" / basename
    archive.mkdir(parents=True)
    (archive / "pm_state.md").write_bytes(content)
    return archive


def test_task_archive_candidates_only_exact_real_directories(wp):
    exact = _archive_task(wp)
    (exact.parent / "job-20260827-2").mkdir()
    (exact.parent / "job-20260827.txt").mkdir()
    (exact.parent / "other-20260827").mkdir()
    (exact.parent / "job-20260828").write_text("file", encoding="utf-8")
    try:
        (exact.parent / "job-20260829").symlink_to(exact, target_is_directory=True)
    except OSError:
        pass
    assert [path.name for path in task_store.task_archive_candidates(pm_paths.home_at(wp.REPO), "job")] == [
        "job-20260827", "job-20260827-2"
    ]


def test_reopen_task_single_archive_preserves_tree_and_record_siblings(wp, monkeypatch):
    archive = _archive_task(wp)
    payload = {
        "leases": [{"slot": "work/A_1", "repo": "A", "session": "", "started": "t", "state": "idle"}],
        "tasks": [{"name": "other", "prefix": "PAY", "started": "old"}],
        "future": {"keep": True},
    }
    wp.LEASES_FILE.write_text(json.dumps(payload), encoding="utf-8")
    monkeypatch.setattr(clock, "now_utc", lambda: "2026-08-27T14:00:00+00:00")
    result = task_lifecycle.reopen_task(pm_paths.home_at(wp.REPO), "job")
    assert result.moved_from == archive and result.moved_to == pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job")
    assert not archive.exists()
    assert (pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job") / "pm_state.md").read_bytes() == b"old-state\x00"
    assert result.task == worktree_records.Task("job", prefix=None, started="2026-08-27T14:00:00+00:00")
    rewritten = json.loads(wp.LEASES_FILE.read_text(encoding="utf-8"))
    assert rewritten["leases"] == payload["leases"] and rewritten["future"] == payload["future"]
    assert [row["name"] for row in rewritten["tasks"]] == ["other", "job"]


def test_reopen_task_zero_multiple_and_exact_selection_are_side_effect_free(wp):
    before = wp.LEASES_FILE.read_bytes() if wp.LEASES_FILE.exists() else None
    with pytest.raises(worktree_records.TaskReopenRefused, match="archive가 없음"):
        task_lifecycle.reopen_task(pm_paths.home_at(wp.REPO), "job")
    assert (wp.LEASES_FILE.read_bytes() if wp.LEASES_FILE.exists() else None) == before
    first = _archive_task(wp)
    second = _archive_task(wp, "job-20260827-2", b"second")
    with pytest.raises(worktree_records.TaskReopenRefused) as exc_info:
        task_lifecycle.reopen_task(pm_paths.home_at(wp.REPO), "job")
    assert exc_info.value.archives == (first, second)
    assert first.exists() and second.exists() and not pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job").exists()
    result = task_lifecycle.reopen_task(pm_paths.home_at(wp.REPO), "job", archive=second.name)
    assert result.moved_from == second
    assert (pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job") / "pm_state.md").read_bytes() == b"second"
    assert first.exists()


def test_reopen_task_rejects_overlapping_task_name_archive(wp):
    long_name = "job-20260827"
    archive = _archive_task(
        wp, "job-20260827-20260827", b"archive for task job-20260827"
    )
    before = wp.LEASES_FILE.read_bytes() if wp.LEASES_FILE.exists() else None

    assert task_store.task_archive_candidates(pm_paths.home_at(wp.REPO), "job") == ()
    for selected in (None, archive.name):
        with pytest.raises(worktree_records.TaskReopenRefused):
            task_lifecycle.reopen_task(pm_paths.home_at(wp.REPO), "job", archive=selected)
        assert archive.exists() and not pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job").exists()
        assert (wp.LEASES_FILE.read_bytes() if wp.LEASES_FILE.exists() else None) == before

    assert task_store.task_archive_candidates(pm_paths.home_at(wp.REPO), long_name) == (archive,)
    result = task_lifecycle.reopen_task(pm_paths.home_at(wp.REPO), long_name)
    assert result.moved_from == archive
    assert (pm_paths.task_dir(pm_paths.home_at(wp.REPO), long_name) / "pm_state.md").read_bytes() == (
        b"archive for task job-20260827"
    )


@pytest.mark.parametrize("archive", ["../job-20260827", "/tmp/job-20260827",
                                      "job\\20260827", ".", "other-20260827"])
def test_reopen_task_rejects_unsafe_or_nonmember_archive(wp, archive):
    candidate = _archive_task(wp)
    with pytest.raises(worktree_records.TaskReopenRefused):
        task_lifecycle.reopen_task(pm_paths.home_at(wp.REPO), "job", archive=archive)
    assert candidate.exists() and not pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job").exists()


def test_reopen_task_refuses_active_record_or_folder(wp):
    archive = _archive_task(wp)
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        pool_store._write_tasks(pm_paths.home_at(wp.REPO), [worktree_records.Task("job", started="t")])
    with pytest.raises(worktree_records.TaskReopenRefused, match="기록 행"):
        task_lifecycle.reopen_task(pm_paths.home_at(wp.REPO), "job")
    assert archive.exists()
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        pool_store._write_tasks(pm_paths.home_at(wp.REPO), [])
    pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job").mkdir()
    with pytest.raises(worktree_records.TaskReopenRefused, match="활성 task 폴더"):
        task_lifecycle.reopen_task(pm_paths.home_at(wp.REPO), "job")
    assert archive.exists()


def test_reopen_task_record_failure_compensates_archive_rename(wp, monkeypatch):
    archive = _archive_task(wp)
    before = wp.LEASES_FILE.read_bytes() if wp.LEASES_FILE.exists() else None
    monkeypatch.setattr(pool_store, "_write_records_raw",
                        lambda _home, data: (_ for _ in ()).throw(OSError("write")))
    with pytest.raises(worktree_records.TaskReopenRefused, match="보상 완료"):
        task_lifecycle.reopen_task(pm_paths.home_at(wp.REPO), "job")
    assert archive.exists() and not pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job").exists()
    assert (wp.LEASES_FILE.read_bytes() if wp.LEASES_FILE.exists() else None) == before


def test_reopen_task_initial_rename_failure_keeps_archive_and_records(wp, monkeypatch):
    archive = _archive_task(wp)
    before = wp.LEASES_FILE.read_bytes() if wp.LEASES_FILE.exists() else None
    monkeypatch.setattr(Path, "rename", lambda path, target: (_ for _ in ()).throw(OSError("move")))
    with pytest.raises(worktree_records.TaskReopenRefused, match="archive rename 실패"):
        task_lifecycle.reopen_task(pm_paths.home_at(wp.REPO), "job")
    assert archive.exists() and not pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job").exists()
    assert (wp.LEASES_FILE.read_bytes() if wp.LEASES_FILE.exists() else None) == before


def test_reopen_task_rollback_failure_reports_both_paths(wp, monkeypatch):
    archive = _archive_task(wp)
    active = pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job")
    real_rename = Path.rename
    def rename(path, target):
        if path == active:
            raise OSError("rollback")
        return real_rename(path, target)
    monkeypatch.setattr(Path, "rename", rename)
    monkeypatch.setattr(pool_store, "_write_records_raw",
                        lambda _home, data: (_ for _ in ()).throw(OSError("write")))
    with pytest.raises(worktree_records.TaskReopenRefused) as exc_info:
        task_lifecycle.reopen_task(pm_paths.home_at(wp.REPO), "job")
    assert str(archive) in str(exc_info.value) and str(active) in str(exc_info.value)
    assert active.exists()


def test_end_task_clean_releases_all_removes_record_and_archives(wp, proj):
    """전부 clean → 보유 슬롯 일괄 idle 반납(worktree 미삭제) + task 레코드 제거 + 서술 폴더 _ended 이동(②)."""
    (proj / "work" / "A_1").mkdir(parents=True, exist_ok=True)
    (proj / "work" / "A_2").mkdir(parents=True, exist_ok=True)
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job", session="s-test")                                        # task 레코드 + .local/tasks/job/
    task_lifecycle.close_task_session(pm_paths.home_at(wp.REPO), "job")
    (pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job") / "pm_state.md").write_text("state", encoding="utf-8")
    _seed(wp,
          _lease(wp, slot="work/A_1", repo="A", session="job", state="leased"),
          _lease(wp, slot="work/A_2", repo="A", session="job", state="leased"))
    git = FakeGit(dirty=False)
    result = task_lifecycle.end_task(pm_paths.home_at(wp.REPO), "job", git_runner=git)
    assert not result.refused
    assert set(result.released) == {"work/A_1", "work/A_2"}
    # 반납=idle·worktree 폴더는 삭제 안 함(미삭제 확인).
    states = {l.slot: l.state for l in pool_store.list_leases(pm_paths.home_at(wp.REPO))}
    assert states == {"work/A_1": "idle", "work/A_2": "idle"}
    assert (proj / "work" / "A_1").exists() and (proj / "work" / "A_2").exists()
    # task 레코드 제거.
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "job") is None
    # 서술 폴더 이동(삭제 아님) — 원본 부재·목적지 존재·내용 보존.
    assert not pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job").exists()
    assert result.moved_to is not None and result.moved_to.exists()
    assert (result.moved_to / "pm_state.md").read_text(encoding="utf-8") == "state"


def test_end_task_archive_move_serializes_bind_task(wp, monkeypatch):
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job", session="s-test")
    task_lifecycle.close_task_session(pm_paths.home_at(wp.REPO), "job")
    (pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job") / "pm_state.md").write_text("state", encoding="utf-8")

    move_entered = threading.Event()
    allow_move = threading.Event()
    bind_started = threading.Event()
    bind_done = threading.Event()
    outcomes = {}
    real_move = task_lifecycle.shutil.move

    def blocked_move(src, dest):
        move_entered.set()
        assert allow_move.wait(SYNC_TIMEOUT)
        return real_move(src, dest)

    def run_end():
        try:
            outcomes["end"] = task_lifecycle.end_task(pm_paths.home_at(wp.REPO), "job", git_runner=FakeGit(dirty=False))
        except Exception as exc:  # noqa: BLE001 — thread outcome를 본 스레드에서 단언.
            outcomes["end_error"] = exc

    def run_bind():
        bind_started.set()
        try:
            outcomes["bind"] = task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job", session="s-test")
        except Exception as exc:  # noqa: BLE001 — 구조화된 TaskArchived를 본 스레드에서 단언.
            outcomes["bind_error"] = exc
        finally:
            bind_done.set()

    monkeypatch.setattr(task_lifecycle.shutil, "move", blocked_move)
    end_thread = threading.Thread(target=run_end)
    bind_thread = threading.Thread(target=run_bind)
    end_thread.start()
    assert move_entered.wait(SYNC_TIMEOUT)
    bind_thread.start()
    assert bind_started.wait(SYNC_TIMEOUT)
    bind_finished_before_move = bind_done.wait(0.2)
    allow_move.set()
    end_thread.join(SYNC_TIMEOUT)
    bind_thread.join(SYNC_TIMEOUT)

    assert not end_thread.is_alive() and not bind_thread.is_alive()
    assert not bind_finished_before_move
    assert "end_error" not in outcomes
    assert isinstance(outcomes.get("bind_error"), worktree_records.TaskArchived)
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "job") is None
    assert not pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job").exists()
    assert outcomes["end"].moved_to.exists()


def test_end_task_dirty_refuses_with_no_side_effects(wp, proj):
    """보유 슬롯 dirty → 거부(released/moved 없음·슬롯 leased·task 레코드·서술 폴더 모두 잔존)."""
    (proj / "work" / "A_1").mkdir(parents=True, exist_ok=True)
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job", session="s-test")
    task_lifecycle.close_task_session(pm_paths.home_at(wp.REPO), "job")
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="job", state="leased"))
    git = FakeGit(dirty=True)
    result = task_lifecycle.end_task(pm_paths.home_at(wp.REPO), "job", git_runner=git)
    assert result.refused
    assert result.dirty == ["work/A_1"]
    assert result.released == [] and result.moved_to is None
    # 부작용 0.
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].state == "leased"
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "job") is not None
    assert pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job").exists()


def test_end_task_no_descriptor_folder_graceful(wp):
    """서술 폴더 부재(기록 task 레코드만) → 이동 없음(moved_to None)·반납/제거는 수행."""
    with pool_store._lease_lock(pm_paths.home_at(wp.REPO)):
        pool_store._write_tasks(pm_paths.home_at(wp.REPO), [worktree_records.Task(name="job", started="t")])   # 폴더 없이 레코드만
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="job", state="leased"))
    git = FakeGit(dirty=False)
    result = task_lifecycle.end_task(pm_paths.home_at(wp.REPO), "job", git_runner=git)
    assert result.moved_to is None
    assert result.released == ["work/A_1"]
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "job") is None
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].state == "idle"


def test_end_task_no_owned_slots_still_ends(wp):
    """보유 슬롯 0 이어도 task 레코드 제거 + 서술 폴더 이동은 수행(released 빈 리스트)."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job", session="s-test")
    task_lifecycle.close_task_session(pm_paths.home_at(wp.REPO), "job")
    git = FakeGit(dirty=False)
    result = task_lifecycle.end_task(pm_paths.home_at(wp.REPO), "job", git_runner=git)
    assert result.released == [] and not result.refused
    assert pool_store.find_task(pm_paths.home_at(wp.REPO), "job") is None
    assert result.moved_to is not None and result.moved_to.exists()


def test_end_task_clears_bound_marker(wp, proj):
    """end_task 일괄 idle 반납은 release 와 같은 방식 lifecycle — bound 마커도 해제한다(codex suggestion·T-0389)."""
    (proj / "work" / "A_1").mkdir(parents=True, exist_ok=True)
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job", session="s-test")
    task_lifecycle.close_task_session(pm_paths.home_at(wp.REPO), "job")
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="job", started="t", state="leased", bound=True))   # 사람 bind 슬롯
    git = FakeGit(dirty=False)
    result = task_lifecycle.end_task(pm_paths.home_at(wp.REPO), "job", git_runner=git)
    assert result.released == ["work/A_1"]
    released = pool_store.list_leases(pm_paths.home_at(wp.REPO))[0]
    assert released.state == "idle" and released.bound is False   # 반납 시 마커 해제


def test_end_task_archive_dir_collision_uniquifies(wp):
    """같은 날 같은 이름 재종료 목적지 충돌 → `-2` 로 유일화(덮어써 기록 유실 방지·②)."""
    import datetime as _dt
    date = _dt.datetime.now(_dt.timezone.utc).strftime("%Y%m%d")
    ended = wp.TASKS_DIR / "_ended"
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job", session="s-test")
    task_lifecycle.close_task_session(pm_paths.home_at(wp.REPO), "job")
    (ended / f"job-{date}").mkdir(parents=True, exist_ok=True)      # 먼저 차지된 목적지
    (pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job") / "x").write_text("y", encoding="utf-8")
    git = FakeGit(dirty=False)
    result = task_lifecycle.end_task(pm_paths.home_at(wp.REPO), "job", git_runner=git)
    assert result.moved_to == ended / f"job-{date}-2"
    assert result.moved_to.exists()


def test_end_task_rejects_unsafe_name_before_writes(wp, proj):
    """end_task 불법 이름(traversal) → InvalidTaskName·기록/이동 부작용 0 (must-fix ②·bind_task 와 같은 방식).

    무검증이면 `../evil` 이 `_archive_dest` 파생 후 `.local/tasks` 밖으로 `shutil.move` 한다 —
    엔진 진입점에서 write/이동 이전 fail-loud 로 닫는다(T-0353 클래스 재발 차단)."""
    # 세션이 불법 이름인 leased 슬롯을 심어(현실엔 없지만) 검증이 반납 이전임을 강제.
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="../evil", state="leased"))
    git = FakeGit(dirty=False)
    for bad in ("../evil", "/abs/x", "a/b", "  "):
        with pytest.raises(worktree_records.InvalidTaskName):
            task_lifecycle.end_task(pm_paths.home_at(wp.REPO), bad, git_runner=git)
    # 부작용 0 — 슬롯 여전히 leased(반납 안 됨).
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].state == "leased"


def test_end_task_valid_name_still_ends(wp):
    """정상 이름은 검증 통과 후 종료(검증이 정상 경로를 막지 않음·sensitivity 대조)."""
    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job", session="s-test")
    task_lifecycle.close_task_session(pm_paths.home_at(wp.REPO), "job")
    git = FakeGit(dirty=False)
    result = task_lifecycle.end_task(pm_paths.home_at(wp.REPO), "job", git_runner=git)
    assert not result.refused and pool_store.find_task(pm_paths.home_at(wp.REPO), "job") is None


def test_end_task_missing_or_without_handoff_intent_has_no_side_effects(wp, proj):
    (proj / "work" / "A_1").mkdir(parents=True)
    _seed(wp, _lease(wp, slot="work/A_1", repo="A", session="job", state="leased"))
    before = wp.LEASES_FILE.read_bytes()
    git = FakeGit(dirty=False)
    with pytest.raises(worktree_records.TaskEndRefused, match="등록 task"):
        task_lifecycle.end_task(pm_paths.home_at(wp.REPO), "job", git_runner=git)
    assert git.calls == [] and wp.LEASES_FILE.read_bytes() == before

    task_lifecycle.bind_task(pm_paths.home_at(wp.REPO), "job", session="s-test")
    before = wp.LEASES_FILE.read_bytes()
    with pytest.raises(worktree_records.TaskEndRefused, match="종료 기록이 없음"):
        task_lifecycle.end_task(pm_paths.home_at(wp.REPO), "job", git_runner=git)
    assert git.calls == [] and wp.LEASES_FILE.read_bytes() == before
    assert pm_paths.task_dir(pm_paths.home_at(wp.REPO), "job").exists()


# ════════════════════════════════════════════════════════════════════════
# readonly 공유 슬롯 — role 필드 / detached 생성 / mutation 거부 / refresh (⑬·T-0358·§F11)
# ════════════════════════════════════════════════════════════════════════


def test_lease_role_default_work_omitted_from_dict(wp):
    """role 기본("work")은 to_dict 가 방출하지 않는다 — 구 기록 왕복 byte-무손실(git 필드와 같은 방식·T-0358)."""
    lease = worktree_records.Lease(slot="work/A_1", repo="A", session="me", started="t", state="leased")
    assert lease.role == "work"
    d = lease.to_dict()
    assert "role" not in d                    # 기본이면 키 자체를 안 넣는다(하위호환).


def test_lease_role_readonly_round_trips(wp):
    """role="readonly"는 to_dict 방출·from_dict read — 왕복 보존(T-0358·additive)."""
    lease = worktree_records.Lease(slot="work/A_1", repo="A", session="", started="t",
                     state="leased", role="readonly")
    d = lease.to_dict()
    assert d["role"] == "readonly"
    restored = worktree_records.Lease.from_dict(d)
    assert restored.role == "readonly"
    assert restored == lease                  # __eq__(to_dict 동등)이 role 포함


def test_from_dict_missing_role_defaults_work_backcompat(wp):
    """구 기록(role 부재) 로드 → role="work"(하위호환 read)·재기록해도 role 키 안 생김(T-0358·회귀 유지)."""
    old = {"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}
    lease = worktree_records.Lease.from_dict(old)
    assert lease.role == "work"
    d = lease.to_dict()
    assert "role" not in d                    # role: "work" 를 덧붙이지 않는다(왕복 무손실)
    assert d == old


def test_create_slot_readonly_detached_no_session_role_recorded(wp):
    """create_slot(readonly=True) — `worktree add --detach`·role="readonly"·session/pid 없음·base 기록(⑬·§F11)."""
    _mk_bare_placeholder(wp, "A")
    git = FakeGit()
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", git_runner=git)  # base 있는 대조 세팅 위해 별도
    # 위는 일반 슬롯(대조) — 아래가 readonly 검증.
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", readonly=True, git_runner=git)
    # detached 생성 — `git worktree add --detach <path> [ref]`(브랜치를 만들지 않는다).
    assert git.did("worktree", "add", "--detach")
    assert not [c for c in git.calls if c[:2] == ["worktree", "add"] and "-b" in c]
    # 무소유 확정 — role="readonly"·session 없음(닫힘).
    assert lease.role == "readonly"
    assert lease.session == "" and worktree_records.lease_is_open(lease) is False
    assert lease.state == "leased"
    # base(released 기준면)를 git 상태 기록에 적는다 — 문서 검증 기준(§F9).
    assert isinstance(lease.git, dict) and lease.git.get("base", {}).get("branch") == "main"
    # 기록에도 role="readonly" 로 반영.
    ro = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == lease.slot)
    assert ro.role == "readonly" and ro.session == ""


def test_create_slot_readonly_origin_base_fetch(wp):
    """readonly 생성 — fetch origin 후 origin/<base> 해소되면 그 최신에서 detach(작업 슬롯 파생 규율과 같은 방식)."""
    _mk_bare_placeholder(wp, "A")
    git = FakeGit(origin_has_base=True)
    worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="main", readonly=True, git_runner=git)
    assert git.did("fetch", "origin")
    assert git.did("worktree", "add", "--detach", str(pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")), "origin/main")


def test_readonly_slot_excluded_from_alloc(wp):
    """readonly 슬롯은 alloc idle-탐색 대상이 아니다(idle 아님·무소유) → 풀 소진 NeedsCreate(⑬)."""
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="", started="t",
                       state="leased", role="readonly"))
    git = FakeGit()
    with pytest.raises(worktree_records.NeedsCreate):
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="me", git_runner=git)


# ════════════════════════════════════════════════════════════════════════
# bound 마커 — 옛 사람 bind 기록 행 reclaim 제외 (T-0389 · ADR-0013 Amendment(T-0074))
# 마커를 쓰던 `bind_slot` 은 지웠다([[T-0960]]) — 지금 True 는 옛 대여 기록을 읽을 때만 나온다.
# 재부착 경로가 그 행을 제외하고 pool 경로(alloc idle-대여·release)는 마커를 해제한다.
# 마커는 additive(구 기록 부재=False·마이그레이션 0).
# ════════════════════════════════════════════════════════════════════════


def test_bound_default_false_omitted_from_dict(wp):
    """bound 기본(False)은 to_dict 가 방출하지 않는다 — 구 기록 왕복 byte-무손실(role 필드와 같은 방식·T-0389)."""
    lease = worktree_records.Lease(slot="work/A_1", repo="A", session="me", started="t", state="leased")
    assert lease.bound is False
    assert "bound" not in lease.to_dict()      # 기본이면 키 자체를 안 넣는다(하위호환).


def test_bound_true_round_trips(wp):
    """bound=True 는 to_dict 방출·from_dict read — 왕복 보존(T-0389·additive·role 와 같은 방식)."""
    lease = worktree_records.Lease(slot="work/A_1", repo="A", session="me", started="t",
                     state="leased", bound=True)
    d = lease.to_dict()
    assert d["bound"] is True
    restored = worktree_records.Lease.from_dict(d)
    assert restored.bound is True
    assert restored == lease                   # __eq__(to_dict 동등)이 bound 포함


def test_from_dict_missing_bound_defaults_false_backcompat(wp):
    """구 기록(bound 부재) 로드 → bound=False(하위호환 read)·재기록해도 bound 키 안 생김(T-0389)."""
    old = {"slot": "work/A_1", "repo": "A", "session": "me", "started": "t", "state": "leased"}
    lease = worktree_records.Lease.from_dict(old)
    assert lease.bound is False
    d = lease.to_dict()
    assert "bound" not in d                     # bound: false 를 덧붙이지 않는다(왕복 무손실)
    assert d == old


def test_bound_lease_survives_other_session_alloc_pm78(wp):
    """PM 78 재현 — bind 후 타 명의 alloc 이 그 bound lease 를 못 뺏는다 → NeedsCreate.

    F2 task alloc(타 세션)은 진입 시 reclaim_stale 을 부른다. bound 슬롯의 pid 가 죽어 있어도
    (ephemeral bootstrap pid) 반납되지 않으므로, 그 슬롯은 leased 로 남아 alloc idle-탐색에
    안 걸린다(풀 소진). 실측 결함(타 창 세션 bind slot 이 alloc 에 반납됨)의 회귀 차단.
    """
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="A_1", started="t", state="leased", bound=True))   # 타 창 사람 bind(pid 죽음)
    git = FakeGit()
    # 타 명의(task main) alloc — 진입 reclaim_stale 이 bound 슬롯을 반납하지 못하고, 유일 슬롯이
    # leased 라 idle 후보가 없다 → NeedsCreate(사용자 승인).
    with pytest.raises(worktree_records.NeedsCreate):
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="main", git_runner=git)
    # bound 슬롯은 유실 없이 그대로(session/state/bound 보존).
    survived = pool_store.list_leases(pm_paths.home_at(wp.REPO))[0]
    assert survived.session == "A_1" and survived.state == "leased" and survived.bound is True


def test_alloc_branch_realloc_does_not_hijack_other_session_bound(wp):
    """codex must-fix — resume/branch 재부착(2경로)이 타 세션 bound lease 를 탈취하지 않는다(T-0389).

    `alloc(repo, branch=X)`/`resume=X` 가 그 브랜치를 체크아웃 중인 *타 세션 bound* 슬롯을 만나도
    session/pid/bound 를 덮지 않는다(사람 bind 정체성 보호). 유일 슬롯이 bound 라 재부착 후보에서
    제외 → 풀 소진 NeedsCreate. bound 슬롯은 세션/브랜치/마커 그대로 보존.
    """
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="A_1", started="t", state="leased", bound=True))
    git = FakeGit(head="a5-pay")   # bound 슬롯 live HEAD = a5-pay(요청 branch 와 매칭)
    with pytest.raises(worktree_records.NeedsCreate):
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", branch="a5-pay", owner_task="thief", git_runner=git)
    survived = pool_store.list_leases(pm_paths.home_at(wp.REPO))[0]
    assert survived.session == "A_1" and survived.state == "leased" and survived.bound is True
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) == "a5-pay"   # 탈취 재체크아웃 없음


def test_alloc_idle_relance_clears_bound_marker(wp, proj):
    """pool alloc 이 idle 슬롯을 재대여할 때 bound 마커를 해제한다 — 이후 현행 pid-반납 거동 복귀(T-0389).

    bind→release 후 남은 idle 슬롯을 pool alloc 이 잡으면 사람 bind 소유가 아니므로 bound 를
    clear 한다(마커가 잔존하면 reclaim 이 영영 안 돼 풀이 안 풀린다).
    """
    (proj / "work" / "A_1").mkdir(parents=True, exist_ok=True)
    # idle 슬롯에 bound 마커가 남아있는 엣지(방어) — alloc 이 재대여하며 해제해야 한다.
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="", started="t",
                       state="idle", bound=True))
    git = FakeGit()
    leased = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="me", git_runner=git)
    assert leased.slot == "work/A_1" and leased.bound is False   # pool 대여 = 마커 해제
    assert next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1").bound is False


def test_release_clears_bound_marker(wp):
    """명시 release 는 bind 점유를 종료 — bound 마커를 해제한다(git=None 와 같은 방식 teardown·T-0389)."""
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="A_1", started="t",
                       state="leased", bound=True))   # 옛 bind 기록 행
    released = worktree_pool.release(pm_paths.home_at(wp.REPO), "work/A_1")
    assert released.state == "idle" and released.bound is False
    assert next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1").bound is False


def test_force_release_clears_bound_marker(wp):
    """force_release 도 bind 점유를 종료 — bound 마커 해제(release 와 같은 방식·백스톱·T-0389)."""
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="A_1", started="t",
                       state="leased", bound=True))   # 옛 bind 기록 행
    released = worktree_pool.force_release(pm_paths.home_at(wp.REPO), "work/A_1")
    assert released.state == "idle" and released.bound is False
    assert next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1").bound is False


# ── mutation 거부 (switch·task branch·dev·sync × readonly = 에러·엔진 경로 한정·결정 ④) ──


def _seed_readonly(wp, slot="work/A_1", repo="A", *, base=True):
    git = {"base": {"branch": "main", "commit": "c0"}, "branch": None, "head": "h0",
           "submodules": [], "recorded_at": "t"} if base else None
    _seed(wp, worktree_records.Lease(slot=slot, repo=repo, session="", started="t",
                       state="leased", role="readonly", git=git))


def test_dev_rejected_on_readonly(wp):
    """dev(submodule on-branch checkout) 가 readonly 슬롯이면 ReadonlySlotMutation(T-0358)."""
    _seed_readonly(wp)
    git = FakeGit()
    with pytest.raises(pool_store.ReadonlySlotMutation) as ei:
        branch_checkout.dev(pm_paths.home_at(wp.REPO), "work/A_1", "vendor/x", "feat", git_runner=git)
    assert ei.value.op == "dev"


def test_sync_rejected_on_readonly(wp):
    """sync(submodule pin 재동기) 가 readonly 슬롯이면 ReadonlySlotMutation(fail-soft 보다 우선·T-0358)."""
    _seed_readonly(wp)
    git = FakeGit()
    with pytest.raises(pool_store.ReadonlySlotMutation) as ei:
        branch_checkout.sync(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert ei.value.op == "sync"


def test_create_task_branch_rejected_on_readonly(wp):
    """create_task_branch 가 readonly 슬롯이면 ReadonlySlotMutation — 브랜치 생성 시도 0."""
    _seed_readonly(wp)
    git = FakeGit()
    with pytest.raises(pool_store.ReadonlySlotMutation) as ei:
        branch_checkout.create_task_branch(pm_paths.home_at(wp.REPO), "work/A_1", "task/x", parent="main", owner_task="job", git_runner=git)
    assert ei.value.op == "task branch"
    assert not git.did("checkout")


def test_mutation_allowed_on_work_slot_sensitivity(wp):
    """sensitivity 대조 — work 슬롯(role 기본)엔 mutation 거부가 안 걸린다(readonly 만 예외)."""
    _switch_lease(wp, branch="a1", session="me")   # role="work"
    git = _SwitchGit(head="a1", head_sha=_NEW_SHA, refs=["a2"])
    # switch 가 ReadonlySlotMutation 을 던지지 않는다(정상 전환·기록 경로 — 거부 가드 미발동).
    result = branch_checkout.switch(pm_paths.home_at(wp.REPO), "work/A_1", "a2", protected=["main"], git_runner=git)
    assert result.branch == "a2" and pool_store.list_leases(pm_paths.home_at(wp.REPO))[0].git["branch"] == "a2"


# ── refresh (fetch → detach 이동·dirty=거부+loud·no-base·not-readonly·⑬·§F11) ──


# ref 해소 판정용 tip 모델값(T-0569) — 같은 브랜치명의 로컬 tip 과 origin tip 이 **다른 sha** 다.
# 조용한 origin 대체는 ref 문자열뿐 아니라 착지 커밋까지 바꾸므로, 판정을 sha 기준까지 내린다.
_LOCAL_ONTO_TIP = "e" * 40    # 미push 로컬 브랜치 tip(사용자가 --onto 로 원한 지점).
_ORIGIN_ONTO_TIP = "f" * 40   # origin/<branch> tip(구 sha — 조용한 대체가 집어가던 지점).


class _RefTipGit(FakeGit):
    """ref→tip sha 를 모델링하는 git runner — `checkout --detach <ref>` 가 HEAD 를 그 ref tip 으로 옮긴다.

    refresh 의 "어디로 갔나"를 ref 문자열만이 아니라 **착지 sha** 로 판정하기 위한 fake(T-0569 발견 재현:
    로컬 `<b>` 와 `origin/<b>` 가 다른 커밋일 때 어느 쪽을 집었는지는 sha 로만 확정된다). `tips` 에 없는
    ref 는 `checkout` rc≠0(미해소 ref — 실 git 의 invalid reference 모델)이라 자동 대체 0을 검증할 수 있고,
    `show-ref --verify refs/remotes/origin/<b>` 도 같은 `tips` 로 답한다(origin ref 존재 여부 단일 판정).

    ⚠️ `_resolve_base_commit` 절의 `_BaseGit` 도 `tips` 를 갖지만 **모델링 대상이 다르다** — 그쪽은 `rev-parse
    --verify` 해소(미등록=rc128) 모델이라 checkout 착지 sha 를 모델링하지 않는다."""

    def __init__(self, tips: dict, **kw):
        super().__init__(**kw)
        self.tips = dict(tips)

    def __call__(self, argv: list) -> tuple[int, str]:
        if argv[:2] == ["checkout", "--detach"]:
            self.calls.append(list(argv))
            ref = argv[-1]
            if ref not in self.tips:
                return (1, f"fatal: invalid reference: {ref}")
            self.head_sha = self.tips[ref]   # 착지 HEAD sha = 그 ref 의 tip.
            self.head = None                 # detached(실 git 와 같은 방식·symbolic-ref rc≠0).
            return (0, "")
        if argv[:3] == ["show-ref", "--verify", "--quiet"]:
            self.calls.append(list(argv))
            # `refs/remotes/origin/<b>` → tips 의 `origin/<b>` 키 존재 여부.
            return (0, "") if argv[-1].replace("refs/remotes/", "") in self.tips else (1, "")
        return super().__call__(argv)


def test_refresh_fast_forwards_detached_head(wp):
    """refresh — clean readonly 슬롯을 fetch 후 origin/<base> 최신 tip 으로 detach 이동(⑬·§F11)."""
    _seed_readonly(wp)
    git = FakeGit(origin_has_base=True)   # clean·fetch rc0·origin/main 해소
    ref, head = branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert ref == "origin/main"
    assert head == git.head_sha           # 이동 후 실 HEAD sha 를 함께 반환(T-0569)
    assert git.did("fetch", "origin")
    assert git.did("checkout", "--detach", "origin/main")   # detached HEAD 이동


def test_refresh_fetch_failure_warning_names_the_actual_fallback_ref(wp, capsys):
    """refresh — fetch 실패 대체 경고가 로컬 브랜치 / stale remote-tracking ref 를 구분한다.

    `--onto origin/<b>` 처럼 remote-tracking ref 가 기준이면 대체 대상은 로컬 브랜치가 아니라
    직전 fetch 시점에 멈춘 remote-tracking ref 다 — "로컬 …(동결 head)" 로 뭉뚱그리면 사용자가
    로컬 브랜치를 갱신해 해소하려 하지만(그 ref 는 안 움직인다) 실제 해소는 fetch 복구뿐이다.
    """
    _seed_readonly(wp)                                   # 기록된 base.branch = main(로컬 브랜치)
    branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=FakeGit(fetch_rc=1))
    local_err = capsys.readouterr().err
    assert "로컬 `main`(동결 head)" in local_err

    branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", onto="origin/main", git_runner=FakeGit(fetch_rc=1))
    remote_err = capsys.readouterr().err
    assert "stale remote-tracking `origin/main`(직전 fetch 시점 동결)" in remote_err
    assert "로컬 `origin/main`" not in remote_err


def test_frozen_fallback_label_is_the_single_source_for_fetch_warnings(wp):
    """대체 표기는 공용 라벨 하나 — 경고 문구에 하드코딩 '로컬 `{…}`' 재유입 0."""
    assert worktree_records._frozen_fallback_label("develop") == "로컬 `develop`(동결 head)"
    assert worktree_records._frozen_fallback_label("origin/develop") == (
        "stale remote-tracking `origin/develop`(직전 fetch 시점 동결)"
    )
    source = "\n".join(path.read_text(encoding="utf-8") for path in engine_python_files(TOOLS))
    assert source.count("로컬 `{") == 1, (
        "대체 표기 f-string 은 헬퍼 정의부 1곳뿐이어야 한다 — 경고 문구에 하드코딩이 되살아났다"
    )
    assert source.count("_frozen_fallback_label(") == 4, (
        "헬퍼 정의 1 + fetch 실패 경고 3곳(create_slot·refresh·rebase) "
        "= 4 — 경고가 늘거나 줄면 이 수와 함께 확인하라"
    )


def test_refresh_resyncs_submodules(wp):
    """refresh — checkout 후 submodule 재동기 명시 수행(must-fix ①·gitlink stale/자가잠금 방지·⑬)."""
    _seed_readonly(wp)
    git = FakeGit(origin_has_base=True)
    branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    # `checkout --detach` 뒤 `submodule update --init --recursive --force`(전체 재동기·readonly=dev 없음).
    assert git.did("submodule", "update", "--init", "--recursive", "--force")


def test_refresh_submodule_failure_fails_loud(wp):
    """refresh — submodule 재동기 rc≠0 이면 RefreshRefused(git-error·반쯤 갱신 성공보고 금지·must-fix ①)."""
    _seed_readonly(wp)

    class _SubFailGit(FakeGit):
        def __call__(self, argv):
            if argv[:2] == ["submodule", "update"]:
                self.calls.append(list(argv))
                return (1, "fatal: submodule sync failed")
            return super().__call__(argv)

    git = _SubFailGit(origin_has_base=True)
    with pytest.raises(worktree_records.RefreshRefused) as ei:
        branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert ei.value.reason == "git-error"


def test_refresh_updates_base_commit_when_onto_omitted(wp):
    """refresh(onto 생략) — base.commit 을 새 head 로 갱신(must-fix ②·옛 커밋 잔존 불일치 방지·⑬).

    기록된 base.commit="c0"(옛). onto 없이 refresh → HEAD 는 origin/main 최신으로 이동했으니 기록
    base.commit 도 새 head(FakeGit head_sha)로 갱신돼야 status "N behind"·기준면 기록 불일치가 안 남는다."""
    _seed_readonly(wp)   # git.base = {branch:"main", commit:"c0"}
    git = FakeGit(origin_has_base=True, head_sha=_NEW_SHA)
    branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    recorded = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1").git["base"]
    assert recorded["branch"] == "main"        # 논리 branch 보존
    assert recorded["commit"] == _NEW_SHA      # 새 head 로 갱신(옛 "c0" 아님)


def test_refresh_onto_overrides_recorded_base(wp):
    """refresh --onto 명시 → 그 기준으로 이동(기록된 base.branch 무시)·base 도 그 값으로 갱신(⑬).

    T-0569 이후 --onto 는 **준 ref 그대로** 해소한다 — origin/<branch> 파생 없이 `develop` 로 이동한다."""
    _seed_readonly(wp)
    git = FakeGit(origin_has_base=True, head_sha=_NEW_SHA)
    ref, head = branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", onto="develop", git_runner=git)
    assert (ref, head) == ("develop", _NEW_SHA)
    assert git.did("checkout", "--detach", "develop")
    recorded = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1").git["base"]
    assert recorded == {"branch": "develop", "commit": _NEW_SHA}   # base branch+commit 둘 다 갱신


# ── --onto 명시 ref 는 조용히 대체하지 않는다 (T-0569 · 사용자 실측 발견 재현) ──


def test_refresh_onto_local_branch_takes_local_tip_even_when_origin_differs(wp):
    """발견 재현 — `--onto <로컬브랜치>` 는 origin/<브랜치> 가 **다른 sha** 로 있어도 로컬 tip 을 집는다.

    구 거동: 브랜치명이 `origin/` 으로 시작 안 하면 무조건 origin/<branch> 해소를 우선해 명시 인자가
    조용히 덮였다(미push 로컬 tip 으로 갱신할 방법 자체가 없었다). 명시 인자 재해석 금지 — 사용자가
    origin 기준을 원하면 `origin/<branch>` 로 적는다. sensitivity: 그 override 를 되살리면 ref 도 sha 도
    origin 쪽이 되어 이 단언이 red."""
    _seed_readonly(wp)   # 기록된 base.branch = "main"(무관 — --onto 가 이긴다)
    git = _RefTipGit({"task/main": _LOCAL_ONTO_TIP, "origin/task/main": _ORIGIN_ONTO_TIP})
    ref, head = branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", onto="task/main", git_runner=git)
    assert (ref, head) == ("task/main", _LOCAL_ONTO_TIP)          # 준 ref·로컬 tip 착지
    assert git.did("checkout", "--detach", "task/main")
    assert not git.did("checkout", "--detach", "origin/task/main")  # 조용한 대체 0
    recorded = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1").git["base"]
    assert recorded == {"branch": "task/main", "commit": _LOCAL_ONTO_TIP}


def test_refresh_onto_origin_ref_moves_to_origin_tip(wp):
    """`--onto origin/<branch>` 명시 = 원격 기준 — 그대로 origin tip 으로 이동(불변·T-0569)."""
    _seed_readonly(wp)
    git = _RefTipGit({"task/main": _LOCAL_ONTO_TIP, "origin/task/main": _ORIGIN_ONTO_TIP})
    ref, head = branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", onto="origin/task/main", git_runner=git)
    assert (ref, head) == ("origin/task/main", _ORIGIN_ONTO_TIP)
    assert git.did("checkout", "--detach", "origin/task/main")


def test_refresh_without_onto_still_prefers_origin_tip(wp):
    """`--onto` 미지정 기본 경로는 origin 자동 우선 유지 — 기록된 base 를 origin tip 으로 갱신(T-0569).

    readonly 기준면은 공개된 released 상태를 반영한다는 기본 경로 설계 의도 — 로컬 `main` 이 앞서 있어도
    origin/main tip 을 집는다(명시 경로와 대칭 판정: 여기선 origin 쪽 sha 가 정답)."""
    _seed_readonly(wp)   # 기록된 base.branch = "main"
    git = _RefTipGit({"main": _LOCAL_ONTO_TIP, "origin/main": _ORIGIN_ONTO_TIP})
    ref, head = branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert (ref, head) == ("origin/main", _ORIGIN_ONTO_TIP)
    recorded = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1").git["base"]
    assert recorded == {"branch": "main", "commit": _ORIGIN_ONTO_TIP}   # 논리 branch 는 보존


def test_refresh_without_onto_falls_back_to_local_when_origin_ref_absent(wp):
    """`--onto` 미지정 + origin/<base> 미해소 → 로컬 <base> 대체(기본 경로 불변·T-0569)."""
    _seed_readonly(wp)
    git = _RefTipGit({"main": _LOCAL_ONTO_TIP})   # origin/main 없음
    ref, head = branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert (ref, head) == ("main", _LOCAL_ONTO_TIP)
    assert git.did("checkout", "--detach", "main")


def test_refresh_unresolvable_onto_fails_loud_without_substitution(wp):
    """`--onto` ref 해소 실패는 자동 대체 없이 fail-loud — 메시지에 실제 ref + 대체 안 함 안내(T-0569).

    origin/<branch> 가 존재해도 대체하지 않는다(대체가 필요한 상황이면 조용히 바꾸지 말고 loud 거부).
    실패한 refresh 는 기록 기준면도 건드리지 않는다."""
    _seed_readonly(wp)
    git = _RefTipGit({"origin/task/main": _ORIGIN_ONTO_TIP})   # 로컬 task/main 부재·origin 만 존재
    with pytest.raises(worktree_records.RefreshRefused) as ei:
        branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", onto="task/main", git_runner=git)
    assert ei.value.reason == "git-error"
    msg = str(ei.value)
    assert "task/main" in msg and "자동 대체" in msg   # 실제 ref + 대체 안 함을 loud 안내
    assert not git.did("checkout", "--detach", "origin/task/main")   # 대체 시도 0
    recorded = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1").git["base"]
    assert recorded == {"branch": "main", "commit": "c0"}   # 기준면 기록 불변(반쯤 갱신 없음)


def test_refresh_dirty_refused_loud(wp):
    """refresh — dirty(누군가 씀·신호)면 거부 + loud(조용히 reset 안 함·⑬·§F11·결정)."""
    _seed_readonly(wp)
    git = FakeGit(dirty=True)   # 미커밋 변경 있음
    with pytest.raises(worktree_records.RefreshRefused) as ei:
        branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert ei.value.reason == "dirty"
    # 조용히 reset 안 함 — checkout --detach 를 부르지 않았다.
    assert not git.did("checkout", "--detach", "origin/main")


def test_refresh_no_base_no_onto_refused(wp):
    """refresh — base 미기록 + --onto 없음 → 거부(추론 금지·결정 ⑪ 정신·⑬)."""
    _seed_readonly(wp, base=False)   # base 미기록
    git = FakeGit()
    with pytest.raises(worktree_records.RefreshRefused) as ei:
        branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert ei.value.reason == "no-base"


def test_refresh_rejected_on_non_readonly(wp):
    """refresh — 대상이 readonly 가 아니면 거부(작업 슬롯 detach 이동=브랜치 위치 유실·⑬)."""
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="me", started="t",
                       state="leased"))   # role="work"
    git = FakeGit()
    with pytest.raises(worktree_records.RefreshRefused) as ei:
        branch_checkout.refresh(pm_paths.home_at(wp.REPO), "work/A_1", onto="origin/main", git_runner=git)
    assert ei.value.reason == "not-readonly"


def test_slot_role_helper_defaults_work_for_absent(wp):
    """_slot_role — 미등록 슬롯/구 기록(role 부재)은 "work"(fail-soft·mutation 거부 기본 non-readonly)."""
    assert pool_store._slot_role(pm_paths.home_at(wp.REPO), "work/absent_9") == "work"
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="me", started="t", state="leased"))
    assert pool_store._slot_role(pm_paths.home_at(wp.REPO), "work/A_1") == "work"
    _seed_readonly(wp, slot="work/A_1")
    assert pool_store._slot_role(pm_paths.home_at(wp.REPO), "work/A_1") == "readonly"


# ── lease-lifecycle 거부: release / force_release × readonly (should-fix·⑬) ──


def test_release_rejected_on_readonly(wp):
    """release 가 readonly 슬롯이면 ReadonlySlotNotLeasable(무소유 공유 자산·idle 화→alloc 탈취 방지·T-0358)."""
    _seed_readonly(wp)
    git = FakeGit()
    with pytest.raises(pool_store.ReadonlySlotNotLeasable) as ei:
        worktree_pool.release(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert ei.value.op == "release"
    # 기록 미변경 — 여전히 leased·role readonly(idle 화 안 됨).
    after = pool_store.list_leases(pm_paths.home_at(wp.REPO))[0]
    assert after.state == "leased" and after.role == "readonly"


def test_force_release_rejected_on_readonly(wp):
    """force_release(강제 백스톱)도 readonly 슬롯이면 거부(release 와 같은 방식·⑬)."""
    _seed_readonly(wp)
    git = FakeGit()
    with pytest.raises(pool_store.ReadonlySlotNotLeasable) as ei:
        worktree_pool.force_release(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert ei.value.op == "force-release"


def test_lease_ops_allowed_on_work_slot_sensitivity(wp):
    """sensitivity 대조 — work 슬롯엔 release 거부가 안 걸린다(readonly 만 예외)."""
    # release: work 슬롯 정상 idle 화.
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="me", started="t", state="leased"))
    git = FakeGit()
    released = worktree_pool.release(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert released.state == "idle"


# ── CLI: refresh / readonly mutation surface (⑬·T-0358·§F11) ─────────────────


def test_main_refresh_dispatches_to_refresh_backbone(wp, monkeypatch, capsys):
    """CLI — `refresh <slot> --onto <b>` 이 refresh 백본을 정규화 슬롯/onto 로 호출하고 rc 0(⑬)."""
    seen = {}

    def spy_refresh(_home, slot, *, onto=None, git_runner=None):
        seen.update(slot=slot, onto=onto)
        return "origin/main", _NEW_SHA

    monkeypatch.setattr(branch_checkout, "refresh", spy_refresh)
    rc = wp.main(["refresh", "A_1", "--onto", "main"])
    assert rc == 0
    assert seen == {"slot": "work/A_1", "onto": "main"}
    assert "refresh" in capsys.readouterr().out


def test_main_refresh_reports_resolved_ref_and_sha(wp, monkeypatch, capsys):
    """CLI — 성공 메시지가 백본이 돌려준 **실제 이동 ref + HEAD sha** 를 찍는다(추정 아님·T-0569).

    구 거동은 `--onto` 를 조용히 origin/<branch> 로 바꾼 뒤 그 이름으로 성공 보고해 사용자가 어디로
    갔는지 오인했다 — 보고값을 백본 실측(ref·sha)에 붙인다."""
    monkeypatch.setattr(branch_checkout, "refresh",
                        lambda _home, slot, *, onto=None, git_runner=None: ("task/main", _LOCAL_ONTO_TIP))
    rc = wp.main(["refresh", "A_1", "--onto", "task/main"])
    assert rc == 0
    out = capsys.readouterr().out
    assert "task/main" in out and _LOCAL_ONTO_TIP[:12] in out
    assert "origin/" not in out          # 명시 ref 를 다른 이름으로 보고하지 않는다


def test_main_refresh_reports_unknown_sha_placeholder(wp, monkeypatch, capsys):
    """CLI — sha 조회 불가(백본이 빈 문자열)면 `?` 로 표기하고 성공 보고는 유지(fail-soft·T-0569).

    단언은 sha 자리(`@ ?`)까지 내린다 — 헐거운 `"?" in out` 은 메시지 어디에 물음표가 있어도
    통과해 placeholder 소실을 못 잡는다.
    """
    monkeypatch.setattr(branch_checkout, "refresh",
                        lambda _home, slot, *, onto=None, git_runner=None: ("origin/main", ""))
    rc = wp.main(["refresh", "A_1"])
    assert rc == 0
    out = capsys.readouterr().out
    assert "origin/main @ ?" in out


def test_main_refresh_dirty_refused_returns_rc1(wp, monkeypatch, capsys):
    """CLI — refresh 가 RefreshRefused(dirty) 면 rc 1 + stderr loud(조용히 reset 금지·⑬)."""
    def boom(_home, *a, **k):
        raise worktree_records.RefreshRefused("work/A_1", "dirty")
    monkeypatch.setattr(branch_checkout, "refresh", boom)
    rc = wp.main(["refresh", "A_1"])
    assert rc == 1
    assert "미커밋" in capsys.readouterr().err


def test_main_status_surfaces_role(wp, monkeypatch, capsys):
    """CLI — status 가 슬롯 role(readonly)을 surface(⑬·T-0358)."""
    _seed(wp, worktree_records.Lease(slot="work/A_1", repo="A", session="", started="t",
                       state="leased", role="readonly"))
    monkeypatch.setattr(worktree_status, "slot_git_status", lambda _home, slot, **k: _status_row(
        slot, branch=None, parent={"name": "main", "fork": "c0", "ref": "origin/main",
                                   "ahead": 0, "behind": 0}))
    rc = wp.main(["status", "A_1"])
    assert rc == 0
    assert "role:" in capsys.readouterr().out


# ════════════════════════════════════════════════════════════════════════
# T-0359 — status(submodule/dirty·단일/일괄) + rebase(선-검사·충돌 그대로·기록 원자·§F10·⑩)
# ════════════════════════════════════════════════════════════════════════

_REBASED_BASE_TIP = "d" * 40   # rebase 후 base 브랜치 tip(성공 기록 갱신 검증값).
_REBASED_HEAD = "e" * 40       # rebase 후 슬롯 HEAD sha.


_FEAT_PARENT = {"feat": {"name": "main", "fork": _OLD_SHA}}   # 기본 부모 기록(브랜치 feat → main).


class _RebaseGit:
    """rebase/status 커스텀 runner — fetch·rebase·rev-parse(--verify/--git-path)·submodule·dirty·부모 기록 모델.

    `rebase_rc`(단일) 또는 `rebase_seq`(호출 순서별 rc 리스트·일괄 독립성 검증) 로 rebase 결과를
    모델링한다. `sub_detached` = submodule 이 detached(=drift 후보·symbolic-ref rc≠0)인지.
    `parents` = 브랜치→`{name, fork}` 부모 기록(생략 시 `_FEAT_PARENT`·`{}` = 기록 없음) — git config
    저장소 `self.config` 로 펼치고 `config` 쓰기가 그 저장소를 갱신한다. `rev-list --left-right --count`
    는 `0\t0`, `stash list` 는 빈 출력."""

    def __init__(self, *, dirty=False, head="feat", head_sha=_REBASED_HEAD,
                 fetch_rc=0, origin_has_base=True, rebase_rc=0, rebase_seq=None,
                 tips=None, subs="", sub_detached=False, parents=None):
        self.config: dict = {}
        for branch, record in (_FEAT_PARENT if parents is None else parents).items():
            self.config[f"branch.{branch}.pm-parent"] = record["name"]
            self.config[f"branch.{branch}.pm-fork"] = record["fork"]
        self.dirty = dirty
        self.head = head
        self.head_sha = head_sha
        self.fetch_rc = fetch_rc
        self.origin_has_base = origin_has_base
        self.rebase_rc = rebase_rc
        self.rebase_seq = list(rebase_seq) if rebase_seq is not None else None
        self.tips = tips or {}
        self.subs = subs
        self.sub_detached = sub_detached
        self.calls: list[list] = []

    def __call__(self, argv):
        self.calls.append(list(argv))
        if argv[:1] == ["-C"]:                       # submodule 컨텍스트(-C <sub> ...).
            sub_argv = argv[2:]
            if sub_argv[:1] == ["symbolic-ref"]:
                return (1, "detached\n") if self.sub_detached else (0, "refs/heads/x\n")
            return (0, "")                           # -C <sub> status --porcelain 등 → clean.
        if argv[:2] == ["rev-parse", "--git-path"]:
            return (0, f".git/{argv[-1]}\n")         # 경로만 반환·실재는 fs(미생성=False).
        if argv[:2] == ["rev-parse", "--verify"]:
            ref = argv[-1]
            key = ref[: -len("^{commit}")] if ref.endswith("^{commit}") else ref
            sha = self.tips.get(key)
            return (0, sha + "\n") if sha else (128, "fatal: bad revision\n")
        if argv == ["rev-parse", "HEAD"]:
            return (0, self.head_sha + "\n")
        if argv == ["symbolic-ref", "HEAD"]:
            # T-0377: full ref 반환 — current_branch 가 refs/heads/ 접두를 벗긴다.
            return (0, "refs/heads/" + self.head + "\n") if self.head else (1, "detached\n")
        if argv == ["submodule", "status"]:
            return (0, self.subs)
        if argv[:2] == ["status", "--porcelain"]:
            return (0, " M f\n") if self.dirty else (0, "")
        if argv[:2] == ["fetch", "origin"]:
            return (self.fetch_rc, "" if self.fetch_rc == 0 else "fatal: could not fetch\n")
        if argv[:3] == ["show-ref", "--verify", "--quiet"]:
            return (0, "") if self.origin_has_base else (1, "")
        if argv[:1] == ["config"]:
            return _answer_config(self.config, argv[1:])
        if argv[:3] == ["rev-list", "--left-right", "--count"]:
            return (0, "0\t0\n")
        if argv[:2] == ["stash", "list"]:
            return (0, "")
        if argv[:1] == ["rebase"]:
            if self.rebase_seq is not None:
                rc = self.rebase_seq.pop(0) if self.rebase_seq else 0
            else:
                rc = self.rebase_rc
            return (rc, "" if rc == 0 else "CONFLICT (content): merge conflict in f\n")
        return (0, "")

    def did(self, *prefix) -> bool:
        return any(c[: len(prefix)] == list(prefix) for c in self.calls)


# ── status — submodule pin/drift + dirty 합류(T-0359 조회 확장) ───────────────


def test_slot_git_status_runs_no_submodule_query(wp):
    """slot_git_status 는 `git submodule status` 를 부르지 않고 submodules 키를 내지 않는다 — submodule
    판정은 그것을 그리는 status() 행만 싣는다(T-0961 · Git for Windows 1회 약 2초)."""
    _seed_git_lease(wp)
    git = _RebaseGit(dirty=True, subs="+deadbeef vendor/x\n", sub_detached=True)
    st = worktree_status.slot_git_status(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert st["dirty"] is True
    assert "submodules" not in st
    assert not git.did("submodule")

    row = worktree_status.status(pm_paths.home_at(wp.REPO), slot="work/A_1", git_runner=git)[0]
    assert len(row["submodules"]) == 1
    sub = row["submodules"][0]
    assert sub.path == "vendor/x" and sub.kind == "drift" and sub.warning is True


def test_slot_git_status_clean_no_submodules(wp):
    """dirty=False·submodule 없음 → dirty False·status 행 submodules []."""
    _seed_git_lease(wp)
    git = _RebaseGit(dirty=False, subs="")
    st = worktree_status.slot_git_status(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git)
    assert st["dirty"] is False
    assert worktree_status.status(pm_paths.home_at(wp.REPO), slot="work/A_1", git_runner=git)[0]["submodules"] == []


# ── status(단일/일괄/무인자) ─────────────────────────────────────────────────


def test_status_single_slot_returns_one_row(wp):
    """status(slot=…) → 그 슬롯 하나(role 포함)."""
    _seed_git_lease(wp, session="job")
    git = _RebaseGit()
    rows = worktree_status.status(pm_paths.home_at(wp.REPO), slot="work/A_1", git_runner=git)
    assert len(rows) == 1 and rows[0]["slot"] == "work/A_1" and rows[0]["role"] == "work"


def test_status_task_batch_returns_all_owned(wp):
    """status(task=…) → 그 task 보유 leased 슬롯 전부(idle·타 session 제외)."""
    _seed(wp,
          _lease(wp, slot="work/A_1", repo="A", session="job", state="leased"),
          _lease(wp, slot="work/A_2", repo="A", session="job", state="leased"),
          _lease(wp, slot="work/A_3", repo="A", session="job", state="idle"),
          _lease(wp, slot="work/B_1", repo="B", session="other", state="leased"))
    git = _RebaseGit()
    rows = worktree_status.status(pm_paths.home_at(wp.REPO), task="job", git_runner=git)
    assert sorted(r["slot"] for r in rows) == ["work/A_1", "work/A_2"]


def test_status_no_arg_resolves_my_task_slots(wp, monkeypatch):
    """status() 무인자 → 내 task(_default_session) 전 슬롯(spike §F10)."""
    _seed(wp,
          _lease(wp, slot="work/A_1", repo="A", session="job", state="leased"),
          _lease(wp, slot="work/A_2", repo="A", session="job", state="leased"))
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    git = _RebaseGit()
    rows = worktree_status.status(pm_paths.home_at(wp.REPO), git_runner=git)
    assert sorted(r["slot"] for r in rows) == ["work/A_1", "work/A_2"]


# ── rebase — 선-검사(스킵+loud) ──────────────────────────────────────────────


def _seed_rebase_lease(wp, *, slot="work/A_1", repo="A", session="job", role="work"):
    """rebase 전제 leased 엔트리(브랜치 feat git 상태 기록·role 지정 — 부모 기록은 `_RebaseGit.parents`)."""
    git = {"branch": "feat", "head": _OLD_SHA, "submodules": [], "recorded_at": "t"}
    _seed(wp, worktree_records.Lease(slot=slot, repo=repo, session=session, started="t", state="leased", git=git, role=role))


def test_rebase_skips_not_owned_slot_loud(wp, monkeypatch):
    """선-검사 — 내 세션 소유(leased) 슬롯이 아니면 스킵(not-owner)·rebase 미시도."""
    _seed_rebase_lease(wp, session="other")
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    git = _RebaseGit()
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], git_runner=git)
    assert r.outcome == worktree_records.REBASE_SKIPPED and r.reason.startswith("not-owner")
    assert not git.did("rebase")   # rebase 자체를 시도하지 않음


def test_rebase_skips_dirty_slot_loud(wp, monkeypatch):
    """선-검사 — dirty(미커밋)면 스킵(dirty·rebase 는 clean 전제)."""
    _seed_rebase_lease(wp)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    git = _RebaseGit(dirty=True)
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], git_runner=git)
    assert r.outcome == worktree_records.REBASE_SKIPPED and r.reason == "dirty"
    assert not git.did("rebase")


def test_rebase_skips_in_progress_slot_loud(wp, monkeypatch):
    """선-검사 — rebase 진행 중이면 스킵(in-progress·먼저 해소)."""
    _seed_rebase_lease(wp)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    monkeypatch.setattr(branch_checkout, "_rebase_in_progress", lambda _home, slot, **k: True)
    git = _RebaseGit()
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], git_runner=git)
    assert r.outcome == worktree_records.REBASE_SKIPPED and r.reason == "in-progress"
    assert not git.did("rebase")


def test_rebase_skips_readonly_slot(wp, monkeypatch):
    """선-검사 — readonly 공유 슬롯은 mutation 불가(스킵 readonly·refresh 로만)."""
    _seed_rebase_lease(wp, session="", role="readonly")
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    git = _RebaseGit()
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], git_runner=git)
    assert r.outcome == worktree_records.REBASE_SKIPPED and r.reason == "readonly"


# ── rebase — 성공(기록 원자 갱신) / 충돌(그대로 + loud·미갱신) ────────────────


def test_rebase_success_records_fork_then_snapshot(wp, monkeypatch):
    """성공 → 부모 기록 fork=대상 tip 갱신 + 대여 기록의 git 상태(head·recorded_at) 갱신 · 결과 base=부모 이름."""
    _seed_rebase_lease(wp)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    git = _RebaseGit(rebase_rc=0, tips={"origin/main": _REBASED_BASE_TIP},
                     head_sha=_REBASED_HEAD)
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], git_runner=git)
    assert r.outcome == worktree_records.REBASE_REBASED and r.base == "main"
    assert r.new_head == _REBASED_HEAD
    assert git.config["branch.feat.pm-parent"] == "main"
    assert git.config["branch.feat.pm-fork"] == _REBASED_BASE_TIP
    recorded = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1").git
    assert recorded["head"] == _REBASED_HEAD and recorded["recorded_at"] != "t"
    assert git.did("fetch", "origin") and git.did("rebase", "origin/main")


def test_rebase_conflict_leaves_state_and_does_not_update_records(wp, monkeypatch):
    """충돌 → 그 상태 그대로(엔진 abort 안 함) + 부모 기록·대여 기록 **미갱신**(미완·§F10)."""
    _seed_rebase_lease(wp)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    git = _RebaseGit(rebase_rc=1, tips={"origin/main": _REBASED_BASE_TIP})
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], git_runner=git)
    assert r.outcome == worktree_records.REBASE_CONFLICT and "CONFLICT" in (r.reason or "")
    assert r.base == "main"
    # 엔진이 임의 abort 하지 않았다.
    assert not git.did("rebase", "--abort")
    assert git.config["branch.feat.pm-fork"] == _OLD_SHA
    recorded = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1").git
    assert recorded["head"] == _OLD_SHA and recorded["recorded_at"] == "t"


def test_rebase_onto_conflict_leaves_records_fully_unchanged(wp, monkeypatch):
    """--onto + 충돌 → 부모 기록·대여 기록 **완전 불변** — onto 를 rebase 이전에 기록하지 않는다
    (T-0359 must-fix·no-onto 충돌 경로와 대칭·거짓 부모 주장 차단)."""
    _seed_rebase_lease(wp)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    # onto=develop 는 해소되나(검증 통과) rebase 는 충돌(rc1) — 부모 기록은 옛 main 그대로여야.
    git = _RebaseGit(rebase_rc=1, origin_has_base=True,
                     tips={"develop": _REBASED_BASE_TIP, "origin/develop": _REBASED_BASE_TIP})
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], onto="develop", git_runner=git)
    assert r.outcome == worktree_records.REBASE_CONFLICT
    assert not git.did("rebase", "--abort")   # 엔진 abort 안 함
    assert git.config == {"branch.feat.pm-parent": "main", "branch.feat.pm-fork": _OLD_SHA}
    recorded = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1").git
    assert recorded["head"] == _OLD_SHA and recorded["recorded_at"] == "t"


def test_rebase_onto_replaces_parent_on_success(wp, monkeypatch):
    """--onto 성공 → 준 값 그대로 rebase 하고 부모 이름을 그 값으로 바꾼다(fork=그 tip)."""
    _seed_rebase_lease(wp)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    git = _RebaseGit(rebase_rc=0, tips={"develop": _REBASED_BASE_TIP})
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], onto="develop", git_runner=git)
    assert r.outcome == worktree_records.REBASE_REBASED and r.base == "develop"
    assert git.did("rebase", "develop") and not git.did("rebase", "origin/develop")
    assert git.config == {"branch.feat.pm-parent": "develop", "branch.feat.pm-fork": _REBASED_BASE_TIP}


def test_rebase_without_parent_record_skips_no_parent(wp, monkeypatch):
    """부모 기록 없음 + --onto 없음 → `no-parent` 스킵 · fetch·rebase 시도 0(추론 금지)."""
    _seed_rebase_lease(wp)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    git = _RebaseGit(parents={})
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], git_runner=git)
    assert r.outcome == worktree_records.REBASE_SKIPPED and r.reason == "no-parent"
    assert not git.did("fetch") and not git.did("rebase")
    assert "부모" in branch_checkout._rebase_skip_reason(pm_paths.home_at(wp.REPO), "no-parent")


def test_rebase_detached_slot_skips_no_branch(wp, monkeypatch):
    """detached 슬롯 → `no-branch` 스킵(부모 기록 대상 브랜치가 없다)."""
    _seed_rebase_lease(wp)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    git = _RebaseGit(head=None)
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], git_runner=git)
    assert r.outcome == worktree_records.REBASE_SKIPPED and r.reason == "no-branch"
    assert not git.did("rebase")


def test_rebase_unresolvable_onto_skips(wp, monkeypatch):
    """--onto ref 해소 실패 → `unresolvable-onto` 스킵 · 부모 기록 불변."""
    _seed_rebase_lease(wp)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    git = _RebaseGit(tips={})
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], onto="nope", git_runner=git)
    assert r.outcome == worktree_records.REBASE_SKIPPED and r.reason == "unresolvable-onto"
    assert not git.did("rebase")
    assert git.config["branch.feat.pm-parent"] == "main"


# ── rebase — 대상 ref 신선도(실 git) ──────────────────────────────────────────
# `_rebase_one` 이 `--onto` 로 준 로컬 브랜치를 같은 이름의 stale `origin/<base>` 로 조용히
# 대체하던 결함(재현: origin 에 안 올리는 통합 브랜치가 로컬 tip 대신 origin 의 낡은 기록 위로
# rebase 시작). mock(`_RebaseGit`)의 `show-ref`/`rev-list` 존재-검사 모델로는 "대체가 일어났는가"만
# 보이고 "어느 ref 값으로" 는 안 보이므로, 실 git 로 로컬/origin 을 실제로 갈라놓고 **rebase 대상
# ref 를 값으로** 단언한다(존재 검사 아님).


def _push_local_only_commit(tmp_path: Path, bare: Path, branch: str, *, label: str) -> str:
    """`bare`(bare repo)의 로컬 `refs/heads/<branch>` 만 전진시킨다 — 옆 `origin`(fs 원격)은 안 건드림.

    bare 는 워킹트리가 없어 직접 커밋 불가 — 임시 non-bare clone 에서 커밋 후 그 clone 을
    **`bare` 에** push 한다(origin 이 아니라 bare 에 push 해야 "origin 엔 안 올린 로컬 전진"
    상황이 된다 — `origin/<branch>` 는 이 커밋을 모른다). 반환 = 새 커밋 sha."""
    clone_dir = tmp_path / f"{branch}-local-advance-{label}"
    _git(tmp_path, "clone", "-q", str(bare), str(clone_dir))
    _git(clone_dir, "checkout", "-q", branch)
    (clone_dir / f"LOCAL_ONLY_{label}.txt").write_text(f"{label}\n", encoding="utf-8")
    _git(clone_dir, "add", f"LOCAL_ONLY_{label}.txt")
    _git(clone_dir, "commit", "-q", "-m", f"{branch} local-only advance ({label}, not pushed to origin)")
    tip = _git(clone_dir, "rev-parse", branch).stdout.strip()
    _git(clone_dir, "push", "-q", str(bare), f"{branch}:{branch}")
    return tip


def _mk_release_family(tmp_path: Path, wp) -> "tuple[Path, Path]":
    """family origin(main + release) + bare clone(refspec 보정 + fetch) — 3 rebase 신선도 테스트 공용.

    반환 = (origin 작업 repo, bare)."""
    origin = _init_repo(tmp_path / "A-origin")
    _git(origin, "checkout", "-q", "-b", "release")
    (origin / "R0.txt").write_text("r0\n", encoding="utf-8")
    _git(origin, "add", "R0.txt")
    _git(origin, "commit", "-q", "-m", "release r0")
    _git(origin, "checkout", "-q", "main")
    bare = pm_paths.bare_repo_path(pm_paths.home_at(wp.REPO), "A")
    bare.parent.mkdir(parents=True, exist_ok=True)
    _git(tmp_path, "clone", "--bare", "-q", str(origin), str(bare))
    _git(bare, "config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*")
    _git(bare, "fetch", "-q", "origin")
    return origin, bare


def _spy_runner(real_runner):
    """실 runner 를 감싸 argv 호출을 그대로 기록하면서 실행은 real git 로 위임(값 단언용)."""
    calls: list[list] = []

    def _run(argv):
        calls.append(list(argv))
        return real_runner(argv)

    return _run, calls


@_git_required
def test_real_git_rebase_onto_explicit_uses_given_ref_not_stale_origin(proj, tmp_path, monkeypatch):
    """실 git — `--onto release`(로컬 앞섬) → `origin/release`(stale) 대체 없이 **준 ref 그대로** rebase.

    origin/release 는 R0 에 동결(로컬만 R0→R1 로컬-전용 전진) — `--onto` 명시는 대체를 아예
    시도하지 않으므로, rebase 호출 argv 가 정확히 `["rebase", "release"]`(값)이고
    `["rebase", "origin/release"]` 는 한 번도 없어야 한다."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "me")

    origin, bare = _mk_release_family(tmp_path, wp)
    local_tip = _push_local_only_commit(tmp_path, bare, "release", label="r1")
    # 전제 — origin/release 는 R0 에 동결, 로컬 release 는 R1(local_tip)로 앞섬.
    assert _git(bare, "rev-parse", "refs/remotes/origin/release").stdout.strip() != local_tip

    worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="release", init_submodules=False)
    _seat_on_work_branch(wp, "work/A_1", "release")
    # 생성은 풀 확장이고 점유는 대여다 — rebase 는 내 명의 leased 슬롯에서만 돈다(T-0915).
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="me")
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)
    real_runner = worktree_git._real_git_runner(slot_dir)
    spy, calls = _spy_runner(real_runner)

    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), [lease.slot], onto="release", git_runner=spy)
    assert r.outcome == worktree_records.REBASE_REBASED, r.reason
    assert ["rebase", "release"] in calls, f"준 ref 그대로 rebase 안 됨: {calls!r}"
    assert ["rebase", "origin/release"] not in calls, "stale origin/release 로 조용히 대체됐다"
    assert _git(slot_dir, "rev-parse", "HEAD").stdout.strip() == local_tip, \
        "슬롯 HEAD 가 로컬 release(R1)가 아니라 stale origin/release(R0)로 rebase 됐다"


@_git_required
def test_real_git_rebase_no_onto_prefers_local_when_origin_stale(proj, tmp_path, monkeypatch):
    """실 git — `--onto` 생략(기록된 base=release)·origin stale → 대체 건너뛰고 로컬 tip 채택 + stderr 고지."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "me")

    origin, bare = _mk_release_family(tmp_path, wp)
    local_tip = _push_local_only_commit(tmp_path, bare, "release", label="r1")

    worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="release", init_submodules=False)
    _seat_on_work_branch(wp, "work/A_1", "release")
    # 생성은 풀 확장이고 점유는 대여다 — rebase 는 내 명의 leased 슬롯에서만 돈다(T-0915).
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="me")
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)
    real_runner = worktree_git._real_git_runner(slot_dir)
    spy, calls = _spy_runner(real_runner)

    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), [lease.slot], git_runner=spy)
    assert r.outcome == worktree_records.REBASE_REBASED, r.reason
    assert r.base == "release"
    assert ["rebase", "release"] in calls, f"로컬 release 로 rebase 안 됨: {calls!r}"
    assert ["rebase", "origin/release"] not in calls, "stale origin/release 로 조용히 대체됐다"
    assert _git(slot_dir, "rev-parse", "HEAD").stdout.strip() == local_tip


@_git_required
def test_real_git_rebase_no_onto_prefers_local_when_origin_stale_stderr(proj, tmp_path, monkeypatch, capsys):
    """위 케이스의 stderr 고지 — 대체를 건너뛴 사실이 조용히 넘어가지 않는다."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "me")

    origin, bare = _mk_release_family(tmp_path, wp)
    _push_local_only_commit(tmp_path, bare, "release", label="r1")

    worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="release", init_submodules=False)
    _seat_on_work_branch(wp, "work/A_1", "release")
    # 생성은 풀 확장이고 점유는 대여다 — rebase 는 내 명의 leased 슬롯에서만 돈다(T-0915).
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="me")
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)
    spy, _calls = _spy_runner(worktree_git._real_git_runner(slot_dir))

    capsys.readouterr()   # create_slot 의 콘솔 출력 소거(신호 격리).
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), [lease.slot], git_runner=spy)
    assert r.outcome == worktree_records.REBASE_REBASED, r.reason
    err = capsys.readouterr().err
    assert "release" in err and "origin/release" in err and lease.slot in err, \
        f"origin 대체를 건너뛴 사실이 stderr 에 없다: {err!r}"


@_git_required
def test_real_git_rebase_no_onto_diverged_prefers_local_and_reports_two_counts(
    proj, tmp_path, monkeypatch, capsys,
):
    """실 git — origin·로컬이 각자 다른 커밋으로 전진한 diverged 상황 → 로컬 tip 을 값으로 채택하고
    stderr 에 좌(origin 전용)·우(로컬 전용) 두 수를 값으로 찍는다. `rev-list --left-right --count`
    호출은 1회뿐이다(spy)."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "me")

    origin, bare = _mk_release_family(tmp_path, wp)
    worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="release", init_submodules=False)
    _seat_on_work_branch(wp, "work/A_1", "release")
    # 생성은 풀 확장이고 점유는 대여다 — rebase 는 내 명의 leased 슬롯에서만 돈다(T-0915).
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="me")
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)

    # 로컬(=bare 의 refs/heads/release)을 2 커밋 전진 — origin 은 안 건드림.
    _push_local_only_commit(tmp_path, bare, "release", label="r1")
    local_tip = _push_local_only_commit(tmp_path, bare, "release", label="r2")

    # origin(외부 fake remote)은 별도로 1 커밋 전진 — 로컬과 서로 다른 커밋(diverged).
    _git(origin, "checkout", "-q", "release")
    (origin / "R1_ORIGIN.txt").write_text("origin-only\n", encoding="utf-8")
    _git(origin, "add", "R1_ORIGIN.txt")
    _git(origin, "commit", "-q", "-m", "release advanced on origin only (diverged)")
    origin_tip = _git(origin, "rev-parse", "release").stdout.strip()
    assert origin_tip != local_tip   # 전제 — 양쪽이 서로 다른 커밋으로 각자 전진했다.

    real_runner = worktree_git._real_git_runner(slot_dir)
    spy, calls = _spy_runner(real_runner)

    capsys.readouterr()   # create_slot·픽스처 준비의 콘솔 출력 소거(신호 격리).
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), [lease.slot], git_runner=spy)
    assert r.outcome == worktree_records.REBASE_REBASED, r.reason
    assert r.base == "release"
    assert ["rebase", "release"] in calls, f"diverged 인데도 로컬 release 를 안 씀: {calls!r}"
    assert ["rebase", "origin/release"] not in calls, "diverged 인데 origin/release 로 대체됐다"
    assert _git(slot_dir, "rev-parse", "HEAD").stdout.strip() == local_tip

    revlist_calls = [c for c in calls if c[:3] == ["rev-list", "--left-right", "--count"]]
    assert len(revlist_calls) == 1, \
        f"rev-list --left-right --count 호출이 1회가 아니다: {revlist_calls!r}"

    err = capsys.readouterr().err
    assert "origin 전용 1커밋" in err and "로컬 전용 2커밋" in err, \
        f"stderr 에 diverged 좌·우 두 수(origin 1·로컬 2)가 값으로 없다: {err!r}"


@_git_required
def test_real_git_rebase_no_onto_prefers_origin_when_advanced(proj, tmp_path, monkeypatch):
    """실 git — `--onto` 생략·origin 이 로컬보다 앞선(정상) 상황 → 종전대로 `origin/<base>` 채택(역방향)."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "me")

    origin, bare = _mk_release_family(tmp_path, wp)
    worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="release", init_submodules=False)
    _seat_on_work_branch(wp, "work/A_1", "release")
    # 생성은 풀 확장이고 점유는 대여다 — rebase 는 내 명의 leased 슬롯에서만 돈다(T-0915).
    lease = worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", owner_task="me")
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)

    # origin 을 로컬(bare refs/heads/release)보다 앞서게 — origin 은 non-bare 워킹 repo 라 직접 커밋.
    _git(origin, "checkout", "-q", "release")
    (origin / "R1_ORIGIN.txt").write_text("origin-only\n", encoding="utf-8")
    _git(origin, "add", "R1_ORIGIN.txt")
    _git(origin, "commit", "-q", "-m", "release advanced on origin only")
    origin_tip = _git(origin, "rev-parse", "release").stdout.strip()
    local_frozen = _git(bare, "rev-parse", "refs/heads/release").stdout.strip()
    assert local_frozen != origin_tip, "전제 위반 — 로컬 release 가 이미 origin tip"

    real_runner = worktree_git._real_git_runner(slot_dir)
    spy, calls = _spy_runner(real_runner)
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), [lease.slot], git_runner=spy)   # rebase 자체의 `fetch origin` 이 origin/release 를 갱신.
    assert r.outcome == worktree_records.REBASE_REBASED, r.reason
    assert ["rebase", "origin/release"] in calls, f"origin 이 앞섰는데도 origin/release 를 안 씀: {calls!r}"
    assert _git(slot_dir, "rev-parse", "HEAD").stdout.strip() == origin_tip
    # 성공한 rebase 는 분기 커밋을 옮겨 간 부모 끝 커밋으로 다시 기록한다.
    assert branch_store.read_branch_parent("A_1", git_runner=real_runner) == {"name": "release", "fork": origin_tip}


# ── refresh 무인자 — rebase 와 같은 신선도 helper ────────────────────────────
# `refresh`(onto 생략)는 신선도 검사 없이 항상 origin 을 선호해, 기록된 base(로컬 전용 tip)보다
# **뒤로** readonly 슬롯을 되감을 수 있었다(경계 실측 재현: 현존 readonly 슬롯이 기록 base 보다
# 뒤로 감기는 것이 재현됨). `rebase` 무인자와 같은 `_origin_or_local_base_ref` helper 를 쓰게 되어
# 닫힌다 — 값(HEAD sha·기록 base.commit)으로 "뒤로 감기지 않음"을 확인한다.


@_git_required
def test_real_git_refresh_no_onto_does_not_rewind_readonly_slot_past_recorded_base(proj, tmp_path):
    """실 git — readonly 슬롯의 기록 base 가 origin 보다 앞선(로컬 전용) 채로 무인자 refresh 해도
    origin 의 stale tip 으로 뒤로 감기지 않는다."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)

    origin, bare = _mk_release_family(tmp_path, wp)
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base="release", readonly=True, init_submodules=False)
    origin_r0 = _git(bare, "rev-parse", "refs/remotes/origin/release").stdout.strip()
    recorded0 = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == lease.slot).git["base"]
    assert recorded0 == {"branch": "release", "commit": origin_r0}   # 생성 직후 = origin R0(전제)

    local_tip = _push_local_only_commit(tmp_path, bare, "release", label="r1")  # origin 은 안 건드림.

    # 명시 onto(불변 경로) 로 로컬 tip 으로 먼저 이동 — "기록 base 가 이미 로컬 전용 tip" 상황을 만든다.
    ref1, head1 = branch_checkout.refresh(pm_paths.home_at(wp.REPO), lease.slot, onto="release")
    assert (ref1, head1) == ("release", local_tip)
    recorded1 = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == lease.slot).git["base"]
    assert recorded1 == {"branch": "release", "commit": local_tip}

    # 무인자 refresh — origin/release 는 여전히 R0(stale). 구 버그: 무조건 origin 선호라 R0 로
    # **뒤로** 되감고 기록도 R0 로 퇴행했다. 수정 후: 로컬이 앞서 있으니 대체를 건너뛴다.
    ref2, head2 = branch_checkout.refresh(pm_paths.home_at(wp.REPO), lease.slot)
    assert head2 == local_tip, \
        f"기록 base(로컬 tip) 보다 뒤로 감겼다 — head={head2!r} vs local_tip={local_tip!r}"
    recorded2 = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == lease.slot).git["base"]
    assert recorded2 == {"branch": "release", "commit": local_tip}, \
        f"기록 base 가 로컬 tip 보다 뒤로 퇴행했다: {recorded2!r}"


# ── rebase — 일괄 독립성(한 충돌이 나머지를 안 막음) ─────────────────────────


def test_rebase_batch_independent_one_conflict_does_not_block_rest(wp, monkeypatch):
    """일괄 — 첫 슬롯 충돌이 나머지 rebase 를 막지 않는다(슬롯 독립·§F10)."""
    def _mk(slot):
        return worktree_records.Lease(slot=slot, repo="A", session="job", started="t", state="leased",
                        git={"branch": "feat", "head": _OLD_SHA, "submodules": [],
                             "recorded_at": "t"})
    _seed(wp, _mk("work/A_1"), _mk("work/A_2"))
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    # 첫 rebase 호출=충돌(rc1)·두번째=성공(rc0) — 슬롯-무관 순서 모델.
    git = _RebaseGit(rebase_seq=[1, 0], tips={"origin/main": _REBASED_BASE_TIP},
                     head_sha=_REBASED_HEAD)
    results = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1", "work/A_2"], git_runner=git)
    outcomes = {r.slot: r.outcome for r in results}
    assert outcomes["work/A_1"] == worktree_records.REBASE_CONFLICT
    assert outcomes["work/A_2"] == worktree_records.REBASE_REBASED   # 앞 충돌이 안 막음
    # A_2 만 대여 기록의 git 상태 갱신(A_1 은 충돌이라 미갱신).
    heads = {l.slot: l.git["head"] for l in pool_store.list_leases(pm_paths.home_at(wp.REPO))}
    assert heads["work/A_1"] == _OLD_SHA and heads["work/A_2"] == _REBASED_HEAD


# ── _rebase_in_progress (git-path + fs 실재) ─────────────────────────────────


def test_rebase_in_progress_detects_rebase_merge_dir(wp):
    """.git/rebase-merge 실재 → 진행 중(True)·부재 → False."""
    p = pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1")
    (p / ".git").mkdir(parents=True, exist_ok=True)
    git = _RebaseGit()
    assert branch_checkout._rebase_in_progress(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) is False
    (p / ".git" / "rebase-merge").mkdir()
    assert branch_checkout._rebase_in_progress(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=git) is True


# ── CLI(main) — status 일괄 / rebase ─────────────────────────────────────────


def test_cli_status_task_batch_lists_all(wp, proj, monkeypatch, capsys):
    """CLI `status --task <이름>` — 보유 슬롯 전부 렌더."""
    _seed(wp,
          _lease(wp, slot="work/A_1", repo="A", session="job", state="leased"),
          _lease(wp, slot="work/A_2", repo="A", session="job", state="leased"))
    monkeypatch.setattr(worktree_git, "_real_git_runner", lambda cwd: _RebaseGit())
    rc = wp.main(["status", "--task", "job"])
    assert rc == 0
    out = capsys.readouterr().out
    assert "work/A_1" in out and "work/A_2" in out


def test_cli_status_slot_and_task_conflict_rc1(wp, capsys):
    """CLI status — `<slot>` + `--task` 동시는 rc 1(배타)."""
    rc = wp.main(["status", "work/A_1", "--task", "job"])
    assert rc == 1
    assert "하나만" in capsys.readouterr().err


def test_cli_rebase_single_success_rc0(wp, proj, monkeypatch, capsys):
    """CLI `rebase <slot>` 성공 → rc 0 + '성공' + 기록 갱신(실경로 wiring)."""
    _seed_rebase_lease(wp)
    _mk_slot_dir(wp, "work/A_1")
    git = _RebaseGit(rebase_rc=0, tips={"origin/main": _REBASED_BASE_TIP}, head_sha=_REBASED_HEAD)
    monkeypatch.setattr(worktree_git, "_real_git_runner", lambda cwd: git)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    rc = wp.main(["rebase", "work/A_1"])
    assert rc == 0
    assert "성공" in capsys.readouterr().out
    recorded = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1").git
    assert recorded["head"] == _REBASED_HEAD and recorded["recorded_at"] != "t"


def test_cli_rebase_single_conflict_rc1_loud(wp, proj, monkeypatch, capsys):
    """CLI rebase 단일 충돌 → rc 1 + stderr loud(그 상태 그대로·미갱신)."""
    _seed_rebase_lease(wp)
    _mk_slot_dir(wp, "work/A_1")
    git = _RebaseGit(rebase_rc=1, tips={"origin/main": _REBASED_BASE_TIP})
    monkeypatch.setattr(worktree_git, "_real_git_runner", lambda cwd: git)
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    rc = wp.main(["rebase", "work/A_1"])
    assert rc == 1
    assert "충돌" in capsys.readouterr().err


def test_cli_rebase_no_target_rc1(wp, capsys):
    """CLI rebase — 대상 미지정(슬롯도 --task 도 없음)이면 rc 1 안내."""
    rc = wp.main(["rebase"])
    assert rc == 1
    assert "대상을 지정" in capsys.readouterr().err


def test_cli_rebase_batch_summary_rc0(wp, proj, monkeypatch, capsys):
    """CLI `rebase --task <이름>` — 일괄 성공 요약 + rc 0."""
    def _mk(slot):
        return worktree_records.Lease(slot=slot, repo="A", session="job", started="t", state="leased",
                        git={"branch": "feat", "head": _OLD_SHA, "submodules": [],
                             "recorded_at": "t"})
    _seed(wp, _mk("work/A_1"), _mk("work/A_2"))
    _mk_slot_dir(wp, "work/A_1")
    _mk_slot_dir(wp, "work/A_2")
    monkeypatch.setattr(worktree_git, "_real_git_runner",
                        lambda cwd: _RebaseGit(rebase_rc=0, tips={"origin/main": _REBASED_BASE_TIP},
                                               head_sha=_REBASED_HEAD))
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "job")
    rc = wp.main(["rebase", "--task", "job"])
    assert rc == 0
    assert "요약" in capsys.readouterr().out


def test_cli_rebase_task_corrupt_records_fails_instead_of_zero_targets(wp, capsys):
    """mutation 대상 집합 해소는 손상 기록을 0슬롯 성공으로 축약하지 않고 원본 보존·rc1 한다."""
    payload = '{"leases":"broken","tasks":[]}\n'
    wp.LEASES_FILE.write_text(payload, encoding="utf-8")

    rc = wp.main(["rebase", "--task", "job"])

    assert rc == 1
    assert "보유 슬롯 대여 기록 조회 실패" in capsys.readouterr().err
    assert wp.LEASES_FILE.read_text(encoding="utf-8") == payload


# ════════════════════════════════════════════════════════════════════════
# T-0416 — rebase 소유 기준이 task 명의를 인정 (ADR-0068 1급 task · release F3 와 같은 방식)
# ════════════════════════════════════════════════════════════════════════
# 결함: 대여 기록의 보유자가 바로 그 task 인데도 소유검사가 `_default_session()`(슬롯 세션 기준)
# 으로만 판정해 task 모드에서 rebase 가 **전면 스킵**됐다(PM 4차 실측). 기준 확장이지 검사 제거가
# 아니다 — 타 명의(다른 task·다른 슬롯 세션·미점유)는 여전히 not-owner 스킵 + loud.

_TASK_OWNER = "mainjob"          # 대여 기록 보유자 = task 명의(lease.session == task 이름·⑥).
_FOREIGN_SESSION = "host-99999"  # task 모드의 `_default_session()` 대체(호스트-pid) 대역.


def _task_mode(wp, monkeypatch):
    """task 모드 재현 — `_default_session()` 이 task 명의와 무관한 값(host-pid 대체)을 돌려준다.

    실제로도 task 명의 lease 가 2개 이상이면 `_default_session` 은 모호(leased ≥2)라 host-pid 로
    간다 — 그래서 세션 기준만 보던 옛 소유검사는 자기 task 슬롯조차 '내 것' 으로 못 봤다."""
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: _FOREIGN_SESSION)


def test_rebase_task_owner_single_slot_succeeds(wp, monkeypatch):
    """(a) task 명의 슬롯 단일 rebase — `owner_task` 기준으로 소유 통과 → 성공 + 기록 원자 갱신."""
    _seed_rebase_lease(wp, session=_TASK_OWNER)
    _task_mode(wp, monkeypatch)
    git = _RebaseGit(rebase_rc=0, tips={"origin/main": _REBASED_BASE_TIP},
                     head_sha=_REBASED_HEAD)
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], owner_task=_TASK_OWNER, git_runner=git)
    assert r.outcome == worktree_records.REBASE_REBASED and r.base == "main"
    assert git.config["branch.feat.pm-fork"] == _REBASED_BASE_TIP


def test_rebase_task_owner_batch_succeeds(wp, monkeypatch):
    """(b) `--task` 일괄 — 그 task 보유 전 슬롯이 소유검사를 통과한다(전면 스킵 회귀 핀)."""
    def _mk(slot):
        return worktree_records.Lease(slot=slot, repo="A", session=_TASK_OWNER, started="t", state="leased",
                        git={"branch": "feat", "head": _OLD_SHA, "submodules": [],
                             "recorded_at": "t"})
    _seed(wp, _mk("work/A_1"), _mk("work/A_2"))
    _task_mode(wp, monkeypatch)
    git = _RebaseGit(rebase_rc=0, tips={"origin/main": _REBASED_BASE_TIP},
                     head_sha=_REBASED_HEAD)
    results = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1", "work/A_2"], owner_task=_TASK_OWNER, git_runner=git)
    assert [r.outcome for r in results] == [worktree_records.REBASE_REBASED, worktree_records.REBASE_REBASED]


def test_rebase_other_task_slot_still_skipped_loud(wp, monkeypatch):
    """(c) 타 task 명의 슬롯은 여전히 not-owner 스킵 + rebase 미시도(검사 제거가 아니다)."""
    _seed_rebase_lease(wp, session="other-task")
    _task_mode(wp, monkeypatch)
    git = _RebaseGit()
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], owner_task=_TASK_OWNER, git_runner=git)
    assert r.outcome == worktree_records.REBASE_SKIPPED and r.reason == "not-owner:other-task"
    assert not git.did("rebase")


def test_rebase_slot_session_owner_unchanged_without_task(wp, monkeypatch):
    """(d) `owner_task` 미지정 = 종전 세션 기준 그대로 — 슬롯-세션 명의 거동 불변."""
    _seed_rebase_lease(wp, session="A_1")
    monkeypatch.setattr(lease_store, "_default_session", lambda _home: "A_1")
    git = _RebaseGit(rebase_rc=0, tips={"origin/main": _REBASED_BASE_TIP},
                     head_sha=_REBASED_HEAD)
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], git_runner=git)
    assert r.outcome == worktree_records.REBASE_REBASED


def test_rebase_task_owner_does_not_fall_back_to_session(wp, monkeypatch):
    """`owner_task` 주어지면 세션 기준은 아예 조회하지 않는다 — 명의는 하나(release F3 와 같은 방식)."""
    def _boom(_home):
        raise AssertionError("owner_task 가 주어지면 _default_session 을 보지 않는다")

    _seed_rebase_lease(wp, session=_TASK_OWNER)
    monkeypatch.setattr(lease_store, "_default_session", _boom)
    git = _RebaseGit(rebase_rc=0, tips={"origin/main": _REBASED_BASE_TIP},
                     head_sha=_REBASED_HEAD)
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], owner_task=_TASK_OWNER, git_runner=git)
    assert r.outcome == worktree_records.REBASE_REBASED


# ── (e) 선-검사는 소유 통과 후에도 그대로 (readonly·dirty·rebase 진행중) ──────


def test_rebase_task_owner_readonly_still_skipped(wp, monkeypatch):
    """(e-1) readonly 공유 슬롯은 소유 기준과 무관하게 mutation 불가(⑬·refresh 로만)."""
    _seed_rebase_lease(wp, session="", role="readonly")
    _task_mode(wp, monkeypatch)
    git = _RebaseGit()
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], owner_task=_TASK_OWNER, git_runner=git)
    assert r.outcome == worktree_records.REBASE_SKIPPED and r.reason == "readonly"


def test_rebase_task_owner_dirty_still_skipped(wp, monkeypatch):
    """(e-2) 소유는 통과해도 dirty 면 스킵(rebase 는 clean 전제·미커밋 유실 방지)."""
    _seed_rebase_lease(wp, session=_TASK_OWNER)
    _task_mode(wp, monkeypatch)
    git = _RebaseGit(dirty=True)
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], owner_task=_TASK_OWNER, git_runner=git)
    assert r.outcome == worktree_records.REBASE_SKIPPED and r.reason == "dirty"
    assert not git.did("rebase")


def test_rebase_task_owner_in_progress_still_skipped(wp, monkeypatch):
    """(e-3) 소유는 통과해도 rebase 진행 중이면 스킵(사용자 continue/abort 먼저)."""
    _seed_rebase_lease(wp, session=_TASK_OWNER)
    _task_mode(wp, monkeypatch)
    monkeypatch.setattr(branch_checkout, "_rebase_in_progress", lambda _home, slot, **k: True)
    git = _RebaseGit()
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), ["work/A_1"], owner_task=_TASK_OWNER, git_runner=git)
    assert r.outcome == worktree_records.REBASE_SKIPPED and r.reason == "in-progress"
    assert not git.did("rebase")


# ── CLI — `<slot>` + `--task` 는 배타가 아니다(task 명의 단일 지정) ───────────


def test_cli_rebase_slot_with_task_owner_rc0(wp, proj, monkeypatch, capsys):
    """CLI `rebase <slot> --task <이름>` — task 명의 **단일** 지정 성공(rc 0·기록 갱신).

    종전엔 위치인자와 `--task` 가 배타라 task 명의 슬롯을 단일 지정으로 rebase 할 방법이 아예
    없었다(T-0416 실측 결함)."""
    _seed_rebase_lease(wp, session=_TASK_OWNER)
    _mk_slot_dir(wp, "work/A_1")
    git = _RebaseGit(rebase_rc=0, tips={"origin/main": _REBASED_BASE_TIP}, head_sha=_REBASED_HEAD)
    monkeypatch.setattr(worktree_git, "_real_git_runner", lambda cwd: git)
    _task_mode(wp, monkeypatch)
    rc = wp.main(["rebase", "work/A_1", "--task", _TASK_OWNER])
    assert rc == 0
    assert "성공" in capsys.readouterr().out
    recorded = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == "work/A_1").git
    assert recorded["head"] == _REBASED_HEAD and recorded["recorded_at"] != "t"


def test_cli_rebase_slot_with_task_only_targets_that_slot(wp, proj, monkeypatch, capsys):
    """CLI `<slot> --task` = 단일(그 슬롯만) — task 보유 다른 슬롯은 손대지 않는다(선택 기준)."""
    def _mk(slot):
        return worktree_records.Lease(slot=slot, repo="A", session=_TASK_OWNER, started="t", state="leased",
                        git={"branch": "feat", "head": _OLD_SHA, "submodules": [],
                             "recorded_at": "t"})
    _seed(wp, _mk("work/A_1"), _mk("work/A_2"))
    _mk_slot_dir(wp, "work/A_1")
    _mk_slot_dir(wp, "work/A_2")
    monkeypatch.setattr(worktree_git, "_real_git_runner",
                        lambda cwd: _RebaseGit(rebase_rc=0, tips={"origin/main": _REBASED_BASE_TIP},
                                               head_sha=_REBASED_HEAD))
    _task_mode(wp, monkeypatch)
    rc = wp.main(["rebase", "work/A_1", "--task", _TASK_OWNER])
    assert rc == 0
    heads = {l.slot: l.git["head"] for l in pool_store.list_leases(pm_paths.home_at(wp.REPO))}
    assert heads["work/A_1"] == _REBASED_HEAD and heads["work/A_2"] == _OLD_SHA


def test_cli_rebase_task_batch_in_task_mode_rc0(wp, proj, monkeypatch, capsys):
    """CLI `rebase --task <이름>` 일괄 — task 모드(세션≠명의)에서도 전 슬롯 성공(전면 스킵 회귀 핀)."""
    def _mk(slot):
        return worktree_records.Lease(slot=slot, repo="A", session=_TASK_OWNER, started="t", state="leased",
                        git={"branch": "feat", "head": _OLD_SHA, "submodules": [],
                             "recorded_at": "t"})
    _seed(wp, _mk("work/A_1"), _mk("work/A_2"))
    _mk_slot_dir(wp, "work/A_1")
    _mk_slot_dir(wp, "work/A_2")
    monkeypatch.setattr(worktree_git, "_real_git_runner",
                        lambda cwd: _RebaseGit(rebase_rc=0, tips={"origin/main": _REBASED_BASE_TIP},
                                               head_sha=_REBASED_HEAD))
    _task_mode(wp, monkeypatch)
    rc = wp.main(["rebase", "--task", _TASK_OWNER])
    assert rc == 0
    assert "스킵 0" in capsys.readouterr().out
    heads = {l.slot: l.git["head"] for l in pool_store.list_leases(pm_paths.home_at(wp.REPO))}
    assert heads == {"work/A_1": _REBASED_HEAD, "work/A_2": _REBASED_HEAD}


def test_cli_rebase_slot_with_other_task_rc1_loud(wp, proj, monkeypatch, capsys):
    """CLI `<slot> --task <내 task>` 인데 그 슬롯이 타 task 명의 → rc 1 + not-owner loud."""
    _seed_rebase_lease(wp, session="other-task")
    _mk_slot_dir(wp, "work/A_1")
    git = _RebaseGit()
    monkeypatch.setattr(worktree_git, "_real_git_runner", lambda cwd: git)
    _task_mode(wp, monkeypatch)
    rc = wp.main(["rebase", "work/A_1", "--task", _TASK_OWNER])
    assert rc == 1
    assert "내 슬롯 아님" in capsys.readouterr().err
    assert not git.did("rebase")


def test_cli_rebase_task_slot_without_task_flag_skips_with_fix(wp, proj, monkeypatch, capsys):
    """실측 재현 — `rebase <slot>`(명의 미지정)은 여전히 스킵이되, 해소 커맨드를 실값으로 안내한다.

    보유자가 tasks 기록에 등록된 task 면 소유 기준이 task 라는 뜻이므로 `--task <이름>` 을 안내한다
    (감지=기계·해소=사용자 명시)."""
    _seed_rebase_lease(wp, session=_TASK_OWNER)
    _seed_tasks(wp, _TASK_OWNER)
    _mk_slot_dir(wp, "work/A_1")
    git = _RebaseGit()
    monkeypatch.setattr(worktree_git, "_real_git_runner", lambda cwd: git)
    _task_mode(wp, monkeypatch)
    rc = wp.main(["rebase", "work/A_1"])
    assert rc == 1
    err = capsys.readouterr().err
    assert "내 슬롯 아님" in err and f"--task {_TASK_OWNER}" in err
    assert not git.did("rebase")


def test_rebase_skip_reason_no_task_hint_for_slot_session_holder(wp):
    """보유자가 tasks 기록에 없으면(슬롯 세션 명의) `--task` 안내를 붙이지 않는다(오안내 방지)."""
    msg = branch_checkout._rebase_skip_reason(pm_paths.home_at(wp.REPO), "not-owner:A_2")
    assert "내 슬롯 아님" in msg and "--task" not in msg


# ════════════════════════════════════════════════════════════════════════
# 브랜치 부모 기록 — git config `branch.<b>.pm-parent`·`pm-fork` (기록·조회·생성·rebase·status)
# ════════════════════════════════════════════════════════════════════════
# 기록은 슬롯들이 공유하는 bare 의 git config 에 있다. 이름 변경(`branch -m`)·삭제(`branch -d`)가
# 기록을 따라가는지, 원격·로컬 비교 ref 선택이 맞는지는 git 동작이라 실 git 으로 확인한다.


def _family_slot(proj, tmp_path, *, base="main", seat=True, **create_kwargs):
    """실 git family(origin main+release·bare remote-tracking) + 슬롯 하나 — (wp, bare, lease, slot_dir, runner).

    `seat` 면 슬롯을 작업 브랜치 `A_1`(부모=base) 에 앉힌다(`_seat_on_work_branch`)."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    _origin, bare = _mk_release_family(tmp_path, wp)
    lease = worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base=base, init_submodules=False, **create_kwargs)
    slot_dir = pm_paths.slot_path(pm_paths.home_at(wp.REPO), lease.slot)
    if seat:
        _seat_on_work_branch(wp, lease.slot, base)
    return wp, bare, lease, slot_dir, worktree_git._real_git_runner(slot_dir)


def _local_branches(cwd: Path) -> "list[str]":
    return _git(cwd, "for-each-ref", "--format=%(refname:short)", "refs/heads").stdout.split()


def _head_sha(cwd: Path, ref: str = "HEAD") -> str:
    return _git(cwd, "rev-parse", ref).stdout.strip()


@_git_required
def test_real_git_branch_parent_record_read_children_round_trip(proj, tmp_path):
    """기록 → 조회 → 자식 목록 왕복 · 기록은 bare 공용 config · `.`·`/` 들어간 이름도 접두·접미만 자른다."""
    wp, bare, lease, slot_dir, runner = _family_slot(proj, tmp_path)
    fork = _head_sha(slot_dir)
    _git(slot_dir, "branch", "task/child.v2")

    branch_store.record_branch_parent("task/child.v2", "A_1", fork, git_runner=runner)

    assert branch_store.read_branch_parent("task/child.v2", git_runner=runner) == {"name": "A_1", "fork": fork}
    assert branch_store.branch_children("A_1", git_runner=runner) == ["task/child.v2"]
    assert branch_store.branch_children("main", git_runner=runner) == ["A_1"]
    assert branch_store.branch_children("release", git_runner=runner) == []
    assert branch_store.read_branch_parent("no-such", git_runner=runner) is None
    assert _git(bare, "config", "--get", "branch.task/child.v2.pm-parent").stdout.strip() == "A_1"


@_git_required
def test_real_git_branch_parent_half_record_raises(proj, tmp_path):
    """부모·분기 커밋 중 하나만 있으면 기록 손상으로 raise(없음으로 접지 않는다)."""
    wp, _bare, _lease, slot_dir, runner = _family_slot(proj, tmp_path)
    _git(slot_dir, "config", "branch.half.pm-parent", "main")
    with pytest.raises(branch_store.BranchParentError, match="손상"):
        branch_store.read_branch_parent("half", git_runner=runner)
    _git(slot_dir, "config", "branch.fork-only.pm-fork", _head_sha(slot_dir))
    with pytest.raises(branch_store.BranchParentError, match="손상"):
        branch_store.read_branch_parent("fork-only", git_runner=runner)


@_git_required
def test_real_git_branch_parent_follows_rename_and_delete(proj, tmp_path):
    """`git branch -m` 은 기록을 새 이름으로 옮기고 `git branch -d` 는 기록을 지운다."""
    wp, _bare, _lease, slot_dir, runner = _family_slot(proj, tmp_path)
    fork = _head_sha(slot_dir)
    _git(slot_dir, "branch", "child")
    branch_store.record_branch_parent("child", "A_1", fork, git_runner=runner)

    _git(slot_dir, "branch", "-m", "child", "renamed")
    assert branch_store.read_branch_parent("child", git_runner=runner) is None
    assert branch_store.read_branch_parent("renamed", git_runner=runner) == {"name": "A_1", "fork": fork}
    assert branch_store.branch_children("A_1", git_runner=runner) == ["renamed"]

    _git(slot_dir, "branch", "-d", "renamed")
    assert branch_store.read_branch_parent("renamed", git_runner=runner) is None
    assert branch_store.branch_children("A_1", git_runner=runner) == []


@_git_required
def test_real_git_parent_ref_four_cases(proj, tmp_path):
    """비교 ref — 둘 다 없음 None · 로컬만 `<p>` · origin 만 `origin/<p>` · 둘 다면 로컬 전용 커밋이 있을 때만 `<p>`."""
    wp, bare, _lease, slot_dir, runner = _family_slot(proj, tmp_path)
    assert branch_store.parent_ref("no-such", git_runner=runner) is None
    _git(slot_dir, "branch", "local-only")
    assert branch_store.parent_ref("local-only", git_runner=runner) == "local-only"
    _git(slot_dir, "update-ref", "refs/remotes/origin/origin-only", "HEAD")
    assert branch_store.parent_ref("origin-only", git_runner=runner) == "origin/origin-only"
    assert branch_store.parent_ref("release", git_runner=runner) == "origin/release"
    _push_local_only_commit(tmp_path, bare, "release", label="ahead")
    assert branch_store.parent_ref("release", git_runner=runner) == "release"


def test_parent_ref_rev_list_failure_raises(wp):
    """원격·로컬이 둘 다 있는데 커밋 수 비교가 실패하면 raise(비교 ref 를 추측하지 않는다)."""
    def runner(argv):
        if argv[:3] == ["show-ref", "--verify", "--quiet"]:
            return (0, "")
        if argv[:3] == ["rev-list", "--left-right", "--count"]:
            return (128, "fatal: bad revision\n")
        return (0, "")
    with pytest.raises(branch_store.BranchParentError):
        branch_store.parent_ref("main", git_runner=runner)


def test_read_branch_parent_config_error_raises(wp):
    """부모 기록 읽기(`git config --get-regexp`)가 없음(rc 1) 아닌 오류면 raise — 기록 없음으로 접지 않는다."""
    def regexp_runner(argv):
        return (128, "fatal: bad config file\n") if argv[:2] == ["config", "--get-regexp"] else (0, "")
    with pytest.raises(branch_store.BranchParentError):
        branch_store.read_branch_parent("feat", git_runner=regexp_runner)
    with pytest.raises(branch_store.BranchParentError):
        branch_store.branch_children("feat", git_runner=regexp_runner)


def test_slot_git_status_failed_shared_read_is_retried_by_the_next_slot(wp):
    """저장소 공용 값 읽기가 한 슬롯에서 실패하면 그 슬롯만 BranchParentError 이고, 실패한 읽기는
    `repo_reads` 에 남지 않아 같은 조회의 다음 슬롯이 다시 읽는다(T-0961 · 빈 값 대체 없음)."""
    _seed(wp,
          _lease(wp, slot="work/A_1", repo="A", session="job", state="leased"),
          _lease(wp, slot="work/A_2", repo="A", session="job", state="leased"))
    repo_reads: dict = {}
    broken = _RebaseGit()
    healthy_call = broken.__call__

    def failing(argv):
        if argv[:2] == ["config", "--get-regexp"]:
            return (128, "fatal: bad config file\n")
        return healthy_call(argv)
    with pytest.raises(branch_store.BranchParentError):
        worktree_status.slot_git_status(pm_paths.home_at(wp.REPO), "work/A_1", git_runner=failing, repo_reads=repo_reads)
    assert "parents" not in repo_reads["A"]

    git = _RebaseGit()
    st = worktree_status.slot_git_status(pm_paths.home_at(wp.REPO), "work/A_2", git_runner=git, repo_reads=repo_reads)
    assert st["parent"]["name"] == "main"
    assert git.did("config", "--get-regexp")
    assert git.did("stash", "list")


def test_read_branch_parent_reads_records_once(wp):
    """read_branch_parent 는 부모 기록 두 키를 `config --get-regexp` 1회로 읽는다 — 두 키면 dict·둘 다
    없으면 None·한 키만이면 기록 손상 raise·같은 키 두 줄이면 마지막 값·점과 대문자 이름 그대로(T-0961)."""
    def counting(out: str, rc: int = 0):
        calls: list[list] = []

        def runner(argv):
            calls.append(list(argv))
            return (rc, out)
        return runner, calls

    expected_call = ["config", "--get-regexp", r"^branch\..*\.pm-(parent|fork)$"]
    both = ("branch.Feat.Dot.v1.pm-parent main\n"
            "branch.Feat.Dot.v1.pm-fork abc123\n"
            "branch.other.pm-parent Feat.Dot.v1\n"
            "branch.other.pm-fork def456\n")
    runner, calls = counting(both)
    assert branch_store.read_branch_parent("Feat.Dot.v1", git_runner=runner) == {"name": "main", "fork": "abc123"}
    assert calls == [expected_call]

    runner, calls = counting("", rc=1)
    assert branch_store.read_branch_parent("feat", git_runner=runner) is None
    assert calls == [expected_call]

    runner, calls = counting("branch.feat.pm-parent main\n")
    with pytest.raises(branch_store.BranchParentError, match="부모 기록 손상"):
        branch_store.read_branch_parent("feat", git_runner=runner)
    assert calls == [expected_call]

    runner, calls = counting("branch.feat.pm-parent old\n"
                             "branch.feat.pm-fork 111\n"
                             "branch.feat.pm-parent new\n"
                             "branch.feat.pm-fork 222\n")
    assert branch_store.read_branch_parent("feat", git_runner=runner) == {"name": "new", "fork": "222"}
    assert calls == [expected_call]

    runner, calls = counting(both)
    assert branch_store.branch_children("Feat.Dot.v1", git_runner=runner) == ["other"]
    assert calls == [expected_call]


@_git_required
def test_real_git_create_slot_records_no_parent(proj, tmp_path):
    """create_slot(base=release) → 슬롯은 `origin/release` 끝 커밋에서 브랜치 없이 시작하고 부모 기록이 없다(T-1065)."""
    wp, bare, lease, slot_dir, _runner = _family_slot(proj, tmp_path, base="release", seat=False)
    assert lease.slot == "work/A_1"
    origin_release = _head_sha(bare, "refs/remotes/origin/release")
    bare_runner = worktree_git._real_git_runner(bare)
    assert branch_store.read_branch_parent("A_1", git_runner=bare_runner) is None
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), lease.slot) is None
    assert _head_sha(slot_dir) == origin_release
    assert "base" not in next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == lease.slot).git


@_git_required
def test_real_git_create_slot_without_base_raises_before_side_effects(proj, tmp_path):
    """base 없는 create_slot → ValueError · 기록·worktree·브랜치·부모 기록 전부 없음."""
    _init_repo(proj)
    wp = _load_wp_bound(proj)
    bare = _mk_real_bare(wp, "A", tmp_path)
    for missing in ("", None):
        with pytest.raises(ValueError, match="base"):
            worktree_pool.create_slot(pm_paths.home_at(wp.REPO), "A", base=missing, init_submodules=False)
    assert pool_store.list_leases(pm_paths.home_at(wp.REPO)) == []
    assert not pm_paths.slot_path(pm_paths.home_at(wp.REPO), "work/A_1").exists()
    assert _local_branches(bare) == ["main"]
    assert branch_store.branch_children("main", git_runner=worktree_git._real_git_runner(bare)) == []


@_git_required
def test_real_git_create_task_branch_creates_from_parent_and_records(proj, tmp_path):
    """task 소유 슬롯에 부모 끝 커밋에서 새 브랜치 · 부모 기록 · 대여 기록의 git 상태 branch 재기록."""
    wp, bare, lease, slot_dir, runner = _family_slot(proj, tmp_path, owner_task="job")
    origin_release = _head_sha(bare, "refs/remotes/origin/release")

    result = branch_checkout.create_task_branch(pm_paths.home_at(wp.REPO), lease.slot, "task/feat", parent="release", owner_task="job",
                                   protected=["main"])

    assert result.branch == "task/feat" and result.requested == "task/feat"
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), lease.slot) == "task/feat"
    assert _head_sha(slot_dir) == origin_release
    assert branch_store.read_branch_parent("task/feat", git_runner=runner) == {"name": "release", "fork": origin_release}
    recorded = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == lease.slot).git
    assert recorded["branch"] == "task/feat" and recorded["head"] == origin_release
    assert result.head == origin_release


@_git_required
def test_real_git_create_task_branch_refusals_have_no_side_effects(proj, tmp_path):
    """거부(invalid-ref·protected·exists·ambiguous-ref·df-conflict·parent-missing·not-owner·dirty) —
    브랜치·HEAD·부모 기록·대여 기록 불변."""
    wp, _bare, lease, slot_dir, runner = _family_slot(proj, tmp_path, owner_task="job")
    before_branches = _local_branches(slot_dir)
    before_head = _head_sha(slot_dir)
    before_records = wp.LEASES_FILE.read_bytes()

    def refused(branch, *, parent="main", owner_task="job"):
        with pytest.raises(worktree_records.TaskBranchRefused) as ei:
            branch_checkout.create_task_branch(pm_paths.home_at(wp.REPO), lease.slot, branch, parent=parent, owner_task=owner_task,
                                  protected=["main"])
        assert _local_branches(slot_dir) == before_branches
        assert _head_sha(slot_dir) == before_head
        assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), lease.slot) == "A_1"
        assert branch_store.branch_children("main", git_runner=runner) == ["A_1"]
        assert wp.LEASES_FILE.read_bytes() == before_records
        return ei.value.reason

    assert refused("bad..name") == "invalid-ref"
    assert refused("main") == "protected"
    assert refused("release") == "exists"
    assert refused("origin/release") == "ambiguous-ref"      # remote-tracking ref 이름
    assert refused("release/x") == "df-conflict"             # 접두 부모 `release` 가 브랜치
    assert refused("task/new", parent="no-such") == "parent-missing"
    assert refused("task/new", owner_task="other") == "not-owner"
    (slot_dir / "wip.txt").write_text("wip\n", encoding="utf-8")
    assert refused("task/new") == "dirty"


@_git_required
def test_real_git_switch_missing_branch_not_found_no_side_effects(proj, tmp_path):
    """없는 브랜치(origin 에만 있어도) switch → not-found · 로컬 브랜치 생성 0 · HEAD·기록 불변."""
    wp, _bare, lease, slot_dir, _runner = _family_slot(proj, tmp_path)
    _git(slot_dir, "update-ref", "refs/remotes/origin/remote-only", "HEAD")
    before_branches = _local_branches(slot_dir)
    before_records = wp.LEASES_FILE.read_bytes()
    for name in ("remote-only", "no-such"):
        with pytest.raises(worktree_records.SwitchRefused) as ei:
            branch_checkout.switch(pm_paths.home_at(wp.REPO), lease.slot, name, protected=["main"])
        assert ei.value.reason == "not-found"
        assert "pm-config task branch" in str(ei.value)
    assert _local_branches(slot_dir) == before_branches
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), lease.slot) == "A_1"
    assert wp.LEASES_FILE.read_bytes() == before_records


@_git_required
def test_real_git_alloc_missing_branch_does_not_create_it(proj, tmp_path):
    """idle 슬롯 alloc(branch=없는 브랜치) → CheckoutFailed · 브랜치를 만들지 않는다."""
    wp, _bare, lease, slot_dir, _runner = _family_slot(proj, tmp_path)
    worktree_pool.release(pm_paths.home_at(wp.REPO), lease.slot)
    before_branches = _local_branches(slot_dir)
    with pytest.raises(worktree_records.CheckoutFailed):
        worktree_pool.alloc(pm_paths.home_at(wp.REPO), "A", branch="no-such", owner_task="other")
    assert _local_branches(slot_dir) == before_branches
    assert worktree_git.current_branch(pm_paths.home_at(wp.REPO), lease.slot) == "A_1"


@_git_required
def test_real_git_rebase_onto_replaces_parent_record(proj, tmp_path):
    """`rebase --onto main` 성공 → 부모 이름이 main 으로 바뀌고 분기 커밋=main 끝 커밋."""
    wp, bare, lease, _slot_dir, runner = _family_slot(proj, tmp_path, base="release",
                                                       owner_task="job")
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), [lease.slot], onto="main", owner_task="job")
    assert r.outcome == worktree_records.REBASE_REBASED, r.reason
    assert r.base == "main"
    assert branch_store.read_branch_parent("A_1", git_runner=runner) == {"name": "main", "fork": _head_sha(bare, "main")}


@_git_required
def test_real_git_rebase_without_parent_record_skips(proj, tmp_path):
    """부모 기록을 지운 슬롯 → `no-parent` 스킵 · HEAD 불변(부모를 추측하지 않는다)."""
    wp, _bare, lease, slot_dir, runner = _family_slot(proj, tmp_path, base="release",
                                                       owner_task="job")
    _git(slot_dir, "config", "--unset", "branch.A_1.pm-parent")
    _git(slot_dir, "config", "--unset", "branch.A_1.pm-fork")
    before_head = _head_sha(slot_dir)
    [r] = branch_checkout.rebase(pm_paths.home_at(wp.REPO), [lease.slot], owner_task="job")
    assert r.outcome == worktree_records.REBASE_SKIPPED and r.reason == "no-parent"
    assert _head_sha(slot_dir) == before_head
    assert branch_store.read_branch_parent("A_1", git_runner=runner) is None


@_git_required
def test_real_git_slot_git_status_parent_children_stashes(proj, tmp_path):
    """status 행 — 부모(이름·분기 커밋·비교 ref·앞/뒤 수)·자식 브랜치·이 브랜치 stash 수(실 stash)."""
    wp, bare, lease, slot_dir, runner = _family_slot(proj, tmp_path, base="release")
    fork = _head_sha(bare, "refs/remotes/origin/release")
    (slot_dir / "ahead.txt").write_text("ahead\n", encoding="utf-8")
    _git(slot_dir, "add", "ahead.txt")
    _git(slot_dir, "commit", "-q", "-m", "slot ahead")
    _git(slot_dir, "branch", "child")
    branch_store.record_branch_parent("child", "A_1", _head_sha(slot_dir), git_runner=runner)
    (slot_dir / "R0.txt").write_text("changed\n", encoding="utf-8")
    _git(slot_dir, "stash", "push", "-q", "-m", "wip")

    st = worktree_status.slot_git_status(pm_paths.home_at(wp.REPO), lease.slot)

    assert set(st) == {"slot", "branch", "head", "parent", "children", "stashes", "dirty", "folders"}
    assert st["folders"] is None
    assert st["branch"] == "A_1"
    assert st["parent"] == {"name": "release", "fork": fork, "ref": "origin/release",
                            "ahead": 1, "behind": 0}
    assert st["children"] == ["child"]
    assert st["stashes"] == 1
    assert st["dirty"] is False


@_git_required
def test_real_git_readonly_slot_status_parent_from_lease_base(proj, tmp_path):
    """readonly 슬롯(브랜치 없음) status 부모는 기록 `lease.git.base`(따라가는 브랜치·detach 커밋)."""
    wp, _bare, lease, _slot_dir, _runner = _family_slot(proj, tmp_path, base="release",
                                                         readonly=True, seat=False)
    base = next(l for l in pool_store.list_leases(pm_paths.home_at(wp.REPO)) if l.slot == lease.slot).git["base"]
    st = worktree_status.slot_git_status(pm_paths.home_at(wp.REPO), lease.slot)
    assert st["branch"] is None
    assert st["parent"] == {"name": "release", "fork": base["commit"], "ref": "origin/release",
                            "ahead": 0, "behind": 0}
    assert st["children"] == [] and st["stashes"] == 0


@_git_required
def test_real_git_parent_record_survives_release(proj, tmp_path):
    """반납(release)은 부모 기록을 건드리지 않는다 — 기록은 브랜치 수명을 따른다."""
    wp, bare, lease, _slot_dir, _runner = _family_slot(proj, tmp_path)
    bare_runner = worktree_git._real_git_runner(bare)
    before = branch_store.read_branch_parent("A_1", git_runner=bare_runner)
    assert before is not None and before["name"] == "main"
    assert worktree_pool.release(pm_paths.home_at(wp.REPO), lease.slot).state == "idle"
    assert branch_store.read_branch_parent("A_1", git_runner=bare_runner) == before
