"""화면이 파이썬을 부르는 자리는 하나다 — HTTP (T-0921 AT-003, T-1112 에서 Rust 화면으로 옮김).

창 주입 연결(`window.pywebview`·`pywebviewready`)은 남지 않는다. 화면이 부르는 이름(모델 crate `api.rs` 의
`Call::name`)이 파이썬 `Api` 의 public 메서드와 **같은 실행에서** 맞는지 비교한다 — 화면 이름은 파이썬 이름의 부분집합이고
빠진 것은 화면이 부르지 않는 `upstream_show` 하나다. 브리지에 메서드가 늘면 빠진 이름이 늘어 red 가 된다. 화면 쪽 동작
단언(호출 하나·창 손님 머리·폴더 고르기·서버 알림·배경 조회 실패)은 브라우저 시험
`manager-rs/crates/pm-manager-ui/tests/browser.rs` 가 잰다.
"""
from __future__ import annotations

import re
from pathlib import Path

from manager.bridge import Api
from manager.server import api_names

REPO = Path(__file__).resolve().parents[1]
SCREEN_DIR = REPO / "manager-rs" / "crates" / "pm-manager-ui" / "src"
SCREEN_API = SCREEN_DIR / "api.rs"
MODEL_API = REPO / "manager-rs" / "crates" / "pm-manager-model" / "src" / "api.rs"
# 창 주입 연결의 흔적 — 한 자리라도 남으면 데이터 경로가 둘이 된다.
INJECTION_MARKERS = ("pywebview", "pywebviewBridge", "pywebviewready")
# 파이썬이 내지만 화면이 부르지 않는 이름.
# latest_tags: 화면의 "갱신 있음" 표시는 엔진 출력이 생길 때 되살린다(그때까지 화면이 부르지 않는다).
NOT_CALLED = {"upstream_show", "latest_tags"}


def _screen_sources() -> list[Path]:
    """화면 crate 의 소스 전부."""
    return sorted(SCREEN_DIR.glob("*.rs"))


def _screen_call_names() -> list[str]:
    """`Call::name` 이 내는 이름 — 화면이 부르는 이름과 그 순서의 한 자리."""
    text = MODEL_API.read_text(encoding="utf-8")
    start = text.index("pub fn name(&self)")
    block = text[start:text.index("pub fn args(&self)", start)]
    return re.findall(r'=> "(\w+)"', block)


# ── 창 주입 경로가 남지 않는다 ───────────────────────────────────────────────


def test_the_injected_bridge_is_gone_from_every_screen_file():
    sources = _screen_sources()
    assert SCREEN_API in sources
    for source in sources:
        text = source.read_text(encoding="utf-8")
        for marker in INJECTION_MARKERS:
            assert marker not in text, f"{source.name} 에 창 주입 연결 {marker!r} 이 남아 있다"


def test_the_call_goes_through_one_http_place():
    posts = [source.name for source in _screen_sources()
             for _ in range(source.read_text(encoding="utf-8").count("Request::post("))]

    assert posts == ["api.rs"], posts
    assert 'Request::post(&format!("/api/{}", call.name()))' in SCREEN_API.read_text(encoding="utf-8")


# ── 이름 집합이 두 벌이 아니다 ───────────────────────────────────────────────


def test_the_screen_names_are_the_python_bridge_names_measured_in_one_run():
    python_names = set(api_names(Api(folder_picker=lambda: None)))
    screen_names = _screen_call_names()

    assert len(screen_names) == len(set(screen_names)) == 19
    assert set(screen_names) <= python_names, sorted(set(screen_names) - python_names)
    assert python_names - set(screen_names) == NOT_CALLED
    assert len(python_names) == 21


# ── 창 표시가 갈리는 자리는 하나 ─────────────────────────────────────────────


def test_the_window_marker_decides_one_thing_only():
    """표시로 갈리는 동작이 요청 머리와 폴더 고르기 말고 또 생기면 그것이 곧 결함이다."""
    screen = SCREEN_API.read_text(encoding="utf-8")
    others = [source.name for source in _screen_sources()
              if source != SCREEN_API and "is_window_client" in source.read_text(encoding="utf-8")]
    assert others == [], f"창 표시가 {others} 에서도 갈린다"
    # 선언 1 + 요청 머리 1 + 폴더 고르기 갈림 1.
    assert screen.count("is_window_client") == 3
    assert screen.count("fn is_window_client()") == 1
    choose = screen[screen.index("pub async fn choose_folder"):]
    assert choose.count("if is_window_client()") == 1
    assert "Call::PickFolder" in choose

    # 갈리는 자리 = 표시 값으로 **분기하는** 줄. 값 선언(`WINDOW_CLIENT`·부를 수 있는 표시
    # 집합 `API_CLIENTS`)은 갈림이 아니라 그 분기가 읽는 값이다.
    server = (REPO / "manager" / "server.py").read_text(encoding="utf-8")
    deciding = [line for line in server.splitlines()
                if "WINDOW_CLIENT" in line and line.strip().startswith("if ")]
    assert len(deciding) == 1, deciding
    assert "pick_folder" in deciding[0]
