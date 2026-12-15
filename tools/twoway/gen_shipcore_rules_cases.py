"""파이썬 출하 핵심 순수 규칙(그리기·중화·채우기·누출, 카드 하네스, local.conf 값, 평탄 명령·codex 상세, manifest 글 규칙,
하네스 고르기, lite 고르기, 표)을 입력마다 돌린 결과를 hex 로 적는다 (Rust 대조 입력, T-1141).

사용: python3 tools/twoway/gen_shipcore_rules_cases.py [--engine <엔진 tools 폴더>] [--out <파일>] [--check]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/shipcore_rules_cases.hex` 다.
`--check` 는 다시 만든 바이트를 저장소 자료와 견주고 다르면 종료 코드 1 이다.

한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 입력은 `[함수 이름, 인자…]`, Python 예외는
`{"raise": 이름, "message": 글}` 이다. 원본 표기는 합성 이름(`card.md`)을 넘겨 경로가 자료에 들어가지 않는다. 카드 추론 값의
허용집합은 하네스 계약 함수가 정하고(claude·codex 정적 표, opencode 는 모델 값이 없을 때의 거절만), opencode 모델 목록 조회는
부르지 않는다. Python 판과 다르게 가는 입력(설계 D8: core 경로를 줄의 첫 낱말로 읽음)은 파이썬으로만 돌려 "다른 동작으로 뺀 입력 N"
을 찍는다. 끝에 대상 함수마다 옮기지 않는 줄(`NOT_PORTED`)을 뺀 지나지 않은 줄 수를 찍고, 0 이 아니거나 0건인 묶음이 있으면
종료 코드 1 이다. 시계·환경·PC 경로를 읽지 않아 어느 OS 에서 만들어도 같은 바이트다.
"""
import argparse
import os
import sys
import tempfile
import types
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "shipcore_rules_cases.hex"
GROUPS = ("constants", "card", "neutralize", "fill", "render", "conf", "minimal", "manifest", "harness", "lite")

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
parser.add_argument("--check", action="store_true")
arguments = parser.parse_args()
for name in list(os.environ):
    if name.startswith("GIT_"):
        del os.environ[name]
sys.path.insert(0, str(arguments.engine))
import json  # noqa: E402
from pm_engine.app import adapter_render, update_render  # noqa: E402
from pm_engine.domain import install_rules, manifest_rules, render_rules  # noqa: E402
from pm_engine.infra import install_source, manifest_store  # noqa: E402
from pm_engine.infra.harness import contract  # noqa: E402

# ── 입력 ─────────────────────────────────────────────────────────────────

SKILLS = ("pm-x", "pm-bootstrap", "spike-new")
CARD_PATHS = [".claude/agents/developer.md", ".codex/agents/developer.toml", ".opencode/agents/researcher.md", None, "",
              "docs/x.md", "/.claude/agents/x.md", "\\.codex\\agents\\x.toml", "x/.claude/agents/y.md", ".claudex/a", "/"]
CLAUDE_CARD = ("---\nname: developer\nmodel: {{DELEGATE_MODEL_DEVELOPER}}\neffort: {{DELEGATE_REASONING_DEVELOPER}}\n---\n"
               "# {{PROJECT_NAME}} 개발자\n`/pm-x` 를 부른다\n")
CODEX_CARD = ('name = "developer"\nmodel = "{{DELEGATE_MODEL_DEVELOPER_HARD}}"\n'
              'model_reasoning_effort = "{{DELEGATE_REASONING_DEVELOPER_HARD}}"\n'
              'developer_instructions = """{{PROJECT_NAME}} — {{PROJECT_TAGLINE}}"""\n')
OPENCODE_CARD = ('---\nmode: subagent\nmodel: "{{DELEGATE_MODEL_RESEARCHER}}"\nvariant: "{{DELEGATE_REASONING_RESEARCHER}}"\n'
                 "---\n{{DATE}}\n")
