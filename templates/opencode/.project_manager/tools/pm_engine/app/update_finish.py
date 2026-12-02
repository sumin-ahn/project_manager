"""옛 자체 슬롯·세션 대여 기록, 슬롯 이름 브랜치, 위임 라운드 기록 파일 키, 추가 하네스 구획 표시, 검증 값, areas 자기 행의 갱신 후처리 (층: app)."""
from __future__ import annotations

from pathlib import Path
import contextlib
import datetime
import json
import os
import re
import shutil
import subprocess
import sys
from pm_engine.app import areas_registry
from pm_engine.app import board_sync
from pm_engine.domain import areas_rules
from pm_engine.domain import conf_schema
from pm_engine.domain import install_rules
from pm_engine.domain import manifest_rules, worktree_records
from pm_engine.domain import render_rules
from pm_engine.domain import verify_rules
from pm_engine.infra import areas_store
from pm_engine.infra import branch_store
from pm_engine.infra import fs
from pm_engine.infra import git
from pm_engine.infra import install_conf
from pm_engine.infra import install_receipt
from pm_engine.infra import lease_store
from pm_engine.infra import native_agent_card
from pm_engine.infra import pm_paths
from pm_engine.infra import pool_store
from pm_engine.infra import pre_push_hook
from pm_engine.infra import worktree_git
from pm_engine.infra import install_files
from pm_engine.infra import install_git
from pm_engine.infra import install_source
from pm_engine.infra import manifest_store


def fill_self_repo_row(effective_dest: Path, *, write: bool) -> None:
    """대상 홈의 areas.md 자기 행 이관 — clone 자동 등록 행 지우기, 빈 자기 행 채우기, 경로 git 칸을 origin 주소로.

    차례는 채우기 → 바꾸기 → 지우기다. 자기 행이 origin 주소가 된 뒤 지워야 같은 갱신 한 번에 이 홈을 가리키는 행이
    하나로 남는다. 셋 다 board_lock 안에서 쓰고 board git 반영 길은 다른 areas 이관과 같다.
    """
    home = pm_paths.home_at(Path(effective_dest))
    filled = areas_registry.fill_self_repo_row(home, write=write)
    if filled is not None:
        if write:
            print(f"  ✓ areas.md 자기 행 git·base 기록: {filled}")
        else:
            print(f"[dry-run] areas.md 자기 행 git·base 기록 예정: {filled}")
    replaced = areas_registry.self_row_path_to_origin(home, write=write)
    if replaced is not None:
        if write:
            print(f"  ✓ areas.md 자기 행 git 칸을 이 홈의 경로에서 origin 주소로 바꿨다: {replaced}")
        else:
            print(f"[dry-run] areas.md 자기 행 git 칸을 이 홈의 경로에서 origin 주소로 바꿀 예정: {replaced}")
    dropped = areas_registry.drop_clone_rows(home, write=write)
    if dropped:
        if write:
            print(f"  ✓ areas.md 에서 같은 저장소를 가리키는 clone 자동 등록 행을 지웠다: {', '.join(dropped)}")
        else:
            print(f"[dry-run] areas.md 에서 같은 저장소를 가리키는 clone 자동 등록 행을 지울 예정: {', '.join(dropped)}")


def drop_self_lease_rows(effective_dest: Path, *, write: bool) -> int:
    """갱신 반영 끝에 1회 — 대여 기록에서 **PM 홈 자신을 가리키던 행**(`slot="."`)을 지운다.

    옛 엔진은 홈 자신을 첫 슬롯 행으로 등재했다. 그 행은 작업 폴더가 아니라 홈이라,
    관리자 화면·슬롯 목록에 작업 폴더 `.` 로 보이고 소비자마다 예외 분기를 갖게 했다. 그
    경로를 폐기하면서 이미 박힌 행도 함께 지운다 — 옛 값을 남기지 않는다.

    지울 행이 없으면 대여 기록을 **읽기만** 한다(멱등 — 재실행이 byte 를 바꾸지 않는다).
    `write=False`(dry-run)면 판정만 한다. 반환값은 지운(지울) 행 수다.

    읽기·판정·쓰기 전부를 dest 의 `worktree-leases.lock` 배타락 안에서 한다 —
    엔진(`pool_store._lease_lock`)이 선언한 "대여 기록의 모든 read-modify-write 는 이 한
    구간" 계약과 같은 직렬화 구간이다. 쓰기도 엔진과 같이 tmp → 원자 교체를 지난다.
    """
    records = (Path(effective_dest) / ".project_manager" / ".local"
              / "worktree-leases.json")
    if not records.is_file():
        return 0
    with pool_store._lease_lock(pm_paths.home_at(Path(effective_dest))):
        data = json.loads(fs.read_text_shared(records, encoding="utf-8"))
        leases = data.get("leases") or []
        kept = [row for row in leases if row.get("slot") != "."]
        dropped = len(leases) - len(kept)
        if dropped == 0:
            return 0
        prefix = "[dry-run] " if not write else "  ✓ "
        print(f"{prefix}작업 폴더 목록에서 PM 홈 자신 행 {dropped}개 제거"
              f"{' 예정' if not write else ''} — 홈은 작업 폴더가 아니다.")
        if write:
            data["leases"] = kept
            tmp = records.with_suffix(".json.tmp")
            tmp.write_text(
                json.dumps(data, ensure_ascii=False, indent=2) + "\n",
                encoding="utf-8", newline="\n",
            )
            fs.atomic_replace(tmp, records)
    return dropped


