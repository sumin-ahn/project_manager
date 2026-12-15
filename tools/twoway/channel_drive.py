"""Python 판 위임 채널 판정 구동기 (Rust 쪽은 `crates/pm-infra/examples/channel_drive.rs`, 출력이 같다. T-1135 설계 9.4절).

사용: python3 -B channel_drive.py <엔진 tools 폴더> --home <홈 뿌리> --inputs <입력 파일> --out <결과 파일>

입력 파일은 `[{"conf": [[키, 값], …], "self": 하네스, "role": 역할, "tier": 등급}, …]` 이다. 입력마다 엔진 `delegate_channel.decide` 를
부르고 한 줄을 쓴다: 판정이면 `{"verdict", "harness", "model", "reason"}`, 예외면 `{"error": <예외 이름>, "message": <글>}`(키 차례
고정, 비 ASCII 그대로). 카드 파일은 대조 장치가 홈에 깔아 둔다.
"""
import json
import sys
from pathlib import Path


def option(argv: list[str], name: str) -> str:
    return argv[argv.index(name) + 1]


def main(argv: list[str]) -> int:
    sys.path.insert(0, argv[0])
    from pm_engine.app import delegate_channel
    from pm_engine.infra import pm_paths

    home = pm_paths.home_at(Path(option(argv, "--home")))
    rows = json.loads(Path(option(argv, "--inputs")).read_text(encoding="utf-8"))
    lines = []
    for row in rows:
        conf = {key: value for key, value in row["conf"]}
        try:
            result = delegate_channel.decide(home, row["role"], row["tier"], conf, row["self"])
        except Exception as exc:  # 대조: 예외 이름과 글을 그대로 적는다
            lines.append(json.dumps({"error": type(exc).__name__, "message": str(exc)}, ensure_ascii=False))
            continue
        lines.append(json.dumps({key: result.get(key, "") for key in ("verdict", "harness", "model", "reason")}, ensure_ascii=False))
    Path(option(argv, "--out")).write_text("".join(f"{line}\n" for line in lines), encoding="utf-8", newline="\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
