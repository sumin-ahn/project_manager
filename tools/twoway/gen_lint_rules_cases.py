"""lint 순수 규칙(의존 그래프, 링크 조각과 모으기, ADR·scope·status 판정, 위임 모델, 설정 주석, 호출 표기 렌더, 등록부 중복,
Codex 관측 짝 맞추기, `cmd_lint` 출력)을 입력마다 돌린 결과를 hex 로 적는다 (Rust `pm-core` 대조 입력).

사용: python3 -B tools/twoway/gen_lint_rules_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/lint_rules_cases.hex` 다.

한 줄은 `묶음 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력과 결과는 JSON 이다. 머리말 값은 YAML 글로 적어 두 판이 각자 읽는다.
파일을 읽는 Python 함수는 그 자리(`_all_tickets`, 대상 파일 목록과 읽기, 폴더 열거)를 입력 값으로 바꿔 끼워 순수 판정만
돌린다. 파이썬이 예외로 끝나면 `{"raise": 예외 이름, "message": 글}` 이다. 끝에 대상 함수마다 지나지 않은 줄 수를 찍고,
합계가 0 이 아니면 종료 코드 1 이다(옮기지 않는 줄은 `NOT_PORTED` 에 까닭과 함께 적는다).
"""
import argparse
import contextlib
import io
import json
import sys
from pathlib import Path, PurePosixPath
from types import SimpleNamespace

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "lint_rules_cases.hex"

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
sys.path.insert(0, str(arguments.engine))
import yaml  # noqa: E402
from pm_engine.app import areas_lint, conf_lint, ticket_lint, wiki_lint, wikilink_lint  # noqa: E402
from pm_engine.cli import board_lint  # noqa: E402
from pm_engine.domain import model_lint, render_rules  # noqa: E402
from pm_engine.infra import codex_observation  # noqa: E402

# 고정 스킬 카드 이름(실제 저장소의 카드 목록에 기대지 않는다).
SKILLS = ["pm-adr", "pm-bootstrap", "pm-cluster-claim", "pm-handoff", "spike-new", "pm", "pm-x", "pm x"]


def finding_list(issues):
    """finding 의 출력 글(`board lint` 가 f-string 으로 찍는 `str()` 값)."""
    return [[str(part) for part in issue] for issue in issues]


@contextlib.contextmanager
def patched(*replacements):
    """(객체, 속성, 값) 들을 바꿔 끼우고 끝나면 되돌린다."""
    saved = [(owner, name, getattr(owner, name)) for owner, name, _ in replacements]
    try:
        for owner, name, value in replacements:
            setattr(owner, name, value)
        yield
    finally:
        for owner, name, value in reversed(saved):
            setattr(owner, name, value)


def raised(exc):
    return {"raise": type(exc).__name__, "message": str(exc)}


class FakeDir:
    """`is_dir()`·`glob()`·`/` 만 쓰는 폴더 — 이름은 PurePosixPath(정렬·stem 이 OS 와 무관)."""

    def __init__(self, names, exists=True, present=()):
        self.names = list(names)
        self.exists_flag = exists
        self.present = set(present)

    def is_dir(self):
        return self.exists_flag

    def glob(self, _pattern):
        return [PurePosixPath(name) for name in self.names]

    def __truediv__(self, name):
        return SimpleNamespace(exists=lambda: name in self.present)


# ── 입력 ─────────────────────────────────────────────────────────────────

DEPENDENCY_CASES = [
    ["{id: T-1, depends_on: [T-1], blocks: [T-1]}"],
    ["{id: T-1, depends_on: [T-9], blocks: [T-8]}", "{id: T-2}"],
    ["{id: T-1, blocks: [T-2]}", "{id: T-2}"],
    ["{id: T-1, blocks: [T-2]}", "{id: T-2, depends_on: [T-1]}"],
    ["{id: T-1, depends_on: [T-2]}", "{id: T-2, depends_on: [T-1]}"],
    ["{id: T-1, depends_on: [T-2]}", "{id: T-2, depends_on: [T-3]}", "{id: T-3, depends_on: [T-1, T-2]}"],
    ["{id: T-1, depends_on: [T-2, T-3]}", "{id: T-2, depends_on: [T-1]}", "{id: T-3, depends_on: [T-1]}"],
    ["{id: T-1, depends_on: T-2}", "{id: T-2}"],
    ["{id: T-1, depends_on: {T-2: x}}", "{id: T-2}"],
    ["{id: T-1, depends_on: 5}"],
    ["{id: T-1, blocks: 2.5}"],
    ["{id: T-1, depends_on: [[T-2]]}", "{id: T-2}"],
    ["{id: [a]}"],
    ["{id: 1, depends_on: [1.0]}", "{id: 1.0, blocks: [true]}"],
    ["{id: 1, depends_on: [2]}", "{id: 2, depends_on: [1]}"],
    ["{id: T-1, depends_on: [2]}", "{id: 2, depends_on: [T-1]}"],
    ["{id: T-1, depends_on: [~, '', 0]}", "{id: ~}"],
    ["{id: T-1, title: a}", "{id: T-1, depends_on: [T-9]}"],
    ["{id: T-1, depends_on: [T-2], blocks: [T-3]}", "{id: T-2, blocks: [T-1]}", "{id: T-3}"],
    ["{id: 2026-01-01, depends_on: [2026-01-01]}"],
    ["{id: T-1, depends_on: [], blocks: ~}"],
]