# 옛 슬롯 모드가 대여 행 `session` 에 적던 표기(`<repo>_<N>`). 값 술어의 주인은
# `identity_args._SLOT_KEY_RE` 이고, 이 갱신기는 dest 형제 사본을 로드하지 않는 self-contained
# 대여 기록 수술이라(`drop_self_lease_rows` 와 같은 관례) 패턴만 같은 모양으로 들고 있다. task 이름은 이
# 패턴을 예약어로 거부당하므로(`identity_args.validate_task_name`) 두 집합은 겹치지 않는다.
_LEGACY_SLOT_SESSION_RE = re.compile(r"^[A-Za-z0-9][^\s()/\\]*_[1-9]\d*$")


def idle_legacy_slot_session_rows(effective_dest: Path, *, write: bool) -> int:
    """갱신 반영 끝에 1회 — `session` 이 옛 슬롯 표기(`<repo>_<N>`)인 대여 행을 idle 로 옮긴다.

    세션 정체성이 task 하나로 좁혀지면서 슬롯을 점유 주체로 적던 경로가 사라졌다. 그 표기로
    남은 대여 행은 어느 task 의 것도 아닌데, 부트스트랩·핸드오프의 정체성 해소(cwd→lease 행)가
    그 행을 집으면 예약 패턴이라 task 이름 검증에서 거부당해 세션이 그 폴더에서 진입하지
    못한다. 표기를 바꾼 것은 갱신이지 채택자가 아니므로 **바꾼 쪽이 옮긴다**.

    옮기는 것은 점유 표시뿐이다 — 작업 폴더도 그 안의 작업도 건드리지 않는다. `state="idle"`
    + `session=""` 는 엔진 반납 기록(`release`)과 같은 값이라, 다음 `alloc` 이 그 폴더를 그대로
    다시 빌려준다.

    옮길 행이 없으면 대여 기록을 **읽기만** 한다(멱등 — 재실행이 byte 를 바꾸지 않는다).
    `write=False`(dry-run)면 판정만 한다. 반환값은 옮긴(옮길) 행 수다. 락·원자 교체 계약은
    `drop_self_lease_rows` 와 같다.
    """
    records = (Path(effective_dest) / ".project_manager" / ".local"
              / "worktree-leases.json")
    if not records.is_file():
        return 0
    with pool_store._lease_lock(pm_paths.home_at(Path(effective_dest))):
        data = json.loads(fs.read_text_shared(records, encoding="utf-8"))
        leases = data.get("leases") or []
        moved: list[str] = []
        for row in leases:
            if not isinstance(row, dict) or row.get("state") != "leased":
                continue
            session = row.get("session")
            if not isinstance(session, str):
                continue
            if _LEGACY_SLOT_SESSION_RE.fullmatch(session) is None:
                continue
            moved.append(str(row.get("slot") or session))
            if write:
                row["state"] = "idle"
                row["session"] = ""
        if not moved:
            return 0
        prefix = "[dry-run] " if not write else "  ✓ "
        print(f"{prefix}옛 슬롯 표기로 잡혀 있던 작업 폴더 {len(moved)}개를 반납 상태로 이동"
              f"{' 예정' if not write else ''} — 세션 정체성은 이제 task 하나다"
              "(폴더와 그 안의 작업은 그대로).")
        for slot in moved:
            print(f"  {slot}")
        if write:
            tmp = records.with_suffix(".json.tmp")
            tmp.write_text(
                json.dumps(data, ensure_ascii=False, indent=2) + "\n",
                encoding="utf-8", newline="\n",
            )
            fs.atomic_replace(tmp, records)
    return len(moved)


def drop_slot_name_branches(effective_dest: Path, *, write: bool) -> int:
    """갱신 반영 끝에 1회 — 옛 엔진이 슬롯마다 만들던 슬롯 이름 브랜치(`<repo>_<N>`)를 판정해 지운다.

    옛 `create_slot` 은 슬롯과 같은 이름의 브랜치를 만들었고, 슬롯을 작업 브랜치로 옮긴 뒤 제거하면
    그 브랜치와 `branch.<repo>_<N>.*` 설정이 공용 저장소에 남았다. 새 슬롯은 브랜치 없이 만들어지므로
    남은 브랜치를 바꾼 쪽(갱신)이 정리한다.

    후보는 `.repos/<repo>.git` 마다 이름이 `<repo>_<숫자>` 와 정확히 맞고 어느 작업 폴더도 체크아웃하지
    않은 브랜치다. 판정은 슬롯 제거와 같은 `branch_store.delete_branch_by_rule` 이다(승인값 없음 —
    합쳐지지 않은 커밋이 있거나 부모 기록이 없는 브랜치는 그 규칙이 보존한다·보존 기록은 쓰지 않는다).
    판정마다 한 줄을 출력한다. `write=False`(dry-run)면 후보 이름만 알리고 git 에 쓰지 않는다.
    반환값은 지운 브랜치 수(dry-run 은 후보 수)다. git 조회 실패와 `BranchParentError` 는 올린다.
    """
    home = pm_paths.home_at(Path(effective_dest))
    total = 0
    for repo, bare in worktree_git._discover_bares(home):
        runner = worktree_git._real_git_runner(bare)
        rc, out = runner(["for-each-ref", "--format=%(refname:short)", f"refs/heads/{repo}_*"])
        if rc != 0:
            raise RuntimeError(f"`git -C {bare} for-each-ref` 실패 (rc={rc}): {str(out).strip()[:200]}")
        name_re = re.compile(rf"^{re.escape(repo)}_[1-9][0-9]*$")
        names = [line.strip() for line in str(out).splitlines() if name_re.fullmatch(line.strip())]
        if not names:
            continue
        rc, out = runner(["worktree", "list", "--porcelain"])
        if rc != 0:
            raise RuntimeError(f"`git -C {bare} worktree list` 실패 (rc={rc}): {str(out).strip()[:200]}")
        checked_out = {w.branch for w in worktree_git._parse_worktree_porcelain(home, out) if w.branch}
        candidates = [name for name in names if name not in checked_out]
        if not write:
            if candidates:
                print(f"[dry-run] 슬롯 이름 브랜치 판정 예정 ({repo}): {', '.join(candidates)}")
            total += len(candidates)
            continue
        for name in candidates:
            deletion = branch_store.delete_branch_by_rule(home, name, repo=repo, git_runner=runner)
            print(f"  슬롯 이름 브랜치 정리 ({repo}): {deletion.summary()}")
            if deletion.action == worktree_records.BRANCH_DELETED:
                total += 1
    return total


