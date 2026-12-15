"""lint 의 파일을 읽는 검사 22개(문서 신선도 넷과 판 고정을 읽는 `lint_adapter_drift`(R6-07)를 뺀 몫)와 `lint_tickets` 전체를 홈마다 돌린 결과를 hex 로 적는다 (Rust `pm-infra` 대조 입력).

사용: python3 -B tools/twoway/gen_lint_home_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-infra/tests/fixtures/lint_home_cases.hex` 다.

한 줄은 `검사 이름<TAB>홈 hex<TAB>결과 hex` 다. 홈은 `{"home": 이름, "files": [[상대 경로, 바이트 hex], ...]}` 의 JSON 이고 파일 목록은
그 홈의 첫 줄에만 적는다(뒤 줄은 이름만, 같은 파일로 새 홈을 만든다). 심볼릭 링크는 `[상대 경로, null, 링크 대상]` 이다. 결과는
`{"findings": [[label, kind, detail], ...], "stderr": [줄, ...]}` 또는 `{"raise": 예외 이름, "stderr": [...]}` 다. 홈 절대 경로는
`{홈}` 으로 바꾸고 YAML 오류 경고의 괄호 안은 `YAML 오류` 로 바꾼다(두 판 대조 규칙 'YAML 오류 문구'). 생성기는 임시 홈을 만들어 Python 검사 함수를 부르고, Rust 시험은 같은 파일로 홈을 만들어 Rust 검사를 부른다.
파일 시스템마다 읽기 순서가 다른 자리(같은 폴더의 사용처 파일이나 사용처 폴더 둘 이상)는 두지 않는다(두 판 대조가 본다).
Python 결과의 경로 글은 OS 표기라 Linux 에서 만든다(Windows 는 역사선 경로와 심볼릭 링크 해소가 달라 다른 바이트가 된다). 끝에 대상 함수마다
지나지 않은 줄 수를 찍고 합계가 0 이 아니면 종료 코드 1 이다(옮기지 않는 줄은 `NOT_PORTED` 에 까닭과 함께 적는다).
"""
import argparse
import contextlib
import io
import json
import os
import re
import shutil
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "lint_home_cases.hex"
HOME_MARK = "{홈}"
# 두 판 대조 규칙 'YAML 오류 문구' 와 같이 YAML 오류 경고의 괄호 안(PyYAML 여러 줄 / Rust 한 줄)을 같은 자리 표시로 바꾼다.
YAML_WARNING_RE = re.compile(r"( — \S+ \()(?:Scanner|Parser|Composer|Constructor|Reader)Error: .*?\)(\n  · frontmatter)", re.S)
YAML_WARNING_MARK = r"\1YAML 오류)\2"

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
for name in list(os.environ):
    if name.startswith(("GIT_", "PM_", "CODEX_", "CLAUDE", "OPENCODE_")) or name == "AI_AGENT":
        del os.environ[name]
sys.path.insert(0, str(arguments.engine))
from pm_engine.app import areas_lint, body_lint, conf_lint, render_lint, ticket_lint, wiki_lint, wikilink_lint  # noqa: E402
from pm_engine.infra import codex_observation, pm_paths, shipping_targets, skill_inventory  # noqa: E402

def without_adapter_drift(home):
    """`lint_tickets` — 어댑터 어긋남을 0건으로 바꿔 끼운다. Rust 판은 판 고정 `commit`·`shipped` 를 맞대고(R6-07, D14) 대조 홈에는
    둘이 같은 판 고정을 둔다. Python 은 local.conf `upstream.rev`·`upstream.seen_rev` 를 읽어 원천이 다르다."""
    saved = conf_lint.lint_adapter_drift
    conf_lint.lint_adapter_drift = lambda _home: []
    try:
        return ticket_lint.lint_tickets(home)
    finally:
        conf_lint.lint_adapter_drift = saved


