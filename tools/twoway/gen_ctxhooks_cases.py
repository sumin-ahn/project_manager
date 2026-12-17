"""파이썬 ctx 판정·원칙 recall·1회 안내·압축 경계 기록을 시나리오로 돌린 결과와 기록 파일 바이트를 hex 로 적는다 (Rust 대조 입력,
T-1146 설계 12장).

사용: python3 -B tools/twoway/gen_ctxhooks_cases.py [--engine <엔진 tools 폴더>] [--out <파일>] [--check]
기본 출력은 `crates/pm-infra/tests/fixtures/ctxhooks_cases.hex` 다. `--check` 는 파일을 쓰지 않고 다시 만든 바이트가 저장소 자료와 같으면
`자료 같음` 을 찍고 0, 다르면 1 이다.

한 줄은 `시나리오 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 `{"record": 압축 한도 기록 글 또는 null, "registry": 레지스트리 글 또는 null,
"steps": [호출, …]}`, 결과는 호출마다 `{"result": 반환값, "tree": {"<폴더>/<이름>": 바이트 hex}}` 목록이다. 트리는 `.local` 아래
구간·경계 기록 폴더(엔진 `relay.MARKER_DIR` 의 이름)와 `principle-recall` 의 파일이다. 시나리오마다 새 임시 홈(`local.conf` 없음)에서 돈다. 경계 ID 없는 pre 의 새 경계 ID 는
`implicit-20261210T200000.<n 여섯 자리>Z-<n 32 hex>` 로 고정한다(n 은 시나리오 안 차례). Python 글의 옛 명령 표기(`pm_log.py`·
`pm_config.py apply`, `py -3` 안내)는 Rust 판 표기로 바꿔 적는다(다른 동작 1). 다른 동작(9장) 입력은 넣지 않는다 — 시나리오의 갈래는
모두 두 판이 같게 가는 자리다. 기록 자리가 든 값(기록 없음 notice)은 그 경로를 `{record}` 로 적는다(OS 구분자와 무관).
"""
import argparse
import json
import sys
import tempfile
import types
import unittest.mock
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "ctxhooks_cases.hex"
CANONICAL_REGISTRY = REPO_ROOT / ".project_manager" / "wiki" / "pm_principles.md"
RECORD_MARK = "{record}"
NOTATIONS = (
    ("(Windows는 `py -3`)", ""),
    ("python3 .project_manager/tools/pm_log.py", "pm log"),
    ("`pm_config.py apply`", "`pm config apply`"),
)
# 측정 홈(`pm_import` 새 홈, 고정 모델 한도)의 압축 한도 기록 — 세 하네스 E 200,000·비율 70/80/90.
RECORD = json.dumps({
    "applied_at": "2026-12-10T20:00:00+00:00",
    "harnesses": {
        name: {"C": 200000, "E": 200000, "P": 180000, "W": 200000, "checkpoint": 140000, "precompact": 160000,
               "models": [{"C": 200000, "basis": basis, "id": model, "provider": provider}], "settings": {}}
        for name, model, provider, basis in (
            ("claude", "fixture-model", "firstParty", {"auto_compact_threshold": 200000, "model_window": 200000}),
            ("codex", "fixture-model", "openai", {"context_window": 1000000, "max_context_window": None,
                                                   "model_context_window": None, "percent": 100}),
            ("opencode", "glm-5.3:cloud", "ollama", {"context": 1000000, "output": 32000, "source": "fixture"}),
        )
    },
    "inputs": {"ctx.checkpoint_at_pct": "70", "ctx.compact_at_pct": "90", "ctx.precompact_at_pct": "80",
               "harness.claude.ctx_window_tokens": "200000", "harness.codex.ctx_window_tokens": "200000",
               "harness.opencode.ctx_window_tokens": "200000"},
    "schema": 5,
}, indent=2, sort_keys=True)
RULES = ("#### 번들\n- `[shell: git\\s+push\\s+--force]` 강제 push 는 경고 신호다. 어기면 원격 히스토리가 덮인다.\n"
         "- `[edit: (^|/)tests?/]` 테스트 파일 편집이다. 어기면 회귀가 비활성화될 수 있다.\n- `[shell: (unclosed]` 파손 항목.\n")

sys.dont_write_bytecode = True
sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
parser.add_argument("--check", action="store_true")
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine.resolve()))
from pm_engine.cli import hooks  # noqa: E402
from pm_engine.app.session import relay  # noqa: E402
from pm_engine.infra import compaction_store, pm_paths  # noqa: E402

