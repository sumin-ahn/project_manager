"""pm-config repo add — bare clone fetch refspec 보정 단위/연결 테스트 (T-0152).

`git clone --bare` 는 일반 clone 과 달리 `remote.origin.fetch` 를 설정하지 않아 bare 에
origin/* remote-tracking ref(origin/main 등)가 안 생긴다 → 그 bare 를 공유하는 worktree
슬롯이 핸드오프 라이브 검사(T-0151)의 baseline(origin/main)을 해소 못 한다. `cmd_repo_add`
가 bare clone 성공 직후(+기존 bare 재사용 경로) refspec 설정 + `fetch origin` 으로 근절하는지
검증한다 — clone_runner **mock 주입**으로 hermetic(실 clone/네트워크 0·test_pm_config_facade
의 DI 교체 지점 동류). 커버:

  - refspec config 호출 단언 — `config remote.origin.fetch '+refs/heads/*:refs/remotes/origin/*'`.
  - fetch 호출 단언 — `fetch origin` (refspec 성공 시).
  - clone 실패 시 refspec/fetch skip — clone rc≠0 면 보정 git 호출 0(early return).
  - 멱등 — 재실행(기존 bare)에서도 refspec 보정 1회 수행(refspec-없는 과거 bare 복구).
  - 기존 bare 재사용 경로 — clone skip 이어도 refspec 보정은 수행.
  - fail-soft — refspec set 실패·fetch 실패는 경고 surface 하되 repo add rc 0(등록 진행).
"""
from __future__ import annotations
from pm_engine.domain import delegate_rounds
from pm_engine.cli import config_repo
from pm_engine.infra import lease_store, pm_paths
from pm_engine.infra import git, areas_store

import argparse
import importlib.util
import shutil
import subprocess
from pathlib import Path

import pytest
from pm_engine.infra import areas_store

from _pool_overrides import bind_board

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"

REFSPEC = "+refs/heads/*:refs/remotes/origin/*"


def _load_pm_config():
    spec = importlib.util.spec_from_file_location("pm_config", TOOLS / "pm_config.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


@pytest.fixture(scope="module")
def pc():
    return _load_pm_config()


@pytest.fixture(autouse=True)
def _repo_home(tmp_path, monkeypatch, pc):
    monkeypatch.setattr(pc, "REPO", tmp_path)


# ── 주입형 fake (DI 교체 지점 — hermetic·test_pm_config_facade 와 같은 방식의 최소 대역) ───────


def _set_registered(monkeypatch, *repos):
    """이미 등록된 **repo명** 대역 — pm_config 가 읽는 `areas_store.registered_repos` 자리.

    멱등 재등록 판별 방식(ADR-0042 후 repo 칼럼 기준).
    """
    monkeypatch.setattr(areas_store, "registered_repos", lambda _home: set(repos))


class FakeBoard:
    """board 대역 — areas_append 기록 (refspec 테스트에 필요한 면만)."""

    def __init__(self):
        self.append_calls: list = []

    def areas_append(self, prefix, area, owner, *, repo=None, git=None,
                     base=None, protected=None, area_owner=None):
        self.append_calls.append({"prefix": prefix, "repo": repo, "git": git,
                                  "base": base, "owner": owner,
                                  "area_owner": area_owner})

    def _repo_protected(self, repo):
        return ["main", "master", "develop"]

    def _areas_git_url(self, repo):
        # board._areas_git_url 대역 (T-0291) — 이 파일 테스트는 all `--git` 제공이라 areas URL
        # 해소가 불필요하다(None → `_resolve_clone_git_url` 이 CLI `--git` 값 사용). 존재만 보장.
        return None


class GitFake:
    """git runner 대역 — argv 를 기록하고 argv 모양에 따라 (rc, out) 을 돌려준다.

    clone·config(refspec)·fetch·symbolic-ref 를 구분해 base 해소(T-0075)와 refspec 보정
    (T-0152)이 같은 주입 runner 를 `-C <bare>` 로 재사용하는 경로를 결정적으로 친다.
    rc 오버라이드(`config_rc`/`fetch_rc`/`clone_rc`)로 실패 분기(fail-soft)를 모델링한다.
    """

    def __init__(self, *, clone_rc=0, config_rc=0, fetch_rc=0, head="main",
                 symref_rc=0, revparse_rc=0, branch_config_rc=0,
                 is_bare=True, head_resolves=True):
        self.calls: list[list] = []
        self._clone_rc = clone_rc
        self._config_rc = config_rc
        self._fetch_rc = fetch_rc
        self._head = head
        # 기본 브랜치 origin tracking(T-0273) 모델링 — symbolic-ref/rev-parse(HEAD 해소)와
        # config branch.<d>.remote/merge 의 rc 를 각각 오버라이드해 fail-soft 분기를 친다.
        self._symref_rc = symref_rc            # symbolic-ref --short HEAD rc
        self._revparse_rc = revparse_rc        # rev-parse --abbrev-ref HEAD rc (symref 실패 대체)
        self._branch_config_rc = branch_config_rc   # config branch.<d>.remote/merge rc
        # bare 실검증(T-0294·2조건 AND): (1) `rev-parse --is-bare-repository`=is_bare, (2) `rev-parse
        # --verify HEAD` rc=head_resolves. **유효 bare = is_bare AND head_resolves 둘 다**. is_bare=
        # True·head_resolves=False = core.bare=true 지만 HEAD 미해소(빈/부분 bare) → repo add fail-loud.
        self._is_bare = is_bare
        self._head_resolves = head_resolves

    def __call__(self, argv):
        self.calls.append(list(argv))
        if "rev-parse" in argv and "--is-bare-repository" in argv:
            return (0, "true\n") if self._is_bare else (0, "false\n")
        if "rev-parse" in argv and "--verify" in argv and argv[-1] == "HEAD":
            return (0, "0123abc\n") if self._head_resolves else (128, "fatal: Needed a single revision\n")
        if argv and argv[0] == "clone":
            return self._clone_rc, ("" if self._clone_rc == 0 else "fatal: clone failed")
        if "config" in argv and "remote.origin.fetch" in argv:
            return self._config_rc, ("" if self._config_rc == 0 else "fatal: config failed")
        if "config" in argv and any(a.startswith("branch.") for a in argv):
            return self._branch_config_rc, ("" if self._branch_config_rc == 0 else "fatal: config failed")
        if "fetch" in argv:
            return self._fetch_rc, ("" if self._fetch_rc == 0 else "fatal: could not fetch")
        if "symbolic-ref" in argv:
            # full ref (T-0377) — `symbolic-ref HEAD` 는 `refs/heads/<name>`. 동명 태그 모호성
            # 회피(`--short` 폐기)·rev-parse --abbrev-ref 는 short(`<name>`) 유지.
            return self._symref_rc, (f"refs/heads/{self._head}\n" if self._symref_rc == 0
                                     else "fatal: ref HEAD is not a symbolic ref\n")
        if "rev-parse" in argv and "--abbrev-ref" in argv:
            return self._revparse_rc, (self._head + "\n" if self._revparse_rc == 0
                                       else "fatal: bad revision 'HEAD'\n")
        return 0, ""


def _args(name="svc", git="git@h:me/svc.git", owner="me", base=None):
    return argparse.Namespace(name=name, git=git, owner=owner, base=base)


def _config_call(gitr):
    for argv in gitr.calls:
        if "config" in argv and "remote.origin.fetch" in argv:
            return argv
    return None


def _fetch_call(gitr):
    for argv in gitr.calls:
        if "fetch" in argv and "origin" in argv:
            return argv
    return None


def _clone_call(gitr):
    for argv in gitr.calls:
        if argv and argv[0] == "clone":
            return argv
    return None


def _branch_config_calls(gitr):
    """bare 기본 브랜치 tracking config 호출(`config branch.<d>.remote/merge`)만 추린다 (T-0273)."""
    return [argv for argv in gitr.calls
            if "config" in argv and any(a.startswith("branch.") for a in argv)]


# ── refspec config + fetch 호출 단언 (신규 clone 경로) ────────────────────────


def test_fresh_clone_sets_refspec_and_fetches(monkeypatch, pc, tmp_path):
    """신규 bare clone 성공 직후 → refspec config + fetch origin (T-0152·DoD 1).

    config 가 `-C <bare> config remote.origin.fetch '+refs/heads/*:refs/remotes/origin/*'`
    형태로(덮어쓰기·멱등), fetch 가 `-C <bare> fetch origin` 형태로 같은 주입 runner 에 불린다.
    """
    board = FakeBoard()
    gitr = GitFake()
    repos = tmp_path / ".repos"
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr, repos_dir=repos)
    assert rc == 0
    assert _clone_call(gitr) is not None       # 신규 clone 수행
    # refspec config — bare 컨텍스트(-C <bare>) + 정확한 refspec 값.
    cfg = _config_call(gitr)
    assert cfg is not None
    assert "-C" in cfg and str(repos / "svc.git") in cfg
    assert cfg[-1] == REFSPEC                   # 덮어쓰기 set (config 마지막 토큰=refspec 값)
    # fetch origin — refspec config 통과 후 호출(같은 bare 컨텍스트).
    fetch = _fetch_call(gitr)
    assert fetch is not None
    assert "-C" in fetch and str(repos / "svc.git") in fetch