OPENCODE_PM = 'mode: primary\nmodel: "{{OPENCODE_PRO_MODEL}}"\n설명: {{PROJECT_NAME}}\n'
ALL_TOKENS = "\n".join("x: {{" + key + "}}" for key in render_rules.OPERATIONAL_KEYS) + "\n"
RENDER_TEXTS = [
    CLAUDE_CARD, CODEX_CARD, OPENCODE_CARD, OPENCODE_PM, ALL_TOKENS, CLAUDE_CARD.replace("\n", "\r\n"),
    "session for {{PROJECT_NAME}} — {{PROJECT_TAGLINE}}\n", "{{PROJECT_TAGLINE}}\n", "tagline: {{PROJECT_TAGLINE}}\n",
    "{{PROJECT_NAME}} 프로젝트\n", "value: {{UNKNOWN}}\n", "{{PROJECT_NAME}}: {{PROJECT_TAGLINE}}\n",
    "pro model: {{OPENCODE_PRO_MODEL}}\n", 'model: "{{OPENCODE_PRO_MODEL}}"\nbody\n',
    'model: "{{OPENCODE_PRO_MODEL}}"\nvalue: {{GENUINELY_UNWIRED}}\n', "설명: {{OPENCODE_PRO_MODEL}} 사용 예시\n",
    "value: {{FOO}}\n", "body\n<!-- /pm:omit-if-empty -->\ntail\n", "<!-- pm:omit-if-empty X -->{{B}}{{A_B}}{{A}}\n",
    "host: {{PROJECT_NAME}}\n", "보호: {{PROTECTED_PATHS}}\n", "plain\n", "", "`/pm-x` and /spike-new.\n",
    "effort: {{DELEGATE_REASONING_DEVELOPER}}\n", "model: {{DELEGATE_MODEL_DEVELOPER}}\n# model: {{DELEGATE_MODEL_DEVELOPER}}\n",
]
ROLES = ("developer", "developer.hard", "researcher", "architect", "code-reviewer")


def delegate(harness, model, reasoning):
    conf = {}
    for role in ROLES:
        conf[f"delegate.{role}.harness"] = harness
        conf[f"delegate.{role}.model"] = model
        if reasoning is not None:
            conf[f"delegate.{role}.reasoning"] = reasoning
    return conf


BASE_CONF = {"project.name": "Demo"}
CONFS = [
    {},
    dict(BASE_CONF),
    {**BASE_CONF, "project.tagline": "한 줄", "project.date": "2026-12-11", "harness.opencode.pro_model": "ollama/glm-5.3:cloud",
     **delegate("claude", "opus", "high")},
    {**BASE_CONF, "harness.opencode.pro_model": "ollama/glm-5.3:cloud", **delegate("codex", "gpt-5.5", "xhigh")},
    {**BASE_CONF, **delegate("opencode", "ollama/glm-5.3:cloud", None)},
    {"project.name": "", "harness.opencode.pro_model": "", "delegate.developer.model": ""},
    {**BASE_CONF, **delegate("claude", "opus", "ultra")},
    {**BASE_CONF, "delegate.developer.harness": "", "delegate.developer.model": "sonnet", "delegate.researcher.harness": "codex",
     "unrelated.key": "x"},
]
TEMPLATE_DIRS = [None, "codex", ["codex", "opencode"], [], ["claude_code"], ["unknown_dir"]]
EXPLICIT_RENDERS = [
    # (text, operational, empty_keys, delegate_harness, card_path, check)
    ("{{PROJECT_NAME}} 프로젝트\n", {"PROJECT_NAME": ""}, None, None, None, True),
    ("value: {{UNKNOWN}}\n", {"PROJECT_NAME": "acme", "PROJECT_TAGLINE": ""}, None, None, None, True),
    ('model: "{{OPENCODE_PRO_MODEL}}"\n', {"OPENCODE_PRO_MODEL": ""}, None, None, None, True),
    ('model: "{{OPENCODE_PRO_MODEL}}"\n', {"PROJECT_NAME": "acme"}, ["OPENCODE_PRO_MODEL"], None, None, True),
    (CODEX_CARD, {"DELEGATE_MODEL_DEVELOPER_HARD": "gpt-5.5", "DELEGATE_REASONING_DEVELOPER_HARD": "xhigh", "PROJECT_NAME": "a",
                  "PROJECT_TAGLINE": "b"}, None, None, ".codex/agents/developer-hard.toml", True),
    (CLAUDE_CARD, {"DELEGATE_MODEL_DEVELOPER": "opus", "PROJECT_NAME": "a"}, None,
     {"DELEGATE_MODEL_DEVELOPER": "codex", "DELEGATE_REASONING_DEVELOPER": "codex"}, ".claude/agents/developer.md", True),
    (CLAUDE_CARD, {"DELEGATE_MODEL_DEVELOPER": "opus", "DELEGATE_REASONING_DEVELOPER": "ultra", "PROJECT_NAME": "a"}, None,
     {"DELEGATE_MODEL_DEVELOPER": "claude", "DELEGATE_REASONING_DEVELOPER": "codex"}, ".claude/agents/developer.md", True),
    (CLAUDE_CARD, {"DELEGATE_REASONING_DEVELOPER": "", "PROJECT_NAME": "a"}, None, None, ".claude/agents/developer.md", True),
    (OPENCODE_CARD, {"DELEGATE_REASONING_RESEARCHER": "high", "DATE": "d"}, None,
     {"DELEGATE_MODEL_RESEARCHER": "opencode", "DELEGATE_REASONING_RESEARCHER": "opencode"}, ".opencode/agents/researcher.md", True),
    ("effort: {{DELEGATE_REASONING_DEVELOPER}}\n", {"DELEGATE_REASONING_DEVELOPER": "high"}, None, None, "docs/card.md", True),
    ("effort: {{DELEGATE_REASONING_DEVELOPER}}\n", {"DELEGATE_REASONING_DEVELOPER": "high"}, None, None, None, True),
    ("effort: {{DELEGATE_REASONING_DEVELOPER}}\n", {"DELEGATE_REASONING_DEVELOPER": "high"}, None, None, None, False),
    ("effort: high {{DELEGATE_MODEL_ARCHITECT}}\n", {"DELEGATE_REASONING_ARCHITECT": "low"}, None, None, ".claude/agents/a.md", True),
]
REASONING_VALUES = ["low", "medium", "high", "xhigh", "max", "ultra", "3", "minimal", "HIGH"]
NEUTRALIZE_TEXTS = [
    'model: "{{OPENCODE_PRO_MODEL}}"\n', 'model: "anthropic/opus"\nbody\n', "설명: {{OPENCODE_PRO_MODEL}} 예시\n",
    '---\r\nmode: primary\r\nmodel: "{{OPENCODE_PRO_MODEL}}"\r\n---\r\n', "  model:{{OPENCODE_PRO_MODEL}}",
    'model: "{{OPENCODE_PRO_MODEL}}"  # TODO 이미\n', "variant = {{OPENCODE_PRO_MODEL}}\rmodel = x\n",
    "modelx: {{OPENCODE_PRO_MODEL}}\n", "model_reasoning_effort={{OPENCODE_PRO_MODEL}}\x0bnext\n",
    'model: "{{OPENCODE_PRO_MODEL}}"\n'.replace("\n", " "),
]
DELEGATE_NEUTRALIZE_TEXTS = [CLAUDE_CARD, CODEX_CARD, OPENCODE_CARD, CLAUDE_CARD.replace("\n", "\r\n"),
                             "name: developer\nmodel: {{DELEGATE_MODEL_DEVELOPER}}\n", "efforts: {{DELEGATE_REASONING_DEVELOPER}}\n"]
