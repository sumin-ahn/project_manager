"""`.claude/` ↔ `templates/claude_code/.claude/` 어댑터 전파 parity 가드 (T-0089·[[T-0088]]).

루트 도그푸딩 `.claude/` 어댑터는 채택 프로젝트용 `templates/claude_code/.claude/` 로
동기화된다(pm_update 전파). 드리프트 시 채택 프로젝트가 옛/다른 동작을 받는다
([[verify-engine-template-propagation]]). v2 머지 전 codex 제안 — 핵심 어댑터 산출물의
양 트리 parity 를 자동 검증한다:
  - `settings.json` 훅 집합 비대칭: root=git 명령 검사 PreToolUse 만 / template=PreToolUse·UserPromptSubmit.
    압축 이벤트 등록은 양쪽 다 없다(T-0953 — 압축 기록은 template 주 스레드 훅이 한다). 양쪽
    auto-compact ON(template 은 T-0458 로 autoCompactEnabled:true).
  - `skills/pm-handoff/SKILL.md`·`skills/pm-dev-delegate/SKILL.md`: byte-identical.
  - `agents/*.md`: byte-identical(5파일 — 4 역할 + developer hard 티어).

**의도된 차이 허용**: 루트 settings 는 ctx 훅(PreToolUse/UserPromptSubmit/statusLine·
ctx_stop_hook·ctx_statusline)을 *싣지 않는다* — 루트 도그푸딩은 그 훅을 안 쓴다. 그래서
settings 는 byte-identical 을 강제하지 않고 **등록 훅 집합**을 양쪽에서 고정한다(채택
프로젝트 대체 보장·codex must-fix 맥락). stdlib + json. 파일 iterate(hermetic).
"""
from __future__ import annotations

import json
import os
import re
from pathlib import Path

import pytest
from _settings_portability import (
    SUBST_TOKEN,
    absolute_path_hits,
    portability_failures,
    referenced_hook_paths,
)
from pm_engine.app import adapter_report

REPO = Path(__file__).resolve().parents[1]
ROOT_CLAUDE = REPO / ".claude"
TEMPLATE_CLAUDE = REPO / "templates" / "claude_code" / ".claude"

# 양 트리에서 byte-identical 이어야 하는 어댑터 산출물 (의도된 차이 없음).
# 상호 참조: `tests/test_board_lint.py::_T0463_TOKEN_FORM_MIRRORS`(13파일·`.claude/` prefix 포함)가
# 같은 불변식의 상위집합 — 거긴 이 동일성이 render-leak 면제의 근거라는 점이다. 한쪽 수정 시 같이 본다.
IDENTICAL_RELPATHS = [
    "skills/pm-handoff/SKILL.md",
    "skills/pm-dev-delegate/SKILL.md",
    "skills/pm-cluster-claim/SKILL.md",
    "skills/pm-worktree/SKILL.md",
    "agents/architect.md",
    "agents/code-reviewer.md",
    "agents/developer.md",
    "agents/developer-hard.md",
    "agents/researcher.md",
]


# ── settings.json: root/template 등록 훅 집합 핀 ──────────────────────────────

def test_settings_present_both_trees():
    """settings.json 이 양 트리에 존재 + 유효 JSON."""
    for tree in (ROOT_CLAUDE, TEMPLATE_CLAUDE):
        path = tree / "settings.json"
        assert path.exists(), f"settings.json 없음: {path}"
        json.loads(path.read_text(encoding="utf-8"))  # 파싱 실패 시 raise


