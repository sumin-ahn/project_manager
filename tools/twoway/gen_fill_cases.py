"""자리 표시 치환과 자유서술 채우기(R6-04)의 Python 결과를 입력마다 적는다 (Rust 대조 입력 `fill_parity.rs`).

사용: python3 -B tools/twoway/gen_fill_cases.py [--engine <엔진 tools 폴더>] [--out <파일>] [--check]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-infra/tests/fixtures/fill_cases.hex` 다. `--check` 는
다시 만들어 그 파일과 바이트로 견주고, 같으면 `자료 같음: <경로>`, 다르면 `자료 다름: <경로>` 와 rc 1 이다(파일을 쓰지 않는다).

한 줄은 `묶음<TAB>Rust 이름(모듈::이름)<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 결과는 반환값이고 예외면
`{"raise": 이름, "text": str(예외)}` 다. 파일을 쓰는 함수는 임시 폴더에 입력 파일을 두고 불러 끝 바이트(출하 파일은 sha256)·반환·
표준 출력·오류를 적는다(절대 경로는 적지 않는다). 출하 파일 입력은 (판, 판 기준 경로)로 적고 두 판이 같은 체크아웃의 바이트를 읽는다.
Python 판과 다르게 가는 입력(설계 6장 D1~D6·D15)은 파이썬으로만 돌려 묶음마다 "다른 동작으로 뺀 입력 N" 을 찍고 자료에 싣지 않는다.
D16(실패 메모·stall raw 머리에서 "(fail-soft)" 를 뺌)은 Python 글의 그 낱말 한 곳만 뺀 바이트로 맞댄다.
끝에 대상 함수마다 지나지 않은 줄(옮기지 않는 갈래의 줄은 `NOT_PORTED` 로 뺀다)과 합계를 찍는다. 지나지 않은 줄이 있거나 0줄 묶음,
없는 묶음, Rust 이름이 없는 줄이면 실패로 끝난다. 실제 하네스를 띄우지 않으며 환경 변수는 그 이름만 잠깐 바꿨다 되돌린다(이 PC 의
값을 읽어 싣지 않는다). 경로 표시 글은 마디 하나이거나 `/` 로 적어 어느 OS 에서 만들어도 같은 바이트다.
"""
import sys

sys.dont_write_bytecode = True  # python3 -I 는 PYTHONDONTWRITEBYTECODE 를 무시한다
import argparse
import contextlib
import hashlib
import io
import json
import os
import subprocess
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "fill_cases.hex"
BUNDLES = ("exclude", "subst_map", "subst", "mark", "scan", "model", "render", "stub", "prompt", "argv", "optin", "fillharness",
           "choice", "limits", "runner", "advisory", "result", "notice")
TEMPLATE_DIRS = ("claude_code", "codex", "opencode")
MANIFEST_REL = ".project_manager/engine.manifest"
TODAY = "2026-12-11"

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
parser.add_argument("--check", action="store_true")
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine))
from pm_engine.app import add_harness, import_fill, import_render
from pm_engine.domain import home as home_module
from pm_engine.domain import install_rules
from pm_engine.infra import install_source
from pm_engine.infra.harness import watchdog

FREE_FORM = list(install_rules.FREE_FORM_TOKENS)

# ── 지나지 않은 줄 ──
TARGETS = [install_source._derive_sed_exclude_relpaths, install_source._should_substitute, install_source._is_engine_metadata,
           install_source._consumption_time_tokens, install_source._is_template_scaffold, import_render._substitution_map,
           import_render.substitute_placeholders, import_render.render_managed_files, import_render._render_managed_relpaths,
           import_fill._mark_todos, import_fill._fill_targets, import_fill._token_present, import_fill._iter_copied_files,
           import_fill.resolve_opencode_model, import_fill._substitute_model_token, import_fill._prompt_model_choice,
           import_fill.ensure_pm_playbook_local_stub, import_fill._build_fill_prompt, import_fill._build_runner_argv,
           import_fill._live_harness_allowed, import_fill._resolve_fill_harness, import_fill._real_harness_runner,
           import_fill.fill_harness_cap_advisory, import_fill._print_fill_result, import_fill._run_manual_fill,
           add_harness._print_codex_trust_guidance, add_harness._print_claude_trust_guidance, add_harness._print_kept_notice,
           add_harness._generated_template_sibling, add_harness._notation_rerender_contexts]


