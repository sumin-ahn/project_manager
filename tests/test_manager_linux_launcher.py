"""Linux 소스 묶음의 실행 스크립트 `pm-manager.sh` (T-1067 AT-006).

스크립트가 직접 보는 것은 배포판 Python(`/usr/bin/python3`)이 있고 엔진 하한 이상인지 하나다. 그 밖은
`exec` 로 관리자에 넘겨 인자와 rc 가 관리자 것이다. 시스템 패키지·pywebview 부재의 안내는
`manager/deps.py` 몫이라 여기서 재지 않는다(`tests/test_manager_deps.py`). 모든 실행은 표준 입력을
닫는다 — 스크립트는 묻지 않는다.
"""
from __future__ import annotations

import shutil
import subprocess
import sys
from pathlib import Path

import pytest

import pm_engine

REPO = Path(__file__).resolve().parents[1]
LAUNCHER = REPO / "pm-manager.sh"
SYSTEM_PYTHON = Path("/usr/bin/python3")
FLOOR_PROBE = Path(".project_manager") / "tools" / "python_floor.py"
LAUNCHER_STOP_RC = 3


def _system_python_meets_the_floor() -> bool:
    if sys.platform != "linux" or not SYSTEM_PYTHON.is_file():
        return False
    completed = subprocess.run(
        [str(SYSTEM_PYTHON), "-c",
         f"import sys; sys.exit(0 if sys.version_info >= {tuple(pm_engine.MIN_PYTHON)} else 1)"],
        stdin=subprocess.DEVNULL, capture_output=True, check=False)
    return completed.returncode == 0


pytestmark = pytest.mark.skipif(
    not _system_python_meets_the_floor(),
    reason=f"Linux 이고 /usr/bin/python3 이 Python {'.'.join(map(str, pm_engine.MIN_PYTHON))} 이상일 때만")


def _run(launcher: Path, *argv: str, cwd: Path) -> subprocess.CompletedProcess:
    return subprocess.run(
        [str(launcher), *argv], cwd=str(cwd), stdin=subprocess.DEVNULL,
        capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120)


def _tree_with_floor_probe(tmp_path: Path, probe_source: str) -> Path:
    """스크립트 사본과 가짜 `python_floor.py` 만 있는 트리 — 하한 판정의 갈림만 잰다."""
    tree = tmp_path / "tree"
    probe = tree / FLOOR_PROBE
    probe.parent.mkdir(parents=True)
    probe.write_text(probe_source, encoding="utf-8")
    launcher = tree / LAUNCHER.name
    shutil.copy2(LAUNCHER, launcher)
    return launcher


def test_the_launcher_is_a_posix_shell_script_with_lf_and_the_execute_bit():
    content = LAUNCHER.read_bytes()

    assert content.startswith(b"#!/bin/sh\n")
    assert b"\r\n" not in content
    assert LAUNCHER.stat().st_mode & 0o111 == 0o111


def test_the_launcher_runs_the_manager_from_another_folder(tmp_path):
    completed = _run(LAUNCHER, "--version", cwd=tmp_path)

    assert completed.returncode == 0, completed.stdout + completed.stderr
    assert completed.stdout.startswith("pm-manager v")


def test_the_launcher_runs_through_symbolic_links(tmp_path):
    """`~/.local/bin` 같은 곳에 건 심볼릭 링크로 불러도 압축을 푼 폴더의 관리자를 띄운다.

    2026-11-30 재현: 링크로 부르면 링크가 있는 폴더에서 `python_floor.py` 를 찾아 rc 2 로 끝났다.
    절대 경로 링크, 그 링크를 가리키는 상대 경로 링크(사슬) 둘 다 본다.
    """
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    absolute_link = bin_dir / "pm-manager"
    absolute_link.symlink_to(LAUNCHER)
    relative_chain = tmp_path / "other" / "pm"
    relative_chain.parent.mkdir()
    relative_chain.symlink_to(Path("..") / "bin" / "pm-manager")

    for link in (absolute_link, relative_chain):
        completed = _run(link, "--version", cwd=tmp_path)

        assert completed.returncode == 0, f"{link}: {completed.stdout}{completed.stderr}"
        assert completed.stdout.startswith("pm-manager v")


def test_the_launcher_passes_the_arguments_and_the_managers_rc_through(tmp_path):
    """잘못된 인자는 관리자(argparse)가 rc 2 로 거절한다 — 스크립트가 rc 를 바꾸지 않는다."""
    completed = _run(LAUNCHER, "--port", "x", cwd=tmp_path)

    assert completed.returncode == 2, completed.stdout + completed.stderr
    assert "--port" in completed.stderr
    assert "[중단]" not in completed.stdout


def test_a_python_below_the_floor_stops_with_rc_3_and_names_the_floor(tmp_path):
    launcher = _tree_with_floor_probe(
        tmp_path, 'import sys\nprint("Python 3.10")\nsys.exit(1)\n')

    completed = _run(launcher, "--smoke", cwd=tmp_path)

    assert completed.returncode == LAUNCHER_STOP_RC, completed.stdout + completed.stderr
    first_line = completed.stdout.splitlines()[0]
    assert first_line.startswith(f"[중단] {SYSTEM_PYTHON} 이 Python 3.10 이다.")
    floor = ".".join(map(str, pm_engine.MIN_PYTHON))
    assert f"관리자는 Python {floor} 이상이 필요하다" in first_line


def test_any_other_floor_probe_failure_keeps_its_own_rc(tmp_path):
    """하한 미달(rc 1)이 아닌 실패는 낮은 판으로 잘못 알리지 않는다 — 그 rc 그대로 끝난다."""
    launcher = _tree_with_floor_probe(tmp_path, "import sys\nsys.exit(2)\n")

    completed = _run(launcher, "--smoke", cwd=tmp_path)

    assert completed.returncode == 2, completed.stdout + completed.stderr
    assert "[중단]" not in completed.stdout
