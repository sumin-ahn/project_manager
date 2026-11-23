"""`board.py regression` 명령과 라이브 시험 실행 위치 (층: cli).

대상 트리의 검증 값대로 실행·기록(run)·확인(check)하고, 슬롯 여럿의 순회를 실행한다. 해소 실패는 `[중단]`
문구로 종료한다.
"""
from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path

from pm_engine.domain import identity_args, pytest_report, verify_rules
from pm_engine.infra import clock, fs, git, lease_store, pre_push_hook, regression_store
from pm_engine.app import regression, verification
from pm_engine.cli import task_args
import subprocess
from pm_engine.app import completion_check
from pm_engine.app import release
from pm_engine.app import update_plan
from pm_engine.infra import pm_paths


_NOT_A_TARGET = "regression: 검증 대상 아님(PM 홈이 담은 등록 저장소가 없다). 실행·기록하지 않는다."
_UNSET = ("regression: 검증 방법을 정하지 않았다({target}). 정하는 명령: "
          "`pm-config verify {repo} none`(검증 없음) 또는 `pm-config verify {repo} \"command: <명령>\"`.")
_UNSET_SLOT_HINT = " 이 슬롯만 정하려면 `pm-config verify {slot} <값>`."
_NO_VERIFY = "regression: 검증 없음(출처: {source}). 실행·기록하지 않는다."
_BROKEN_SIDECAR = "regression: 보호 훅 engine-root 기록 자리가 무효다. 실행·기록하지 않는다."
_SOURCE_LABEL = {verify_rules.LAYER_SLOT: "슬롯", verify_rules.LAYER_REPO: "저장소"}


def _unset_text(repo: str, slot: str | None) -> str:
    """정하지 않음 안내 — 정하는 명령 둘(저장소 대상), 대상이 슬롯이면 슬롯 대상 하나를 덧붙인다."""
    text = _UNSET.format(target=slot or repo, repo=repo)
    return text + _UNSET_SLOT_HINT.format(slot=slot) if slot else text


def _record(head: str, status: str, rc, tree: str, command: str, *, session: str | None = None) -> dict:
    """core 기록 한 건 — head·status·rc·conf_anchor·command·ts (작업공간 기록은 session 추가)."""
    record = {"head": head, "status": status, "rc": rc, "conf_anchor": tree,
              "command": command, "ts": clock.now_utc()}
    if session is not None:
        record["session"] = session
    return record


def _run_and_record(home, tree: str, command: str, flag: Path, label: str, *,
                    session: str | None = None) -> int:
    """대상 트리에서 명령을 실행하고 rc 로 green·red 를 기록한다 — 0(green) 또는 1(red).

    판정은 rc 만 본다(rc 0 만 green). 실행 중 대상 트리 HEAD 가 바뀌면 rc 와 상관없이 `head-drift` red 다.
    """
    expected_head = git._git_head_at(tree)
    if not expected_head:
        regression_store._write_regression_flag(
            flag, _record("", "fail", "head-drift", tree, command, session=session))
        print(f"{label}: 시작 HEAD 해소 실패({tree})", file=sys.stderr)
        return 1
    print(f"{label}: $ {command}  (cwd={tree})", flush=True)   # 자식 출력보다 먼저(파이프·파일 출력)
    rc = verification.run(home, tree, command)
    status, recorded_rc = ("pass" if rc == 0 else "fail"), rc
    if git._git_head_at(tree) != expected_head:
        status, recorded_rc = "fail", "head-drift"
    regression_store._write_regression_flag(
        flag, _record(expected_head, status, recorded_rc, tree, command, session=session))
    print(f"{label}: {status} (rc={recorded_rc}) @ {expected_head[:8]}")
    return 0 if status == "pass" else 1


