"""두 판 대조의 알려진 차이 규칙 (이 파일 한 곳에만 둔다).

규칙은 Python 판 출력(과 필요하면 Rust 판 출력)을 고쳐 쓴 뒤 두 출력이 같아지는지 보는 데만 쓴다.
규칙을 더하는 일은 그 차이를 낳는 티켓의 설계 라운드가 정한다.

- 규칙 1 줄 끝: Windows 에서 Python 텍스트 출력은 `\\n` 을 `\\r\\n` 으로 바꾼다. Python 쪽만 되돌린다
  (Rust 가 `\\r\\n` 을 내면 그대로 차이로 남는다). Windows 밖에서는 적용하지 않는다.
- 규칙 2 YAML 오류 문구: PyYAML 의 여러 줄 오류 문구와 Rust 의 한 줄 문구는 경고 줄 괄호
  `(ScannerError: …)` 안만 다르다. 양쪽 괄호 안을 같은 자리 표시로 바꾼다. 엄격 읽기가 잡지 않은 YAML 오류도 이 규칙이
  본다(T-1113): 종료 코드 1, 표준 출력 같음, Python 표준 오류가 PyYAML 예외(`yaml.` 으로 시작하는 예외 이름)로 끝나는
  traceback 하나이고 Rust 표준 오류가 그 앞 줄들과 같은 줄 뒤에 같은 예외 이름의 `[엔진 오류] <이름>: …` 한 줄로 끝날 때.
- 규칙 3 엔진 오류 줄: Python 이 잡지 않은 예외의 traceback 을 Rust 의 `[엔진 오류] <예외>` 한 줄로 맞춘다. 예외 이름 앞의
  모듈 경로(`subprocess.`, `pm_engine.domain.delegate_errors.`)는 떼고 `…Error` 와 `TimeoutExpired` 를 받는다.
- 규칙 4 인자 해석 오류 문구: 두 판 종료 코드가 모두 2 이고 표준 출력이 같으며, Python 표준 오류 전체가 argparse
  오류 꼴(`usage: …` 로 시작해 `board.py …: error: …` 로 끝남)이고 Rust 표준 오류 전체가 clap 오류 꼴(`error: …` 로
  시작해 `For more information, try '--help'.` 로 끝남)일 때 두 표준 오류를 같은 자리 표시로 바꾼다.
- 규칙 5 id 없는 티켓(T-1113 다른 동작 1): Python 종료 코드 1 이고 표준 오류 traceback 끝 줄이 `KeyError: 'id'`, Rust 종료
  코드 0, Python 표준 출력이 Rust 표준 출력의 앞부분, traceback 을 뗀 Python 표준 오류가 Rust 표준 오류의 앞부분일 때.
  종료 코드가 다른 사례라 `explain_exit` 로 따로 본다(`judge` 의 종료 코드 비교 앞).
- 규칙 6 머리말이 매핑이 아님(T-1113 다른 동작 2): 두 판 종료 코드 1, 표준 출력 같음, Python traceback 끝 줄이 머리말 첫
  접근 자리의 세 꼴(`AttributeError: '<형>' object has no attribute 'get'`, `TypeError: '<형>' object does not support item
  assignment`, `TypeError: list indices must be integers or slices, not str`(형 list)) 가운데 하나, Rust 표준 오류 끝 줄이
  `[엔진 오류] TypeError: 티켓 frontmatter 가 매핑이 아닙니다 — <경로> (<형>)` 이고 두 형 이름이 같을 때. 그 앞 줄들은 같아야 한다.
"""
import os
import re

