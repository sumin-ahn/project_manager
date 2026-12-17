"""파이썬 하네스 설정 반영의 순수 규칙(JSONC·TOML 편집, 경로 표기, 같음 규칙, 값 검사, 기록 항목 계산, 목표값·지울 키, 문서 합치기,
opencode 대상 모델·객체 자리, 출처 한 줄, 기록 문서, 설정 풀기, 편집과 다시 읽기 확인)을 입력마다 돌린 결과를 hex 로 적는다 (Rust 대조
입력, T-1151 설계 9.6절).

사용: python3 -B tools/twoway/gen_harness_ctx_cases.py [--engine <엔진 tools 폴더>] [--out <파일>] [--check]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/harness_ctx_cases.hex` 다. `--check` 는 파일을
쓰지 않고 다시 만든 바이트가 저장소 자료와 같으면 `자료 같음` 을 찍고 0, 다르면 1 이다.

한 줄은 `묶음 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 인자 목록의 JSON, 결과는 반환값의 JSON(거부는 `{"error": 글}`)이다. TOML 의 날짜·
시각 값은 Python `str()` 꼴 글로 적는다(Rust 읽기와 같은 꼴). Rust 판이 다르게 가는 입력(설계 D7 작은따옴표 관리 키, D10 i128 을 넘는 정수)은
넣지 않는다. 기록 항목의 Claude 확인 조회는 그 창의 압축 기준을 P 로 돌려주는 가짜로 바꾼다(조회 없이 계산만 본다). 시계·파일·환경을 읽지
않아 어느 OS 에서 만들어도 같은 바이트다.
"""
import argparse
import json
import sys
import unittest.mock
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "harness_ctx_cases.hex"
GROUPS = ("jsonc_set_value", "jsonc_remove_member", "toml_first_table_header", "toml_set_top_level_integer", "dotted", "same",
          "validate", "entry", "targets", "merged", "without_managed_input", "opencode_targets", "check_objects", "basis_text",
          "record_document", "parse", "edit")
CODEX_KEY = "model_auto_compact_token_limit"

sys.dont_write_bytecode = True
sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
parser.add_argument("--check", action="store_true")
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine.resolve()))
from pm_engine.app import harness_ctx  # noqa: E402
from pm_engine.domain import conf_schema, jsonc  # noqa: E402

rows = []


def add(group: str, args: list, result) -> None:
    rows.append((group, args, result))


def attempt(call):
    """반환값, 또는 거부(`ValueError` 갈래)의 글."""
    try:
        return call()
    except harness_ctx.HarnessCtxError as exc:
        return {"error": list(exc.violations)}
    except ValueError as exc:
        return {"error": str(exc)}


# ── JSONC·TOML 편집 ─────────────────────────────────────────────────────────