# 경로·키 글자를 여기 직접 둔다. 이 갱신기는 dest 의 다른 엔진 사본을 불러오지 않는다
# (`drop_self_lease_rows` 와 같은 관례).
_DELEGATE_ROUNDS_REL = Path(".project_manager") / ".local" / "delegate-rounds.jsonl"
_OLD_COLLECTED_KEY_TOKEN = '"harvested_at":'
_NEW_COLLECTED_KEY_TOKEN = '"collected_at":'


def rename_delegate_round_collected_key(effective_dest: Path, *, write: bool) -> int:
    """위임 라운드 기록 파일 행의 키 harvested_at 을 collected_at 으로 옮긴다(갱신 끝에 한 번).

    키 이름을 바꾼 갱신이 디스크에 남은 옛 키를 직접 옮긴다. 엔진은 옛 키 행을 읽지 않는다.
    줄마다 글자 "harvested_at": 를 바꾼다. JSON 문자열 안의 따옴표는 이스케이프되므로 이 글자는
    키 자리에만 나오고, 읽을 수 없는 행과 나머지 바이트는 그대로 남는다. 같은 폴더 임시 파일에
    원래 권한을 옮긴 뒤 원자 교체한다. 옮길 행이 없으면 읽기만 하고, write=False 면 출력만 한다.
    기록 파일 덧붙이기에는 잠금이 없으므로 다른 세션의 위임 명령이 돌지 않을 때 갱신한다는 전제다.
    돌려주는 값은 옮긴(dry-run 은 옮길) 행 수다.
    """
    records = Path(effective_dest) / _DELEGATE_ROUNDS_REL
    if not records.is_file():
        return 0
    lines = fs.read_text_shared(records, encoding="utf-8", newline="").splitlines(keepends=True)
    moved = sum(1 for line in lines if _OLD_COLLECTED_KEY_TOKEN in line)
    if moved == 0:
        return 0
    prefix = "[dry-run] " if not write else "  ✓ "
    print(f"{prefix}위임 라운드 기록 파일의 행 {moved}개에서 키 harvested_at 을 collected_at 으로 이동"
          f"{' 예정' if not write else ''}(키 이름을 바꾼 갱신이 함께 옮긴다).")
    if write:
        tmp = records.with_name(records.name + ".tmp")
        tmp.write_text(
            "".join(line.replace(_OLD_COLLECTED_KEY_TOKEN, _NEW_COLLECTED_KEY_TOKEN) for line in lines),
            encoding="utf-8", newline="",
        )
        shutil.copymode(records, tmp)
        fs.atomic_replace(tmp, records)
    return moved


# 채택자 engine.manifest 에 적힌 옛 추가 하네스 구획 표시 → 새 표시. 이미 디스크에 쓰인 바이트다.
# pm:data-literal:begin
_OLD_ADDED_HARNESS_MARKERS = {
    "# >>> pm add-harness guest @render (local·pm_update-preserved) >>>": manifest_rules._ADDED_HARNESS_MANIFEST_BEGIN,
    "# >>> pm add-harness guest @render (local·pm_update-preserved·T-0456) >>>": manifest_rules._ADDED_HARNESS_MANIFEST_BEGIN,
    "# <<< pm add-harness guest @render (local) <<<": manifest_rules._ADDED_HARNESS_MANIFEST_END,
}
# pm:data-literal:end


def rename_added_harness_markers(effective_dest: Path, *, write: bool) -> int:
    """engine.manifest 의 옛 추가 하네스 구획 표시를 새 표시로 옮긴다(갱신의 옛 표기 이관 자리 update_cmd._main 에서 상류 해소·계획 전에 한 번).

    표시를 바꾼 갱신이 디스크에 남은 옛 표시를 직접 옮긴다. 엔진은 새 표시만 읽으므로 계획·적용이
    구획을 읽기 전에 옮겨야 구획이 남는다. 앞뒤 공백을 뺀 줄이 옛 표시와 같은 줄만 바꾸고 줄 끝
    개행과 나머지 줄은 그대로 둔다. 같은 폴더 임시 파일에 원래 권한을 옮긴 뒤 원자 교체한다.
    옮길 줄이 없으면 읽기만 하고, write=False 면 출력만 한다. 돌려주는 값은 옮긴(dry-run 은 옮길)
    줄 수다.
    """
    manifest = Path(effective_dest) / ".project_manager" / "engine.manifest"
    if not manifest.is_file():
        return 0
    lines = fs.read_text_shared(manifest, encoding="utf-8", newline="").splitlines(keepends=True)
    renamed: list[str] = []
    moved = 0
    for line in lines:
        body = line.rstrip("\r\n")
        new_marker = _OLD_ADDED_HARNESS_MARKERS.get(body.strip())
        if new_marker is None:
            renamed.append(line)
            continue
        renamed.append(new_marker + line[len(body):])
        moved += 1
    if moved == 0:
        return 0
    prefix = "[dry-run] " if not write else "  ✓ "
    print(f"{prefix}engine.manifest 의 추가 하네스 구획 표시 {moved}줄을 새 글자로 이동"
          f"{' 예정' if not write else ''}(표시를 바꾼 갱신이 함께 옮긴다).")
    if write:
        tmp = manifest.with_name(manifest.name + ".tmp")
        tmp.write_text("".join(renamed), encoding="utf-8", newline="")
        shutil.copymode(manifest, tmp)
        fs.atomic_replace(tmp, manifest)
    return moved


