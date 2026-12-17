"""파이썬 판 훅 세트 검사가 내는 줄을 바이트 그대로 적는다 (Rust `pm-infra` 출력 틀 대조 입력, R7-09).

사용: python3 -B tools/twoway/gen_hook_set_py_lines.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-infra/tests/data/hook_set_py_lines.txt` 다.

판정 규칙은 두 판의 대상이 달라(R7-09 다른 동작 D1) 대조하지 않는다. 여기서는 출력 틀만 맞댄다. 소견은 Python 의 소견 만들기
(`_hook_set_finding`·`hook_set_fix_lines`·`hook_entrypoint_advisory_lines`)로 만들고, 줄은 Python 출력 함수가 표준 오류에 쓴 그대로다.
- `check`: `cli/config_adapter._report_hook_set_findings`(판정 자리를 고정 소견으로 바꿔 끼움)
- `update`·`update-dry-run`: `app/update_adapters._print_adapter_hook_set_finding`
- `block-no-change`·`block-after-apply`: `cli/update_cmd.py` 의 `print(...)` 글(엔진 파일 3건) — 함수가 아니라 원문 글이라 `ast` 로 읽는다

파일 꼴: 묶음마다 `## <이름>` 줄 뒤에 그 묶음이 낸 줄. 같은 엔진이면 다시 만들어도 바이트가 같다.
"""
import argparse
import ast
import contextlib
import io
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "data" / "hook_set_py_lines.txt"
CHANGE_FILES = 3
BLOCK_PREFIX = "[중단] "
BLOCK_SUBJECT = "설치된 훅 세트가 채택자 config"
BLOCK_MARKERS = {"block-no-change": "[중단] 설치된 훅 세트가", "block-after-apply": "[중단] 엔진 파일 "}


def _stderr_of(call) -> str:
    buffer = io.StringIO()
    with contextlib.redirect_stderr(buffer):
        call()
    return buffer.getvalue()


def _findings(hook_sets, adapter_specs):
    spec = adapter_specs.ADAPTER_HOOK_SET["claude"]
    missing = hook_sets._hook_set_finding("claude", spec, hook_sets.HOOK_SET_MISSING_SCRIPT, ".claude/ctx_stop_hook.sh",
                                          (".claude/ctx_stop_hook.sh",), hook_sets.HOOK_SET_FIX_ENGINE_STALE)
    flag = hook_sets._hook_set_finding("claude", spec, hook_sets.HOOK_SET_UNSUPPORTED_FLAG, "--git-anchor-hook",
                                       (".claude/pm_orch_claude.py",), hook_sets.HOOK_SET_FIX_CONFIG_AHEAD)
    entry = spec.entrypoints[0]
    advisory = hook_sets.AdapterHookEntrypointFinding(
        "claude", spec.config_relpath, hook_sets.HOOK_ENTRYPOINT_MISSING, entry.event, entry.matcher, entry.dispatcher,
        f"{spec.config_relpath} 에 {entry.event} 진입점이 없다")
    return [missing, flag], [advisory]


def _update_result(hook_sets, findings, entrypoints) -> dict:
    return {
        "findings": [{"harness": f.harness, "detail": f.detail, "fix_lines": hook_sets.hook_set_fix_lines(f)} for f in findings],
        "entrypoints": [{"harness": f.harness, "detail": f.detail, "fix_lines": hook_sets.hook_entrypoint_advisory_lines(f)}
                        for f in entrypoints],
    }


def _block_texts(update_cmd: Path) -> dict:
    """`update_cmd.py` 의 막는 문 원문 — `print(<글>, file=sys.stderr)` 의 첫 인자를 그 자리 이름 공간 없이 그린다."""
    found: dict[str, str] = {}
    for node in ast.walk(ast.parse(update_cmd.read_text(encoding="utf-8"))):
        if not (isinstance(node, ast.Call) and getattr(node.func, "id", None) == "print" and node.args):
            continue
        head = node.args[0]
        if isinstance(head, ast.JoinedStr):
            head = head.values[0] if head.values else head
        if not (isinstance(head, ast.Constant) and isinstance(head.value, str) and head.value.startswith(BLOCK_PREFIX)):
            continue
        if BLOCK_SUBJECT not in ast.unparse(node.args[0]):
            continue
        text = eval(compile(ast.Expression(node.args[0]), str(update_cmd), "eval"), {}, {"change_files": CHANGE_FILES})
        for name, marker in BLOCK_MARKERS.items():
            if isinstance(text, str) and text.startswith(marker):
                found.setdefault(name, text)
    missing = sorted(set(BLOCK_MARKERS) - set(found))
    if missing:
        raise SystemExit(f"update_cmd.py 에서 막는 문을 찾지 못했다: {missing}")
    return found


def generate(engine: Path) -> str:
    sys.path.insert(0, str(engine))
    from pm_engine.app import hook_sets, update_adapters  # noqa: E402
    from pm_engine.cli import config_adapter  # noqa: E402
    from pm_engine.domain import adapter_specs  # noqa: E402

    findings, entrypoints = _findings(hook_sets, adapter_specs)
    sections: list[tuple[str, str]] = []

    class _Generation:
        declarations = None

    hook_sets.hook_set_declarations = lambda *args, **kwargs: _Generation()
    hook_sets.hook_set_query_fallback_lines = lambda generation: []
    hook_sets.judge_adapter_hook_sets = lambda *args, **kwargs: findings
    sections.append(("check", _stderr_of(lambda: config_adapter._report_hook_set_findings(None, Path("."), Path(".")))))
    result = _update_result(hook_sets, findings, entrypoints)
    sections.append(("update", _stderr_of(lambda: update_adapters._print_adapter_hook_set_finding(result, dry_run=False))))
    sections.append(("update-dry-run", _stderr_of(lambda: update_adapters._print_adapter_hook_set_finding(result, dry_run=True))))
    for name, text in _block_texts(engine / "pm_engine" / "cli" / "update_cmd.py").items():
        sections.append((name, text + "\n"))
    return "".join(f"## {name}\n{body}" for name, body in sections)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    args = parser.parse_args()
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_bytes(generate(args.engine.resolve()).encode("utf-8"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