JSONC_SET = (
    ("{\n  \"a\": 1, // c\n  \"b\": 2\n}\n", ["a"], 5), ("{\n  \"a\": 1\n}\n", ["b", "c"], 5), ("{}\n", ["p", "q"], 5),
    ("{ // c\n}\n", ["p"], 5), ("{\"a\": {\"b\": 1}}", ["a", "c"], 5), ("{\r\n  \"a\": 1\r\n}\r\n", ["b"], 5),
    ("{\"a\": 1}", ["a", "b"], 5), ("{\"a\": 1, \"a\": 2}", ["a"], 5), ("{\n  \"a\": 1,\n}\n", ["b"], 5), ("{\"a\": true}", ["a"], False),
    ("[1]", ["a"], 5), ("{\n\t\"a\": {\n\t\t\"b\": 1\n\t}\n}\n", ["a", "c"], 2), ("{\"\\u0061\": 1}", ["a"], 2), ("{\"a\": 1", ["b"], 5),
    ("{ /* \"a\": 1 */ \"b\": 2 }", ["a"], 3), ("{\n  \"x\": 1\n}\n", ["모델", "y"], 3), ("{\"가\": 1 x}", ["b"], 5), ("{\"a\": \"x", ["a"], 5),
    ("{\"a\": [1", ["a"], 5), ("{\"a\" 1}", ["a"], 5), ("{a: 1}", ["a"], 5), ("{\"a\":", ["a"], 5), ("{", ["a"], 5), ("{\"a\": ,}", ["a"], 5),
    ("", ["a"], 1), ("  \n", ["a"], 1), ("{\"a\": \"\\q\"}", ["b"], 1), ("{\"\\q\": 1}", ["a"], 1), ("{\"a\": {}}", ["a", "b", "c"], True),
    ("{\n  \"provider\": {\n    \"p\": {\"models\": {\"m.1:x\": {}}}\n  }\n}\n", ["provider", "p", "models", "m.1:x", "limit", "input"], 100000),
    ("{\n  // 머리\n  \"autoCompactWindow\": 213000 // 끝\n}\n", ["autoCompactWindow"], 180000),
    ("{\"a\": [{\"b\": \"}\"}], \"c\": 1}", ["c"], 2), ("{\"a\": 1,\n}", ["b", "c"], 9), ("{\"a\": 1 /* x */}", ["b"], 2),
)
JSONC_REMOVE = (
    ("{\n  \"a\": 1,\n  \"b\": 2\n}\n", ["a"]), ("{\n  \"a\": 1,\n  \"b\": 2\n}\n", ["b"]), ("{\n  \"a\": 1, // c\n  \"b\": 2\n}\n", ["a"]),
    ("{\"a\": 1, \"b\": 2, \"c\": 3}", ["b"]), ("{\"a\": 1, \"b\": 2}", ["b"]), ("{\n  \"a\": 1,\n  \"b\": 3,\n  \"a\": 2\n}\n", ["a"]),
    ("{\"a\": 1}", ["b"]), ("{\"a\": 1}", ["a", "b"]), ("{\n  \"a\": 1\n}\n", ["a"]), ("{\n  \"a\": 1, \"b\": 2\n}\n", ["a"]),
    ("{\"p\": {\"q\": 1}}", ["p", "q"]), ("[]", ["a"]), ("{\"a\": 1", ["a"]), ("{\r\n  \"a\": 1,\r\n  \"b\": 2\r\n}\r\n", ["b"]),
    ("{\n  \"a\": 1,\n  \"b\": 2 // 끝\n}\n", ["b"]), ("{\"a\": 3, \"p\": 1}", ["p", "q"]), ("{\n  \"a\": 1,\n  \"b\": 2, \"c\": 3\n}\n", ["c"]),
    ("{\n  \"a\": 1 ,\n  \"b\": 2\n}\n", ["a"]), ("{\n  \"x\": {\"autoCompactWindow\": 1},\n  \"autoCompactWindow\": 5\n}\n", ["autoCompactWindow"]),
)
TOML_TEXTS = (
    "a = 1\nmodel_auto_compact_token_limit = 180000\n[t]\nmodel_auto_compact_token_limit = 5\n", "a = 1\n\n\n[t]\nb = 2\n", "a = 1", "",
    "a = 1\r\n\r\n[t]\r\nb = 2\r\n", "\"model_auto_compact_token_limit\" = 180_000 # 주석\n", "x = \"\"\"\n[not]\n\"\"\"\n[t]\n",
    "model_auto_compact_token_limit = [1, 2]\n", "model_auto_compact_token_limit = \"x y\"\n",
    "model_auto_compact_token_limit = 1\nmodel_auto_compact_token_limit = 2\n", "  model_auto_compact_token_limit=1\n", "a=1\n[t] # c\n",
    "a=1\n[[t]]\n", "a = \n[t]\n", "x.model_auto_compact_token_limit = 1\n", "a=1\n\r\n[t]\n", "x = \"\"\"\n[a]\n\"\"\"\n[b]\n",
    "x = [\n[1],\n]\n[c]\n", "[ a . b ]\n", "[\"q.k\"]\n", "x = 1\n  [d]  \n", "a = 1\n[a]]\n[x,]\n[ ]\n[\"x]\n", "[t]\r\n",
    "notes = '''\n[p.f]\n'''\nlist = [\n  [1, 2],\n]\n\n[p.real]\nmodel_auto_compact_token_limit = 9\n",
    "# 머리\r\nmodel = \"m\"\r\n\r\n[\"profiles\".'x y']\r\nmodel_auto_compact_token_limit = 7\r\n",
    "model_auto_compact_token_limit = 1979-05-27\n", "model_auto_compact_token_limit=5#c\n[a.\"b\" . c]  # d\n", "모델 = 1\n",
    "a = 1\n[t\n[u]\n", "  \n\n[t]\n",
)