def test_hook_registration_sets_asymmetric_both_autocompact_on():
    """root git 명령 검사 전용 / template 주 스레드 ctx 훅 비대칭과 auto-compact ON 을 고정(AT-014).

    - root(도그푸딩·auto-compact **ON**): PreToolUse(Bash) git 명령 검사 하나. 압축 체인(PreCompact
      와 루트 훅 사본)은 없다 — 슬롯에서 띄운 위임 세션의 압축을 task 로 오귀속하던 경로다(T-0953).
    - template(auto-compact **ON**·T-0458): PreToolUse/UserPromptSubmit 경고와 압축 기록.
      압축 이벤트 입력은 주 세션 압축과 서브에이전트 압축을 가를 수 없어 등록하지 않는다.
    """
    root = json.loads((ROOT_CLAUDE / "settings.json").read_text(encoding="utf-8"))
    tmpl = json.loads((TEMPLATE_CLAUDE / "settings.json").read_text(encoding="utf-8"))
    assert set(root.get("hooks", {})) == {"PreToolUse"}, (
        f"root 등록 훅 집합 드리프트: {set(root.get('hooks', {}))}"
    )
    assert set(tmpl.get("hooks", {})) == {"PreToolUse", "UserPromptSubmit"}, (
        f"template 등록 훅 집합 드리프트: {set(tmpl.get('hooks', {}))}"
    )
    assert root.get("autoCompactEnabled") is not False, "root 는 auto-compact 유지여야 함"
    # root 는 Bash 만, template 은 파일 쓰기·편집·위임 도구 입력(허용 위조)까지 git 명령 검사 훅에 건다.
    for config, label, matcher in (
        (root, "root", "Bash|PowerShell"),
        (tmpl, "template", "Bash|PowerShell|Write|Edit|MultiEdit|NotebookEdit|Agent|Task"),
    ):
        git_hooks = [entry for entry in config["hooks"]["PreToolUse"]
                     if entry.get("matcher") == matcher
                     and "--git-anchor-hook" in json.dumps(entry)]
        assert git_hooks, f"{label} PreToolUse({matcher}) git 명령 검사 훅 누락"
    assert tmpl.get("autoCompactEnabled") is True, (
        "template autoCompactEnabled:true 누락 — 서브에이전트 compaction 허용(T-0458·발단 T-0431)"
    )
    assert "DISABLE_AUTO_COMPACT" not in tmpl.get("env", {}), (
        "template 에 중복 auto-compact 토글 env.DISABLE_AUTO_COMPACT 잔존 — 정본은 top-level "
        "autoCompactEnabled 하나(T-0300 dedup·claude-code-guide 확인)"
    )
    for tree in (ROOT_CLAUDE, TEMPLATE_CLAUDE):
        assert not (tree / "precompact_capture_hook.sh").exists(), tree
    for name in ("ctx_stop_hook.py", "ctx_guard.py"):
        assert not (ROOT_CLAUDE / name).exists(), f"루트 압축 체인 사본 잔존: {name}"
    assert "PreCompact" not in tmpl["_comment"] and "PostCompact" not in tmpl["_comment"]


