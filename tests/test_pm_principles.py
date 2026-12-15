"""pm_principles.py 로더 + recall 판정 단위 테스트.

레지스트리(`.project_manager/wiki/pm_principles.md` + PM 홈 로컬층 `pm_principles.local.md`)를
importlib 로 직접 로드해 검증한다. 실 canonical 레지스트리 파일도 형태(태그 유무 → 분류)를
값으로 확인한다 — 검증 항목:
  1. 파서 일치 — 태그 항목/무태그 항목/파손 태그가 RECALL/JUDGMENT/broken 으로 갈린다. 로더
     경계값(빈 파일·CRLF·같은 파일 안 중복·실제 10,000자 임계)도 값으로 확인한다.
  2. 층 합성 — 로컬층이 뒤에 붙고 같은 (on, match) 면 로컬층이 이긴다 · 로컬층 부재(채택자 구성)에서도 출하층만으로 동작.
  3. 비차단·상한 — `judge_recall` 은 어떤 입력에도 예외를 던지지 않고, 매칭 다수 시 상한 안으로 접히며 매칭 수를 값으로 싣는다.
  4. opencode plugin core 순수함수 자가검증(node) — `require` 성공 + `toolSignal` 의 2.x 도구 이름 값 + `extractPromptText` 미노출 +
     실 subprocess 출력-억제-다시 켜기 사이클 + 파손 경고 출력.
  5. codex 어댑터 — 실 캡처 fixture(`tests/fixtures/codex_0_147_0_live_hook_payloads.json`)로 도구
     이름 매핑·파손 경고·최종 합본 상한을 값으로 확인한다.
"""
from __future__ import annotations

from pm_engine.app import principle_recall
from pm_engine.domain import principle_rules
from pm_engine.infra import pm_paths

import importlib.util
import json
import shutil
import subprocess
from pathlib import Path

import pytest


REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"
PM_PRINCIPLES_PY = TOOLS / "pm_principles.py"
# 로더가 import 하는 엔진 패키지(콘솔·공용 읽기·repo 파일). 채택자 트리엔 항상 함께 있으므로
# 사본 fixture 도 같이 깔아야 실제 구성과 같아진다.
ENGINE_PACKAGE = "pm_engine"
CANONICAL_REGISTRY = REPO / ".project_manager" / "wiki" / "pm_principles.md"
CODEX_DISPATCHER_PY = REPO / "templates" / "codex" / ".codex" / "pm_orch_codex.py"
CODEX_LIVE_HOOK_FIXTURE = REPO / "tests" / "fixtures" / "codex_0_147_0_live_hook_payloads.json"


def _write_engine_tools(tools_dir: Path) -> None:
    """tmp 채택자 트리의 `.project_manager/tools/` 에 로더와 그 형제 공용 모듈을 배치한다."""
    tools_dir.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(PM_PRINCIPLES_PY, tools_dir / "pm_principles.py")
    shutil.copytree(TOOLS / ENGINE_PACKAGE, tools_dir / ENGINE_PACKAGE,
                    ignore=shutil.ignore_patterns("__pycache__"), dirs_exist_ok=True)
    shutil.copyfile(TOOLS / "python_floor.py", tools_dir / "python_floor.py")


def _load_module():
    spec = importlib.util.spec_from_file_location("pm_principles_under_test", PM_PRINCIPLES_PY)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


@pytest.fixture(scope="module")
def m():
    return _load_module()


def _load_codex_dispatcher():
    spec = importlib.util.spec_from_file_location("codex_dispatcher_under_test", CODEX_DISPATCHER_PY)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


@pytest.fixture(scope="module")
def codex():
    return _load_codex_dispatcher()


def _codex_live_bash_event() -> dict:
    """라이브 캡처 fixture(codex-cli 0.147.0)의 유일한 Bash PreToolUse 이벤트."""
    data = json.loads(CODEX_LIVE_HOOK_FIXTURE.read_text(encoding="utf-8"))
    events = [event for event in data["events"] if event.get("tool_name") == "Bash"]
    assert len(events) == 1, events
    return dict(events[0])