def run_edits() -> None:
    for text, path, value in JSONC_SET:
        add("jsonc_set_value", [text, path, value], attempt(lambda: list(jsonc._jsonc_set_value(text, tuple(path), value))))
    for text, path in JSONC_REMOVE:
        add("jsonc_remove_member", [text, path], attempt(lambda: list(harness_ctx._jsonc_remove_member(text, tuple(path)))))
    for text in TOML_TEXTS:
        match = harness_ctx._toml_first_table_header(text)
        add("toml_first_table_header", [text], None if match is None else [text[:match.start()], match.group(0)])
        for value in (170000, 1):
            add("toml_set_top_level_integer", [text, CODEX_KEY, value], list(harness_ctx._toml_set_top_level_integer(text, CODEX_KEY, value)))


# ── 경로 표기·같음·검사 ─────────────────────────────────────────────────────

def run_rules() -> None:
    for path in (["autoCompactWindow"], ["provider", "ollama", "models", "glm-5.3:cloud", "limit", "input"], ["a.b", "c"],
                 ["compaction", "reserved"], ["", "x"], [".", "a"]):
        dotted = harness_ctx._harness_ctx_dotted(tuple(path))
        add("dotted", [path], [dotted, list(harness_ctx._harness_ctx_path(dotted))])
    for text in ("provider.\"a.b\".models.q\"x.limit.input", "a..b", "\"\"", "\"a", ".a.", "x\"y.z\"w"):
        add("dotted", [text], list(harness_ctx._harness_ctx_path(text)))
    for present, actual, value in ((True, 597000.0, 597000), (True, True, 1), (True, 1, 1), (True, 0, False), (False, None, 1),
                                   (True, False, False), (True, None, False), (True, "1", 1), (True, [1], 1), (True, 2, 1), (True, 1.5, 1)):
        add("same", [present, actual, value], harness_ctx._harness_ctx_same(present, actual, value))
    ratio = ("ctx.checkpoint_at_pct", "ctx.precompact_at_pct", "ctx.compact_at_pct")
    value_sets = (
        {}, {ratio[0]: "x", ratio[2]: "100"}, {ratio[0]: "90"}, {ratio[0]: "٣"}, {ratio[0]: "+070", ratio[1]: "060"}, {ratio[0]: " "},
        {ratio[1]: "80", ratio[2]: "80"}, {ratio[0]: "0", ratio[1]: "-1", ratio[2]: "99"}, {ratio[2]: "1_0"},
        {"harness.claude.ctx_window_tokens": "0", "harness.codex.ctx_window_tokens": "-3", "harness.opencode.ctx_window_tokens": "1e5"},
        {"harness.claude.ctx_window_tokens": " 300000 ", "harness.opencode.ctx_window_tokens": ""}, {"harness.codex.ctx_window_tokens": "x"},
    )
    for values in value_sets:
        for present in ([], ["claude"], ["claude", "codex", "opencode"]):
            add("validate", [list(values.items()), present],
                attempt(lambda: harness_ctx.validate_harness_ctx(values, frozenset(present)) or []))