def code_lines(code):
    lines = {line for _, _, line in code.co_lines() if line is not None and line != code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_lines"):
            lines |= code_lines(const)
    return lines


FILES = {Path(f.__code__.co_filename).resolve() for f in TARGETS}
SEEN = set()


def tracer(frame, event, _arg):
    p = Path(frame.f_code.co_filename).resolve()
    if p in FILES:
        if event == "line":
            SEEN.add((p, frame.f_lineno))
        return tracer
    return None


rows = []
python_only = {}


def note_python_only(bundle):
    python_only[bundle] = python_only.get(bundle, 0) + 1


def raised(exc):
    return {"raise": type(exc).__name__, "text": str(exc)}


def add(bundle, name, args, result):
    rows.append((bundle, name, list(args), result))


@contextlib.contextmanager
def env_values(values):
    """환경 변수 이름들을 잠깐 값(None 이면 없음)으로 둔다. 원래 값은 되돌리기만 하고 싣지 않는다."""
    saved = {name: os.environ.pop(name, None) for name in values}
    try:
        for name, value in values.items():
            if value is not None:
                os.environ[name] = value
        yield
    finally:
        for name, value in saved.items():
            os.environ.pop(name, None)
            if value is not None:
                os.environ[name] = value


@contextlib.contextmanager
def captured():
    """(표준 출력, 표준 오류) 글을 잡는다."""
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        yield out, err


def write_bytes(root: Path, rel: str, data: bytes):
    path = root.joinpath(*rel.split("/"))
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def read_bytes(root: Path, rel: str) -> bytes:
    return root.joinpath(*rel.split("/")).read_bytes()


def shipped_bytes(template_dir: str, rel: str) -> bytes:
    return (REPO_ROOT / "templates" / template_dir).joinpath(*rel.split("/")).read_bytes()


def shipped_text_files(template_dir: str):
    """판의 full 출하 파일 가운데 UTF-8 글(판 기준 경로 차례). 엔진 사본(`.project_manager/tools/`)은 Rust 판이 싣지 않으므로 뺀다(U1-A)."""
    root = REPO_ROOT / "templates" / template_dir
    out = []
    for rel, src in sorted(install_source._iter_source_files(root, "full")):
        if install_source._is_engine_source(rel):
            continue
        try:
            text = Path(src).read_bytes().decode("utf-8")
        except UnicodeDecodeError:
            continue
        out.append((rel.as_posix(), text))
    return out


sys.settrace(tracer)

# ── exclude: 치환 제외 ──
MANIFESTS = [shipped_bytes(d, MANIFEST_REL).decode("utf-8") for d in TEMPLATE_DIRS] + [
    ".project_manager/wiki/pm_role.md\n.project_manager/wiki/pm_new.md\n",
    ".project_manager/wiki/pm_state.template.md\n.project_manager/wiki/pm_x_template.md\n.project_manager/wiki/_template.md\n",
    ".project_manager/wiki/sub/pm_a.md\n.project_manager/wiki/README.md\nCLAUDE.md\n.project_manager/wiki/pm_a.txt\n",
    ".project_manager\\wiki\\pm_win.md\n# .project_manager/wiki/pm_comment.md\n\n   \n",
    ".project_manager/wiki/pm_render.md    @render\n.project_manager/wiki/pm_owned.md @target-owned\n.project_manager/wiki/qm_role.md\n",
]
with tempfile.TemporaryDirectory() as tmp:
    for text in MANIFESTS:
        path = Path(tmp) / "engine.manifest"
        path.write_text(text, encoding="utf-8", newline="")
        add("exclude", "fill_rules::sed_exclude_relpaths", [text], sorted(install_source._derive_sed_exclude_relpaths(path)))
CLAUDE_EXCLUDE = sorted(install_source._derive_sed_exclude_relpaths(REPO_ROOT / "templates" / "claude_code" / ".project_manager" / "engine.manifest"))
EXCLUDE_PATHS = [
    ".project_manager/wiki/pm_role.md", ".project_manager/wiki/pm_playbook.md", ".project_manager/wiki/pm_principles.md",
    ".project_manager/wiki/pm_state.template.md", ".project_manager/wiki/domain/_template.md", ".project_manager/wiki/README.md",
    ".project_manager/engine.manifest", "x/.project_manager/engine.manifest", "x.project_manager/engine.manifest",
    ".project_manager/engine.manifest.bak", ".claude/some_adapter_hook.sh", "CLAUDE.md", "AGENTS.md", ".codex/agents/pm.toml",
    ".project_manager/wiki/pm_state.md", "a/.project_manager/wiki/pm_state.template.md", ".project_manager/wiki/domain/x.md",
    "pm_role.md", ".project_manager/wiki/pm_role.local.md", ".opencode/agents/pm.md",
]
for rel in EXCLUDE_PATHS:
    for exclude in (CLAUDE_EXCLUDE, []):
        add("exclude", "fill_rules::should_substitute", [rel, exclude], install_source._should_substitute(Path(rel), frozenset(exclude)))
    add("exclude", "fill_rules::consumption_time_tokens", [rel], sorted(install_source._consumption_time_tokens(Path(rel))))

# ── subst_map: 치환 지도 ──
NAMES = ["", " ", "한글 프로젝트", "it's \"q\"", "{{DATE}}", "a{{", "X {{DATE}} Y", "Demo"]
for name in NAMES:
    for today in (TODAY, "1999-01-01"):
        add("subst_map", "fill_rules::substitution_map", [name, today],
            [[k, v] for k, v in import_render._substitution_map(name, today).items()])


# ── subst: 치환(파일) ──
def run_subst(content: bytes, rel: str, manifest: bytes, subs):
    with tempfile.TemporaryDirectory() as tmp:
        dest = Path(tmp) / "inst"
        write_bytes(dest, MANIFEST_REL, manifest)
        write_bytes(dest, rel, content)
        try:
            with captured() as (out, err):
                changed = import_render.substitute_placeholders(dest, dict(subs), {Path(rel)})
        except Exception as exc:  # noqa: BLE001 — 자료에 싣는다
            return raised(exc), None
        assert out.getvalue() == "" and err.getvalue() == "", (out.getvalue(), err.getvalue())
        return changed, read_bytes(dest, rel)


def d5(subs):
    """값에 중괄호가 든 지도(D5: 값 안의 자리 표시를 Python 은 다시 바꾼다)."""
    return any(value and ("{" in value or "}" in value) for _, value in subs)


for template_dir in TEMPLATE_DIRS:
    manifest = shipped_bytes(template_dir, MANIFEST_REL)
    for rel, text in shipped_text_files(template_dir):
        if "{{" not in text:
            continue
        for name in ("Demo 프로젝트", ""):
            subs = list(import_render._substitution_map(name, TODAY).items())
            changed, data = run_subst(text.encode("utf-8"), rel, manifest, subs)
            add("subst", "install_fill::substitute_placeholders", ["shipped", template_dir, rel, [list(p) for p in subs]],
                {"changed": changed, "sha256": hashlib.sha256(data).hexdigest()})
HAND_MANIFEST = ".project_manager/wiki/pm_role.md\n.project_manager/wiki/pm_new.md\n"
HAND_SUBST = [
    ("doc.md", "a {{FOO}} b {{PROJECT_NAME}} c {{project_name}} {{ PROJECT_NAME }}\n"),
    ("doc.md", "name={{PROJECT_NAME}}\r\ndate={{DATE}}\r\n"),
    ("doc.md", "x\r{{PROJECT_TAGLINE}}\ry"),
    ("doc.md", "{{PROJECT_NAME}}"),
    ("doc.md", "{{{{DATE}}}}"),
    ("doc.md", "{{PROJECT_NAME}}{{DATE}}{{PROJECT_TAGLINE}}"),
    ("doc.md", "{{PROJECT_NAME} {PROJECT_NAME}} {{DATE"),
    ("doc.md", "\ufeff{{PROJECT_NAME}}\n"),
    ("doc.md", "줄\u2028{{DATE}}\u0085끝"),
    ("doc.md", "토큰 없음\n"),
    ("doc.md", ""),
    (".project_manager/wiki/pm_state.template.md", "{{PROJECT_NAME}} {{DATE}}\n"),
    (".project_manager/wiki/domain/_template.md", "date: {{DATE}}\nname: {{PROJECT_NAME}}\n"),
    (".project_manager/wiki/pm_role.md", "{{PROJECT_NAME}} 설명\n"),
    (".project_manager/wiki/pm_new.md", "{{DATE}}\n"),
    (".codex/agents/pm.toml", "name = \"{{PROJECT_NAME}}\"\n"),
]
for rel, text in HAND_SUBST:
    for name in ("Demo", "", "X {{DATE}} Y"):
        subs = list(import_render._substitution_map(name, TODAY).items())
        changed, data = run_subst(text.encode("utf-8"), rel, HAND_MANIFEST.encode("utf-8"), subs)
        if d5(subs):
            note_python_only("subst")
            continue
        add("subst", "install_fill::substitute_placeholders", ["hand", rel, text.encode("utf-8").hex(), HAND_MANIFEST, [list(p) for p in subs]],
            {"changed": changed, "bytes": data.hex()})
for data in (b"\xff\xfe{{PROJECT_NAME}}\n", b"ok {{DATE}} \xe0\x80\n"):
    subs = list(import_render._substitution_map("Demo", TODAY).items())
    changed, out_bytes = run_subst(data, "bin.md", HAND_MANIFEST.encode("utf-8"), subs)
    add("subst", "install_fill::substitute_placeholders", ["hand", "bin.md", data.hex(), HAND_MANIFEST, [list(p) for p in subs]],
        {"changed": changed, "bytes": out_bytes.hex()})
manifest_with_token = HAND_MANIFEST + "# {{PROJECT_NAME}} 설명\n"
subs = list(import_render._substitution_map("Demo", TODAY).items())
changed, out_bytes = run_subst(manifest_with_token.encode("utf-8"), MANIFEST_REL, manifest_with_token.encode("utf-8"), subs)
add("subst", "install_fill::substitute_placeholders", ["hand", MANIFEST_REL, manifest_with_token.encode("utf-8").hex(), manifest_with_token,
                                                       [list(p) for p in subs]], {"changed": changed, "bytes": out_bytes.hex()})

# ── mark: TODO 표시 ──
MARKER = " <!-- TODO: 손으로 채우세요 -->"


def per_line(text, tokens):
    """줄마다 표시(Rust 규칙) — D6 을 가르는 데만 쓴다."""
    out, marked = [], set()
    for line in text.splitlines(keepends=True):
        hits = [t for t in tokens if t in line]
        if hits and "TODO" not in line:
            body = line.rstrip("\r\n")
            out.append(body + MARKER + line[len(body):])
            marked.update(hits)
        else:
            out.append(line)
    return "".join(out), sorted(marked)


def run_mark(data: bytes):
    with tempfile.TemporaryDirectory() as tmp:
        dest = Path(tmp) / "inst"
        write_bytes(dest, "doc.md", data)
        with captured() as (out, err):
            todos = import_fill._mark_todos(dest, FREE_FORM, {Path("doc.md")})
        assert out.getvalue() == "" and err.getvalue() == ""
        return todos, read_bytes(dest, "doc.md")


def add_mark(args, data: bytes, digest: bool):
    todos, out_bytes = run_mark(data)
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        text = None
    if text is not None and (per_line(text, FREE_FORM)[0].encode("utf-8") != out_bytes or per_line(text, FREE_FORM)[1] != todos):
        note_python_only("mark")
        return
    result = {"todos": todos, "sha256": hashlib.sha256(out_bytes).hexdigest()} if digest else {"todos": todos, "bytes": out_bytes.hex()}
    add("mark", "install_fill::run_manual_fill", args, result)


for template_dir in TEMPLATE_DIRS:
    for rel, text in shipped_text_files(template_dir):
        if any(t in text for t in FREE_FORM):
            add_mark(["shipped", template_dir, rel], text.encode("utf-8"), True)
HAND_MARK = [
    "a {{PROTECTED_PATHS}}\r\nb\r\n", "a {{PROTECTED_PATHS}}\rb {{USER_GATE_ITEMS}}\r", "a {{USER_GATE_ITEMS}}\u2028b",
    "x {{USER_GATE_ITEMS}}\u0085y", "{{PROJECT_CONSTRAINTS}} and {{USER_GATE_ITEMS}}\r\n", "{{USER_GATE_ITEMS}} <!-- TODO: already -->\n",
    "{{USER_GATE_ITEMS}} todo 소문자\n", "{{PROTECTED_PATHS}}", "same {{PROJECT_CONSTRAINTS}}\nsame {{PROJECT_CONSTRAINTS}}\n",
    "TODO x {{PROTECTED_PATHS}}\n{{PROTECTED_PATHS}}\n", "", "토큰 없음\n", "\ufeff{{PROTECTED_PATHS}}\n",
    "a\x0b{{PROTECTED_PATHS}}\x0cb\n", "{{PROJECT_NAME}}\n", "{{PROTECTED_PATHS}}\n\n{{USER_GATE_ITEMS}}\n",
    "pre {{PROTECTED_PATHS}} post\nTODO\n", "{{PROTECTED_PATHS}}\r\n{{PROTECTED_PATHS}}\n", "a {{PROTECTED_PATHS}}\n\x1c{{USER_GATE_ITEMS}}\n",
    "ab {{PROTECTED_PATHS}}\nb {{PROTECTED_PATHS}}\n",
]
for text in HAND_MARK:
    add_mark(["hand", text.encode("utf-8").hex()], text.encode("utf-8"), False)
add_mark(["hand", b"\xff{{PROTECTED_PATHS}}\n".hex()], b"\xff{{PROTECTED_PATHS}}\n", False)


# ── scan: 자유서술 토큰 판정 ──
def run_scan(files):
    with tempfile.TemporaryDirectory() as tmp:
        dest = Path(tmp) / "inst"
        for rel, data in files:
            write_bytes(dest, rel, data)
        with captured() as (out, err):
            found = import_fill._fill_targets(dest, {Path(rel) for rel, _ in files})
        assert out.getvalue() == "" and err.getvalue() == ""
        return found


SCAN_CASES = [
    [], [("a.md", b"{{USER_GATE_ITEMS}}\n")], [("a.md", b"none\n")],
    [("a.md", b"{{PROTECTED_PATHS}}"), ("b/c.md", b"{{PROJECT_CONSTRAINTS}} {{USER_GATE_ITEMS}}"), ("d.md", b"{{OPENCODE_PRO_MODEL}}")],
    [("bin.md", b"\xff{{PROTECTED_PATHS}}"), ("x.md", b"{{project_constraints}}")],
]
for files in SCAN_CASES:
    add("scan", "install_fill::fill_targets", [[[rel, data.hex()] for rel, data in files]], run_scan(files))


# ── model: opencode 모델 고르기 ──
class FakeStdin(io.StringIO):
    def __init__(self, text, tty):
        super().__init__(text)
        self._tty = tty

    def isatty(self):
        return self._tty


MODEL_MANIFEST = ".project_manager/wiki/pm_role.md\n"
CARD = b'model: "{{OPENCODE_PRO_MODEL}}"\n'


def run_model(files, model_arg, configured, tty, line, listed):
    with tempfile.TemporaryDirectory() as tmp:
        dest = Path(tmp) / "inst"
        write_bytes(dest, MANIFEST_REL, MODEL_MANIFEST.encode("utf-8"))
        for rel, data in files:
            write_bytes(dest, rel, data)
        runner = (lambda: (True, list(listed))) if listed is not None else (lambda: (False, []))
        with captured() as (out, err):
            result = import_fill.resolve_opencode_model(
                None, dest, {Path(rel) for rel, _ in files}, model_arg=model_arg, configured_model=configured,
                models_runner=runner, stdin=FakeStdin(line if line is not None else "", tty))
        return {"path": result.path, "model": result.model, "changed": result.changed, "available": list(result.available),
                "note": result.note, "stdout": out.getvalue(), "stderr": err.getvalue(),
                "files": [[rel, read_bytes(dest, rel).hex()] for rel, _ in files]}


AVAILABLE = ["ollama/m-one", "ollama/m-two"]
MODEL_CASES = [
    ([("pm.md", CARD)], "ollama/m-two", None, False, None, AVAILABLE),
    ([("pm.md", CARD)], "corp/private", None, False, None, AVAILABLE),
    ([("pm.md", CARD)], "corp/private", None, True, None, None),
    ([("pm.md", CARD)], None, "ollama/conf", True, "1\n", AVAILABLE),
    ([("pm.md", CARD)], None, None, True, "2\n", AVAILABLE),
    ([("pm.md", CARD)], None, None, True, "\n", AVAILABLE),
    ([("pm.md", CARD)], None, None, True, "9\n", AVAILABLE),
    ([("pm.md", CARD)], None, None, True, "x\n", AVAILABLE),
    ([("pm.md", CARD)], None, None, True, None, AVAILABLE),
    ([("pm.md", CARD)], None, None, False, None, AVAILABLE),
    ([("pm.md", CARD)], None, None, False, None, None),
    ([("pm.md", CARD)], None, None, True, None, None),
    ([("pm.md", CARD)], None, None, True, None, []),
    ([("CLAUDE.md", b"{{PROJECT_NAME}}\n")], "ollama/m-one", None, True, "1\n", AVAILABLE),
    ([("pm.md", b'model: "{{OPENCODE_PRO_MODEL}}"\r\nx: {{OPENCODE_PRO_MODEL}}\r\n'), ("b.md", b"none\n")], None, None, True, "1\n", AVAILABLE),
    ([(".project_manager/wiki/pm_role.md", CARD), ("pm.md", CARD)], "m/x", None, False, None, AVAILABLE),
    ([("pm.md", CARD)], "", None, False, None, AVAILABLE),
]
for files, model_arg, configured, tty, line, listed in MODEL_CASES:
    args = [[[rel, data.hex()] for rel, data in files], model_arg, configured, tty, line, listed]
    add("model", "install_fill::resolve_opencode_model", args, run_model(files, model_arg, configured, tty, line, listed))


# ── render: 그리기 채널 ──
def run_render(files, manifest, subs, notation, fallback, skills):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp) / "home"
        for skill in skills:
            write_bytes(root, f".claude/skills/{skill}/SKILL.md", b"x\n")
        home = home_module.Home(root=root, board_root=root / ".project_manager" / "board", local_dir=root / ".project_manager" / ".local",
                                local_conf=root / ".project_manager" / "local.conf")
        dest = Path(tmp) / "inst"
        write_bytes(dest, MANIFEST_REL, manifest.encode("utf-8"))
        for rel, data in files:
            write_bytes(dest, rel, data)
        try:
            with captured() as (out, err):
                changed = import_render.render_managed_files(
                    home, dest, dict(subs), {Path(rel) for rel, _ in files},
                    entry_notation_templates={rel: tuple(dirs) for rel, dirs in notation}, installed_notation_context=tuple(fallback),
                    conf={})
        except Exception as exc:  # noqa: BLE001 — 자료에 싣는다
            return raised(exc)
        assert out.getvalue() == ""
        return {"changed": changed, "stderr": err.getvalue(), "files": [[rel, read_bytes(dest, rel).hex()] for rel, _ in files]}