DELEGATE_NEUTRALIZE_ARGS = [
    ([], {}, None), (["DELEGATE_MODEL_DEVELOPER"], {}, "claude"),
    (["DELEGATE_MODEL_DEVELOPER"], {"DELEGATE_MODEL_DEVELOPER": "codex"}, "claude"),
    ([], {"DELEGATE_REASONING_DEVELOPER_HARD": "claude", "DELEGATE_MODEL_RESEARCHER": "codex"}, None),
    (["DELEGATE_REASONING_RESEARCHER"], {"DELEGATE_MODEL_RESEARCHER": "claude"}, "opencode"),
]
FILL_OPERATIONALS = [{}, {"PROJECT_NAME": "acme"}, {"PROJECT_NAME": "", "DATE": "d", "UNLISTED": "z"},
                     {"PROJECT_NAME": "{{DATE}}", "DATE": "x"}, {key: f"v-{key}" for key in render_rules.OPERATIONAL_KEYS}]
LEAK_EMPTY_KEYS = [None, [], ["PROJECT_NAME", "UNKNOWN", "DELEGATE_MODEL_DEVELOPER", "OPENCODE_PRO_MODEL"], ["NOT_IN_TEXT"]]
LEAK_SOURCES = [None, "card.md", ""]
DELEGATE_HARNESSES = [None, {}, {"DELEGATE_MODEL_DEVELOPER": "claude", "DELEGATE_REASONING_DEVELOPER": "codex",
                                 "DELEGATE_MODEL_RESEARCHER": "", "NOT_A_TOKEN": "codex", "DELEGATE_MODEL_ARCHITECT": "opencode"}]
FLAT_RELS = [".opencode/command/pm-x.md", ".opencode\\command\\pm-x.md", "./.opencode/command/pm-x.md",
             ".opencode//command/pm-x.md", ".opencode/command/pm-x.txt", ".opencode/command/.md", ".opencode/command/a.b.md",
             ".opencode/command/x/pm-x.md", "/.opencode/command/pm-x.md", ".opencode/command/pm-x.md/", "", ".opencode/command",
             "x/.opencode/command/pm-x.md", ".opencode/command/pm-x.md."]
DETAIL_LINK = "[references/operational-details.md](references/operational-details.md)"
FLAT_TEXTS = [f"# /pm-x\n본문 {DETAIL_LINK}\n", "링크 없음\n", f"{DETAIL_LINK} {DETAIL_LINK}\n", f"{DETAIL_LINK}"]
CODEX_RELS = [".agents/skills/pm-dev-delegate/references/operational-details.md",
              "/.agents/skills/pm-review/references/operational-details.md/",
              ".agents\\skills\\pm-review\\references\\operational-details.md",
              ".agents/skills/pm-x/references/operational-details.md", ""]