def test_refspec_config_precedes_fetch(monkeypatch, pc, tmp_path):
    """refspec config 가 fetch *보다 먼저* 불린다 (refspec 없으면 fetch 가 origin/* 못 채움)."""
    board = FakeBoard()
    gitr = GitFake()
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr,
                         repos_dir=tmp_path / ".repos")
    assert rc == 0
    config_idx = next(i for i, c in enumerate(gitr.calls)
                      if "config" in c and "remote.origin.fetch" in c)
    fetch_idx = next(i for i, c in enumerate(gitr.calls) if "fetch" in c)
    assert config_idx < fetch_idx


# ── 기존 bare 재사용 경로에서도 refspec 멱등 보정 (DoD 2) ─────────────────────


def test_existing_bare_reuse_still_corrects_refspec(monkeypatch, pc, tmp_path):
    """기존 `.repos/<name>.git` 재사용(clone skip) 경로에서도 refspec 보정 + fetch (T-0152·DoD 2).

    refspec-없는 과거 bare(다음 채택자/슬롯)를 복구한다 — clone 은 안 하지만 보정은 멱등 수행.
    """
    board = FakeBoard()
    gitr = GitFake()
    repos = tmp_path / ".repos"
    (repos / "svc.git").mkdir(parents=True)    # bare 가 이미 존재 → clone skip
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr, repos_dir=repos)
    assert rc == 0
    assert _clone_call(gitr) is None           # clone 안 함(재사용)
    assert _config_call(gitr) is not None       # refspec 보정은 수행(멱등·과거 bare 복구)
    assert _fetch_call(gitr) is not None


def test_already_registered_bare_exists_still_corrects_refspec(pc, tmp_path, monkeypatch):
    """이미 등록 + bare 존재(등록 no-op) 경로도 refspec 보정 — early return 전 수행 (T-0152).

    refspec 보정은 등록/clone 멱등 분기보다 *앞*(clone 블록 직후)이라, already_registered
    early-return 경로에서도 보정이 돈다(과거 bare 복구가 등록 상태와 무관해야 함).
    """
    _set_registered(monkeypatch, "svc")
    board = FakeBoard()
    gitr = GitFake()
    repos = tmp_path / ".repos"
    (repos / "svc.git").mkdir(parents=True)
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr, repos_dir=repos)
    assert rc == 0
    assert board.append_calls == []            # 등록 no-op
    assert _config_call(gitr) is not None        # refspec 보정은 그래도 수행
    assert _fetch_call(gitr) is not None


# ── bare 실검증 — 부분/깨진 bare 조용히 통과 근절 (T-0294) ─────────────────────


def test_repo_add_broken_bare_fails_loud_no_side_effects(monkeypatch, pc, tmp_path, capsys):
    """경로존재 but 무효 bare(rev-parse "false") → fail-loud rc1 + 진단, 부작용 0 (T-0294·DoD 2).

    중단된 `git clone --bare` 가 남긴 부분/깨진 `.repos/<name>.git` 는 exists()=True 지만
    `rev-parse --is-bare-repository` 가 "true" 가 아니다 → "존재→재사용"으로 조용히 통과(나중
    worktree add 가 날 git 에러로 죽음)시키는 대신 rc1 + 수동 삭제·재hydrate 진단으로 막는다.
    파괴적 자동삭제는 하지 않고(사용자 위임) 등록/보정도 하지 않는다(부작용 0).
    """
    board = FakeBoard()
    gitr = GitFake(is_bare=False)               # 부분/깨진 bare 모델
    repos = tmp_path / ".repos"
    (repos / "svc.git").mkdir(parents=True)      # 경로는 존재(부분 bare 잔존 모사)
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr, repos_dir=repos)
    assert rc == 1
    err = capsys.readouterr().err
    assert "유효한 bare git repo 가 아니다" in err   # exists-but-broken 진단
    assert "수동 삭제" in err                        # 자동삭제 안 함·사용자 위임 안내
    # 부작용 0 — 등록/refspec 보정/clone 어느 것도 하지 않았다(무효 판정 후 즉시 return 1).
    assert board.append_calls == []
    assert _clone_call(gitr) is None
    assert _config_call(gitr) is None