# 옛 검증 값의 자리. 옛 이름을 읽는 코드는 아래 옮기기 함수들뿐이다(새 엔진의 다른 경로는 이 이름을 모른다).
# local.conf 키는 앞 이름이 이긴다(옛 갱신기가 옛 키를 앞 이름으로 바꾸던 규칙과 같다).
_OLD_VERIFY_CONF_KEYS = ("test.cmd", "test_cmd")
# 옛 판의 areas.md 정식 열 순서. 머리보다 칸이 많은 행은 옛 판에서 이 순서로 읽혔다.
_OLD_AREAS_COLUMNS = ("repo", "prefix", "git", "test_cmd", "owner", "base", "protected", "area_owner")
_OLD_AREAS_VERIFY_COLUMN = "test_cmd"
_OLD_LEASE_VERIFY_FIELD = "test_cmd"
_QUARANTINE_REL = Path(".project_manager") / "quarantine.txt"
_VERIFY_MIGRATION_COMMIT_MESSAGE = "areas 검증 값 옮기기"
# 옛 엔진이 설치 때 local.conf 에 써 넣은 시험 명령의 모양 — `board.py init` 의 `pytest -q`(v1.7.9 까지),
# 설치의 `<파이썬> -m pytest tests/ -q`(v1.7.10 부터 pytest-xdist 가 있으면 ` -n auto`). `<파이썬>` 은 설치가
# 감지한 `python3`·`python`·`py` 다. 엔진이 고른 값이라 검증 방법으로 옮기지 않고 안내만 한다(사용자가 같은
# 글자를 직접 적었어도 가리지 못하므로 같게 다룬다).
_OLD_INSTALLED_COMMAND_RE = re.compile(r"pytest -q|(?:python3|python|py) -m pytest tests/ -q(?: -n auto)?")


def _command_text(command: str) -> str:
    """옛 시험 명령 → 새 검증 값 글(`command: <명령>`)."""
    return verify_rules.render(verify_rules.VerifyValue(verify_rules.METHOD_COMMAND, command.strip()))


def _line_body(line: str) -> tuple[str, str]:
    """한 줄 → (본문, 줄 끝). 줄 끝은 CRLF·LF·없음 그대로."""
    if line.endswith("\r\n"):
        return line[:-2], "\r\n"
    if line.endswith("\n"):
        return line[:-1], "\n"
    return line, ""


def _areas_table_line(cells: list[str], newline: str) -> str:
    return "| " + " | ".join(cells) + " |" + newline


def _areas_header_cells(text: str) -> list[str] | None:
    """areas.md 글의 머리 칸(소문자). 표가 없으면 None."""
    for line in text.splitlines():
        cells = areas_rules._split_areas_row(line)
        if cells is not None:
            return [cell.lower() for cell in cells]
    return None


def _canonical_areas_text(text: str) -> str | None:
    """옛 머리 areas.md 글을 정식 열 순서 머리로 다시 쓴 글. 이미 정식 머리이거나 표가 없으면 None.

    행은 옛 판의 읽기 규칙으로 읽는다. 머리 이름으로 읽되 머리보다 칸이 많은 행은 옛 정식 순서
    (`_OLD_AREAS_COLUMNS`)로 읽는다. 정식 열에 없는 머리 열(예 `area`)은 정식 열 뒤에 원래 순서로
    남긴다. `verify` 칸은 이미 값이 있으면 그 값, 없으면 옛 `test_cmd` 값을 `command: <값>` 으로 둔다.
    줄 끝은 줄마다 지키고 표 밖 줄은 그대로 둔다. 옛 정식 열보다 칸이 많은 행은 옛 판도 읽지 못한
    행이라 쓰기 전에 `ValueError` 로 멈춘다.
    """
    header = _areas_header_cells(text)
    canonical = list(areas_rules._AREAS_COLUMNS)
    if header is None or header[:len(canonical)] == canonical:
        return None
    new_header = canonical + [column for column in header
                              if column not in canonical and column != _OLD_AREAS_VERIFY_COLUMN]
    out: list[str] = []
    header_seen = False
    separator_done = False
    for line in text.splitlines(keepends=True):
        body, newline = _line_body(line)
        cells = areas_rules._split_areas_row(body)
        if cells is None:
            if header_seen and not separator_done and areas_rules._AREAS_SEP_RE.match(body.strip()):
                out.append("|" + "|".join("---" for _ in new_header) + "|" + newline)
                separator_done = True
            else:
                out.append(line)
            continue
        if not header_seen:
            header_seen = True
            out.append(_areas_table_line(new_header, newline))
            continue
        if len(cells) > len(header):
            if len(cells) > len(_OLD_AREAS_COLUMNS):
                raise ValueError(
                    f"areas.md 행의 칸이 {len(cells)}개라 옛 열 순서({len(_OLD_AREAS_COLUMNS)}칸)로 읽을 수 없다: "
                    f"{body.strip()!r}. 그 행을 고친 뒤 갱신을 다시 실행하라. areas.md 는 바꾸지 않았다.")
            row = dict(zip(_OLD_AREAS_COLUMNS, cells))
        else:
            row = {header[index]: (cells[index] if index < len(cells) else "")
                   for index in range(len(header))}
        old_command = (row.get(_OLD_AREAS_VERIFY_COLUMN) or "").strip()
        if not (row.get("verify") or "").strip():
            row["verify"] = _command_text(old_command) if old_command else ""
        out.append(_areas_table_line([row.get(column, "") for column in new_header], newline))
    return "".join(out)