ADDED = "# >>> pm add-harness @render (local·pm_update-preserved) >>>\n.claude/agents    @render\n# <<< pm add-harness @render (local) <<<\n"
WIKI_DOC = ".project_manager/wiki/raw/README.md"
RENDER_CASES = [
    ([("CLAUDE.md", b"# {{PROJECT_NAME}}\n`/pm-bootstrap`\n")], "CLAUDE.md    @render\n", [("{{PROJECT_NAME}}", "Demo")],
     [("CLAUDE.md", ["claude_code"])], [], ["pm-bootstrap"]),
    ([(".codex/agents/pm.toml", b'name = "{{PROJECT_NAME}}"\n'), ("notes.txt", b"{{PROJECT_NAME}}\n")], ".codex/agents    @render\n",
     [("{{PROJECT_NAME}}", "Demo")], [], [], []),
    ([(WIKI_DOC, b"`/spike-new` \xeb\xa1\x9c\n")], "CLAUDE.md    @render\n", [], [], ["claude_code"], ["spike-new"]),
    ([(WIKI_DOC, b"`/spike-new` \r\n/spike-new\r\n")], "CLAUDE.md    @render\n", [], [], ["claude_code", "codex"], ["spike-new"]),
    ([(".project_manager/wiki/pm_role.md", b"`/pm-bootstrap`\n")], "CLAUDE.md    @render\n", [],
     [(".project_manager/wiki/pm_role.md", ["codex", "opencode"])], ["claude_code"], ["pm-bootstrap"]),
    ([("AGENTS.md", b"`/pm-bootstrap` {{PROJECT_NAME}}\n")], "CLAUDE.md    @render\n", [("{{PROJECT_NAME}}", "N")],
     [("AGENTS.md", ["codex", "opencode"])], [], ["pm-bootstrap"]),
    ([(".claude/agents/pm.md", b"# {{PROJECT_NAME}}\r\n")], ADDED, [("{{PROJECT_NAME}}", "Demo")], [], [], []),
    ([("CLAUDE.md", b"# {{PROJECT_NAME}}\n")], "CLAUDE.md    @render\n", [("{{PROJECT_NAME}}", "")], [], [], []),
    ([("CLAUDE.md", b"# {{FOO_BAR}}\n")], "CLAUDE.md    @render\n", [], [], [], []),
    ([("CLAUDE.md", b"\xff{{PROJECT_NAME}}\n")], "CLAUDE.md    @render\n", [("{{PROJECT_NAME}}", "Demo")], [], [], []),
    ([(".project_manager/wiki/x.md", b"`/spike-new`\n")], "CLAUDE.md    @render\n", [], [(".project_manager/wiki/", ["codex"])],
     ["claude_code"], ["spike-new"]),
    ([("CLAUDE.md", b"# x\n")], "", [], [], [], []),
]
for files, manifest, subs, notation, fallback, skills in RENDER_CASES:
    args = [[[rel, data.hex()] for rel, data in files], manifest, [list(p) for p in subs], [[rel, dirs] for rel, dirs in notation], fallback, skills]
    add("render", "install_render::render_managed_files", args, run_render(files, manifest, subs, notation, fallback, skills))

