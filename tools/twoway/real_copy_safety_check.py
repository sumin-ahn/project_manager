#!/usr/bin/env python3
"""실제 홈 사본 안전 확인(`board_cmd_cases.ensure_real_copy_safe`)의 자체 시험.

사용: python3 tools/twoway/real_copy_safety_check.py

가짜 원본 홈(board git 과 그 원격 bare 는 작업 폴더 밖)을 갈래마다 새로 만들어 `twoway.copy_real_home` 으로 사본을 뜬 뒤 안전 확인을
부른다. 정상 설정은 통과하고, 올리기·받기의 목적지를 원격 주소 밖에서 정하거나 작업 폴더 밖을 가리키게 만드는 설정은 모두
`UnsafeRealCopy` 로 멈춰야 한다. 멈춤 글에는 설정 값(주소)이 실리지 않아야 한다. `twoway.py` 도 실제 홈 쓰기 단계 앞에서 같은
함수(`run_self_check`)를 부른다.
"""
from __future__ import annotations

import os
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Callable

import board_cmd_cases

PASS_LINE = "안전 조건 자체 시험 통과"


def _git(environment: dict, cwd: Path, *args: str) -> None:
    completed = subprocess.run(["git", "-C", str(cwd), *args], env=environment, capture_output=True,
                               stdin=subprocess.DEVNULL)
    if completed.returncode != 0:
        raise RuntimeError(f"git {args}: {completed.stderr.decode('utf-8', 'replace')}")


def _source_home(base: Path, environment: dict, outside: Path) -> Path:
    """작업 폴더 밖의 가짜 PM 홈 — 뿌리는 git 저장소이고(PM 홈은 git 저장소다. 사본 뜨기가 뿌리의 추적 목록을 읽는다)
    board git 의 origin 은 작업 폴더 밖 bare 이며 main 을 올려 둔다."""
    source = base / "source"
    board = source / ".project_manager" / "board"
    (board / "tickets" / "open").mkdir(parents=True)
    _git(environment, source, "init", "-q", "-b", "main")
    (board / "tickets" / "open" / "T-0001-a.md").write_text("---\nid: T-0001\ntitle: a\nstatus: open\n---\n본문\n",
                                                              encoding="utf-8", newline="\n")
    _git(environment, base, "init", "-q", "--bare", str(outside))
    _git(environment, board, "init", "-q", "-b", "main")
    _git(environment, board, "add", "-A")
    _git(environment, board, "commit", "-qm", "seed")
    _git(environment, board, "remote", "add", "origin", str(outside))
    _git(environment, board, "push", "-q", "-u", "origin", "main")
    return source


def _set(config: Path, environment: dict, key: str, value: str) -> None:
    _git(environment, config.parent, "config", "--file", str(config), key, value)


# 갈래: (이름, 원본 설정을 바꾸는 함수(원본 board 설정, 원본 홈, 작업 폴더, 바깥 bare, 장치 환경), 멈춰야 하는가)
Mutation = Callable[[Path, Path, Path, Path, dict], None]


def _outside_include(base: Path, outside: Path) -> Path:
    included = base / "included.cfg"
    included.write_text(f'[remote "origin"]\n\tpushurl = {outside.as_posix()}\n', encoding="utf-8", newline="\n")
    return included


def _root_repository(copy: Path, outside: Path, environment: dict) -> None:
    """사본 홈 뿌리를 원격이 작업 폴더 밖인 git 저장소로 만든다(뿌리를 git 저장소로 뜨는 사본의 꼴)."""
    _git(environment, copy, "init", "-q")
    _git(environment, copy, "remote", "add", "origin", str(outside))


def _unrelated_repository(copy: Path, outside: Path, environment: dict) -> None:
    """쓰는 단계가 닿지 않는 자리(.local 아래 보관 사본)의 git 저장소 — 원격이 밖이어도 확인을 막지 않는다."""
    kept = copy / ".project_manager" / ".local" / "kept"
    kept.mkdir(parents=True)
    _git(environment, kept, "init", "-q")
    _git(environment, kept, "remote", "add", "origin", str(outside))