def _fill_areas_verify(text: str, command: str, *,
                       header_moved: bool) -> tuple[str, list[str], list[tuple[str, str]]]:
    """정식 머리 areas.md 글에서 `repo` 칸이 찬 행의 빈 `verify` 칸을 `command` 로 채운다.

    돌려주는 값은 (새 글, 채운 저장소, 값이 다른 저장소와 그 칸 값). 이 갱신이 머리를 옮겼으면 찬 칸은
    옛 칸 값이라 알리지 않는다(머리가 이미 정식이면 다른 clone 이 먼저 옮긴 값이다).
    """
    header = _areas_header_cells(text) or []
    verify_index = header.index("verify")
    filled: list[str] = []
    differing: list[tuple[str, str]] = []
    out: list[str] = []
    header_seen = False
    for line in text.splitlines(keepends=True):
        body, newline = _line_body(line)
        cells = areas_rules._split_areas_row(body)
        if cells is None:
            out.append(line)
            continue
        if not header_seen:
            header_seen = True
            out.append(line)
            continue
        row = areas_rules._areas_row_dict(header, cells)
        repo = row.get("repo") or ""
        cell = (row.get("verify") or "").strip()
        if not repo or (cell and (cell == command or header_moved)):
            out.append(line)
            continue
        if cell:
            differing.append((repo, cell))
            out.append(line)
            continue
        while len(cells) <= verify_index:
            cells.append("")
        cells[verify_index] = command
        filled.append(repo)
        out.append(_areas_table_line(cells, newline))
    return "".join(out), filled, differing


def _write_areas_atomic(path: Path, text: str) -> None:
    """areas.md 를 같은 폴더 임시 파일 뒤 원자 교체로 쓴다(줄 끝 그대로)."""
    tmp = path.with_suffix(path.suffix + ".tmp")
    try:
        with tmp.open("w", encoding="utf-8", newline="") as fh:
            fh.write(text)
        fs.atomic_replace(tmp, path)
    finally:
        tmp.unlink(missing_ok=True)


def _read_areas_text(path: Path) -> str:
    if not path.is_file():
        return ""
    with fs.open_shared(path, binary=False, encoding="utf-8", newline="") as fh:
        return fh.read()


def _has_repo_row(text: str) -> bool:
    """areas.md 글에 `repo` 칸이 찬 행이 있는가."""
    header = _areas_header_cells(text)
    if header is None:
        return False
    rows = [cells for cells in map(areas_rules._split_areas_row, text.splitlines()) if cells is not None]
    return any(areas_rules._areas_row_dict(header, cells).get("repo") for cells in rows[1:])


def _with_self_row(text: str, row: list[str]) -> str:
    """areas.md 글에 자기 행을 붙인 글. 파일이 없으면 새 파일 글, 표가 없으면 표 밖 줄 뒤에 정식 머리·구분선을 둔다."""
    if not text:
        text = areas_store._areas_new_file_text()
    newline = "\r\n" if "\r\n" in text else "\n"
    if not text.endswith("\n"):
        text += newline
    if _areas_header_cells(text) is None:
        text += areas_store._areas_header_line() + newline + areas_store._areas_separator_line() + newline
    return text + _areas_table_line(row, newline)


def _self_row_name_problem(home) -> str | None:
    """자기 행을 등록해야 하는데 폴더 이름을 칸에 쓸 수 없으면 안내 한 줄, 아니면 None.

    판정은 `board.py init` 과 같은 문자 목록(`areas_rules._AREAS_CELL_BREAKERS`)이다.
    """
    text = _read_areas_text(pm_paths.areas_file(home))
    if _has_repo_row(_canonical_areas_text(text) or text):
        return None
    name = home.root.name
    if name and not any(ch in name for ch in areas_rules._AREAS_CELL_BREAKERS):
        return None
    return (f"[중단] areas.md 에 등록할 자기 행 이름을 폴더 이름 {name!r} 에서 만들 수 없다(빈 이름이거나 표를 "
            "깨는 문자). `board.py init --repo <repo>` 로 행을 먼저 등록한 뒤 갱신을 다시 실행하라. "
            "옮기기는 아무것도 바꾸지 않았다(엔진 파일은 이미 새 판이다).")