CHECKS = [
    ("lint_dependencies", ticket_lint.lint_dependencies), ("lint_bodies", body_lint.lint_bodies),
    ("lint_ideas", body_lint.lint_ideas), ("lint_status", wiki_lint.lint_status),
    ("lint_wikilinks", wikilink_lint.lint_wikilinks), ("lint_unstable_refs", wikilink_lint.lint_unstable_refs),
    ("lint_scopes", wiki_lint.lint_scopes), ("lint_adr_lifecycle", wiki_lint.lint_adr_lifecycle),
    ("lint_adr_author", wiki_lint.lint_adr_author), ("lint_render_leak", render_lint.lint_render_leak),
    ("lint_areas_repo_unregistered", areas_lint.lint_areas_repo_unregistered),
    ("lint_areas_duplicate_repo", areas_lint.lint_areas_duplicate_repo),
    ("lint_areas_merge_union", areas_lint.lint_areas_merge_union), ("lint_delegate", conf_lint.lint_delegate),
    ("lint_local_conf", conf_lint.lint_local_conf), ("lint_local_conf_keys", conf_lint.lint_local_conf_keys),
    ("lint_local_conf_readable", conf_lint.lint_local_conf_readable), ("lint_rounds", ticket_lint.lint_rounds),
    ("lint_clusters", ticket_lint.lint_clusters), ("lint_legacy_growth_sections", ticket_lint.lint_legacy_growth_sections),
    ("lint_codex_delegate_observations", ticket_lint.lint_codex_delegate_observations),
    ("lint_claim_identity", ticket_lint.lint_claim_identity), ("lint_tickets", without_adapter_drift),
]

PM = ".project_manager"
WIKI = f"{PM}/wiki"
TICKETS = f"{WIKI}/tickets"


def ticket(tid, extra="", body=None):
    body = body if body is not None else (
        f"# {tid} — 제목\n\n## 목표\n한다.\n\n## 완료 조건 (Definition of Done)\n- [ ] 된다\n\n## 참고\n- 없음\n")
    return f"---\nid: {tid}\ntitle: 제목\n{extra}---\n{body}"


AREAS_HEAD = "| repo | prefix | git | verify | owner |\n|---|---|---|---|---|\n"
SKELETON = {f"{TICKETS}/{status}/.keep": "" for status in ("open", "claimed", "blocked", "done", "discarded")}

