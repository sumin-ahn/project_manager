"""회귀 기록의 대상 트리 판정과 기록 일치 판정 (층: app).

대상 트리의 검증 값 해소(`app.verification`)를 회귀 기록에 잇고, 기록 일치 판정(같은 트리·HEAD·명령의
green), 슬롯별 회귀 상태 판정(핸드오프·부트스트랩이 읽는 `slot_record_state` 포함), 릴리즈 플랫폼 칸
실행과 라이브 시험 기록 판정을 소유한다. 옛 해소 함수 가운데 `_test_cmd` 는 보호 훅 해소(1-6)가 부르고,
`_resolve_check_cmd` 는 부르는 자리가 없다. 둘 다 1-9 가 지운다.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import threading
from pathlib import Path
from typing import NamedTuple

from pm_engine.app import verification
from pm_engine.domain import conf_schema, identity_args, verify_rules
from pm_engine.infra import areas_store, clock, conf_store, fs, git, lease_store, pm_paths, python_env, regression_store


def _active_slot_test_cmd(home, session: str | None = None) -> str | None:
    """활성 worktree 슬롯(lease)에 바인딩된 test_cmd (없으면 None).

    같은 repo 의 슬롯들이 서로 다른 빌드 타깃(HIL config 1/2/3·full vs a-only 등)을
    지속적으로 가질 수 있게 — `_test_cmd` 가 이를 repo areas *위* 레이어로 끼운다.

    **이 모듈은 worktree_pool 을 import 하지 않는다**.
    대신 슬롯 대여 기록 *파일*(`pm_paths.leases_file(home)` = `.local/worktree-leases.json`·worktree_pool 과
    같은 위치)을 stdlib json 으로 직접 read 한다 — areas.md 를 읽듯 데이터-결합만(모듈 결합
    아님). 슬롯 대여 기록은 worktree_pool 이 원자 교체(`fs.atomic_replace`)로 쓰므로 **락 없는
    point-read 가 일관된 상태**를 본다(쓰기 경합과 분리 — 부분쓰기된 기록을 못 본다).

    활성 슬롯 = (`session` 인자 또는 `session_name()`) == lease.session && state=="leased" 인
    첫 행 — `session` 명시는 M>1 슬롯 순회가 슬롯별 test_cmd
    를 뽑을 때 쓴다(무명시는 현행대로 `session_name()` 해소). 그 행의 test_cmd 가 비어 있지 않으면
    반환. 기록 부재/파싱실패/매칭없음/빈 test_cmd → None
    (조용한 대체 — 슬롯 레이어는 *추가 우선*이지 강제 아님·호출부가 다음 레이어로 넘어간다).
    파싱 실패를 에러로 죽이지 않는다(fail-soft — 기록 손상이 회귀해소를 깨면 안 된다).
    """
    if not pm_paths.leases_file(home).exists():
        return None
    try:
        data = json.loads(fs.read_text_shared(pm_paths.leases_file(home), encoding="utf-8"))
    except (json.JSONDecodeError, OSError):
        return None
    # 기록 손상 = fail-soft (위 docstring): 유효 JSON 이라도 dict/list 가 아니면
    # `.get`/순회가 크래시 — 회귀해소를 깨지 않게 None 으로 대체(다음 레이어).
    if not isinstance(data, dict):
        return None
    leases = data.get("leases", [])
    if not isinstance(leases, list):
        return None
    sess = session if session is not None else lease_store.session_name(home)
    for row in leases:
        if not isinstance(row, dict):
            continue
        # `and sess` 방어가드: sess 가 None(모호 M>1·미바인딩)일 때 손상 행(`session: null`·
        # `state: "leased"`)에 None==None 으로 false-match 하지 않게 한다.
        if sess and row.get("session") == sess and row.get("state") == "leased":
            cmd = row.get("test_cmd")
            return cmd or None   # 빈/None → None (이 활성 슬롯엔 바인딩 없음·다음 레이어로)
    return None


def _active_slot_path(home, session: str | None = None) -> str | None:
    """활성 worktree 슬롯(lease)의 절대 경로 (없으면 None).

    분리된 PM 홈(코드 없음)+worktree 모델에서 **PM 홈이 실행하는 코드 트리 작업**(leased ≥2 회귀
    순회·릴리즈 라이브 시험)은 활성 repo 의 worktree cwd 에서 돌아야 한다 — 이 함수가 그 경로를
    슬롯 대여 기록에서 해소한다. (회귀 기록의 대상 트리는 `regression_cmd._single_tree` 가 정한다.)

    `_active_slot_test_cmd` 와 *같은 방식*의 데이터-결합: **worktree_pool 을 import 하지 않고**
    슬롯 대여 기록 파일(`pm_paths.leases_file(home)`)을 stdlib json 으로 직접 read 한다.
    slot 식별자는 `work/` 접두를 이미 포함(`work/<repo>_<N>`)하므로 worktree_pool 의
    `slot_path()`(= `REPO / slot`)와 동일하게 import 없이 `home.root / lease["slot"]` 로 직접 구성한다.
    슬롯 대여 기록은 worktree_pool 이 atomic-replace 로 쓰므로 락 없는 point-read 가 일관된 상태를 본다.

    활성 슬롯 = (`session` 인자 또는 `session_name()`) == lease.session && state=="leased" 인
    첫 행 — `session` 명시는 M>1 슬롯 순회가 슬롯별 cwd 를 뽑을 때 쓴다. 그 행의
    `slot` 을 `home.root / slot` 절대경로로 반환. 기록 부재/파싱실패/매칭없음/빈 slot → None
    (fail-soft — 호출부가 다음 레이어 `home.root` 로 넘어간다).
    """
    if not pm_paths.leases_file(home).exists():
        return None
    try:
        data = json.loads(fs.read_text_shared(pm_paths.leases_file(home), encoding="utf-8"))
    except (json.JSONDecodeError, OSError):
        return None
    # 기록 손상 = fail-soft (_active_slot_test_cmd 와 동일 가드): 유효 JSON 이라도
    # dict/list 가 아니면 None 으로 대체(회귀해소를 깨지 않게).
    if not isinstance(data, dict):
        return None
    leases = data.get("leases", [])
    if not isinstance(leases, list):
        return None
    sess = session if session is not None else lease_store.session_name(home)
    for row in leases:
        if not isinstance(row, dict):
            continue
        # `and sess` 방어가드 — sess None 시 손상 행 false-match 방지.
        if sess and row.get("session") == sess and row.get("state") == "leased":
            slot = row.get("slot")
            if not slot:
                return None  # 빈/None slot → None (다음 레이어 `home.root` 로)
            return str(home.root / slot)
    return None


def _leased_regression_workspaces(home) -> tuple[identity_args.Workspace, ...]:
    """슬롯 대여 기록의 상태에서 회귀 대상 작업공간을 검증하고 정렬한다."""
    leases = pm_paths.leases_file(home)
    try:
        data = json.loads(fs.read_text_shared(leases, encoding="utf-8"))
    except FileNotFoundError:
        return ()
    except json.JSONDecodeError as exc:
        raise identity_args.WorkspaceResolutionError(f"회귀 작업공간 슬롯 대여 기록 JSON 손상: {leases}") from exc
    if not isinstance(data, dict) or not isinstance(data.get("leases", []), list):
        raise identity_args.WorkspaceResolutionError(f"회귀 작업공간 슬롯 대여 기록 형식 오류: {leases}")
    found = []
    seen = set()
    for row in data.get("leases", []):
        if not isinstance(row, dict):
            raise identity_args.WorkspaceResolutionError(f"회귀 작업공간 행 형식 오류: {leases}")
        if row.get("state") != "leased":
            continue
        slot = identity_args.normalize_slot_value(row.get("slot"))
        if (not isinstance(row.get("slot"), str) or not slot
                or any(identity_args.path_component_rejection(part) for part in slot.split("/"))):
            raise identity_args.WorkspaceResolutionError(f"회귀 작업공간 경로 오류: {row}")
        if slot in seen:
            raise identity_args.WorkspaceResolutionError(f"회귀 작업공간 중복: {slot}")
        seen.add(slot)
        role = row.get("role", "work")
        if role not in ("work", "readonly"):
            raise identity_args.WorkspaceResolutionError(f"회귀 작업공간 역할 오류: {row}")
        if role == "readonly":
            continue
        session, repo = row.get("session"), row.get("repo")
        if not isinstance(session, str) or not session or not isinstance(repo, str) or not repo:
            raise identity_args.WorkspaceResolutionError(f"회귀 작업공간 소유·repo 오류: {row}")
        identity_args.validate_task_name(session)
        found.append(identity_args.Workspace(slot, repo, session))
    return tuple(sorted(found, key=lambda ws: ws.slot))


def _test_cmd(home, override: str | None, session: str | None = None, *,
              workspace: identity_args.Workspace | None = None) -> str:
    """회귀에 쓸 테스트 명령을 해소한다 (per-repo + per-slot).

    우선순위:
      1. `override` (CLI `--cmd`).
      2. **활성 슬롯(lease)의 test_cmd** — worktree 슬롯 대여 기록에서 이 세션의 leased 슬롯에
         바인딩된 명령(`_active_slot_test_cmd(session)`). 같은 repo 슬롯별 빌드변형을 수용한다
         `session` 명시는 M>1 슬롯 순회가 슬롯별로
         호출할 때 쓴다(무명시는 `session_name()` 해소). 기록 부재/매칭없음/빈 값이면 다음
         레이어로 넘어간다.
      3. **등록 repo 1개의 areas.md test_cmd** — 멀티-PM 모드(areas.md 존재)에서
         `id_prefix(None)`(등록 prefix 가 정확히 1개일 때만)의 레지스트리 행에 비어 있지 않은
         `test_cmd` 가 있으면 그것. 세션 이름에서 repo 를 떼어 행을 고르지 않는다 — 슬롯별
         명령은 2층(대여 행 test_cmd)이 준다.
      4. **마지막 대체** — 위 전부 미스면 현 단일 `local.conf test.cmd`.
         없으면 실행 가능한 Python으로 `pytest tests/ -q`를 만들고 pytest-xdist를 import할 수
         있는 환경에서는 `-n auto`를 붙인다.
    """
    if override:
        return override
    slot_cmd = workspace.test_cmd if workspace is not None else _active_slot_test_cmd(home, session)
    if slot_cmd:
        return slot_cmd
    if workspace is not None:
        _header, rows = areas_store._parse_areas(home)
        matching = [row for row in rows if row.get("repo") == workspace.repo]
        if len(matching) > 1:
            raise identity_args.WorkspaceResolutionError(f"회귀 repo 명령 중복: {workspace.repo}")
        command = matching[0].get("test_cmd") if matching else None
        command = command or conf_store.local_config(home).get("test.cmd") or python_env.default_pytest_cmd()
        if not isinstance(command, str) or not command.strip():
            raise identity_args.WorkspaceResolutionError(f"회귀 명령 해소 실패: {workspace.slot}")
        return command
    prefix = areas_store.id_prefix(home, None)
    if prefix:
        row = areas_store._areas_row_for_prefix(home, prefix)
        if row and row.get("test_cmd"):
            return row["test_cmd"]
    return conf_store.local_config(home).get("test.cmd") or python_env.default_pytest_cmd()


PM_QA_RESULT_PREFIX = "PM_QA_RESULT_V1="
_PLATFORM_CELL_KEYS = {
    "name", "command", "head", "status", "rc", "collected", "ts",
}
_PLATFORM_LIVE_TEST_KEYS = {
    "head", "status", "n", "rc", "conf_anchor", "ts", "platforms",
}
# 개발 회귀 core 기록의 키 — 작업공간(슬롯 순회) 기록은 `session` 을 더한다. 키가 다르면(옛 기록의
# `scope`·`collected`·`previous_collected` 포함) 다시 측정한다.
_CORE_RECORD_KEYS = {"head", "status", "rc", "conf_anchor", "command", "ts"}


class PlatformConfigError(RuntimeError):
    """platform local.conf를 판독·검증할 수 없음 — CLI 경계에서 한 줄 fail-closed로 번역."""


def _platform_test_commands(home, cwd: str) -> tuple[tuple[str, str], ...]:
    """그 실행 트리의 선언 platform command를 공용 local.conf 읽기 함수로 해소한다."""
    try:
        values = conf_store.local_config(home, Path(cwd))
        return conf_schema.platform_test_commands(values)
    except (OSError, UnicodeError, ValueError) as exc:
        raise PlatformConfigError(str(exc)) from exc
    except RuntimeError as exc:
        # 구표기 키는 공용 로더의 RuntimeError 서브클래스다. 다른 RuntimeError까지 사용자 설정
        # 오류로 축약하면 진단을 잃으므로 정확한 클래스만 번역한다.
        if type(exc).__name__ != "LegacyConfKeyError":
            raise
        raise PlatformConfigError(str(exc)) from exc


def _platform_marker(stdout: str) -> tuple[dict | None, str | None]:
    """stdout의 exact versioned marker 하나를 파싱한다. 없거나 복수/손상이면 사유를 돌린다."""
    markers = [line for line in (stdout or "").splitlines()
               if line.startswith(PM_QA_RESULT_PREFIX)]
    if len(markers) != 1:
        return None, f"marker count={len(markers)} (exactly 1 required)"
    def reject_duplicate_members(pairs):
        payload = {}
        for key, value in pairs:
            if key in payload:
                raise ValueError(f"duplicate member: {key}")
            payload[key] = value
        return payload

    try:
        payload = json.loads(
            markers[0][len(PM_QA_RESULT_PREFIX):],
            object_pairs_hook=reject_duplicate_members,
        )
    except (json.JSONDecodeError, ValueError) as exc:
        message = exc.msg if isinstance(exc, json.JSONDecodeError) else str(exc)
        return None, f"marker JSON invalid: {message}"
    if not isinstance(payload, dict):
        return None, "marker payload is not an object"
    expected = {"platform", "head", "status", "collected"}
    if set(payload) != expected:
        return None, f"marker key set mismatch: {sorted(payload)}"
    return payload, None


def _tee_stream(stream, echo: Callable[[str], None]) -> str:
    """자식 스트림을 줄 단위로 **실시간 echo 하면서 동시에** 전체를 모아 돌려준다.

    플랫폼 칸은 결과 줄(`PM_QA_RESULT_V1=`)을 읽어야 해서 출력을 버퍼에 담아야 하는데, 캡처만 하면
    실행이 수 분 동안 **완전 무출력**으로 멈춰 있는 것처럼 보인다(실측 367s). tee 로 진행을 그대로
    흘리면서 판독용 버퍼를 유지해 둘 다 만족한다.
    스트림 미개방(None)은 빈 문자열.
    """
    if stream is None:
        return ""
    chunks: list[str] = []
    for line in stream:
        chunks.append(line)
        echo(line)
    return "".join(chunks)


def _run_regression_cmd(cmd: str, cwd: str,
                        env: dict[str, str]) -> tuple[int, str, str]:
    """플랫폼 칸 명령을 실행하고 `(rc, stdout, stderr)` 를 돌려준다 (`_run_platform_cells` 전용).

    출력을 버퍼에 담는 이유는 칸의 결과 줄(`_platform_marker`)을 읽어야 하기 때문이다. 동시에
    `_tee_stream` 으로 실시간 echo 해 가시성을 그대로 유지한다(무출력 대기 근절).

    **두 스트림을 분리해 돌려준다** — 결과 줄 판독은 **stdout 단독**이어야 한다. stderr 에 섞인 로그를
    합치면 결과 줄 판독이 오염된다. 재출력·진단은 두 스트림 모두 쓴다.
    스트림 읽기는 스레드 2개로 동시에 — 한쪽만 읽으면 파이프가 차서 자식이 멈춘다(교착).
    """
    proc = subprocess.Popen(cmd, shell=True, cwd=cwd, env=env,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            text=True, encoding="utf-8", errors="replace")
    captured: dict[str, str] = {}

    def _pump(name: str, stream, echo: Callable[[str], None]) -> None:
        captured[name] = _tee_stream(stream, echo)

    pumps = [
        threading.Thread(target=_pump, daemon=True, args=(
            "stdout", proc.stdout, lambda line: print(line, end="", flush=True))),
        threading.Thread(target=_pump, daemon=True, args=(
            "stderr", proc.stderr, lambda line: print(line, end="", flush=True,
                                                      file=sys.stderr))),
    ]
    for pump in pumps:
        pump.start()
    rc = proc.wait()
    for pump in pumps:
        pump.join()
    return rc, captured.get("stdout", ""), captured.get("stderr", "")


def _run_platform_cells(commands: tuple[tuple[str, str], ...], cwd: str,
                        expected_head: str,
                        env: dict[str, str], *, core_passed: bool,
                        head_after_core: str) -> tuple[list[dict], bool, int | str]:
    """선언 platform을 순서대로 실행하고 ordered record cell과 aggregate 판정을 돌린다."""
    cells: list[dict] = []
    aggregate_pass = core_passed and bool(expected_head) and head_after_core == expected_head
    aggregate_rc: int | str = 0
    if not aggregate_pass:
        reason = "core-red" if not core_passed else "head-drift"
        for name, command in commands:
            cells.append({
                "name": name, "command": command, "head": expected_head,
                "status": "not-run", "rc": reason, "collected": None,
                "ts": clock.now_utc(),
            })
            print(f"regression platform[{name}]: not-run (rc={reason})")
        return cells, False, reason

    for index, (name, command) in enumerate(commands):
        print(f"regression platform[{name}]: $ {command}  (cwd={cwd})")
        cell_env = {
            **env,
            "PM_QA_PLATFORM": name,
            "PM_QA_EXPECTED_HEAD": expected_head,
        }
        rc, stdout, _stderr = _run_regression_cmd(command, cwd, cell_env)
        payload, marker_problem = _platform_marker(stdout)
        host_head = git._git_head_at(cwd)
        collected = payload.get("collected") if payload is not None else None
        valid_collected = (
            isinstance(collected, int) and not isinstance(collected, bool)
            and collected > 0
        )
        passed = (
            aggregate_pass and rc == 0 and marker_problem is None
            and payload.get("platform") == name
            and payload.get("head") == expected_head
            and payload.get("status") == "pass"
            and valid_collected
            and host_head == expected_head
        )
        if passed:
            recorded_rc: int | str = 0
            status = "pass"
            note = ""
        else:
            status = "fail"
            if rc != 0:
                recorded_rc = rc
                note = f"command rc={rc}"
            elif host_head != expected_head:
                recorded_rc = "head-drift"
                note = f"host HEAD {host_head[:8] or '?'} != {expected_head[:8]}"
            elif marker_problem is not None:
                recorded_rc = "invalid-result"
                note = marker_problem
            elif payload.get("platform") != name:
                recorded_rc = "platform-mismatch"
                note = f"marker platform={payload.get('platform')!r}"
            elif payload.get("head") != expected_head:
                recorded_rc = "head-mismatch"
                note = f"marker head={payload.get('head')!r}"
            elif payload.get("status") != "pass":
                recorded_rc = "status-not-pass"
                note = f"marker status={payload.get('status')!r}"
            else:
                recorded_rc = "collection-invalid"
                note = f"marker collected={collected!r}"
            aggregate_pass = False
            aggregate_rc = recorded_rc
        cells.append({
            "name": name, "command": command,
            "head": payload.get("head") if payload is not None else "",
            "status": status, "rc": recorded_rc, "collected": collected,
            "ts": clock.now_utc(),
        })
        if passed:
            print(f"regression platform[{name}]: pass · collected {collected} "
                  f"· HEAD {expected_head[:8]} (rc=0)")
        else:
            print(f"regression platform[{name}]: {status} (rc={recorded_rc})"
                  + (f" — {note}" if note else ""))
        if not passed:
            for pending_name, pending_command in commands[index + 1:]:
                cells.append({
                    "name": pending_name, "command": pending_command,
                    "head": expected_head, "status": "not-run",
                    "rc": "previous-platform-red", "collected": None,
                    "ts": clock.now_utc(),
                })
                print(f"regression platform[{pending_name}]: not-run "
                      "(rc=previous-platform-red)")
            break
    return cells, aggregate_pass, aggregate_rc


def _platform_record_problem(data: dict, cwd: str, expected_head: str,
                             commands: tuple[tuple[str, str], ...], *,
                             session: str | None = None) -> str | None:
    """라이브 시험 기록(core snapshot + 플랫폼 칸)과 현재 선언의 exact 일치를 검증한다."""
    expected_keys = set(_PLATFORM_LIVE_TEST_KEYS)
    if session is not None or "session" in data:
        expected_keys.add("session")
    if set(data) != expected_keys:
        return "aggregate schema mismatch"
    if data.get("status") != "pass":
        return "aggregate status mismatch"
    if data.get("head") != expected_head:
        return "aggregate head mismatch"
    if (not isinstance(data.get("rc"), int) or isinstance(data.get("rc"), bool)
            or data.get("rc") != 0):
        return "aggregate rc mismatch"
    if not isinstance(data.get("ts"), str) or not data.get("ts"):
        return "aggregate timestamp missing"
    if session is not None and data.get("session") != session:
        return "aggregate session mismatch"
    if "session" in data and (
            not isinstance(data.get("session"), str) or not data.get("session")):
        return "aggregate session mismatch"
    if (not isinstance(data.get("n"), int) or isinstance(data.get("n"), bool)
            or data.get("n") != LIVE_TEST_RELEASE_PIN):
        return "live-test collection mismatch"
    if data.get("conf_anchor") != os.path.abspath(cwd):
        return "conf_anchor mismatch"
    cells = data.get("platforms")
    if not isinstance(cells, list) or len(cells) != len(commands):
        return "platform list missing/count mismatch"
    for cell, (name, command) in zip(cells, commands):
        if not isinstance(cell, dict) or set(cell) != _PLATFORM_CELL_KEYS:
            return f"platform[{name}] schema mismatch"
        collected = cell.get("collected")
        if (
            cell.get("name") != name or cell.get("command") != command
            or cell.get("head") != expected_head or cell.get("status") != "pass"
            or not isinstance(cell.get("rc"), int) or isinstance(cell.get("rc"), bool)
            or cell.get("rc") != 0
            or not isinstance(collected, int) or isinstance(collected, bool)
            or collected <= 0
            or not isinstance(cell.get("ts"), str) or not cell.get("ts")
        ):
            return f"platform[{name}] evidence mismatch/red"
    return None


class TreeVerification(NamedTuple):
    """대상 트리의 검증 판정 — `target` None 은 검증 대상 아님(PM 홈이 담은 등록 저장소 없음)."""
    target: tuple[str, str | None] | None
    resolved: verify_rules.Resolved | None


def tree_verification(home, tree: str) -> TreeVerification:
    """대상 트리 `tree` 를 저장소·슬롯에 맞추고 적용 검증 값을 해소한다.

    `VerifyTargetError`(대상 트리가 아님)와 `VerifyNotationError`(저장된 값의 표기 오류)는 호출자에게 올린다.
    """
    target = verification.tree_target(home, tree)
    if target is None:
        return TreeVerification(None, None)
    repo, slot = target
    return TreeVerification(target, verification.resolve(home, repo, slot))


def applied_command(resolved: verify_rules.Resolved | None) -> str | None:
    """적용 값이 명령 실행이면 그 명령, 아니면 None."""
    if resolved is None or resolved.value is None:
        return None
    return resolved.value.command if resolved.value.method == verify_rules.METHOD_COMMAND else None


def _core_record_stale(data: dict, tree: str, head: str, command: str, *,
                       session: str | None = None) -> str | None:
    """기록이 대상 트리 `tree`·HEAD `head`·명령 `command` 의 것이 아니면 그 사유 (같으면 None)."""
    expected_keys = set(_CORE_RECORD_KEYS) | ({"session"} if session is not None else set())
    if set(data) != expected_keys:
        return "기록 형식이 다르다(옛 기록)"
    if data.get("conf_anchor") != os.path.abspath(tree):
        return "다른 트리의 기록"
    if data.get("head") != head:
        return f"기록 {str(data.get('head'))[:8]} ≠ HEAD {head[:8]}"
    if session is not None and data.get("session") != session:
        return "다른 작업공간의 기록"
    if data.get("command") != command:
        return "검증 명령이 바뀌었다"
    if not isinstance(data.get("ts"), str) or not data.get("ts"):
        return "기록 시각 없음"
    return None


def _core_record_green(data: dict) -> bool:
    """같은 트리·HEAD·명령으로 확인된 기록이 green(pass · rc 0)인가."""
    rc = data.get("rc")
    return data.get("status") == "pass" and isinstance(rc, int) and not isinstance(rc, bool) and rc == 0


def _core_record_problem(data: dict, tree: str, head: str, command: str, *,
                         session: str | None = None) -> str | None:
    """core 기록이 대상 트리의 HEAD 에서 그 명령으로 잰 green 인지 — 아니면 사유."""
    stale = _core_record_stale(data, tree, head, command, session=session)
    if stale is not None:
        return stale
    if not _core_record_green(data):
        return f"RED (rc={data.get('rc')})"
    if git._git_head_at(tree) != head:
        return "대상 트리 HEAD 불일치"
    return None


class _SlotRegressionState(NamedTuple):
    """슬롯 회귀 상태 판정 결과 — 상태 + 기록 rc."""
    state: str                    # green | stale | red | missing
    rc: int | str | None


def _regression_slot_state(home, workspace: identity_args.Workspace, command: str) -> _SlotRegressionState:
    """작업공간 기록을 읽어 상태를 판정한다 (`'green'|'stale'|'red'|'missing'`, rc). 명령은 실행하지 않는다.

    green = 같은 트리·HEAD·명령의 pass 기록, red = 같은 트리·HEAD·명령의 fail 기록, stale = 형식·트리·HEAD·
    명령이 다른 기록, missing = 기록 없음·손상.
    """
    cwd = str(home.root / workspace.slot)
    base, mode = regression_store._resolve_regression_flag(home, cwd)
    if mode == regression_store._LG_BROKEN:
        return _SlotRegressionState("red", "broken-sidecar")
    flag = regression_store._regression_flag_for(home, workspace.session, local_dir=base.parent,
                                                  workspace=workspace.slot)
    if not flag.exists():
        return _SlotRegressionState("missing", None)
    try:
        data = json.loads(fs.read_text_shared(flag, encoding="utf-8"))
    except (json.JSONDecodeError, OSError):
        return _SlotRegressionState("missing", None)
    if not isinstance(data, dict):
        return _SlotRegressionState("missing", None)
    current_head = git._git_head_at(cwd)
    if not current_head or _core_record_stale(data, cwd, current_head, command,
                                              session=workspace.session) is not None:
        return _SlotRegressionState("stale", data.get("rc"))
    if not _core_record_green(data):
        return _SlotRegressionState("red", data.get("rc"))
    return _SlotRegressionState("green", data.get("rc"))


class SlotRecord(NamedTuple):
    """슬롯 하나의 최근 회귀 기록 판정 — 상태(green·red·stale·missing), 기록 rc, stale 사유, 지금 HEAD."""
    state: str
    rc: int | str | None
    reason: str | None
    head: str | None


_RECORD_UNREADABLE = object()


def _read_core_record(flag: Path):
    """기록 파일 하나 — 없으면 None, JSON 객체로 읽히지 않으면 `_RECORD_UNREADABLE`."""
    try:
        data = json.loads(fs.read_text_shared(flag, encoding="utf-8"))
    except FileNotFoundError:
        return None
    except (json.JSONDecodeError, UnicodeError):
        return _RECORD_UNREADABLE
    return data if isinstance(data, dict) else _RECORD_UNREADABLE


def slot_record_state(home, workspace: identity_args.Workspace, command: str) -> SlotRecord:
    """슬롯의 최근 회귀 기록을 읽어 판정한다. 명령은 실행하지 않는다(핸드오프·부트스트랩 표시용).

    기록은 두 자리에 있다 — 단일 기록(`regression run --task`·`--cwd` 가 쓴다. conf_anchor 가 이 슬롯일 때만
    이 슬롯 것)과 작업공간 기록(순회 실행이 쓴다). 둘 다 있으면 ts 가 늦은 것을 읽는다. 판정은 check 와 같은
    `_core_record_stale`·`_core_record_green` 이다. 기록 파일이 JSON 객체로 읽히지 않으면 stale(판독 실패)이다.
    """
    tree = os.path.abspath(home.root / workspace.slot)
    single_flag, mode = regression_store._resolve_regression_flag(home, tree)
    if mode == regression_store._LG_BROKEN:
        return SlotRecord("stale", None, "보호 훅 engine-root 기록 자리가 무효다", None)
    single = _read_core_record(single_flag)
    walked = _read_core_record(regression_store._regression_flag_for(
        home, workspace.session, local_dir=single_flag.parent, workspace=workspace.slot))
    if single is _RECORD_UNREADABLE or walked is _RECORD_UNREADABLE:
        return SlotRecord("stale", None, "회귀 기록 판독 실패", None)
    candidates: list[tuple[dict, str | None]] = []
    if single is not None and single.get("conf_anchor") == tree:
        candidates.append((single, None))
    if walked is not None:
        candidates.append((walked, workspace.session))
    if not candidates:
        return SlotRecord("missing", None, None, None)
    data, session = max(candidates, key=lambda item: str(item[0].get("ts") or ""))
    head = git._git_head_at(tree)
    if not head:
        return SlotRecord("stale", data.get("rc"), f"{tree} 의 HEAD 해소 실패", None)
    reason = _core_record_stale(data, tree, head, command, session=session)
    if reason is not None:
        return SlotRecord("stale", data.get("rc"), reason, head)
    return SlotRecord("green" if _core_record_green(data) else "red", data.get("rc"), None, head)


def _slot_state_label(session: str, state: str, rc: int | str | None) -> str:
    """미검증 슬롯 라벨 — `<session>=<state>(rc=N)` (rc None 이면 상태만)."""
    if rc is None:
        return f"{session}={state}"
    return f"{session}={state}(rc={rc})"


# ── 릴리즈 라이브 시험 ────────────────────────────────────────
# 라이브 LLM 검증(실 하네스 smoke)을 릴리즈(main 머지) 단일 지점으로 모은 시험.
# `live-test record` 가 `pytest -m release` 를 슬롯 cwd 해소(`_live_test_cwd`)로 실행·측정하고
# (실행=기록·손기록 없음), 보호훅이 `live-test check --rev <sha>` 로 push HEAD 가 green 인지
# 소비한다. false-green 방어를 위해 rc0 만으로는 부족하고 수집 N==pin 을 함께 요구한다
# (수집 pin·rc5 vacuous-pass 근절의 원칙을 라이브 채널로 확장).
LIVE_TEST_RELEASE_PIN = 22  # `pytest -m release` 로 돌아야 하는 라이브/사이클 케이스 수.


# ── 회귀 통과 조건 해소 (per-repo test_cmd) — 두 도구 공용 단일 사본 ─────────
#
# 회귀 통과 조건이 `pytest tests/ -q` 라는 보장은 없다. 채택자 repo 는 `go test ./...`·커스텀 CLI
# 일 수 있고 `tests/` 자체가 없을 수 있다. 해소를 areas.md **prefix** 칼럼으로만 하면 현행
# `pm-config repo add`(prefix 를 **빈 값**으로 등록 — prefix=작업 카테고리이지 repo 명이 아님)
# 로 등록한 채택자에서 `id_prefix()` 가 None 이라, 올바른 `test_cmd` 를 담은 행이 areas.md 에
# 실재하는데도 도달하지 못하고 하드코딩 pytest 로 넘어간다. 그 구성(=`repo add` 의 기본 등록
# 구성)에서 회귀는 **항상 red** 로 오판되고 핸드오프가 통째로 막힌다(→ `--no-pytest` 상시 우회
# → 진짜 red 를 놓친다).

def _active_repo_name(home) -> str | None:
    """활성 repo 명 — 등록 repo 가 정확히 1개일 때만 그것.

    `areas_store.id_prefix` 해소 체인(count-based)과 **같은 규칙**을 repo 기준으로 되풀이한다. 세션
    이름에서 repo 를 떼지 않는다. 2개 이상이면 어느 쪽인지 알 수 없으므로 None 이라 호출부가
    다음 층으로 내려간다(추측 금지).
    """
    repos = areas_store.registered_repos(home)
    if len(repos) == 1:
        return next(iter(repos))
    return None


def _areas_test_cmd_by_repo(home) -> str | None:
    """areas.md 활성 **repo** 행의 `test_cmd`. 미해소/미등록/빈 값 → None.

    prefix 칼럼이 **빈** 무prefix 구성을 위한 층이다. 행 매칭은 `_repo_base`·`_areas_git_url`
    과 같은 방식이다 — `repo` 칼럼 일치 first-match.
    """
    repo = _active_repo_name(home)
    if not repo:
        return None
    _header, rows = areas_store._parse_areas(home)
    for row in rows:
        if row.get("repo") == repo and row.get("test_cmd"):
            return row["test_cmd"]
    return None


def _resolve_check_cmd(home) -> str | None:
    """활성 회귀 통과 조건 명령(문자열)을 해소한다. 해소 예외는 전파한다.

    해소 체인 — 앞선 층이 비어 있지 않은 값을 주면 거기서 멈춘다:

      1. areas.md 활성 **prefix** 행의 `test_cmd`   (multi-repo 네임스페이스 구성)
      2. areas.md 활성 **repo** 행의 `test_cmd`     (prefix 칼럼이 빈 무prefix 구성)
      3. `local.conf` 의 `test.cmd`                 (per-clone 명시 설정)
      4. `python_env.default_pytest_cmd()` — xdist 가용 Python이면 `-n auto` 병렬 기본

    areas.md 존재 가드는 `pm_paths.areas_file`(board 루트 추종)에 위임한다 — board/ 분리 시
    areas.md 가 board/ 안(submodule)으로 옮겨가므로 legacy 위치를 보면 stale 이다. **3층은 그
    가드 밖**이다 — 채택자 진입문서가 통과 조건의 단일 진실로 선언하는 레이어라 areas.md 가 아예
    없는 구성에서도 읽혀야 한다.
    """
    if pm_paths.areas_file(home).exists():
        # 1층 — 활성 prefix 행 (multi-repo 네임스페이스).
        prefix = areas_store.id_prefix(home)
        if prefix:
            row = areas_store._areas_row_for_prefix(home, prefix)
            if row and row.get("test_cmd"):
                return row["test_cmd"]
        # 2층 — 활성 repo 행 (prefix 칼럼이 빈 무prefix 구성).
        by_repo = _areas_test_cmd_by_repo(home)
        if by_repo:
            return by_repo
    # 3층 — local.conf 명시 설정 (areas.md 부재 구성에서도 유효·가드 밖).
    conf_cmd = conf_store.local_config(home).get("test.cmd")
    if conf_cmd:
        return conf_cmd
    return python_env.default_pytest_cmd()
