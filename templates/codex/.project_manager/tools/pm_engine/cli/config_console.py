"""대화형 콘솔 상태 표시와 작업 공간 입력."""
from __future__ import annotations

import argparse
from typing import Callable
from pm_engine.infra import areas_store, lease_store
from pm_engine.infra import git
from pm_engine.infra import pool_store
from pm_engine.cli import config_repo
from pm_engine.cli import config_slots
from pm_engine.cli import config_install
from pm_engine.cli import config_models
from pm_engine.cli import config_verify
from pm_engine.app import verification


# ── 대화형 콘솔 ──────────────────────────────────────────────────────
# 무인자(tty) `pm-config` 의 휴먼 프론트엔드. 상태를 렌더하고 메뉴로 액션을 받고
# 입력마다 바뀐 상태를 재렌더한다. 액션은 모두 *기존 핸들러*(cmd_repo_add·
# cmd_worktree_add)로 위임한다 — 콘솔은 얇은 셸(동작 분기 0·중복 0).
# 커맨드형 CLI와 같은 소유 함수를 호출한다. 경로는 Home, 입력은 input_fn으로 전달한다.


def _render_repos(home) -> None:
    """areas.md per-repo 레지스트리 행을 surface 한다 (`areas_store._parse_areas` 재사용).

    areas.md 부재(미등록)면 빈 안내. 중복 파싱 구현 0 — 헤더-인식 파서를 그대로 쓴다.
    """
    print("## repos (areas.md per-repo 레지스트리):")
    _header, rows = areas_store._parse_areas(home)
    if not rows:
        print("  (등록된 repo 없음 — [r] 로 추가하라)")
        return
    for row in rows:
        name = row.get("repo") or row.get("prefix") or "(?)"
        print(
            f"  - {name} · prefix={row.get('prefix') or '-'} · "
            f"git={row.get('git') or '-'} · verify={row.get('verify') or config_verify.UNSET_LABEL} · "
            f"owner={row.get('owner') or '-'} · base={row.get('base') or '(bare HEAD)'}"
        )


def _render_slots(home) -> None:
    """worktree 풀 대여 기록을 slot·repo·검증 적용 값과 출처·state·session 으로 surface.

    pool_store.list_leases(home) 재사용. 빈 기록이면 안내를 표시한다. 적용 값은 대여 행 `verify`
    와 areas.md 저장소 행 `verify`(first-match)로 `verification.effective_for` 가 정한다(틀린 값에는 위치와
    고치는 명령이 붙는다). 저장된 값의
    표기 오류는 잡지 않는다(콘솔은 핸들러 예외를 잡지 않는다). 목록 끝에 정하는 명령을 안내한다.
    """
    print("## slots (worktree 풀 대여):")
    leases = pool_store.list_leases(home)
    if not leases:
        print("  (슬롯 없음 — [w] 로 추가하라)")
        return
    _header, rows = areas_store._parse_areas(home)
    repo_verify: dict[str, str] = {}
    for row in rows:
        repo_verify.setdefault(row.get("repo", ""), row.get("verify", ""))
    for l in leases:
        resolved = verification.effective_for(l, repo_verify.get(l.repo))
        print(
            f"  - {l.slot} · repo={l.repo} · verify={config_verify.describe(resolved)} · "
            f"state={l.state} · session={l.session or '-'}"
        )
    print(f"  {config_verify.CONSOLE_GUIDE}")


def _render_state(home) -> None:
    """콘솔 상태 1회 렌더 — repos(areas) + slots(대여). 액션마다 재호출(재렌더)."""
    print()
    print(f"# pm-config 콘솔 — 세션: {lease_store.session_name(home) or '(비바인딩)'}")
    _render_repos(home)
    _render_slots(home)


# 콘솔 프롬프트 중단(EOF/Ctrl-C) sentinel — `_console_input` 이 예외 대신 이걸 돌려준다.
# 호출부(메뉴 루프·각 액션)는 `is _CONSOLE_ABORT` 로 판정해 일관되게 취소/종료한다.
# `None`/`""` 과 구별돼야(그건 정상 빈입력 의미) — 고유 sentinel 객체로 둔다.
_CONSOLE_ABORT = object()