# ── stub: playbook 스텁 ──
for state in ("none", "file"):
    with tempfile.TemporaryDirectory() as tmp:
        dest = Path(tmp) / "inst"
        dest.mkdir()
        if state == "file":
            write_bytes(dest, import_fill.PM_PLAYBOOK_LOCAL_RELPATH.as_posix(), b"mine\n")
        status = import_fill.ensure_pm_playbook_local_stub(dest, None)
        add("stub", "install_fill::ensure_playbook_local_stub", [state],
            {"status": status, "bytes": read_bytes(dest, import_fill.PM_PLAYBOOK_LOCAL_RELPATH.as_posix()).hex()})

# ── prompt·argv ──
# 경로 표시 글은 마디 하나로 둔다(`str(Path)` 가 OS 마다 같게).
DESTS = ["inst", "프로젝트 a", "x y(1)"]
COMBOS = [[t for i, t in enumerate(FREE_FORM) if mask & (1 << i)] for mask in range(1, 8)]
for dest in DESTS:
    for tokens in COMBOS:
        add("prompt", "fill_rules::fill_prompt", [dest, tokens], import_fill._build_fill_prompt(Path(dest), tokens))
for harness in ("claude", "codex", "opencode", "gemini", "Claude"):
    for dest in DESTS:
        prompt_file = f"{dest} p.md"
        try:
            result = import_fill._build_runner_argv(harness, Path(dest), Path(prompt_file))
        except ValueError as exc:
            result = raised(exc)
        add("argv", "install_fill::fill_argv", [harness, str(Path(dest)), str(Path(prompt_file))], result)

