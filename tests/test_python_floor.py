"""T-0482 — Python 3.11 런타임 하한 선언·탐지·파사드 미러 가드."""
from __future__ import annotations
from pm_engine.infra import protected_hooks

import ast
import functools
import io
import importlib.util
import os
import re
import shutil
import subprocess
import sys
import tokenize
from pathlib import Path

import pytest

from _git import git_hook_path
from _textio import utf8_child_env, write_lf

from pm_engine.infra import process, python_env, repo_files
import pm_engine


REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"


def _load(name: str):
    spec = importlib.util.spec_from_file_location(f"t0482_{name}", TOOLS / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _fresh_detect_cache(monkeypatch) -> None:
    """탐지 결과 캐시를 이 시험 전용으로 둔다 — 패키지 함수의 캐시는 프로세스 안 시험이 공유한다."""
    monkeypatch.setattr(python_env, "_detect_py", functools.lru_cache(maxsize=1)(python_env._detect_py.__wrapped__))


def _fake_python(path: Path, *, version: str, supported: bool, selected: str) -> None:
    """--version / 구 -c / 같은 구조 script probe / 실제 엔진 실행을 구분하는 가짜 인터프리터."""
    guard_rc = "0" if supported else "1"
    path.write_text(
        "#!/bin/sh\n"
        "case \"$1\" in\n"
        f"  --version) echo 'Python {version}'; exit 0 ;;\n"
        f"  -c) exit {guard_rc} ;;\n"
        f"  */python_floor.py) echo 'Python {version}'; exit {guard_rc} ;;\n"
        "esac\n"
        f"echo 'selected={selected}'\n"
        "if [ -n \"$SELECT_LOG\" ]; then echo "
        f"'{selected}' >> \"$SELECT_LOG\"; fi\n"
        "exit 0\n",
        encoding="utf-8",
    )
    path.chmod(0o755)


def test_min_python_single_source_and_tomllib_rationale():
    floor_tree = ast.parse((TOOLS / "python_floor.py").read_text(encoding="utf-8"))
    floor_value = next(
        ast.literal_eval(stmt.value)
        for stmt in floor_tree.body
        if isinstance(stmt, ast.Assign)
        and any(isinstance(target, ast.Name) and target.id == "MIN_PYTHON"
                for target in stmt.targets)
    )
    board_tree = ast.parse((TOOLS / "board.py").read_text(encoding="utf-8"))
    board_value = next(
        ast.literal_eval(stmt.value)
        for stmt in board_tree.body
        if isinstance(stmt, ast.Assign)
        and any(isinstance(target, ast.Name) and target.id == "MIN_PYTHON"
                for target in stmt.targets)
    )
    source = (TOOLS / "pm_engine" / "__init__.py").read_text(encoding="utf-8")
    assert pm_engine.MIN_PYTHON == (3, 11)
    assert floor_value == pm_engine.MIN_PYTHON
    assert board_value == pm_engine.MIN_PYTHON  # 훅 진입 board 의 같은 프로세스 하한 선검사.
    pm_import_tree = ast.parse((TOOLS / "pm_import.py").read_text(encoding="utf-8"))
    pm_import_value = next(
        ast.literal_eval(stmt.value)
        for stmt in pm_import_tree.body
        if isinstance(stmt, ast.Assign)
        and any(isinstance(target, ast.Name) and target.id == "MIN_PYTHON"
                for target in stmt.targets)
    )
    assert pm_import_value == pm_engine.MIN_PYTHON  # pm_import 진입의 하한 선검사.
    assert "tomllib" in source
    assert "지배 제약" in source


def test_python_floor_remains_python27_parse_safe_ascii_bootstrap():
    """probe가 구 런타임에서 엔진보다 먼저 파싱된다는 정적 계약을 durable하게 고정한다."""
    path = TOOLS / "python_floor.py"
    source = path.read_text(encoding="utf-8")
    lines = source.splitlines()[:2]
    assert any(re.search(r"coding[:=]\s*utf-8", line) for line in lines)

    tree = ast.parse(source)
    assert any(
        isinstance(stmt, ast.ImportFrom)
        and stmt.module == "__future__"
        and any(alias.name == "print_function" for alias in stmt.names)
        for stmt in tree.body
    )
    assert not any(
        isinstance(node, (ast.JoinedStr, ast.NamedExpr, ast.AnnAssign))
        for node in ast.walk(tree)
    )
    assert not any(
        (
            isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef))
            and node.returns is not None
        )
        or (isinstance(node, ast.arg) and node.annotation is not None)
        for node in ast.walk(tree)
    )

    docstring_starts = set()
    for owner in [tree, *(
        node
        for node in ast.walk(tree)
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef))
    )]:
        if (
            owner.body
            and isinstance(owner.body[0], ast.Expr)
            and isinstance(owner.body[0].value, ast.Constant)
            and isinstance(owner.body[0].value.value, str)
        ):
            docstring_starts.add(
                (owner.body[0].value.lineno, owner.body[0].value.col_offset)
            )
    non_ascii_code = [
        (token.start, token.string)
        for token in tokenize.generate_tokens(io.StringIO(source).readline)
        if token.type != tokenize.COMMENT
        and token.start not in docstring_starts
        and not token.string.isascii()
    ]
    assert not non_ascii_code, f"docstring·주석 밖 non-ASCII: {non_ascii_code}"
    _assert_board_facade_checks_floor_before_engine()