def _migrate_areas_verify(home, conf_value: str | None, *, write: bool) -> list[str]:
    """areas.md 의 옛 머리·자기 행·빈 `verify` 칸을 옮기고 출력할 줄을 돌려준다(2·3·4~7번).

    새 글은 쓰기와 dry-run 이 같은 코드로 만들고, 쓰기는 끝의 원자 교체 한 번이다.
    """
    lead = "  ✓ " if write else "[dry-run] "
    tail = "" if write else " 예정"
    path = pm_paths.areas_file(home)
    lines: list[str] = []
    with fs.board_lock(home) if write else contextlib.nullcontext():
        original = _read_areas_text(path)
        moved = _canonical_areas_text(original)
        work = moved if moved is not None else original
        if moved is not None:
            lines.append(f"{lead}areas.md 머리를 정식 열 순서로 옮김{tail} (test_cmd → verify)")
        if not _has_repo_row(work):
            coordinates = areas_registry.self_repo_coordinates(home)
            git, base = coordinates or ("", "")
            work = _with_self_row(work, [home.root.name, "", git, "", "", base, "",
                                         lease_store.user_name(home, None) or ""])
            lines.append(f"{lead}areas.md 자기 행 등록{tail}: repo={home.root.name} | "
                         f"git={git or '(없음)'} | base={base or '(없음)'}")
            if coordinates is None:
                print(areas_rules._SELF_COORDINATES_UNKNOWN, file=sys.stderr)
        if conf_value is not None:
            conf_command = _command_text(conf_value)
            filled_text, filled, differing = _fill_areas_verify(work, conf_command, header_moved=moved is not None)
            if _OLD_INSTALLED_COMMAND_RE.fullmatch(conf_value):
                lines.append(
                    f"  ⚠ 이 clone 의 local.conf 시험 명령 {conf_value!r} 은 옛 엔진이 설치 때 써 넣은 모양이라 "
                    f"검증 방법으로 옮기지 않는다. 정하지 않은 저장소: {', '.join(filled) or '없음'}. 정하는 명령: "
                    f"`pm-config verify <저장소> \"{conf_command}\"` 또는 `pm-config verify <저장소> none`")
            else:
                work = filled_text
                if filled:
                    lines.append(f"{lead}local.conf 검증 명령을 저장소 칸으로 옮김{tail}: {', '.join(filled)}")
                for repo, cell in differing:
                    lines.append(
                        f"  ⚠ 저장소 {repo} 의 검증 값 {cell!r} 이 이 clone 의 local.conf 값 {conf_value!r} 과 "
                        "다르다. local.conf 값은 지운다. 이 clone 의 슬롯에서 쓰려면 "
                        f"`pm-config verify work/{repo}_<N> \"{conf_command}\"`")
        changed = work != original
        if write and changed:
            _write_areas_atomic(path, work)
    if write and changed:
        # board_lock 밖에서 부른다(락 순서: board_git_lock → board_lock). inline board 는 무동작.
        board_sync._board_git_sync_best_effort(home, _VERIFY_MIGRATION_COMMIT_MESSAGE, (path,))
    return lines


def _old_conf_verify(conf_path: Path) -> tuple[list[str], str | None]:
    """local.conf 의 옛 검증 키 → (있는 키, 값). 빈 값은 값 없음(None)이다."""
    if not conf_path.is_file():
        return [], None
    values = conf_schema.parse(fs.read_text_shared(conf_path, encoding="utf-8"))
    present = [key for key in _OLD_VERIFY_CONF_KEYS if key in values]
    value = next((values[key].strip() for key in present), "")
    return present, (value or None)


def _lease_rows_with_old_verify(records: Path) -> list[dict]:
    """대여 기록에서 옛 `test_cmd` 필드가 있는 행. 값이 슬롯 검증 값으로 옮길 수 없으면 예외를 올린다."""
    if not records.is_file():
        return []
    data = json.loads(fs.read_text_shared(records, encoding="utf-8"))
    rows = [row for row in data.get("leases") or []
            if isinstance(row, dict) and _OLD_LEASE_VERIFY_FIELD in row]
    for row in rows:
        old = row.get(_OLD_LEASE_VERIFY_FIELD)
        if isinstance(old, str) and old.strip():
            verify_rules.parse(_command_text(old), layer=verify_rules.LAYER_SLOT)
    return rows


def _migrate_lease_verify(home, records: Path) -> None:
    """대여 행의 `test_cmd` 를 `verify` 로 옮긴다(9·9'·10번). 락과 원자 교체는 `drop_self_lease_rows` 와 같다."""
    with pool_store._lease_lock(home):
        data = json.loads(fs.read_text_shared(records, encoding="utf-8"))
        for row in data.get("leases") or []:
            if not isinstance(row, dict) or _OLD_LEASE_VERIFY_FIELD not in row:
                continue
            old = row.pop(_OLD_LEASE_VERIFY_FIELD)
            if isinstance(old, str) and old.strip() and not row.get("verify"):
                row["verify"] = _command_text(old)
        tmp = records.with_suffix(".json.tmp")
        tmp.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8", newline="\n")
        fs.atomic_replace(tmp, records)


def _quarantine_entry_count(effective_dest: Path) -> int:
    """설치에 남은 옛 격리 목록의 항목 수(주석·빈 줄 제외). 파일이 없으면 0.

    항목 수만 쓰므로 바이트로 센다 — 엔진이 더 읽지 않는 파일의 인코딩을 따지지 않는다.
    """
    path = Path(effective_dest) / _QUARANTINE_REL
    if not path.is_file():
        return 0
    return sum(1 for line in fs.read_bytes_shared(path).splitlines()
               if line.strip() and not line.strip().startswith(b"#"))


