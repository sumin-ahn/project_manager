"""대역 슬롯 뿌리(`fake-slots-*`)는 시험 세션이 끝나면 남지 않는다."""
from __future__ import annotations

import subprocess
import sys
from pathlib import Path

TESTS = Path(__file__).resolve().parent

_SCRIPT = """
import sys, types
sys.path.insert(0, {tests!r})
import conftest
import _slot_seed
root = _slot_seed.fake_slot_path("work/proj_1").parents[1]
assert root.name.startswith("fake-slots-") and root.is_dir(), root
worker = types.SimpleNamespace(config=types.SimpleNamespace(workerinput={{}}))
conftest.pytest_sessionfinish(worker, 0)
print("left" if root.exists() else "gone")
"""


def test_session_finish_removes_the_fake_slot_root():
    """워커 프로세스의 세션 종료 훅이 그 프로세스가 만든 대역 슬롯 뿌리를 지운다."""
    done = subprocess.run(
        [sys.executable, "-c", _SCRIPT.format(tests=str(TESTS))],
        capture_output=True, text=True, encoding="utf-8", cwd=str(TESTS), timeout=120)
    assert done.returncode == 0, done.stderr
    assert done.stdout.strip().splitlines()[-1] == "gone", done.stdout
