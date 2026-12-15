"""파이썬 ctx 순수 규칙(쓴 %·구간·안내 글·키·진행 중 작업 줄·snapshot 상한·원칙 레지스트리 해석과 판정)을 입력마다 돌린 결과를 hex 로
적는다 (Rust 대조 입력, T-1146 설계 12장).

사용: python3 -B tools/twoway/gen_ctxrules_cases.py [--engine <엔진 tools 폴더>] [--out <파일>] [--check]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/ctxrules_cases.hex` 다. `--check` 는 파일을
쓰지 않고 다시 만든 바이트가 저장소 자료와 같으면 `자료 같음` 을 찍고 0, 다르면 1 이다.

한 줄은 `묶음 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 인자 목록의 JSON, 결과는 반환값의 JSON 이다. Python 글의 옛 명령 표기
(`python3 .project_manager/tools/pm_log.py`·`pm_delegate.py` 와 `(Windows는 \\`py -3\\`)`)는 Rust 판 표기로 바꿔 적는다(설계 다른 동작 1).
Rust 판이 다르게 가는 입력(다른 동작 11 정규식 문법, 다른 동작 16 `isalnum` 과 `is_alphanumeric` 이 갈리는 글자, 다른 동작 17 줄 경계
글자)은 Python 으로만 돌려
묶음마다 "다른 동작으로 뺀 입력 N" 을 찍는다. 시계·파일·환경을 읽지 않아 어느 OS 에서 만들어도 같은 바이트다.
"""
import argparse
import collections
import json
import sys
import unittest.mock
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "ctxrules_cases.hex"
CANONICAL_REGISTRY = REPO_ROOT / ".project_manager" / "wiki" / "pm_principles.md"
GROUPS = ("used_pct", "classify", "guidance", "session_key", "marker_key", "safe_text", "fold_join", "capped", "uncollected",
          "unfinished", "claimed", "cap", "envelope", "constants", "parse", "judge")
# Python 글의 옛 명령 표기 → Rust 판 표기(설계 다른 동작 1, 0장 P4).
NOTATIONS = (
    ("(Windows는 `py -3`)", ""),
    ("python3 .project_manager/tools/pm_log.py", "pm log"),
    ("python3 .project_manager/tools/pm_delegate.py", "pm delegate"),
)

sys.dont_write_bytecode = True
sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
parser.add_argument("--check", action="store_true")
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine.resolve()))
from pm_engine.app import principle_recall  # noqa: E402
from pm_engine.domain import ctx_recovery, principle_rules  # noqa: E402
from pm_engine.infra import compaction_store, principle_store  # noqa: E402

rows = []
excluded = collections.Counter()


def notation(text: str) -> str:
    for old, new in NOTATIONS:
        text = text.replace(old, new)
    return text


def add(group: str, args: list, result) -> None:
    rows.append((group, args, result))


def exclude(group: str, reason: str, call) -> None:
    """Rust 판이 다르게 가는 입력 — Python 으로만 돌리고 수를 센다."""
    call()
    excluded[(group, reason)] += 1


# ── 쓴 %·구간·안내 ──────────────────────────────────────────────────────────

def run_levels() -> None:
    budgets = (200_000, 3, 200, 1000, 20_000, 1, 0, -5, 2 ** 63 - 1)
    tokens = (0, 1, 2, 3, 5, 21, 795, 999, 1_000, 1_001, 15_328, 138_999, 139_000, 141_000, 143_000, 153_999, 159_999,
              199_999, 200_000, 200_001, 400_000, 2 ** 64 - 1)
    for budget in budgets:
        for token in tokens:
            add("used_pct", [token, budget], ctx_recovery.context_used_pct(token, budget))
    for checkpoint, precompact in ((70, 80), (80, 90), (79, 80), (78, 80), (0, 0), (90, 80), (1, 2)):
        thresholds = {"checkpoint_at_pct": checkpoint, "precompact_at_pct": precompact}
        for used in (-5, 0, 50, 69, 70, 76, 77, 78, 79, 80, 86, 87, 89, 90, 91, 100):
            add("classify", [used, checkpoint, precompact],
                [ctx_recovery.classify(used, thresholds), ctx_recovery.warn2_threshold(thresholds)])
    for level in ("warn", "warn2", "final", "precompact"):
        for used in (None, -5, 0, 75, 78, 82, 92, 100):
            for precompact in (None, 80, 95):
                text = ctx_recovery.build_ctx_guard_guidance(level, used_pct=used, precompact_at_pct=precompact)
                add("guidance", [level, used, precompact], notation(text))