def _workspace_commands(home, workspaces: tuple[identity_args.Workspace, ...]):
    """슬롯마다 적용 값을 실행 전에 해소한다 — (정하지 않음 안내 목록, [(작업공간, 명령 또는 None)]).

    명령 None 은 검증 없음(`none`)이다. 해소 오류는 호출자에게 올린다.
    """
    unset: list[str] = []
    planned = []
    for ws in workspaces:
        resolved = verification.resolve(home, ws.repo, ws.slot)
        if resolved.value is None:
            unset.append(_unset_text(ws.repo, ws.slot))
            continue
        planned.append((ws, regression.applied_command(resolved)))
    return unset, planned


def _workspace_label(ws: identity_args.Workspace) -> str:
    return f"{ws.session}@{ws.slot}"


def _no_verify_text(labels: list[str]) -> str:
    return f" · 검증 없음 [{', '.join(labels)}]" if labels else ""


def _regression_multi_check(home, workspaces: tuple[identity_args.Workspace, ...]) -> int:
    """순회 check — 명령 실행 슬롯이 모두 green 이면 rc 0. 정하지 않은 슬롯이 있으면 rc 1. 실행하지 않는다."""
    unset, planned = _workspace_commands(home, workspaces)
    if unset:
        for line in unset:
            print(line, file=sys.stderr)
        return 1
    not_green: list[str] = []
    no_verify: list[str] = []
    for ws, command in planned:
        if command is None:
            no_verify.append(_workspace_label(ws))
            continue
        slot_state = regression._regression_slot_state(home, ws, command)
        if slot_state.state != "green":
            not_green.append(regression._slot_state_label(_workspace_label(ws), slot_state.state, slot_state.rc))
    if not_green:
        print(f"regression(M={len(workspaces)}): 미검증 슬롯 [{', '.join(not_green)}]"
              f"{_no_verify_text(no_verify)}. `regression run` 필요.", file=sys.stderr)
        return 1
    green = [_workspace_label(ws) for ws, command in planned if command is not None]
    print(f"regression(M={len(workspaces)}): green [{', '.join(green)}]{_no_verify_text(no_verify)}")
    return 0


def _regression_multi_run(home, workspaces: tuple[identity_args.Workspace, ...]) -> int:
    """순회 run — 정하지 않은 슬롯이 있으면 아무것도 실행·기록하지 않고 rc 1.

    검증 없음 슬롯은 실행·판정하지 않고, 명령 실행 슬롯은 작업공간 기록이 green 이면 건너뛰고 아니면 실행한다.
    """
    unset, planned = _workspace_commands(home, workspaces)
    if unset:
        for line in unset:
            print(line, file=sys.stderr)
        return 1
    skipped: list[str] = []
    ran: list[str] = []
    red: list[str] = []
    no_verify: list[str] = []
    for ws, command in planned:
        label = _workspace_label(ws)
        if command is None:
            no_verify.append(label)
            continue
        if regression._regression_slot_state(home, ws, command).state == "green":
            skipped.append(label)
            continue
        ran.append(label)
        tree = os.path.abspath(home.root / ws.slot)
        base, mode = regression_store._resolve_regression_flag(home, tree)
        if mode == regression_store._LG_BROKEN:
            print(f"regression[{label}]: 보호 훅 engine-root 기록 자리가 무효다. 실행·기록하지 않는다.",
                  file=sys.stderr)
            red.append(label)
            continue
        flag = regression_store._regression_flag_for(home, ws.session, local_dir=base.parent, workspace=ws.slot)
        if _run_and_record(home, tree, command, flag, f"regression[{label}]", session=ws.session) != 0:
            red.append(label)
    summary = (f"regression(M={len(workspaces)}): skip {len(skipped)} · run {len(ran)}"
               f"{_no_verify_text(no_verify)}")
    if red:
        print(f"{summary} · RED [{', '.join(red)}]", file=sys.stderr)
        return 1
    print(f"{summary} · green")
    return 0