_BOARD_FLOOR_SIMULATION = """
import runpy, sys
sys.version_info = (3, 10, 0, "final", 0)
try:
    runpy.run_path(sys.argv[1], run_name="__main__")
except SystemExit as exc:
    sys.stderr.write("\\nrc=%s engine=%s\\n" % (exc.code, "pm_engine" in sys.modules))
    raise
"""


def _assert_board_facade_checks_floor_before_engine():
    """훅이 한 번 실행하는 board.py 도 하한 미만 Python 이 파싱할 수 있고, 패키지 import·Home 생성 전에
    같은 프로세스에서 하한을 확인해 원인과 rc 1 로 멈춘다(stdout 0바이트)."""
    path = TOOLS / "board.py"
    source = path.read_text(encoding="utf-8")
    assert any(re.search(r"coding[:=]\s*utf-8", line) for line in source.splitlines()[:2])
    tree = ast.parse(source)
    futures = [alias.name for stmt in tree.body if isinstance(stmt, ast.ImportFrom)
               and stmt.module == "__future__" for alias in stmt.names]
    assert futures == ["print_function"]
    assert not any(isinstance(node, (ast.JoinedStr, ast.NamedExpr, ast.AnnAssign)) for node in ast.walk(tree))
    assert not any(
        (isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.returns is not None)
        or (isinstance(node, ast.arg) and node.annotation is not None)
        for node in ast.walk(tree)
    )
    floor_index = next(i for i, stmt in enumerate(tree.body) if isinstance(stmt, ast.If)
                       and "version_info" in ast.unparse(stmt.test))
    imports_before = [stmt for stmt in tree.body[:floor_index] if isinstance(stmt, (ast.Import, ast.ImportFrom))]
    assert {alias.name for stmt in imports_before for alias in stmt.names} == {"print_function", "sys"}

    completed = subprocess.run(
        [sys.executable, "-c", _BOARD_FLOOR_SIMULATION, str(path), "list"],
        capture_output=True, text=True, encoding="utf-8", env=utf8_child_env(), timeout=60,
    )
    assert completed.returncode == 1
    assert completed.stdout == ""
    assert "[중단] Python 3.11+ 필요 · 현재 3.10" in completed.stderr
    assert "rc=1 engine=False" in completed.stderr


def test_board_interp_runs_rejects_old_but_executable_python(monkeypatch):
    board = _load("board")
    calls = []

    class Result:
        def __init__(self, returncode):
            self.returncode = returncode

    def fake_run(argv, **kwargs):
        calls.append(argv)
        return Result(0 if argv[1] == "--version" else 1)

    monkeypatch.setattr(subprocess, "run", fake_run)
    assert python_env._interp_runs("py") is False
    assert calls[0][1] == "--version"
    assert calls[1][1].endswith("python_floor.py")
    assert "-c" not in calls[1]  # py -c 기본 버전과 py <script> shebang 디스패치의 괴리 폐쇄.