# ── 키·진행 중 작업 줄 ──────────────────────────────────────────────────────

KEY_INPUTS = ("", "  ", "s-1", " sess-c \n", "../../etc/passwd", "a/b", "11111111-2222-3333-4444-555555555555",
              "세션_1", "　x　", "a\x00b.c", "z" * 80, "b" * 120, "../x y", "20261027T000000Z-uuid/ses_1",
              "٠²Ⅷ", "ses‍x", "Ab_9-", "\U0001f9ed", "x́")
# `isalnum` 과 Rust `char::is_alphanumeric` 이 갈리는 글자(Other_Alphabetic, 다른 동작 16).
KEY_DIFFERS = ("aा", "ःx")


def run_keys() -> None:
    for value in KEY_INPUTS:
        add("session_key", [value], ctx_recovery.safe_session_id(value))
        add("marker_key", [value], compaction_store._safe_marker_key(value))
    for value in KEY_DIFFERS:
        exclude("session_key", "다른 동작 16", lambda value=value: ctx_recovery.safe_session_id(value))
        exclude("marker_key", "다른 동작 16", lambda value=value: compaction_store._safe_marker_key(value))


def capped_line(group: str, args: list, line: str) -> None:
    """명령 꼬리가 든 줄 — Python 줄이 200자 상한에 닿았으면 꼬리 표기 길이가 달라 자르는 자리가 갈리므로 뺀다(다른 동작 1)."""
    if len(line) >= ctx_recovery._INFLIGHT_MAX_LINE_CHARS:
        excluded[(group, "다른 동작 1 줄 상한")] += 1
        return
    add(group, args, notation(line))


def run_inflight() -> None:
    for value in ("", "None", " a\r\n\tb\x00\x7fc\n", "\n## forged\n", "x\x1fy", "\u0085z ", "  한 글  "):
        add("safe_text", [value], ctx_recovery._inflight_safe_text(value))
    # 글 안쪽의 U+0085·U+2028·U+2029·C1 제어 글자는 Rust 판만 공백으로 접는다(다른 동작 17, cargo 시험
    # `ctx_recovery::tests::inflight_safe_text_folds_every_line_boundary`). 앞뒤 자리는 Python `strip` 이 떼어 두 판이 같아 위 입력에 남긴다.
    for value in ("a\u2028## x", "a\u2029## x", "a\u0085## x", "a\u009b## x"):
        exclude("safe_text", "다른 동작 17", lambda value=value: ctx_recovery._inflight_safe_text(value))
    items = [f"x{index}" for index in range(15)]
    for count in (0, 1, 3, 4, 13):
        for shown in (0, 3, 12):
            for unit in ("건", "개"):
                add("fold_join", [items[:count], shown, unit], ctx_recovery._fold_join(items[:count], shown, unit))
    for prefix, content, suffix in (("- p ", "c", " → `x`"), ("- p ", "한" * 300, " → `x`"), ("p" * 250, "c", ""),
                                    ("p" * 198, "cc", ""), ("p" * 197, "cccc", ""), ("", "", ""), ("a", "\U0001f9ed" * 199, "b")):
        add("capped", [prefix, content, suffix], ctx_recovery._inflight_capped_line(prefix=prefix, content=content, suffix=suffix))
    copy_rows = [{"ticket": f"T-{index:04d}", "role": "architect", "ordinal": index % 3 + 1} for index in range(500)]
    for count in (0, 1, 3, 4, 500):
        capped_line("uncollected", [copy_rows[:count]], ctx_recovery._uncollected_copies_line(copy_rows[:count]))
    raw_rows = [
        {"started_at": "2026-08-21T00:00:00.000000+00:00", "surface": "delegate", "harness": "codex"},
        {"started_at": "2026\n## forged", "surface": "delegate\n## x", "harness": None},
        {"surface": "s", "pid": 1, "started_at": 7, "harness": True},
        {"started_at": "x" * 300, "surface": "delegate", "harness": "claude"},
    ]
    for count in (0, 1, 2, 3, 4):
        for record_path in ("/h/.project_manager/.local/raw_outputs.json", "r"):
            capped_line("unfinished", [raw_rows[:count], record_path], ctx_recovery._unfinished_raw_line(raw_rows[:count], record_path))
    ids = [f"T-{index:04d}-x" for index in range(301, 0, -1)]
    for count in (0, 1, 2, 12, 13, 301):
        add("claimed", [ids[:count]], ctx_recovery._claimed_tickets_line(ids[:count]))
    add("claimed", [["T-2\n", "\tT-1"]], ctx_recovery._claimed_tickets_line(["T-2\n", "\tT-1"]))


