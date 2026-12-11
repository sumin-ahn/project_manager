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
  오류 꼴(`usage: …` 로 시작해 `<프로그램> …: error: …` 로 끝남, 프로그램은 Python 파서에 박힌 `board.py`·`pm-config`·
  `worktree_pool.py`)이고 Rust 표준 오류 전체가 clap 오류 꼴(`error: …` 로
  시작해 `For more information, try '--help'.` 로 끝남)일 때 두 표준 오류를 같은 자리 표시로 바꾼다.
- 규칙 5 id 없는 티켓(T-1113 다른 동작 1): Python 종료 코드 1 이고 표준 오류 traceback 끝 줄이 `KeyError: 'id'`, Rust 종료
  코드 0, Python 표준 출력이 Rust 표준 출력의 앞부분, traceback 을 뗀 Python 표준 오류가 Rust 표준 오류의 앞부분일 때.
  종료 코드가 다른 사례라 `explain_exit` 로 따로 본다(`judge` 의 종료 코드 비교 앞).
- 규칙 6 머리말이 매핑이 아님(T-1113 다른 동작 2): 두 판 종료 코드 1, 표준 출력 같음, Python traceback 끝 줄이 머리말 첫
  접근 자리의 세 꼴(`AttributeError: '<형>' object has no attribute 'get'`, `TypeError: '<형>' object does not support item
  assignment`, `TypeError: list indices must be integers or slices, not str`(형 list)) 가운데 하나, Rust 표준 오류 끝 줄이
  `[엔진 오류] TypeError: 티켓 frontmatter 가 매핑이 아닙니다 — <경로> (<형>)` 이고 두 형 이름이 같을 때. 그 앞 줄들은 같아야 한다.
- 규칙 5 의 lint 갈래(T-1117 다른 동작 4): 종료 코드가 (1, 1) 이고 Rust 표준 출력에 lint 머리 줄(`⚠️  N lint issue(s)`)이
  있을 때도 규칙 5 와 같은 조건(traceback 끝 줄, 두 표준 출력·표준 오류의 앞부분, YAML 글 가리기)으로 설명한다.
- 미룬 검사(T-1117, 2단계 설계 표 9.2 9번): Rust `lint --blocking` 은 pre-push 훅 낡음 검사를 하지 않는다(7단계). Python
  표준 오류에서 `pre-push 훅: ` 으로 시작하는 줄을 뺀 뒤 비교한다. 거절(종료 코드·표준 출력이 다름)은 설명하지 않는다.
- 옮기지 않는 키의 lint 갈래(T-1117 다른 동작 3, 3단계 설계 표 7.7 12번): Rust 키 표에 `runtime.py` 가 없어 Rust `lint` 표준
  출력의 `[local-conf-unknown-key]` 줄 키 목록에 `` `runtime.py` `` 가 더 있다. 그 키를 목록에서 빼고(목록이 비면 줄을 빼고 머리
  줄의 총수를 1 줄임) 비교한다. `refresh` 의 건수 줄은 장치가 같은 상태에서 Rust `lint` 를 한 번 더 돌려 모르는 키 줄이
  `runtime.py` 하나뿐일 때만 Rust 건수에서 1 을 뺀다(`refresh_count_adjust`).
- 규칙 9 미룬 훅 설치(T-1118 설계 D1, 7단계까지): Python 판만 내는 보호 훅 줄을 Python 쪽에서만 지운다. 표준 출력의
  `✓ 보호 브랜치 pre-push + pre-commit 훅 ` 으로 시작하는 줄, 표준 오류의 `[경고] 보호 브랜치 훅 sidecar 를 ` 으로 시작하는 줄과
  그 뒤 `  → 재실행(멱등): ` 줄, 표준 출력(`repo protected` 보기)의 `  훅 sidecar: ` 로 시작하는 줄과 바로 뒤 `    → ` 로 시작하는
  줄(있으면). Rust 가 그 줄을 내면 차이로 남는다.
  끝 상태의 훅 자리(`.local/repo-hooks/`, bare 설정 `core.hookspath`)는 대조가 두 판 모두에서 뺀다.