def test_board_missing_floor_probe_degrades_to_inline_floor_check(
    tmp_path, monkeypatch, capsys,
):
    """python_floor.py가 빠진 부분 사본도 3.12는 채택하고 2.7은 거르며 원인을 진단한다."""
    board = _load("board")
    _fresh_detect_cache(monkeypatch)
    monkeypatch.setattr(python_env, "_python_floor_probe_path", lambda: str(tmp_path / "python_floor.py"))

    versions = {"python3": (2, 7), "python": (3, 12)}

    class Result:
        def __init__(self, returncode=0, stdout="", stderr=""):
            self.returncode = returncode
            self.stdout = stdout
            self.stderr = stderr

    def fake_run(argv, **kwargs):
        version = versions[argv[0]]
        if argv[1] == "--version":
            return Result(stdout=f"Python {version[0]}.{version[1]}\n")
        assert argv[1] == "-c"
        if "sys.exit" in argv[2]:
            return Result(returncode=0 if version >= (3, 11) else 1)
        return Result(stdout=f"Python {version[0]}.{version[1]}\n")

    monkeypatch.setattr(shutil, "which", lambda cmd: f"/fake/{cmd}" if cmd in versions else None)
    monkeypatch.setattr(subprocess, "run", fake_run)
    assert python_env._detect_py() == "python"

    versions["python"] = (2, 7)
    python_env._detect_py.cache_clear()
    assert python_env._detect_py() == "python3"  # 기존 fail-soft 리터럴 대체 동작.
    err = capsys.readouterr().err
    assert "하한 probe 부재" in err
    assert "python3=2.7" in err
    assert "python=2.7" in err


def test_board_detect_all_old_falls_back_and_reports_versions(monkeypatch, capsys):
    board = _load("board")
    _fresh_detect_cache(monkeypatch)
    monkeypatch.setattr(process, "_probe_os_name", lambda: "nt")
    monkeypatch.setattr(shutil, "which", lambda cmd: f"/fake/{cmd}")
    monkeypatch.setattr(python_env, "_interp_runs", lambda cmd: False)
    versions = {"python": "python=3.9", "py": "py=2.7", "python3": "python3=3.10"}
    monkeypatch.setattr(python_env, "_interp_version_label", versions.get)

    assert python_env._detect_py() == "python3"
    err = capsys.readouterr().err
    assert "Python 3.11+ 필요" in err
    assert "py=2.7" in err
    assert "python=3.9" in err


@pytest.mark.skipif(shutil.which("bash") is None, reason="bash 부재")
@pytest.mark.parametrize(
    "facade",
    [
        REPO / "pm-config.sh",
        REPO / "pm-import.sh",
        *(REPO / "templates").glob("*/pm-update.sh"),
    ],
)
def test_posix_facade_skips_old_executable_candidate(tmp_path, facade):
    bindir = tmp_path / "bin"
    bindir.mkdir()
    _fake_python(bindir / "python3", version="3.9.18", supported=False, selected="python3-old")
    _fake_python(bindir / "python", version="3.11.9", supported=True, selected="python")
    env = {**os.environ, "PATH": f"{bindir}{os.pathsep}{os.environ.get('PATH', '')}"}

    proc = subprocess.run(
        [shutil.which("bash"), str(facade), "--probe"],
        capture_output=True, text=True, encoding="utf-8", errors="replace", env=env,
    )
    assert proc.returncode == 0, proc.stdout + proc.stderr
    assert "selected=python" in proc.stdout
    assert "python3-old" not in proc.stdout


@pytest.mark.skipif(shutil.which("bash") is None, reason="bash 부재")
@pytest.mark.parametrize(
    "facade",
    [
        REPO / "pm-config.sh",
        REPO / "pm-import.sh",
        *(REPO / "templates").glob("*/pm-update.sh"),
    ],
)
def test_posix_facades_report_floor_before_fail_soft_fallback(tmp_path, facade):
    bindir = tmp_path / "bin"
    bindir.mkdir()
    _fake_python(bindir / "python3", version="2.7.18", supported=False, selected="python3-old")
    _fake_python(bindir / "python", version="2.7.18", supported=False, selected="python-old")
    env = {**os.environ, "PATH": f"{bindir}{os.pathsep}{os.environ.get('PATH', '')}"}

    proc = subprocess.run(
        [shutil.which("bash"), str(facade), "--probe"],
        capture_output=True, text=True, encoding="utf-8", errors="replace", env=env,
    )
    assert proc.returncode == 0  # 기존 fail-soft python 대체 동작 계약.
    assert "Python 3.11+ 필요" in proc.stderr
    assert "selected=python-old" in proc.stdout