# ── optin·fillharness ──
for value in (None, "", "1", " 1\n", "true", "TRUE", "yes", "on", "On", "0", "no", "2", "１", "\t"):
    with env_values({install_rules.LIVE_HARNESS_ENV: value}):
        add("optin", "fill_rules::live_harness_opted_in", [value], import_fill._live_harness_allowed("auto"))
for explicit in (None, "codex", "opencode"):
    for selected in (["claude"], ["opencode", "codex"], ["claude", "opencode", "codex"], ["codex"]):
        add("fillharness", "fill_rules::resolve_fill_harness", [explicit, selected], import_fill._resolve_fill_harness(explicit, tuple(selected)))

# ── choice: 모델 고르기 안내와 입력 ──
for models in (["ollama/m-one"], ["a/1", "b/2", "c/3"]):
    for line in ("", "\n", "2\n", " 2 \n", "+2\n", "\u0662\n", "2_0\n", "0\n", "4\n", "x\n", None, "\uff12\n", "1"):
        with captured() as (out, _err):
            choice = import_fill._prompt_model_choice(models, io.StringIO(line if line is not None else ""))
        add("choice", "fill_rules::parse_model_choice", [models, line], {"stdout": out.getvalue(), "choice": choice})


# ── limits·runner: 상한 줄과 실행 끝 ──
class FakeWatchdog:
    """`run_with_first_event_watchdog` 대역 — 정한 값을 돌려주거나 정한 예외를 던진다."""

    def __init__(self, outcome):
        self.outcome = outcome

    def __call__(self, argv, **_kwargs):
        if isinstance(self.outcome, BaseException):
            raise self.outcome
        return self.outcome


@contextlib.contextmanager
def fake_watchdog(outcome):
    saved = watchdog.run_with_first_event_watchdog
    watchdog.run_with_first_event_watchdog = FakeWatchdog(outcome)
    try:
        yield
    finally:
        watchdog.run_with_first_event_watchdog = saved


def without_fail_soft(text, python_text, rust_text):
    """D16: Rust 판은 사용자에게 보이는 글에 Python 메모 글의 "(fail-soft)" 를 쓰지 않는다(티켓 결정 PM 판단 3). 정해 둔 꼴 한 곳만
    바꾸고 그 꼴이 없으면 멈춘다(넓게 가리지 않는다)."""
    if text.count(python_text) != 1:
        raise SystemExit(f"D16 꼴이 한 번 있어야 한다: {python_text!r}")
    return text.replace(python_text, rust_text)


def run_runner(harness, outcome, conf=None):
    with tempfile.TemporaryDirectory() as tmp:
        dest = Path(tmp) / "inst"
        dest.mkdir()
        if conf is not None:
            write_bytes(dest, ".project_manager/local.conf", conf.encode("utf-8"))
        argv = import_fill._build_runner_argv(harness, dest, dest / "p.md")
        with env_values({"PM_OC_FIRST_EVENT_TIMEOUT": None, "PM_OC_STALL_RETRIES": None}), fake_watchdog(outcome), captured() as (_out, err):
            ok, output = import_fill._real_harness_runner(argv, "prompt", cwd=dest)
        return ok, output, err.getvalue()


for harness in ("claude", "codex", "opencode"):
    for conf in (None, f"harness.{harness}.idle_timeout=7\nharness.{harness}.wall_timeout=11\n", "harness.claude.wall_timeout=5\n", ""):
        _ok, _output, stderr = run_runner(harness, subprocess.CompletedProcess(["x"], 0, "x", ""), conf)
        add("limits", "install_fill::run_auto_fill", [harness, conf], stderr.splitlines()[0])


def parsed_reply(harness, output):
    if harness == "opencode":
        return import_fill._parse_opencode_json(output)
    if harness == "codex":
        return import_fill._parse_codex_json(output)
    return output