# 표 12-2 의 손상 홈. 사용처 파일은 폴더마다 하나이고 사용처 폴더는 한 줄 사슬(`n1/n2/…`)이라 사용처 순서가 파일 시스템의
# 읽기 순서에 기대지 않는다(같은 폴더의 형제 폴더 둘에 사용처가 있으면 순서가 파일 시스템마다 다르다).
DAMAGED = {
    **SKELETON,
    f"{TICKETS}/open/T-0001-a.md": ticket("T-0001", "depends_on: [T-0001, T-0002]\nblocks: [T-0003]\nclaimed_by: someone/main\n",
                                          "# T-0001\n\n## 목표\nx\n\n<!-- pm-ticket-section:start role=developer -->\n"),
    f"{TICKETS}/open/T-0002-b.md": ticket("T-0002", "depends_on: [T-0001]\n"),
    f"{TICKETS}/open/T-0003-c.md": ticket("T-0003", "depends_on: [T-0099]\nblocks: [T-0003, T-0098]\nclaimed_at: '2026-01-01'\n"),
    f"{TICKETS}/claimed/T-0004-d.md": ticket("T-0004", "design: required\nestimate: large\n",
                                             "# T-0004\n\n## 목표\n<무엇을>\n"),
    f"{TICKETS}/open/T-0007-g.md": ticket("T-0007", "estimate: large\ndesign: n/a\n"),
    f"{TICKETS}/done/T-0005-e.md": ticket("T-0005", "", "```\n<!-- pm-ticket-seal x -->\n```\n<!-- pm-ticket-seal role=x -->\n"),
    f"{TICKETS}/.drafts/T-0006-f.md": ticket("T-0006", "", "<!-- pm-ticket-section:end -->\n"),
    f"{TICKETS}/blocked/T-0008-h.md": ticket("T-0008", "claimed_by: other/main\n"),
    # 이름은 두 OS 의 Path 정렬(Linux 글자 순, Windows 소문자 순)에서 같은 자리(T-… 뒤)에 오게 고른다.
    f"{TICKETS}/rounds/x-stray.txt": "x",
    f"{TICKETS}/rounds/T-0001/01-architect.md": "# T-0001 architect\n\n본문\n",
    f"{TICKETS}/rounds/T-0001/.01-developer.md.tmp": "",
    f"{TICKETS}/rounds/T-0002/zz.md": "x",
    f"{TICKETS}/clusters/C-x.md": "---\nid: C-x\ntickets: [T-0001, T-0999]\n---\n",
    f"{TICKETS}/clusters/C-y.md": "---\nid: C-y\ntickets: T-0001\n---\n",
    f"{WIKI}/ideas/open/0001-x.md": "---\nid: idea-0001\nstatus: killed\n---\n# x\n",
    f"{WIKI}/ideas/killed/0008-y.md": "---\nstatus: killed\n---\n# y\n",
    f"{WIKI}/dirmd.md/x.txt": "",
    f"{WIKI}/status.md": "# 상태\n\n" + "".join(f"| | m{i} | f{i}.py | ✅ | done |\n" for i in range(31)),
    f"{WIKI}/n1/a.md": "[[ADR-0999]] [[T-9999]] [[idea-0042]] `[[ADR-0998]]` [[ADR-0997|별칭]] [[T-0001]] [[ADR-0001]]",
    f"{WIKI}/n1/n2/a.md": "[[ADR-0999]] [[ADR-0997]]",
    f"{WIKI}/n1/n2/n3/a.md": "[[ADR-0999]]",
    f"{WIKI}/n1/n2/n3/n4/a.md": "[[ADR-0999]] [x](decisions/0999-x.md) [y](../decisions/0001-a.md) [[0001-a]] [[0003-z]] [[0008-q]] "
                       "[e](https://x/decisions/0001-a.md) [o](other.md) [r](decisions/README.md) [q](ideas/open/x.md)",
    f"{WIKI}/n1/n2/n3/n4/n5/raw/a.md": "[y](decisions/0001-a.md) [z](decisions/0998-gone.md)",
    f"{WIKI}/n1/n2/n3/n4/n5/a.md": "[t](tickets/open/T-0002-b.md) [u](tickets/done/T-0950-x.md) [i](ideas/open/0001-x.md) "
                       "[j](ideas/killed/0009-q.md)",
    f"{WIKI}/decisions/0001-a.md": "---\nid: ADR-0001\nstatus: amended\nfamily_scope: [a]\n---\n# a\n",
    f"{WIKI}/decisions/0002-b.md": "---\nsupersedes: ADR-0009\nauthor: nope\nfamily_scope: 'bad scope'\n---\n# b\n",
    f"{WIKI}/decisions/0003-c.md": "---\nauthor: a@b/main\nfamily_scope: PAY\namends: [ADR-0001, ADR-0006]\n---\n",
    f"{WIKI}/decisions/0004-d.md": "---\n---\n",
    f"{WIKI}/decisions/0006-f.md": "---\nstatus: superseded\namended_by: ADR-0003\n---\n",
    f"{WIKI}/decisions/0007-g.md": "---\nsupersedes: ADR-0001\namends: [T-0001]\n---\n",
    f"{WIKI}/decisions/0005-e.md": "---\nfamily_scope: [\n---\n",
    f"{WIKI}/specs/s.md": "---\nfamily_scope: GHOST\n---\n# s\n",
    f"{WIKI}/specs/t.md": "---\nfamily_scope: ''\n---\n",
    f"{WIKI}/specs/u.md": "---\n- a\n---\n",
    "CLAUDE.md": "[[ADR-0999]]",
    ".claude/agents/x.md": "[[ADR-0999]] [[idea-0099]] {{DATE}} [[T-0099]]",
    ".claude/skills/pm-x/SKILL.md": "# pm-x\n",
    f"{PM}/engine.manifest": "# 주석\n.claude/agents @render\n.claude/skills/pm-x/SKILL.md @render\nREADME.md\n",
    "templates/claude_code/.project_manager/engine.manifest": ".claude/agents @render\n",
    "templates/claude_code/.claude/agents/x.md": "다른 글\n",
    "templates/.hidden/x": "",
    "templates/note.txt": "",
    f"{PM}/local.conf": "# upstream.rev=0000 옛값\nupstream.path=/up\nupstream.rev=" + "a" * 40 + "\nupstream.seen_rev="
                       + "b" * 40 + "\ndelegate.developer.model=gpt-x\ndelegate.code-reviewer.model=gpt-x\nsession=s1\n"
                       + "nonsense.key=1\nother.key=2\nruntime.py=python3\n",
    f"{PM}/areas.md": AREAS_HEAD + "| pay | PAY | | command: x | o |\n| pay | | | | |\n| code | | | | |\n",
    f"{PM}/.local/delegate-channel/codex-observations.jsonl":
        '{"hook_event_name":"SubagentStart","session_id":"s","turn_id":"t","agent_id":"a"}\n'
        '{"hook_event_name":"SubagentStart","session_id":"s","turn_id":"t2","agent_id":"b"}\n'
        '{"hook_event_name":"PreToolUse","status":"decision_allow","session_id":"s","turn_id":"t2","agent_id":"b"}\n',
}