def _write_registry(root: Path, text: str, *, local: str | None = None) -> None:
    wiki = root / ".project_manager" / "wiki"
    wiki.mkdir(parents=True, exist_ok=True)
    (wiki / "pm_principles.md").write_text(text, encoding="utf-8")
    if local is not None:
        (wiki / "pm_principles.local.md").write_text(local, encoding="utf-8")


# ── 1. 파서 일치 ──────────────────────────────────────────────────────────

def test_tagged_item_parses_as_recall_with_on_and_match(m, tmp_path):
    _write_registry(tmp_path, (
        "#### 번들\n"
        "- `[shell: git\\s+push]` 규칙 본문. 어기면 깨진다.\n"
    ))
    rules = principle_recall.load(pm_paths.home_at(tmp_path))
    assert len(rules) == 1
    rule = rules[0]
    assert rule.on == "shell"
    assert rule.match == "git\\s+push"
    assert rule.text == "규칙 본문. 어기면 깨진다."


def test_untagged_item_parses_as_judgment(m, tmp_path):
    _write_registry(tmp_path, (
        "#### 번들\n"
        "- 태그 없는 판단 원칙. 어기면 깨진다.\n"
    ))
    rules = principle_recall.load(pm_paths.home_at(tmp_path))
    assert len(rules) == 1
    assert rules[0].on is None
    assert rules[0].match is None


@pytest.mark.parametrize("broken_line", [
    "- `[unknown-on: x]` 잘못된 on 값.",       # on 이 닫힌 4어휘 밖
    "- `[shell x]` 콜론 없음.",                 # 태그 문법 파손
    "- `[shell: (unclosed]` 정규식 오류.",      # 정규식 컴파일 실패
])
def test_broken_tag_is_excluded_and_not_silently_a_pass(m, tmp_path, broken_line):
    """파손 항목은 규칙 목록에서 빠지고(judge_recall 이 아무것도 매칭 안 함), 판정 불능은
    `judge_recall` 의 `broken` 필드로 출력된다 — 조용한 통과가 아니다."""
    _write_registry(tmp_path, f"#### 번들\n{broken_line}\n")
    rules = principle_recall.load(pm_paths.home_at(tmp_path))
    assert rules == ()
    result = principle_recall.judge_recall(pm_paths.home_at(tmp_path), on='shell', text='git push', seen=set())
    assert result is not None
    assert result.get("broken", 0) >= 1
    assert result["count"] == 0


def test_blank_and_non_item_lines_are_ignored(m, tmp_path):
    _write_registry(tmp_path, (
        "# 표제\n\n"
        "산문 한 줄(항목 아님).\n\n"
        "#### 번들\n"
        "- 유효한 판단 원칙. 어기면 깨진다.\n"
    ))
    rules = principle_recall.load(pm_paths.home_at(tmp_path))
    assert len(rules) == 1


def test_missing_registry_file_yields_zero_rules_not_an_error(m, tmp_path):
    """레지스트리 파일 자체가 없어도(신선한 트리) load 는 예외 없이 빈 튜플."""
    rules = principle_recall.load(pm_paths.home_at(tmp_path))
    assert rules == ()
    assert principle_recall.judge_recall(pm_paths.home_at(tmp_path), on='shell', text='git push', seen=set()) is None


def test_empty_registry_file_yields_zero_rules(m, tmp_path):
    """파일은 존재하되 내용이 빈 문자열이면(부재와 다른 경계) 규칙 0건."""
    _write_registry(tmp_path, "")
    assert (tmp_path / ".project_manager" / "wiki" / "pm_principles.md").is_file()
    rules = principle_recall.load(pm_paths.home_at(tmp_path))
    assert rules == ()
    assert principle_recall.judge_recall(pm_paths.home_at(tmp_path), on='shell', text='git push', seen=set()) is None


def test_crlf_line_endings_parse_the_same_as_lf(m, tmp_path):
    """CRLF 로 저장된 레지스트리도 LF 와 같은 규칙을 낸다(universal newline 읽기)."""
    text = "#### 번들\r\n- `[shell: git\\s+push]` 규칙 본문. 어기면 깨진다.\r\n"
    _write_registry(tmp_path, text)
    raw = (tmp_path / ".project_manager" / "wiki" / "pm_principles.md").read_bytes()
    assert b"\r\n" in raw  # 실제로 CRLF 로 기록됐다(테스트 전제 확인)
    rules = principle_recall.load(pm_paths.home_at(tmp_path))
    assert len(rules) == 1
    assert rules[0].on == "shell"
    assert rules[0].text == "규칙 본문. 어기면 깨진다."