def test_repo_add_bare_valid_format_but_no_head_fails_loud(monkeypatch, pc, tmp_path, capsys):
    """is-bare "true" 지만 HEAD 미해소(빈 bare) → repo add fail-loud rc1 (T-0294·codex must-fix).

    `git init --bare`/objects fetch 전 죽은 clone 이 남긴 빈 bare 는 core.bare=true 지만 HEAD 가
    없어 worktree add base 로 못 쓴다 — is-bare 형식만 보면 재사용으로 통과하던 갭을 HEAD 해소
    검사가 닫는다. is_bare=True·head_resolves=False 만으로 broken 판정·부작용 0.
    """
    board = FakeBoard()
    gitr = GitFake(is_bare=True, head_resolves=False)   # 형식은 bare·HEAD 미해소(빈 bare)
    repos = tmp_path / ".repos"
    (repos / "svc.git").mkdir(parents=True)
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr, repos_dir=repos)
    assert rc == 1
    assert "유효한 bare git repo 가 아니다" in capsys.readouterr().err
    assert board.append_calls == []
    assert _clone_call(gitr) is None


def test_repo_add_valid_existing_bare_reused_not_fail(pc, tmp_path, monkeypatch):
    """대조 — 유효 bare(rev-parse "true")면 fail-loud 없이 재사용 rc0 (T-0294 sensitivity).

    위 broken negative 와 같은 경로(bare 존재)에서 is_bare 만 True/False 로 갈려 rc0/rc1 이
    갈린다 → `_is_valid_bare` 판정이 유일한 분기임을 보인다(가드 제거 시 broken 도 통과).
    """
    _set_registered(monkeypatch, "svc")
    board = FakeBoard()
    gitr = GitFake(is_bare=True)
    repos = tmp_path / ".repos"
    (repos / "svc.git").mkdir(parents=True)
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr, repos_dir=repos)
    assert rc == 0
    assert _clone_call(gitr) is None            # 유효 → 재사용(clone skip)


# ── 멱등 — 재실행 안전 (DoD 3) ───────────────────────────────────────────────


def test_refspec_correction_idempotent_on_rerun(monkeypatch, pc, tmp_path):
    """재실행(기존 bare)에서도 refspec 보정이 깨지지 않고 1회 수행 — set=덮어쓰기 멱등 (T-0152).

    config set 은 덮어쓰기라 두 번째 실행도 무해(같은 값으로 재set). 호출 count 가 정확히 1.
    """
    board = FakeBoard()
    repos = tmp_path / ".repos"
    # 1차: 신규 clone → refspec 보정.
    bind_board(monkeypatch, board)
    config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=GitFake(), repos_dir=repos)
    (repos / "svc.git").mkdir(parents=True, exist_ok=True)   # bare 존재 모사(1차 clone 결과)
    # 2차: 재실행(기존 bare) → 다시 refspec 보정(멱등).
    board2 = FakeBoard()
    gitr2 = GitFake()
    bind_board(monkeypatch, board2)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr2, repos_dir=repos)
    assert rc == 0
    config_calls = [c for c in gitr2.calls if "config" in c and "remote.origin.fetch" in c]
    assert len(config_calls) == 1              # 정확히 1회(중복 set 폭주 0)


# ── clone 실패 시 refspec/fetch skip (DoD) ───────────────────────────────────


def test_clone_failure_skips_refspec_and_fetch(monkeypatch, pc, tmp_path, capsys):
    """clone 실패(rc≠0)면 refspec/fetch 호출 0 — early return·부작용 0 (T-0152·fail-soft)."""
    board = FakeBoard()
    gitr = GitFake(clone_rc=128)
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr,
                         repos_dir=tmp_path / ".repos")
    assert rc == 1
    assert _config_call(gitr) is None          # clone 실패 → refspec skip
    assert _fetch_call(gitr) is None           # clone 실패 → fetch skip
    assert "clone" in capsys.readouterr().err.lower()


# ── fail-soft — refspec/fetch 실패가 repo add 를 깨지 않는다 ──────────────────


def test_refspec_config_failure_skips_fetch_but_repo_add_succeeds(monkeypatch, pc, tmp_path, capsys):
    """refspec config 실패 시 fetch 는 skip(미설정이면 origin/* 못 채움)하되 repo add rc 0 (fail-soft)."""
    board = FakeBoard()
    gitr = GitFake(config_rc=1)
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr,
                         repos_dir=tmp_path / ".repos")
    assert rc == 0                             # fail-soft — refspec 실패가 repo add 를 안 깬다
    assert _config_call(gitr) is not None       # config 는 시도됨
    assert _fetch_call(gitr) is None           # config 실패 → fetch skip
    assert len(board.append_calls) == 1         # 등록은 진행됨(refspec 은 추가 가드)
    assert "refspec 설정 실패" in capsys.readouterr().err


def test_fetch_failure_warns_but_repo_add_succeeds(monkeypatch, pc, tmp_path, capsys):
    """fetch 실패(네트워크)는 경고 surface 하되 repo add rc 0 — refspec 은 박혔으니 복구 가능 (fail-soft)."""
    board = FakeBoard()
    gitr = GitFake(fetch_rc=1)
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr,
                         repos_dir=tmp_path / ".repos")
    assert rc == 0                             # fail-soft — fetch 실패가 repo add 를 안 깬다
    assert _config_call(gitr) is not None        # refspec 은 설정됨(이후 fetch 로 복구 가능)
    assert _fetch_call(gitr) is not None         # fetch 는 시도됨(실패)
    assert len(board.append_calls) == 1         # 등록은 진행됨
    assert "fetch origin" in capsys.readouterr().err


# ── repo명 자동 채움 폐지 (ADR-0042·T-0237) ───────────────────────────────────


def test_repo_add_seeds_empty_prefix_not_repo_name(monkeypatch, pc, tmp_path):
    """repo add 는 prefix 를 **빈 값**으로 등록한다 — repo명 자동 채움 폐지 (ADR-0042·DoD 1).

    이전엔 `areas_append(name, …)` 로 repo명이 prefix 칼럼에 박혀 다음 티켓이 `T-<repo>-NNN`
    으로 튀었다. 이제 positional prefix 는 `""` — repo명은 작업 카테고리가 아니다.
    """
    board = FakeBoard()
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(name="svc"),  clone_runner=GitFake(),
                         repos_dir=tmp_path / ".repos")
    assert rc == 0
    assert len(board.append_calls) == 1
    call = board.append_calls[0]
    assert call["prefix"] == ""          # 자동 채움 폐지 — repo명 아님
    assert call["repo"] == "svc"          # repo 칼럼엔 repo명 유지(등록 식별)