# 깨끗한 홈: 등록 repo 하나, union 선언, 빈 local.conf, 세 상태의 정상 티켓.
CLEAN = {
    **SKELETON,
    f"{TICKETS}/open/T-0001-a.md": ticket("T-0001", "depends_on: [T-0002]\n"),
    f"{TICKETS}/blocked/T-0002-b.md": ticket("T-0002", "blocks: [T-0001]\n"),
    f"{TICKETS}/rounds/T-0001/01-architect.md": "# T-0001 architect\n\n본문\n",
    f"{WIKI}/status.md": "# 상태\n| a | ✅ |\n",
    f"{WIKI}/decisions/0001-a.md": "---\nauthor: me/main\n---\n",
    f"{WIKI}/note.md": "[[ADR-0001]] [[T-0002]] [[free]]",
    f"{PM}/local.conf": "# 설명만\nupstream.path=/up\nupstream.rev=abc\nruntime.py=python3\n",
    f"{PM}/areas.md": AREAS_HEAD + "| code | | | | |\n",
    ".gitattributes": ".project_manager/areas.md merge=union\n",
    f"{PM}/.local/delegate-channel/.keep": "",
}

# 경고 다시 내기: YAML 오류, 매핑 아님, UTF-8 아님, 머리말 없음(id 없는 티켓은 두지 않는다).
WARNINGS = {
    **SKELETON,
    f"{TICKETS}/open/T-0001-a.md": ticket("T-0001"),
    f"{TICKETS}/open/T-0002-yaml.md": "---\nid: [\n---\n# x\n",
    f"{TICKETS}/claimed/T-0003-list.md": "---\n- a\n---\n# x\n",
    f"{TICKETS}/blocked/T-0005-none.md": "# 머리말 없음\n",
    f"{TICKETS}/.drafts/T-0006-yaml.md": "---\nid: [\n---\n<!-- pm-ticket-seal -->\n",
    f"{TICKETS}/clusters/C-bad.md": "---\n: [\n---\n",
    f"{WIKI}/ideas/open/0003-bad.md": "---\n[\n---\n",
    f"{PM}/local.conf": b"\xffupstream.path=/x\n",
}

# UTF-8 아닌 티켓: 훑기는 경고하고 건너뛰지만 wikilink 대상 읽기가 엔진 오류로 끝난다(두 판 같음).
UNDECODABLE = {
    **SKELETON,
    f"{TICKETS}/done/T-0004-bin.md": b"---\nid: T-0004\n---\n\xff\n",
    f"{TICKETS}/rounds/T-0004/01-architect.md": b"\xff\xfe",
    f"{PM}/local.conf": "runtime.py=python3\n",
}

# board 분리 구성: board 아래 tickets 와 areas.md, board 의 .git 표시, union 없음. 모르는 키만 있는 local.conf.
SEPARATED = {
    f"{PM}/board/tickets/open/T-0001-a.md": ticket("T-0001", "", "<!-- pm-ticket-section:x -->\n[[ADR-0001]]\n"),
    f"{PM}/board/.git": "gitdir: ../x\n",
    f"{PM}/board/areas.md": AREAS_HEAD + "| code | | | | |\n",
    f"{PM}/board/.gitattributes": "# 없음\n",
    f"{PM}/local.conf": "upstream.path=/up\nupstream.rev=abc\nupstream.seen_rev=abc\nzzz=1\nruntime.py=python3\n",
    f"{PM}/engine.manifest": ".claude/agents @render\n",
    ".claude/agents/z.md": "{{Z}}\n",
    "README.md": "[[ADR-0001]] [[idea-0001]]",
    ".opencode/command/c.md": "[[idea-0001]]",
}

# 비어 있는 홈(폴더 없음).
EMPTY = {"x.txt": ""}

