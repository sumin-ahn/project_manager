"""화면 시험 자료의 남은 Python 가드 — 상태 점 사례 전부, 개인 경로 없음, 폐지 키 없음.

두 시험 자료(`status.sample.json`, `conf-keys.sample.json`)와 실제 엔진 산출의 칸 대조는 Rust 판 `pm` 과 맞대는
`manager-rs/crates/pm-manager-backend/tests/real_pm.rs` 가 한다(T-1158).
"""
from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

import pytest

from _manager_home import git_required, make_pm_home

REPO = Path(__file__).resolve().parents[1]
FIXTURES = REPO / "manager-rs" / "crates" / "pm-manager-model" / "tests" / "fixtures"
FIXTURE = FIXTURES / "status.sample.json"
KEYS_FIXTURE = FIXTURES / "conf-keys.sample.json"

pytestmark = git_required


@pytest.fixture(scope="module")
def sample() -> dict:
    return json.loads(FIXTURE.read_text(encoding="utf-8"))


def test_the_fixture_carries_every_status_dot_case(sample):
    """화면 테스트가 세 색과 닫힌 task 를 전부 태울 수 있어야 한다(회색·주황·파랑)."""
    slots = sample["slots"]

    assert any(slot["role"] == "readonly" for slot in slots)
    assert any(slot["state"] == "idle" for slot in slots)
    assert any(slot["state"] == "leased" and slot["alive"] for slot in slots)
    assert any(not task["alive"] for task in sample["tasks"])       # 닫힌 기록


@pytest.mark.parametrize("fixture", [FIXTURE, KEYS_FIXTURE])
def test_the_fixture_carries_no_personal_path(fixture):
    text = fixture.read_text(encoding="utf-8")

    assert "/home/" not in text and "/Users/" not in text


# ── 키 목록 픽스처 (T-0911) ──────────────────────────────────────────────────


@pytest.fixture(scope="module")
def live_keys(tmp_path_factory) -> dict:
    """그 자리에서 만든 실 PM 홈의 실 `local_conf.py --keys --json`."""
    home = make_pm_home(tmp_path_factory.mktemp("keys-home") / "demo")
    completed = subprocess.run(
        [sys.executable, str(home / ".project_manager" / "tools" / "local_conf.py"),
         "--keys", "--json"],
        cwd=str(home), capture_output=True, text=True, encoding="utf-8", errors="replace")
    assert completed.returncode == 0, completed.stderr
    return json.loads(completed.stdout)


def test_the_key_fixture_no_longer_offers_a_retired_runtime_key(live_keys):
    """설정 화면이 더는 없는 키를 항목으로 내놓지 않는다 — 재생성 누락이면 red.

    화면은 이 문서 하나로 항목을 그린다. 엔진에서 사라진 키가 픽스처에만 남으면 채택자가
    적을 수 없는 값을 화면에서 적게 되고, 그 값은 어디에서도 읽히지 않는다. 회귀 수집 하한
    (`regression.min_collected`)과 시험 명령(`test.cmd`, 검증 방법은 `pm-config verify` 로 정한다)이
    폐지된 키라 실 산출·픽스처 양쪽에서 0건이어야 한다.
    """
    sample = json.loads(KEYS_FIXTURE.read_text(encoding="utf-8"))

    for document, origin in ((live_keys, "실 레지스트리"), (sample, "픽스처")):
        retired = [row["key"] for row in document["keys"]
                   if row["key"].startswith("regression.") or row["key"] == "test.cmd"]
        assert retired == [], f"{origin} 에 폐지한 키가 남았다: {retired}"