- 규칙 10 닫힌 표준 출력 슬롯 만들기(T-1118 설계 D2, 9단계까지): 닫힌 표준 출력 사례에서 Python 종료 코드 1, Python 표준 오류에
  `git worktree add failed for '` 와 `(rc=141` 이 있고, Rust 종료 코드 0 이며 Rust 끝 상태에만 있는 슬롯이 대여 기록에 있을 때.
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
RULE_DEFERRED_CHECK = "미룬 검사"
RULE_UNPORTED_KEY = "옮기지 않는 키"
RULE_DEFERRED_HOOKS = "미룬 훅 설치"
RULE_CLOSED_STDOUT_SLOT = "닫힌 표준 출력 슬롯 만들기"
RULE_NAMES = (RULE_LINE_ENDING, RULE_YAML_ERROR_TEXT, RULE_ENGINE_ERROR_LINE, RULE_PARSE_ERROR_TEXT, RULE_NO_ID,
              RULE_NON_MAPPING, RULE_PREFIX_DELETE_COMMIT, RULE_IDEA_TITLE, RULE_DEFERRED_CHECK, RULE_UNPORTED_KEY,
              RULE_DEFERRED_HOOKS, RULE_CLOSED_STDOUT_SLOT)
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
_ARGPARSE_ERROR_RE = re.compile(
    r"\Ausage: [^\n]*\n(?:[^\n]*\n)*?(?:board\.py|pm-config|worktree_pool\.py)(?: [a-z-]+)*: error: [^\n]*\n\Z")
_CLAP_ERROR_RE = re.compile(r"\Aerror: [^\n]*\n(?:[^\n]*\n)*For more information, try '--help'\.\n\Z")
_PARSE_ERROR_PLACEHOLDER = "<인자 해석 오류>\n"
_LINT_HEAD_RE = re.compile(r"^⚠️  (\d+) lint issue\(s\)(.*)$", re.M)
_DEFERRED_CHECK_PREFIX = "pre-push 훅: "
_UNPORTED_KEY = "`runtime.py`"
_UNKNOWN_KEY_LINE_RE = re.compile(r"^(\s*(?:✗ )?\[local-conf-unknown-key\] [^\n]*?엔진이 모르는 local\.conf 키: )([^\n]*?)"
                                  r"( \(오타 또는 폐기 키[^\n]*)\n", re.M)


_HOOK_STDOUT_PREFIX = "✓ 보호 브랜치 pre-push + pre-commit 훅 "
_HOOK_PAIRS = (("[경고] 보호 브랜치 훅 sidecar 를 ", "  → 재실행(멱등): "), ("  훅 sidecar: ", "    → "))
_CLOSED_STDOUT_MARKS = ("git worktree add failed for '", "(rc=141")


def _without_hook_lines(data: bytes) -> bytes:
    """보호 훅 줄(머리 줄과, 바로 뒤가 짝 줄이면 그 줄)을 지운다."""
    kept, follow = [], None
    for line in data.decode("utf-8", "replace").splitlines(keepends=True):
        if follow is not None and line.startswith(follow):
            follow = None
            continue
        follow = next((after for head, after in _HOOK_PAIRS if line.startswith(head)), None)
        if follow is None and not line.startswith(_HOOK_STDOUT_PREFIX):
            kept.append(line)
    return "".join(kept).encode("utf-8")


def strip_deferred_hooks(python_stdout: bytes, python_stderr: bytes) -> tuple[bytes, bytes, bool]:
    """규칙 9 — Python 출력(두 흐름)에서 보호 훅 줄을 지운다. (표준 출력, 표준 오류, 지운 줄이 있었나)."""
    stdout, stderr = _without_hook_lines(python_stdout), _without_hook_lines(python_stderr)
    if (stdout, stderr) == (python_stdout, python_stderr):
        return python_stdout, python_stderr, False
    return stdout, stderr, True


def explain_closed_stdout_slot(python_returncode: int, python_stderr: bytes, rust_returncode: int,
                               rust_has_new_slot: bool) -> bool:
    """규칙 10 — 닫힌 표준 출력의 `worktree add`: Python 은 git 이 SIGPIPE(141)로 죽어 1, Rust 는 슬롯을 만들고 0."""
    text = python_stderr.decode("utf-8", "replace")
    return (python_returncode == 1 and all(mark in text for mark in _CLOSED_STDOUT_MARKS) and rust_returncode == 0
            and rust_has_new_slot)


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