def _load_pm_import():
    import importlib.util
    spec = importlib.util.spec_from_file_location(
        "pm_import_t0953_parity", REPO / ".project_manager" / "tools" / "pm_import.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_t0953_stale_compaction_entries_show_retired_rows():
    """기존 채택자 settings 에 남은 압축 이벤트 항목은 기능 표에 `retired` 로 보인다(AT-015)."""
    pm_import = _load_pm_import()
    latest = json.loads((TEMPLATE_CLAUDE / "settings.json").read_text(encoding="utf-8"))
    project = json.loads(json.dumps(latest))
    project["hooks"]["PreCompact"] = [{"hooks": [{
        "type": "command",
        "command": "${CLAUDE_PROJECT_DIR}/.claude/precompact_capture_hook.sh", "timeout": 30,
    }]}]
    project["hooks"]["PostCompact"] = [{"hooks": [{
        "type": "command", "command": "${CLAUDE_PROJECT_DIR}/.claude/ctx_stop_hook.sh",
        "timeout": 15,
    }]}]

    rows = {row.name: row for row in adapter_report._adapter_feature_rows(
        ".claude/settings.json", project, latest)}

    assert rows["hooks.PreCompact"].verdict == adapter_report.ADAPTER_FEATURE_RETIRED == "retired"
    assert rows["hooks.PostCompact"].verdict == "retired"


# ── byte-identical 어댑터 산출물 (hook·skills·agents) ─────────────────────────

def test_adapter_artifacts_byte_identical():
    """pm-handoff/pm-dev-delegate/pm-cluster-claim/pm-worktree skill·agents 4파일이 양 트리 byte-identical.

    각 파일에 대해 양 트리 존재 + 바이트 동일 검증 (pm_update 전파 무드리프트).
    """
    for relpath in IDENTICAL_RELPATHS:
        root_path = ROOT_CLAUDE / relpath
        tmpl_path = TEMPLATE_CLAUDE / relpath
        assert root_path.exists(), f"root 어댑터 산출물 없음: {root_path}"
        assert tmpl_path.exists(), f"templates 어댑터 산출물 없음: {tmpl_path}"
        assert root_path.read_bytes() == tmpl_path.read_bytes(), (
            f"{relpath} 가 root↔templates byte-identical 아님 (전파 드리프트) — "
            "엔진/어댑터 변경 후 pm_update 로 전파 필요"
        )


def test_claude_native_ticket_rounds_use_agent_contract_for_hand_spawned_roles():
    """Agent의 실제 필드와 역할별 라운드 파일 지시를 prepare→collect 사이에 고정한다.

    라운드 파일 모델(ADR-0090)에서 각 위임이 쓸 수 있는 파일은 `NN-<역할>.md` 하나뿐이라,
    developer·architect 블록마다 그 역할의 파일 이름과 prepare 출력 경로가 함께 실려야 한다.
    리뷰 블록은 준비가 조립한 프롬프트 파일(`prompt`)을 넘긴다 — 멤버별 라운드 파일 경로는 그 파일이
    싣는다(T-0950).
    """
    text = (ROOT_CLAUDE / "skills" / "pm-dev-delegate" / "SKILL.md").read_text(
        encoding="utf-8"
    )
    blocks = re.findall(r"Agent 툴 호출:\n(.*?)(?=\n```)", text, flags=re.DOTALL)
    by_role = {
        re.search(r"subagent_type: (\S+)", block).group(1): block for block in blocks
    }
    assert sorted(by_role) == ["architect", "code-reviewer", "developer"]
    for block in blocks:
        assert "description:" in block and "run_in_background:" in block and "prompt:" in block
    for role in ("developer", "architect"):
        block = by_role[role]
        assert f"NN-{role}.md" in block and "<prepare JSON의 copy>" in block
        # 읽기 전용 입력 좌표(명세·이전 라운드)를 프롬프트가 실값으로 지시한다.
        assert "spec.md" in block and "rounds/" in block
    assert "<prepare JSON의 prompt>" in by_role["code-reviewer"]
    assert "--cluster C-<ticket-group> --role code-reviewer" in text, (
        "카드에 같은 하네스 리뷰 준비(ticket prepare --cluster --role code-reviewer)가 없음"
    )
    assert "--role code-reviewer \\\n    --cluster" in text, (
        "카드에 교차 리뷰 실행(--role code-reviewer --cluster)이 없음"
    )
    assert "ticket prepare" in text and "ticket collect" in text
    # 수열·종결 규범은 카드에 복제하지 않고 단일 원칙을 참조한다.
    assert "pm_principles.md" in text
    assert "다음 순번의 새 라운드 파일" not in text
    # 단일 파일 컨테이너 시절 어휘가 카드에 남아 있으면 라운드 모델과 어긋난다.
    for stale in ("pm-ticket-section", "성장 티켓 사본", "capability", "transfer-from"):
        assert stale not in text, f"pm-dev-delegate 카드에 옛 모델 어휘 잔존: {stale}"


# ── T-0202: settings.json portable-by-construction 가드 (manifest-out·render 미탑승) ──
# 결정 A(사용자 2026-07-02) + T-0305 amend(ADR-0032 Q3): **settings.json** 은 engine.manifest **밖**
# (adopter config·인스턴스 소유·pm_update 미갱신)이라 import/update 의 토큰 치환 파이프라인을 안 탄다.
# (훅 스크립트 ctx_*.py·.sh·pm_orch 는 T-0305 로 manifest-**in**=engine-mirror 전파 —
#  이 가드는 settings.json 의 portable 성질만 검사하고 훅 파일 존재/실행비트는 확인한다.)
# 대신 파일 자체가 portable-by-construction — 치환 토큰·머신-특정 절대경로 0(${CLAUDE_PROJECT_DIR}
# +상대경로+래퍼 self-resolve)이라 어느 머신/프로젝트로 verbatim 복사돼도 그대로 동작한다. 이
# 가드들이 그 성질을 못박는다(render 채널 부재의 백스톱·Windows JSON invalid-escape 원천 차단).
# 절대경로 판정 로직(구조적 JSON 순회)은 _settings_portability 헬퍼에 통합(fresh-adopter e2e 와 공유).

# settings.json 경로 → 그 파일을 담은 프로젝트 루트(훅 상대경로 해소 기준).
_SETTINGS = {
    "template": (TEMPLATE_CLAUDE / "settings.json", REPO / "templates" / "claude_code"),
    "root": (ROOT_CLAUDE / "settings.json", REPO),
}

# hook/statusLine 경로가 써야 하는 인터프리터 wildcard(PM 도구 호출 커버).
# 관리자 앱을 받아 띄우는 스킬 명령(T-1081) — 인자 없는 그 한 줄만 묻지 않는다(다른 하위 명령은 넓히지 않는다).
_REQUIRED_ALLOW = ("Bash(python3 *)", "Bash(py *)", "Bash(./pm-config.sh manager)")

# 신규 래퍼(.sh) → self-resolve 로 exec 하는 자기 디렉토리 대응 .py.
_WRAPPERS = {
    "ctx_stop_hook.sh": "ctx_stop_hook.py",
    "ctx_statusline.sh": "ctx_statusline.py",
}


def _executable_lines(shell_text: str) -> str:
    """shell 스크립트에서 주석(#…)·shebang 을 제외한 실행 라인만. 래퍼 주석은 `{{PY}}` 폐기를
    *문서화* 하느라 언급하므로, 토큰 검사는 실행부(=실제 portable 성질)만 대상으로 한다."""
    return "\n".join(
        line for line in shell_text.splitlines() if not line.lstrip().startswith("#")
    )


@pytest.mark.parametrize("tree", list(_SETTINGS))
def test_settings_portable_by_construction(tree):
    """settings.json 이 유효 JSON·치환 토큰 0·머신-특정 절대경로 0 (템플릿 + ① 루트 각각).

    - 유효 JSON: Windows 절대경로의 invalid escape(`\\w`·`\\c` 등)를 원천 차단하는 검사.
    - 치환 토큰 0: manifest-out 이라 렌더 안 됨 → `{{...}}` 가 있으면 리터럴 잔존해 훅이 깨진다.
    - 절대경로 0: 운영 문자열값(hooks/statusLine·env·permissions)을 구조적 순회해 POSIX '/…'
      (`/tmp`·`/opt` 등 일반 경로 포함)·드라이브 'C:\\…' 를 잡는다 → git 공유·재-import 시 고착 차단.
    """
    path, _base = _SETTINGS[tree]
    text = path.read_text(encoding="utf-8")
    json.loads(text)  # 파싱 실패 시 raise (invalid-escape 포함)
    failures = portability_failures(text)
    assert not failures, f"{tree} settings.json portable-by-construction 위반: {failures}"


@pytest.mark.parametrize("tree", list(_SETTINGS))
def test_settings_hook_files_exist_and_executable(tree):
    """settings.json 이 가리키는 훅/statusLine 파일이 그 트리에 실재 + `.sh`는 실행비트 (양 트리 대칭).

    참조 경로를 settings.json 파싱으로 동적 추출(하드코딩 목록 아님) — 등록된 훅 파일이 누락되거나
    실행비트를 잃으면(chmod 소실) 여기서 터진다. 템플릿은 import 가 트리를 verbatim 복사하므로 트리
    일치가 곧 adopter 일치, 루트(①)는 프레임워크 dev 홈 자체의 훅 등록 일치(portable 가드와 같은
    `_SETTINGS` parametrize 대칭 — reviewer suggestion).
    """
    text, base = _SETTINGS[tree][0].read_text(encoding="utf-8"), _SETTINGS[tree][1]
    refs = referenced_hook_paths(text)
    assert refs, f"{tree} settings.json 에서 훅/statusLine 참조 경로를 하나도 못 뽑음"
    for rel in refs:
        target = base / rel
        assert target.is_file(), f"{tree} settings.json 이 가리키는 훅 파일 부재: {rel} ({target})"
        if rel.endswith(".sh"):
            assert os.access(target, os.X_OK), f"{tree} {rel} 실행비트 없음 (os.X_OK) — 훅 실행 불가"


@pytest.mark.parametrize("value,should_hit", [
    # 절대경로 = FAIL 케이스 (셸 연산자 경계 포함 — codex T-0202 r3 필수 커버)
    ("cmd >/tmp/log", True),
    ("cmd 2>/opt/log", True),
    ("VAR=/workspace/x cmd", True),
    ("Bash(cat /etc/hosts)", True),
    ("Bash(/usr/bin/foo)", True),
    ("C:\\proj\\x", True),
    ("C:/proj/x", True),
    # 정상 = PASS 케이스 (false-fire 경계 고정)
    ("${CLAUDE_PROJECT_DIR}/.claude/ctx_stop_hook.sh", False),
    (".claude/ctx_statusline.sh", False),
    ("https://github.com/foo/bar", False),
    ("git@host:/repo", False),
    ("Bash(mkdir -p ~/.ssh)", False),
    ("Bash(git ls-remote *)", False),
])
def test_absolute_path_hits_boundaries(value, should_hit):
    """절대경로 판정의 경계 고정 회귀 — 셸 연산자(> < | ; &) 직후 절대경로를 잡고(`cmd >/tmp/log`
    류·codex r3), URL·scp·`~`홈·런타임 var·상대경로는 false-fire 하지 않는다."""
    hits = absolute_path_hits(value)
    if should_hit:
        assert hits, f"절대경로 미탐지(가드 갭): {value!r}"
    else:
        assert not hits, f"false-fire: {value!r} → {hits}"


@pytest.mark.parametrize("wrapper,sibling", list(_WRAPPERS.items()))
def test_new_wrappers_self_contained(wrapper, sibling):
    """신규 래퍼(.sh)가 실행부 치환 토큰 0 + 자기 디렉토리 대응 .py 를 참조 (self-resolve).

    래퍼는 인터프리터를 python3→python 로 self-resolve 하고 대응 .py 를 exec 한다 — 치환 토큰
    없이 모든 머신 byte-identical. (주석의 `{{PY}}` 언급은 '폐기' 문서화라 실행부만 검사한다.)
    """
    path = TEMPLATE_CLAUDE / wrapper
    assert path.is_file(), f"신규 래퍼 부재: {wrapper}"
    text = path.read_text(encoding="utf-8")
    executable = _executable_lines(text)
    leaked = SUBST_TOKEN.findall(executable)
    assert not leaked, f"{wrapper} 실행부에 치환 토큰 {set(leaked)} 잔존 — 래퍼는 self-resolve 라 렌더 불요"
    # 실행부에서 검사 — 주석의 sibling 언급만으로 통과하면 exec 대상이 틀려도 가드가 침묵한다(codex).
    assert sibling in executable, f"{wrapper} 실행부가 대응 {sibling} 를 exec 하지 않음 (self-resolve 대상 부재)"
    assert (TEMPLATE_CLAUDE / sibling).is_file(), f"대응 {sibling} 파일이 트리에 부재"


@pytest.mark.parametrize("tree", list(_SETTINGS))
def test_settings_permissions_cover_pm_interpreters(tree):
    """permissions.allow 가 `Bash(python3 *)`·`Bash(py *)` 를 포함 (PM 도구 호출 커버·양 트리)."""
    data = json.loads(_SETTINGS[tree][0].read_text(encoding="utf-8"))
    allow = data.get("permissions", {}).get("allow", [])
    for entry in _REQUIRED_ALLOW:
        assert entry in allow, (
            f"{tree} settings.json permissions.allow 에 {entry} 누락 (PM 도구 인터프리터 호출 미커버)")