DEV_DELEGATE_TEXT = ("> 아래 절은 상시 카드에서 분리한 원문이다. 해당 상황에서만 읽는다.\n"
                     "카드: .claude/agents/developer.md 와 .claude/agents/code-reviewer.md\n")
REVIEW_OLD = ("**Claude PM은 이 문서의 `additional_reviewer.py` 실 실행 커맨드를 Bash 툴로 호출할 때\n"
              "`timeout: 29300000`(ms)을 반드시 명시한다.** 이는 CLI `--timeout`(리뷰어 벽시계)이 아니라\n"
              "호출층 Bash 툴 파라미터다. Windows 진입 규약은 상시 `SKILL.md`에 남아 있다.")
CODEX_CASES = [("pm-dev-delegate", DEV_DELEGATE_TEXT), ("pm-dev-delegate", DEV_DELEGATE_TEXT + ".claude/agents/developer.md\n"),
               ("pm-dev-delegate", "원문 없음\n"), ("pm-review", f"앞\n{REVIEW_OLD}\n뒤\n"), ("pm-review", "없음\n"),
               ("pm-other", "x\n")]
MANIFEST_TEXTS = {
    "claude_code": "# 판\n.project_manager/tools/board.py\n.project_manager/tools/pm_engine\n.claude/skills    @render\n"
                   ".project_manager/engine.manifest    @source=templates/claude_code/.project_manager/engine.manifest\n"
                   ".gitattributes\n\n\n",
    "codex": ".agents/skills    @render @source=.claude/skills\n.claude/skills  @target-owned\n.gitattributes\n"
             ".project_manager/engine.manifest    @source=templates/codex/.project_manager/engine.manifest\n"
             ".codex/agents  @render @source=templates/codex/.codex/agents\n",
    "opencode": "\r\n.claude/skills    @render\r\n.opencode/agents    @render @source=templates/opencode/.opencode/agents\r\n"
                ".project_manager/engine.manifest    @render @source=templates/opencode/.project_manager/engine.manifest\r\n"
                ".gitattributes  @render\r\n",
    "tiny": ".gitattributes",
}
MERGE_ORDERS = [["claude_code"], ["claude_code", "codex", "opencode"], ["codex", "claude_code"], ["opencode", "codex"],
                ["tiny", "claude_code", "codex"], ["claude_code", "claude_code"], []]
ENTRY_LINES = ["a", "a @render", "a  @target-owned @render", "a b @source=x/y @render", "a @source=", "a\\b @source=c\\d"]
BEGIN, END = manifest_rules._ADDED_HARNESS_MANIFEST_BEGIN, manifest_rules._ADDED_HARNESS_MANIFEST_END
BLOCK_TEXTS = [
    "a\n", f"a\n\n{BEGIN}\nx @render @target-owned\n{END}\nb\n", f"a\n  \n\n  {BEGIN}  \nx\n  {END}\n", f"{BEGIN}\nx\n{END}",
    f"a\n{END}\n{BEGIN}\nx\n", f"a\n{BEGIN}\n{BEGIN}\ny\n{END}\n{END}\n", f"a\r\n{BEGIN}\r\nx\r\n{END}\r\n",
    f"# >>> pm add-harness @render (local) >>>\nold\n# <<< pm add-harness @render (local) <<<\n", f"{BEGIN}\n{END}\nb", "",
    f"a\n\n{BEGIN}\n{END}",
]
CORE_TEXTS = ["a\n# c\n\nb\\c @render\n  d  @target-owned\n", f"a\n{BEGIN}\nx\n{END}\nz @source=q\n", ""]
CORE_DIFFERENT = ["a b @render\n", "@render\n", "x @source=\n@target-owned @render\n"]
OWNED_CASES = [(".opencode/agents/x", [".opencode"]), (".opencode/agents", [".opencode/"]), (".opencodex", [".opencode"]),
               ("a\\b", ["a"]), ("a", ["a\\"]), ("a", []), ("a/b", ["c", "a/b"]), ("", [""]), ("x", ["/"])]
OWNER_MANIFESTS = [
    [".claude", ".claude/skills", ".claude/skills/", ".project_manager/wiki/tickets/_template.md", ".project_manager/wiki"],
    [".agents/skills", ".agents/skills/pm-x/SKILL.md", "x\\y"],
]
OWNER_RELS = [".claude/skills/x/SKILL.md", ".claude/agents/a.md", ".project_manager/board/tickets/_template.md",
              ".project_manager/wiki/tickets/_template.md", ".project_manager/wiki/README.md", ".agents/skills/pm-x/SKILL.md",
              "/.agents/skills/pm-y/SKILL.md/", "x/y/z", "x\\y\\z", "none"]
