"""검증 값 표기 파서 `verify_rules` (T-1069 · ADR-0110).

입력 표 전부를 슬롯·저장소 두 층으로 돌린다. 받는 값은 render 결과로, 거부는 사유 문구의 핵심
낱말로 단언한다. `effective` 는 슬롯 다음 저장소 순서와 "틀린 층에서 멈춤" 을 본다.
"""
from __future__ import annotations

import pytest

from pm_engine.domain import verify_rules
from pm_engine.domain.verify_rules import VerifyNotationError, VerifyValue

LAYERS = ("slot", "repo")

# (입력, 결과 render 문자열 또는 None) — 두 층에서 같다.
ACCEPTED = [
    (None, None),
    ("", None),
    ("   ", None),
    ("none", "none"),
    ("  none  ", "none"),
    ("command: make test", "command: make test"),
    ("command:make test", "command: make test"),
    ("command :  make test  ", "command: make test"),
    ("command: a:b c", "command: a:b c"),
]

# (입력, 사유 문구의 핵심 낱말) — 두 층에서 같다.
REJECTED = [
    ("none: x", "명령을 받지 않는다"),
    ("none:", "명령을 받지 않는다"),
    ("command", "명령이 비었다"),
    ("command:", "명령이 비었다"),
    ("command:   ", "명령이 비었다"),
    ("user", "다음 판"),
    ("command+user: make", "다음 판"),
    ("NONE", "모르는 검증 방법 'NONE'"),
    ("Command: x", "모르는 검증 방법 'Command'"),
    ("make test", "모르는 검증 방법 'make test'"),
    ("pytest -q", "모르는 검증 방법 'pytest -q'"),
    ("python3 -m pytest tests/ -q", "모르는 검증 방법"),
    ("inherit", "모르는 검증 방법 'inherit'"),
    (":", "모르는 검증 방법 ''"),
    ("command: a\nb", "줄바꿈"),
    ("command: a\n", "줄바꿈"),
    ("command: a\rb", "줄바꿈"),
    ("command: a b", "줄바꿈"),
    ("none\n", "줄바꿈"),
]

# `str.splitlines()` 가 가르는 문자 전부 — 하나라도 들면 거부한다.
LINE_BREAKS = ["\n", "\r", "\v", "\f", "\x1c", "\x1d", "\x1e", "\x85", " ", " "]

PIPED = "command: make test | tee log"


@pytest.mark.parametrize("layer", LAYERS)
@pytest.mark.parametrize("text, rendered", ACCEPTED)
def test_parse_accepts(layer, text, rendered):
    value = verify_rules.parse(text, layer=layer)
    if rendered is None:
        assert value is None
    else:
        assert verify_rules.render(value) == rendered


@pytest.mark.parametrize("layer", LAYERS)
@pytest.mark.parametrize("text, reason", REJECTED)
def test_parse_rejects(layer, text, reason):
    with pytest.raises(VerifyNotationError) as excinfo:
        verify_rules.parse(text, layer=layer)
    error = excinfo.value
    assert reason in error.reason
    assert error.layer == layer and error.text == text
    label = "슬롯 값" if layer == "slot" else "저장소 값"
    assert str(error).startswith(f"{label} {text!r}: ")


@pytest.mark.parametrize("layer", LAYERS)
@pytest.mark.parametrize("line_break", LINE_BREAKS)
def test_parse_rejects_every_line_break_character(layer, line_break):
    with pytest.raises(VerifyNotationError, match="줄바꿈"):
        verify_rules.parse(f"command: a{line_break}b", layer=layer)


def test_line_break_is_checked_before_strip():
    """끝의 줄바꿈 하나도 strip 으로 지우지 않고 거부한다."""
    with pytest.raises(VerifyNotationError, match="줄바꿈"):
        verify_rules.parse("none\r\n", layer="slot")


def test_user_methods_name_the_next_version():
    for text in ("user", "command+user: make"):
        with pytest.raises(VerifyNotationError) as excinfo:
            verify_rules.parse(text, layer="slot")
        assert "사용자 확인은 다음 판에서 받는다" in excinfo.value.reason


def test_pipe_is_accepted_in_the_slot_layer_and_rejected_in_the_repo_layer():
    assert verify_rules.parse(PIPED, layer="slot") == VerifyValue("command", "make test | tee log")
    with pytest.raises(VerifyNotationError) as excinfo:
        verify_rules.parse(PIPED, layer="repo")
    assert "파이프 문자" in excinfo.value.reason
    with pytest.raises(VerifyNotationError, match="파이프 문자"):
        verify_rules.parse("command: a | b", layer="repo")


def test_unknown_layer_is_a_program_error():
    with pytest.raises(ValueError):
        verify_rules.parse("none", layer="x")


@pytest.mark.parametrize("layer", LAYERS)
@pytest.mark.parametrize("value", [VerifyValue("none"), VerifyValue("command", "make test"),
                                   VerifyValue("command", "a:b c")])
def test_render_parse_round_trip(layer, value):
    assert verify_rules.parse(verify_rules.render(value), layer=layer) == value


# ── effective — 슬롯 다음 저장소 ─────────────────────────────────────────────


@pytest.mark.parametrize("slot_text, repo_text, rendered, source", [
    ("command: s", "command: r", "command: s", "slot"),
    ("command: s", None, "command: s", "slot"),
    (None, "command: r", "command: r", "repo"),
    ("", "  ", None, None),
    (None, None, None, None),
])
def test_effective_follows_slot_then_repo(slot_text, repo_text, rendered, source):
    resolved = verify_rules.effective(slot_text, repo_text)
    assert resolved.source == source
    assert (None if resolved.value is None else verify_rules.render(resolved.value)) == rendered


def test_slot_none_hides_the_repo_command():
    resolved = verify_rules.effective("none", "command: make check")
    assert resolved == verify_rules.Resolved(VerifyValue("none"), "slot")


def test_a_bad_slot_value_stops_even_when_the_repo_value_is_good():
    with pytest.raises(VerifyNotationError) as excinfo:
        verify_rules.effective("make test", "command: make check")
    assert excinfo.value.layer == "slot"


def test_an_empty_slot_value_and_a_bad_repo_value_stops():
    with pytest.raises(VerifyNotationError) as excinfo:
        verify_rules.effective(None, "pytest -q")
    assert excinfo.value.layer == "repo"


def test_with_target_names_the_place_and_the_fix_command():
    error = VerifyNotationError("slot", "x", "사유.").with_target("work/app_1")
    assert error.target == "work/app_1"
    assert "work/app_1" in str(error)
    assert "`pm-config verify work/app_1 <값>`" in str(error)