RULE_LINE_ENDING = "줄 끝"
RULE_YAML_ERROR_TEXT = "YAML 오류 문구"
RULE_ENGINE_ERROR_LINE = "엔진 오류 줄"
RULE_PARSE_ERROR_TEXT = "인자 해석 오류 문구"
RULE_NO_ID = "id 없는 티켓"
RULE_NON_MAPPING = "머리말이 매핑이 아님"
# 쓰는 명령 시나리오의 끝 상태 규칙 — Rust `prefix delete` 는 비운 등록부를 board git 에 커밋한다(Python 은 커밋하지 않아
# 다음 동기에도 원격에 오르지 않는다, T-1115 설계와 다른 점). 작업 트리와 원격이 같고 board git 커밋만 다를 때만 맞는다.
RULE_PREFIX_DELETE_COMMIT = "prefix delete 커밋"
# `idea list` 의 글 아닌 title — Python 은 값 꼴마다 다른 traceback(`'int' object is not subscriptable`, list 는 format 오류,
# dict 는 `KeyError: slice(…)`), Rust 는 칸·파일·형 이름을 말하는 엔진 오류 한 줄. 형 이름이 같을 때만 맞는다.
RULE_IDEA_TITLE = "idea 제목 꼴"
RULE_NAMES = (RULE_LINE_ENDING, RULE_YAML_ERROR_TEXT, RULE_ENGINE_ERROR_LINE, RULE_PARSE_ERROR_TEXT, RULE_NO_ID,
              RULE_NON_MAPPING, RULE_PREFIX_DELETE_COMMIT, RULE_IDEA_TITLE)
PARSE_ERROR_EXIT_CODE = 2

_PYTHON_TEXT_OUTPUT_TRANSLATES_NEWLINE = os.name == "nt"
# 경고 줄의 괄호는 다음 안내 줄(`  · frontmatter …`) 바로 앞에서 닫힌다.
_YAML_ERROR_RE = re.compile(
    r"\((ScannerError|ParserError|ComposerError|ConstructorError|ReaderError): .*?\)\n(?=  · )", re.S
)
# 잡지 않은 PyYAML 예외 — 프레임 줄 뒤 첫 들여쓰지 않은 줄이 `yaml.…<이름>: …` 이고 그 뒤 위치 글 줄들이 끝까지 이어진다.
# 위치 글 줄에 다른 traceback 이나 예외 연쇄 안내가 끼면 맞지 않는다(traceback 중간에만 YAML 예외가 있는 꼴).
_YAML_TRACEBACK_RE = re.compile(
    r"Traceback \(most recent call last\):\n(?:[ \t][^\n]*\n)*yaml\.(?:[a-z_]+\.)*"
    r"(ScannerError|ParserError|ComposerError|ConstructorError|ReaderError): [^\n]*\n"
    r"(?:(?!Traceback \(most recent call last\):|During handling of the above exception|"
    r"The above exception was the direct cause)[^\n]*\n)*\Z"
)
_YAML_ENGINE_LINE_RE = re.compile(
    r"\[엔진 오류\] (ScannerError|ParserError|ComposerError|ConstructorError|ReaderError): [^\n]*\n\Z"
)
_YAML_TRACEBACK_PLACEHOLDER = "<YAML 예외 {}>\n"
_TRACEBACK_RE = re.compile(
    r"Traceback \(most recent call last\):\n(?:[ \t][^\n]*\n)*(?:[A-Za-z_][A-Za-z0-9_]*\.)*((?:[A-Za-z]+Error|TimeoutExpired): [^\n]*)\n"
)
# traceback 덩어리 하나(끝 줄 포함) — 규칙 5·6 이 끝 줄을 읽고 떼는 데 쓴다.
_TRACEBACK_BLOCK_RE = re.compile(r"Traceback \(most recent call last\):\n(?:[ \t][^\n]*\n)*([^\n]*)\n\Z")
_NO_ID_LAST_LINE = "KeyError: 'id'"
_NON_MAPPING_PYTHON_RES = (
    re.compile(r"\AAttributeError: '([a-z]+)' object has no attribute 'get'\Z"),
    re.compile(r"\ATypeError: '([a-z]+)' object does not support item assignment\Z"),
    re.compile(r"\ATypeError: list indices must be integers or slices, not str\Z"),
)
_NON_MAPPING_RUST_RE = re.compile(r"\[엔진 오류\] TypeError: 티켓 frontmatter 가 매핑이 아닙니다 — [^\n]* \(([a-z]+)\)\n\Z")
_NON_MAPPING_PLACEHOLDER = "<머리말 매핑 아님 {}>\n"
_IDEA_TITLE_PYTHON_RES = (
    (re.compile(r"\ATypeError: '([a-z.]+)' object is not subscriptable\Z"), None),
    (re.compile(r"\ATypeError: unsupported format string passed to list\.__format__\Z"), "list"),
    (re.compile(r"\AKeyError: slice\(None, 60, None\)\Z"), "dict"),
)
_IDEA_TITLE_RUST_RE = re.compile(r"\[엔진 오류\] TypeError: idea 머리말 title 이 글이 아닙니다 — [^\n]* \(([a-z.]+)\)\n\Z")
_IDEA_TITLE_PLACEHOLDER = "<idea 제목 꼴 {}>\n"
_ARGPARSE_ERROR_RE = re.compile(r"\Ausage: [^\n]*\n(?:[^\n]*\n)*?board\.py(?: [a-z-]+)*: error: [^\n]*\n\Z")
_CLAP_ERROR_RE = re.compile(r"\Aerror: [^\n]*\n(?:[^\n]*\n)*For more information, try '--help'\.\n\Z")
_PARSE_ERROR_PLACEHOLDER = "<인자 해석 오류>\n"