def _console_input(input_fn: Callable[[str], str], prompt: str):
    """콘솔 공유 입력 헬퍼 — `EOFError`/`KeyboardInterrupt` 를 `_CONSOLE_ABORT` 로 바꾼다.

    **메뉴 입력뿐 아니라 모든 액션 내부 프롬프트**(`[r]` 이름/git/base·`[w]` repo)가 이 헬퍼를 거친다 — 어느 프롬프트서 Ctrl-C/EOF 가 나도 예외가 전파돼 크래시
    하는 것을 막는다(must-fix 2·codex — "우아 종료/크래시 0" 보장). 반환:
      - 정상 입력 → `str`(strip 안 함 — 호출부가 의미에 맞게 strip; 빈입력 보존).
      - EOF/Ctrl-C → `_CONSOLE_ABORT`(호출부가 액션 취소/메뉴 복귀 또는 루프 종료).
    input_fn 주입으로 hermetic(라이브 input 블록 0).
    """
    try:
        return input_fn(prompt)
    except (EOFError, KeyboardInterrupt):
        return _CONSOLE_ABORT


def _console_repo_add(home, input_fn):
    """`[r]` — repo 이름/git/base 를 프롬프트로 받아 cmd_repo_add 위임 (기존 핸들러 재사용).

    각 프롬프트가 `_console_input` 을 거쳐 EOF/Ctrl-C 면 `_CONSOLE_ABORT` 를 받는다 —
    그 경우 이 액션 자체가 `_CONSOLE_ABORT` 를 *반환*해 run_console 이 루프를 우아 종료한다
    (must-fix 2 — 액션 내부 중단도 traceback 0·rc 0). 빈입력은 취소(None 반환·메뉴 복귀).
    """
    name = _console_input(input_fn, "repo 이름 (= prefix): ")
    if name is _CONSOLE_ABORT:
        return _CONSOLE_ABORT
    name = name.strip()
    if not name:
        print("  (repo 이름 비어 있음 — 취소)")
        return None
    git = _console_input(input_fn, "git URL: ")
    if git is _CONSOLE_ABORT:
        return _CONSOLE_ABORT
    git = git.strip()
    if not git:
        print("  (git URL 비어 있음 — 취소)")
        return None
    base = _console_input(input_fn, "base 브랜치 (빈 입력 = 기본 브랜치 사용): ")
    if base is _CONSOLE_ABORT:
        return _CONSOLE_ABORT
    base = base.strip()
    # 빈입력 → base=None(= CLI `--base` 생략 = bare HEAD 기본·기존 동작). 비어있지 않으면
    # 그 브랜치명을 cmd_repo_add 로 — 형식/존재 검증은 콘솔이 따로 안 하고 `_resolve_base`
    # 의 `show-ref --verify`단일 sink 가 거른다(중복 검사 0).
    args = argparse.Namespace(
        name=name, git=git, owner=None, base=(base or None),
        user=None,  # area_owner 는 cmd_repo_add 가 local.conf identity.user= / git email 로 해소.
    )
    config_repo.cmd_repo_add(home, args)
    return None


def _console_worktree_add(home, input_fn):
    """`[w]` — repo 를 받아 cmd_worktree_add 위임.

    repo 프롬프트가 EOF/Ctrl-C 면 `_CONSOLE_ABORT` 반환(루프 우아 종료). 빈입력은 취소.
    물리 슬롯 생성 전에 repo 이름을 한 번 더 입력하는 사용자-present 확인 프롬프트를
    띄우고, 정확히 일치한 값만 CLI ``--user-ack <repo>``와 동치인 토큰으로 넘긴다.

    이 액션은 핸들러 rc 를 읽지 않는다(취소/중단 sentinel 만 반환). 핸들러가 올린 예외는
    잡지 않고 그대로 올라간다.
    """
    repo = _console_input(input_fn, "슬롯을 만들 repo 이름: ")
    if repo is _CONSOLE_ABORT:
        return _CONSOLE_ABORT
    repo = repo.strip()
    if not repo:
        print("  (repo 이름 비어 있음 — 취소)")
        return None
    confirmation = _console_input(
        input_fn,
        f"사용자 승인 확인 — 생성할 repo 이름 {repo!r}을 다시 입력: ",
    )
    if confirmation is _CONSOLE_ABORT:
        return _CONSOLE_ABORT
    if confirmation.strip() != repo:
        print("  [중단] repo 재입력이 일치하지 않아 슬롯 생성을 취소했습니다.")
        return None
    args = argparse.Namespace(repo=repo, user_ack=repo)
    config_slots.cmd_worktree_add(home, args)
    return None


