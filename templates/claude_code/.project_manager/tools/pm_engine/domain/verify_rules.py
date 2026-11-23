"""검증 값 표기 규칙 (층: domain).

검증 값은 슬롯 층(대여 행 `verify`)과 저장소 층(`areas.md` 열 `verify`)에 적는 문자열 하나다.
상태는 셋이다: 정하지 않음(빈 값·칸 없음), 없음(`none`), 명령 실행(`command: <명령>`).
첫 `:` 앞이 방법 이름(소문자)이고 뒤가 명령이다. 이 모듈은 순수 함수만 둔다(파일·프로세스 없음).
"""
from __future__ import annotations

from typing import NamedTuple


LAYER_SLOT = "slot"
LAYER_REPO = "repo"
_LAYERS = (LAYER_SLOT, LAYER_REPO)
_LAYER_LABELS = {LAYER_SLOT: "슬롯 값", LAYER_REPO: "저장소 값"}

METHOD_NONE = "none"
METHOD_COMMAND = "command"
_METHOD_SEPARATOR = ":"
# 다음 판(사용자 확인)에서 받을 방법 이름 — 이번 판은 모르는 방법으로 거부하고 안내만 붙인다.
_NEXT_VERSION_METHODS = ("user", "command+user")
# 저장소 값은 areas.md 표 칸에 들어간다 — 칸 구분자를 쓰면 표가 깨진다.
_REPO_CELL_SEPARATOR = "|"

_REASON_LINE_BREAK = "검증 값에 줄바꿈을 쓸 수 없다. 명령은 한 줄이다(여러 줄이면 저장소 안 스크립트로 감싼다)."
_REASON_EMPTY_COMMAND = "`command:` 뒤 명령이 비었다. `command: <명령>` 으로 적는다."
_REASON_NONE_WITH_TEXT = ("`none` 은 명령을 받지 않는다. 검증이 없으면 `none`, 있으면 "
                          "`command: <명령>` 이다.")
_REASON_UNKNOWN_METHOD = "모르는 검증 방법 '{method}'. 쓸 수 있는 값은 `none` 과 `command: <명령>` 이다."
_REASON_NEXT_VERSION = " 사용자 확인은 다음 판에서 받는다."
_REASON_REPO_PIPE = ("저장소 값에는 파이프 문자(`areas.md` 표 칸 구분자)를 쓸 수 없다. "
                     "명령을 저장소 안 스크립트로 감싼다.")


class VerifyValue(NamedTuple):
    """파서를 통과한 검증 값. `method` 는 `none`·`command`, `command` 는 명령 또는 None."""

    method: str
    command: str | None = None


class Resolved(NamedTuple):
    """적용 값과 출처. 출처는 `slot`·`repo`·None(정하지 않음)."""

    value: VerifyValue | None
    source: str | None


class VerifyNotationError(Exception):
    """검증 값 표기가 틀렸다. `layer`·원문(`text`)·사유(`reason`)를 갖는다.

    저장된 값을 읽다 만난 오류는 `target`(슬롯 경로 또는 저장소 이름)을 붙여 위치와 고치는 명령을
    함께 싣는다(`with_target`).
    """

    def __init__(self, layer: str, text: str, reason: str, *, target: str | None = None):
        self.layer = layer
        self.text = text
        self.reason = reason
        self.target = target
        message = f"{_LAYER_LABELS[layer]} {text!r}: {reason}"
        if target is not None:
            message = (f"{target} 의 {message} 고치는 명령: "
                       f"`pm-config verify {target} <값>`")
        super().__init__(message)

    def with_target(self, target: str) -> "VerifyNotationError":
        """같은 오류에 위치(`target`)를 붙인 새 예외."""
        return VerifyNotationError(self.layer, self.text, self.reason, target=target)


def _has_line_break(text: str) -> bool:
    """`str.splitlines()` 가 가르는 문자가 하나라도 있는가 (끝의 줄바꿈 하나 포함)."""
    return bool(text) and text.splitlines() != [text]


def parse(text: str | None, *, layer: str) -> VerifyValue | None:
    """검증 값 글 → `VerifyValue`. 빈 값은 None(정하지 않음), 틀린 표기는 `VerifyNotationError`.

    검사 차례: 줄바꿈(strip 전) → 빈 값 → 저장소 층의 파이프 문자 → 방법 이름.
    """
    if layer not in _LAYERS:
        raise ValueError(f"알 수 없는 검증 층 {layer!r} — 허용: {', '.join(_LAYERS)}")
    if text is None:
        return None
    if _has_line_break(text):
        raise VerifyNotationError(layer, text, _REASON_LINE_BREAK)
    stripped = text.strip()
    if not stripped:
        return None
    if layer == LAYER_REPO and _REPO_CELL_SEPARATOR in stripped:
        raise VerifyNotationError(layer, text, _REASON_REPO_PIPE)
    head, separator, rest = stripped.partition(_METHOD_SEPARATOR)
    method = head.strip()
    if method == METHOD_NONE:
        if separator:
            raise VerifyNotationError(layer, text, _REASON_NONE_WITH_TEXT)
        return VerifyValue(METHOD_NONE)
    if method == METHOD_COMMAND:
        command = rest.strip()
        if not command:
            raise VerifyNotationError(layer, text, _REASON_EMPTY_COMMAND)
        return VerifyValue(METHOD_COMMAND, command)
    reason = _REASON_UNKNOWN_METHOD.format(method=method)
    if method in _NEXT_VERSION_METHODS:
        reason += _REASON_NEXT_VERSION
    raise VerifyNotationError(layer, text, reason)


def render(value: VerifyValue) -> str:
    """`VerifyValue` → 저장 글 (`none` 또는 `command: <명령>`)."""
    if value.method == METHOD_NONE:
        return METHOD_NONE
    return f"{METHOD_COMMAND}{_METHOD_SEPARATOR} {value.command}"


def effective(slot_text: str | None, repo_text: str | None) -> Resolved:
    """슬롯 층 다음 저장소 층. 한 층의 값(`none` 포함)이 아래 층을 가린다.

    슬롯 글이 틀리면 저장소 글을 읽지 않고 `VerifyNotationError` 로 멈춘다.
    """
    slot_value = parse(slot_text, layer=LAYER_SLOT)
    if slot_value is not None:
        return Resolved(slot_value, LAYER_SLOT)
    repo_value = parse(repo_text, layer=LAYER_REPO)
    if repo_value is not None:
        return Resolved(repo_value, LAYER_REPO)
    return Resolved(None, None)
