"""Python 판 대여 기록 읽기 결과를 글로 찍는다 (Rust 쪽은 `crates/pm-infra/examples/lease_read.rs`, 형식이 같다).

사용: python3 tools/twoway/lease_read.py <엔진 tools 폴더> <홈 뿌리>

찍는 것: 대여 기록 경로, 행 수(없으면 `없음`), leased_sessions, session_name, user_name, identity_tag, 행마다 slot 이 글이면
`<slot>/x` 의 normalize_repo_path 결과(값과 repo, 또는 오류 이름과 글). 한 줄 안의 역슬래시·줄바꿈·탭은 `\\\\`·`\\n`·`\\t` 로 적는다.
"""
import sys
from pathlib import Path


def shown(text) -> str:
    return str(text).replace("\\", "\\\\").replace("\n", "\\n").replace("\t", "\\t")


def call(label: str, func) -> None:
    try:
        print(f"  {label}: {shown(repr(func()))}")
    except Exception as exc:  # noqa: BLE001 — 오류 이름과 글을 그대로 찍어 비교한다
        print(f"  {label}: 오류 {type(exc).__name__}: {shown(str(exc))}")


def main(argv: list[str]) -> int:
    sys.path.insert(0, argv[0])
    from pm_engine.infra import lease_store, pm_paths, repo_coordinates

    home = pm_paths.home_at(Path(argv[1]))
    path = pm_paths.leases_file(home)
    print(f"대여 기록: {shown(path)}")
    rows = lease_store._load_lease_rows(path)
    print(f"  행 수: {'없음' if rows is None else len(rows)}")
    call("leased_sessions", lambda: lease_store.leased_sessions(path))
    call("session_name", lambda: lease_store.session_name(home))
    call("user_name", lambda: lease_store.user_name(home))
    call("identity_tag", lambda: lease_store.identity_tag(home))
    for row in rows or []:
        slot = row.get("slot") if isinstance(row, dict) else None
        if not isinstance(slot, str):
            continue

        def normalized(slot=slot):
            value = repo_coordinates.normalize_repo_path(f"{slot}/x", pm_root=home.root)
            return (str(value), getattr(value, "repo", None))

        call(f"좌표 {shown(slot)}/x", normalized)
    return 0


if __name__ == "__main__":
    # 표준 출력을 UTF-8·LF 로 다시 세운다(PC 로케일과 물려받은 PYTHONIOENCODING 에 기대지 않는다).
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    sys.exit(main(sys.argv[1:]))