CYCLE_GRAPHS = [
    [["A", ["B"]], ["B", ["A"]]],
    [["A", ["B"]], ["B", ["C"]], ["C", ["A"]]],
    [["A", ["B", "C"]], ["B", ["A"]], ["C", ["A"]]],
    [["A", ["B"]], ["B", ["C"]], ["C", ["B"]]],
    [["A", []], ["B", []]],
    [["A", ["B"]], ["B", ["A", "C"]], ["C", ["A", "B"]]],
    [["X", ["Y"]], ["Y", ["Z"]], ["Z", ["X", "Y"]], ["W", ["X"]]],
]

CLAIM_RESIDUE_CASES = [
    "{id: T-1, claimed_by: a@b/main}",
    "{id: T-1, claimed_at: '2026-01-01T00:00:00+00:00'}",
    "{id: T-1, claimed_rev: abc}",
    "{id: T-1, claimed_by: a, claimed_at: 2026-01-01, claimed_rev: 1}",
    "{id: T-1, claimed_by: ~, claimed_at: '', claimed_rev: ~}",
    "{claimed_by: x}",
    "{id: ~, claimed_by: x}",
    "{id: 7, claimed_by: [a]}",
]

LEGACY_BODIES = [
    "<!-- pm-ticket-section:start role=developer -->\nx\n",
    "<!-- pm-ticket-seal role=developer -->\n",
    "text `<!-- pm-ticket-section:start -->` inline\n",
    "  <!-- pm-ticket-section:start -->\n",
    "> <!-- pm-ticket-seal -->\n",
    "```\n<!-- pm-ticket-section:start -->\n```\n",
    "~~~\n<!-- pm-ticket-section:start -->\n~~~\n",
    "  ```md\n<!-- pm-ticket-seal x -->\n  ```\n<!-- pm-ticket-section:end -->\n",
    "```\nunclosed\n<!-- pm-ticket-section:x -->\n",
    "a\r\n<!-- pm-ticket-seal\r\n",
    "a\x0b<!-- pm-ticket-seal\n",
    "",
]

LINK_TEXTS = [
    "see [[ADR-0001]] and [[T-0001|별칭]] and [[ idea-7 ]] [[free word]]",
    "`[[ADR-0002]]` and\n```\n[[ADR-0003]]\n```\n[[ADR-0004]]",
    "[a](../decisions/0001-x.md) [b](<tickets/open/T-1-a.md> \"t\") [c](ideas/killed/0002-y.md 'q') [d](x.md (p))",
    "[e](https://h/decisions/0001-x.md) [f](//h/decisions/0002.md) [g](decisions/0003-z.md#sec) [h](decisions/0004.md?q=1)",
    "[[0001-slug]] [[0002]] [[0003-한글|표시]] [[12-a|b]] [[x0001]]",
    "[[ADR-١]] [[T-PAY-001]] [[T-]] [[idea-]]",
    "[x](mydecisions/0001.md) [y](decisions/sub/0001.md) [z](tickets/archive/T-1.md) [w](decisions/README.md)",
    "[[ADR-1|]] [[|x]] [[ADR-0001|a|b]] [[a\nb]]",
]

WIKILINK_CASES = [
    {"files": [["wiki/a.md", "[[ADR-0001]] [[ADR-0009]] [[T-0002]] [[idea-0003]] [[idea-4]]"]],
     "tickets": ["T-0001"], "adrs": ["1"], "ideas": ["3"]},
    {"files": [["wiki/a.md", "[[ADR-0009]]"], ["wiki/b/c.md", "[[ADR-0009]] [[ADR-9]]"],
               ["wiki/d/e.md", "[[ADR-0009]]"], ["CLAUDE.md", "[[ADR-0009]]"], ["README.md", "[[ADR-0009]]"]],
     "tickets": [], "adrs": [], "ideas": []},
    {"files": [[".claude/agents/x.md", "[[ADR-0009]] [[T-0009]] [[idea-0009]]"],
               [".opencode/command/y.md", "[[ADR-0009]]"]],
     "tickets": [], "adrs": [], "ideas": []},
    {"files": [[".claude/skills/s/SKILL.md", "[[ADR-0009]]"], ["wiki/z.md", "[[ADR-0009]]"]],
     "tickets": [], "adrs": [], "ideas": []},
    {"files": [[".opencode\\agents\\w.md", "[[idea-0042]]"], ["wiki/gone.md", {"absent": True}]],
     "tickets": [], "adrs": [], "ideas": []},
    {"files": [["wiki/t.md", "[[T-PAY-001]] [[T-pay-002]] [[T-0001-slug]]"]],
     "tickets": ["T-PAY-001"], "adrs": [], "ideas": []},
    # 접두 티켓 ID 꼴(숫자 섞인 접두, 하이픈 둘, 소문자 접두)의 실재(통과)와 부재(차단).
    {"files": [["wiki/p.md", "[[T-service-a-001]] [[T-P0-001]] [[T-finance-011]] [[T-nope-999]]"]],
     "tickets": ["T-service-a-001", "T-P0-001", "T-finance-011"], "adrs": [], "ideas": []},
]