CODEX_OK = '{"type":"thread.started","thread_id":"t"}\n{"type":"item.completed","item":{"type":"agent_message","text":"제안 A\\n둘째"}}\n'
RUNNER_CASES = [
    ("claude", {"kind": "done", "rc": 0, "stdout": "제안: 제약 A\n보호 경로 B\n", "stderr": ""}, False),
    ("codex", {"kind": "done", "rc": 0, "stdout": CODEX_OK, "stderr": ""}, False),
    ("claude", {"kind": "done", "rc": 3, "stdout": "partial-out\n", "stderr": "err-line\n"}, False),
    ("codex", {"kind": "done", "rc": 1, "stdout": "", "stderr": "only-err\n"}, False),
    ("opencode", {"kind": "done", "rc": 2, "stdout": "out", "stderr": ""}, False),
    ("claude", {"kind": "done", "rc": 0, "stdout": "제안\n", "stderr": "warn-line\n"}, True),  # D15
    ("claude", {"kind": "done", "rc": 0, "stdout": "", "stderr": ""}, True),  # D1
    ("claude", {"kind": "done", "rc": 0, "stdout": "  \n", "stderr": ""}, True),  # D1
    ("codex", {"kind": "done", "rc": 0, "stdout": "{not json", "stderr": ""}, True),  # D2
    ("opencode", {"kind": "done", "rc": 0, "stdout": '{"type":"text","part":{"text":"x"}}\n', "stderr": ""}, True),  # D3
    ("codex", {"kind": "idle", "threshold": 1.0, "silence": 1.4, "stdout": "started\n", "stderr": ""}, False),
    ("codex", {"kind": "idle", "threshold": 900.0, "silence": 900.0, "stdout": "", "stderr": "e"}, False),
    ("claude", {"kind": "wall", "threshold": 2.0, "silence": 2.0, "stdout": "started\n", "stderr": "x\n"}, False),
    ("claude", {"kind": "wall", "threshold": 3600.0, "silence": None, "stdout": "", "stderr": ""}, False),
    ("opencode", {"kind": "stall", "threshold": 1.0, "message": "startup stall 이 1회 연속 발생 — 재시도 소진.", "stdout": "", "stderr": "boot\n"},
     False),
    ("opencode", {"kind": "stall", "threshold": 90.0, "message": "m", "stdout": "o", "stderr": ""}, False),
    ("claude", {"kind": "notfound"}, False),
    ("codex", {"kind": "notfound"}, False),
]
for harness, case, python_only_case in RUNNER_CASES:
    kind = case["kind"]
    if kind == "done":
        outcome = subprocess.CompletedProcess(["x"], case["rc"], case["stdout"], case["stderr"])
    elif kind == "idle":
        outcome = watchdog.IdleTimeoutExpired(["x"], case["threshold"], idle_seconds=case["silence"], output=case["stdout"], stderr=case["stderr"])
    elif kind == "wall":
        outcome = watchdog.WallTimeoutExpired(["x"], case["threshold"], silence_seconds=case["silence"], output=case["stdout"],
                                              stderr=case["stderr"])
    elif kind == "stall":
        outcome = watchdog.StallWatchdogError(case["message"], timeout_axis=watchdog.TIMEOUT_KIND_FIRST_EVENT, threshold_seconds=case["threshold"],
                                              output=case["stdout"], stderr=case["stderr"])
    else:
        outcome = FileNotFoundError(2, "No such file or directory")
    ok, output, _stderr = run_runner(harness, outcome)
    if python_only_case:
        note_python_only("runner")
        continue
    if kind == "stall":
        output = without_fail_soft(output, "재시도 소진(fail-soft): ", "재시도 소진: ")
    result = {"outcome": "reply", "text": parsed_reply(harness, output)} if ok else {"outcome": "failed", "text": output}
    add("runner", "install_fill::classify_fill_run", [harness, case], result)
for exc in (watchdog.ProcessCleanupError("kill 실패", output="o"), PermissionError(13, "Permission denied")):
    run_runner("claude", exc)  # D12: Python 은 채우기 실패 값, Rust 는 엔진 오류
    note_python_only("runner")

# ── advisory: 호출층 상한 안내 ──
MARKER_NAMES = sorted({name for names in watchdog.HARNESS_SESSION_MARKERS.values() for name in names})
CAP_NAMES = sorted({name for name in watchdog.HARNESS_CAP_ENV.values() if name})
for harness in ("claude", "codex", "opencode"):
    for marker in [None] + MARKER_NAMES:
        for cap in (None, "x", "600000", "99999999"):
            values = {name: None for name in MARKER_NAMES + CAP_NAMES + ["PM_OC_FIRST_EVENT_TIMEOUT", "PM_OC_STALL_RETRIES"]}
            if marker:
                values[marker] = "1"
            if cap is not None:
                values["BASH_MAX_TIMEOUT_MS"] = cap
            with env_values(values):
                result = import_fill.fill_harness_cap_advisory(harness, None)
            add("advisory", "install_fill::fill_harness_cap_advisory", [harness, marker, cap], result)


# ── result: 결과 줄 ──
class FixedNow:
    @staticmethod
    def now():
        import datetime as real
        return real.datetime(2026, 12, 11, 13, 51, 0)


def printed(result):
    with captured() as (out, _err):
        import_fill._print_fill_result(result, False)
    return out.getvalue()


@contextlib.contextmanager
def fixed_names():
    """raw·프롬프트 파일 이름의 시각·무작위 칸을 고정한다(자료가 같은 바이트가 되게)."""
    saved_datetime, saved_token = import_fill.datetime, import_fill.secrets.token_hex
    import_fill.datetime = type("FixedDatetime", (), {"datetime": FixedNow})
    import_fill.secrets.token_hex = lambda _n: "0a1b2c3d"
    try:
        yield
    finally:
        import_fill.datetime, import_fill.secrets.token_hex = saved_datetime, saved_token


@contextlib.contextmanager
def relative_dest(files):
    """`inst` 를 상대 경로 대상으로 둔다(argv·raw 표시에 절대 경로가 들지 않게)."""
    saved = os.getcwd()
    with tempfile.TemporaryDirectory() as tmp:
        os.chdir(tmp)
        try:
            dest = Path("inst")
            for rel, data in files:
                write_bytes(dest, rel, data)
            yield dest
        finally:
            os.chdir(saved)