CLAUDE_ROW = {"id": "claude-fixture", "provider": "firstParty", "C": 967000,
              "basis": {"model_window": 1000000, "auto_compact_threshold": 967000}}
CODEX_ROW = {"id": "gpt-fixture", "provider": "openai", "C": 570000,
             "basis": {"context_window": 272000, "max_context_window": 872000, "model_context_window": 600000, "percent": 95}}
CODEX_PLAIN = {"id": "gpt-x", "provider": "mine", "C": 258400,
               "basis": {"context_window": 272000, "max_context_window": None, "model_context_window": None, "percent": 95}}


def opencode_row(provider, model, context, output, input_limit=None):
    effective = min(output, harness_ctx.OPENCODE_OUTPUT_TOKEN_MAX)
    capacity = context - effective if input_limit is None else min(input_limit, context - effective)
    basis = {"context": context, "output": effective, "source": "opencode 모델 목록"}
    if input_limit is not None:
        basis["input"] = input_limit
    return {"id": model, "provider": provider, "C": capacity, "basis": basis}


OPENCODE_ROWS = [opencode_row("mine", "m1", 128000, 16000, 100000), opencode_row("ollama", "glm-5.3:cloud", 300000, 300000)]


def entry_of(harness, values, rows):
    """`_harness_ctx_entry` — Claude 확인 조회는 그 창의 압축 기준을 P 로 돌려주는 가짜."""
    d = {row["id"]: row["basis"]["model_window"] - row["basis"]["auto_compact_threshold"]
         for row in rows if "auto_compact_threshold" in row["basis"]}
    models = tuple((row["provider"], row["id"]) for row in rows)
    with unittest.mock.patch.object(harness_ctx, "_ctx_claude_threshold", lambda root, window: window - next(iter(d.values()))):
        return harness_ctx._harness_ctx_entry(Path("."), harness, values, [dict(row) for row in rows], models)


def run_entries() -> None:
    cases = (
        ("claude", {}, [CLAUDE_ROW]), ("claude", {"harness.claude.ctx_window_tokens": "50000"}, [CLAUDE_ROW]),
        ("claude", {"harness.claude.ctx_window_tokens": "1200000", "ctx.compact_at_pct": "95"}, [CLAUDE_ROW]),
        ("codex", {}, [CODEX_ROW]), ("codex", {"harness.codex.ctx_window_tokens": "900000", "ctx.compact_at_pct": "99"}, [CODEX_ROW]),
        ("codex", {"ctx.compact_at_pct": "85"}, [CODEX_PLAIN]), ("codex", {}, [dict(CODEX_ROW, C=0)]),
        ("opencode", {"harness.opencode.ctx_window_tokens": "150001", "ctx.compact_at_pct": "85"}, OPENCODE_ROWS),
        ("opencode", {}, OPENCODE_ROWS[1:]), ("claude", {"harness.claude.ctx_window_tokens": "200001", "ctx.checkpoint_at_pct": "33"}, [CLAUDE_ROW]),
    )
    entries = {}
    for harness, values, model_rows in cases:
        result = attempt(lambda: entry_of(harness, values, model_rows))
        add("entry", [harness, list(values.items()), model_rows], result)
        if "error" not in result:
            entries.setdefault(harness, []).append(result)
    combos = ({"claude": entries["claude"][0]}, {"codex": entries["codex"][0], "opencode": entries["opencode"][0]},
              {"claude": entries["claude"][1], "codex": entries["codex"][1], "opencode": entries["opencode"][1]}, {})
    for combo in combos:
        targets = harness_ctx.harness_ctx_targets(combo)
        shown = [[relpath, [[list(path), value] for path, value in keys.items()]] for relpath, keys in targets.items()]
        removals = [[relpath, [list(path) for path in paths]] for relpath, paths in harness_ctx.harness_ctx_removals(targets).items()]
        add("targets", [list(combo.items())], [shown, removals])
    for harness, combo in (("claude", combos[0]), ("codex", combos[1]), ("opencode", combos[1])):
        entry = dict(combo[harness])
        targets = harness_ctx.harness_ctx_targets({harness: entry})
        rule = harness_ctx.HARNESS_CTX_RULES[harness_ctx.HARNESS_CTX_FILES[harness]]
        written = {**targets[harness_ctx.HARNESS_CTX_FILES[harness]], **(targets[rule.local_relpath] if rule.local_relpath else {})}
        entry["settings"] = {harness_ctx._harness_ctx_dotted(path): value for path, value in written.items()}
        values = {"ctx.compact_at_pct": "85", "harness.codex.ctx_window_tokens": "250000"}
        record = {"schema": conf_schema.CTX_BUDGET_SCHEMA, "inputs": conf_schema.ctx_input_values(values),
                  "applied_at": "2026-12-15T00:00:00+00:00", "harnesses": {harness: entry}}
        add("record_document", [list(conf_schema.ctx_input_values(values).items()), record["applied_at"], [[harness, entry]]],
            json.dumps(record, ensure_ascii=False, indent=2, sort_keys=True) + "\n")
    for row in (CLAUDE_ROW, CODEX_ROW, CODEX_PLAIN, *OPENCODE_ROWS):
        add("basis_text", [row], harness_ctx._ctx_basis_text(row))