def _check_tree(home, tree: str, command: str) -> int:
    """같은 트리·HEAD·명령의 green 기록이면 rc 0, 아니면 rc 1. 명령을 실행하지 않는다."""
    flag, mode = regression_store._resolve_regression_flag(home, tree)
    if mode == regression_store._LG_BROKEN:
        print(_BROKEN_SIDECAR, file=sys.stderr)
        return 1
    if not flag.exists():
        print("regression: 기록 없음. `board.py regression run` 필요.", file=sys.stderr)
        return 1
    try:
        data = json.loads(fs.read_text_shared(flag, encoding="utf-8"))
    except (json.JSONDecodeError, OSError):
        data = None
    if not isinstance(data, dict):
        print("regression: stale(회귀 기록 판독 실패). 재실행 필요.", file=sys.stderr)
        return 1
    head = git._git_head_at(tree)
    if not head:
        print(f"regression: stale({tree} 의 HEAD 해소 실패). 재실행 필요.", file=sys.stderr)
        return 1
    stale = regression._core_record_stale(data, tree, head, command)
    if stale is not None:
        print(f"regression: stale({stale}). 재실행 필요.", file=sys.stderr)
        return 1
    if not regression._core_record_green(data):
        print(f"regression: RED @ {head[:8]} (rc={data.get('rc')}). push 차단.", file=sys.stderr)
        return 1
    print(f"regression: green @ {head[:8]}")
    return 0


def _single_tree(home, args: argparse.Namespace) -> str | None:
    """대상 트리 하나 — `--task` 의 슬롯, `--cwd` 의 폴더. 둘 다 없으면 None(순회 또는 PM 홈)."""
    if getattr(args, "task", None):
        tree = task_args._resolve_task_workspace_cwd(home, args)
        print(f"regression: 작업공간(task {args.task}) → {tree}")
        return tree
    # `--task` 없는 `--repo`/`--slot` 은 여기서 멈춘다.
    task_args._execution_actor_session_override(home, args)
    if getattr(args, "cwd", None) is not None:
        return os.path.abspath(args.cwd)
    return None


def cmd_regression(home, args: argparse.Namespace) -> int:
    """run = 대상 트리의 검증 방법 실행·기록, check = 같은 트리·HEAD·명령의 green 기록 확인.

    대상 트리는 `--task` 의 슬롯, `--cwd` 의 폴더, 둘 다 없으면 이 사본의 PM 홈이다. 둘 다 없고 대여 중인
    work 슬롯이 둘 이상이면 슬롯마다 자기 적용 값으로 순회한다. 검증 값이 없을 때 다른 명령으로 대신 돌지 않는다.
    """
    # 낡은 훅 거부는 어떤 실행·기록보다 앞이다.
    stale_hook = pre_push_hook._stale_pre_push_hook_refusal(home)
    if stale_hook is not None:
        print(stale_hook, file=sys.stderr)
        return 1
    tree = _single_tree(home, args)
    try:
        if tree is None:
            try:
                workspaces = regression._leased_regression_workspaces(home)
            except identity_args.WorkspaceResolutionError as exc:
                sys.exit(f"[중단] {exc}")
            if len(workspaces) >= 2:
                return (_regression_multi_run(home, workspaces) if args.action == "run"
                        else _regression_multi_check(home, workspaces))
            tree = str(home.root)
        judged = regression.tree_verification(home, tree)
    except (verification.VerifyTargetError, verify_rules.VerifyNotationError) as exc:
        print(f"[중단] {exc}", file=sys.stderr)
        return 1
    if judged.target is None:
        print(_NOT_A_TARGET)
        return 0
    repo, slot = judged.target
    if judged.resolved.value is None:
        print(_unset_text(repo, slot), file=sys.stderr)
        return 1
    command = regression.applied_command(judged.resolved)
    if command is None:
        print(_NO_VERIFY.format(source=_SOURCE_LABEL[judged.resolved.source]))
        return 0
    if args.action == "check":
        return _check_tree(home, tree, command)
    flag, mode = regression_store._resolve_regression_flag(home, tree)
    if mode == regression_store._LG_BROKEN:
        print(_BROKEN_SIDECAR, file=sys.stderr)
        return 1
    return _run_and_record(home, tree, command, flag, "regression")