def test_repo_add_idempotent_by_repo_name_not_prefix(pc, tmp_path, monkeypatch):
    """이미 등록된 repo(빈 prefix) 재실행 → 중복 append 0 — 멱등 판별이 repo명 기준 (ADR-0042·DoD 1).

    자동 채움 폐지로 prefix 칼럼이 비어 `registered_prefixes()` 로는 이 repo 를 못 세므로,
    멱등 판별을 `registered_repos()`(repo 칼럼)로 옮겼다 — 재실행이 같은 repo 를 두 줄로
    append 하지 않는다(append-only 레지스트리 오염 방지).
    """
    _set_registered(monkeypatch, "svc")
    board = FakeBoard()    # repo명으로 이미 등록됨
    (tmp_path / ".repos" / "svc.git").mkdir(parents=True)
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(name="svc"),  clone_runner=GitFake(),
                         repos_dir=tmp_path / ".repos")
    assert rc == 0
    assert board.append_calls == []           # 중복 등록 안 됨(멱등)


def test_repo_add_rejects_case_only_duplicate_repo_name(pc, tmp_path, capsys, monkeypatch):
    """`repo add svc` 인데 이미 `SVC` 등록 → rc 1·부작용 0 (repo명 case-insensitive·ADR-0055·T-0311·DoD 3).

    case 만 다른 근접 중복은 레지스트리에 fold-충돌하는 두 행을 만든다(네임스페이스 분할) — clone/
    등록/훅 어떤 부작용보다 앞에서 fail-loud 하고 등록 canonical case 로 안내한다.
    """
    _set_registered(monkeypatch, "SVC")
    board = FakeBoard()    # 대문자로 이미 등록됨
    gitr = GitFake()
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(name="svc"),  clone_runner=gitr,
                         repos_dir=tmp_path / ".repos")
    assert rc == 1
    assert "대소문자만 다르다" in capsys.readouterr().err
    assert board.append_calls == []           # 등록 안 됨
    assert _clone_call(gitr) is None          # clone 도 안 함(부작용 0)


# ── 헬퍼 직접 단위 (연결 격리) ───────────────────────────────────────────────


def test_set_bare_fetch_refspec_helper_success(pc, tmp_path, capsys):
    """`_set_bare_fetch_refspec` 헬퍼 — config 후 fetch, 둘 다 bare 컨텍스트(-C <bare>) 호출."""
    bare = tmp_path / "svc.git"
    gitr = GitFake()
    config_repo._set_bare_fetch_refspec(bare, runner=gitr)
    cfg = _config_call(gitr)
    fetch = _fetch_call(gitr)
    assert cfg is not None and cfg[1] == str(bare) and cfg[-1] == REFSPEC
    assert fetch is not None and fetch[1] == str(bare)
    assert "fetch origin" in capsys.readouterr().out


def test_bare_fetch_refspec_constant(pc):
    """refspec 상수가 origin/* remote-tracking 매핑(force `+`) 형태 (회귀 고정·T-0152)."""
    assert config_repo._BARE_FETCH_REFSPEC == REFSPEC


# ── 기본 브랜치 origin tracking 보정 (T-0273 — T-0152 나머지 절반) ───────────
#
# `git clone --bare` 는 로컬 branch.<n>.remote/merge 를 안 만든다 → 그 bare 슬롯의 기본
# 브랜치가 @{upstream} 미해소. `_ensure_bare_branch_tracking` 이 bare HEAD 기본 브랜치에
# branch.<d>.remote=origin + merge=refs/heads/<d> 를 박아 닫는다(멱등·fail-soft).


def test_fresh_clone_sets_default_branch_tracking(monkeypatch, pc, tmp_path):
    """신규 bare clone 직후 → branch.main.remote=origin + branch.main.merge=refs/heads/main (T-0273·DoD).

    두 config 가 bare 컨텍스트(-C <bare>)로 같은 주입 runner 에 불린다 — refspec 보정
    (origin/* 절반) 옆에서 tracking 나머지 절반을 채운다.
    """
    board = FakeBoard()
    gitr = GitFake()
    repos = tmp_path / ".repos"
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr, repos_dir=repos)
    assert rc == 0
    bare = str(repos / "svc.git")
    calls = _branch_config_calls(gitr)
    assert ["-C", bare, "config", "branch.main.remote", "origin"] in calls
    assert ["-C", bare, "config", "branch.main.merge", "refs/heads/main"] in calls


def test_existing_bare_reuse_still_sets_branch_tracking(monkeypatch, pc, tmp_path):
    """기존 bare 재사용(clone skip) 경로도 tracking 보정 — 과거 tracking-없는 bare 자가치유 (T-0273)."""
    board = FakeBoard()
    gitr = GitFake()
    repos = tmp_path / ".repos"
    (repos / "svc.git").mkdir(parents=True)    # bare 이미 존재 → clone skip
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr, repos_dir=repos)
    assert rc == 0
    assert _clone_call(gitr) is None           # clone 안 함(재사용)
    assert _branch_config_calls(gitr)          # tracking 보정은 멱등 수행


def test_already_registered_bare_exists_still_sets_branch_tracking(pc, tmp_path, monkeypatch):
    """이미 등록 + bare 존재(등록 no-op) 경로도 tracking 보정 — early return 이전 위치라 수행 (T-0273)."""
    _set_registered(monkeypatch, "svc")
    board = FakeBoard()
    gitr = GitFake()
    repos = tmp_path / ".repos"
    (repos / "svc.git").mkdir(parents=True)
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr, repos_dir=repos)
    assert rc == 0
    assert board.append_calls == []            # 등록 no-op
    assert _branch_config_calls(gitr)          # tracking 보정은 그래도 수행(early-return 이전)


def test_branch_tracking_idempotent_on_rerun(monkeypatch, pc, tmp_path):
    """재실행(기존 bare)에서도 tracking 보정이 정확히 remote+merge 2개 — set=덮어쓰기 멱등 (T-0273)."""
    board = FakeBoard()
    repos = tmp_path / ".repos"
    bind_board(monkeypatch, board)
    config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=GitFake(), repos_dir=repos)
    (repos / "svc.git").mkdir(parents=True, exist_ok=True)   # 1차 clone 결과 모사
    gitr2 = GitFake()
    bind_board(monkeypatch, FakeBoard())
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),
                         clone_runner=gitr2, repos_dir=repos)
    assert rc == 0
    assert len(_branch_config_calls(gitr2)) == 2   # 정확히 remote+merge (중복 폭주 0)