UNSTABLE_CASES = [
    {"files": [["wiki/n.md", "[t](../../decisions/0006-other.md) [u](decisions/0006-real.md) [[0006-real]] [[0007]]"]],
     "adrs": ["6"], "ideas": ["7"], "decisions": ["0006-real.md"], "tickets_exist": [], "ideas_exist": []},
    {"files": [["wiki/raw/s.md", "[t](decisions/0001-a.md) [u](decisions/0002-b.md) [[0001-a]]"],
               ["wiki/x.md", "[u](decisions/0002-b.md)"]],
     "adrs": ["1"], "ideas": [], "decisions": ["0001-a.md"], "tickets_exist": [], "ideas_exist": []},
    {"files": [["wiki/t.md", "[a](tickets/open/T-0001-a.md) [b](tickets/discarded/T-0002-b.md) [c](tickets/done/x.md)"
                             " [d](ideas/open/0003-i.md) [e](ideas/promoted/0004-j.md) [f](ideas/open/x.md)"
                             " [g](decisions/README.md)"]],
     "adrs": [], "ideas": ["3"], "decisions": [], "tickets_exist": ["T-0001-a.md"], "ideas_exist": ["0003-i.md"]},
    {"files": [["wiki/a.md", "[[0001-x|y]] [[0001-x]] [[0001-x|z]]"], ["wiki/b/c.md", "[[0001-x]]"],
               ["wiki/d/e.md", "[[0001-x]]"], ["wiki/f/g.md", "[[0001-x]]"], ["wiki/h.md", {"absent": True}]],
     "adrs": ["1"], "ideas": [], "decisions": [], "tickets_exist": [], "ideas_exist": []},
    {"files": [["wiki/q.md", "`[x](decisions/0001.md)` [y](https://e/decisions/0001.md) [[0005-zz]] [o](other.md)"]],
     "adrs": [], "ideas": [], "decisions": [], "tickets_exist": [], "ideas_exist": []},
    # 상태 폴더 다섯 모두의 실재 링크(권고)와 부재 링크(차단), `../` 로 시작하는 discarded 링크, 산문 경로 언급(링크 아님).
    {"files": [["wiki/s.md", "".join(f"[a](tickets/{status}/T-0100-{status}-real.md) [b](tickets/{status}/T-0900-ghost.md) "
                                     for status in ("open", "claimed", "blocked", "done", "discarded"))
                + "[c](../tickets/discarded/T-0101-merged-away.md) [d](../tickets/discarded/T-0901-never-existed.md)\n"
                "edit the file at decisions/0006-opencode-adapter-target.md by hand."]],
     "adrs": [], "ideas": [], "decisions": [], "ideas_exist": [],
     "tickets_exist": [f"T-0100-{status}-real.md" for status in ("open", "claimed", "blocked", "done", "discarded")]
     + ["T-0101-merged-away.md"]},
]

STATUS_TEXTS = [
    {"rows": 31}, {"rows": 30}, {"rows": 0, "text": "| a | ✅ |\n|✅|x| ✅ |\n"}, {"absent": True},
    {"rows": 0, "text": "".join("| x | ✅ | y | ✅ |\n" for _ in range(31))},
    {"rows": 0, "text": "".join("| | m | ✅ |\r\n" for _ in range(31))},
]

ID_LIST_VALUES = ["~", "[ADR-1, ' ADR-2 ', '']", "ADR-1, ADR-2", "ADR-1 ADR-2,,ADR-3", "''", "5", "[1, ~]",
                  "{a: 1}", "'  '", "true"]
AUTHOR_VALUES = ["a@b/main", "a/b/c", "/slot", "user/", "noslash", "''", "~", "' u / s '", "[a, b]", "0", "1/2",
                 "{a: b}"]

ADR_CASES = [
    [["0001-a.md", "{status: amended, amended_by: [ADR-0002]}"], ["0002-b.md", "{amends: [ADR-0001]}"]],
    [["0001-a.md", "{status: accepted}"], ["0002-b.md", "{amends: ADR-0001}"]],
    [["0002-b.md", "{supersedes: ADR-0009, amends: 'T-1, ADR-0001'}"]],
    [["0001-a.md", "{status: amended}"], ["0002-b.md", "{status: superseded}"]],
    [["0001-a.md", "{status: superseded, superseded_by: ADR-0002}"], ["0002-b.md", "{supersedes: [ADR-0001]}"]],
    [["0001-a.md", "{status: superseded, superseded_by: ADR-0002, amended_by: ADR-0003}"],
     ["0002-b.md", "{supersedes: ADR-0001}"], ["0003-c.md", "{amends: ADR-0001}"]],
    [["0001-a.md", "{refines: ADR-0009}"]],
    [["0001-a.md", "~"], ["0002-b.md", "{amends: ADR-0001}"]],
    [["0001-a.md", "{status: x}"], ["0001-dup.md", "{status: amended, amended_by: ADR-0002}"],
     ["0002-b.md", "{amends: ADR-0001}"]],
    [["0001-a.md", {"error": True}], ["0002.md", "{author: a/b}"], ["10-x.y.md", "{author: ''}"]],
    {"absent": True},
    [["0001-a.md", "{author: a@b/main}"], ["0002-b.md", "{author: nope}"], ["0003-c.md", "{author: ' '}"],
     ["0004-d.md", "{}"], ["0005-e.md", "{author: [x]}"], ["0006-f.md", "{author: 12}"]],
]