TREE_DIRS = (relay.MARKER_DIR.name, "principle-recall")

LEVEL_TOKENS = (0, 138_999, 139_000, 140_000, 153_999, 159_999, 140_000, 120_000, 140_000, 200_000, 0)
RECALL_PROBES = (("shell", "git status"), ("shell", "git commit -m x"), ("shell", "git push --force-with-lease"),
                 ("shell", "python3 .project_manager/tools/board.py new X"), ("shell", "git reset --hard HEAD"),
                 ("edit", "tests/test_x.py"), ("edit", "src/a.py"), ("edit", "README.md"), ("edit", ".claude/settings.json"),
                 ("delegate", "architect"), ("delegate", "general-purpose"), ("prompt", "안녕"), ("prompt", "codex 하네스로 위임해"))


def judge(harness, session, tokens, boundary=None, main_thread=True, model=None):
    return ["judge", harness, session, tokens, model, main_thread, boundary]


SCENARIOS = {
    **{f"levels-{harness}": (RECORD, None, [judge(harness, "s", tokens) for tokens in LEVEL_TOKENS])
       for harness in ("claude", "codex", "opencode")},
    "status": (RECORD, None, [["status", "claude", tokens, None] for tokens in (0, 100_000, 150_000, 190_000)]
               + [["status", "claude", 150_000, model] for model in ("fixture-model", "firstParty/fixture-model", "other-model")]
               + [["status", "opencode", 150_000, "ollama/glm-5.3:cloud"], ["judge", "claude", "m", 150_000, "other-model", True, None]]),
    "no-record": (None, None, [["status", "codex", 150_000, None], judge("codex", "n", 190_000), judge("codex", "n", 0, "b-1"),
                               judge("codex", "n", 0, "b-1")]),
    "boundary": (RECORD, None, [judge("claude", "sess-4", 150_000), ["recall", "sess-4", "shell", "git push --force", True],
                                judge("claude", "sess-4", 0, "b-1"), judge("claude", "sess-4", 0, "b-1"),
                                judge("claude", "sess-4", 150_000, "b-1"), judge("claude", "sess-4", 150_000, "b-2"),
                                judge("claude", "sess-4", 0, "../x y"), judge("opencode", "ses_1", 0, "20261027T000000Z-uuid/ses_1"),
                                judge("claude", "", 0, "7")]),
    "subagent": (RECORD, RULES, [judge("claude", "s-1", 190_000, "b-9", main_thread=False),
                                 ["recall", "s-1", "shell", "git push --force", False]]),
    "recall": ("canonical", "canonical",
               [["recall", "r", on, text, True] for on, text in RECALL_PROBES]
               + [["recall", "r", on, text, True] for on, text in RECALL_PROBES]
               + [["reset", "r"], ["recall", "r", "shell", "git commit -m x", True], ["recall", "r", "shell", "git commit -m x", False]]),
    "recall-broken": (None, RULES, [["recall", "ses-1", "shell", "git push --force origin main", True],
                                    ["recall", "ses-1", "shell", "git push --force origin main", True], ["reset", "ses-1"],
                                    ["recall", "ses-1", "shell", "git push --force origin main", True],
                                    ["recall", "ses-2", "edit", "tests/a.py", True], ["recall", "ses-2", "shell", "ls", True]]),
    "notice": (None, None, [["notice", session, text] for session, text in (("sess-n", "안내 A"), ("sess-n", "안내 A"), ("sess-n", "안내 B"),
                                                                           ("", "안내 A"), ("sess-n/../x", "안내 A"), ("  ", "안내 A"))]),
    "implicit": (None, None, [["boundary", "main", None, None, phase] for phase in ("pre", "pre", "post", "post", "post")]
                 + [["boundary", "main", "sess-c", None, "pre"], ["boundary", "main", " sess-c ", None, "post"],
                    ["boundary", "main", "sess-c", "4b1c0a2e-uuid", None], ["boundary", "main", "sess-c", "4b1c0a2e-uuid", None],
                    ["boundary", "main", "sess-c", " opencode-x-sess-c ", "post"], ["boundary", "main", "   ", "b10", None],
                    ["boundary", "main", "sess-c", "  ", None], ["boundary", "main", None, None, "pre"],
                    ["boundary", "main", None, None, "post"]]),
}


def notation(value):
    if isinstance(value, str):
        for old, new in NOTATIONS:
            value = value.replace(old, new)
        return value
    if isinstance(value, dict):
        return {key: notation(item) for key, item in value.items()}
    if isinstance(value, list):
        return [notation(item) for item in value]
    return value