def _line_ending(python_bytes: bytes, applied: set[str]) -> bytes:
    if not _PYTHON_TEXT_OUTPUT_TRANSLATES_NEWLINE or b"\r\n" not in python_bytes:
        return python_bytes
    applied.add(RULE_LINE_ENDING)
    return python_bytes.replace(b"\r\n", b"\n")


def _yaml_traceback(python_text: str, rust_text: str) -> tuple[str, str] | None:
    """규칙 2(잡지 않은 YAML 오류) — 두 표준 오류 끝의 오류 덩어리를 같은 자리 표시로 바꾼다(예외 이름이 같을 때)."""
    python_block = _YAML_TRACEBACK_RE.search(python_text)
    rust_line = _YAML_ENGINE_LINE_RE.search(rust_text)
    if python_block is None or rust_line is None or python_block.group(1) != rust_line.group(1):
        return None
    placeholder = _YAML_TRACEBACK_PLACEHOLDER.format(python_block.group(1))
    return python_text[:python_block.start()] + placeholder, rust_text[:rust_line.start()] + placeholder


def _idea_title(python_text: str, rust_text: str) -> tuple[str, str] | None:
    """규칙 8 — 두 표준 오류 끝의 오류 덩어리를 같은 자리 표시로 바꾼다(형 이름이 같을 때)."""
    python_block = _TRACEBACK_BLOCK_RE.search(python_text)
    rust_line = _IDEA_TITLE_RUST_RE.search(rust_text)
    if python_block is None or rust_line is None:
        return None
    python_type = None
    for pattern, fixed in _IDEA_TITLE_PYTHON_RES:
        found = pattern.match(python_block.group(1))
        if found:
            python_type = fixed or found.group(1)
            break
    if python_type is None or python_type != rust_line.group(1):
        return None
    placeholder = _IDEA_TITLE_PLACEHOLDER.format(python_type)
    return python_text[:python_block.start()] + placeholder, rust_text[:rust_line.start()] + placeholder


def _non_mapping(python_text: str, rust_text: str) -> tuple[str, str] | None:
    """규칙 6 — 두 표준 오류 끝의 오류 덩어리를 같은 자리 표시로 바꾼다(형 이름이 같을 때)."""
    python_block = _TRACEBACK_BLOCK_RE.search(python_text)
    rust_line = _NON_MAPPING_RUST_RE.search(rust_text)
    if python_block is None or rust_line is None:
        return None
    python_type = None
    for index, pattern in enumerate(_NON_MAPPING_PYTHON_RES):
        found = pattern.match(python_block.group(1))
        if found:
            python_type = "list" if index == 2 else found.group(1)
            break
    if python_type is None or python_type != rust_line.group(1):
        return None
    placeholder = _NON_MAPPING_PLACEHOLDER.format(python_type)
    return python_text[:python_block.start()] + placeholder, rust_text[:rust_line.start()] + placeholder