DEST_RELS = [".project_manager/wiki/tickets/_template.md", ".project_manager\\wiki\\tickets\\_template.md", "a/b"]
HARNESS_VALUES = ["all", "claude", "codex,claude", " opencode , codex ", "codex, all,claude", "", "claude,", ",", "x",
                  "claude,x,y,x", "ALL", "all,all", "claude ,\tcodex", "　claude"]
LITE_SETS = [
    ["CLAUDE.md", "CLAUDE.lite.md", "a/AGENTS.lite.md", "a/b.md", ".lite.md", "x.lite.mdx"],
    ["AGENTS.md", "docs/a.md", "docs/a.lite.md", "docs/b.lite.md"],
    [],
]

# ── 기록 ─────────────────────────────────────────────────────────────────


class Run:
    def __init__(self):
        self.rows = []
        self.python_only = 0

    def add(self, group, args, result):
        self.rows.append((group, args, result))


def raised(exc):
    return {"raise": type(exc).__name__, "message": str(exc)}


def call(function, *args, **kwargs):
    try:
        return function(*args, **kwargs)
    except (render_rules.RenderLeakError, ValueError, RuntimeError) as exc:
        return raised(exc)


def pairs(mapping):
    return [[key, value] for key, value in (mapping or {}).items()]


def entry_json(entry):
    return [str(entry), bool(entry.render), bool(entry.target_owned), entry.source_rel]


def opencode_listing_forbidden(original):
    def reasoning_allowed(harness, model, *, cwd, env):
        if harness == "opencode" and (model or "").strip():
            raise AssertionError("자료는 opencode 모델 목록을 조회하지 않는다")
        return original(harness, model, cwd=cwd, env=env)
    return reasoning_allowed


def constant_rows(run):
    tables = {
        "DELEGATE_MODEL_CONF_KEYS": pairs(render_rules.DELEGATE_MODEL_CONF_KEYS),
        "CARD_FIELD_TOKEN_PREFIXES": [[dir_name, pairs(fields)] for dir_name, fields in render_rules.CARD_FIELD_TOKEN_PREFIXES.items()],
        "CARD_HARNESS_BY_ADAPTER_DIR": pairs(render_rules.CARD_HARNESS_BY_ADAPTER_DIR),
        "DELEGATE_HARNESS_CONF_KEYS": pairs(render_rules.DELEGATE_HARNESS_CONF_KEYS),
        "OPERATIONAL_KEYS": list(render_rules.OPERATIONAL_KEYS),
        "local_conf_operational_map": pairs(update_render._local_conf_operational_map()),
        "HARNESS_TEMPLATE_DIRS": [[name, list(dirs)] for name, dirs in install_rules.HARNESS_TEMPLATE_DIRS.items()],
        "REGISTERED_HARNESSES": list(install_rules.REGISTERED_HARNESSES),
        "HARNESS_ALL": install_rules.HARNESS_ALL,
        "WEIGHT_CHOICES": list(install_rules.WEIGHT_CHOICES),
        "LITE_SUFFIX": install_rules.LITE_SUFFIX,
        "FREE_FORM_TOKENS": list(install_rules.FREE_FORM_TOKENS),
        "INSTANCE_OWNED_ADAPTER_FILES": [[name, sorted(files)] for name, files in install_rules.INSTANCE_OWNED_ADAPTER_FILES.items()],
        "ADDED_HARNESS_MANIFEST": [BEGIN, END],
        "MANIFEST_SELF_REL": manifest_rules._MANIFEST_SELF_REL,
        "COPY_EXCLUDE_DIR_NAMES": sorted(install_source.COPY_EXCLUDE_DIR_NAMES),
        "COPY_EXCLUDE_RELPATHS": sorted(install_source.COPY_EXCLUDE_RELPATHS),
    }
    for name, value in tables.items():
        run.add("constants", [name], value)


def card_rows(run):
    for path in CARD_PATHS:
        run.add("card", ["card_harness_from_path", path], render_rules.card_harness_from_path(path))
        run.add("card", ["card_adapter_dir", path], render_rules._card_adapter_dir(path))
        for harness in DELEGATE_HARNESSES:
            run.add("card", ["unused_delegate_profiles", path, pairs(harness)],
                    pairs(render_rules.unused_delegate_profiles(path, harness)))