def test_branch_tracking_non_main_default(monkeypatch, pc, tmp_path):
    """기본 브랜치가 main 아닌 경우(develop)도 정확 해소 → branch.develop.* (T-0273·DoD)."""
    board = FakeBoard()
    gitr = GitFake(head="develop")
    repos = tmp_path / ".repos"
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr, repos_dir=repos)
    assert rc == 0
    bare = str(repos / "svc.git")
    calls = _branch_config_calls(gitr)
    assert ["-C", bare, "config", "branch.develop.remote", "origin"] in calls
    assert ["-C", bare, "config", "branch.develop.merge", "refs/heads/develop"] in calls


def test_branch_tracking_config_failure_warns_but_repo_add_succeeds(monkeypatch, pc, tmp_path, capsys):
    """tracking config 실패는 경고 surface 하되 repo add rc 0 — tracking 은 추가 가드 (T-0273·fail-soft)."""
    board = FakeBoard()
    gitr = GitFake(branch_config_rc=1)
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(),  clone_runner=gitr,
                         repos_dir=tmp_path / ".repos")
    assert rc == 0                              # fail-soft — tracking 실패가 repo add 를 안 깬다
    assert len(board.append_calls) == 1         # 등록은 진행됨(추가 가드)
    assert "branch.main.remote" in capsys.readouterr().err


def test_ensure_bare_branch_tracking_helper_success(pc, tmp_path, capsys):
    """`_ensure_bare_branch_tracking` 헬퍼 — 기본 브랜치에 remote+merge 를 -C <bare> 로 박는다 (T-0273)."""
    bare = tmp_path / "svc.git"
    gitr = GitFake()
    config_repo._ensure_bare_branch_tracking(bare, runner=gitr)
    calls = _branch_config_calls(gitr)
    assert ["-C", str(bare), "config", "branch.main.remote", "origin"] in calls
    assert ["-C", str(bare), "config", "branch.main.merge", "refs/heads/main"] in calls
    assert "origin tracking" in capsys.readouterr().out


def test_ensure_bare_branch_tracking_failsoft_head_unresolved(pc, tmp_path, capsys):
    """bare HEAD 미해소(symbolic-ref·rev-parse 둘 다 실패) → 조용히 계속·tracking 대상 없음 (T-0273·fail-soft)."""
    bare = tmp_path / "svc.git"
    gitr = GitFake(symref_rc=1, revparse_rc=1)
    config_repo._ensure_bare_branch_tracking(bare, runner=gitr)   # 예외 없이 리턴(rc 안 깨짐)
    assert _branch_config_calls(gitr) == []              # 해소 실패 → config 시도 안 함
    assert "기본 브랜치 해소 실패" in capsys.readouterr().err


def test_ensure_bare_branch_tracking_revparse_fallback(pc, tmp_path):
    """symbolic-ref 실패 시 rev-parse --abbrev-ref HEAD 대체로 기본 브랜치 해소 (T-0273)."""
    bare = tmp_path / "svc.git"
    gitr = GitFake(symref_rc=1, revparse_rc=0, head="main")
    config_repo._ensure_bare_branch_tracking(bare, runner=gitr)
    assert any("rev-parse" in c for c in gitr.calls)      # 대체 경로가 탔다
    calls = _branch_config_calls(gitr)
    assert ["-C", str(bare), "config", "branch.main.remote", "origin"] in calls
    assert ["-C", str(bare), "config", "branch.main.merge", "refs/heads/main"] in calls


def test_ensure_bare_branch_tracking_tag_collision_pure_branch(pc, tmp_path):
    """T-0381: 기본 브랜치명 = 동명 태그(full ref `refs/heads/v1.3.0`) → tracking 은 순수명 대상.

    `symbolic-ref --short HEAD` 라면 동명 태그 모호성 회피로 `heads/v1.3.0` 을 줘 `branch.heads/
    v1.3.0.*` 오염명으로 tracking 을 박을 뻔했다 — full ref(`symbolic-ref HEAD`) 전환으로 항상
    `refs/heads/v1.3.0` → `refs/heads/` 접두만 벗겨 순수명 `v1.3.0` (T-0377 계보·클래스 마감).
    """
    bare = tmp_path / "svc.git"
    gitr = GitFake(head="v1.3.0")   # symbolic-ref HEAD → refs/heads/v1.3.0
    config_repo._ensure_bare_branch_tracking(bare, runner=gitr)
    calls = _branch_config_calls(gitr)
    assert ["-C", str(bare), "config", "branch.v1.3.0.remote", "origin"] in calls
    assert ["-C", str(bare), "config", "branch.v1.3.0.merge", "refs/heads/v1.3.0"] in calls
    # full ref 로 전환 — `--short` 모호성 접두 미사용·symbolic-ref HEAD 를 실제로 호출.
    assert not any("--short" in c for c in gitr.calls)
    assert ["-C", str(bare), "symbolic-ref", "HEAD"] in gitr.calls


# ── 통합 — 실 git 으로 origin/main remote-tracking ref 생성 고정 (codex/reviewer 권고) ──