FILL_DOC = [("doc.md", b"{{PROJECT_CONSTRAINTS}}\n{{USER_GATE_ITEMS}} x\n")]
for files in ([("doc.md", b"none\n")], FILL_DOC, [("doc.md", b"{{PROTECTED_PATHS}} <!-- TODO: x -->\n")]):
    with relative_dest(files) as dest:
        result = import_fill._run_manual_fill(dest, {Path("doc.md")})
    kind = ["nothing"] if not result.todos and "트리에 없음" in result.note else ["marked", result.todos]
    add("result", "fill_rules::fill_report_lines", kind, printed(result))
REPLIES = ["제안: 제약 A\n보호 경로 B\n", "\n\n  첫 줄은 비었다\n", "가" * 90 + "\n둘째", "x\u2028y", "codex said\r\nmore"]
for harness in ("claude", "codex", "opencode"):
    for reply in REPLIES:
        with relative_dest(FILL_DOC) as dest, fixed_names():
            result = import_fill.run_fill(dest, harness, live=True, runner=lambda _argv, _prompt, r=reply: (True, r),
                                          copied_relpaths={Path("doc.md")})
        if harness != "claude":
            note_python_only("result")  # Python 판독기 대신 R4-05 판독(D2·D3) — 회신 글 그대로 싣는 claude 만 맞댄다
            continue
        add("result", "fill_rules::fill_report_lines", ["suggested", harness, result.runner_calls[0], list(result.values), reply], printed(result))
    with relative_dest(FILL_DOC) as dest, fixed_names():
        result = import_fill.run_fill(dest, harness, live=True, runner=lambda _argv, _prompt: (False, "partial"), copied_relpaths={Path("doc.md")})
    raw_shown = result.note.rsplit("원문 보존: ", 1)[1].replace("\\", "/")  # OS 마다 같은 바이트
    shown = without_fail_soft(printed(result), "하니스 구동 실패(fail-soft) — ", "하니스 구동 실패 — ")
    add("result", "fill_rules::fill_report_lines", ["failed", harness, result.runner_calls[0], raw_shown], shown)
add("result", "fill_rules::fill_report_lines", ["marked", []],
    printed(import_fill.FillResult(mode="manual", note="자유서술 placeholder 를 TODO 로 표시 — 채택자가 손으로 채운다(하니스 미구동).")))

# ── notice: 안내 줄·템플릿 산출물·다시 그리기 문맥 ──
for name, func in (("fill_rules::codex_trust_lines", add_harness._print_codex_trust_guidance),
                   ("fill_rules::claude_trust_lines", add_harness._print_claude_trust_guidance)):
    with captured() as (out, _err):
        func()
    add("notice", name, [], out.getvalue())
KEPT_CASES = [[], [["CLAUDE.md", "claude_code"]], [[".codex/config.toml", "codex"], ["AGENTS.md", "codex"], ["CLAUDE.md", "claude_code"]],
              [[".claude/settings.json", "claude_code"]], [[".codex/hooks.json", "codex"]], [["AGENTS.md", "opencode"], ["x/y.md", "opencode"]]]
for lacking in KEPT_CASES:
    with captured() as (out, _err):
        add_harness._print_kept_notice({Path(rel): Path("templates") / tdir for rel, tdir in lacking})
    line = out.getvalue()
    # 출하본 위치 안내 칸은 PM 판단 2 로 글이 바뀌었다(빈 폴더 설치 명령) — 그 앞뒤만 맞댄다.
    if not line:
        result = None
    else:
        text = line.rstrip("\n")
        cut = text.index("출하본은 ", text.index("들어 있지 않다.")) + len("출하본은 ")
        tail = text[text.index("필요한 내용을 손으로 옮긴다"):]
        result = {"head": text[:cut], "tail": tail}
    add("notice", "install_render::kept_notice_line", [lacking], result)
for rel in (".project_manager/wiki/pm_state.template.md", ".project_manager/wiki/domain/_template.md", "a.template.md", "a.template.mdx",
            ".template.md", "x/y_template.md", "README.md", "a.TEMPLATE.md", "wiki/b.template.md", ""):
    add("notice", "fill_rules::generated_template_sibling", [rel], add_harness._generated_template_sibling(rel))
NOTATION_CASES = [
    ([[".project_manager/wiki/pm_role.md", ["claude_code", "codex"]], ["CLAUDE.md", ["claude_code"]],
      [".project_manager/wiki/pm_state.template.md", ["claude_code"]]], [".project_manager/wiki/raw/README.md"], ["claude_code", "codex"]),
    ([[".project_manager/wiki/pm_state.template.md", ["codex"]], [".project_manager/wiki/pm_state.md", ["codex", "opencode"]]], [], []),
    ([], [".project_manager/wiki/a.md", ".project_manager/wiki/b.md"], ["opencode"]),
    ([[".project_manager/wiki/", ["claude_code", "codex"]], ["AGENTS.md", ["codex", "opencode"]]], [".project_manager/wiki/x.md"], ["codex"]),
    ([[".project_manager/wiki/domain/_template.md", ["claude_code"]], [".project_manager/wiki/x.template.md", ["codex"]]], [], ["claude_code"]),
    ([[".project_manager/wiki/raw/README.md", ["codex"]]], [".project_manager/wiki/raw/README.md"], ["claude_code"]),
]
for notation, unowned, installed in NOTATION_CASES:
    contexts = add_harness._notation_rerender_contexts({rel: tuple(dirs) for rel, dirs in notation}, unowned, tuple(installed))
    add("notice", "install_render::notation_rerender_contexts", [notation, unowned, installed],
        sorted([rel, list(dirs)] for rel, dirs in contexts.items()))


def lines_matching(func, needles):
    """함수 원문에서 needle 이 든 줄 번호(옮기지 않는 갈래의 줄)."""
    import inspect
    source, first = inspect.getsourcelines(func)
    return {first + i for i, line in enumerate(source) if any(n in line for n in needles)}


def following(func, needles, count):
    """needle 이 든 줄과 그 뒤 `count` 줄(옮기지 않는 블록)."""
    return {line + offset for line in lines_matching(func, needles) for offset in range(count + 1)}


# 옮기지 않는 줄(설계 표 2-1·5-1): 복사분 사라짐·교체를 목록에 싣고 건너뛰던 처리부(엔진 오류로 바뀜, D7·D8), 엔진 소스 갈래(U1-A),
# 제외 폴더 갈래(C4), manifest 없음 갈래(C4), 다른 OS 오류를 삼키던 처리부(D8), 실행 끝의 엔진 쪽 실패(D12, 표 5-2), 스텁의 경고 뒤
# 생략(D9), dry-run 갈래(C4).
ANOMALY = ["vanished.append", "swapped.append", "anomaly ==", "except install_files.UnsafeDestPathError", "except FileNotFoundError",
           "except (UnicodeDecodeError, OSError)", "continue"]