def test_duplicate_item_within_the_same_file_last_one_wins(m, tmp_path):
    """같은 (on, match) 항목이 한 파일 안에서 두 번 나오면(오타 재등록 등) 나중 것이 이긴다 —
    로컬층이 출하층을 덮는 것과 같은 last-wins 규칙이 같은 층 안에서도 성립한다."""
    _write_registry(tmp_path, (
        "#### 번들\n"
        "- `[shell: git\\s+push]` 첫 번째 문구.\n"
        "- `[shell: git\\s+push]` 두 번째 문구(이게 이긴다).\n"
    ))
    rules = principle_recall.load(pm_paths.home_at(tmp_path))
    assert len(rules) == 1
    assert rules[0].text == "두 번째 문구(이게 이긴다)."


def test_judge_recall_text_at_exact_10000_char_cap_is_not_summarized(m, tmp_path):
    """실제 `_MAX_INJECT_CHARS`(10,000) 경계 — 정확히 상한이면 원문 그대로다(monkeypatch 아님)."""
    fixed_len = len(principle_rules._INJECT_PREFIX) + 3  # f"{prefix} - {rule_text}" 의 고정 부분(공백 1 + "- ").
    body = "x" * (principle_rules._MAX_INJECT_CHARS - fixed_len)
    _write_registry(tmp_path, f"#### 번들\n- `[shell: git]` {body}\n")
    result = principle_recall.judge_recall(pm_paths.home_at(tmp_path), on='shell', text='git', seen=set())
    assert result is not None
    assert len(result["text"]) == principle_rules._MAX_INJECT_CHARS
    assert "매칭" not in result["text"]  # 요약으로 접히지 않았다.


def test_judge_recall_text_at_10001_chars_is_summarized_not_truncated(m, tmp_path):
    """상한을 딱 1자 넘기면(10,001) 원문을 자르지 않고 매칭 수 요약으로 접힌다."""
    fixed_len = len(principle_rules._INJECT_PREFIX) + 3
    body = "x" * (principle_rules._MAX_INJECT_CHARS - fixed_len + 1)
    _write_registry(tmp_path, f"#### 번들\n- `[shell: git]` {body}\n")
    result = principle_recall.judge_recall(pm_paths.home_at(tmp_path), on='shell', text='git', seen=set())
    assert result is not None
    assert "매칭 1건" in result["text"]
    assert len(result["text"]) < principle_rules._MAX_INJECT_CHARS
    assert "x" * 50 not in result["text"]  # 원문이 절단된 채로 남지 않았다(요약으로 대체).


# ── 2. 층 합성 ────────────────────────────────────────────────────────────

def test_local_layer_overrides_shipped_rule_with_same_match(m, tmp_path):
    _write_registry(
        tmp_path,
        "#### 공유\n- `[shell: git\\s+push]` 출하층 문구.\n",
        local="#### 로컬\n- `[shell: git\\s+push]` 로컬층 문구.\n",
    )
    rules = principle_recall.load(pm_paths.home_at(tmp_path))
    assert len(rules) == 1
    assert rules[0].text == "로컬층 문구."
    assert rules[0].layer == "local"


def test_local_layer_adds_distinct_rule_without_dropping_shipped(m, tmp_path):
    _write_registry(
        tmp_path,
        "#### 공유\n- `[shell: git\\s+push]` 출하층 문구.\n",
        local="#### 로컬\n- 로컬 전용 판단 원칙.\n",
    )
    rules = principle_recall.load(pm_paths.home_at(tmp_path))
    assert len(rules) == 2
    texts = {rule.text for rule in rules}
    assert texts == {"출하층 문구.", "로컬 전용 판단 원칙."}


def test_adopter_shape_without_local_file_uses_shipped_only(m, tmp_path):
    """로컬층 파일이 아예 없는 채택자 구성에서도 출하층만으로 정상 동작한다."""
    _write_registry(tmp_path, "#### 공유\n- `[edit: tests/]` 출하 문구.\n")
    assert (tmp_path / ".project_manager" / "wiki" / "pm_principles.local.md").exists() is False
    rules = principle_recall.load(pm_paths.home_at(tmp_path))
    assert len(rules) == 1
    result = principle_recall.judge_recall(pm_paths.home_at(tmp_path), on='edit', text='tests/test_x.py', seen=set())
    assert result is not None and result["count"] == 1