def _without_unported_key(rust_stdout: bytes, applied: set[str]) -> bytes:
    """옮기지 않는 키의 lint 갈래 — Rust 모르는 키 줄에서 `runtime.py` 를 빼고, 목록이 비면 줄을 빼고 머리 줄 총수를 줄인다."""
    text = rust_stdout.decode("utf-8", "replace")
    removed_lines = 0

    def strip_key(match: re.Match) -> str:
        nonlocal removed_lines
        keys = match.group(2).split(", ")
        if _UNPORTED_KEY not in keys:
            return match.group(0)
        kept = [key for key in keys if key != _UNPORTED_KEY]
        if not kept:
            removed_lines += 1
            return ""
        return f"{match.group(1)}{', '.join(kept)}{match.group(3)}\n"

    stripped = _UNKNOWN_KEY_LINE_RE.sub(strip_key, text)
    if stripped == text:
        return rust_stdout
    applied.add(RULE_UNPORTED_KEY)
    if removed_lines:
        head = _LINT_HEAD_RE.search(stripped)
        total = int(head.group(1)) - removed_lines if head else 0
        if head is None or total < 1:
            return rust_stdout
        stripped = stripped[:head.start()] + f"⚠️  {total} lint issue(s){head.group(2)}" + stripped[head.end():]
    return stripped.encode("utf-8")


def _without_deferred_check(python_text: str, applied: set[str]) -> str:
    """미룬 검사 — Python 표준 오류의 `pre-push 훅: ` 줄을 뺀다."""
    lines = python_text.splitlines(keepends=True)
    kept = [line for line in lines if not line.startswith(_DEFERRED_CHECK_PREFIX)]
    if len(kept) == len(lines):
        return python_text
    applied.add(RULE_DEFERRED_CHECK)
    return "".join(kept)


def refresh_count_adjust(rust_lint_stdout: bytes) -> int:
    """옮기지 않는 키의 `refresh` 갈래 — 같은 상태의 Rust `lint` 표준 출력에서 모르는 키 줄의 목록이 `runtime.py` 하나뿐이면 Rust
    건수에서 뺄 수 1(그 finding 은 Python 에 없다). 다른 키가 함께 있으면 finding 수가 같아 0."""
    for found in _UNKNOWN_KEY_LINE_RE.finditer(rust_lint_stdout.decode("utf-8", "replace")):
        if found.group(2).split(", ") == [_UNPORTED_KEY]:
            return 1
    return 0


def explain_exit(python_stdout: bytes, python_stderr: bytes, rust_stdout: bytes, rust_stderr: bytes,
                 python_returncode: int, rust_returncode: int) -> list[str] | None:
    """종료 코드가 다른 사례의 규칙 5. 설명되면 규칙 이름 목록, 아니면 None."""
    if (python_returncode, rust_returncode) != (1, 0):
        return None
    return _explain_no_id(python_stdout, python_stderr, rust_stdout, rust_stderr)