def neutralize_rows(run):
    for text in NEUTRALIZE_TEXTS:
        once, marked = render_rules.neutralize_model_todo(text)
        run.add("neutralize", ["neutralize_model_todo", text], [once, marked])
        twice, again = render_rules.neutralize_model_todo(once)
        run.add("neutralize", ["neutralize_model_todo", once], [twice, again])
    for text in DELEGATE_NEUTRALIZE_TEXTS:
        for skip, unused, card_harness in DELEGATE_NEUTRALIZE_ARGS:
            out, marked = render_rules.neutralize_delegate_model_todo(
                text, skip, unused_profiles=unused, card_harness=card_harness)
            run.add("neutralize", ["neutralize_delegate_model_todo", text, skip, pairs(unused), card_harness], [out, marked])
    out, marked = render_rules.neutralize_delegate_model_todo(CLAUDE_CARD)  # 기본 인자(자료에는 빈 값 줄이 같은 결과).
    assert [out, marked] == list(render_rules.neutralize_delegate_model_todo(CLAUDE_CARD, [], unused_profiles={}, card_harness=None))


def fill_rows(run):
    for text in RENDER_TEXTS:
        for operational in FILL_OPERATIONALS:
            out, empty = render_rules._fill_operational(text, operational)
            run.add("fill", ["fill_operational", text, pairs(operational)], [out, empty])
        for source in LEAK_SOURCES:
            for empty_keys in LEAK_EMPTY_KEYS:
                result = call(render_rules._assert_no_leak, text, source=source, empty_keys=empty_keys)
                run.add("fill", ["assert_no_leak", text, source, empty_keys or []], result)


def render_one(run, home, text, operational, empty_keys, template_dir, delegate_harness, card_path, check, source="card.md"):
    result = call(adapter_render.render_adapter, home, text, operational, source=source, empty_keys=empty_keys,
                  template_dir=template_dir, delegate_harness=delegate_harness, card_path=card_path, skill_names=SKILLS,
                  check_reasoning=check)
    run.add("render", ["render_adapter", text, pairs(operational), empty_keys or [], template_dir, source, pairs(delegate_harness),
                       card_path, list(SKILLS), check], result)


def render_rows(run, home, tmp):
    for text in RENDER_TEXTS:
        for conf in CONFS:
            operational, empty_keys = update_render._operational_from_local_conf(conf)
            harness = update_render._delegate_harness_from_local_conf(conf)
            for card_path in (CARD_PATHS[0], CARD_PATHS[1], CARD_PATHS[2], None):
                render_one(run, home, text, operational, empty_keys, None, harness, card_path, conf is not CONFS[4])
    for template_dir in TEMPLATE_DIRS:
        for text in ("`/pm-x` and /spike-new. {{PROJECT_NAME}}\n", "plain\n", "`$pm-x`(codex) / `/pm-x`(opencode)\n"):
            render_one(run, home, text, {"PROJECT_NAME": "a"}, None, template_dir, None, None, True, source=None)
    for text, operational, empty_keys, harness, card_path, check in EXPLICIT_RENDERS:
        render_one(run, home, text, operational, empty_keys, None, harness, card_path, check)
    for harness, card_path, card in (("claude", CARD_PATHS[0], "effort: {{DELEGATE_REASONING_DEVELOPER}}\n"),
                                     ("codex", CARD_PATHS[1], 'model_reasoning_effort = "{{DELEGATE_REASONING_DEVELOPER}}"\n')):
        for value in REASONING_VALUES:
            render_one(run, home, card, {"DELEGATE_REASONING_DEVELOPER": value, "DELEGATE_MODEL_DEVELOPER": "m"}, None, None,
                       {"DELEGATE_MODEL_DEVELOPER": harness, "DELEGATE_REASONING_DEVELOPER": harness}, card_path, True)
    os.chdir(tmp)
    source = Path("card.md")
    for text in (CLAUDE_CARD, OPENCODE_PM, f"# /pm-x {{{{PROJECT_NAME}}}}\n{DETAIL_LINK}\n", DEV_DELEGATE_TEXT, "x\r\ny\rz\n"):
        source.write_bytes(text.encode("utf-8"))
        for conf in CONFS[:4]:
            for notation, flat, codex_op in ((None, None, None), (("opencode",), "pm-x", None), (("codex",), None, "pm-dev-delegate")):
                for card_path in (".claude/agents/developer.md", None):
                    result = call(update_render._render_text, home, source, conf, notation, flat, codex_op, card_path,
                                  skill_names=SKILLS, check_reasoning=True)
                    run.add("render", ["render_text", text, pairs(conf), list(notation) if notation else None, flat, codex_op,
                                       card_path, list(SKILLS)], result)
    source.unlink()


def conf_rows(run):
    for conf in CONFS:
        operational, empty_keys = update_render._operational_from_local_conf(conf)
        run.add("conf", ["operational_from_local_conf", pairs(conf)], [pairs(operational), empty_keys])
        run.add("conf", ["delegate_harness_from_local_conf", pairs(conf)], pairs(update_render._delegate_harness_from_local_conf(conf)))


