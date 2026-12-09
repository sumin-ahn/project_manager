"""Python 판 설정·등록부 읽기 결과를 글로 찍는다 (Rust 쪽은 `crates/pm-infra/examples/conf_read.rs`).

사용: python3 tools/twoway/conf_read.py <엔진 tools 폴더> <홈 뿌리>

찍는 것: 읽은 local.conf 경로와 `local_config` 결과(키=값 줄, 또는 오류 이름과 글), 읽은 areas.md 경로와 행, 등록 저장소,
행에 나온 prefix 마다 `_areas_row_for_prefix` 결과. 한 줄 안의 줄바꿈·탭은 `\\n`·`\\t` 로 적는다.
"""
import sys
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8", newline="\n")
sys.path.insert(0, sys.argv[1])
from pm_engine.infra import areas_store, conf_store, pm_paths  # noqa: E402

ABSENT_PREFIX = "(없는 prefix)"


def shown(text: str) -> str:
    return text.replace("\\", "\\\\").replace("\n", "\\n").replace("\t", "\\t")


def row_text(row: dict) -> str:
    return " | ".join(f"{shown(key)}={shown(value)}" for key, value in row.items())


home = pm_paths.home_at(Path(sys.argv[2]))
print(f"local.conf: {shown(str(home.local_conf))}")
try:
    values = conf_store.local_config(home)
except Exception as exc:  # noqa: BLE001 — 오류 이름과 글을 그대로 찍어 비교한다
    print(f"  오류 {type(exc).__name__}: {shown(str(exc))}")
else:
    for key, value in values.items():
        print(f"  {shown(key)}={shown(value)}")
print(f"areas.md: {shown(str(pm_paths.areas_file(home)))}")
try:
    _header, rows = areas_store._parse_areas(home)
except Exception as exc:  # noqa: BLE001
    print(f"  오류 {type(exc).__name__}: {shown(str(exc))}")
else:
    for number, row in enumerate(rows, 1):
        print(f"  행 {number}: {row_text(row)}")
    print(f"  등록 저장소: {', '.join(shown(name) for name in sorted(areas_store.registered_repos(home)))}")
    prefixes = list(dict.fromkeys(row.get("prefix") for row in rows if row.get("prefix") is not None))
    for prefix in [*prefixes, ABSENT_PREFIX]:
        found = areas_store._areas_row_for_prefix(home, prefix)
        print(f"  prefix {shown(prefix)}: {'없음' if found is None else row_text(found)}")