def test_cmd_facades_probe_every_candidate_before_selection():
    facades = [
        REPO / "pm-config.cmd",
        REPO / "pm-import.cmd",
        *(REPO / "templates").glob("*/pm-config.cmd"),
        *(REPO / "templates").glob("*/pm-update.cmd"),
    ]
    assert len(facades) == 8
    for path in facades:
        text = path.read_text(encoding="utf-8")
        for candidate in ("python", "py", "python3"):
            assert f"{candidate} --version" in text
            assert (
                f'{candidate} "%~dp0.project_manager\\tools\\python_floor.py"' in text
            )
            assert f"{candidate} -c " not in text
        assert "if not defined PY set" in text  # 전 후보 실패 시 기존 fail-soft 대체 동작.


def test_shell_floor_mirrors_engine_constant():
    """Python 밖 하드코딩은 pm_engine.MIN_PYTHON 과 반드시 같은 리터럴이어야 한다."""
    major, minor = pm_engine.MIN_PYTHON
    literal = f"sys.version_info >= ({major}, {minor})"
    diagnostic_literal = f"Python {major}.{minor}+ 필요"
    # 루트 pm-config.cmd/pm-import.cmd는 출하 template mirror 목록이 아니며 위 cmd 전용 가드가 직접 검사한다.
    mirrors = [
        REPO / "pm-config.sh",
        REPO / "pm-import.sh",
        *(REPO / "templates").glob("*/pm-config.sh"),
        *(REPO / "templates").glob("*/pm-update.sh"),
        *(REPO / "templates").glob("*/pm-config.cmd"),
        *(REPO / "templates").glob("*/pm-update.cmd"),
    ]
    assert mirrors
    missing = [
        str(path.relative_to(REPO))
        for path in mirrors
        if literal not in path.read_text(encoding="utf-8")
        and "python_floor.py" not in path.read_text(encoding="utf-8")
    ]
    assert not missing, f"pm_engine.MIN_PYTHON 미러 누락/skew: {missing}"
    diagnostic_mirrors = [
        REPO / "pm-config.sh",
        *(REPO / "templates").glob("*/pm-config.sh"),
    ]
    assert all(
        diagnostic_literal in path.read_text(encoding="utf-8")
        for path in diagnostic_mirrors
    )
    posix_facades = [
        REPO / "pm-config.sh",
        REPO / "pm-import.sh",
        *(REPO / "templates").glob("*/pm-config.sh"),
        *(REPO / "templates").glob("*/pm-update.sh"),
    ]
    assert all(
        "shebang 간접 디스패치가 없으므로" in path.read_text(encoding="utf-8")
        for path in posix_facades
    )
    hook_source = Path(protected_hooks.__file__).read_text(encoding="utf-8")
    assert '$_cand" "$python_floor"' in hook_source


def test_pm_import_precheck_is_310_parseable_and_precedes_tomllib():
    source = (TOOLS / "pm_import.py").read_text(encoding="utf-8")
    tree = ast.parse(source, feature_version=(3, 10))
    floor_index = next(
        i for i, stmt in enumerate(tree.body)
        if isinstance(stmt, ast.If)
        and ast.unparse(stmt.test) == "sys.version_info[:2] < MIN_PYTHON"
    )
    # tomllib 을 적재하는 설치 공급자는 package CLI(`pm_engine.cli.import_cmd`)다.
    cli_import_index = next(
        i for i, stmt in enumerate(tree.body)
        if isinstance(stmt, ast.ImportFrom)
        and stmt.module == "pm_engine.cli"
        and any(alias.name == "import_cmd" for alias in stmt.names)
    )
    assert floor_index < cli_import_index

    completed = subprocess.run(
        [sys.executable, "-c", _PM_IMPORT_FLOOR_SIMULATION, str(TOOLS / "pm_import.py")],
        capture_output=True, text=True, encoding="utf-8", env=utf8_child_env(), timeout=60,
    )
    assert completed.returncode == 1
    assert completed.stdout == ""
    assert "Python 3.11+ 필요 · 현재 3.10" in completed.stderr
    assert "engine=False" in completed.stderr