# ── 문서 ────────────────────────────────────────────────────────────────────

DOCUMENTS = (
    {}, {"a": 1}, {"provider": {"p": {"models": {"a": {"limit": {"input": 5, "context": 9}}}}}, "model": "p/a"},
    {"provider": {"p": {"models": {"b": {}}, "npm": "x"}}, "compaction": {"reserved": 1}}, {"provider": {"g": {"models": {"x": {}}}}, "model": "g/sel"},
    {"a": {"b": 1}, "c": [1]}, {"a": {"b": 2, "d": 3}, "c": {"x": 1}}, {"model": None}, {"model": 3}, {"model": "x/"}, {"model": "noslash"},
    {"provider": {"p": {"models": {"m": {"limit": 3}}}}}, {"compaction": []}, {"provider": []}, {"provider": {"p": 1}},
    {"provider": {"p": {"models": []}}}, {"provider": {"p": {"models": {"m": 1}}}}, {"provider": {"p": {"models": {"m": {"limit": {"input": 1}}}}}},
    {"provider": {"p": {}}, "compaction": {}},
)


def run_documents() -> None:
    for first in DOCUMENTS[:8]:
        for second in DOCUMENTS[:8]:
            add("merged", [[first, second]], harness_ctx._merged_document(first, second))
    for document in DOCUMENTS:
        valid = attempt(lambda: harness_ctx._harness_ctx_check_objects("L", document))
        add("check_objects", ["L", document], valid)
        if valid is None:
            add("without_managed_input", [document], harness_ctx._without_managed_input(document))
    for project in ((DOCUMENTS[2], DOCUMENTS[3]), (DOCUMENTS[0], DOCUMENTS[0]), (DOCUMENTS[3], DOCUMENTS[2])):
        for global_documents in ((), (DOCUMENTS[4],), (DOCUMENTS[4], DOCUMENTS[7]), (DOCUMENTS[8],), (DOCUMENTS[9],), (DOCUMENTS[10],),
                                 (DOCUMENTS[11],), (DOCUMENTS[17],)):
            labelled = [["t", project[0]], ["l", project[1]]]
            glob = [[f"G{index}", document] for index, document in enumerate(global_documents)]
            add("opencode_targets", [labelled, glob],
                attempt(lambda: [list(pair) for pair in harness_ctx._opencode_target_models(labelled, glob)]))