def _explain_no_id(python_stdout: bytes, python_stderr: bytes, rust_stdout: bytes, rust_stderr: bytes) -> list[str] | None:
    """규칙 5 의 공통 조건(종료 코드는 부르는 쪽이 본다)."""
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

    표준 출력에는 규칙 1 과 옮기지 않는 키, 표준 오류에는 규칙 1~4·6·8 과 미룬 검사를 적용한다. `returncode` 는 두 판에 같은
    종료 코드다(다르면 호출하는 쪽이 규칙 없이 차이로 본다). 종료 코드 1 이고 Rust 표준 출력에 lint 머리 줄이 있으면 규칙 5 의
    lint 갈래도 본다.
    """
    if returncode == 1 and _LINT_HEAD_RE.search(rust_stdout.decode("utf-8", "replace")):
        no_id = _explain_no_id(python_stdout, python_stderr, rust_stdout, rust_stderr)
        if no_id is not None:
            return no_id
    applied: set[str] = set()
    rust_stdout = _without_unported_key(rust_stdout, applied)
    if _line_ending(python_stdout, applied) != rust_stdout:
        return None
    python_text = _without_deferred_check(_line_ending(python_stderr, applied).decode("utf-8", "replace"), applied)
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
    lint_py = "대상 저장소: h (PM 홈)\n⚠️  1 lint issue(s):\n  [thin] T-1: x\n".encode()
    unknown = "  [local-conf-unknown-key] .project_manager/local.conf: 엔진이 모르는 local.conf 키: {} (오타 또는 폐기 키 — x)\n"
    lint_rs_one = ("대상 저장소: h (PM 홈)\n⚠️  2 lint issue(s):\n  [thin] T-1: x\n"
                   + unknown.format("`runtime.py`")).encode()
    lint_py_two = ("대상 저장소: h (PM 홈)\n⚠️  2 lint issue(s):\n  [thin] T-1: x\n" + unknown.format("`zz`")).encode()
    lint_rs_two = ("대상 저장소: h (PM 홈)\n⚠️  2 lint issue(s):\n  [thin] T-1: x\n"
                   + unknown.format("`runtime.py`, `zz`")).encode()
    noid_lint_rs = (b"  [open   ] T-1\n\xe2\x9a\xa0\xef\xb8\x8f  3 lint issue(s):\n", "앞\n뒤\n".encode())
    hook_line = "pre-push 훅: 훅 디렉토리를 해소하지 못해 낡음 검사를 건너뛴다\n"
    cases = [
        (explain(lint_py, b"", lint_rs_one, b"", 1), [RULE_UNPORTED_KEY]),
        (explain(lint_py_two, b"", lint_rs_two, b"", 1), [RULE_UNPORTED_KEY]),
        (explain(lint_py, b"", lint_rs_one.replace(b"runtime.py", b"runtime.px"), b"", 1), None),
        (explain(lint_py, b"", lint_rs_one.replace(b"2 lint", b"3 lint"), b"", 1), None),
        (explain(b"o", ("앞\n" + hook_line).encode(), b"o", "앞\n".encode(), 1), [RULE_DEFERRED_CHECK]),
        (explain(b"o", ("앞\n" + hook_line).encode(), b"p", "앞\n".encode(), 1), None),
        (explain(b"o", ("앞\n " + hook_line).encode(), b"o", "앞\n".encode(), 1), None),
        (explain(*noid_py, *noid_lint_rs, 1), [RULE_NO_ID]),
        (explain(noid_py[0], noid_py[1], noid_lint_rs[0].replace(b"lint issue", b"lint issues"), noid_lint_rs[1], 1), None),
        (explain(noid_py[0], (tb + "KeyError: 'x'\n").encode(), *noid_lint_rs, 1), None),
        (refresh_count_adjust(lint_rs_one), 1),
        (refresh_count_adjust(lint_rs_two), 0),
        (refresh_count_adjust(lint_py), 0),
        (refresh_count_adjust(lint_rs_one.replace(b"[local-conf-unknown-key]", b"[local-conf]")), 0),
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
    hook_out = "✓ 등록\n✓ 보호 브랜치 pre-push + pre-commit 훅 설치: code.\n".encode()
    hook_err = "[경고] 보호 브랜치 훅 sidecar 를 못 썼다\n  → 재실행(멱등): x\n뒤\n".encode()
    closed_err = b"[\xec\xa4\x91\xeb\x8b\xa8] git worktree add failed for 'work/code_1' (rc=141): x\n"
    cases += [
        (strip_deferred_hooks(hook_out, hook_err), ("✓ 등록\n".encode(), "뒤\n".encode(), True)),
        (strip_deferred_hooks("✓ 등록\n".encode(), "뒤\n".encode()), ("✓ 등록\n".encode(), "뒤\n".encode(), False)),
        (strip_deferred_hooks(b"", "  훅 sidecar: a\n    → b\n    → c\n".encode()), (b"", "    → c\n".encode(), True)),
        (explain_closed_stdout_slot(1, closed_err, 0, True), True),
        (explain_closed_stdout_slot(1, closed_err, 1, True), False),
        (explain_closed_stdout_slot(1, closed_err, 0, False), False),
        (explain_closed_stdout_slot(1, closed_err.replace(b"141", b"128"), 0, True), False),
        (explain(b"", "usage: pm-config repo add [-h]\npm-config repo add: error: the following arguments are required: name\n".encode(),
                 b"", b"error: x\n\nFor more information, try '--help'.\n", 2), [RULE_PARSE_ERROR_TEXT]),
        (explain(b"", "usage: worktree_pool.py [-h]\nworktree_pool.py: error: x\n".encode(),
                 b"", b"error: x\n\nFor more information, try '--help'.\n", 2), [RULE_PARSE_ERROR_TEXT]),
        (explain(b"", "usage: other.py [-h]\nother.py: error: x\n".encode(),
                 b"", b"error: x\n\nFor more information, try '--help'.\n", 2), None),
    ]
    for index, (got, want) in enumerate(cases):
        if got != want:
            raise AssertionError(f"규칙 자체 시험 {index}: {got} != {want}")
    return len(cases)