CASES: list[tuple[str, Mutation, bool]] = [
    ("정상 설정", lambda config, source, work, outside, env: None, False),
    ("branch.main.pushRemote", lambda config, source, work, outside, env:
        _set(config, env, "branch.main.pushRemote", str(outside)), True),
    ("remote.pushDefault", lambda config, source, work, outside, env:
        _set(config, env, "remote.pushDefault", str(outside)), True),
    ("주소를 값으로 둔 branch.main.remote", lambda config, source, work, outside, env:
        _set(config, env, "branch.main.remote", str(outside)), True),
    ("include.path", lambda config, source, work, outside, env:
        _set(config, env, "include.path", str(_outside_include(source.parent, outside))), True),
    ("includeIf", lambda config, source, work, outside, env:
        _set(config, env, "includeIf.gitdir:/.path", str(_outside_include(source.parent, outside))), True),
    ("remote.origin.pushurl", lambda config, source, work, outside, env:
        _set(config, env, "remote.origin.pushurl", str(outside)), True),
    ("저장소 설정의 url.insteadOf", lambda config, source, work, outside, env:
        _set(config, env, f"url.{outside}.insteadOf", str(work / "real-board-origin.git")), True),
    ("장치 전역 설정의 url.pushInsteadOf", lambda config, source, work, outside, env:
        _set(Path(env["GIT_CONFIG_GLOBAL"]), env, f"url.{outside}.pushInsteadOf", str(work / "real-board-origin.git")),
        True),
]

# 사본을 뜬 뒤 사본에 더하는 갈래: (이름, 사본 홈을 바꾸는 함수(사본 홈, 바깥 bare, 장치 환경), 멈춰야 하는가)
AFTER_COPY_CASES: list[tuple[str, Callable[[Path, Path, dict], None], bool]] = [
    ("홈 뿌리 저장소의 원격", _root_repository, True),
    ("쓰는 단계가 닿지 않는 저장소의 원격", _unrelated_repository, False),
]


def _remove_tree(path: Path) -> None:
    def make_writable_and_retry(function, target, _error):
        os.chmod(target, stat.S_IWRITE)
        function(target)

    if sys.version_info >= (3, 12):
        shutil.rmtree(path, onexc=make_writable_and_retry)
    else:
        shutil.rmtree(path, onerror=make_writable_and_retry)


def run_self_check(copy_real_home: Callable[[Path, Path, dict], Path],
                   isolated_environment: Callable[[Path], dict]) -> int:
    """갈래마다 확인 결과를 단언한다. 틀리면 AssertionError, 맞으면 갈래 수."""
    cases = [(name, mutate, None, unsafe) for name, mutate, unsafe in CASES]
    cases += [(name, CASES[0][1], change, unsafe) for name, change, unsafe in AFTER_COPY_CASES]
    for name, mutate, change, unsafe in cases:
        base = Path(tempfile.mkdtemp(prefix="real-copy-safety-")).resolve()
        try:
            work = base / "work"
            work.mkdir()
            environment = isolated_environment(work)
            outside = base / "outside.git"
            source = _source_home(base, environment, outside)
            mutate(source / ".project_manager" / "board" / ".git" / "config", source, work, outside, environment)
            copy = copy_real_home(source, work, environment)
            if change is not None:
                change(copy, outside, environment)
            try:
                board_cmd_cases.ensure_real_copy_safe(copy, work, environment)
            except board_cmd_cases.UnsafeRealCopy as error:
                assert unsafe, f"{name}: 정상 설정이 멈췄다: {error}"
                assert str(outside) not in str(error) and outside.as_posix() not in str(error), f"{name}: 멈춤 글에 설정 값이 실렸다"
            else:
                assert not unsafe, f"{name}: 작업 폴더 밖으로 닿는 설정이 안전 확인을 통과했다"
        finally:
            _remove_tree(base)
    return len(cases)


def main() -> int:
    import twoway

    count = run_self_check(twoway.copy_real_home, twoway.isolated_environment)
    allowed = 1 + sum(not unsafe for _, _, unsafe in AFTER_COPY_CASES)
    print(f"{PASS_LINE} (갈래 {count}: 통과 {allowed}, 멈춤 {count - allowed})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