def _live_test_cwd(home, override: str | None = None, session: str | None = None) -> str:
    """라이브 시험(`pytest -m release`)을 돌릴 작업 디렉토리를 해소한다.

    회귀 대상 트리(`_single_tree`)와 갈리는 이유는 실행 주체가 다르기 때문이다 — 회귀는 push 되는
    트리 자신이 자기 스위트를 돌지만, 릴리즈 라이브 시험은 **PM 홈에서 실행돼 코드가 사는 슬롯
    트리를 겨냥**한다. 그래서 슬롯 해소는 여기 남는다.

    해소 순서:
      - `override`(CLI `--cwd` — 릴리즈 readonly 슬롯 핀)가 있으면 그것,
      - 없으면 **활성 슬롯 경로**(`_active_slot_path(session)` — 슬롯 대여 기록에서 이 세션의 leased
        슬롯 worktree 경로·worktree_pool 미import·`session` 명시는 M>1 슬롯 지목용),
      - 활성 슬롯이 미해소면 **fail-loud**(`sys.exit`) — `--task <task>`/`--cwd <path>`
        명시를 안내한다.

    슬롯 하나만 쓰는 홈도 그 홈 자신이 슬롯 행이라 첫 층에서 해소된다(행의 `slot` 이 홈을
    가리킨다). 그래서 "행이 없으니 이 트리겠지"라는 `REPO` 조용한 대체를 두지 않는다 — 그
    대체는 코드가 없는 PM 홈을 라이브 시험 대상으로 만들어 broken slot 수집·false fail 을
    내던 자리다(live-test `--cwd` 우회의 근원). 모호(leased ≥2)와 미등록(행 0)은 같은 이유로
    같은 중단을 탄다.
    """
    if override:
        return override
    slot = regression._active_slot_path(home, session)
    if slot:
        return slot
    sys.exit(
        "[중단] live-test cwd 미해소 — 이 세션의 활성 슬롯을 특정할 수 없다(활성 슬롯이 "
        "여럿이거나 이 홈이 아직 슬롯 행으로 등록되지 않았다). PM 홈으로 말없이 대체하면 "
        "tests 없는 트리에서 broken slot 을 수집해 false fail 이 되므로 거부한다. "
        "`--task <task>`(폴더가 2개 이상이면 `--repo <repo> --slot <N>` 추가)로 실행하거나 "
        f"`--cwd <worktree 절대경로>` 로 직접 지정하라. {identity_args.NO_WORK_FOLDER_FIX}"
    )


def _refuse_release_for_engine_drift(home, flag: Path, cwd: str) -> int:
    """실행 엔진 사본(`home.root`)이 upstream 과 drift 상태면 fail 기록 + rc1 — 라이브 실행 **전** 조기 거부.

    판정은 `app.update_plan.drift_changes(home, home.root)` 하나뿐이다(별도 diff 재구현 없음). 판정 불능
    (`None` — upstream 미설정·URL upstream·upstream 경로 미존재·manifest 부재·engine_root 에
    local.conf 부재는 모두 같은 "upstream 미설정" 경로로 모인다)은 **거부가 아니다** — 통과 조건 부재가
    아니라 이 구성엔 적용 불가이므로 stderr 경고 1줄만 내고 기존 경로를 그대로 진행한다(upstream
    미등록 채택자의 릴리즈를 막지 않는다). fail 기록은 must-fix 기준과 **같은 기록 함수**
    (`fs.write_json_atomic`)를 쓴다(손기록 경로 신설 금지).
    """
    changes = update_plan.drift_changes(home, home.root)
    if changes is None:
        print("live-test: 경고 — 실행 엔진 사본 drift 판정 불능(upstream 미설정/URL/경로 미존재/"
              "manifest 부재) — 이 통과 조건은 이 구성에 적용되지 않는다(무차단). upstream 을 등록하려면 "
              "python3 .project_manager/tools/pm_update.py --dry-run 안내를 따르세요.",
              file=sys.stderr)
        return 0
    if not changes:
        return 0
    flag.parent.mkdir(parents=True, exist_ok=True)   # 기록 경로 보장 (must-fix 거부와 같은 규칙)
    fs.write_json_atomic(flag, {
        "head": git._git_head_at(cwd), "status": "fail", "n": 0, "rc": None,
        "ts": clock.now_utc(), "reason": release._LIVE_TEST_ENGINE_DRIFT_REASON,
    })
    shown = changes[:release._ENGINE_DRIFT_LISTED_MAX]
    items = "\n".join(f"  · {rel}" for rel in shown)
    remainder = len(changes) - len(shown)
    if remainder > 0:
        items += f"\n  … 외 {remainder}건"
    print(release._ENGINE_DRIFT_BLOCK_GUIDANCE.format(count=len(changes), items=items), file=sys.stderr)
    return 1