def _console_update(home) -> None:
    """`[u]` — 엔진 갱신을 `config_install.cmd_update(home, [])` 로 위임 (= update_cmd verbatim).

    `[r]`/`[w]` 와 같은 방식의 얇은 래퍼 — 입력 프롬프트 없이(인자 없는 갱신) 기존 핸들러로
    위임만 한다(중복 0). 갱신은 repos/slots 기록을 안 바꿔도(엔진 파일 동기화) 호출부가
    상태를 재렌더한다(무해·일관).
    """
    config_install.cmd_update(home, [])
    return None


def run_console(
    home,
    *,
    input_fn: Callable[[str], str] = input,
) -> int:
    """대화형 콘솔 루프 — 상태 렌더 + 메뉴 + 액션 + 재렌더 (tty 전용).

    무인자 `pm-config`(tty)가 진입한다(비-tty 는 main 이 help 로 분기). 흐름:
      1. 상태 렌더(repos via areas · slots via 대여) — cmd_status/list_leases/areas 파서 재사용.
      2. 메뉴 프롬프트 → 키 1자.
      3. 액션(`[r]`·`[w]`·`[m]`·`[u]`)은 *기존 핸들러*로 위임 → 상태 재렌더.
      4. `[s]` 새로고침(재렌더만)·`[q]` 종료. (`[u]` 엔진 갱신 = cmd_update.)

    입력 견고성: 빈 입력/오타 메뉴키 → 재프롬프트(크래시 0)·`EOFError`/`KeyboardInterrupt`
    → 우아 종료(메시지 + rc 0). **메뉴 입력뿐 아니라 모든 액션 내부 프롬프트**(`[r]`·`[w]`
    의 이름/git/base/repo 입력)가 공유 `_console_input` 헬퍼를 거친다 — 어느 프롬프트서
    중단해도 액션이 `_CONSOLE_ABORT` 를 반환하고 루프가 우아 종료한다(must-fix 2·codex —
    "우아 종료/크래시 0" 보장·traceback 0·rc 0). 현재 Home을 콘솔 소유 함수에 전달하고
    실제 handler 교체 지점과 input_fn으로 시험을 격리한다.
    """
    _render_state(home)
    while True:
        print(config_models._CONSOLE_MENU)
        # 메뉴 선택도 액션 프롬프트와 *같은* 공유 헬퍼로 통일 — 중단(EOF/Ctrl-C) → 우아 종료.
        choice = _console_input(input_fn, "선택: ")
        if choice is _CONSOLE_ABORT:
            print("\n콘솔 종료.")
            return 0
        choice = choice.strip().lower()

        if choice == "q":
            print("콘솔 종료.")
            return 0
        if choice == "s":
            _render_state(home)
            continue
        if choice == "r":
            result = _console_repo_add(home, input_fn)
        elif choice == "w":
            result = _console_worktree_add(home, input_fn)
        elif choice == "m":
            # 위임 모델 안내 — 출력 전용(기록 변경 0). 입력 프롬프트가 없어 중단할 자리가 없다.
            result = config_models._console_delegate_models(home)
        elif choice == "u":
            # 엔진 갱신— 입력 프롬프트 없이 cmd_update([]) 위임 후 재렌더.
            result = _console_update(home)
        else:
            # 빈 입력/오타 메뉴키 → 재프롬프트(크래시 0). 액션 안 함·상태 재렌더 안 함.
            if choice:
                print(f"  (알 수 없는 선택 {choice!r} — r/w/m/u/s/q 중 하나)")
            continue
        # 액션 내부 프롬프트가 중단(EOF/Ctrl-C)됐으면 _CONSOLE_ABORT 를 반환 — 루프 우아 종료
        # (must-fix 2 — 메뉴뿐 아니라 액션 프롬프트 중단도 traceback 0·rc 0).
        if result is _CONSOLE_ABORT:
            print("\n콘솔 종료.")
            return 0
        # 액션 수행 후 바뀐 상태를 재렌더(입력마다 상태 변화 확인).
        _render_state(home)