# ── 3. 비차단 · 상한 ──────────────────────────────────────────────────────

@pytest.mark.parametrize(
    "text", ["", "\x00\x01binary-ish\xff", "x" * 100_000],
    ids=("empty", "binary", "long-100k"),
)
def test_judge_recall_never_raises_on_hostile_input(m, tmp_path, text):
    _write_registry(tmp_path, "#### 공유\n- `[shell: git]` 문구. 어기면 깨진다.\n")
    # 예외를 던지면 pytest 가 실패로 잡는다 — 호출 자체가 단언이다.
    principle_recall.judge_recall(pm_paths.home_at(tmp_path), on='shell', text=text, seen=set())


def test_judge_recall_unknown_on_kind_returns_none(m, tmp_path):
    _write_registry(tmp_path, "#### 공유\n- `[shell: git]` 문구.\n")
    assert principle_recall.judge_recall(pm_paths.home_at(tmp_path), on='not-a-real-kind', text='git', seen=set()) is None


def test_judge_recall_dedups_against_seen(m, tmp_path):
    _write_registry(tmp_path, "#### 공유\n- `[shell: git\\s+push]` 문구. 어기면 깨진다.\n")
    first = principle_recall.judge_recall(pm_paths.home_at(tmp_path), on='shell', text='git push', seen=set())
    assert first["count"] == 1
    seen = set(first["keys"])
    second = principle_recall.judge_recall(pm_paths.home_at(tmp_path), on='shell', text='git push', seen=seen)
    assert second is None or second["count"] == 0


def test_judge_recall_caps_rendered_text_and_reports_match_count(m, tmp_path, monkeypatch):
    """상한을 넘길 매칭이면 잘라내지 말고 매칭 수를 값으로 싣는다."""
    monkeypatch.setattr(principle_rules, "_MAX_INJECT_CHARS", 10)
    _write_registry(tmp_path, (
        "#### 공유\n"
        "- `[shell: git]` 아주 긴 규칙 본문 하나 — 상한을 넘기기에 충분한 길이로 채운다. 어기면 깨진다.\n"
    ))
    result = principle_recall.judge_recall(pm_paths.home_at(tmp_path), on='shell', text='git push', seen=set())
    assert result is not None
    assert result["count"] == 1
    assert "매칭 1건" in result["text"]
    assert len(result["text"]) <= 200  # 원문 그대로가 아니라 요약으로 접혔다.


def test_broken_registry_pattern_is_undecidable_not_a_pass(m, tmp_path):
    """파손 항목이 섞여도 정상 항목 판정은 그대로 살아 있고, broken 건수가 함께 출력된다."""
    _write_registry(tmp_path, (
        "#### 공유\n"
        "- `[shell: (unclosed]` 파손 항목.\n"
        "- `[shell: git\\s+push]` 정상 항목. 어기면 깨진다.\n"
    ))
    result = principle_recall.judge_recall(pm_paths.home_at(tmp_path), on='shell', text='git push', seen=set())
    assert result is not None
    assert result["count"] == 1
    assert result.get("broken", 0) == 1


def test_broken_registry_warning_is_carried_in_the_single_text_field_all_adapters_inject(m, tmp_path):
    """매칭 0 이어도 파손이 있으면 `text` 가 비지 않는다 — 세 어댑터 모두 `result.text` 하나만
    보고 주입하므로(F-004), 파손 경고가 이 필드에 없으면 무출력으로 사라진다."""
    _write_registry(tmp_path, "#### 공유\n- `[shell: (unclosed]` 파손 항목.\n")
    result = principle_recall.judge_recall(pm_paths.home_at(tmp_path), on='shell', text='아무 텍스트나', seen=set())
    assert result is not None
    assert result["count"] == 0
    assert result.get("broken", 0) == 1
    assert result["text"] != ""
    assert "[principle-recall]" in result["text"]
    assert "파손" in result["text"]


# ── canonical 레지스트리 형태 값 확인 ────────────────────────────────────

