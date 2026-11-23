"""옛 자체 슬롯·세션 대여 기록, 슬롯 이름 브랜치, 위임 라운드 기록 파일 키, 추가 하네스 구획 표시, areas 자기 행의 갱신 후처리 (층: app)."""
from __future__ import annotations

from pathlib import Path
import json
import re
import shutil
from pm_engine.app import areas_registry
from pm_engine.domain import manifest_rules, worktree_records
from pm_engine.infra import branch_store
from pm_engine.infra import fs
from pm_engine.infra import pm_paths
from pm_engine.infra import pool_store
from pm_engine.infra import worktree_git


def fill_self_repo_row(effective_dest: Path, *, write: bool) -> None:
    """대상 Home의 빈 자기 행을 채우고 기존 write/dry-run 결과를 출력한다."""
    filled = areas_registry.fill_self_repo_row(pm_paths.home_at(Path(effective_dest)), write=write)
    if filled is None:
        return
    if write:
        print(f"  ✓ areas.md 자기 행 git·base 기록: {filled}")
    else:
        print(f"[dry-run] areas.md 자기 행 git·base 기록 예정: {filled}")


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