# render 면제 갈래: 출하 템플릿과 같은 바이트(면제), 사본 없음(산출물), 템플릿 manifest 없음.
RENDER = {
    **SKELETON,
    f"{PM}/local.conf": "upstream.path=/u\nruntime.py=python3\n",
    f"{PM}/engine.manifest": ".claude/agents @render\n.opencode/agents @render\n.claude/agents/same.md @render\n",
    f"{PM}/areas.md": AREAS_HEAD + "| code | | | | |\n",
    ".gitattributes": b"\xff\n",
    ".claude/agents/bin.dat": b"{{X}}\xff",
    ".claude/agents/call.md": "{{E}} `/pm-x`\n",
    ".claude/skills/pm-x/SKILL.md": "# pm-x\n",
    "templates/fourth/.project_manager/engine.manifest": ".claude/agents/call.md @render\n",
    "templates/fourth/.claude/agents/call.md": "x\n",
    ".claude/agents/self.md": "{{S}}\n",
    "templates/claude_code/.claude/agents/self.md": ("link", "../../../../.claude/agents/self.md"),
    ".claude/agents/out.md": "{{O}}\n",
    "elsewhere.md": "{{O}}\n",
    "templates/claude_code/.claude/agents/out.md": ("link", "../../../../elsewhere.md"),
    ".claude/agents/same.md": "{{A}}\n",
    ".claude/agents/only.md": "{{B}} {{B}} {{C}}\n",
    ".claude/agents/sub/deep.md": "없음\n",
    ".opencode/agents/o.md": "{{D}}\n",
    "templates/claude_code/.project_manager/engine.manifest": ".claude/agents @render\n",
    "templates/claude_code/.claude/agents/same.md": "{{A}}\n",
    "templates/opencode/.project_manager/engine.manifest": ".opencode/agents @render @source=x\n",
    "templates/codex/README.md": "",
}

# 토큰 꼴 소스 트리: local.conf 가 없으면 `@render` 경로에 토큰이 남아도 render 검사 대상이 없다.
SOURCE_TREE = {
    f"{PM}/engine.manifest": ".claude/agents    @render\n",
    ".claude/agents/architect.md": "# {{PROJECT_NAME}} architect · {{PY}}\n",
}

# render 갈래 둘째: 확장자 없는 텍스트와 비 md 확장자, 한글 파일 이름, 빈 폴더와 없는 경로의 `@render`, 출하 템플릿이 아닌
# `templates/<이름>/`(manifest 없음)의 같은 바이트 사본(면제 아님), 두 타깃이 같은 경로를 선언하고 한쪽만 다른 사본(면제 아님, 전파 안내).
RENDER_MORE = {
    f"{PM}/local.conf": "project.name=acme\nruntime.py=python3\n",
    f"{PM}/engine.manifest": (".claude/agents @render\n.claude/skills @render\n.claude/conf @render\n.claude/empty @render\n"
                              ".claude/missing @render\n"),
    ".claude/agents/same.md": "{{A}}\n",
    "templates/emails/.claude/agents/same.md": "{{A}}\n",
    ".claude/agents/한글 이름.md": "{{K}} 한글 내용\n",
    ".claude/conf/a.toml": "name = \"{{T}}\"\n",
    ".claude/conf/b.json": "{\"n\": \"{{J}}\"}\n",
    ".claude/conf/c.yaml": "n: {{Y}}\n",
    ".claude/conf/d": "{{N}}\n",
    ".claude/conf/clean.toml": "name = \"acme\"\n",
    ".claude/empty/.keep": "",
    ".claude/skills/pm-adr/SKILL.md": "# {{PROJECT_NAME}} adr\n",
    "templates/claude_code/.project_manager/engine.manifest": ".claude/skills @render\n",
    "templates/claude_code/.claude/skills/pm-adr/SKILL.md": "# {{PROJECT_NAME}} adr\n",
    "templates/opencode/.project_manager/engine.manifest": ".claude/skills @render\n",
    "templates/opencode/.claude/skills/pm-adr/SKILL.md": "# {{PROJECT_NAME}} adr (옛 사본)\n",
}

# `templates/<별칭>` 이 `..` 을 가리키는 자기 참조 링크: 면제 후보 트리 해소가 거부하고 lint 가 실패로 끝난다.
RENDER_ESCAPE = {
    f"{PM}/local.conf": "project.name=acme\nruntime.py=python3\n",
    f"{PM}/engine.manifest": ".claude/agents @render\n",
    ".claude/agents/a.md": "{{A}}\n",
    "templates/alias": ("link", ".."),
}