def minimal_rows(run):
    for rel in FLAT_RELS:
        run.add("minimal", ["flat_command_skill_name", rel], update_render._flat_command_skill_name(rel))
    for text in FLAT_TEXTS:
        for skill in ("pm-x", "a'b"):
            run.add("minimal", ["render_flat_command_reference", text, skill], call(update_render._render_flat_command_reference, text, skill))
    for rel in CODEX_RELS:
        run.add("minimal", ["codex_operational_skill_name", rel], update_render._codex_operational_skill_name(rel))
    for skill, text in CODEX_CASES:
        run.add("minimal", ["render_codex_operational_detail", text, skill], call(update_render._render_codex_operational_detail, text, skill))


def write_manifest(tmp, name, text):
    path = Path(tmp) / "templates" / name / ".project_manager" / "engine.manifest"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode("utf-8"))
    return path


def manifest_rows(run, tmp):
    paths = {name: write_manifest(tmp, name, text) for name, text in MANIFEST_TEXTS.items()}
    for name, text in MANIFEST_TEXTS.items():
        run.add("manifest", ["parse_manifest_text", text], [entry_json(entry) for entry in manifest_store.read_manifest(paths[name])])
    for order in MERGE_ORDERS:
        texts = [[name, MANIFEST_TEXTS[name]] for name in order]
        try:
            merged = manifest_store.merge_manifest_sources([paths[name] for name in order])
            result = {"entries": [entry_json(entry) for entry in merged["entries"]], "text": merged["text"],
                      "conflicts": merged["conflicts"]}
        except ValueError as exc:
            result = raised(exc)
        run.add("manifest", ["merge_manifest_texts", texts], result)
        contexts = manifest_store._entry_notation_templates_from_manifests([paths[name] for name in order], Path(tmp))
        run.add("manifest", ["notation_template_map", texts], sorted([rel, list(names)] for rel, names in contexts.items()))
    for line in ENTRY_LINES:
        entry = manifest_rules._parse_manifest_line(line)
        run.add("manifest", ["manifest_entry_line", entry_json(entry)], manifest_rules._manifest_entry_line(entry))
        run.add("manifest", ["manifest_marker_key", entry_json(entry)], list(manifest_rules._manifest_marker_key(entry)))
    for text in BLOCK_TEXTS:
        run.add("manifest", ["extract_added_harness_block", text], manifest_rules._extract_added_harness_manifest_block(text))
        run.add("manifest", ["strip_added_harness_block", text], manifest_rules._strip_added_harness_manifest_block(text))
    for text in CORE_TEXTS + BLOCK_TEXTS:
        run.add("manifest", ["core_manifest_paths", text], sorted(manifest_rules._core_manifest_paths(text)))
    for text in CORE_DIFFERENT:
        manifest_rules._core_manifest_paths(text)  # 설계 D8: Rust 는 줄 해석 규칙으로 읽는다(자료에 싣지 않음).
        run.python_only += 1
    for path, owners in OWNED_CASES:
        run.add("manifest", ["path_owned_by", path, owners], manifest_rules._path_owned_by(path, owners))
    plain_dest = Path(tmp) / "dest-plain"
    board_dest = Path(tmp) / "dest-board"
    plain_dest.mkdir()
    (board_dest / ".project_manager" / "board" / "tickets").mkdir(parents=True)
    for board_separated, dest in ((False, plain_dest), (True, board_dest)):
        for rel in DEST_RELS:
            run.add("manifest", ["dest_relpath_for", rel, board_separated], manifest_store._dest_relpath_for(rel, dest))
        for manifest in OWNER_MANIFESTS:
            for rel in OWNER_RELS:
                run.add("manifest", ["manifest_owner_index", manifest, rel, board_separated],
                        manifest_store._manifest_owner_index(manifest, rel, dest))


def harness_rows(run):
    for value in HARNESS_VALUES:
        result = call(install_rules.parse_harness_selection, value)
        run.add("harness", ["parse_harness_selection", value], list(result) if isinstance(result, tuple) else result)


def lite_rows(run, tmp):
    root = Path(tmp) / "lite"
    saved = install_source._shippable_template_files
    try:
        for rels in LITE_SETS:
            install_source._shippable_template_files = lambda template_root, rels=rels: [template_root / rel for rel in rels]
            for weight in install_rules.WEIGHT_CHOICES:
                got = [[dest.as_posix(), path.relative_to(root).as_posix()]
                       for dest, path in install_source._iter_source_files(root, weight)]
                run.add("lite", ["lite_selection", rels, weight], got)
    finally:
        install_source._shippable_template_files = saved