_PM_IMPORT_FLOOR_SIMULATION = """
import runpy, sys
sys.version_info = (3, 10, 99, "final", 0)
try:
    runpy.run_path(sys.argv[1], run_name="__main__")
except SystemExit as exc:
    sys.stderr.write("%s\\nengine=%s\\n" % (exc.code, "pm_engine" in sys.modules))
    raise
"""


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재")
def test_embedded_hook_skips_old_python_candidate(tmp_path):
    hook_dir = tmp_path / "hooks"
    engine_root = tmp_path / "engine"
    bindir = tmp_path / "bin"
    hook_dir.mkdir()
    bindir.mkdir()
    board = engine_root / ".project_manager" / "tools" / "board.py"
    board.parent.mkdir(parents=True)
    board.write_text("# fake board\n", encoding="utf-8")
    shutil.copy2(TOOLS / "python_floor.py", board.with_name("python_floor.py"))
    write_lf(hook_dir / "protected", "main\n")
    write_lf(hook_dir / "engine-root", f"{engine_root}\n")
    write_lf(hook_dir / "gate-contract", "release\n")
    hook = hook_dir / "pre-push"
    write_lf(hook, protected_hooks._PROTECTED_PRE_PUSH_HOOK)
    hook.chmod(0o755)

    _fake_python(bindir / "python3", version="3.9.18", supported=False, selected="python3-old")
    _fake_python(bindir / "python", version="3.11.9", supported=True, selected="python")
    selected = tmp_path / "selected.log"
    env = {
        **os.environ,
        "PATH": f"{bindir}{os.pathsep}{os.environ.get('PATH', '')}",
        "PM_ALLOW_PROTECTED_PUSH": "1",
        "SELECT_LOG": str(selected),
    }
    proc = subprocess.run(
        [shutil.which("sh"), git_hook_path(hook)],
        input="refs/heads/local 0000 refs/heads/main 1111\n",
        capture_output=True, text=True, encoding="utf-8", errors="replace", env=env,
    )
    assert proc.returncode == 0, proc.stdout + proc.stderr
    assert selected.read_text(encoding="utf-8").splitlines() == ["python"]


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh 부재")
def test_embedded_hook_reports_all_old_python_versions(tmp_path):
    hook_dir = tmp_path / "hooks"
    engine_root = tmp_path / "engine"
    bindir = tmp_path / "bin"
    hook_dir.mkdir()
    bindir.mkdir()
    tools = engine_root / ".project_manager" / "tools"
    tools.mkdir(parents=True)
    (tools / "board.py").write_text("# fake board\n", encoding="utf-8")
    shutil.copy2(TOOLS / "python_floor.py", tools / "python_floor.py")
    write_lf(hook_dir / "protected", "main\n")
    write_lf(hook_dir / "engine-root", f"{engine_root}\n")
    write_lf(hook_dir / "gate-contract", "release\n")
    hook = hook_dir / "pre-push"
    write_lf(hook, protected_hooks._PROTECTED_PRE_PUSH_HOOK)
    hook.chmod(0o755)

    _fake_python(bindir / "python3", version="3.9.18", supported=False, selected="python3-old")
    _fake_python(bindir / "python", version="2.7.18", supported=False, selected="python-old")
    _fake_python(bindir / "py", version="3.10.14", supported=False, selected="py-old")
    env = {
        **os.environ,
        "PATH": f"{bindir}{os.pathsep}{os.environ.get('PATH', '')}",
        "PM_ALLOW_PROTECTED_PUSH": "1",
    }
    proc = subprocess.run(
        [shutil.which("sh"), git_hook_path(hook)],
        input="refs/heads/local 0000 refs/heads/main 1111\n",
        capture_output=True, text=True, encoding="utf-8", errors="replace", env=env,
    )
    assert proc.returncode == 1
    assert "board.py 를 못 찾았다" not in proc.stderr
    assert "Python 3.11+ 필요" in proc.stderr
    assert "python3=3.9" in proc.stderr
    assert "python=2.7" in proc.stderr
    assert "py=3.10" in proc.stderr


# ── 출하 파이썬이 하한보다 새 문법을 쓰지 않는다 ────────────────────────────────────────────────────
# 2026-11-30 실측: 엔진 파일 8개가 같은 따옴표를 겹친 f-string(Python 3.12 문법)을 써서 Debian 12 의
# Python 3.11.2 에서 `pm-config` 가 SyntaxError 로 뜨지 않았다. 시험 머신의 Python 이 3.12 이상이어도
# 잡히도록 tokenize 가 풀어 주는 f-string 토큰으로 판정한다.
def _string_quote(literal: str) -> str:
    body = literal.lstrip("rRfFbBuU")
    return body[:3] if body[:3] in ('"""', "'''") else body[:1]