SCOPE_CASES = [
    {"docs": [["0001-a.md", "{family_scope: shared}"], ["0002-b.md", "{title: x}"], ["0003-c.md", "{family_scope: ''}"],
              ["0004-d.md", "{family_scope: 'bad scope'}"], ["0005-e.md", "{family_scope: [a]}"],
              ["0006-f.md", "{family_scope: PAY}"], ["0007-g.md", "{family_scope: 12}"], ["0008-h.md", "[a]"],
              ["0009-i.md", {"error": True}], ["0010-j.md", "{family_scope: ~}"], ["0011-k.md", "{family_scope: ' X '}"]],
     "specs": [["s.md", "{family_scope: 'a/b'}"]], "known": ["PAY", "ZZ"]},
    {"docs": [["0001-a.md", "{family_scope: unknown}"], ["0002-b.md", "{family_scope: \"x\\n\"}"]],
     "specs": None, "known": []},
    {"docs": None, "specs": [["t.md", "{family_scope: Q}"]], "known": ["P"]},
]

SAME_MODEL_CASES = [
    {"delegate.developer.harness": "codex", "delegate.developer.model": "gpt-x",
     "delegate.code-reviewer.harness": "claude", "delegate.code-reviewer.model": "gpt-x"},
    {"delegate.developer.model": "gpt-x", "delegate.code-reviewer.model": "opus"},
    {"delegate.developer.model": "shared-m", "delegate.code-reviewer.harness": "opencode",
     "delegate.code-reviewer.model": "shared-m"},
    {"delegate.developer.model": "gpt-5.6-terra", "delegate.code-reviewer.model": "ollama/glm",
     "delegate.model_alias.base": "gpt-5.6-terra, ollama/glm"},
    {"delegate.developer.model": "gpt-5.6-terra", "delegate.code-reviewer.model": "opus",
     "delegate.model_alias.a": "gpt-5.6-terra", "delegate.model_alias.b": "opus"},
    {"delegate.developer.model": "model-M", "delegate.code-reviewer.model": "model-N",
     "delegate.model_alias.a": "model-M, other-X", "delegate.model_alias.b": "model-M, model-N"},
    {"delegate.developer.model": "model-M", "delegate.code-reviewer.model": "model-N",
     "delegate.model_alias.a": "model-M, other-X", "delegate.model_alias.b": "model-M, other-Y",
     "delegate.model_alias.c": "model-N"},
    {"delegate.developer.model": "gpt-x"},
    {"delegate.code-reviewer.model": "opus"},
    {"delegate.developer.model": "normal-m", "delegate.code-reviewer.model": "hard-m",
     "delegate.developer.hard.harness": "codex", "delegate.developer.hard.model": "hard-m"},
    {},
    {"delegate.developer.model": " m ", "delegate.code-reviewer.model": "m", "delegate.developer.hard.model": "  ",
     "delegate.model_alias.": "m, n", "delegate.model_alias. x ": " ,m\tn  "},
]

RESTATED_TEXTS = [
    "# upstream.rev=abc 이전 값\nupstream.rev=def\n",
    "## a = b c\n#x\n# 설명만\n#=v\n  #  k=  \n",
    "# a=1\r\n# b=2\x1c# c=3\n",
]

DRIFT_CASES = [
    {"conf": [["upstream.path", "/u"], ["upstream.rev", "a" * 40], ["upstream.seen_rev", "b" * 40]]},
    {"conf": [["upstream.path", "/u"], ["upstream.rev", "abc"], ["upstream.seen_rev", "abc"]]},
    {"conf": [["upstream.rev", "abc"], ["upstream.seen_rev", "def"]]},
    {"conf": [["upstream.path", " "], ["upstream.rev", "abc"]]},
    {"conf": [["upstream.path", "/u"], ["upstream.seen_rev", "abc"]]},
    {"conf": [["upstream.path", "/u"], ["upstream.rev", "0123456789abcdef"], ["upstream.seen_rev", "  "]]},
    {"conf": []},
    {"read": "absent"},
    {"read": "unreadable"},
    {"conf": [["upstream.path", "https://h/r.git"], ["upstream.rev", "한글리비전값열두글자넘는값"], ["upstream.seen_rev", "x"]]},
]

TOKEN_TEXTS = ["{{A}} {{B_C}} {{A}} {{a}} {{ A }} {{}} {{A1}} {{{X}}}", "", "{{Z}}\n{{Y}}"]

