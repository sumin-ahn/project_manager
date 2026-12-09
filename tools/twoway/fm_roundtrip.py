"""Python 판 머리말 왕복 — Rust `fm_roundtrip` 예제와 같은 절차(복사 뒤 dump_ticket)를 Python 엔진으로 돈다.

사용: python3 fm_roundtrip.py <엔진 tools 폴더> <board 폴더> <출력 폴더>
"""
import shutil
import sys
from pathlib import Path


def main(argv: list[str]) -> int:
    tools, src, dst = Path(argv[0]), Path(argv[1]), Path(argv[2])
    sys.path.insert(0, str(tools))
    from pm_engine.infra import ticket_store

    # 읽기·문법 실패는 엔진의 순회용 로더가 건너뛰는 예외 종류와 같게 센다(Rust 예제의 `let Ok(..) else`).
    load_errors = ticket_store._load_ticket_soft_errors()
    files = sorted(p for p in src.rglob("*.md") if ".git" not in p.relative_to(src).parts)
    with_frontmatter = same = skipped = 0
    diffs = []
    for path in files:
        rel = path.relative_to(src)
        try:
            frontmatter, body = ticket_store.load_ticket(path)
        except load_errors:
            skipped += 1
            continue
        if not isinstance(frontmatter, dict):
            skipped += 1
            continue
        with_frontmatter += 1
        target = dst / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, target)
        ticket_store.dump_ticket(target, frontmatter, body)
        if target.read_bytes() == path.read_bytes():
            same += 1
        else:
            diffs.append(str(rel))
    print(f"md {len(files)} 머리말없음·읽기실패 {skipped} 머리말 {with_frontmatter} 원본과같음 {same} 다름 {len(diffs)}")
    for diff in diffs:
        print("DIFF", diff)
    return 0


if __name__ == "__main__":
    # 표준 출력·표준 오류를 UTF-8 로 다시 세운다(PC 로케일과 물려받은 PYTHONIOENCODING 에 기대지 않는다).
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    sys.exit(main(sys.argv[1:]))