NOT_PORTED = {
    "_derive_sed_exclude_relpaths": lines_matching(install_source._derive_sed_exclude_relpaths, ["return SED_EXCLUDE_FLOOR"]),
    "_should_substitute": lines_matching(install_source._should_substitute, ["_is_engine_source(rel)"]) | following(
        install_source._should_substitute, ["_is_engine_source(rel)"], 1),
    "substitute_placeholders": lines_matching(import_render.substitute_placeholders, ANOMALY + ["COPY_EXCLUDE_DIR_NAMES"]),
    "render_managed_files": lines_matching(import_render.render_managed_files, ANOMALY + ["if swapped:", "if vanished:", "print(", "f\"  ⚠️ 렌더",
                                                                                         "f\"교체·비-디렉토리", "f\"{', '.join(swapped)}",
                                                                                         "f\"건너뜁니다", "file=sys.stderr,\n", "        )\n",
                                                                                         "return 0"]),
    "_render_managed_relpaths": lines_matching(import_render._render_managed_relpaths, ["return set()"]),
    "_mark_todos": lines_matching(import_fill._mark_todos, ANOMALY + ["_is_engine_source"]),
    "_token_present": lines_matching(import_fill._token_present, ANOMALY + ["_is_engine_source", "if vanished is not None", "if swapped is not None"]),
    "_iter_copied_files": lines_matching(import_fill._iter_copied_files, ANOMALY + ["COPY_EXCLUDE_DIR_NAMES", "if vanished is not None",
                                                                                     "if swapped is not None"]),
    "_substitute_model_token": lines_matching(import_fill._substitute_model_token, ANOMALY + ["COPY_EXCLUDE_DIR_NAMES"]),
    "ensure_pm_playbook_local_stub": following(import_fill.ensure_pm_playbook_local_stub, ["if not install_files._is_safe_dest_path"], 5)
    | following(import_fill.ensure_pm_playbook_local_stub, ["except (OSError, install_files.UnsafeDestPathError)"], 3),
    "_real_harness_runner": following(import_fill._real_harness_runner, ["except (watchdog.StallWatchdogError"], 0)
    | lines_matching(import_fill._real_harness_runner, ["elif timeout_kind == idle_kind:", "kind = f\"무진행 임계{threshold_label}\"",
                                                        "else:\n", "kind = f\"벽시계 백스톱{threshold_label}\"",
                                                        "return False, watchdog.format_partial_output(f\"[하니스 실행 오류"]),
    # 빈 목록 갈래 — 부르는 쪽(모델 고르기)이 빈 목록이면 고르기 전에 TODO 로 가므로 닿지 않는다(Rust 는 부르는 쪽만 둔다).
    "_prompt_model_choice": following(import_fill._prompt_model_choice, ["if not models:"], 1),
    # 기본 조회 함수 고르기 — Rust 는 조회 함수를 인자로만 받는다(`list_install_models` 를 부르는 쪽이 넘긴다).
    "resolve_opencode_model": following(import_fill.resolve_opencode_model, ["runner = models_runner if models_runner is not None else ("], 1),
    "_print_fill_result": lines_matching(import_fill._print_fill_result, ["if dry_run:", "[dry-run]"]),
    "_resolve_fill_harness": lines_matching(import_fill._resolve_fill_harness, ["parse_harness_selection(harness)", "if isinstance(harness, str)"]),
}

sys.settrace(None)
missed = {}
import ast
for func in TARGETS:
    path = Path(func.__code__.co_filename).resolve()
    tree = ast.parse(path.read_text(encoding="utf-8"))
    doc = set()
    for node in ast.walk(tree):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.lineno == func.__code__.co_firstlineno:
            if node.body and isinstance(node.body[0], ast.Expr) and isinstance(node.body[0].value, ast.Constant) \
                    and isinstance(node.body[0].value.value, str):
                doc = set(range(node.body[0].lineno, node.body[0].end_lineno + 1))
            break
    lines = {l for l in code_lines(func.__code__) if (path, l) not in SEEN} - doc - NOT_PORTED.get(func.__name__, set())
    missed[f"{func.__module__.split('.')[-1]}.{func.__name__}"] = sorted(lines)

_unknown = sorted({b for b, *_ in rows if b not in BUNDLES})
if _unknown:
    raise SystemExit(f"없는 묶음: {_unknown}")
_unnamed = sorted({n for _, n, *_ in rows if "::" not in n})
if _unnamed:
    raise SystemExit(f"Rust 이름이 없는 줄: {_unnamed}")
dumps = lambda v: json.dumps(v, ensure_ascii=False, separators=(",", ":"))
content = "".join(f"{b}\t{n}\t{dumps(a).encode('utf-8').hex()}\t{dumps(r).encode('utf-8').hex()}\n" for b, n, a, r in rows).encode("utf-8")
import collections
cnt = collections.Counter(b for b, *_ in rows)
print("줄", len(rows), "바이트", len(content))
for _bundle in BUNDLES:
    print(f"  {_bundle}: 줄 {cnt.get(_bundle, 0)} · 다른 동작으로 뺀 입력 {python_only.get(_bundle, 0)}")
print("다른 동작으로 뺀 입력 합계", sum(python_only.values()))
for k, v in missed.items():
    if v:
        print("  지나지 않은 줄", k, v)
total_missed = sum(len(v) for v in missed.values())
print("지나지 않은 줄 합계", total_missed)
_empty = [b for b in BUNDLES if cnt.get(b, 0) == 0]
if _empty:
    raise SystemExit(f"0건 묶음: {_empty}")
if total_missed:
    raise SystemExit(f"지나지 않은 줄 {total_missed} — 입력을 더하거나 옮기지 않는 갈래면 NOT_PORTED 에 까닭과 함께 넣는다")
out_path = arguments.out
try:
    shown = out_path.resolve().relative_to(REPO_ROOT).as_posix()
except ValueError:
    shown = str(out_path)
if arguments.check:
    same = out_path.is_file() and out_path.read_bytes() == content
    print(f"자료 {'같음' if same else '다름'}: {shown}")
    sys.exit(0 if same else 1)
out_path.parent.mkdir(parents=True, exist_ok=True)
out_path.write_bytes(content)
print(f"자료 씀: {shown}")