RENDER_CASES = [
    ["`/pm-bootstrap --task main` .claude/skills/pm-bootstrap/SKILL.md codex example `$pm-handoff` "
     "python3 .project_manager/tools/pm_update.py\n", ["claude_code"]],
    ["`/pm-bootstrap --task main` .claude/skills/pm-bootstrap/SKILL.md codex example `$pm-handoff` "
     "python3 .project_manager/tools/pm_update.py\n", ["codex"]],
    ["`/pm-bootstrap --task main` .claude/skills/pm-bootstrap/SKILL.md codex example `$pm-handoff` "
     "python3 .project_manager/tools/pm_update.py\n", ["opencode"]],
    ["`$pm-bootstrap --task main` .claude/skills/pm-bootstrap/SKILL.md codex example `$pm-handoff` "
     "python3 .project_manager/tools/pm_update.py\n", ["codex"]],
    ["run `/pm-bootstrap --task main`\n", ["codex", "opencode"]],
    ["run `$pm-bootstrap --task main`(codex) / `/pm-bootstrap --task main`(opencode)\n", ["codex", "opencode"]],
    ["run `/pm-bootstrap --task main`\n", ["claude_code", "codex", "opencode"]],
    ["run `$pm-bootstrap --task main`(codex) / `/pm-bootstrap --task main`(opencode)\n",
     ["claude_code", "codex", "opencode"]],
    ["/pm-bootstrap.md", ["codex"]], ["/pm-bootstrap/path", ["codex"]], ["/pm-bootstrap-extra", ["codex"]],
    ["prefix-/pm-bootstrap", ["codex"]], [".claude/skills/pm-bootstrap/SKILL.md", ["codex"]],
    ["`/pm-handoff`.", ["codex"]], ["`/pm-cluster-claim ISSUE-1234`.", ["codex"]], ["`/pm-handoff.`", ["codex"]],
    ["/pm-handoff.", ["codex"]],
    ["/pm-bootstrap\n", ["fourth"]], [".claude/skills/pm-bootstrap/SKILL.md and `$pm-bootstrap`\n", ["fourth"]],
    ["/pm-bootstrap\n", ["codex", "fourth"], "a/b.md"], ["/pm-bootstrap\n", []],
    ["run `/spike-new topic`\n", ["codex"]],
    ["https://x.dev/a?p=/pm-handoff", ["codex"]], ["실행/pm-handoff", ["codex"]], ["[x](/pm-handoff)", ["codex"]],
    ["`/pm-bootstrap`", ["codex"], None, []], ["옵션은 a / b 로 구분한다\n", ["codex"], None, []],
    ["`/pm-bootstrap` 와 `$pm-handoff` 와 a / b\n", ["claude_code", "codex"], None, []],
    ["/pm /pm-x /pm-y `/pm-x a b` `/pm\tc` `/pm\n` `/pm-x` x", ["codex"]],
    ["use $pm-x and `$pm` then `$pm-x a`(claude) and $pm.x", ["claude_code", "codex"]],
    ["`/pm-x`(codex) / `$pm-x`(claude·opencode) / `/pm-x`(opencode) tail", ["codex", "opencode"]],
    ["`/pm a`(codex) / `$pm b`(opencode)", ["codex", "opencode"]],
    ["`/pm`(codex·nope) /pm", ["codex"]], ["=/pm >/pm -/pm `/pm`(claude)", ["codex"]],
    ["(/pm) ](/pm) é/pm /pm가 /pm_ /pm.a /pm.", ["codex"]],
    ["$pm-x `x`(codex) $pm `y\n`(codex)", ["codex", "claude_code"]],
    ["/pm-bootstrap", ["codex", "codex"]], [" / /pm x$\nxpm\nay", ["codex", "opencode"]],
    ["run /pm x then /pm", ["claude_code", "codex", "opencode"]], ["`/pm-x` `/pm-x`(codex) / `$pm-x`(opencode)", ["opencode", "codex"]],
]

DUPLICATE_REPO_CASES = [
    [{"repo": "a"}, {"repo": "b"}, {"repo": "a"}, {"repo": ""}, {"repo": ""}, {"prefix": "x"}],
    [{"repo": "z"}, {"repo": "z"}, {"repo": "z"}, {"repo": "가"}, {"repo": "가"}, {"repo": "B"}, {"repo": "B"}],
    [],
]

CODEX_CASES = [
    {"files": ['{"hook_event_name":"PreToolUse","status":"decision_allow","session_id":"s"}\n'
               '{"hook_event_name":"SubagentStart","session_id":"s","turn_id":"t","agent_id":"a"}\n'
               '{"hook_event_name":"SubagentStart","session_id":"s","turn_id":"t2","agent_id":"a2"}\n']},
    {"files": ['{"hook_event_name":"SubagentStart","session_id":"s","turn_id":"t","agent_id":"a"}\n'
               '{"hook_event_name":"SubagentStart","session_id":"s","turn_id":"t","agent_id":"a"}\n'
               '{"hook_event_name":"SubagentStart","session_id":" ","turn_id":"t","agent_id":"a"}\n'
               '{"hook_event_name":"SubagentStart","session_id":5,"turn_id":"t"}\n'
               'not json\n[1]\n\n{"hook_event_name":"PreToolUse","status":"decision_allow","session_id":7}\n'
               '{"hook_event_name":"PreToolUse","status":"deny","session_id":"s"}\n',
               {"undecodable": True},
               '{"hook_event_name":"PreToolUse","status":"decision_allow","session_id":" s "}\r\n'
               '{"hook_event_name":"SubagentStart","session_id":"s","turn_id":"u","agent_id":"b"}\n'
               '{"hook_event_name":"SubagentStart","session_id":"x","turn_id":"1","agent_id":"2"}\n'
               '{"hook_event_name":"SubagentStart","session_id":"y","turn_id":"1","agent_id":"2"}\n'
               '{"hook_event_name":"SubagentStart","session_id":"z","turn_id":"1","agent_id":"2", "x": [1.5, true]}\n']},
    {"files": [], "via_path": True},
    {"files": ['{"hook_event_name":"SubagentStart","session_id":"","turn_id":"","agent_id":""}\n'], "locked": True},
]

REPORT_CASES = [
    [],
    [["T-1", "thin", "missing standard section: ## 목표"]],
    [["T-1", "design-pending", "d"], ["status.md", "status-done-accum", "s"]],
    [["T-1", "design-pending", "d"], ["T-2", "placeholder", "p"], ["x", "dangling-wikilink-scaffold", "q"],
     ["y", "dangling-wikilink", "r"], ["z", "unknown-new-kind", "u"]],
]


# ── 실행 ─────────────────────────────────────────────────────────────────