def test_canonical_registry_recall_and_judgment_counts(m, tmp_path):
    """실 출하 레지스트리의 분류 건수 — RECALL 15(태그) · JUDGMENT 13(무태그)."""
    rules = principle_recall.load(pm_paths.home_at(REPO))
    recall = [rule for rule in rules if rule.on is not None]
    judgment = [rule for rule in rules if rule.on is None]
    assert len(recall) == 15, [rule.match for rule in recall]
    assert len(judgment) == 13
    for rule in recall:
        assert rule.on in principle_rules.ON_VALUES


def test_canonical_registry_recall_matches_have_no_private_reference(m, tmp_path):
    """레지스트리 문구에 티켓/세션/날짜 좌표를 담지 않는다(사설 참조 가드의 보조 값 확인)."""
    import re
    rules = principle_recall.load(pm_paths.home_at(REPO))
    forbidden = re.compile(r"T-\d{4}|PM\s*\d+차|20\d\d-\d\d-\d\d")
    offenders = [rule.text for rule in rules if forbidden.search(rule.text)]
    assert offenders == []


def test_canonical_delegate_rule_requires_contracts_for_every_finding():
    """v3 parser와 원칙 문구가 severity 무관 계약 범위에서 갈리지 않는다."""
    text = CANONICAL_REGISTRY.read_text(encoding="utf-8")
    rule = next(
        line for line in text.splitlines()
        if line.startswith("- `[delegate: architect|developer|code-reviewer]`")
    )
    assert "severity와 무관하게 모든 finding마다" in rule
    assert "reviewer는 must-fix마다" not in rule
    assert "완전성·실행 가능성을 포함해 읽기로 판정 가능한 차단 사유를" in rule


def test_delegator_grants_equal_authority_is_registered(m, tmp_path):
    """위임 권한 동등 규칙이 레지스트리 항목으로 실려 있고 위임 종류에서 회상된다 (T-0887).

    카드 산문만으로는 하네스가 바뀌면 규칙이 사라진다 — 세 하네스가 공유하는 이 표에 있어야
    코덱스·오픈코드가 PM 일 때도 같은 규칙을 받는다.
    """
    rules = principle_recall.load(pm_paths.home_at(REPO))
    matched = [rule for rule in rules
               if "위임자는 피위임자에게 자신과 같은 권한을 준다" in rule.text]
    assert len(matched) == 1, [rule.text[:40] for rule in rules]
    rule = matched[0]
    assert "위임 방향·하네스 조합 무관" in rule.text
    assert rule.on == "edit"
    # 위임을 말하는 편집에서 실제로 회상된다(태그가 하네스 이름만 보면 이 종류를 놓친다).
    for probe in ("delegate 경로를 고친다", "위임 경로를 고친다", "codex argv"):
        recalled = principle_recall.judge_recall(pm_paths.home_at(REPO), on='edit', text=probe)
        assert recalled is not None, probe
        assert "같은 권한을 준다" in recalled["text"], probe


def test_canonical_registry_loads_from_each_shipped_target(m, tmp_path):
    """3타깃 사본 각자의 트리에서 로더가 항목을 읽는다(값으로 확인 — 채택자 관점)."""
    for target in ("claude_code", "codex", "opencode"):
        target_root = REPO / "templates" / target
        rules = principle_recall.load(pm_paths.home_at(target_root))
        assert len(rules) == 28, target


# ── engine.manifest 일치 ──────────────────────────────────────────────────

_MANIFEST_PATHS = (
    REPO / ".project_manager" / "engine.manifest",
    REPO / "templates" / "claude_code" / ".project_manager" / "engine.manifest",
    REPO / "templates" / "codex" / ".project_manager" / "engine.manifest",
    REPO / "templates" / "opencode" / ".project_manager" / "engine.manifest",
)


def _manifest_entry_paths(text: str) -> set[str]:
    """manifest 텍스트의 등재 경로 집합 (주석·빈 줄·`@마커` 제거)."""
    return {line.split()[0] for line in text.splitlines()
            if line.strip() and not line.lstrip().startswith("#")}