@pytest.mark.skipif(shutil.which("git") is None, reason="git 바이너리 부재 (실 clone 불가)")
def test_real_clone_creates_origin_main_tracking_ref(monkeypatch, pc, tmp_path):
    """실 `git clone --bare` 경로가 origin/main remote-tracking ref 를 실제로 만든다 (T-0152·통합).

    mock 연결 테스트(GitFake)는 argv 단언만이라 refspec 문자열이 미묘히 틀려도 통과한다 —
    이 테스트는 clone_runner 미주입(실 `_real_clone_runner`·실 git clone --bare)으로
    refspec 설정 + `fetch origin` 이 *실제로* `.repos/<name>.git` 에
    `refs/remotes/origin/main` 을 생성하는지 고정한다(네트워크 0·로컬 tmp source repo only).
    """
    git_binary = shutil.which("git")

    # 1) tmp 에 source repo — 환경 git 버전 무관하게 기본 브랜치를 main 으로 고정한다
    #    (init -b main 미지원 구 git 도 symbolic-ref 로 main 강제).
    src = tmp_path / "src"
    src.mkdir()
    subprocess.run([git_binary, "init"], cwd=src, check=True, capture_output=True)
    subprocess.run(
        [git_binary, "symbolic-ref", "HEAD", "refs/heads/main"],
        cwd=src, check=True, capture_output=True,
    )
    subprocess.run([git_binary, "config", "user.email", "t@t"], cwd=src, check=True, capture_output=True)
    subprocess.run([git_binary, "config", "user.name", "t"], cwd=src, check=True, capture_output=True)
    (src / "README").write_text("hello\n", encoding="utf-8")
    subprocess.run([git_binary, "add", "."], cwd=src, check=True, capture_output=True)
    subprocess.run(
        [git_binary, "commit", "-m", "init"],
        cwd=src, check=True, capture_output=True,
    )

    # 2) cmd_repo_add — clone_runner 미주입(실 _real_clone_runner·실 git clone --bare).
    #    board 는 FakeBoard 주입(areas.md 실파일 미접촉). source 는 로컬 file 경로(네트워크 0).
    repos = tmp_path / ".repos"
    bind_board(monkeypatch, FakeBoard())
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO),
        _args(git=str(src), name="svc"),

        repos_dir=repos,
    )
    assert rc == 0

    # 3) 핵심 단언 — refspec + fetch 가 실제로 origin/main remote-tracking ref 를 만들었다.
    bare = repos / "svc.git"
    rev = subprocess.run(
        [git_binary, "-C", str(bare), "rev-parse", "--verify", "--quiet",
         "refs/remotes/origin/main"],
        capture_output=True,
    )
    assert rev.returncode == 0, "refspec+fetch 가 refs/remotes/origin/main 을 생성하지 못함"

    # 보강 — remote.origin.fetch refspec 이 실제로 박혔다(clone --bare 가 안 박는 결함 근절).
    cfg = subprocess.run(
        [git_binary, "-C", str(bare), "config", "--get", "remote.origin.fetch"],
        capture_output=True, text=True, encoding="utf-8",
    )
    assert cfg.returncode == 0
    assert cfg.stdout.strip() == REFSPEC


@pytest.mark.skipif(shutil.which("git") is None, reason="git 바이너리 부재 (실 clone 불가)")
def test_t0956_repo_add_refuses_zero_commit_source(monkeypatch, pc, tmp_path, capsys):
    """[[T-0956]] AT-004 — 커밋 0개 원본·조회 불가 원본은 clone 전에 rc 1 로 멈춘다.

    실제 git 으로 만든 원본을 실 runner(`_real_clone_runner`)로 조회한다. 두 경우 모두 repos
    폴더 아래 bare 도 areas 등록도 없다. 같은 원본에 첫 커밋을 한 뒤에는 그대로 rc 0 이고 bare
    HEAD 가 해소된다(정상 원본은 막지 않는다).
    """
    def git(*args):
        return subprocess.run(
            ["git", "-c", "user.email=t@t", "-c", "user.name=t", *args],
            cwd=src, capture_output=True, text=True, encoding="utf-8", check=True)

    src = tmp_path / "src"
    src.mkdir()
    git("init", "-q")
    repos = tmp_path / ".repos"

    board = FakeBoard()
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(git=str(src), name="svc"),  repos_dir=repos)
    assert rc == 1
    assert "커밋이 없다" in capsys.readouterr().err
    assert not (repos / "svc.git").exists()
    assert board.append_calls == []

    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(git=str(tmp_path / "absent"), name="svc"),
                         repos_dir=repos)
    assert rc == 1
    assert "조회하지 못했다" in capsys.readouterr().err
    assert not (repos / "svc.git").exists()
    assert board.append_calls == []

    (src / "README").write_text("hello\n", encoding="utf-8")
    git("add", "README")
    git("commit", "-q", "-m", "first")
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(git=str(src), name="svc"),  repos_dir=repos)
    assert rc == 0
    head = subprocess.run(["git", "-C", str(repos / "svc.git"), "rev-parse", "--verify", "HEAD"],
                          capture_output=True, text=True, encoding="utf-8")
    assert head.returncode == 0
    assert [call["repo"] for call in board.append_calls] == ["svc"]


@pytest.mark.skipif(shutil.which("git") is None, reason="git 바이너리 부재 (실 clone 불가)")
def test_t0956_repo_add_refuses_dangling_head_source(monkeypatch, pc, tmp_path, capsys):
    """[[T-0956]] 리뷰 F-004 — 커밋은 있으나 원본 HEAD 가 없는 브랜치를 가리키면 그 원인을 말하고 멈춘다.

    `git init --bare` 원본의 HEAD 를 `refs/heads/master` 로 두고 `main` 커밋 1개만 push 한다.
    `ls-remote --exit-code 원본 HEAD` 가 rc 2 라 커밋 0개와 같은 분기에서 rc 1 로 멈추고, 안내가
    원본 HEAD 원인과 그 해결 방법을 함께 말한다. repos 폴더 아래 bare 도 areas 등록도 없다.
    """
    def git(cwd, *args):
        return subprocess.run(
            ["git", "-c", "user.email=t@t", "-c", "user.name=t", *args],
            cwd=cwd, capture_output=True, text=True, encoding="utf-8", check=True)

    source = tmp_path / "source.git"
    source.mkdir()
    git(source, "init", "-q", "--bare")
    git(source, "symbolic-ref", "HEAD", "refs/heads/master")
    work = tmp_path / "work"
    work.mkdir()
    git(work, "init", "-q")
    git(work, "checkout", "-q", "-b", "main")
    (work / "README").write_text("hello\n", encoding="utf-8")
    git(work, "add", "README")
    git(work, "commit", "-q", "-m", "first")
    git(work, "push", "-q", str(source), "main")
    repos = tmp_path / ".repos"

    board = FakeBoard()
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO), _args(git=str(source), name="svc", base="main"),
                         repos_dir=repos)
    assert rc == 1
    err = capsys.readouterr().err
    assert "커밋이 없다" in err
    assert "원본 HEAD 가 없는 브랜치" in err
    assert "원본 HEAD 를 있는 브랜치로 바꾼 뒤" in err
    assert not (repos / "svc.git").exists()
    assert board.append_calls == []