def tree(home) -> dict:
    found = {}
    for name in TREE_DIRS:
        folder = home.local_dir / name
        if folder.is_dir():
            for path in sorted(folder.iterdir()):
                if path.is_file():
                    found[f"{name}/{path.name}"] = path.read_bytes().hex()
    return found


def boundary_step(home, task, session, boundary, phase):
    """`cmd_checkpoint` 압축 갈래의 경계 정하기·경계 기록 차지·대기 기록 지우기(log 덧붙이기 자리는 건너뛴다)."""
    args = types.SimpleNamespace(boundary_id=boundary, phase=phase, session_id=session)
    boundary_id, resolved, pending = compaction_store._resolve_compaction_boundary(home, args, task=task, current_text="")
    if boundary_id is None or resolved is None:
        return None
    marker = compaction_store._compaction_marker_path(home, task, session, boundary_id)
    claimed = compaction_store.claim_compaction_checkpoint(marker, phase=resolved)
    if resolved == "post":
        compaction_store._clear_implicit_boundary_state(pending, boundary_id)
    claim = {True: "claimed", False: "duplicate", None: "failed"}[claimed]
    return {"boundary": boundary_id, "phase": resolved, "claim": claim}


def call(home, step):
    kind, *args = step
    if kind == "status":
        return hooks.context_status(home, harness=args[0], tokens=args[1], model=args[2])
    if kind == "judge":
        return hooks.judge_context(home, harness=args[0], session=args[1], tokens=args[2], model=args[3], main_thread=args[4],
                                   boundary=args[5])
    if kind == "recall":
        return hooks.recall_principles(home, session=args[0], on=args[1], text=args[2], main_thread=args[3])
    if kind == "reset":
        return hooks.reset_principles(home, session=args[0])
    if kind == "notice":
        return hooks.claim_notice(home, session=args[0], text=args[1])
    if kind == "boundary":
        return boundary_step(home, *args)
    raise ValueError(f"모르는 호출: {kind}")


def run_scenario(name, record, registry, steps):
    canonical = CANONICAL_REGISTRY.read_text(encoding="utf-8")
    counter = iter(range(1, 1000))
    with tempfile.TemporaryDirectory(prefix="ctxhooks-") as scratch:
        root = Path(scratch) / "home"
        home = pm_paths.home_at(root)
        home.local_dir.mkdir(parents=True)
        if record is not None:
            (root / ".project_manager" / ".local" / "ctx-budget.json").write_text(record, encoding="utf-8", newline="\n")
        if registry is not None:
            wiki = pm_paths.wiki_dir(home)
            wiki.mkdir(parents=True)
            (wiki / "pm_principles.md").write_text(canonical if registry == "canonical" else registry, encoding="utf-8", newline="\n")
        results = []
        fixed_id = lambda: (lambda n: f"implicit-20261210T200000.{n:06d}Z-{n:032x}")(next(counter))  # noqa: E731
        with unittest.mock.patch.object(compaction_store, "_new_implicit_boundary_id", fixed_id):
            for step in steps:
                result = notation(call(home, step))
                record_path = str(root / ".project_manager" / ".local" / "ctx-budget.json")
                text = json.dumps(result, ensure_ascii=False)
                if record_path in text:
                    result = json.loads(text.replace(json.dumps(record_path)[1:-1], RECORD_MARK))
                results.append({"result": result, "tree": tree(home)})
        return results


def dumps(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def main() -> None:
    lines = []
    for name, (record, registry, steps) in SCENARIOS.items():
        record_text = RECORD if record == "canonical" else record
        results = run_scenario(name, record_text, registry, steps)
        scenario = {"record": record_text, "registry": registry, "steps": steps}
        lines.append(f"{name}\t{dumps(scenario).encode('utf-8').hex()}\t{dumps(results).encode('utf-8').hex()}")
        print(f"  {name} 단계 {len(steps)}")
    data = ("\n".join(lines) + "\n").encode("utf-8")
    print("시나리오", len(lines), "다른 동작으로 뺀 입력 0")
    if arguments.check:
        if not arguments.out.exists() or arguments.out.read_bytes() != data:
            sys.exit("저장소 자료와 바이트 다름")
        print("자료 같음")
        return
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_bytes(data)
    print("썼다", arguments.out.relative_to(REPO_ROOT).as_posix() if arguments.out.is_relative_to(REPO_ROOT) else arguments.out, len(data))


main()