def _covered_by_current_entry(path: str, current_paths: set[str]) -> bool:
    """상위 디렉터리 등재가 그 경로를 계속 동기하는가 — 그러면 등재 소실이 아니다.

    부모 등재가 없는 경로(개별 등록된 `.project_manager/tools/*.py` 등)가 빠지면 그대로 red 다.
    소스 동등성은 보지 않는다 — `@source` 값은 variant manifest parity 가드
    (`test_manifest_template_parity`·`test_opencode_adapter_parity`) 소관이다."""
    parts = path.split("/")
    return any("/".join(parts[:i]) in current_paths for i in range(1, len(parts)))


@pytest.mark.parametrize("manifest_path", _MANIFEST_PATHS, ids=lambda p: p.relative_to(REPO).as_posix())
def test_manifest_bare_entries_are_a_superset_of_the_pre_regression_baseline(manifest_path):
    """rebase 충돌 해소가 manifest 를 통째로 교체하면서 기존 등재(`private_refs.py` 등)를
    지운 회귀를 막는다 — `task/main` 커밋 시점의 등재 경로 집합이 이 브랜치 manifest 등재 집합의
    부분집합이어야 한다(누락 0). `task/main` 참조가 이 환경에 없으면(fresh clone·다른 워크트리)
    비교 기준이 없다는 뜻이라 skip 한다 — 이 검증은 이 저장소의 이 시점(rebase 직후)을
    겨냥한 값 확인이다."""
    rel = manifest_path.relative_to(REPO).as_posix()
    current_text = manifest_path.read_text(encoding="utf-8")
    current_paths = _manifest_entry_paths(current_text)
    retired = ".project_manager/tools/private_refs.py"
    assert retired not in current_paths
    assert ("# pm-retired-path: " + retired + " -> "
            ".project_manager/tools/pm_engine/domain/private_refs.py") in current_text
    engine_root = manifest_path.parent.parent
    assert not (engine_root / retired).exists()
    assert ".project_manager/tools/pm_engine" in current_paths
    for name in ("domain/private_refs.py", "infra/private_surface.py"):
        assert (engine_root / ".project_manager/tools/pm_engine" / name).is_file()
    baseline = subprocess.run(
        ["git", "show", f"task/main:{rel}"],
        cwd=str(REPO), capture_output=True, text=True, timeout=10,
    )
    if baseline.returncode != 0:
        pytest.skip(f"task/main 참조 없음 — 이 환경에선 기준선 비교 불가: {baseline.stderr.strip()}")
    # 재는 것은 **등재 경로가 사라졌는가** 하나다 — 주석 문면과 `@source` 값은 등재가 아니라
    # variant manifest parity 가드의 소관이다.
    missing = {path for path in _manifest_entry_paths(baseline.stdout) - current_paths
               if not _covered_by_current_entry(path, current_paths)}
    # 선언된 retire는 기존 bare 파일과 그 이름을 설명하던 주석의 의도적 제거다. 그 밖의
    # baseline 행은 계속 부분집합이어야 하므로 rename이 unrelated manifest 누락을 가리지 않는다.
    retired_olds = {
        line.split(":", 1)[1].split("->", 1)[0].strip()
        for line in current_text.splitlines()
        if line.startswith("# pm-retired-path:")
    }
    missing -= retired_olds
    assert not missing, f"{rel} 에서 task/main 대비 누락된 등재: {sorted(missing)}"
    # 이번 라운드의 두 신규 bare 등재도 값으로 함께 확인한다(F-001 이 지운 두 항목).
    assert ".project_manager/tools/pm_principles.py" in current_paths
    assert ".project_manager/wiki/pm_principles.md" in current_paths


# ── 4. opencode plugin core 순수함수 자가검증(node) ──────────────────────

_OPENCODE_LIB = REPO / "templates" / "opencode" / ".opencode" / "lib"
_PRINCIPLE_RECALL_CORE = _OPENCODE_LIB / "principle-recall-core.cjs"
_NODE = shutil.which("node")


def _run_node_check(script: str) -> str:
    return subprocess.run(
        [_NODE, "-e", script],
        cwd=str(_OPENCODE_LIB),
        capture_output=True,
        text=True,
        timeout=30,
    ).stdout