def migrate_verify_settings(effective_dest: Path, *, write: bool) -> bool:
    """옛 검증 값을 새 자리로 옮긴다(갱신 끝에 한 번, `fill_self_repo_row` 앞).

    옛 자리는 local.conf 의 `test.cmd`(옛 키 `test_cmd`), areas.md 의 `test_cmd` 열과 옛 머리, 대여 행의
    `test_cmd` 다. 새 자리는 areas.md 정식 머리의 `verify` 칸과 대여 행 `verify` 다. 차례는 검사 →
    areas.md(머리 다시 쓰기, 저장소 행이 없으면 자기 행 등록, 빈 `verify` 칸 채우기, board git 반영) →
    local.conf 옛 키 지우기 → 대여 행 → 옛 격리 목록 알림 → PM 홈 pre-push 훅 다시 쓰기다.

    검사는 쓰기 전에 끝난다. local.conf 값이 저장소 검증 값이 될 수 없으면(`|`) 안내를 stderr 에 내고
    아무것도 바꾸지 않은 채 False 를 돌려준다. 대여 행 값이 슬롯 검증 값이 될 수 없으면 예외를 그대로
    올린다. 옮길 것이 없으면 읽기만 하고 아무것도 출력하지 않는다. `write=False` 는 판정과
    `[dry-run] … 예정` 줄만 낸다.
    """
    dest = Path(effective_dest)
    home = pm_paths.home_at(dest)
    lead = "  ✓ " if write else "[dry-run] "
    tail = "" if write else " 예정"
    conf_path = dest / ".project_manager" / "local.conf"
    present_keys, conf_value = _old_conf_verify(conf_path)
    if conf_value is not None:
        try:
            verify_rules.parse(_command_text(conf_value), layer=verify_rules.LAYER_REPO)
        except verify_rules.VerifyNotationError as exc:
            print(f"[중단] local.conf 의 {present_keys[0]} 값을 저장소 검증 칸으로 옮길 수 없다 — {exc.reason} "
                  f"값: {conf_value!r}. 명령을 저장소 안 스크립트로 감싸 local.conf 값을 고친 뒤 갱신을 다시 "
                  "실행하라. 옮기기는 아무것도 바꾸지 않았다(엔진 파일은 이미 새 판이다).", file=sys.stderr)
            return False
    name_problem = _self_row_name_problem(home)
    if name_problem is not None:
        print(name_problem, file=sys.stderr)
        return False
    records = dest / ".project_manager" / ".local" / "worktree-leases.json"
    lease_rows = _lease_rows_with_old_verify(records)
    for line in _migrate_areas_verify(home, conf_value, write=write):
        print(line)
    if present_keys:
        print(f"{lead}local.conf 옛 키 지움{tail}: {', '.join(present_keys)}")
        if write:
            install_conf._write_conf_keys(conf_path, {key: None for key in present_keys})
    if lease_rows:
        print(f"{lead}대여 행 {len(lease_rows)}개의 test_cmd 를 verify 로 옮김{tail}")
        if write:
            _migrate_lease_verify(home, records)
    quarantine_entries = _quarantine_entry_count(dest)
    if quarantine_entries:
        print(f"  ⚠ {_QUARANTINE_REL.as_posix()} 에 항목 {quarantine_entries}개가 있다. "
              "격리 목록은 더 읽지 않는다. 파일은 사용자가 지운다.")
    if pre_push_hook.pm_hook_to_rewrite(home):
        if not write:
            print(f"[dry-run] PM 홈 pre-push 훅을 판 {pre_push_hook.PM_HOOK_REV} 로 다시 씀 예정")
        elif pre_push_hook.install_pre_push_hook(home):
            print(f"  ✓ PM 홈 pre-push 훅을 판 {pre_push_hook.PM_HOOK_REV} 로 다시 씀")
    return True



# 에이전트 카드 — 위임 모델·추론 줄과 opencode 모델 줄을 clone 마다 다른 local.conf 값으로 그리는 파일이다.
#   git 이 추적하지 않는다. 어느 파일이 카드인지는 출하한 `<어댑터>/agents/.gitignore` 가 정한다(무시 규칙이자
#   목록). 여기서는 이미 추적되던 카드만 추적에서 뺀다(작업 트리 파일은 그대로·추적 중인 카드가 없으면 무출력).
def _git_index(dest: Path, argv: list[str]) -> tuple[int, str, str]:
    """`git -C <dest> <argv>` → (rc, stdout, stderr). git 실행 파일이 없으면 rc 127."""
    if shutil.which("git") is None:
        return 127, "", "git 실행 파일을 찾지 못했습니다"
    result = subprocess.run(
        ["git", "-C", str(dest), *argv], capture_output=True, text=True,
        encoding="utf-8", errors="replace", timeout=git._BOARD_GIT_TIMEOUT_SECONDS)
    return result.returncode, result.stdout or "", result.stderr or ""


def _print_untrack_failure(step: str, rc: int, stderr: str) -> None:
    first = next((line.strip() for line in stderr.splitlines() if line.strip()), "")
    print(f"[중단] 에이전트 카드를 git 추적에서 빼지 못했습니다: git {step} rc={rc}: {first} "
          "고친 뒤 같은 명령을 다시 실행하십시오.", file=sys.stderr)


def _pending_agent_card_relpaths(changes) -> list[str]:
    """미리보기 — 이번 갱신이 새로 놓을 `<어댑터>/agents/.gitignore` 의 원본이 적은 카드 경로(dest 에는 아직 없다)."""
    relpaths: list[str] = []
    for rel, source, _dst, _kind in changes:
        parts = str(rel).replace("\\", "/").split("/")
        if (len(parts) == 3 and parts[0] in render_rules.CARD_HARNESS_BY_ADAPTER_DIR
                and parts[1:] == ["agents", native_agent_card.AGENT_CARD_IGNORE_NAME]):
            relpaths.extend(f"{parts[0]}/agents/{name}"
                            for name in native_agent_card.agent_card_names(Path(source)))
    return relpaths


def back_up_newly_owned(effective_dest: Path, changes) -> bool:
    """이번 갱신이 처음 소유하는 자리(이 홈 engine.manifest 에 아직 없는 경로)에 있던 파일을 덮기 전에 백업한다.

    설치·하네스 추가가 기존 파일을 덮을 때와 같은 규칙이다: git 이 추적하고 바뀌지 않은 파일은 git 이 되돌릴 수
    있어 건너뛰고, 그 밖은 `.pm_import_backups/<날짜>/<경로>`(같은 날 그 자리가 있으면 순번 자리)에 두고 실제 자리를 보인다. 이미 소유한 경로의 덮어쓰기는 그대로다.
    백업하지 못한 파일이 있으면 아무것도 덮지 않고 False 다."""
    dest = Path(effective_dest)
    # 소유 판정은 갱신 계획과 같은 함수다(board 분리 홈의 틀 자리 옮김, 가장 구체적 항목).
    home_manifest = install_source._pm_update_read_manifest(dest / ".project_manager" / "engine.manifest")
    relpaths = [Path(str(rel)) for rel, _source, _dst, kind in changes
                if kind == "update" and manifest_store._manifest_owner_index(home_manifest, str(rel), dest) is None]
    if not relpaths:
        return True
    day = datetime.date.today().isoformat()
    outcome = install_files._backup_before_inplace_edit(
        dest, relpaths, dest / install_rules.BACKUP_DIR_NAME / day, install_git.git_safe_relpaths(dest))
    for rel, written in zip(outcome.backed_up, outcome.written):
        print(f"  백업: {rel} → {written}")
    if outcome.refused or outcome.vanished:
        print("[중단] 엔진이 처음 소유하는 자리의 파일을 백업하지 못해 덮지 않는다: "
              f"{', '.join(outcome.refused + outcome.vanished)}", file=sys.stderr)
        return False
    return True