def _live_test_record(home, args: argparse.Namespace) -> int:
    """`pytest -m release` 를 실행·측정하고 결과를 live-test.json 에 기록한다 (실행=기록).

    슬롯 cwd 해소(`_live_test_cwd` — 활성 slot worktree)로 subprocess 실행 →
    **rc0 그리고 수집 N==pin** 일 때만 `pass @ <worktree HEAD>` 기록. rc!=0 또는 N!=pin 이면
    `fail` 기록 + rc1(사유를 드러낸다). 손기록 경로는 없다(위조/착오 차단). 기록 위치는
    push 보호훅 read 위치(`_resolve_live_test_flag` — engine-root sidecar)와 정렬해 단일 소스다
    (worktree/PM 홈 어느 board.py 로 돌려도 훅이 읽는 한 파일).

    직접 `--cwd`는 단독으로 지정하며 `--task`/`--repo`/`--slot`과 함께 쓰거나 비울 수 없다.
    `--task`(폴더가 2개 이상이면 `--repo`/`--slot` 위치 인자 추가)가 실행 위치를 고른다(M>1 홈에서
    슬롯 cwd 를 명시 — `--cwd` 절대경로 핀 우회 불요). `--task` 없는 `--repo`/`--slot` 은 실행
    명령 판정 함수가 거부한다. 무명시 + leased ≥2 는 해소 함수가 fail-loud(모호는 시끄럽게) 하며, 그
    메시지가 안내하는 `--task <task>` 가 실제로 이 subparser 에서 수용돼 dead-end 가 아니다
    (해결 방법 정직·anti-pattern 회피).
    """
    # 호출자가 준 cwd를 task 경로 주입 전에 검사한다.
    requested_cwd = getattr(args, "cwd", None)
    if requested_cwd is not None:
        if any(getattr(args, key, None) is not None for key in ("task", "repo", "slot")):
            sys.exit(
                "[중단] live-test record의 --cwd는 --task/--repo/--slot과 함께 쓸 수 없다. "
                "외부 경로 override를 허용하지 않는다. "
                "경로 핀은 --cwd <경로>만, task 작업공간은 --cwd 없이 "
                "--task <task> [--repo <repo> --slot <N>]로 실행하라."
            )
        if requested_cwd == "":
            sys.exit("[중단] live-test record의 --cwd 경로가 비어 있다. 검증할 코드 트리 경로를 지정하라.")
    # task-mode(`--task`) 실행 위치 — 특정 슬롯 worktree 절대경로를 cwd 로
    # 고정하고 드러낸다(cwd 비참여·live-test 는 고정 release cmd 라 test_cmd 는 불요).
    if getattr(args, "task", None):
        task_cwd = task_args._resolve_task_workspace_cwd(home, args)
        if getattr(args, "cwd", None) is None:
            args.cwd = task_cwd
        print(f"live-test: 작업공간(task {args.task}) → {task_cwd}")
    # `--cwd` 명시(릴리즈 readonly 슬롯 핀)면 session 해소 자체를 생략한다 —
    # `_live_test_cwd` 는 override 최우선이라 session 이 불요하다.
    _explicit_cwd = getattr(args, "cwd", None)
    live_session = (None if _explicit_cwd
                    else lease_store.session_name(home, task_args._execution_actor_session_override(home, args)))
    cwd = _live_test_cwd(home, _explicit_cwd, session=live_session)
    # 기록 위치를 push 보호훅 read 위치와 정렬(단일 소스) — **실행 전에** 해소한다. 훅과 같은
    # engine-root sidecar 해소를 공유해, worktree board.py·PM 홈 board.py 어느 쪽으로 돌려도 훅이
    # 읽는 한 파일에 기록. engine-root 무효(BROKEN)는 실행 전에 알 수 있으니, 값비싼 `pytest -m
    # release`(라이브 실행)를 헛돌리기 전에 fail-loud 로 조기 거부한다.
    flag, mode = regression_store._resolve_live_test_flag(home, cwd)
    if mode == regression_store._LG_BROKEN:
        # 보호훅은 활성(hooksPath+engine-root sidecar)인데 engine-root 가 무효(board.py 미해소)
        # → 기록 위치와 훅 read 위치가 갈릴 수 있어 pass 위장을 찍지 않고 fail-loud 거부한다
        # (false-green 백스톱). engine-root sidecar 수리 또는 `pm-config repo add` 재실행.
        print("live-test: fail — 보호훅 engine-root sidecar 무효 "
              "(hooksPath 설치됐으나 PM 홈 board.py 미해소) — 기록 위치와 훅 read 위치가 갈릴 수 "
              "있어 거부(false-green 차단). engine-root sidecar 수리 또는 "
              "`pm-config repo add` 재실행. 릴리즈 차단.", file=sys.stderr)
        return 1
    cwd = os.path.abspath(cwd)
    flag.parent.mkdir(parents=True, exist_ok=True)
    fs.write_json_atomic(flag, {"head": "", "status": "fail",
                              "n": 0, "rc": "pending", "ts": clock.now_utc()})
    # 미해소 must-fix 남은 일 — 값비싼 라이브 실행을 돌리기 **전에** 본다(BROKEN 조기 거부와 같은
    # 기준). 라운드 기록이 없는 구성(추가 리뷰어 비활성 채택자)은 무대상이라 그대로 지나간다.
    try:
        # 라운드 기록 판정과 shell 소비 표시를 같은 review_rounds.lock 아래 갱신한다. 표시 쓰기 실패는
        # 우회 경로를 현행화하지 못한 상태라 릴리즈 라이브 실행을 돌리지 않고 fail-closed 한다.
        problems = completion_check._sync_release_must_fix_marker(home, flag)
    except OSError as exc:
        print("live-test: fail — 남은 must-fix 표시를 원자 갱신할 수 없어 차단 "
              f"({type(exc).__name__}: {exc}). 기록 파일/`.local` 권한을 복구한 뒤 다시 실행하세요.",
              file=sys.stderr)
        return 1
    if problems:
        return release._refuse_release_for_must_fix(flag, cwd, problems)
    # 실행 엔진 사본 drift — must-fix 거부 직후·라이브 실행 **전**(같은 기준: 값비싼 실행을 헛돌리기
    # 전에 조기 거부). stale 사본이면 이 판정 자체가 false 가 되므로 라이브 실행보다 앞에 둔다.
    drift_rc = _refuse_release_for_engine_drift(home, flag, cwd)
    if drift_rc:
        return drift_rc
    regression_session = (
        live_session
        if live_session and len(lease_store.leased_sessions(pm_paths.leases_file(home))) >= 2
        else None
    )
    regression_data, platform_target_repo, platform_commands, problem = release._release_core_context(
        home, flag, cwd, regression_session,
    )
    start_head = git._git_head_at(cwd) if platform_commands else ""
    snapshot = {}
    cells = []
    provisional = None
    env = {**os.environ, "PYTHONUTF8": "1", "PYTHONIOENCODING": "utf-8"}
    if problem is None and platform_commands:
        if not start_head or regression_data is None:
            problem = "core evidence missing"
        else:
            problem = release._release_core_problem(
                home, regression_data, platform_target_repo, start_head, session=regression_session,
            )
            core_flag, core_mode = regression_store._resolve_regression_flag(home, platform_target_repo)
            if core_mode == regression_store._LG_BROKEN or core_flag.parent != flag.parent:
                problem = "core evidence coordinates mismatch"
        if problem is None and not Path(cwd).is_dir():
            problem = "release cwd missing"
        if problem is None:
            snapshot = {key: regression_data[key]
                        for key in ("command", "conf_anchor")}
            if "session" in regression_data:
                snapshot["session"] = regression_data["session"]
            cells, platforms_passed, platform_rc = regression._run_platform_cells(
                platform_commands, cwd, start_head, env,
                core_passed=True, head_after_core=start_head,
            )
            provisional = {"head": start_head, "status": "pass", "n": regression.LIVE_TEST_RELEASE_PIN,
                           "rc": 0, "ts": clock.now_utc(), "cwd": cwd,
                           "platforms": cells, **snapshot}
            if not platforms_passed:
                provisional.update(status="fail", n=0, rc=platform_rc)
                fs.write_json_atomic(flag, provisional)
                problem = f"platform red: {platform_rc}"
            else:
                problem = release._release_evidence_problem(home, provisional, flag, start_head)
    if problem is not None:
        if provisional is None:
            fs.write_json_atomic(flag, {"head": start_head, "status": "fail", "n": 0,
                                      "rc": problem, "ts": clock.now_utc()})
        elif provisional["status"] == "pass":
            provisional.update(status="fail", n=0, rc="evidence-drift")
            fs.write_json_atomic(flag, provisional)
        print(f"live-test: fail — {problem}. 릴리즈 차단.", file=sys.stderr)
        return 1
    print(f"live-test: $ {release.LIVE_TEST_CMD}  (cwd={cwd})")
    # 자식 pytest 인코딩을 코드로 명시(env 워크어라운드 아님) — cp949 콘솔에서도 UTF-8.
    env = {**os.environ, "PYTHONUTF8": "1", "PYTHONIOENCODING": "utf-8"}
    result = subprocess.run(release.LIVE_TEST_CMD, shell=True, cwd=cwd, env=env,
                            capture_output=True, text=True,
                            encoding="utf-8", errors="replace")
    rc = result.returncode
    output = (result.stdout or "") + (result.stderr or "")
    if output.strip():
        print(output if output.endswith("\n") else output + "\n", end="")
    n = pytest_report._live_test_ran_count(output)
    head = git._git_head_at(cwd)
    passed = (rc == 0 and n == regression.LIVE_TEST_RELEASE_PIN
              and (not platform_commands or (bool(start_head) and head == start_head)))
    status = "pass" if passed else "fail"
    flag.parent.mkdir(parents=True, exist_ok=True)
    record = {"head": head, "status": status, "n": n, "rc": rc, "ts": clock.now_utc()}
    if platform_commands:
        record.update(snapshot)
        record.update(head=start_head, cwd=cwd, platforms=cells)
        if passed:
            problem = release._release_evidence_problem(home, record, flag, start_head)
            if problem is not None:
                record.update(status="fail", rc="evidence-drift")
                passed = False
        elif head != start_head:
            record["rc"] = "head-drift"
    fs.write_json_atomic(flag, record)
    if passed:
        print(f"live-test: pass @ {head[:8] or '?'} "
              f"(release {n}/{regression.LIVE_TEST_RELEASE_PIN} green) ✓")
        return 0
    if platform_commands and head != start_head:
        reason = f"HEAD drift ({start_head[:8]} → {head[:8] or '?'})"
    elif rc != 0:
        reason = f"release red (rc={rc})"
    else:
        reason = (f"수집 {n} ≠ pin {regression.LIVE_TEST_RELEASE_PIN} — 마커 소실/wrong-cwd 의심"
                  " (수집 위장 차단)")
    print(f"live-test: fail @ {head[:8] or '?'} — {reason}. 릴리즈 차단.", file=sys.stderr)
    return 1


def cmd_live_test(home, args: argparse.Namespace) -> int:
    """record = `pytest -m release` 실행+기록 / check = push HEAD green 검증 (보호훅용)."""
    if args.action == "record":
        return _live_test_record(home, args)
    return completion_check._live_test_check(home, args)