def test_opencode_principle_recall_core_requires_cleanly_in_node():
    if _NODE is None:
        pytest.skip("node 없음 — require 검증 skip")
    out = _run_node_check(
        'require("./principle-recall-core.cjs"); console.log("REQUIRE_OK");'
    )
    assert "REQUIRE_OK" in out, f"core 모듈 require 실패: {out!r}"


def test_opencode_principle_recall_core_pure_functions_selfcheck():
    """toolSignal 순수함수와 플러그인 정의 모양을 opencode 런타임 없이 검증(node)."""
    if _NODE is None:
        pytest.skip("node 없음 — 순수 로직 자가검증 skip(정적 검증만 적용)")
    script = r"""
const m = require("./principle-recall-core.cjs");
const assert = require("node:assert");

assert.deepStrictEqual(
  m.toolSignal("shell", {command: "git push"}),
  {on: "shell", text: "git push"},
);
assert.deepStrictEqual(
  m.toolSignal("edit", {path: "tests/test_x.py"}),
  {on: "edit", text: "tests/test_x.py"},
);
assert.deepStrictEqual(
  m.toolSignal("subagent", {agent: "developer"}),
  {on: "delegate", text: "developer"},
);
assert.strictEqual(m.toolSignal("read", {}), null);
assert.strictEqual(m.extractPromptText, undefined);
assert.strictEqual(typeof m.makePrincipleRecallPlugin, "function");
assert.strictEqual(m.PrincipleRecallPlugin.id, "pm.principle-recall");
assert.strictEqual(typeof m.PrincipleRecallPlugin.setup, "function");
console.log("SELFCHECK_OK");
"""
    out = _run_node_check(script)
    assert "SELFCHECK_OK" in out, out


# ── 5. codex 어댑터 — 실 캡처 fixture 값 확인 ─────────────────────────────

def _write_codex_root(root: Path, registry_text: str) -> None:
    """codex `_load_principles(root)` 가 읽는 실 파일 트리를 tmp root 에 배치한다."""
    wiki = root / ".project_manager" / "wiki"
    wiki.mkdir(parents=True, exist_ok=True)
    (wiki / "pm_principles.md").write_text(registry_text, encoding="utf-8")
    _write_engine_tools(root / ".project_manager" / "tools")


def test_codex_principle_recall_envelope_surfaces_broken_registry_warning(codex, tmp_path):
    """codex `principle_recall_envelope` 도 파손 경고를 무출력으로 버리지 않는다 — 비차단이라
    `decision` 키가 없다(codex 쪽의 "rc0" 과 같은 구조: 판정을 막지 않는 엔벨로프 형태)."""
    _write_codex_root(tmp_path, "#### 공유\n- `[shell: (unclosed]` 파손 항목.\n")
    payload = {"hook_event_name": "UserPromptSubmit", "prompt": "ls -la", "session_id": "sess-codex-broken"}
    envelope = codex.principle_recall_envelope(payload, tmp_path)
    assert envelope != {}
    assert "decision" not in envelope
    guidance = envelope["hookSpecificOutput"]["additionalContext"]
    assert "[principle-recall]" in guidance
    assert "파손" in guidance


def test_codex_cap_envelope_additional_context_at_exact_cap_is_untouched(codex):
    """실제 `CODEX_ADDITIONAL_CONTEXT_MAX_CHARS`(10,000) 경계 — 정확히 상한이면 원문 그대로다."""
    cap = codex.CODEX_ADDITIONAL_CONTEXT_MAX_CHARS
    text = "x" * cap
    envelope = {"hookSpecificOutput": {"hookEventName": "PreToolUse", "additionalContext": text}}
    result = codex._cap_envelope_additional_context(envelope)
    assert result["hookSpecificOutput"]["additionalContext"] == text


def test_codex_cap_envelope_additional_context_over_by_one_char_is_summarized(codex):
    """상한을 딱 1자 넘기면(10,001) 원문을 자르지 않고 생략 표시로 줄인다(원문 잔존 없음)."""
    cap = codex.CODEX_ADDITIONAL_CONTEXT_MAX_CHARS
    text = "x" * (cap + 1)
    envelope = {"hookSpecificOutput": {"hookEventName": "PreToolUse", "additionalContext": text}}
    result = codex._cap_envelope_additional_context(envelope)
    capped = result["hookSpecificOutput"]["additionalContext"]
    assert len(capped) <= cap
    assert "x" * 50 not in capped
    assert "[principle-recall]" in capped