def explain_exit(python_stdout: bytes, python_stderr: bytes, rust_stdout: bytes, rust_stderr: bytes,
                 python_returncode: int, rust_returncode: int) -> list[str] | None:
    """종료 코드가 다른 사례의 규칙 5. 설명되면 규칙 이름 목록, 아니면 None."""
    if (python_returncode, rust_returncode) != (1, 0):
        return None
    applied: set[str] = set()
    python_out = _line_ending(python_stdout, applied)
    python_err = _line_ending(python_stderr, applied).decode("utf-8", "replace")
    block = _TRACEBACK_BLOCK_RE.search(python_err)
    if block is None or block.group(1) != _NO_ID_LAST_LINE:
        return None
    python_prefix = python_err[:block.start()]
    rust_err = _line_ending(rust_stderr, applied).decode("utf-8", "replace")
    python_masked = _YAML_ERROR_RE.sub(r"(\1: <문구>)\n", python_prefix)
    rust_masked = _YAML_ERROR_RE.sub(r"(\1: <문구>)\n", rust_err)
    if python_masked != python_prefix or rust_masked != rust_err:
        applied.add(RULE_YAML_ERROR_TEXT)
    if not rust_stdout.startswith(python_out) or not rust_masked.startswith(python_masked):
        return None
    applied.add(RULE_NO_ID)
    return [name for name in RULE_NAMES if name in applied]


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
    if returncode == 1:
        replaced = _non_mapping(python_text, rust_text)
        if replaced is not None:
            applied.add(RULE_NON_MAPPING)
            python_text, rust_text = replaced
        replaced = _idea_title(python_text, rust_text)
        if replaced is not None:
            applied.add(RULE_IDEA_TITLE)
            python_text, rust_text = replaced
        replaced = _yaml_traceback(python_text, rust_text)
        if replaced is not None:
            applied.add(RULE_YAML_ERROR_TEXT)
            python_text, rust_text = replaced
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