def run_cap() -> None:
    heading = ctx_recovery._SNAPSHOT_IDENTITY_HEADING
    hearsay = ctx_recovery.SNAPSHOT_HEARSAY_WARNING
    small = (f"{heading}\n- task: main\n", "id  \n\n", "", "\n\n")
    big = (f"{heading}\n" + "x" * 7_900, f"{heading}\n" + "\U0001f9ed" * 9_000, "\U0001f9ed" * 7_990 + "  \n")
    small_sets = ([], [hearsay], [hearsay, "## 기록 위치\n- a\n"], ["## a\n- 1\n", "## b\n- 2\n\n\n"], ["", ""])
    cases = [(identity, sections) for identity in small for sections in small_sets]
    cases += [(identity, sections) for identity in big for sections in ([], [hearsay], [hearsay, "## 기록 위치\n- a\n"])]
    cases.append((small[0], ["## keep\nsmall\n", "## drop\n" + "한" * 9_000 + "\n"]))
    for identity, sections in cases:
        for required in sorted({0, min(1, len(sections))}):
            add("cap", [identity, sections, required], ctx_recovery.cap_snapshot_sections(identity, sections, required=required))


def run_envelope_constants() -> None:
    for text in ("", "한\n\"x\"\\", "— \x7f\x01", "\U0001f9ed"):
        for ascii_only in (False, True):
            payload = {"systemMessage": text, "suppressOutput": False}
            add("envelope", [text, ascii_only], json.dumps(payload, ensure_ascii=ascii_only, separators=(",", ":")))
    for name in ("CTX_GUARD_CONTINUITY_GUIDANCE", "_PRECOMPACT_BREADCRUMB", "SNAPSHOT_HEARSAY_WARNING"):
        add("constants", [name], notation(getattr(ctx_recovery, name)))
    add("constants", ["CTX_GUARD_REQUIRED_EXPRESSIONS"], list(ctx_recovery.CTX_GUARD_REQUIRED_EXPRESSIONS))


# ── 원칙 레지스트리 ─────────────────────────────────────────────────────────

REGISTRIES = (
    "",
    "#### 번들\n- `[shell: git\\s+push]` 규칙 본문. 어기면 깨진다.\n- 태그 없는 판단 원칙.\n",
    "# 표제\n\n산문.\n\n#### 번들\n- 유효.\n-   \n-\n##### 다섯\n- b.\n#셋\n- c.\n## 둘  \n- d.\n",
    "#### 번들\r\n- `[shell: git\\s+push]` CRLF.\r\n",
    "#### b\n- `[unknown-on: x]` a.\n- `[shell x]` b.\n- `[shell: (unclosed]` c.\n- `[shell:x]` d.\n- `[edit: tests/]` e.\n",
    "#### b\n- `[shell: git\\s+push]` 첫.\n- `[shell: git\\s+push]` 둘.\n- 같은 판단.\n- 같은 판단.\n",
    "#### x\n- `[shell:\x1fgit]`\x1f본문\n-\x1f판단.\n- `[prompt: 한글|위임]` 프롬프트.\n- `[delegate: .+]` 위임.\n",
    "#### b\n- `[shell: git]` " + "x" * (10_000 - len("[principle-recall]") - 3) + "\n- `[shell: push]` " + "y" * 20 + "\n",
)
# Python `re` 만 받는 꼴(Rust 에서 파손, 다른 동작 11).
REGISTRY_DIFFERS = ("#### b\n- `[shell: (?<=git )push]` 뒤돌아보기.\n", "#### b\n- `[shell: (a)\\1]` 역참조.\n",
                    "#### b\n- `[shell: push\\Z]` 끝.\n")