@pytest.mark.skipif(shutil.which("git") is None, reason="git 바이너리 부재 (실 clone 불가)")
def test_real_clone_sets_default_branch_upstream_tracking(monkeypatch, pc, tmp_path):
    """실 `git clone --bare` 경로가 기본 브랜치 origin tracking 을 박고 슬롯 @{upstream} 을 해소한다 (T-0273·통합).

    mock 연결(GitFake)은 argv 단언만이라 config 값이 미묘히 틀려도 통과한다 — 이 테스트는
    clone_runner 미주입(실 clone)으로 (1) bare 에 branch.main.remote=origin +
    branch.main.merge=refs/heads/main 이 실제로 박히고, (2) 그 bare 를 공유하는 worktree 슬롯이
    config 상속으로 main@{upstream}=origin/main 을 해소함을 고정한다(검증된 사실·PM 55·네트워크 0).
    """
    git_binary = shutil.which("git")

    # 1) tmp source repo — 기본 브랜치 main 강제(구 git 도 symbolic-ref 로).
    src = tmp_path / "src"
    src.mkdir()
    subprocess.run([git_binary, "init"], cwd=src, check=True, capture_output=True)
    subprocess.run(
        [git_binary, "symbolic-ref", "HEAD", "refs/heads/main"],
        cwd=src, check=True, capture_output=True,
    )
    subprocess.run([git_binary, "config", "user.email", "t@t"], cwd=src, check=True, capture_output=True)
    subprocess.run([git_binary, "config", "user.name", "t"], cwd=src, check=True, capture_output=True)
    (src / "README").write_text("hello\n", encoding="utf-8")
    subprocess.run([git_binary, "add", "."], cwd=src, check=True, capture_output=True)
    subprocess.run([git_binary, "commit", "-m", "init"], cwd=src, check=True, capture_output=True)

    # 2) cmd_repo_add — 실 clone(refspec[T-0152] + branch tracking[T-0273] 둘 다 실행).
    repos = tmp_path / ".repos"
    bind_board(monkeypatch, FakeBoard())
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO),
        _args(git=str(src), name="svc"),

        repos_dir=repos,
    )
    assert rc == 0
    bare = repos / "svc.git"

    # 3) 핵심 — bare 에 branch.main.remote/merge 가 실제로 박혔다(clone --bare 가 안 박는 나머지 절반).
    remote = subprocess.run(
        [git_binary, "-C", str(bare), "config", "--get", "branch.main.remote"],
        capture_output=True, text=True, encoding="utf-8",
    )
    assert remote.returncode == 0 and remote.stdout.strip() == "origin"
    merge = subprocess.run(
        [git_binary, "-C", str(bare), "config", "--get", "branch.main.merge"],
        capture_output=True, text=True, encoding="utf-8",
    )
    assert merge.returncode == 0 and merge.stdout.strip() == "refs/heads/main"

    # 4) 검증된 사실 — 그 bare 를 공유하는 worktree 슬롯이 config 상속으로 @{upstream} 을 해소한다.
    wt = tmp_path / "wt-main"
    add = subprocess.run(
        [git_binary, "-C", str(bare), "worktree", "add", str(wt), "main"],
        capture_output=True, text=True, encoding="utf-8",
    )
    assert add.returncode == 0, f"worktree add 실패: {add.stdout}{add.stderr}"
    up = subprocess.run(
        [git_binary, "-C", str(wt), "rev-parse", "--abbrev-ref", "main@{upstream}"],
        capture_output=True, text=True, encoding="utf-8",
    )
    assert up.returncode == 0, f"main@{{upstream}} 미해소: {up.stdout}{up.stderr}"
    assert up.stdout.strip() == "origin/main"


# ── owner 미해소 해결 방법 힌트 — 존재하는 플래그만 안내 (T-0317·T-0313 findings·ADR-0057) ─────
#
# `repo add` 의 owner 미해소 fail-loud 가 없는 `--session <repo>_<N>` 를 안내하던 오안내
# (T-0313 findings)를 이 티켓이 함께 처리한다 — `repo add` 의 유일한 정체성 플래그는 `--owner`
# 뿐이라, 해결 방법은 그것만 가리켜야 한다(플래그 통일 묶음으로 근본 소멸·ADR-0057).


def _bind_tmp_repo_for_owner(pc, monkeypatch, tmp_path, *, git_email=None):
    """`pc.REPO` 를 tmp 로 재지정 — owner 값(`identity.user` > git user.email)을 hermetic 하게 만든다.

    local.conf 부재 → `identity.user` 없음. git user.email 은 `git_email` 로 명시 주입한다
    (환경의 실 git 설정이 판정에 새지 않게).
    """
    (tmp_path / ".project_manager").mkdir(parents=True, exist_ok=True)
    monkeypatch.setattr(pc, "REPO", tmp_path)
    monkeypatch.setattr(lease_store, '_git_config_email', lambda _home: git_email)
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)


def test_repo_add_owner_unresolved_hint_omits_nonexistent_session_flag(
        pc, tmp_path, monkeypatch, capsys):
    """owner 미해소 해결 방법 힌트가 존재하지 않는 `--session` 을 더 이상 안내하지 않는다
    (T-0313 pm_config 분 fix) — `repo add` 의 실 정체성 플래그(`--owner`)만 안내한다.
    부작용 0(clone/등록 안 함)도 함께 확인한다. 미해소 조건은 `identity.user`·git user.email
    둘 다 없음이다(슬롯 세션은 이 값의 입력이 아니다).
    """
    _bind_tmp_repo_for_owner(pc, monkeypatch, tmp_path)
    board = FakeBoard()
    gitr = GitFake()
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO),
        _args(owner=None),  clone_runner=gitr, repos_dir=tmp_path / ".repos",
    )
    assert rc == 1
    assert board.append_calls == []    # areas 등록 안 함(부작용 0)
    assert gitr.calls == []             # clone/base 해소 git 호출 안 함(부작용 0)
    err = capsys.readouterr().err
    assert "owner 미해소" in err
    assert "--session" not in err       # T-0313: 존재하지 않는 플래그 안내 제거
    assert "--owner" in err             # 실 존재하는 유일한 정체성 플래그로 안내


def test_repo_add_owner_comes_from_the_user_identity_not_a_slot_session(
        pc, tmp_path, monkeypatch):
    """작업 폴더가 하나도 없는 fresh 홈에서도 `repo add` 가 owner 를 채운다 — 값은 사람 식별자다.

    등록은 어느 슬롯에서 쳤는지와 무관하고, 첫 등록 시점엔 슬롯이 아예 없다. owner 의 단일
    진실은 `identity.user`(없으면 git user.email)라 슬롯 행 0개에서도 해소된다.
    """
    _bind_tmp_repo_for_owner(pc, monkeypatch, tmp_path, git_email="me@example.invalid")
    board = FakeBoard()
    gitr = GitFake()

    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO),
        _args(owner=None),  clone_runner=gitr, repos_dir=tmp_path / ".repos",
    )

    assert rc == 0
    assert [call["owner"] for call in board.append_calls] == ["me@example.invalid"]