def run_all():
    rows = []

    def row(group, args, func):
        try:
            result = func()
        except Exception as exc:  # noqa: BLE001 — 파이썬이 예외로 끝나는 자리를 그대로 적는다
            result = raised(exc)
        rows.append((group, args, result))

    rows.append(("advisory_kinds", [], sorted(board_lint._ADVISORY_LINT_KINDS)))
    rows.append(("entry_tables", [], [sorted(render_rules.SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR.items()),
                                       sorted(render_rules._HARNESS_LABEL_BY_TEMPLATE_DIR.items())]))
    for graph in CYCLE_GRAPHS:
        row("find_cycles", graph, lambda: ticket_lint._find_cycles({node: list(nbrs) for node, nbrs in graph}))
    for texts in DEPENDENCY_CASES:
        tickets = [("open", yaml.safe_load(text)) for text in texts]
        with patched((ticket_lint.ticket_store, "_all_tickets", lambda _home: tickets)):
            row("dependency_findings", texts, lambda: finding_list(ticket_lint.lint_dependencies(None)))
    for text in CLAIM_RESIDUE_CASES:
        tickets = [("open", yaml.safe_load(text)), ("claimed", yaml.safe_load(text))]
        with patched((ticket_lint.ticket_store, "_all_tickets", lambda _home: tickets)):
            row("claim_residue", text, lambda: finding_list(ticket_lint.lint_claim_identity(None)))
    for body in LEGACY_BODIES:
        row("legacy_markers", body, lambda: ticket_lint._has_legacy_growth_markers(body))
    for text in LINK_TEXTS:
        row("link_facts", text, lambda: link_facts(text))
    for name in ["0001-x.md", "x.md", "12", "007", "0", "٣-a.md", ""]:
        row("leading_num", name, lambda: wikilink_lint._leading_num(name))
    for src in [".claude/agents/a.md", ".claude\\skills\\b.md", ".opencode/command/c.md", "wiki/.claude/agents/x.md",
                ".claude/agentsx/a.md", ".opencode/agents/"]:
        row("is_scaffold_src", src, lambda: wikilink_lint._is_scaffold_src(src))
    for case in WIKILINK_CASES:
        row("wikilinks", case, lambda: finding_list(run_wikilinks(case)))
    for case in UNSTABLE_CASES:
        row("unstable_refs", case, lambda: finding_list(run_unstable(case)))
    for case in STATUS_TEXTS:
        row("status", case, lambda: finding_list(run_status(case)))
    for text in ID_LIST_VALUES:
        row("as_id_list", text, lambda: wiki_lint._as_id_list(yaml.safe_load(text)))
    for text in AUTHOR_VALUES:
        row("parse_adr_author", text, lambda: wiki_lint._parse_adr_author(yaml.safe_load(text)))
    for case in ADR_CASES:
        row("adr_lifecycle", case, lambda: finding_list(run_adrs(case, wiki_lint.lint_adr_lifecycle)))
        row("adr_author", case, lambda: finding_list(run_adrs(case, wiki_lint.lint_adr_author)))
    for case in SCOPE_CASES:
        row("scope", case, lambda: finding_list(run_scopes(case)))
    for conf in SAME_MODEL_CASES:
        row("same_model", conf, lambda: [list(item) for item in model_lint.lint_same_model(conf)])
    for text in RESTATED_TEXTS:
        row("restated", text, lambda: [list(pair) for pair in conf_lint._restated_conf_comments(text)])
    for case in DRIFT_CASES:
        row("adapter_drift", case, lambda: finding_list(run_drift(case)))
    for text in TOKEN_TEXTS:
        row("render_tokens", text, lambda: sorted(set(wiki_render_tokens(text))))
    for case in RENDER_CASES:
        row("render", case, lambda: run_render(case))
    for areas in DUPLICATE_REPO_CASES:
        row("duplicate_repo", areas, lambda: finding_list(run_duplicates(areas)))
    for case in CODEX_CASES:
        row("codex", case, lambda: run_codex(case))
    for findings in REPORT_CASES:
        for blocking in (False, True):
            row("report", [findings, blocking], lambda: run_report(findings, blocking))
    return rows


def link_facts(text):
    prose = wikilink_lint.markdown_text._strip_code(text)
    names = [raw.strip() for raw in wikilink_lint._WIKILINK_RE.findall(prose)]
    targets = wikilink_lint._MD_LINK_TARGET_RE.findall(prose)
    nums = [[m.group(0)[2:-2].split("|", 1)[0], m.group(1).lstrip("0") or "0"]
            for m in wikilink_lint._NUM_LEAD_WIKILINK_RE.finditer(prose)]
    return [names, targets, nums]


def file_reader(files):
    texts = dict(files)

    def read(path, encoding=None):  # noqa: ARG001 — fs.read_text_shared 서명
        value = texts[path]
        if isinstance(value, dict):
            raise FileNotFoundError(2, "No such file or directory", path)
        return value
    return read


def run_wikilinks(case):
    targets = (set(case["tickets"]), set(case["adrs"]), set(case["ideas"]))
    with patched((wikilink_lint, "_resolve_wikilink_targets", lambda _home: targets),
                 (wikilink_lint, "_collect_wikilink_files", lambda _home: [src for src, _ in case["files"]]),
                 (wikilink_lint.fs, "read_text_shared", file_reader(case["files"])),
                 (wikilink_lint.pm_paths, "_rel_to_repo", lambda _home, path: path)):
        return wikilink_lint.lint_wikilinks(None)