def ignore_pool_dirs(effective_dest: Path) -> bool:
    """이미 있는 bare 저장소 폴더(`.repos/`)와 작업 폴더(`work/`)에 폴더 안 `.gitignore`(`*`)를 둔다(없을 때만·멱등).

    두 폴더를 만드는 `repo add`·`worktree add` 가 같은 파일을 두므로 이 단계는 그 파일이 생기기 전에 만든 폴더의
    한 번의 이관이다. 출력하지 않는다(그 파일은 자기 자신도 무시해 git status 에 나오지 않는다). 그 자리가 안전하지
    않으면(홈 밖을 가리키는 링크 등) `[중단]` 한 줄을 내고 False 다."""
    dest = Path(effective_dest)
    home = pm_paths.home_at(dest)
    for folder in (pm_paths.repos_dir(home), pm_paths.work_dir(home)):
        if folder.is_dir():
            try:
                install_files.ensure_pool_dir_ignored(dest, folder.name)
            except install_files.UnsafeDestPathError as exc:
                print(f"[중단] 갱신을 마치지 못했습니다: {exc} 고친 뒤 pm-update 를 다시 실행하십시오.", file=sys.stderr)
                return False
    return True


def record_missing_install_receipt(effective_dest: Path, harnesses, *, write: bool) -> bool:
    """설치 기록이 없는 설치 사본에 이번 갱신이 계획한 하네스로 기록을 만든다(한 번의 이관). 멱등이다.

    하네스는 갱신 계획(`update_manifest.shipped_manifest` 의 harnesses — 사본 manifest 의 행이 가리키는 출하
    판)이다. manifest 자기 행에 출처(`@source`)가 없는 트리(제품 checkout)는 빈 목록이라 쓰지 않는다. 기록이
    이미 있으면(깨진 기록 포함) 건드리지 않는다. 쓰기 실패는 stderr 한 줄과 False — 호출부가 rc 1 로 끝낸다."""
    dest = Path(effective_dest)
    harnesses = list(harnesses)
    relpath = install_receipt.INSTALL_RECEIPT_RELPATH.as_posix()
    if not harnesses or os.path.lexists(dest / install_receipt.INSTALL_RECEIPT_RELPATH):
        return True
    if not write:
        print(f"[dry-run] 설치 기록 {relpath} 을 만들 예정({', '.join(harnesses)})")
        return True
    if not install_receipt.record_install_receipt(dest, harnesses):
        print(f"[중단] 설치 기록 {relpath} 을 만들지 못했습니다. 고친 뒤 같은 명령을 다시 실행하십시오.",
              file=sys.stderr)
        return False
    print(f"  ✓ 설치 기록 {relpath} 을 만들었습니다({', '.join(harnesses)}). init·적용·부트스트랩이 "
          "이 기록의 하네스 카드를 그립니다. 이 파일을 커밋하십시오.")
    return True


def untrack_agent_cards(effective_dest: Path, *, write: bool, changes=()) -> bool:
    """git 이 추적하던 에이전트 카드를 추적에서 뺀다(`git rm --cached`·파일은 그대로). 멱등이다. 홈이 git 작업 트리
    안이 아니면(git 실행 파일이 없을 때 포함) 아무것도 하지 않는다.

    카드 목록은 dest 의 `<어댑터>/agents/.gitignore` 다. 미리보기(`write=False`)는 이번 갱신이 놓을
    `.gitignore` 를 아직 dest 에 쓰지 않았으므로 `changes` 의 원본 목록을 더한다. git 실패는 stderr 한 줄과
    False — 호출부가 rc 1 로 끝낸다."""
    dest = Path(effective_dest)
    # git 작업 트리 안이 아니면 할 일이 없다. `.git` 실재가 아니라 git 에게 묻는다 — 상위 저장소의 하위 폴더에
    #   든 홈도 그 저장소가 카드를 추적한다.
    rc, inside, _err = _git_index(dest, ["rev-parse", "--is-inside-work-tree"])
    if rc != 0 or inside.strip() != "true":
        return True
    cards = sorted(set(native_agent_card.agent_card_relpaths(dest))
                   | set(_pending_agent_card_relpaths(changes)))
    if not cards:
        return True
    rc, out, err = _git_index(dest, ["ls-files", "-z", "--", *cards])
    if rc != 0:
        _print_untrack_failure("ls-files", rc, err)
        return False
    tracked = [name for name in out.split("\0") if name]
    if not tracked:
        return True
    if not write:
        print(f"[dry-run] 에이전트 카드 {len(tracked)}개를 git 추적에서 뺄 예정(파일은 그대로)")
        return True
    rc, _out, err = _git_index(dest, ["rm", "--cached", "--quiet", "--", *tracked])
    if rc != 0:
        _print_untrack_failure("rm --cached", rc, err)
        return False
    print(f"  ✓ 에이전트 카드 {len(tracked)}개를 git 추적에서 뺐습니다(파일은 그대로). "
          "카드는 clone 마다 local.conf 값으로 그립니다. 이 변경을 커밋하십시오.")
    return True
