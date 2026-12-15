"""가짜 하네스 감싼 실행 파일 만들기(R4-09). 가짜 하네스 본체는 Rust 예제 `crates/pm-cli/examples/fake_harness.rs` 하나다.

`install(bin_dir, state_dir, exe)` 가 `bin_dir` 에 `codex`·`claude`·`opencode` 감싼 실행 파일을 만든다(POSIX `#!/bin/sh` + `exec`,
Windows `.cmd`). 감싼 파일은 가짜 하네스 실행 파일과 상태 폴더 경로를 박아 `<exe> <하네스 이름> <상태 폴더> [하네스 인자…]` 로 부른다.
위임은 자식 환경을 허용 목록으로 정제하므로 설정을 환경 변수가 아니라 감싼 파일에 박힌 경로로 넘긴다. 상태 폴더의 파일과 모드·행동은
예제 머리 주석이 정한다. cargo 명령 시험은 같은 꼴의 감싼 파일을 시험 도우미(`crates/pm-cli/tests/delegate_support`)가 만든다.
"""
import os
from pathlib import Path

HARNESSES = ("codex", "claude", "opencode")


def install(bin_dir: Path, state_dir: Path, exe: Path) -> None:
    bin_dir.mkdir(parents=True, exist_ok=True)
    state_dir.mkdir(parents=True, exist_ok=True)
    for name in HARNESSES:
        if os.name == "nt":
            (bin_dir / f"{name}.cmd").write_text(f'@"{exe}" {name} "{state_dir}" %*\r\n', encoding="utf-8")
        else:
            wrapper = bin_dir / name
            wrapper.write_text(f"#!/bin/sh\nexec '{exe}' {name} '{state_dir}' \"$@\"\n", encoding="utf-8")
            wrapper.chmod(0o755)