def run_unstable(case):
    targets = (set(), set(case["adrs"]), set(case["ideas"]))
    decisions = FakeDir([], present=case["decisions"])
    with patched((wikilink_lint, "_resolve_wikilink_targets", lambda _home: targets),
                 (wikilink_lint, "_collect_wikilink_files", lambda _home: [src for src, _ in case["files"]]),
                 (wikilink_lint.fs, "read_text_shared", file_reader(case["files"])),
                 (wikilink_lint.pm_paths, "_rel_to_repo", lambda _home, path: path),
                 (wikilink_lint.pm_paths, "decisions_dir", lambda _home: decisions),
                 (wikilink_lint, "_find_ticket_file", lambda _home, name: name if name in case["tickets_exist"] else None),
                 (wikilink_lint, "_find_idea_file", lambda _home, name: name if name in case["ideas_exist"] else None)):
        return wikilink_lint.lint_unstable_refs(None)


def status_text(case):
    rows = "".join(f"| | mod{index} | f{index}.py | ✅ | done |\n" for index in range(case.get("rows", 0)))
    return case.get("text", "") + rows


def run_status(case):
    status = SimpleNamespace(exists=lambda: not case.get("absent"))
    with patched((wiki_lint.pm_paths, "status_file", lambda _home: status),
                 (wiki_lint.fs, "read_text_shared", lambda _path, encoding=None: status_text(case))):
        return wiki_lint.lint_status(None)


def front_matters(entries):
    """(이름, 머리말 YAML 또는 {"error": 참}) — load_ticket 바꿔 끼우기."""
    texts = dict(entries)

    def load(path):
        value = texts[path.name]
        if isinstance(value, dict):
            raise yaml.YAMLError("깨진 머리말")
        return yaml.safe_load(value), ""
    return load


def run_adrs(case, check):
    if isinstance(case, dict):
        decisions = FakeDir([], exists=False)
        entries = []
    else:
        decisions = FakeDir([name for name, _ in case])
        entries = case
    with patched((wiki_lint.pm_paths, "decisions_dir", lambda _home: decisions),
                 (wiki_lint.ticket_store, "load_ticket", front_matters(entries))):
        return check(None)


def run_scopes(case):
    dirs = [FakeDir([], exists=False) if entries is None else FakeDir([name for name, _ in entries])
            for entries in (case["docs"], case["specs"])]
    entries = (case["docs"] or []) + (case["specs"] or [])
    with patched((wiki_lint, "_scope_aware_dirs", lambda _home: tuple(dirs)),
                 (wiki_lint.areas_store, "registered_prefixes", lambda _home: set(case["known"])),
                 (wiki_lint.ticket_store, "load_ticket", front_matters(entries)),
                 (wiki_lint.pm_paths, "_rel_to_repo", lambda _home, path: str(path))):
        return wiki_lint.lint_scopes(None)


def run_drift(case):
    def read(_home):
        if case.get("read") == "absent":
            return None
        if case.get("read") == "unreadable":
            raise conf_lint.LocalConfUnreadable("x")
        return SimpleNamespace(values=dict(case["conf"]))
    with patched((conf_lint, "_lint_local_conf_read", read)):
        return conf_lint.lint_adapter_drift(None)


def wiki_render_tokens(text):
    from pm_engine.app import render_lint
    return render_lint._RENDER_TOKEN_RE.findall(text)


def run_render(case):
    text, dirs = case[0], case[1]
    source = case[2] if len(case) > 2 else None
    skills = case[3] if len(case) > 3 else SKILLS
    try:
        return render_rules.render_skill_entry_notation(text, tuple(dirs), skill_names=tuple(skills), source=source)
    except render_rules.RenderLeakError as exc:
        return raised(exc)


def run_duplicates(areas):
    with patched((areas_lint.areas_store, "_parse_areas", lambda _home: ([], areas)),
                 (areas_lint.pm_paths, "areas_file", lambda _home: "AREAS"),
                 (areas_lint.pm_paths, "_rel_to_repo", lambda _home, path: ".project_manager/areas.md")):
        return areas_lint.lint_areas_duplicate_repo(None)


class FakeLockPath:
    def __init__(self, present):
        self.present = present

    def is_file(self):
        return self.present


def run_codex(case):
    keys = [f"f{index}" for index in range(len(case["files"]))]
    texts = dict(zip(keys, case["files"]))

    def read(path, encoding=None):  # noqa: ARG001
        value = texts[path]
        if isinstance(value, dict):
            raise UnicodeDecodeError("utf-8", b"\xff", 0, 1, "invalid start byte")
        return value

    lock = FakeLockPath(case.get("locked", False))
    with patched((codex_observation, "_codex_audit_paths", lambda _target: keys),
                 (codex_observation, "_codex_audit_lock_path", lambda _target: lock),
                 (codex_observation.fs, "read_text_shared", read),
                 (codex_observation.fs, "exclusive_file_lock", lambda _path, mode=None: contextlib.nullcontext())):
        # 관측 파일을 직접 주는 갈래(위임 채널 가드가 쓴다)와 폴더를 주는 갈래(lint)의 판정은 같다.
        if case.get("via_path"):
            misses = codex_observation.scan_codex_observation_misses(None, observation_path="obs.jsonl")
        else:
            misses = codex_observation.scan_codex_observation_misses(None, state_dir=PurePosixPath("state"))
    with patched((ticket_lint.codex_observation, "scan_codex_observation_misses", lambda _home, state_dir: misses)):
        home = SimpleNamespace(local_dir=PurePosixPath("local"))
        return [misses, finding_list(ticket_lint.lint_codex_delegate_observations(home))]