def parsed(text: str):
    rules, broken = principle_rules._parse_text(text, layer="shipped")
    return [[[rule.bundle, rule.on, rule.match, rule.text] for rule in rules], broken]


def judged(registry: str, on: str, text: str, seen: list):
    """`judge_recall` 을 이 레지스트리(출하층, 로컬층 없음)로 돌린다 — 홈 경로와 파일 읽기만 바꿔 끼운다."""
    with unittest.mock.patch.object(principle_store.pm_paths, "wiki_dir", lambda _home: Path("wiki")), \
            unittest.mock.patch.object(principle_store, "_read_text",
                                       lambda path: registry if Path(path).name == "pm_principles.md" else ""):
        return principle_recall.judge_recall(None, on=on, text=text, seen=set(seen))


def run_registry() -> None:
    # 출하 레지스트리는 자료에 글을 싣지 않고 이름 `canonical` 로 적는다(Rust 시험이 같은 파일을 읽는다).
    canonical = CANONICAL_REGISTRY.read_text(encoding="utf-8")
    for text in REGISTRIES:
        add("parse", [text], parsed(text))
    add("parse", ["canonical"], parsed(canonical))
    for text in REGISTRY_DIFFERS:
        exclude("parse", "다른 동작 11", lambda text=text: parsed(text))
    probes = (("shell", "git status"), ("shell", "git commit -m x"), ("shell", "git push --force-with-lease"),
              ("shell", "python3 .project_manager/tools/board.py new X"), ("shell", "git reset --hard HEAD"),
              ("edit", "tests/test_x.py"), ("edit", "src/a.py"), ("edit", "README.md"), ("edit", ".claude/settings.json"),
              ("delegate", "architect"), ("delegate", "general-purpose"), ("prompt", "안녕"), ("prompt", "codex 하네스로 위임해"),
              ("edit", "delegate 경로를 고친다"), ("shell", ""), ("shell", "\x00\x01binary"))
    for on, text in probes:
        first = judged(canonical, on, text, [])
        keys = (first or {}).get("keys", [])
        add("judge", ["canonical", on, text, []], first)
        add("judge", ["canonical", on, text, keys], judged(canonical, on, text, keys))
    for registry in REGISTRIES[1:]:
        for on, text in (("shell", "git push"), ("edit", "tests/x"), ("prompt", "위임"), ("delegate", "a"), ("shell", "git")):
            add("judge", [registry, on, text, []], judged(registry, on, text, []))
    exclude("judge", "다른 동작 11", lambda: judged("#### b\n- `[edit: \\.py$]` x.\n", "edit", "a.py\n", []))


def dumps(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def main() -> None:
    run_levels()
    run_keys()
    run_inflight()
    run_cap()
    run_envelope_constants()
    run_registry()
    unknown = sorted({row[0] for row in rows} - set(GROUPS))
    if unknown:
        sys.exit(f"모르는 묶음: {', '.join(unknown)}")
    lines = [f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}" for group, args, result in rows]
    data = ("\n".join(lines) + "\n").encode("utf-8")
    print("cases", len(rows))
    for group in GROUPS:
        dropped = ", ".join(f"{reason} {count}" for (g, reason), count in sorted(excluded.items()) if g == group)
        suffix = f" (다른 동작으로 뺀 입력 {dropped})" if dropped else ""
        print(f"  {group} {sum(1 for row in rows if row[0] == group)}{suffix}")
    empty = [group for group in GROUPS if not any(row[0] == group for row in rows)]
    if empty:
        sys.exit(f"자료에 0건인 묶음: {', '.join(empty)}")
    if arguments.check:
        if not arguments.out.exists() or arguments.out.read_bytes() != data:
            sys.exit("저장소 자료와 바이트 다름")
        print("자료 같음")
        return
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_bytes(data)
    print("썼다", arguments.out.relative_to(REPO_ROOT).as_posix() if arguments.out.is_relative_to(REPO_ROOT) else arguments.out, len(data))


main()