def self_check() -> int:
    """규칙 자체 시험 — 설명해야 할 쌍과 설명하면 안 되는 쌍(조건 하나씩 어긋남). 확인한 쌍 수를 돌려주고 틀리면 예외."""
    tb = "Traceback (most recent call last):\n  File \"x.py\", line 1, in <module>\n    f()\n"
    rust_nm = "[엔진 오류] TypeError: 티켓 frontmatter 가 매핑이 아닙니다 — a/T-9.md (list)\n"
    yaml_tail = ("yaml.scanner.ScannerError: while scanning a quoted scalar\n  in \"<unicode string>\", line 2, column 8:\n"
                 "    title: \"x\n           ^\nfound unexpected end of stream\n")
    rust_yaml = "[엔진 오류] ScannerError: while scanning a quoted scalar, found unexpected end of stream\n"
    noid_py = (b"  [open   ] T-1\n", ("앞\n" + tb + "KeyError: 'id'\n").encode())
    noid_rs = (b"  [open   ] T-1\n  [blocked] T-9\n", "앞\n뒤\n".encode())
    idea_rs = "[엔진 오류] TypeError: idea 머리말 title 이 글이 아닙니다 — w/ideas/open/0001-x.md ({})\n"
    cases = [
        (explain(b"a\n", (tb + "TypeError: 'int' object is not subscriptable\n").encode(), b"a\n",
                 idea_rs.format("int").encode(), 1), [RULE_IDEA_TITLE]),
        (explain(b"", (tb + "KeyError: slice(None, 60, None)\n").encode(), b"", idea_rs.format("dict").encode(), 1),
         [RULE_IDEA_TITLE]),
        (explain(b"", (tb + "TypeError: unsupported format string passed to list.__format__\n").encode(), b"",
                 idea_rs.format("list").encode(), 1), [RULE_IDEA_TITLE]),
        (explain(b"", (tb + "TypeError: 'int' object is not subscriptable\n").encode(), b"", idea_rs.format("float").encode(), 1),
         None),
        (explain(b"", (tb + "TypeError: 'int' object is not subscriptable\n").encode(), b"", idea_rs.format("int").encode(), 2),
         None),
        (explain(b"x", (tb + "TypeError: 'int' object is not subscriptable\n").encode(), b"y", idea_rs.format("int").encode(), 1),
         None),
        (explain_exit(*noid_py, *noid_rs, 1, 0), [RULE_NO_ID]),
        (explain_exit(noid_py[0], ("경고: x (ScannerError: 파이썬 글)\n  · 안내\n" + tb + "KeyError: 'id'\n").encode(), noid_rs[0],
                      "경고: x (ScannerError: 러스트 글)\n  · 안내\n뒤\n".encode(), 1, 0), [RULE_YAML_ERROR_TEXT, RULE_NO_ID]),
        (explain_exit(*noid_py, *noid_rs, 1, 1), None),
        (explain_exit(*noid_py, *noid_rs, 2, 0), None),
        (explain_exit(b"  [open   ] T-2\n", noid_py[1], *noid_rs, 1, 0), None),
        (explain_exit(noid_py[0], ("다른\n" + tb + "KeyError: 'id'\n").encode(), *noid_rs, 1, 0), None),
        (explain_exit(noid_py[0], (tb + "KeyError: 'x'\n").encode(), *noid_rs, 1, 0), None),
        (explain(b"", ("경고\n" + tb + "TypeError: list indices must be integers or slices, not str\n").encode(), b"",
                 ("경고\n" + rust_nm).encode(), 1), [RULE_NON_MAPPING]),
        (explain(b"", (tb + "AttributeError: 'str' object has no attribute 'get'\n").encode(), b"", rust_nm.encode(), 1), None),
        (explain(b"", (tb + "TypeError: list indices must be integers or slices, not str\n").encode(), b"", rust_nm.encode(), 2),
         None),
        (explain(b"x", (tb + "TypeError: list indices must be integers or slices, not str\n").encode(), b"y", rust_nm.encode(),
                 1), None),
        (explain(b"", ("다른\n" + tb + "TypeError: list indices must be integers or slices, not str\n").encode(), b"",
                 rust_nm.encode(), 1), None),
        (explain(b"", (tb + "subprocess.TimeoutExpired: Command '[x]' timed out after 30 seconds\n").encode(), b"",
                 "[엔진 오류] TimeoutExpired: Command '[x]' timed out after 30 seconds\n".encode(), 1), [RULE_ENGINE_ERROR_LINE]),
        (explain(b"", (tb + "pm_engine.domain.delegate_errors.DelegateError: 글\n").encode(), b"",
                 "[엔진 오류] DelegateError: 글\n".encode(), 1), [RULE_ENGINE_ERROR_LINE]),
        (explain(b"", (tb + "TimeoutExpired: a\n").encode(), b"", "[엔진 오류] TimeoutExpired: b\n".encode(), 1), None),
        (explain(b"o", ("앞\n" + tb + yaml_tail).encode(), b"o", ("앞\n" + rust_yaml).encode(), 1), [RULE_YAML_ERROR_TEXT]),
        (explain(b"o", (tb + "ValueError: while scanning a quoted scalar\n  in x\n").encode(), b"o", rust_yaml.encode(), 1),
         None),
        (explain(b"o", (tb + yaml_tail).encode(), b"o", rust_yaml.encode(), 2), None),
        (explain(b"o", (tb + yaml_tail).encode(), b"o", (rust_yaml + "더\n").encode(), 1), None),
        (explain(b"o", (tb + yaml_tail).encode(), b"o", ("더\n" + rust_yaml).encode(), 1), None),
        (explain(b"o", (tb + yaml_tail + "\nDuring handling of the above exception, another exception occurred:\n\n" + tb
                        + "KeyError: 'x'\n").encode(), b"o", rust_yaml.encode(), 1), None),
        (explain(b"o", (tb + yaml_tail).encode(), b"o", rust_yaml.replace("ScannerError", "ParserError").encode(), 1), None),
        (explain(b"o", (tb + yaml_tail).encode(), b"p", rust_yaml.encode(), 1), None),
    ]
    for index, (got, want) in enumerate(cases):
        if got != want:
            raise AssertionError(f"규칙 자체 시험 {index}: {got} != {want}")
    return len(cases)