def test_repo_add_owner_explicit_bypasses_unresolved_session(pc, tmp_path, monkeypatch):
    """`--owner` 명시면 세션 미바인딩이어도 정상 등록(short-circuit) — 회귀 0 확인."""
    _bind_tmp_repo_for_owner(pc, monkeypatch, tmp_path)
    board = FakeBoard()
    gitr = GitFake()
    bind_board(monkeypatch, board)
    rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO),
        _args(owner="me"),  clone_runner=gitr, repos_dir=tmp_path / ".repos",
    )
    assert rc == 0
    assert board.append_calls and board.append_calls[0]["repo"] == "svc"
# ── 사본 루트 ignore 규칙 멱등 설치 ([[T-0903]]) ─────────────────────────────


def _exclude_rule_lines(exclude: Path, rule: str) -> list[str]:
    return [line for line in exclude.read_text(encoding="utf-8").splitlines()
            if line.strip() == rule]


def test_repo_add_installs_the_ticket_copy_exclude_idempotently(pc, tmp_path, monkeypatch):
    """[[T-0903]] — `repo add` 가 bare `info/exclude` 에 사본 루트 규칙을 멱등 설치한다.

    호출 자리는 refspec/tracking 보정 옆(이미 등록 early-return **이전**)이라, 규칙 없이
    만들어진 기존 풀도 다음 `repo add` 한 번으로 규칙을 얻는다. 두 번 불러도 줄은 하나다.
    """
    _set_registered(monkeypatch, "svc")
    board = FakeBoard()     # 이미 등록 → early-return 경로
    repos = tmp_path / ".repos"
    (repos / "svc.git" / "info").mkdir(parents=True)   # clone 이 깐 bare 모양
    exclude = repos / "svc.git" / "info" / "exclude"
    exclude.write_text("# git default\n", encoding="utf-8", newline="\n")

    for _ in range(2):
        bind_board(monkeypatch, board)
        rc = config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO),
            _args(),  clone_runner=GitFake(), repos_dir=repos,
        )
        assert rc == 0

    assert board.append_calls == []             # 등록은 여전히 no-op(멱등 재등록)
    assert _exclude_rule_lines(exclude, config_repo.TICKET_COPY_POOL_IGNORE_RULE) == [
        config_repo.TICKET_COPY_POOL_IGNORE_RULE]
    body = exclude.read_text(encoding="utf-8")
    assert body.startswith("# git default\n")  # 남의 줄은 건드리지 않는다
    assert body.count(config_repo._TICKET_COPY_EXCLUDE_COMMENT) == 1


def test_repo_add_creates_the_exclude_file_when_the_bare_has_none(pc, tmp_path, monkeypatch):
    """`info/exclude` 가 없는 bare 도 규칙을 얻는다 — 파일·`info/` 를 만들어 append 한다."""
    _set_registered(monkeypatch, "svc")
    board = FakeBoard()
    repos = tmp_path / ".repos"
    (repos / "svc.git").mkdir(parents=True)

    bind_board(monkeypatch, board)
    assert config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO),
        _args(),  clone_runner=GitFake(), repos_dir=repos) == 0

    exclude = repos / "svc.git" / "info" / "exclude"
    assert _exclude_rule_lines(exclude, config_repo.TICKET_COPY_POOL_IGNORE_RULE) == [
        config_repo.TICKET_COPY_POOL_IGNORE_RULE]


def test_ticket_copy_exclude_append_holds_a_lock(tmp_path, monkeypatch):
    """`info/exclude` 의 읽기·확인·덧붙이기는 bare 의 `info/pm-exclude.lock` 배타 락 한 구간 안에서 돈다 — 슬롯 할당과
    repo 등록이 같은 bare 에 나란히 와도 규칙 줄이 둘이 되거나 사라지지 않는다."""
    import contextlib

    bare = tmp_path / "svc.git"
    (bare / "info").mkdir(parents=True)
    exclude = bare / "info" / "exclude"
    exclude.write_text("# git default\n", encoding="utf-8", newline="\n")
    events: list[str] = []
    real_lock, real_read = config_repo.fs.exclusive_file_lock, config_repo.fs.read_text_shared

    @contextlib.contextmanager
    def recording_lock(lock_path, **kwargs):
        with real_lock(lock_path, **kwargs):
            events.append(f"lock {Path(lock_path).relative_to(bare).as_posix()}")
            yield
            events.append(f"unlock rule_lines={exclude.read_text(encoding='utf-8').count(config_repo.TICKET_COPY_POOL_IGNORE_RULE)}")

    def recording_read(path, **kwargs):
        events.append("read")
        return real_read(path, **kwargs)

    monkeypatch.setattr(config_repo.fs, "exclusive_file_lock", recording_lock)
    monkeypatch.setattr(config_repo.fs, "read_text_shared", recording_read)
    assert config_repo._ensure_bare_ticket_copy_exclude(bare) is True
    assert config_repo._ensure_bare_ticket_copy_exclude(bare) is True
    assert events == ["lock info/pm-exclude.lock", "read", "unlock rule_lines=1"] * 2


def test_missing_bare_warns_and_keeps_repo_add_green(pc, tmp_path, capsys, monkeypatch):
    """bare 부재는 no-op + 경고다 — 없는 자리에 `<repo>.git` 을 만들면 나중 clone 이 죽는다.

    fail-soft(rc 0)이지 조용한 생략이 아니다. 진짜 검사는 `ticket prepare` 의 fail-loud 다.
    """
    _set_registered(monkeypatch, "svc")
    board = FakeBoard()
    repos = tmp_path / ".repos"
    repos.mkdir()

    bind_board(monkeypatch, board)
    assert config_repo.cmd_repo_add(pm_paths.home_at(pc.REPO),
        _args(),  clone_runner=GitFake(), repos_dir=repos) == 0

    assert not (repos / "svc.git").exists()
    assert "bare 부재" in capsys.readouterr().err


def test_ticket_copy_exclude_rule_matches_the_delegate_canon(pc):
    """설치하는 쪽(`pm_config`)과 판정하는 쪽(`pm_delegate`)의 규칙 문자열은 하나다.

    두 값이 어긋나면 엔진이 심은 규칙을 엔진 자신이 정본으로 인정하지 않아 모든 풀 슬롯의
    라운드 준비가 막힌다.
    """
    assert config_repo.TICKET_COPY_POOL_IGNORE_RULE == delegate_rounds.TICKET_COPY_POOL_IGNORE_RULE
