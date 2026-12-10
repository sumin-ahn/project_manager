"""Python 판 본문 검사(승격 통과 조건)를 티켓마다 돌려 글로 찍는다 (Rust 쪽은 `crates/pm-infra/examples/body_lint_drive.rs`, 형식이 같다).

사용: python3 tools/twoway/body_lint_drive.py <엔진 tools 폴더> <홈 뿌리>  (표준 입력: 줄마다 `<티켓 ID>\\t<티켓 파일 경로>`)

찍는 것: 티켓마다 `_body_lint_issues(strict_sections=True, design·touches 는 머리말 값, content_facts=True)` 의 issue 한 줄씩
`<ID>\\t<종류>\\t<글>`. 티켓을 읽지 못하면 `<ID>\\t읽기 오류 <예외 이름>`(글은 YAML 오류 문구가 두 판에서 달라 뺀다), 머리말이 매핑이 아니면
`<ID>\\t머리말이 매핑이 아님`, 검사가 예외로
끝나면 `<ID>\\t오류 <예외 이름>: <글>`. 한 줄 안의 역슬래시·줄바꿈·탭은 `\\\\`·`\\n`·`\\t` 로 적는다.
"""
import sys
from pathlib import Path


def shown(text) -> str:
    return str(text).replace("\\", "\\\\").replace("\n", "\\n").replace("\t", "\\t")


def main(argv: list[str]) -> int:
    sys.path.insert(0, argv[0])
    from pm_engine.app import body_lint
    from pm_engine.infra import pm_paths, ticket_store

    home = pm_paths.home_at(Path(argv[1]))
    for raw in sys.stdin.read().splitlines():
        tid, path = raw.split("\t", 1)
        try:
            fm, body = ticket_store.load_ticket(Path(path))
        except Exception as exc:  # noqa: BLE001 — 예외 이름을 찍어 비교한다
            print(f"{tid}\t읽기 오류 {type(exc).__name__}")
            continue
        if not isinstance(fm, dict):
            # 머리말이 매핑이 아닌 티켓은 명령 사례의 이름 붙은 규칙 `머리말이 매핑이 아님` 이 맡는다.
            print(f"{tid}\t머리말이 매핑이 아님")
            continue
        try:
            issues = body_lint._body_lint_issues(home, tid, body, strict_sections=True, design=fm.get("design"),
                                                 touches=fm.get("touches"), content_facts=True)
        except Exception as exc:  # noqa: BLE001 — 오류 이름과 글을 그대로 찍어 비교한다
            print(f"{tid}\t오류 {type(exc).__name__}: {shown(exc)}")
            continue
        for issue_tid, kind, detail in issues:
            print(f"{shown(issue_tid)}\t{kind}\t{shown(detail)}")
    return 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    sys.exit(main(sys.argv[1:]))