HOMES = [("손상", DAMAGED), ("깨끗", CLEAN), ("경고", WARNINGS), ("UTF-8 아님", UNDECODABLE), ("board 분리", SEPARATED), ("빈 홈", EMPTY),
         ("render", RENDER), ("소스 트리", SOURCE_TREE), ("render 둘", RENDER_MORE), ("render 탈출", RENDER_ESCAPE)]


def as_bytes(value):
    return value if isinstance(value, bytes) else value.encode("utf-8")


def is_link(value):
    return isinstance(value, tuple)


def listing(files):
    """`[상대 경로, 바이트 hex]` 또는 심볼릭 링크 `[상대 경로, null, 링크 대상]`."""
    return [[rel, None, value[1]] if is_link(value) else [rel, as_bytes(value).hex()] for rel, value in sorted(files.items())]


def build(root, files):
    for rel, value in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if is_link(value):
            os.symlink(value[1], path)
        else:
            path.write_bytes(as_bytes(value))


def run_check(func, root):
    home = pm_paths.home_at(root)
    err = io.StringIO()
    with contextlib.redirect_stderr(err):
        try:
            result = {"findings": [[str(part).replace(str(root), HOME_MARK) for part in item] for item in func(home)]}
        except Exception as exc:  # noqa: BLE001 — 파이썬이 예외로 끝나는 자리를 그대로 적는다
            result = {"raise": type(exc).__name__}
    result["stderr"] = YAML_WARNING_RE.sub(YAML_WARNING_MARK, err.getvalue().replace(str(root), HOME_MARK)).splitlines()
    return result


def run_all():
    rows = []
    scratch = Path(tempfile.mkdtemp(prefix="lint-home-"))
    try:
        for index, (label, files) in enumerate(HOMES):
            for position, (name, func) in enumerate(CHECKS):
                root = scratch / f"h{index}-{name}"
                build(root, files)
                given = {"home": label, "files": listing(files)} if position == 0 else {"home": label}
                rows.append((name, given, run_check(func, root)))
    finally:
        shutil.rmtree(scratch)
    return rows


# ── 지나지 않은 줄 ──────────────────────────────────────────────────────

TARGETS = [func for name, func in CHECKS if name != "lint_tickets"] + [
    wikilink_lint._collect_wikilink_files, wikilink_lint._resolve_wikilink_targets, wiki_lint._adr_docs
    if hasattr(wiki_lint, "_adr_docs") else wiki_lint.lint_adr_lifecycle,
    conf_lint._lint_local_conf_read, render_lint._render_managed_relpaths, render_lint._manifest_render_relpaths,
    render_lint._engine_manifest_paths, render_lint._is_render_managed, render_lint._shipping_template_render_scopes,
    render_lint._template_mirror_report, shipping_targets.discover_target_names, skill_inventory._installed_skill_entry_names,
]

# 옮기지 않는 줄(소스 글의 조각, 그 줄이 든 함수) — 까닭.
NOT_PORTED = [
    ("if not srcs:\ncontinue", "lint_unstable_refs",
     "묶음은 사용처를 하나 넣을 때만 생겨 빈 사용처가 없다(닿지 않는 갈래, C4)"),
    ("except (UnicodeDecodeError, OSError):\ncontinue", "lint_render_leak",
     "바로 앞 `_is_text_source` 가 같은 읽기를 통과한 파일이라 닿지 않는다(그 사이 파일이 바뀌는 경우만, C4)"),
    ("except OSError:\nreturn _TEMPLATE_MIRROR_ABSENT, []", "_template_mirror_report",
     "방금 읽은 파일의 다시 읽기 실패(C4). Rust 는 OS 오류를 엔진 오류로 올린다(PM 결정 3)"),
    ("except OSError:\nsource_resolved = path", "_template_mirror_report",
     "있는 파일의 실경로 해소 실패(C4, 위와 같음)"),
    ("except OSError:", "_template_mirror_report", "위 두 갈래의 except 줄"),
    ("except (UnicodeDecodeError, OSError):", "lint_render_leak", "위 render 갈래의 except 줄"),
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
    out = [f"{name}\t{dumps(files).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}"
           for name, files, result in rows]
    arguments.out.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
    print("cases", len(rows))
    for name, lines in missed.items():
        if lines:
            print(f"  지나지 않은 줄 {name}: {lines}")
    total = sum(len(lines) for lines in missed.values())
    print("지나지 않은 줄 합계", total)
    return 1 if total else 0


sys.exit(main())