def run_report(findings, blocking):
    out = io.StringIO()
    with patched((board_lint.ticket_lint, "lint_tickets", lambda _home: [tuple(item) for item in findings]),
                 (board_lint.lint_hooks, "_run_lint_hooks", lambda _home: []),
                 (board_lint.pre_push_hook, "_stale_pre_push_hook_refusal", lambda _home: None)):
        with contextlib.redirect_stdout(out):
            rc = board_lint.cmd_lint(None, SimpleNamespace(blocking=blocking))
    return [out.getvalue().splitlines(), rc]


# ── 지나지 않은 줄 ──────────────────────────────────────────────────────

TARGETS = [ticket_lint._find_cycles, ticket_lint.lint_dependencies, ticket_lint.lint_claim_identity,
           ticket_lint._fenced_code_line_mask, ticket_lint._has_legacy_growth_markers,
           ticket_lint.lint_codex_delegate_observations, wikilink_lint._is_scaffold_src, wikilink_lint._leading_num,
           wikilink_lint.lint_wikilinks, wikilink_lint.lint_unstable_refs, wiki_lint.lint_status, wiki_lint._as_id_list,
           wiki_lint._parse_adr_author, wiki_lint.lint_adr_lifecycle, wiki_lint.lint_adr_author, wiki_lint.lint_scopes,
           wiki_lint._adr_id_from_path, model_lint._lint_role_model, model_lint._lint_alias_sets,
           model_lint._lint_models_match, model_lint.lint_same_model, conf_lint._restated_conf_comments,
           conf_lint.lint_adapter_drift, render_rules.render_skill_entry_notation, areas_lint.lint_areas_duplicate_repo,
           codex_observation.scan_codex_observation_misses, codex_observation._codex_observation_identity,
           board_lint.cmd_lint]

# 옮기지 않는 줄(소스 글의 조각, 그 줄이 든 함수) — 까닭. 조각이 `앞 줄 ⏎ 이 줄` 꼴이면 앞 줄까지 맞아야 한다.
NOT_PORTED = [
    ("if not srcs:\ncontinue", "lint_unstable_refs",
     "묶음은 사용처를 하나 넣을 때만 생겨 빈 사용처가 없다(닿지 않는 갈래, C4)"),
    ("raise ValueError(\"choose observation_path or state_dir", "scan_codex_observation_misses",
     "Rust 판은 관측 폴더 하나만 받아 두 인자를 함께 줄 수 없다(형으로 막힘, 갈래 T5)"),
    ("stale_hook = pre_push_hook._stale_pre_push_hook_refusal", "cmd_lint", "pre-push 훅 낡음 검사는 7단계"),
    ("if stale_hook is not None:", "cmd_lint", "pre-push 훅 낡음 검사는 7단계"),
    ("print(stale_hook, file=sys.stderr)", "cmd_lint", "pre-push 훅 낡음 검사는 7단계"),
    ("return 1", "cmd_lint", "pre-push 훅 낡음 검사는 7단계(거절 뒤 종료 1)"),
    ("prefix = \"  ✗ \" if blocking_mode else \"  \"", "cmd_lint", "채택자 lint 훅 계약 없앰(갈래 C5)"),
    ("print(f\"{prefix}[{hook_name}] {detail}\")", "cmd_lint", "채택자 lint 훅 계약 없앰(갈래 C5)"),
]


def code_lines(code):
    lines = {line for _, _, line in code.co_lines() if line is not None and line != code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_lines"):
            lines |= code_lines(const)
    return lines


def docstring_lines(func, path):
    if not func.__doc__:
        return set()
    first = func.__code__.co_firstlineno
    source = path.read_text(encoding="utf-8").splitlines()
    for number in range(first + 1, len(source) + 1):
        if '"""' in source[number - 1]:
            end = number
            if source[number - 1].count('"""') == 1:
                end = next(n for n in range(number + 1, len(source) + 1) if '"""' in source[n - 1])
            return set(range(number, end + 1))
    return set()


def not_ported_lines(func, path, lines):
    source = path.read_text(encoding="utf-8").splitlines()

    def matches(line, piece):
        if "\n" in piece:
            before, piece = piece.split("\n", 1)
            if not source[line - 2].strip().startswith(before):
                return False
        return source[line - 1].strip().startswith(piece)
    return {line for line in lines
            if any(func.__name__ == owner and matches(line, piece) for piece, owner, _ in NOT_PORTED)}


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
        lines = {line for line in code_lines(func.__code__) if (path, line) not in seen}
        lines -= docstring_lines(func, path)
        lines -= not_ported_lines(func, path, lines)
        missed[func.__qualname__] = sorted(lines)
    return result, missed


def main():
    rows, missed = traced(run_all)
    dumps = lambda value: json.dumps(value, ensure_ascii=False, separators=(",", ":"))  # noqa: E731
    out = [f"{name}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}"
           for name, args, result in rows]
    arguments.out.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
    print("cases", len(rows))
    for name, lines in missed.items():
        if lines:
            print(f"  지나지 않은 줄 {name}: {lines}")
    total = sum(len(lines) for lines in missed.values())
    print("지나지 않은 줄 합계", total)
    return 1 if total else 0


sys.exit(main())