def run_all():
    run = Run()
    saved_contract = contract.reasoning_allowed
    contract.reasoning_allowed = opencode_listing_forbidden(saved_contract)
    cwd = os.getcwd()
    try:
        with tempfile.TemporaryDirectory(prefix="pm-shipcore-rules-") as tmp:
            home = types.SimpleNamespace(root=Path(tmp))
            constant_rows(run)
            card_rows(run)
            neutralize_rows(run)
            fill_rows(run)
            render_rows(run, home, tmp)
            os.chdir(cwd)
            conf_rows(run)
            minimal_rows(run)
            manifest_rows(run, tmp)
            harness_rows(run)
            lite_rows(run, tmp)
    finally:
        os.chdir(cwd)
        contract.reasoning_allowed = saved_contract
    return run


TARGETS = [
    render_rules._harness_conf_key, render_rules._delegate_todo_placeholder, render_rules.card_harness_from_path,
    render_rules._card_adapter_dir, render_rules.unused_delegate_profiles, render_rules._local_conf_key,
    render_rules._delegate_model_todo_tail, render_rules._delegate_unused_profile_tail, render_rules._model_todo_tail,
    render_rules.neutralize_model_todo, render_rules._comment_out_model_line, render_rules.neutralize_delegate_model_todo,
    render_rules._fill_operational, render_rules._assert_no_leak,
    adapter_render._check_card_reasoning_values, adapter_render.render_adapter,
    update_render._local_conf_operational_map, update_render._delegate_harness_from_local_conf,
    update_render._operational_from_local_conf, update_render._render_text, update_render._flat_command_skill_name,
    update_render._render_flat_command_reference, update_render._codex_operational_skill_name, update_render._replace_exactly_once,
    update_render._render_codex_operational_detail,
    install_rules.parse_harness_selection, install_source._full_relpath_for_lite,
    manifest_store.merge_manifest_sources, manifest_store._entry_notation_templates_from_manifests,
    manifest_store._dest_relpath_for, manifest_store._manifest_owner_index,
    manifest_rules._manifest_entry_line, manifest_rules._manifest_marker_key,
    manifest_rules._extract_added_harness_manifest_block, manifest_rules._strip_added_harness_manifest_block,
    manifest_rules._core_manifest_paths, manifest_rules._path_owned_by,
]
# 옮기지 않는 갈래(설계 표 2.5): 문자열 형 확인(C4), 옛 별칭 갈래와 빈 선택 오류(C1), 판 이름을 부모 폴더 이름으로 대신함·판이
# 아닌 manifest 건너뜀·manifest 읽기 실패를 RuntimeError 로(U1-A, 판 이름이 입력이고 넣은 글은 읽기 실패가 없다).
NOT_PORTED = {
    "parse_harness_selection": {115, 116, 135, 136, 137, 138, 139, 140, 141, 142, 143, 146, 147},
    "merge_manifest_sources": {82, 84, 85},
    "_entry_notation_templates_from_manifests": {368, 369, 370, 372, 373, 374, 375, 376},
}


def code_lines(code):
    lines = {line for _, _, line in code.co_lines() if line is not None and line != code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_lines"):
            lines |= code_lines(const)
    return lines


def traced(run):
    files = {Path(func.__code__.co_filename).resolve() for func in TARGETS}
    seen = set()

    def tracer(frame, event, _arg):
        if Path(frame.f_code.co_filename).resolve() in files:
            if event == "line":
                seen.add((Path(frame.f_code.co_filename).resolve(), frame.f_lineno))
            return tracer
        return None

    sys.settrace(tracer)
    try:
        result = run()
    finally:
        sys.settrace(None)
    missed = {}
    for func in TARGETS:
        path = Path(func.__code__.co_filename).resolve()
        skip = NOT_PORTED.get(func.__name__, set())
        missed[func.__qualname__] = sorted(line for line in code_lines(func.__code__) if (path, line) not in seen and line not in skip)
    return result, missed


def dumps(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


run, missed = traced(run_all)
lines = [f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}" for group, args, result in run.rows]
data = ("\n".join(lines) + "\n").encode("utf-8")
empty = [group for group in GROUPS if not any(row[0] == group for row in run.rows)]
print("cases", len(run.rows))
for group in GROUPS:
    print(f"  {group} {sum(1 for row in run.rows if row[0] == group)}")
print("다른 동작으로 뺀 입력", run.python_only)
for name, numbers in missed.items():
    print(f"  지나지 않은 줄 {name}: {numbers}" if numbers else f"  {name}: 0")
total = sum(len(numbers) for numbers in missed.values())
print("지나지 않은 줄 합계", total)
if arguments.check:
    same = arguments.out.is_file() and arguments.out.read_bytes() == data
    print("저장소 자료와 같음" if same else f"저장소 자료와 다름: {arguments.out}")
    if not same:
        sys.exit(1)
else:
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_bytes(data)
if empty or total:
    sys.exit(f"자료에 0건인 묶음: {', '.join(empty) or '없음'} / 지나지 않은 줄 {total}")