PARSE_TEXTS = (
    (".claude/settings.json", "{\n  // c\n  \"a\": 1,\n}\n"), (".claude/settings.json", "[1]"), (".claude/settings.json", "{\"a\": }"),
    (".claude/settings.json", "{\"a\": NaN, \"b\": -Infinity}"), (".claude/settings.json", ""), (".opencode/opencode.jsonc", "{\n  \"x\": 1\n  \"y\": 2\n}"),
    (".codex/config.toml", "a = 1\nb = [\n"), (".codex/config.toml", "a = 1979-05-27\nb = nan\nc = inf\n"), (".codex/config.toml", "a = 1\na = 2\n"),
    (".codex/config.toml", "model_auto_compact_token_limit = 1 2]\n"), (".codex/config.toml", "[t\n"), (".codex/config.toml", ""),
    (".codex/config.toml", "a = 1\r\n\rb = 2\n"),
)


def run_parse() -> None:
    for label, text in PARSE_TEXTS:
        add("parse", [label, text], attempt(lambda: harness_ctx._harness_ctx_parse(label, text)))


EDITS = (
    (".claude/settings.json", "{\n  \"hooks\": {},\n  \"autoCompactWindow\": 5\n}\n", [[["idleCompaction"], False]], [["autoCompactWindow"]]),
    (".claude/settings.local.json", "{\n}\n", [[["autoCompactWindow"], 213000]], []),
    (".claude/settings.local.json", "{\n  \"autoCompactWindow\": 213000\n}\n", [[["autoCompactWindow"], 213000]], []),
    (".codex/config.toml", "# 머리\nmodel = \"m\" # 줄\n\n[profiles.mine]\nmodel_auto_compact_token_limit = 1\n", [[[CODEX_KEY], 180000]], []),
    (".codex/config.toml", "model_auto_compact_token_limit = [1, 2]\n", [[[CODEX_KEY], 180000]], []),
    (".codex/config.toml", "model_auto_compact_token_limit = 1979-05-27\n", [[[CODEX_KEY], 5]], []),
    (".codex/config.toml", "model_auto_compact_token_limit = \"x\"\n", [[[CODEX_KEY], 5]], []),
    (".codex/config.toml", "model_auto_compact_token_limit = 180_000\n", [[[CODEX_KEY], 180000]], []),
    (".opencode/opencode.jsonc", "{\n  \"provider\": {\"p\": {\"models\": {\"m\": {\"limit\": {\"input\": 1}}}}},\n  \"compaction\": {\"reserved\": 3}\n}\n", [],
     [["provider", "p", "models", "m", "limit", "input"], ["compaction", "reserved"]]),
    (".opencode/opencode.json", "{\n}\n", [[["provider", "p", "models", "m.1", "limit", "input"], 100000], [["compaction", "reserved"], 15000]], []),
    (".claude/settings.json", "{\"idleCompaction\": 0}", [[["idleCompaction"], False]], []),
    (".claude/settings.json", "{\"a\": 1, \"a\": {\"b\": 2}}", [[["a", "c"], 1]], []), (".claude/settings.json", "[1]", [[["x"], 1]], []),
)


def run_edit_composite() -> None:
    for relpath, text, entries, removals in EDITS:
        add("edit", [relpath, text, entries, removals],
            attempt(lambda: list(harness_ctx._harness_ctx_edit(relpath, text, {tuple(path): value for path, value in entries},
                                                               tuple(tuple(path) for path in removals)))))


def dumps(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"), default=str)


def main() -> None:
    run_edits()
    run_rules()
    run_entries()
    run_documents()
    run_parse()
    run_edit_composite()
    unknown = sorted({row[0] for row in rows} - set(GROUPS))
    if unknown:
        sys.exit(f"모르는 묶음: {', '.join(unknown)}")
    lines = [f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}" for group, args, result in rows]
    data = ("\n".join(lines) + "\n").encode("utf-8")
    print("cases", len(rows))
    for group in GROUPS:
        print(f"  {group} {sum(1 for row in rows if row[0] == group)}")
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