def _reuses_outer_quote(outer: str, inner: str) -> bool:
    """3.11 까지는 f-string 의 식 안에서 바깥 따옴표를 다시 쓸 수 없다(삼중 바깥은 같은 삼중만 금지)."""
    return inner[:1] == outer[:1] and (len(outer) == 1 or len(inner) == 3)


def _newer_fstring_lines(source: str) -> list[int]:
    """Python 3.12 에서만 되는 f-string 쓰임의 줄 번호. 식 안에서 바깥과 같은 따옴표, 역슬래시, 주석,
    한 줄짜리 f-string 식 안의 줄바꿈이다."""
    lines: list[int] = []
    outer: list[str] = []
    for token in tokenize.generate_tokens(io.StringIO(source).readline):
        if token.type == tokenize.FSTRING_START:
            quote = _string_quote(token.string)
            if outer and _reuses_outer_quote(outer[-1], quote):
                lines.append(token.start[0])
            outer.append(quote)
        elif token.type == tokenize.FSTRING_END:
            outer.pop()
        elif token.type == tokenize.FSTRING_MIDDLE:
            if len(outer) > 1 and "\\" in token.string:
                lines.append(token.start[0])
        elif outer:
            if token.type == tokenize.STRING and _reuses_outer_quote(outer[-1], _string_quote(token.string)):
                lines.append(token.start[0])
            if "\\" in token.string or token.type == tokenize.COMMENT:
                lines.append(token.start[0])
            if token.type in (tokenize.NL, tokenize.NEWLINE) and len(outer[-1]) == 1:
                lines.append(token.start[0])
    return sorted(set(lines))


def _floor_syntax_problems(path: Path) -> list[str]:
    source = path.read_text(encoding="utf-8")
    try:
        ast.parse(source, filename=str(path), feature_version=pm_engine.MIN_PYTHON)
    except SyntaxError as exc:
        return [f"{path.relative_to(REPO).as_posix()}:{exc.lineno}: {exc.msg}"]
    if not hasattr(tokenize, "FSTRING_START"):
        return []  # 3.12 미만 인터프리터는 위 parse 가 자기 문법으로 이미 걸렀다
    return [f"{path.relative_to(REPO).as_posix()}:{line}: 하한보다 새 f-string 문법"
            for line in _newer_fstring_lines(source)]


def test_newer_fstring_syntax_is_recognised():
    """판정 자체의 확인: 3.12 에서만 되는 꼴은 잡고 3.11 에서 되는 꼴은 잡지 않는다."""
    if not hasattr(tokenize, "FSTRING_START"):
        pytest.skip("f-string 토큰은 Python 3.12 이상의 tokenize 에만 있다")
    newer = ['x = f"{d["k"]}"\n', "x = f'{d['k']}'\n", 'x = f"{f"{a}"}"\n', 'x = f"{"\\n".join(a)}"\n',
             'x = f"""{d["""k"""]}"""\n', 'x = f"{a  # c\n}"\n']
    older = ['x = f"{d[\'k\']}"\n', "x = f'{d[\"k\"]}'\n", 'x = f"""{d["k"]}"""\n', 'x = f"a\\n{a}"\n',
             'x = f"{a!r:>{w}}"\n', 'x = f"""{\na\n}"""\n']
    assert all(_newer_fstring_lines(source) for source in newer)
    assert not any(_newer_fstring_lines(source) for source in older)


def test_shipped_python_uses_no_syntax_newer_than_the_floor():
    """엔진 하한(`pm_engine.MIN_PYTHON`)보다 새 문법이 출하 파이썬(엔진, 어댑터, 관리자, 템플릿 사본)에 없다."""
    assert pm_engine.MIN_PYTHON == (3, 11), "f-string 판정은 3.11 문법 기준이다. 하한을 올리면 이 시험을 고친다"
    problems: list[str] = []
    for relative in repo_files.list_repo_owned_files(REPO, Path("."), mode=repo_files.OWNED):
        if relative.suffix == ".py" and relative.parts[0] != "tests":
            problems += _floor_syntax_problems(REPO / relative)
    assert not problems, "\n".join(problems)
