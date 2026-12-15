"""셸·git 명령 판정 규칙(R7-01)을 Python 판으로 입력마다 돌린 결과를 hex 로 적는다 (Rust `shell_parity` 대조 입력).

사용: python3 -B tools/twoway/gen_shell_cases.py [--engine <엔진 tools 폴더>] [--out <파일>] [--check] [--collect]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/shell_cases.hex` 다.

- `--collect`: 표본을 다시 모아 `tools/twoway/cases/shell_commands.json` 에 고정한다. 표본은 셋이다. (1) 손 표본
  (`shell_inputs.HAND`). (2) 출하 문서 명령(`templates/*/**/*.md`, `docs/*.md`, `ADOPT.md`, `README.md`,
  `.project_manager/wiki/*.md` 의 코드 블록 줄과 공백이 든 백틱 글). (3) 기록 장치 `shell_inputs.py` 를 실어 Python 시험 7개
  파일(`RECORDED_TESTS`)을 pytest 로 돌려 모은 대상 함수 입력. 시험 임시 폴더는 `/t`, 저장소 뿌리는 `/r` 로 바꾸고, 그 밖에 이
  기계의 경로·실행 파일·전자우편 꼴이 남은 입력은 빼고 수를 찍는다. 고정 표본이라 뒤에 문서·시험이 바뀌어도 `--check` 는
  그대로다.
- `--check`: 파일을 쓰지 않고 다시 만든 바이트가 저장소 자료와 같은지 본다(다르면 종료 코드 1).

한 줄은 `묶음<TAB>Rust 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. JSON 은 `json.dumps(ensure_ascii=False,
separators=(",", ":"))`. 결과는 `{"value": 값}` 이거나 `{"raise": 예외 이름, "text": 글}` 이다(튜플은 목록, 이름 붙은 튜플은
칸 차례 목록, 경로는 글). 묶음은 `BUNDLES` 다. `read` 는 명령 × 문법 셋의 판독 단계 합본, `read_windows` 는 손 표본을
`PureWindowsPath` 로 읽은 같은 합본이다. Rust 판이 다르게 가는 입력(설계 D2·D4·D6·D7·D8 과 PM 확인 2 의 이름)은 파이썬으로만
돌려 묶음마다 "다른 동작으로 뺀 입력" 수를 찍는다. D3·D9·D10 과 엔진 호출 모양 바뀜은 자료에 넣지 않는다(단위 시험). D1 은
Rust 판이 Python `\\s` 와 같은 공백 집합을 써서 없다. D5 는 좁은 규칙(간접 글에서 git 낱말 바로 뒤, 공백·탭만 사이인 삭제 낱말은
삭제 호출이 아님)이고 그 입력은 D5 로 뺀다. find 의 삭제 동작 뒤 이름 식(리뷰 F-002)이 Python 판과 다르게 가는 argv 는 `F2` 로 뺀다.
D4·D5·D8·F2 로만 빠진 판독은 통째로 빼지 않고 앞 다섯 칸(heredoc·줄 이음·앞 거르기)만 `shell_read_head` 줄로 싣는다. heredoc `<<` 가
따옴표·escape 친 낱말인 판독(`D8<<`)은 heredoc 칸부터 갈리므로 통째로 뺀다.

끝에 묶음별 줄 수, 바이트, 대상 함수별 지나지 않은 줄과 `지나지 않은 줄 합계` 를 찍는다. 실패(rc 1): 0줄 묶음, 모르는 묶음,
지나지 않은 줄 1 이상, 자료에 이 기계의 경로가 남음, `--check` 의 바이트 다름. Windows 에서는 돌지 않는다(Python 의 `Path` 가
POSIX 여야 `read` 묶음이 Linux 기준이다).
"""
import sys

sys.dont_write_bytecode = True  # python3 -I 는 PYTHONDONTWRITEBYTECODE 를 무시한다

import argparse  # noqa: E402
import ast  # noqa: E402
import fnmatch  # noqa: E402
import json  # noqa: E402
import os  # noqa: E402
import random  # noqa: E402
import re  # noqa: E402
import shlex  # noqa: E402
import subprocess  # noqa: E402
import tempfile  # noqa: E402
from pathlib import Path, PurePosixPath, PureWindowsPath  # noqa: E402

TWOWAY_DIR = Path(__file__).resolve().parent
REPO_ROOT = TWOWAY_DIR.parents[1]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "shell_cases.hex"
CASES_FILE = TWOWAY_DIR / "cases" / "shell_commands.json"
RECORDER_PLUGIN = "shell_inputs"
RECORDER_OUT_VARIABLE = "SHELL_INPUTS_OUT"
PASSED_VARIABLES = ("PATH", "SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT")
RECORDED_TESTS = (
    "tests/test_git_check_guard.py", "tests/test_slot_write_guard.py", "tests/test_board_worktree_wrong_repo_guard.py",
    "tests/test_s10_context_api.py", "tests/test_s10_entrypoints.py", "tests/test_s10_opencode_boundary.py",
    "tests/test_subprocess_encoding_guard.py",
)
DOC_GLOBS = ("templates/*/**/*.md", "templates/*/*.md", "docs/*.md", "ADOPT.md", "README.md", ".project_manager/wiki/*.md")
EMAIL_RE = re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+\.[A-Za-z0-9.-]+")
SLOT, HOME = "/h/work/code_1", "/h"
DOC_COMMAND_NAMES = {"git", "cd", "pushd", "popd", "chdir", "set-location", "rm", "rmdir", "unlink", "mv", "find", "rsync", "remove-item",
                     "del", "rd", "pm", "pm.exe"}
TEST_TEMP, REPO_MARK = "/t", "/r"
SEED = 1142
LEX_TEXTS = 600
FNMATCH_PAIRS = 2000
RECORDED_LIMIT = 100
BUNDLES = (
    "read", "read_windows", "lex", "fnmatchcase", "drive", "unexpanded", "shell_check", "file_removal_shape",
    "protected_removal_kind", "shell_removal_calls", "merge_shell_readings", "git_arguments", "option_given", "git_pathspecs",
    "forms", "git_writes_slot", "guard_case_for", "guard_stop_reason", "grant_forgery_in_command", "tool_input_strings",
    "strongest_judgment", "session_task", "check_wire_type", "wire_shell",
)

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
parser.add_argument("--check", action="store_true")
parser.add_argument("--collect", action="store_true")
arguments = parser.parse_args()
if os.name == "nt":
    sys.exit("이 생성기는 Linux 에서만 돈다(Python 의 Path 가 POSIX 여야 read 묶음이 Linux 기준이다)")