def test_codex_merge_hook_envelopes_caps_the_single_answer_early_return_path(codex):
    """`len(answered) == 1` 조기 반환 경로도 최종 상한을 강제한다(다중 합본을 안 거쳤다고 예외
    아님 — F-006 은 이 경로가 무제한이었다)."""
    cap = codex.CODEX_ADDITIONAL_CONTEXT_MAX_CHARS
    text = "x" * (cap + 1)
    merged = codex.merge_hook_envelopes([
        {"hookSpecificOutput": {"hookEventName": "PreToolUse", "additionalContext": text}},
    ])
    assert len(merged["hookSpecificOutput"]["additionalContext"]) <= cap


def test_codex_merge_hook_envelopes_caps_the_combined_multi_answer_path(codex):
    """짧은 응답(ctx-warn) + 거의 상한까지 찬 응답(recall) 을 합치면 총합이 상한을 넘긴다
    (리뷰 실측 10,091 재현 — recall 단독 상한과 별개로 합본 뒤 재검사가 없었다). 원문을 그대로
    자르지 않고 생략 표시로 줄인다(비차단 — `decision` 키 없음)."""
    cap = codex.CODEX_ADDITIONAL_CONTEXT_MAX_CHARS
    warn = {"hookSpecificOutput": {"hookEventName": "PreToolUse", "additionalContext": "ctx-warn 안내"}}
    recall = {"hookSpecificOutput": {"hookEventName": "PreToolUse", "additionalContext": "x" * cap}}
    merged = codex.merge_hook_envelopes([warn, recall])
    combined = merged["hookSpecificOutput"]["additionalContext"]
    assert len(combined) <= cap
    assert "x" * 50 not in combined
    assert "decision" not in merged


def test_package_principles_home_isolates_data_and_markers(tmp_path):
    from pm_engine.app import principle_recall
    from pm_engine.infra import pm_paths, principle_store
    code = tmp_path / 'code'
    first = pm_paths.home_at(code, pm_home=tmp_path / 'first')
    second = pm_paths.home_at(code, pm_home=tmp_path / 'second')
    for h, text in [(first, 'first'), (second, 'second')]:
        wiki = pm_paths.wiki_dir(h)
        wiki.mkdir(parents=True)
        (wiki / 'pm_principles.md').write_text('#### rules\n- `[shell: git]` ' + text + '\n', encoding='utf-8')
    first_result = principle_recall.judge_recall(first, on='shell', text='git status')
    second_result = principle_recall.judge_recall(second, on='shell', text='git status')
    assert 'first' in first_result['text'] and 'second' in second_result['text']
    principle_store.record_seen_marker(first, 'same-session', first_result['keys'])
    assert principle_store.load_seen_marker(first, 'same-session') == set(first_result['keys'])
    assert principle_store.load_seen_marker(second, 'same-session') == set()
    assert not (code / '.project_manager' / '.local').exists()


def test_codex_recall_uses_package_without_flat_principles_cli(codex, tmp_path):
    wiki = tmp_path / '.project_manager' / 'wiki'
    wiki.mkdir(parents=True)
    (wiki / 'pm_principles.md').write_text(
        '#### rules\n- `[shell: git]` shell rule\n- `[prompt: git]` package rule\n', encoding='utf-8')
    assert not (tmp_path / '.project_manager' / 'tools' / 'pm_principles.py').exists()
    document = json.loads(CODEX_LIVE_HOOK_FIXTURE.read_text(encoding='utf-8'))
    prompt_event = dict(next(e for e in document['first_turn_events'] if e['hook_event_name'] == 'UserPromptSubmit'))
    prompt_event['prompt'] = 'git status'
    result = codex.principle_recall_envelope(prompt_event, tmp_path)
    assert result['hookSpecificOutput']['hookEventName'] == 'UserPromptSubmit'
    context = result['hookSpecificOutput']['additionalContext']
    assert 'package rule' in context and 'shell rule' not in context
    shell_event = _codex_live_bash_event()
    shell_event.pop('agent_id', None)
    shell_event.pop('agent_type', None)
    shell_event['tool_input'] = {'command': 'git status'}
    assert codex.principle_recall_envelope(shell_event, tmp_path) == {}
