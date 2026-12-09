"""두 판 대조의 알려진 차이 규칙 (이 파일 한 곳에만 둔다).

규칙은 Python 판 출력(과 필요하면 Rust 판 출력)을 고쳐 쓴 뒤 두 출력이 같아지는지 보는 데만 쓴다.
규칙을 더하는 일은 그 차이를 낳는 티켓의 설계 라운드가 정한다.

- 규칙 1 줄 끝: Windows 에서 Python 텍스트 출력은 `\\n` 을 `\\r\\n` 으로 바꾼다. Python 쪽만 되돌린다
  (Rust 가 `\\r\\n` 을 내면 그대로 차이로 남는다). Windows 밖에서는 적용하지 않는다.
- 규칙 2 YAML 오류 문구: PyYAML 의 여러 줄 오류 문구와 Rust 의 한 줄 문구는 경고 줄 괄호
  `(ScannerError: …)` 안만 다르다. 양쪽 괄호 안을 같은 자리 표시로 바꾼다.
- 규칙 3 엔진 오류 줄: Python 이 잡지 않은 예외의 traceback 을 Rust 의 `[엔진 오류] <예외>` 한 줄로 맞춘다.
- 규칙 4 인자 해석 오류 문구: 두 판 종료 코드가 모두 2 이고 표준 출력이 같으며, Python 표준 오류 전체가 argparse
  오류 꼴(`usage: …` 로 시작해 `board.py …: error: …` 로 끝남)이고 Rust 표준 오류 전체가 clap 오류 꼴(`error: …` 로
  시작해 `For more information, try '--help'.` 로 끝남)일 때 두 표준 오류를 같은 자리 표시로 바꾼다.
"""
import os
import re

RULE_LINE_ENDING = "줄 끝"
RULE_YAML_ERROR_TEXT = "YAML 오류 문구"
RULE_ENGINE_ERROR_LINE = "엔진 오류 줄"
RULE_PARSE_ERROR_TEXT = "인자 해석 오류 문구"
RULE_NAMES = (RULE_LINE_ENDING, RULE_YAML_ERROR_TEXT, RULE_ENGINE_ERROR_LINE, RULE_PARSE_ERROR_TEXT)
PARSE_ERROR_EXIT_CODE = 2

_PYTHON_TEXT_OUTPUT_TRANSLATES_NEWLINE = os.name == "nt"
# 경고 줄의 괄호는 다음 안내 줄(`  · frontmatter …`) 바로 앞에서 닫힌다.
_YAML_ERROR_RE = re.compile(
    r"\((ScannerError|ParserError|ComposerError|ConstructorError|ReaderError): .*?\)\n(?=  · )", re.S
)
_TRACEBACK_RE = re.compile(r"Traceback \(most recent call last\):\n(?:[ \t][^\n]*\n)*([A-Za-z]+Error: [^\n]*)\n")
_ARGPARSE_ERROR_RE = re.compile(r"\Ausage: [^\n]*\n(?:[^\n]*\n)*?board\.py(?: [a-z-]+)*: error: [^\n]*\n\Z")
_CLAP_ERROR_RE = re.compile(r"\Aerror: [^\n]*\n(?:[^\n]*\n)*For more information, try '--help'\.\n\Z")
_PARSE_ERROR_PLACEHOLDER = "<인자 해석 오류>\n"


def _line_ending(python_bytes: bytes, applied: set[str]) -> bytes:
    if not _PYTHON_TEXT_OUTPUT_TRANSLATES_NEWLINE or b"\r\n" not in python_bytes:
        return python_bytes
    applied.add(RULE_LINE_ENDING)
    return python_bytes.replace(b"\r\n", b"\n")


def explain(python_stdout: bytes, python_stderr: bytes, rust_stdout: bytes, rust_stderr: bytes,
            returncode: int) -> list[str] | None:
    """규칙을 적용해 두 판 출력이 같아지면 적용한 규칙 이름 목록을, 같아지지 않으면 None 을 돌려준다.

    표준 출력에는 규칙 1 만, 표준 오류에는 규칙 1~4 를 적용한다. `returncode` 는 두 판에 같은 종료 코드다
    (다르면 호출하는 쪽이 규칙 없이 차이로 본다).
    """
    applied: set[str] = set()
    if _line_ending(python_stdout, applied) != rust_stdout:
        return None
    python_text = _line_ending(python_stderr, applied).decode("utf-8", "replace")
    rust_text = rust_stderr.decode("utf-8", "replace")
    if (returncode == PARSE_ERROR_EXIT_CODE and _ARGPARSE_ERROR_RE.match(python_text)
            and _CLAP_ERROR_RE.match(rust_text)):
        applied.add(RULE_PARSE_ERROR_TEXT)
        python_text = rust_text = _PARSE_ERROR_PLACEHOLDER
    python_masked = _YAML_ERROR_RE.sub(r"(\1: <문구>)\n", python_text)
    rust_masked = _YAML_ERROR_RE.sub(r"(\1: <문구>)\n", rust_text)
    if python_masked != python_text or rust_masked != rust_text:
        applied.add(RULE_YAML_ERROR_TEXT)
    python_engine_error = _TRACEBACK_RE.sub(r"[엔진 오류] \1\n", python_masked)
    if python_engine_error != python_masked:
        applied.add(RULE_ENGINE_ERROR_LINE)
    if python_engine_error != rust_masked or not applied:
        return None
    return [name for name in RULE_NAMES if name in applied]