sys.path.insert(0, str(arguments.engine))
sys.path.insert(0, str(TWOWAY_DIR))
from pm_engine.cli import hooks as cli_hooks  # noqa: E402
from pm_engine.domain import git_policy as gp  # noqa: E402
from pm_engine.domain import session_identity as si  # noqa: E402
from pm_engine.domain import shell_policy as sp  # noqa: E402
import shell_inputs  # noqa: E402


def dumps(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def plain(value):
    """결과 값을 JSON 꼴로(이름 붙은 튜플은 칸 차례 목록, 경로는 글, 집합은 정렬 목록)."""
    if isinstance(value, (PurePosixPath, PureWindowsPath)):
        return str(value)
    if isinstance(value, tuple) and hasattr(value, "_fields"):
        return [plain(getattr(value, field)) for field in value._fields]
    if isinstance(value, (list, tuple)):
        return [plain(item) for item in value]
    if isinstance(value, (set, frozenset)):
        return sorted((plain(item) for item in value), key=dumps)
    if isinstance(value, dict):
        return {str(key): plain(item) for key, item in value.items()}
    return value


def outcome(call):
    try:
        return {"value": plain(call())}
    except (TypeError, ValueError) as error:
        return {"raise": type(error).__name__, "text": str(error)}


# ── 표본 모으기(--collect) ─────────────────────────────────────────────────

def machine_paths():
    roots = {str(REPO_ROOT.parents[1]), str(Path.home()), sys.executable, str(Path(sys.executable).resolve())}
    return sorted(root for root in roots if len(root) > 1)


def doc_commands():
    found = []
    for pattern in DOC_GLOBS:
        for path in sorted(REPO_ROOT.glob(pattern)):
            fence = False
            for line in path.read_text(encoding="utf-8").splitlines():
                if line.lstrip().startswith("```"):
                    fence = not fence
                    continue
                if fence:
                    found.append(line.strip())
                else:
                    found.extend(span for span in re.findall(r"`([^`\n]+)`", line) if " " in span)
    kept = []
    for text in found:
        if not text or EMAIL_RE.search(text) or any(root in text for root in machine_paths()) or "/home/" in text:
            continue
        # 크기 상한 4MB(설계 17장): git·삭제·cd·pm 낱말이 있는 줄만.
        names = {Path(word).name.lower() for word in sp._INDIRECT_WORD.findall(text.replace("\\", "/"))}
        if not names & DOC_COMMAND_NAMES:
            continue
        if text not in kept:
            kept.append(text)
    return kept


def recorded_inputs():
    with tempfile.TemporaryDirectory() as folder:
        out = Path(folder) / "inputs.json"
        home = Path(folder) / "home"
        home.mkdir()
        base = Path(folder) / "bt"
        environment = {name: os.environ[name] for name in PASSED_VARIABLES if name in os.environ}
        module_paths = [str(TWOWAY_DIR)] + [entry for entry in sys.path if entry and Path(entry).is_dir()]
        environment.update({"HOME": str(home), "USERPROFILE": str(home), "PYTHONPATH": os.pathsep.join(module_paths),
                            "PYTHONHASHSEED": "0", "PYTHONDONTWRITEBYTECODE": "1", RECORDER_OUT_VARIABLE: str(out)})
        completed = subprocess.run(
            [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", "-p", "no:xdist", "-p", RECORDER_PLUGIN,
             f"--basetemp={base}", *RECORDED_TESTS],
            cwd=REPO_ROOT, env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )
        if completed.returncode != 0:
            sys.stderr.write(completed.stdout.decode("utf-8", "replace")[-4000:])
            raise SystemExit(f"기록할 Python 시험이 실패했다(rc {completed.returncode})")
        print("기록한 시험:", completed.stdout.decode("utf-8", "replace").strip().splitlines()[-1])
        recorded = json.loads(out.read_text(encoding="utf-8"))
        replacements = [(str(base.resolve()), TEST_TEMP), (str(base), TEST_TEMP), (str(REPO_ROOT), REPO_MARK)]
    kept, dropped = [], 0
    for row in recorded["rows"]:
        text = dumps(row)
        for old, new in replacements:
            text = text.replace(json.dumps(old)[1:-1], new)
        if any(root in text for root in machine_paths()) or "/home/" in text or "/tmp/" in text or EMAIL_RE.search(text):
            dropped += 1
            continue
        row = json.loads(text)
        if row not in kept:
            kept.append(row)
    print("기록 호출:", len(recorded["rows"]), "이 기계의 경로가 들어 뺀 호출:", dropped, "실은 호출:", len(kept),
          "옮길 수 없는 인자로 센 호출:", recorded["skipped"])
    if not kept:
        raise SystemExit("기록 장치 입력이 0개")
    return kept


if arguments.collect:
    hand = [[sid, command.replace("{SLOT}", SLOT).replace("{HOME}", HOME)] for sid, command, _memo in shell_inputs.HAND]
    collected = {"hand": hand, "docs": doc_commands(), "recorded": recorded_inputs()}
    CASES_FILE.parent.mkdir(parents=True, exist_ok=True)
    CASES_FILE.write_text(json.dumps(collected, ensure_ascii=False, indent=0) + "\n", encoding="utf-8", newline="\n")
    print("표본:", {key: len(value) for key, value in collected.items()}, CASES_FILE.relative_to(REPO_ROOT))
CASES = json.loads(CASES_FILE.read_text(encoding="utf-8"))


def recorded(name, limit=None):
    """기록 장치가 모은 `name` 의 인자 목록. `limit` 이 있으면 씨앗을 고정해 그 수만 고른다(크기 상한 4MB, 설계 17장)."""
    rows = [args for row_name, args in CASES["recorded"] if row_name == name]
    if limit is not None and len(rows) > limit:
        rows = random.Random(SEED).sample(rows, limit)
    return rows


# ── 대상 함수와 지나지 않은 줄 ───────────────────────────────────────────

# 엔진 호출 모양 바뀜(`pm` 표지)과 이미 Rust 인 R4-05 되돌림은 대조하지 않는다.
SHAPE_CHANGED = {"_engine_marker", "_engine_invocation_details", "_bootstrap_task_argument", "restore_shell_windows_path_separators"}


def target_codes():
    targets = []
    for module in (sp, gp):
        for name, value in vars(module).items():
            code = getattr(value, "__code__", None)
            if code is not None and Path(code.co_filename) == Path(module.__file__) and name not in SHAPE_CHANGED:
                targets.append((f"{module.__name__.rsplit('.', 1)[1]}:{name}", code))
    targets.append(("session_identity:session_task", si.session_task.__code__))
    targets.append(("cli.hooks:_check_type", cli_hooks._check_type.__code__))
    targets.append(("cli.hooks:_check_shell", cli_hooks._check_shell.__code__))
    return targets


def code_lines(code):
    lines = {line for _, _, line in code.co_lines() if line is not None and line != code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_lines"):
            lines |= code_lines(const)
    return lines


def docstring_lines(path, code):
    tree = ast.parse(path.read_text(encoding="utf-8"))
    for node in ast.walk(tree):
        if isinstance(node, ast.FunctionDef) and node.name == code.co_name and node.lineno <= code.co_firstlineno <= node.lineno + len(node.decorator_list) + 1:
            body = node.body
            if body and isinstance(body[0], ast.Expr) and isinstance(body[0].value, ast.Constant) and isinstance(body[0].value.value, str):
                return set(range(body[0].lineno, body[0].end_lineno + 1))
    return set()


TARGETS = target_codes()
FILES = {code.co_filename for _, code in TARGETS}
SEEN = set()


def tracer(frame, event, _arg):
    if frame.f_code.co_filename in FILES:
        if event == "line":
            SEEN.add((frame.f_code.co_filename, frame.f_lineno))
        return tracer
    return None


# ── Rust 판이 다르게 가는 입력 ─────────────────────────────────────────────

FOLDED_TABLE = {"git", "mv", "find", "rsync", "rm", "rmdir", "unlink", "shred"} | set(sp._SHELL_COMMAND_WRAPPERS) | set(sp._SHELL_INDIRECT_EXECUTORS)
NEW_NAMES = {"cmd", "powershell", "pwsh", "remove-item", "ri", "rd", "del", "erase"}
CASELESS_FIND = ("-iname", "-ipath", "-iwholename", "-iregex")


def fold(name):
    lowered = name.lower()
    return lowered[:-4] if lowered.endswith(".exe") else lowered


def name_reasons(words, path_class):
    """D7(접은 이름이 표에 있고 접기 전과 다름)·PM 확인 2(새 이름)."""
    reasons = set()
    for word in words:
        name = path_class(word).name
        folded = fold(name)
        if folded in NEW_NAMES:
            reasons.add("확인2")
        if folded != name and (folded in FOLDED_TABLE or sp._SHELL_INLINE_CODE_INTERPRETERS.fullmatch(folded)):
            reasons.add("D7")
    return reasons


def lex_kinds(text, punctuation, escape, quotes, escaped_quotes, whitespace):
    """shlex 상태 기계 원형(기호 상태에서 낸 낱말인지 함께 낸다). 오류면 None."""
    tokens, i, pushback, state = [], 0, None, " "
    while True:
        token, quoted, punct, escaped_state = "", False, False, " "
        while True:
            if pushback is not None:
                ch, pushback = pushback, None
            elif i < len(text):
                ch, i = text[i], i + 1
            else:
                ch = ""
            if state is None:
                token = ""
                break
            if state == " ":
                if not ch:
                    state = None
                    break
                if ch in whitespace:
                    if token or quoted:
                        break
                    continue
                if escape and ch == escape:
                    escaped_state, state = "a", ch
                elif ch in punctuation:
                    token, state, punct = ch, "c", True
                elif ch in quotes:
                    state = ch
                else:
                    token, state = ch, "a"
            elif state in quotes:
                quoted = True
                if not ch:
                    return None
                if ch == state:
                    state = "a"
                elif escape and ch == escape and state in escaped_quotes:
                    escaped_state, state = state, ch
                else:
                    token += ch
            elif escape and state == escape:
                if not ch:
                    return None
                if escaped_state in quotes and ch != state and ch != escaped_state:
                    token += state
                token += ch
                state = escaped_state
            else:
                if not ch:
                    state = None
                    break
                if ch in whitespace:
                    state = " "
                    if token or quoted:
                        break
                    continue
                if state == "c":
                    if ch in punctuation:
                        token += ch
                    else:
                        pushback, state = ch, " "
                        break
                elif ch in quotes:
                    state = ch
                elif escape and ch == escape:
                    escaped_state, state = "a", ch
                elif ch not in punctuation:
                    token += ch
                else:
                    pushback, state = ch, " "
                    if token or quoted:
                        break
                    continue
        if not quoted and token == "":
            return tokens
        tokens.append((token, punct))


def reading_reasons(command, syntax):
    """이 (명령, 문법) 판독이 Rust 판에서 다르게 가는 까닭들."""
    reasons = set()
    if any(ord(c) > 127 and c.isdigit() for c in command):
        reasons.add("D2")
    if any(predicate in command for predicate in CASELESS_FIND):
        reasons.add("D6")
    rule = sp._SHELL_SYNTAX_RULES[syntax]
    text, _ = sp._strip_shell_heredoc_bodies(command)
    joined = sp._normalize_shell_line_continuations(text, rule)
    for line in command.splitlines(keepends=True):
        tokens = lex_kinds(sp._strip_shell_comments(line, sp._SHELL_SYNTAX_RULES[sp.SHELL_BASH]), "<>", "\\", "'\"", '"', " \t\r\n")
        if tokens and any(token == "<<" and not punct for token, punct in tokens):
            reasons.add("D8<<")
    separators = "".join(sorted({c for op in rule.operators for c in op}))
    tokens = lex_kinds(rule.protect(sp._strip_shell_comments(joined, rule)), separators + "<>", rule.lexer_escape,
                       "".join(sorted(rule.quotes)), "".join(sorted(rule.escaped_quotes)), " \t\r")
    for token, punct in tokens or []:
        if not token or not all(c in separators for c in token):
            continue
        if not punct:
            reasons.add("D8")
        elif "\n" in token and set(token) != {"\n"}:
            reasons.add("D4")
    words = sp._INDIRECT_WORD.findall(joined)
    parsed = sp._shell_segments(joined, syntax)
    if parsed is not None:
        words += [sp._normalize_shell_path_notation(word) for segment in parsed[0] for word in segment]
        words += [inner for segment in parsed[0] for word in segment for inner in sp._INDIRECT_WORD.findall(word)]
    texts = [joined]
    if parsed is not None:
        for segment in parsed[0]:
            argv = [sp._normalize_shell_path_notation(word) for word in sp._shell_without_redirections(segment)[0]]
            texts += argv + [" ".join(argv)]
            if find_reason(argv):
                reasons.add("F2")
    if any(git_subcommand_removal(text, sp.Path) for text in texts):
        reasons.add("D5")
    return reasons | name_reasons([sp._normalize_shell_path_notation(word) for word in words], sp.Path)


REMOVAL_NAMES = {"rm", "rmdir", "unlink", "shred", "remove-item", "ri", "rd", "del", "erase", "mv", "find", "rsync"}


def git_subcommand_removal(text, path_class):
    """D5(좁은 규칙): 간접 글 낱말에서 git 바로 뒤(원문 사이가 공백·탭뿐)에 삭제 명령 낱말이 오는가."""
    found = list(sp._INDIRECT_WORD.finditer(text))
    for before, after in zip(found, found[1:]):
        name = lambda match: fold(path_class(sp._normalize_shell_path_notation(match.group())).name)
        if name(before) == "git" and name(after) in REMOVAL_NAMES and set(text[before.end():after.start()]) <= {" ", "\t"}:
            return True
    return False


def find_reason(argv):
    """리뷰 F-002: find 식에서 삭제 동작(-exec·-execdir·-ok·-okdir 의 rm·mv 꼴, -delete) 뒤에 이름 식이 있는가(Rust 판은 좁힘으로
    세지 않는다)."""
    if not argv or fold(sp.Path(argv[0]).name) != "find":
        return False
    destructive = False
    for position, token in enumerate(argv):
        if token in sp._FIND_EXEC_ACTIONS and position + 1 < len(argv):
            destructive = destructive or fold(sp.Path(argv[position + 1]).name) in sp._PATH_REMOVAL_COMMANDS | {"mv"}
        elif token == "-delete":
            destructive = True
        elif token in sp._FIND_NAME_PREDICATES and destructive:
            return True
    return False


HEAD_ONLY_REASONS = {"D4", "D8", "D5", "F2"}


# ── 판독 합본 ─────────────────────────────────────────────────────────────

def command_parts(segment):
    """명령 하나의 판독 칸(차례 목록): 리다이렉션이 있었나, 걷고 경로 표기를 정리한 낱말(원래 낱말과 같으면 null), git 낱말
    자리, 명령 낱말 자리, 간접 실행, 파일 삭제 argv, 그 삭제 형태, 간접 실행 인자 속 삭제와 폴더 바꿈."""
    cleaned, redirected = sp._shell_without_redirections(segment)
    argv = [sp._normalize_shell_path_notation(value) for value in cleaned]
    index = sp._shell_command_word_index(argv)
    removal = sp._shell_file_removal_argv(argv)
    return [
        redirected, None if argv == list(segment) else argv, plain(sp._shell_git_command(argv)), index,
        plain(sp._shell_indirect_executor(argv, index)) if index < len(argv) else None,
        plain(removal), plain(sp._file_removal_shape(removal)) if removal else None,
        plain(sp._shell_indirect_file_removal_argvs(argv)),
    ]


def reading(command, syntax):
    """판독 합본(차례 목록): heredoc 을 지운 글(명령과 같으면 null), 그 불확실, 줄 이음을 합친 글(앞 글과 같으면 null), 잔존 cd 앞
    거르기, 앞 거르기 글의 삭제 낱말, 명령 나누기(판독 불가면 null), 이음 기호, 숨은 대상 바꿈, 명령마다 판독 칸. 판독 불가면 뒤 셋
    대신 숨은 삭제 argv 하나."""
    rule = sp._SHELL_SYNTAX_RULES[syntax]
    text, heredoc_uncertain = sp._strip_shell_heredoc_bodies(command)
    joined = sp._normalize_shell_line_continuations(text, rule)
    prefilter = sp._git_prefilter_text(joined)
    head = [
        None if text == command else text, heredoc_uncertain, None if joined == text else joined, sp._persistent_cd_prefilter(prefilter),
        [word for word in sp._INDIRECT_WORD.findall(prefilter) if sp.Path(word).name in sp._FILE_REMOVAL_COMMANDS or sp._FILE_REMOVAL_API.search(word)],
    ]
    parsed = sp._shell_segments(joined, syntax)
    if parsed is None:
        return head + [None, plain(sp._indirect_file_removal_argvs(joined, stdin_operands=False))]
    segments, operators = parsed
    return head + [segments, operators, sp._shell_hidden_target_change([word for segment in segments for word in segment]),
                   [command_parts(segment) for segment in segments]]


# ── 묶음 ─────────────────────────────────────────────────────────────────

ROWS = []
PYTHON_ONLY = {}


def add(bundle, name, args, result):
    ROWS.append((bundle, name, args, result))


def python_only(bundle, reasons):
    for reason in sorted(reasons):
        PYTHON_ONLY.setdefault(bundle, {}).setdefault(reason, 0)
        PYTHON_ONLY[bundle][reason] += 1


def commands():
    seen, out = set(), []
    for text in [command for _sid, command in CASES["hand"]] + CASES["docs"] + [args[1] for args in recorded("_git_invocations_from_shell")]:
        if isinstance(text, str) and text not in seen:
            seen.add(text)
            out.append(text)
    return out


def read_bundles():
    for command in commands():
        for syntax in (sp.SHELL_BASH, sp.SHELL_POWERSHELL, sp.SHELL_CMD):
            reasons = reading_reasons(command, syntax)
            if reasons:
                python_only("read", reasons)
                if reasons <= HEAD_ONLY_REASONS:
                    add("read", "shell_read_head", [command, syntax], outcome(lambda: reading(command, syntax)[:5]))
                continue
            add("read", "shell_read", [command, syntax], outcome(lambda: reading(command, syntax)))
    original = sp.Path
    sp.Path = PureWindowsPath
    try:
        for _sid, command in CASES["hand"]:
            for syntax in (sp.SHELL_BASH, sp.SHELL_POWERSHELL, sp.SHELL_CMD):
                reasons = reading_reasons(command, syntax)
                if reasons:
                    python_only("read_windows", reasons)
                    if reasons <= HEAD_ONLY_REASONS:
                        add("read_windows", "shell_read_head", [command, syntax], outcome(lambda: reading(command, syntax)[:5]))
                    continue
                add("read_windows", "shell_read", [command, syntax], outcome(lambda: reading(command, syntax)))
    finally:
        sp.Path = original


LEX_CONFIGS = {
    "bash": ("&;|\n<>", "\\", "'\"", '"', " \t\r"),
    "powershell": ("&;|\n<>", "`", "'\"", '"', " \t\r"),
    "cmd": ("&;|\n<>", "", '"', "", " \t\r"),
    "heredoc": ("<>", "\\", "'\"", '"', " \t\r\n"),
}
LEX_ALPHABET = list(" \t\r\n'\"\\`^&|;<>()$#{}[]*?~=-/.:,%@!") + list("abgit2C") + ["\u00e9", "\u3000", "\x0b", "\x1c", "\u0085", "\u2028"]


def shlex_tokens(text, config):
    if config == "posix":
        return shlex.split(text)
    punctuation, escape, quotes, escaped_quotes, whitespace = LEX_CONFIGS[config]
    lexer = shlex.shlex(text, posix=True, punctuation_chars=punctuation)
    lexer.escape, lexer.quotes, lexer.escapedquotes = escape, quotes, escaped_quotes
    lexer.whitespace_split, lexer.whitespace, lexer.commenters = True, whitespace, ""
    return list(lexer)


def lex_bundle(rng):
    texts = ["".join(rng.choice(LEX_ALPHABET) for _ in range(rng.randint(0, 24))) for _ in range(LEX_TEXTS)]
    for text in texts:
        for config in ("bash", "powershell", "cmd", "heredoc", "posix"):
            add("lex", "lex", [text, config], outcome(lambda: shlex_tokens(text, config)))


PATTERN_ALPHABET = list("*?[]!-^\\az.Zc/") + ["\n", "\u00e9"]
NAME_ALPHABET = list("az.-]\\[!/^cZ") + ["\n", "\u00e9", "b"]
HAND_PATTERNS = ["[z-a]", "[a&&b]", "[--]", "[\\]", "[!]", "[]", "[", "*[!", ".g?t", "*.git*", "[.]git", "[!a]git", "x/*",
                 "*/.repos", ".[a-z]it", "[a-]", "[-a]", "[^.]git", "[[]", "[]]git", "[a-cz-a]", "[!z-a-c]", "[!-a]"]


def fnmatch_bundle(rng):
    pairs = [(name, pattern) for pattern in HAND_PATTERNS for name in (".git", ".repos", "x/.git", "x/.repos", "a", "-", "]git")]
    pairs += [("".join(rng.choice(NAME_ALPHABET) for _ in range(rng.randint(0, 7))),
               "".join(rng.choice(PATTERN_ALPHABET) for _ in range(rng.randint(0, 9)))) for _ in range(FNMATCH_PAIRS)]
    for name, pattern in pairs:
        add("fnmatchcase", "fnmatchcase", [name, pattern], outcome(lambda: fnmatch.fnmatchcase(name, pattern)))


def word_inputs():
    words = []
    for command in [command for _sid, command in CASES["hand"]]:
        parsed = sp._shell_segments(command, sp.SHELL_BASH)
        if parsed is not None:
            words += [word for segment in parsed[0] for word in segment]
    return words


def unique(values):
    seen, out = set(), []
    for value in values:
        key = dumps(value)
        if key not in seen:
            seen.add(key)
            out.append(value)
    return out


def simple_bundles():
    drive_words = ["/c", "/c/", "/c/x", "/C/x", "/cc/x", "/c\n", "/c/\n", "/c\n\n", "c/x", "/", "/1/x", "/\u00e9/x", ""]
    for word in unique(drive_words + [args[0] for args in recorded("git_bash_drive_path")] + word_inputs()):
        add("drive", "git_bash_drive_path", [word], outcome(lambda: sp.git_bash_drive_path(word)))
    hand = ["$HOME/x", "${A}/$B", "$1$2", "$@x", "a$", "${}", "${a\nb}", "$$", "$-", "$_x", "$\u00e9", "a${b}c${b}", "$?$!$#$*"]
    for value in unique(hand + [args[0] for args in recorded("_unexpanded_shell_parameters")] + word_inputs()):
        add("unexpanded", "unexpanded_parameters", [value], outcome(lambda: sp._unexpanded_shell_parameters(value)))
    for operator in (None, ";", "\n", "|", "&&", "||"):
        for status in (True, False, None):
            add("shell_check", "shell_check", [operator, status], outcome(lambda: sp._shell_check(operator, status)))


def argv_inputs():
    """판독 표본의 명령마다 낱말 목록(bash 읽기, 리다이렉션을 걷고 경로 표기를 정리한 것)."""
    found = []
    for command in commands():
        parsed = sp._shell_segments(command, sp.SHELL_BASH)
        if parsed is None:
            continue
        for segment in parsed[0]:
            cleaned, _ = sp._shell_without_redirections(segment)
            found.append([sp._normalize_shell_path_notation(value) for value in cleaned])
    return found


def removal_bundles():
    hand = [["rm", "-rf", "a", "b"], ["rm"], ["mv", "-t", "/d", "a"], ["mv", "--target-directory=", "a", "b"], ["mv", "-t", "", "--target-directory", "/x", "a"],
            ["mv", "-S", "~", "a", "b"], ["find", "-H", "-O3", ".", "-delete"], ["find", "-D", "tree", "a", "-delete"], ["find", "(", "-name", "x", ")", "-delete"],
            ["find", ".", "-exec"], ["find", ".", "-maxdepth", "1", "-name"], ["rsync", "--delete", "a"], ["rsync", "--delete-excluded", "a", "h:b"],
            ["rsync", "--exclude", "x", "--remove-source-files", "a", "b"], ["rsync", "-a", "--", "--delete", "b"], ["unlink", "--", "-"], ["shred", "-u", "f"],
            ["find", "/h/work/code_1", "-exec", "rm", "-rf", "{}", ";"], ["find", "/h/work/code_1", "-name", "foo", "-exec", "rm", "{}", ";"],
            ["find", "/h/work/code_1", "-exec", "rm", "-rf", "{}", ";", "-name", "foo"], ["find", "/h/work/code_1", "-delete", "-name", "foo"]]
    argvs = unique(hand + [args[0] for args in recorded("_file_removal_shape")] + argv_inputs())
    for argv in argvs:
        reasons = (name_reasons(argv, PurePosixPath) | ({"D6"} if any(value in CASELESS_FIND for value in argv) else set())
                   | ({"F2"} if find_reason(argv) else set()))
        if reasons:
            python_only("file_removal_shape", reasons)
            continue
        add("file_removal_shape", "file_removal_shape", [argv], outcome(lambda: sp._file_removal_shape(argv)))
    entries = [["/h/work/code_1", "slot"], ["/h/work/code_1/.git", "slot-git"], ["/h/.repos", "shared"]]
    hand_kinds = [[target, scope, entries] for target in ("/h/work/code_1", "/h/work", "/h/work/code_1/build", "/h/work/code_1/.git/x", "/h/.repos/x",
                                                          "/h", "/h/work/code_1/.git", "/H/work/code_1", "/h/work/./code_1", "/h/work//code_1/", "/h/x/..",
                                                          "relative", "/h/.repos")
                  for scope in ("self", "contents", "into")]
    for target, scope, rows in unique(hand_kinds + recorded("_protected_removal_kind")):
        add("protected_removal_kind", "protected_removal_kind", [target, scope, rows],
            outcome(lambda: sp._protected_removal_kind(PurePosixPath(target), scope, [(PurePosixPath(path), kind) for path, kind in rows])))
    hand_calls = [[["/b", "/a"], True, argv] for argv in argvs[:200]] + [[["/a"], False, ["sh", "-c", "cd /x && rm y"]]]
    for repos, certain, command in unique(hand_calls + recorded("_shell_removal_calls", RECORDED_LIMIT)):
        reasons = name_reasons(command, PurePosixPath) | name_reasons([w for v in command for w in sp._INDIRECT_WORD.findall(v)], PurePosixPath)
        normalized = [sp._normalize_shell_path_notation(value) for value in command]
        if any(git_subcommand_removal(text, PurePosixPath) for text in normalized + [" ".join(normalized)]):
            reasons.add("D5")
        if reasons:
            python_only("shell_removal_calls", reasons)
            continue
        add("shell_removal_calls", "shell_removal_calls", [repos, certain, command],
            outcome(lambda: sp._shell_removal_calls({PurePosixPath(repo) for repo in repos}, certain, command)))


def invocation(cwd, argv, certain=True, target=True):
    return [cwd, argv, certain, target]


def merge_bundle():
    a, b, c = invocation("/r", ["git", "a"]), invocation("/r", ["git", "b"], False, False), invocation("/s", ["rm", "x"])
    hand = [
        [[[a], [], [], False, False, ""]],
        [[[a, a], [], [], False, False, "r1"], [[b, a, b], [c], [], True, False, "r1"], [[], [], [c], False, True, "r2"]],
        [[[], [a], [], False, False, ""], [[], [a, b], [a], False, False, ""]],
    ]
    for readings in unique(hand + [args[0] for args in recorded("_merge_shell_readings", RECORDED_LIMIT)]):
        add("merge_shell_readings", "merge_shell_readings", [readings], outcome(lambda: sp._merge_shell_readings([
            sp._ShellParseResult(*[tuple(sp._ShellGitInvocation(c0, tuple(c1), c2, c3) for c0, c1, c2, c3 in field) if i < 3 else field
                                   for i, field in enumerate(reading)]) for reading in readings])))


FORMS = {
    "branch_form": gp._git_branch_form, "reset_form": gp._git_reset_form, "restore_form": gp._git_restore_form,
    "clean_form": gp._git_clean_form, "stash_form": gp._git_stash_form, "push_form": gp._git_push_form,
    "update_ref_form": gp._git_update_ref_form, "symbolic_ref_form": gp._git_symbolic_ref_form,
    "checkout_index_form": gp._git_checkout_index_form, "read_tree_form": gp._git_read_tree_form,
}
SUBCOMMANDS = ("add", "stage", "commit", "push", "checkout", "restore", "reset", "rm", "mv", "clean", "apply", "stash", "branch",
               "worktree", "switch", "merge", "rebase", "cherry-pick", "revert", "pull", "am", "sparse-checkout", "submodule", "log",
               "update-ref", "symbolic-ref", "checkout-index", "read-tree")


def git_argument_lists():
    """git 낱말 뒤 인자 목록(판독 표본에서) — 서브커맨드, 인자."""
    found = []
    for argv in argv_inputs():
        if "git" in argv:
            rest = argv[argv.index("git") + 1:]
            while rest and rest[0].startswith("-"):
                rest = rest[2:] if rest[0] in ("-C", "-c") else rest[1:]
            if rest:
                found.append([rest[0], rest[1:]])
    hand = [["submodule", ["--path", "vendor/status", "foreach", "printf", "%s", "--help"]], ["submodule", ["--path"]],
            ["sparse-checkout", ["-h"]], ["apply", ["--stat", "--apply"]], ["commit", ["-am"]], ["commit", ["-m", "x", "-C"]],
            ["clean", ["-e"]], ["add", ["--pathspec-file-nul", "x"]], ["restore", ["-sHEAD", "f"]], ["stash", []],
            ["add", ["--chmod", "+x", "f"]], ["clean", ["-e", "x", "f"]], ["clean", ["--exclude=x", "f"]], ["commit", ["-m"]]]
    hand += [[sub, args] for sub in SUBCOMMANDS for args in ([], ["-n"], ["--", "x"], ["-fd", "x"], ["--dry-run"], ["list"], ["-h"], ["--check", "x"])]
    return unique(hand + found)


def git_bundles():
    lists = git_argument_lists()
    specs = [("", [], None), ("u", ["--set-upstream-to", "--sort"], None), ("m", ["--message"], None), ("", ["--path"], 1), ("", ["--path"], 2),
             ("se", ["--source", "--exclude"], None)]
    hand = [[args, short, long, stop] for _sub, args in lists[:150] for short, long, stop in specs]
    hand += [[["-", "--x=", "-u", "-ux", "--a", "b"], "u", ["--a"], None], [["a", "b", "c"], "", [], 0], [["--"], "", [], None]]
    for args, short, long, stop in unique(hand + recorded("_git_arguments")):
        add("git_arguments", "git_arguments", [args, short, long, stop],
            outcome(lambda: sp_args(args, short, long, stop)))
    hand_given = [[["--har", None]], [["-f", None], ["--fo", None]], [["--", None]], [["-", None]], [["--forc", "x"]]]
    names = [["--hard"], ["-f", "--force"], ["--force-with-lease"], ["-d", "-D", "--delete"], ["--h"]]
    rows = [[[options, [], None], name] for options in hand_given for name in names]
    for parsed, name in unique(rows + recorded("_git_option_given")):
        add("option_given", "option_given", [parsed, name],
            outcome(lambda: gp._git_option_given(gp._GitArguments(tuple(map(tuple, parsed[0])), tuple(parsed[1]), None if parsed[2] is None else tuple(parsed[2])), *name)))
    for sub, args in unique(lists + [[args[0], args[1]] for args in recorded("_git_pathspecs")]):
        add("git_pathspecs", "git_pathspecs", [sub, args], outcome(lambda: gp._git_pathspecs(sub, args)))
    form_rows = [[name, args] for name in FORMS for _sub, args in lists]
    for name, func in FORMS.items():
        form_rows += [[name, args[0]] for args in recorded(func.__name__)]
    for name, args in unique(form_rows):
        add("forms", name, [args], outcome(lambda: FORMS[name](args, None, None)))
    for sub, args in unique(lists + [[args[0], args[1]] for args in recorded("_git_writes_slot")]):
        add("git_writes_slot", "git_writes_slot", [sub, args], outcome(lambda: gp._git_writes_slot(sub, args)))


def sp_args(args, short, long, stop):
    parsed = gp._git_arguments(args, short_values=short, long_values=frozenset(long), stop_after_operands=stop)
    return [[list(option) for option in parsed.options], list(parsed.operands), None if parsed.paths is None else list(parsed.paths)]


CASES_ALL = ["folder-unknown", "literal-arguments", "branch-create", "slot-remove", "ask-user", "grant-forgery", "slot-no-task",
             "slot-not-owned", "delegated-task", "no-open-todo"]


def judgment_bundles():
    for case in CASES_ALL:
        for main_thread in (True, False):
            add("guard_case_for", "guard_case_for", [case, main_thread], outcome(lambda: gp._guard_case_for(case, main_thread=main_thread)))
    hand = [[cases, detail, grants, notes] for cases in (["ask-user"], CASES_ALL, ["slot-remove", "ask-user", "slot-remove"], [])
            for detail in ("git reset --hard", "") for grants in (True, False) for notes in ([], ["메모 하나", "메모 둘"])]
    for cases, detail, grants, notes in unique(hand + recorded("_git_guard_stop_reason", RECORDED_LIMIT)):
        add("guard_stop_reason", "guard_stop_reason", [cases, detail, grants, notes],
            outcome(lambda: gp._git_guard_stop_reason(cases, detail, grants_available=grants, notes=notes)))
    marker = "git " + "\ud5c8\uc6a9" + ":"
    folder = gp.GIT_GRANT_DIR_NAME
    hand = [f"echo '{marker} x'", f"echo \"git  \ud5c8\uc6a9 :x\"", f"rm -rf .local/{folder}", f"type .local\\{folder}\\a", f"g'i't {folder[4:]}",
            f"cat {folder[:3]}'{folder[3:]}'", "git commit -m 'x'", f"echo git\t\ud5c8\uc6a9\t:", f"git\n\ud5c8\uc6a9:"]
    for command in unique(hand + [args[0] for args in recorded("_git_grant_forgery_in_command")]):
        add("grant_forgery_in_command", "grant_forgery_in_command", [command], outcome(lambda: gp._git_grant_forgery_in_command(command)))
    hand = [{"a": ["b", {"c": 1, "d": None}], "e": "f"}, "x", 3, None, [], {"": ""}, [[["deep"]]], {"k": True}]
    for value in unique(hand + [args[0] for args in recorded("_tool_input_strings")]):
        add("tool_input_strings", "tool_input_strings", [value], outcome(lambda: list(gp._tool_input_strings(value))))
    def judgment(verdict, identity, reason, destructive=False, case=None):
        item = {"verdict": verdict, "cwd_identity": identity}
        if destructive:
            item["code"] = gp.GIT_DESTRUCTIVE_DENY_CODE
        if case:
            item["case"] = case
        item["reason"] = reason
        return item
    deny = judgment("deny", "slot", "a", True, "ask-user")
    hand = [[[deny]], [[judgment("ok", "pm-home", "x"), deny, deny, judgment("warn", "slot", "w"), deny, judgment("deny", "foreign", "b")]],
            [[judgment("warn", "slot", "a", True), judgment("warn", "slot", "a", True)]], [[judgment("ok", "non-repo", "a"), judgment("ok", "non-repo", "b")]],
            [[judgment("warn", "worktree", "a"), judgment("warn", "shared-repo", "a"), judgment("warn", "worktree", "a")]],
            [[judgment("deny", "slot", "a", case="slot-not-owned"), judgment("deny", "slot", "a", case="slot-no-task"), judgment("ok", "slot", "")]]]
    for (judgments,) in unique(hand + recorded("_strongest_git_guard_judgment", RECORDED_LIMIT)):
        add("strongest_judgment", "strongest_judgment", [judgments], outcome(lambda: sorted(gp._strongest_git_guard_judgment(judgments).items())))
    rows = [{"name": "main", "session": " s-main "}, {"name": "b", "session": "s-2"}, {"name": "a", "session": "s-2"}, {"name": 5, "session": "s-x"},
            {"name": "   ", "session": "s-x"}, {"name": "n", "session": 7}, "row", None, {"name": " sp ", "session": "s-sp"}, {"session": "s-q"}]
    hand = [[rows, session] for session in ("s-main", "  s-main \n", "s-2", "s-x", "s-sp", "s-zzz", "", "   ", "\u3000", None, "s-q")]
    for task_rows, session in unique(hand + recorded("session_task")):
        add("session_task", "session_task", [task_rows, session], outcome(lambda: si.session_task(task_rows, session)))


TYPE_NAMES = {"str": str, "bool": bool, "int": int, "dict": dict, "None": type(None)}


def wire_bundles():
    values = ["s", "", True, False, 0, 1, 1.5, None, [], {}, ["a"], {"k": "v"}, 10 ** 40]
    kinds = [["str"], ["bool"], ["int"], ["dict"], ["str", "None"], ["dict", "None"], ["bool", "int"], ["int", "None"]]
    hand = [["x", value, [["type", name] for name in kind]] for value in values for kind in kinds]
    for name, value, expected in unique(hand + recorded("_check_type")):
        types = tuple(TYPE_NAMES[kind[1]] for kind in expected)
        add("check_wire_type", "check_wire_type", [name, value, expected], outcome(lambda: cli_hooks._check_type(name, value, types)))
    hand = ["bash", "powershell", "cmd", "unknown", "", "zsh", "Bash", " bash", None, 1, True, [], {}]
    for value in unique(hand + [args[0] for args in recorded("_check_shell")]):
        add("wire_shell", "wire_shell", [value], outcome(lambda: cli_hooks._check_shell(value)))


sys.settrace(tracer)
try:
    rng = random.Random(SEED)
    read_bundles()
    lex_bundle(rng)
    fnmatch_bundle(rng)
    simple_bundles()
    removal_bundles()
    merge_bundle()
    git_bundles()
    judgment_bundles()
    wire_bundles()
finally:
    sys.settrace(None)


def lines_with(func, needles):
    import inspect
    source_lines, first = inspect.getsourcelines(func)
    found = {first + i for i, text in enumerate(source_lines) if any(needle in text for needle in needles)}
    if len(found) != len(needles):
        raise SystemExit(f"이름 붙여 뺄 줄을 찾지 못함: {func.__name__} {needles}")
    return found


# 옮기지 않는 줄(C4, 닿지 않는 갈래): 값 받는 짧은 옵션은 `-` 로 시작하므로 앞의 짧은 옵션 묶음 갈래가 먼저 받는다.
# `--` 갈래도 닿지 않는다(`_git_pathspecs` 가 `--` 가 있으면 먼저 돌려준다).
NOT_PORTED = {
    "git_policy:_git_operand_pathspecs": {line + offset for line in lines_with(gp._git_operand_pathspecs, ['if value == "--":']) for offset in (0, 1, 2)} | lines_with(gp._git_operand_pathspecs, ["if any(value.startswith(option) and value != option"]) | {
        line + 1 for line in lines_with(gp._git_operand_pathspecs, ["if any(value.startswith(option) and value != option"])} | {
        line + 2 for line in lines_with(gp._git_operand_pathspecs, ["if any(value.startswith(option) and value != option"])},
}
missed = {}
for key, code in TARGETS:
    lines = ({line for line in code_lines(code) if (code.co_filename, line) not in SEEN}
             - docstring_lines(Path(code.co_filename), code) - NOT_PORTED.get(key, set()))
    if lines:
        missed[key] = sorted(lines)

counts = {}
for bundle, _name, _args, _result in ROWS:
    counts[bundle] = counts.get(bundle, 0) + 1
unknown = sorted(set(counts) - set(BUNDLES))
empty = [bundle for bundle in BUNDLES if not counts.get(bundle)]
text = "".join(f"{bundle}\t{name}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}\n"
               for bundle, name, args, result in ROWS)
for leak in machine_paths():
    if leak in text or leak.encode("utf-8").hex() in text:
        sys.exit(f"자료에 이 기계의 경로가 남았다: {leak!r}")
print("묶음별 줄:", {bundle: counts.get(bundle, 0) for bundle in BUNDLES}, "합", len(ROWS))
print("다른 동작으로 뺀 입력:", PYTHON_ONLY)
print("대상 함수", len(TARGETS))
for key, numbers in missed.items():
    print(f"  지나지 않은 줄 {key}: {numbers}")
print("지나지 않은 줄 합계", sum(len(numbers) for numbers in missed.values()))
data = text.encode("utf-8")
failed = bool(unknown or empty or missed)
if unknown or empty:
    print(f"모르는 묶음 {unknown}, 0줄 묶음 {empty}")
if arguments.check:
    if not arguments.out.exists() or arguments.out.read_bytes() != data:
        print("저장소 자료와 바이트 다름")
        failed = True
    else:
        print("저장소 자료와 바이트 같음", len(data))
else:
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_bytes(data)
    print("썼다", arguments.out.relative_to(REPO_ROOT) if arguments.out.is_relative_to(REPO_ROOT) else arguments.out, len(data))
sys.exit(1 if failed else 0)
