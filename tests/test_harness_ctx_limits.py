"""하네스 사용 한도·압축 비율 반영 (T-0923 AT-001~AT-011·AT-023 · 리뷰 F-001~F-003 · T-0943 AT-001~AT-005 · T-0955 AT-001~AT-005).

local.conf 의 하네스별 사용 한도 W(`harness.<이름>.ctx_window_tokens`)와 세 비율(쓴 %)로 하네스 설정
파일 세 종류에 압축 지점을 쓰는 엔진 함수(`app.harness_ctx.apply_harness_ctx` 와 그 부품)를 잰다. 모델 한도 C 는
적용 시점에 한 번 조회해 압축 한도 기록(`local_conf.CTX_BUDGET_RELPATH`)에 고정한다.

입력은 **실제 출하 템플릿**(`templates/*/` 의 settings.json·config.toml·opencode.jsonc)과 그 변형이다 —
지어낸 설정 문서만으로 바이트 보존·고정점을 단언하지 않는다. opencode 전역 설정 폴더는 늘 `tmp_path`
아래 폴더를 `opencode_config_dir` 로 넘기고 실제 `~/.config/opencode` 를 읽지 않는다.

검증 항목:
  1. 검사 — 위반을 모두 모아 한 번에 거부한다(비율 순서·범위·하네스별 규칙).
  2. 목표값 — 압축 지점 P = floor(W × compact_at / 100), opencode reserved = W − P.
  3. 파일 형식별 반영 — 바뀌는 바이트는 관리 키 자리(없어서 넣는 멤버·쉼표 포함)뿐이고 멱등이다.
  4. opencode 대상 모델 — 전역 두 파일(읽기만)과 프로젝트 파일의 합집합.
  5. 이전 계획 — 남은 % → 쓴 %, 공통 한도 → 하네스별 한도.
  6. 보고 채널·기록 — 관리 키는 기능 표에서 빠지고, 무편집 증언은 반영 뒤에도 유지된다.
  7. 적용 시점 고정(T-0943) — 기록 형식·읽기 계약·도구별 C 조회. 조회는 교체 지점
     (`_read_harness_ctx_metadata`·`_ctx_claude_threshold`·`_ctx_native_protocol`)만 바꾸고 실제 CLI 를
     부르지 않는다. 항목 1~6 은 고정 C(`_manager_home.known_ctx_overrides`)로 돈다.
"""
from __future__ import annotations

from pm_engine.domain import jsonc
from pm_engine.cli import config_cmd

from pm_engine.domain import install_rules
from pm_engine.infra import install_conf

import difflib
import hashlib
import importlib.util
import json
import os
import shutil
import sys
import tomllib
from pathlib import Path

import pytest

from _fake_opencode import calls, install_fake_opencode, listing_for, path_with
from _manager_home import _known_ctx_installation, known_ctx_overrides
from _opencode_model import SHIPPED_MODEL, SHIPPED_MODEL_ID
from _win_skip import posix_bash_supported
from pm_engine.domain import conf_schema
from pm_engine.infra import conf_store
from pm_engine.infra import fs
from pm_engine.app import adapter_report
from pm_engine.app import harness_ctx
from pm_engine.app import import_fill
from pm_engine.infra import adapter_baseline
from pm_engine.infra import adapter_documents
from pm_engine.app import conf_apply
from pm_engine.app import update_adapters
from pm_engine.infra import pm_paths
from pm_engine.infra.harness import contract
from pm_engine.cli import config_install

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"
TEMPLATES = REPO / "templates"
TEMPLATE_FILES = {
    "claude": (TEMPLATES / "claude_code" / ".claude" / "settings.json", ".claude/settings.json"),
    "codex": (TEMPLATES / "codex" / ".codex" / "config.toml", ".codex/config.toml"),
    "opencode": (TEMPLATES / "opencode" / ".opencode" / "opencode.jsonc",
                 ".opencode/opencode.jsonc"),
}
GLM = ("provider", "ollama", "models", SHIPPED_MODEL_ID, "limit")
# PC 마다 다른 값(사용 한도에서 나온 값)을 쓰는 PC 전용 파일 — git 이 추적하지 않는다.
LOCAL_FILES = {"claude": ".claude/settings.local.json", "opencode": ".opencode/opencode.json"}


def _old_generation_claude_settings() -> str:
    """옛 판 설치의 추적 설정 파일 — PC 값 `autoCompactWindow` 가 추적 파일에 있던 꼴."""
    shipped = TEMPLATE_FILES["claude"][0].read_text(encoding="utf-8")
    anchor = '  "autoCompactEnabled": true,\n'
    assert shipped.count(anchor) == 1
    return shipped.replace(anchor, anchor + '  "autoCompactWindow": 180000,\n', 1)


def _load(name: str):
    spec = importlib.util.spec_from_file_location(f"harness_ctx_{name}", TOOLS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# 모델 한도 조회의 실제 함수 — 항목 7 의 조회 시험은 고정 값 대신 이 함수로 되돌려 교체 지점 아래를 잰다.
_REAL_CTX_QUERIES = {name: getattr(harness_ctx, name)
                     for name in ("_read_harness_ctx_metadata", "_ctx_claude_threshold")}


def _use_real_ctx_queries(monkeypatch) -> None:
    """이 시험에서 모델 한도 조회를 실제 함수로 되돌린다(교체 지점은 그 아래 `_ctx_native_protocol` 등)."""
    for name, function in _REAL_CTX_QUERIES.items():
        monkeypatch.setattr(harness_ctx, name, function)


@pytest.fixture(scope="module")
def local_conf():
    return conf_store


@pytest.fixture(autouse=True)
def _known_capacity(monkeypatch):
    """항목 1~6 의 모델 한도 — C 200,000 · 모델 창 232,000 · Claude 압축 예약 0(autoCompactWindow = P)."""
    for name, override in known_ctx_overrides(capacity=200000, context=232000).items():
        monkeypatch.setattr(harness_ctx, name, override)


def _project(tmp_path: Path, *, conf: str = "", harnesses=("claude", "codex", "opencode"),
             texts: dict[str, str] | None = None) -> Path:
    """출하 템플릿(또는 그 변형 텍스트)을 깐 프로젝트 트리 하나."""
    root = tmp_path / "project"
    (root / ".project_manager").mkdir(parents=True)
    (root / ".project_manager" / "local.conf").write_text(conf, encoding="utf-8")
    for harness in harnesses:
        template, relpath = TEMPLATE_FILES[harness]
        destination = root / relpath
        destination.parent.mkdir(parents=True, exist_ok=True)
        if texts and relpath in texts:
            destination.write_bytes(texts[relpath].encode("utf-8"))
        else:
            shutil.copyfile(template, destination)
    return root


def _global_dir(tmp_path: Path, files: dict[str, str] | None = None) -> Path:
    """opencode 전역 설정 폴더(테스트 소유) — 파일 이름 → 텍스트."""
    folder = tmp_path / "opencode-global"
    folder.mkdir(parents=True, exist_ok=True)
    for name, text in (files or {}).items():
        (folder / name).write_text(text, encoding="utf-8")
    return folder


def _apply(root: Path, config_dir: Path, *, write: bool = True):
    conf_path = root / ".project_manager" / "local.conf"
    planned = harness_ctx._harness_ctx_plan(root, harness_ctx._conf_values(conf_path, None), config_dir, {})
    for notice in planned.notices:
        print(notice, file=sys.stderr)
    if not write:
        return planned.lines
    with fs.local_conf_write_lock(conf_path):
        return harness_ctx.apply_harness_ctx(root, planned)[1]


def _jsonc(path: Path) -> dict:
    """엔진 JSONC 로더로 다시 읽는다(보고 채널이 쓰는 그 로더)."""
    return adapter_documents._load_adapter_config_document(path)


def _only_insertions(old: str, new: str) -> bool:
    """글자 단위로 old → new 가 **넣기만** 했는가(지우거나 바꾼 글자 0)."""
    matcher = difflib.SequenceMatcher(None, old, new, autojunk=False)
    return all(tag in ("equal", "insert") for tag, *_ in matcher.get_opcodes())


def _snapshot_fixture_bytes(root, *, excluded_names=()):
    """격리 fixture 바이트를 기존 열거 함수로 전수 확인한다."""
    repo_files = _load('pm_engine/infra/repo_files')
    entries = repo_files.list_repo_owned_entries(
        root, '.', mode=repo_files.OWNED,
        git_runner=lambda _args: (127, 'isolated fixture, filesystem oracle'),
    )
    return {entry.path.as_posix(): (root / entry.path).read_bytes()
            for entry in entries if (root / entry.path).is_file()
            and entry.path.name not in excluded_names}


def _sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


# ── AT-001 · AT-002 검사 ─────────────────────────────────────────────────────


def test_validate_collects_order_and_range_violations():
    """위반을 하나만 알리지 않는다 — 순서 위반과 100 미만 위반이 한 예외에 함께 실린다."""
    with pytest.raises(harness_ctx.HarnessCtxError) as caught:
        harness_ctx.validate_harness_ctx(
            {"ctx.checkpoint_at_pct": "80", "ctx.precompact_at_pct": "80",
             "ctx.compact_at_pct": "100"}, frozenset())
    violations = caught.value.violations
    assert len(violations) == 2, violations
    assert any("ctx.compact_at_pct=100" in line and "100 보다 작아야" in line
               for line in violations), violations
    assert any("ctx.checkpoint_at_pct=80" in line and "ctx.precompact_at_pct=80" in line
               and "작아야" in line for line in violations), violations
    assert all(line in str(caught.value) for line in violations)

    # 역방향 — 순서를 지킨 99 는 정상 값이다(Codex 가 없으면).
    harness_ctx.validate_harness_ctx(
        {"ctx.checkpoint_at_pct": "70", "ctx.precompact_at_pct": "80",
         "ctx.compact_at_pct": "99"}, frozenset({"claude", "opencode"}))
    harness_ctx.validate_harness_ctx({}, frozenset({"claude", "codex", "opencode"}))

    for key in ("ctx.checkpoint_at_pct", "ctx.precompact_at_pct", "ctx.compact_at_pct"):
        for bad in ("0", "100", "abc", "1.5"):
            with pytest.raises(harness_ctx.HarnessCtxError) as caught:
                harness_ctx.validate_harness_ctx({key: bad}, frozenset())
            assert any(f"`{key}=" in line for line in caught.value.violations), (key, bad)


def test_validate_harness_specific_limits():
    """claude 압축 지점 범위·codex 95 규칙은 그 파일이 있을 때만, 한도 검사는 있는 하네스만."""
    # 입력 검사는 W만 검증한다. native P 범위는 C를 적용한 계획에서 검사한다.
    for window in ("199998", "2000002", "200000", "2000000"):
        harness_ctx.validate_harness_ctx({"harness.claude.ctx_window_tokens": window}, frozenset({"claude"}))
    harness_ctx.validate_harness_ctx({"ctx.compact_at_pct": "95"}, frozenset({"codex"}))

    for harness in ("claude", "codex", "opencode"):
        key = f"harness.{harness}.ctx_window_tokens"
        for bad in ("0", "-1", "abc", "1.5"):
            with pytest.raises(harness_ctx.HarnessCtxError) as caught:
                harness_ctx.validate_harness_ctx({key: bad}, frozenset({harness}))
            assert any(f"`{key}={bad}`" in line for line in caught.value.violations)
    # 역방향 — 설정 파일이 없는 하네스의 한도는 검사하지 않는다(그 값은 어디에도 쓰이지 않는다).
    harness_ctx.validate_harness_ctx({"harness.codex.ctx_window_tokens": "abc"}, frozenset({"claude"}))


# ── AT-003 목표값 ────────────────────────────────────────────────────────────


def _old_generation_opencode_config() -> str:
    """옛 판 설치의 추적 opencode 설정 — PC 값 `compaction.reserved`·모델 `limit.input` 이 추적 파일에 있던 꼴."""
    shipped = TEMPLATE_FILES["opencode"][0].read_text(encoding="utf-8")
    provider, context = '  "provider": {\n', '            "context": 200000,\n'
    assert shipped.count(provider) == 1 and shipped.count(context) == 1
    return (shipped.replace(provider, '  "compaction": {\n    "reserved": 20000\n  },\n' + provider, 1)
            .replace(context, context + '            "input": 200000,\n', 1))


def test_apply_moves_pc_usage_limits_out_of_tracked_settings(tmp_path):
    """옛 판 설치의 반영은 PC 값(Claude `autoCompactWindow`, opencode `compaction.reserved`·`limit.input`)을 PC 전용
    파일에 쓰고 추적 파일에서 지운다. PC 마다 같은 값(`idleCompaction`)과 모델 `context`·`output` 은 추적 파일에
    남는다. 두 파일에 같은 키가 이미 있어도 추적 파일 쪽만 지우고 PC 전용 파일 값을 고친다."""
    root = _project(tmp_path, conf="ctx.compact_at_pct=85\n", texts={
        ".claude/settings.json": _old_generation_claude_settings(),
        ".opencode/opencode.jsonc": _old_generation_opencode_config()})
    (root / LOCAL_FILES["claude"]).write_text('{\n  "autoCompactWindow": 150000\n}\n', encoding="utf-8")
    config_dir = _global_dir(tmp_path)

    lines = _apply(root, config_dir)

    assert lines == (
        ".claude/settings.json autoCompactWindow 180000 → (지움)",
        ".codex/config.toml model_auto_compact_token_limit 180000 → 170000",
        f'.opencode/opencode.jsonc provider.ollama.models."{SHIPPED_MODEL_ID}".limit.input 200000 → (지움)',
        ".opencode/opencode.jsonc compaction.reserved 20000 → (지움)",
        ".claude/settings.local.json autoCompactWindow 150000 → 170000",
        f'.opencode/opencode.json provider.ollama.models."{SHIPPED_MODEL_ID}".limit.input (없음) → 200000',
        ".opencode/opencode.json compaction.reserved (없음) → 30000")
    claude = json.loads((root / ".claude" / "settings.json").read_text(encoding="utf-8"))
    assert "autoCompactWindow" not in claude and claude["idleCompaction"] is False
    assert (root / ".claude" / "settings.json").read_text(encoding="utf-8") == (
        TEMPLATE_FILES["claude"][0].read_text(encoding="utf-8"))
    opencode = _jsonc(root / ".opencode" / "opencode.jsonc")
    assert opencode["compaction"] == {}
    assert opencode["provider"]["ollama"]["models"][SHIPPED_MODEL_ID]["limit"] == {"context": 200000, "output": 32768}
    assert json.loads((root / LOCAL_FILES["claude"]).read_text(encoding="utf-8")) == {"autoCompactWindow": 170000}
    assert _jsonc(root / LOCAL_FILES["opencode"]) == {
        "provider": {"ollama": {"models": {SHIPPED_MODEL_ID: {"limit": {"input": 200000}}}}},
        "compaction": {"reserved": 30000}}
    assert _apply(root, config_dir) == ()


def test_targets_floor_and_reserved():
    """설정값은 도구 기록 항목(E·P·모델 행)에서 나온다 — Claude 창 = P + d, opencode reserved = E − P."""
    def entries(effective):
        point = effective * 90 // 100
        return {
            "claude": {"E": effective, "P": point, "models": [{"id": "m", "provider": "firstParty", "C": 400000,
                       "basis": {"model_window": 433000, "auto_compact_threshold": 400000}}]},
            "codex": {"E": effective, "P": point, "models": [{"id": "m", "provider": "openai", "C": 400000,
                      "basis": {"context_window": 1000000, "max_context_window": None,
                                "model_context_window": None, "percent": 40}}]},
            "opencode": {"E": effective, "P": point, "models": [{"id": SHIPPED_MODEL_ID, "provider": "ollama",
                         "C": 400000, "basis": {"context": 1000000, "output": 32000, "source": "fixture"}}]}}
    targets = harness_ctx.harness_ctx_targets(entries(200000))

    # PC 값은 PC 전용 파일 쪽, PC 마다 같은 값(idleCompaction)과 Codex 는 추적 파일 쪽이다.
    assert targets[".claude/settings.json"] == {("idleCompaction",): False}
    assert targets[".claude/settings.local.json"] == {("autoCompactWindow",): 213000}
    assert targets[".codex/config.toml"] == {
        ("model_auto_compact_token_limit",): 180000}
    assert targets[".opencode/opencode.jsonc"] == {}
    assert targets[".opencode/opencode.json"] == {(*GLM, "input"): 200000, ("compaction", "reserved"): 20000}
    assert harness_ctx.harness_ctx_removals(targets) == {
        ".claude/settings.json": (("autoCompactWindow",),),
        ".opencode/opencode.jsonc": ((*GLM, "input"), ("compaction", "reserved"))}

    odd = harness_ctx.harness_ctx_targets(entries(333333))
    assert odd[".claude/settings.local.json"][("autoCompactWindow",)] == 299999 + 33000   # 내림(반올림 300000 아님)
    assert odd[".codex/config.toml"][("model_auto_compact_token_limit",)] == 299999
    assert odd[".opencode/opencode.json"][("compaction", "reserved")] == 33334


# ── AT-004 · AT-005 · AT-006 파일 형식별 반영 ─────────────────────────────────


def test_apply_claude_settings_keeps_other_bytes(tmp_path):
    """재직렬화하지 않는다 — PC 전용 파일의 사용자 키·4칸 들여쓰기는 그대로이고 관리 키만 넣는다. 추적 설정
    파일은 쓰지 않는다."""
    four_space = json.dumps({"permissions": {"allow": ["Bash(make *)"]}}, indent=4) + "\n"
    root = _project(tmp_path, harnesses=("claude",))
    local = root / LOCAL_FILES["claude"]
    local.write_text(four_space, encoding="utf-8")
    tracked = root / ".claude" / "settings.json"
    tracked_before = tracked.read_bytes()
    config_dir = _global_dir(tmp_path)

    assert _apply(root, config_dir) == (
        ".claude/settings.local.json autoCompactWindow (없음) → 180000",)
    after = local.read_text(encoding="utf-8")
    inserted = ',\n    "autoCompactWindow": 180000'
    assert after.count(inserted) == 1
    assert after.replace(inserted, "", 1) == four_space, "관리 키 밖 바이트가 바뀌었다"
    assert json.loads(after)["autoCompactWindow"] == 180000
    assert tracked.read_bytes() == tracked_before
    assert _apply(root, config_dir) == (), "두 번째 반영이 또 바꿨다(멱등 아님)"

    # 값만 다른 기존 키 — 값 자리만 바뀐다.
    root2 = _project(tmp_path / "second", harnesses=("claude",), conf="ctx.compact_at_pct=85\n")
    local2 = root2 / LOCAL_FILES["claude"]
    local2.write_text('{\n  "autoCompactWindow": 180000\n}\n', encoding="utf-8")
    assert _apply(root2, config_dir) == (
        ".claude/settings.local.json autoCompactWindow 180000 → 170000",)
    assert local2.read_text(encoding="utf-8") == '{\n  "autoCompactWindow": 170000\n}\n'
    assert _apply(root2, config_dir) == ()


def test_apply_codex_config_top_level_keys(tmp_path):
    """두 키는 최상위에 들어간다 — 첫 표 뒤에 넣으면 `[features]` 아래 키가 된다."""
    shipped = TEMPLATE_FILES["codex"][0].read_text(encoding="utf-8")
    managed = "model_auto_compact_token_limit = 180000\n"
    assert shipped.count(managed) == 1
    # 앞 버전 채택자 파일: 한도 키 하나(900000)만 있고 뒤에 표가 하나 더 있다.
    previous = shipped.replace(managed, "model_auto_compact_token_limit = 900000\n", 1) + (
        "\n[tui]\n# 알림 표시\nnotifications = true\n")
    root = _project(tmp_path, harnesses=("codex",), texts={".codex/config.toml": previous})
    config_dir = _global_dir(tmp_path)
    path = root / ".codex" / "config.toml"

    lines = _apply(root, config_dir)
    assert lines == (".codex/config.toml model_auto_compact_token_limit 900000 → 180000",)
    after = path.read_text(encoding="utf-8")
    document = tomllib.loads(after)
    assert "model_context_window" not in document
    assert document["model_auto_compact_token_limit"] == 180000
    assert "model_context_window" not in document["features"]
    assert "model_context_window" not in document["tui"]
    assert after == previous.replace(
        "model_auto_compact_token_limit = 900000\n",
        "model_auto_compact_token_limit = 180000\n", 1), (
        "값 자리·넣은 한 줄 밖의 바이트(주석 포함)가 바뀌었다")
    comments = [line for line in previous.splitlines() if line.lstrip().startswith("#")]
    assert [line for line in after.splitlines() if line.lstrip().startswith("#")] == comments
    assert _apply(root, config_dir) == ()


def test_toml_bracket_lines_inside_multiline_values_are_not_the_first_table():
    """여러 줄 문자열·배열 안의 `[이름]` 꼴 줄은 표 머리가 아니다 — 관리 키를 그 값 안에 넣지 않는다.

    재현(2026-09-30 T-0923 수정 라운드 발견): 최상위 `notes = \"\"\"…\"\"\"` 안에 `[memo]` 줄이 있으면
    그 줄을 첫 표 머리로 보아 키 줄을 문자열 안에 넣었고, 반영할 때마다 다시 넣었다."""
    text = 'notes = """\n[memo]\n"""\nids = [\n  [3],\n  [4]\n]\n[features]\nhooks = true\n'
    new, old = harness_ctx._toml_set_top_level_integer(text, "model_context_window", 200000)
    assert old is None
    doc = tomllib.loads(new)
    assert doc["notes"] == "[memo]\n"
    assert doc["ids"] == [[3], [4]]
    assert doc["model_context_window"] == 200000
    assert "model_context_window" not in doc["features"]
    again, again_old = harness_ctx._toml_set_top_level_integer(new, "model_context_window", 200000)
    assert (again, again_old) == (new, "200000")


def test_apply_codex_config_crlf_and_quoted_table_headers(tmp_path):
    """표 머리 판정은 TOML 키 문법과 CRLF 줄 끝을 따른다 (T-0923 리뷰 F-001).

    CRLF 로 저장한 앞 버전 파일(한도 키 하나 · 900000)에서도 두 키가 최상위에 들어가고, 넣은 줄도
    CRLF 다. 인용 키에 `/`·`@`·`:`·한글이 든 표 머리는 표의 시작이다 — 그 표 안의 같은 이름 키는
    관리 키가 아니므로 바뀌지 않는다."""
    shipped = TEMPLATE_FILES["codex"][0].read_text(encoding="utf-8")
    managed = "model_auto_compact_token_limit = 180000\n"
    previous = shipped.replace(managed, "model_auto_compact_token_limit = 900000\n", 1)
    config_dir = _global_dir(tmp_path)

    crlf = previous.replace("\n", "\r\n")
    root = _project(tmp_path / "crlf", harnesses=("codex",), texts={".codex/config.toml": crlf})
    path = root / ".codex" / "config.toml"
    assert _apply(root, config_dir) == (
        ".codex/config.toml model_auto_compact_token_limit 900000 → 180000",)
    after = path.read_bytes().decode("utf-8")
    assert after == crlf.replace(
        "model_auto_compact_token_limit = 900000\r\n",
        "model_auto_compact_token_limit = 180000\r\n", 1), (
        "값 자리·넣은 한 줄 밖의 바이트가 바뀌었거나 넣은 줄이 CRLF 가 아니다")
    document = tomllib.loads(after)
    assert "model_context_window" not in document
    assert document["model_auto_compact_token_limit"] == 180000
    assert all("model_context_window" not in table
               for table in document.values() if isinstance(table, dict))
    assert _apply(root, config_dir) == ()

    for index, header in enumerate(('[profiles."team/a"]', "[profiles.'ops@host:1']",
                                    '[ profiles . "한글 팀" ]')):
        table = f"{header}\nmodel_context_window = 128000\n\n[features]\n"
        # 최상위 키가 이미 목표값이면 파일은 그대로다 — 표 안의 128000 을 최상위로 읽지 않는다.
        current = shipped.replace("[features]\n", table, 1)
        root = _project(tmp_path / f"quoted-{index}", harnesses=("codex",),
                        texts={".codex/config.toml": current})
        assert _apply(root, config_dir) == (), header
        assert (root / ".codex" / "config.toml").read_text(encoding="utf-8") == current, header
        # 최상위 키가 없으면 그 표 머리 앞에 넣는다.
        old_generation = previous.replace("[features]\n", table, 1)
        root = _project(tmp_path / f"quoted-previous-{index}", harnesses=("codex",),
                        texts={".codex/config.toml": old_generation})
        _apply(root, config_dir)
        after = (root / ".codex" / "config.toml").read_text(encoding="utf-8")
        assert after == old_generation.replace(
            "model_auto_compact_token_limit = 900000\n",
            "model_auto_compact_token_limit = 180000\n", 1), header
        profile = next(iter(tomllib.loads(after)["profiles"].values()))
        assert profile == {"model_context_window": 128000}, header


def test_apply_opencode_writes_input_for_every_config_model(tmp_path):
    """설정 파일에 적힌 모델 전부 — 전역에만 있는 모델도 프로젝트 파일에 `limit.input` 이 생긴다. 반영은
    `limit.input` 만 쓰고 context·output 은 쓰지 않는다(opencode 2.x 는 limit 의 세 값을 따로 받는다)."""
    config_dir = _global_dir(tmp_path, {
        "opencode.jsonc": (
            '{\n  // 로컬 모델\n  "provider": {\n    "ollama": {\n      "models": {\n'
            '        "qwen3.8:27b-unc": { "name": "qwen", "options": { "num_ctx": 262144 } }\n'
            '      }\n    }\n  }\n}\n'),
        "opencode.json": json.dumps({"provider": {"openrouter": {"models": {
            "anthropic/claude-x": {"limit": {"context": 128000, "output": 16000}}}}}}, indent=2),
    })
    global_before = {name: _sha(config_dir / name) for name in ("opencode.jsonc", "opencode.json")}
    root = _project(tmp_path, harnesses=("opencode",))
    path = root / ".opencode" / "opencode.jsonc"
    before = path.read_bytes()

    lines = _apply(root, config_dir)

    assert path.read_bytes() == before, "추적 설정 파일을 썼다"
    document = _jsonc(root / LOCAL_FILES["opencode"])
    ollama = document["provider"]["ollama"]["models"]
    assert ollama[SHIPPED_MODEL_ID]["limit"] == {"input": 200000}
    assert ollama["qwen3.8:27b-unc"]["limit"] == {"input": 200000}
    openrouter = document["provider"]["openrouter"]["models"]
    assert openrouter["anthropic/claude-x"]["limit"] == {"input": 200000}
    assert set(openrouter) == {"anthropic/claude-x"}, "모델 id 를 슬래시에서 갈랐다"
    assert document["compaction"]["reserved"] == 20000
    assert '.opencode/opencode.json provider.ollama.models."qwen3.8:27b-unc".limit.input (없음) → 200000' in lines
    assert ".opencode/opencode.json provider.openrouter.models.anthropic/claude-x.limit.input (없음) → 200000" in lines
    assert not [line for line in lines if ".limit.context" in line or ".limit.output" in line], lines
    assert {name: _sha(config_dir / name) for name in global_before} == global_before, (
        "opencode 전역 설정을 썼다")
    assert _apply(root, config_dir) == ()


# ── AT-007 전역 폴더 해소·주입·격리 ─────────────────────────────────────────


def test_opencode_global_dir_resolution_and_isolation(tmp_path, monkeypatch,
                                                      tmp_path_factory):
    resolve = harness_ctx.opencode_global_config_dir
    assert resolve({"XDG_CONFIG_HOME": "/cfg"}, Path("/h")) == Path("/cfg/opencode")
    assert resolve({"XDG_CONFIG_HOME": ""}, Path("/h")) == Path("/h/.config/opencode")
    assert resolve({}, Path("/h")) == Path("/h/.config/opencode")
    assert resolve({"OPENCODE_CONFIG_DIR": "/elsewhere", "XDG_CONFIG_HOME": "/cfg"}, Path("/h")) == Path("/elsewhere")
    assert resolve({"OPENCODE_CONFIG_DIR": ""}, Path("/h")) == Path("/h/.config/opencode")

    # 주입한 폴더만 읽는다 — HOME 아래 전역 설정은 보지 않는다.
    home = tmp_path / "home"
    (home / ".config" / "opencode").mkdir(parents=True)
    (home / ".config" / "opencode" / "opencode.jsonc").write_text(
        '{"provider": {"ollama": {"models": {"home-model": {}}}}}', encoding="utf-8")
    monkeypatch.setenv("HOME", str(home))
    empty = _global_dir(tmp_path)
    root = _project(tmp_path, harnesses=("opencode",))
    _apply(root, empty)
    assert "home-model" not in (root / ".opencode" / "opencode.jsonc").read_text(encoding="utf-8")

    # `harness.opencode.pro_model` 은 반영 입력이 아니다 — 있든 없든 결과가 같다.
    outcomes = []
    for index, conf in enumerate(("ctx.compact_at_pct=85\n",
                                  "ctx.compact_at_pct=85\nharness.opencode.pro_model=ollama/nothing\n")):
        project = _project(tmp_path / f"pro-{index}", harnesses=("opencode",), conf=conf)
        lines = _apply(project, empty)
        outcomes.append((lines, (project / ".opencode" / "opencode.jsonc").read_bytes()))
    assert outcomes[0] == outcomes[1]
    assert not harness_ctx.is_harness_ctx_input_key("harness.opencode.pro_model")
    for key in ("ctx.checkpoint_at_pct", "ctx.precompact_at_pct", "ctx.compact_at_pct",
                "harness.claude.ctx_window_tokens", "harness.codex.ctx_window_tokens",
                "harness.opencode.ctx_window_tokens"):
        assert harness_ctx.is_harness_ctx_input_key(key), key

    # 스위트 격리 — 이 프로세스(와 자식)가 보는 전역 설정은 pytest 임시 루트 아래 빈 폴더다.
    base = tmp_path_factory.getbasetemp().resolve()
    isolated = Path(os.environ["XDG_CONFIG_HOME"]).resolve()
    assert base in isolated.parents, isolated
    global_dir = resolve(os.environ, Path.home())
    assert not any((global_dir / name).exists() for name in harness_ctx.OPENCODE_GLOBAL_CONFIG_NAMES)


# ── AT-008 템플릿 고정점 ─────────────────────────────────────────────────────


def test_shipped_defaults_and_resolved_native_fixed_point(tmp_path):
    """출하 기본값의 반영은 추적 설정 파일을 바꾸지 않고, PC 값은 PC 전용 파일에만 생긴다. 다시 반영하면 그대로다."""
    root = _project(tmp_path)
    config_dir = _global_dir(tmp_path)
    before = {relpath: (root / relpath).read_bytes() for _template, relpath in TEMPLATE_FILES.values()}

    assert _apply(root, config_dir, write=False) == (
        ".claude/settings.local.json autoCompactWindow (없음) → 180000",
        f'.opencode/opencode.json provider.ollama.models."{SHIPPED_MODEL_ID}".limit.input (없음) → 200000',
        ".opencode/opencode.json compaction.reserved (없음) → 20000")
    assert _apply(root, config_dir)
    assert _apply(root, config_dir) == ()
    assert {relpath: (root / relpath).read_bytes() for relpath in before} == before
    assert json.loads((root / LOCAL_FILES["claude"]).read_text(encoding="utf-8")) == {"autoCompactWindow": 180000}
    assert _jsonc(root / LOCAL_FILES["opencode"]) == {
        "compaction": {"reserved": 20000},
        "provider": {"ollama": {"models": {SHIPPED_MODEL_ID: {"limit": {"input": 200000}}}}}}

    document = _jsonc(TEMPLATE_FILES["opencode"][0])
    assert document["provider"]["ollama"]["models"][SHIPPED_MODEL_ID]["limit"] == {
        "context": 200000, "output": 32768}
    assert "compaction" not in document
    assert tomllib.loads(TEMPLATE_FILES["codex"][0].read_text(encoding="utf-8"))[
        "model_auto_compact_token_limit"] == 180000
    assert "autoCompactWindow" not in json.loads(TEMPLATE_FILES["claude"][0].read_text(encoding="utf-8"))
    assert json.loads(TEMPLATE_FILES["claude"][0].read_text(encoding="utf-8"))["idleCompaction"] is False


# ── AT-009 · AT-010 이전 계획 ────────────────────────────────────────────────


def _plan(local_conf, tmp_path: Path, text: str) -> dict:
    path = tmp_path / "local.conf"
    path.write_text(text, encoding="utf-8")
    return conf_schema.rename_updates(local_conf.load(path))


def test_rename_updates_turns_remaining_into_used(local_conf, tmp_path):
    assert _plan(local_conf, tmp_path, "ctx.checkpoint_pct=30\nctx.precompact_pct=20\n") == {
        "ctx.checkpoint_pct": None, "ctx.checkpoint_at_pct": "70",
        "ctx.precompact_pct": None, "ctx.precompact_at_pct": "80"}
    assert _plan(local_conf, tmp_path, "ctx_nudge_pct=25\nctx.stop_pct=15\n") == {
        "ctx_nudge_pct": None, "ctx.checkpoint_at_pct": "75",
        "ctx.stop_pct": None, "ctx.precompact_at_pct": "85"}
    # 새 키에 값이 있으면 옛 줄만 지운다(옛 값이 새 값을 덮지 않는다).
    assert _plan(local_conf, tmp_path, "ctx.checkpoint_pct=30\nctx.checkpoint_at_pct=60\n") == {
        "ctx.checkpoint_pct": None}
    # 기본값과 같은 값을 새로 쓰는 항목은 없다 — 옛 키가 없으면 새 줄도 없다.
    assert _plan(local_conf, tmp_path, "test.cmd=pytest\n") == {}
    with pytest.raises(ValueError, match="ctx.checkpoint_pct=abc"):
        _plan(local_conf, tmp_path, "ctx.checkpoint_pct=abc\n")


def test_rename_updates_splits_common_window_per_harness(local_conf, tmp_path):
    plan = _plan(local_conf, tmp_path,
                 "ctx.window_tokens=300000\nharness.claude.ctx_window_tokens=1000000\n")
    assert plan == {"ctx.window_tokens": None,
                    "harness.codex.ctx_window_tokens": "300000",
                    "harness.opencode.ctx_window_tokens": "300000"}, "claude 명시값을 덮었다"
    plan = _plan(local_conf, tmp_path, "ctx_window_tokens_codex=250000\nctx_window_tokens=300000\n")
    assert plan["harness.codex.ctx_window_tokens"] == "250000", "하네스 전용 구키가 져서는 안 된다"
    assert plan["harness.claude.ctx_window_tokens"] == "300000"
    assert plan["harness.opencode.ctx_window_tokens"] == "300000"


def test_rename_updates_keeps_explicit_new_key_over_non_integer_old(local_conf, tmp_path):
    """새 키에 값이 있으면 옛 줄만 지운다 — 버려질 옛 값은 정수인지 보지 않는다 (T-0923 리뷰 F-003)."""
    assert _plan(local_conf, tmp_path, "ctx.checkpoint_pct=abc\nctx.checkpoint_at_pct=60\n") == {
        "ctx.checkpoint_pct": None}
    assert _plan(local_conf, tmp_path, "ctx_stop_pct=15%\nctx.precompact_at_pct=85\n") == {
        "ctx_stop_pct": None}
    # 새 키가 없으면 옮겨야 하는 값이라 여전히 키 이름을 담아 멈춘다(지어낸 값으로 옮기지 않는다).
    with pytest.raises(ValueError, match="ctx.checkpoint_pct=abc"):
        _plan(local_conf, tmp_path, "ctx.checkpoint_pct=abc\n")


# ── AT-011 보고 채널·기록 ────────────────────────────────────────────────────


def _records(root: Path, relpath: str, digest: str) -> Path:
    path = root / ".project_manager" / "adapter_baseline.json"
    path.write_text(json.dumps({"schema": 1, "files": {relpath: {
        "sha256": digest, "recorded_at": "2026-09-01T00:00:00+09:00",
        "template_rev": "rev-at-install"}}}), encoding="utf-8")
    return path


def test_report_skips_managed_keys_and_record_follows_apply(tmp_path):
    assert "model_auto_compact_token_limit" not in install_rules.ADAPTER_SETTINGS_KEYS[".codex/config.toml"]

    latest = _jsonc(TEMPLATE_FILES["opencode"][0])
    project = json.loads(json.dumps(latest))
    project["provider"]["ollama"]["models"][SHIPPED_MODEL_ID]["limit"]["context"] = 50000
    project["provider"]["ollama"]["models"]["qwen"] = {"limit": {"context": 1, "output": 1}}
    project["provider"]["lmstudio"] = {"models": {"x": {"limit": {"context": 1, "output": 1}}}}
    rows = adapter_report._adapter_feature_rows(".opencode/opencode.jsonc", project, latest)
    assert all(row.verdict == "same" for row in rows if row.name == "provider"), rows
    # 모델 항목에 limit 밖 값이 있는 변형 — 행이 서고 same 이다.
    options = {"baseURL": "http://localhost:11434/v1"}
    latest_with_options = json.loads(json.dumps(latest))
    latest_with_options["provider"]["ollama"]["options"] = dict(options)
    project_with_options = json.loads(json.dumps(project))
    project_with_options["provider"]["ollama"]["options"] = dict(options)
    provider_rows = [row for row in adapter_report._adapter_feature_rows(
        ".opencode/opencode.jsonc", project_with_options, latest_with_options)
        if row.name == "provider"]
    assert [row.verdict for row in provider_rows] == ["same"]
    project_with_options["provider"]["ollama"]["options"]["baseURL"] = "http://other/v1"
    provider_rows = [row for row in adapter_report._adapter_feature_rows(
        ".opencode/opencode.jsonc", project_with_options, latest_with_options)
        if row.name == "provider"]
    assert [row.verdict for row in provider_rows] == ["differs"]

    # 기록이 증언하던 옛 판 파일 — 반영이 PC 값을 지운 뒤 sha256 만 새 내용 해시, template_rev·recorded_at 은
    # 그대로. 지운 뒤의 파일은 출하본과 같다.
    old_generation = {".claude/settings.json": _old_generation_claude_settings()}
    root = _project(tmp_path, harnesses=("claude",), conf="ctx.compact_at_pct=85\n", texts=old_generation)
    settings = root / ".claude" / "settings.json"
    records = _records(root, ".claude/settings.json", adapter_baseline.content_sha256(settings))
    before = settings.read_bytes()
    _apply(root, _global_dir(tmp_path))
    assert settings.read_bytes() != before
    entry = json.loads(records.read_text(encoding="utf-8"))["files"][".claude/settings.json"]
    assert entry == {"sha256": adapter_baseline.content_sha256(settings),
                     "recorded_at": "2026-09-01T00:00:00+09:00", "template_rev": "rev-at-install"}
    judged = adapter_report.judge_adapter_configs(root, REPO, harnesses=["claude"])
    assert [(item.relpath, item.status) for item in judged] == [(".claude/settings.json", "in-sync")]

    # 편집된 파일 — 기록 항목을 건드리지 않는다.
    edited_root = _project(tmp_path / "edited", harnesses=("claude",), conf="ctx.compact_at_pct=85\n",
                           texts=old_generation)
    edited_records = _records(edited_root, ".claude/settings.json", "0" * 64)
    record_before = edited_records.read_bytes()
    _apply(edited_root, _global_dir(tmp_path))
    assert edited_records.read_bytes() == record_before


def test_partial_write_failure_keeps_record_for_written_files(tmp_path, monkeypatch):
    """한 파일을 교체하지 못해도 이미 교체한 파일의 기록은 남긴다 (T-0923 리뷰 F-002).

    기록이 무편집을 증언하던 옛 판 settings.json 은 PC 값을 지운 교체 뒤에도 편집됨으로 판정되지 않고(편집됨이면
    세트 수용에서 빠진다), 예외 문구는 교체한 파일과 못 한 파일을 나눠 적는다. 못 쓴 config.toml 과 그 기록
    항목은 그대로이고, 쓰기가 되살아난 다음 반영이 남은 파일만 바꾼다."""
    root = _project(tmp_path, harnesses=("claude", "codex"), conf="ctx.compact_at_pct=85\n",
                    texts={".claude/settings.json": _old_generation_claude_settings()})
    settings, config = root / ".claude" / "settings.json", root / ".codex" / "config.toml"
    records = root / ".project_manager" / "adapter_baseline.json"
    recorded = {"recorded_at": "2026-09-01T00:00:00+09:00", "template_rev": "rev-at-install"}
    records.write_text(json.dumps({"schema": 1, "files": {
        relpath: {"sha256": adapter_baseline.content_sha256(root / relpath), **recorded}
        for relpath in (".claude/settings.json", ".codex/config.toml")}}), encoding="utf-8")
    config_before = config.read_bytes()
    config_entry = json.loads(records.read_text(encoding="utf-8"))["files"][".codex/config.toml"]
    replace = adapter_baseline._atomic_write_dest_bytes

    def codex_folder_is_read_only(dest_root, rel, payload, **kwargs):
        if Path(rel).as_posix() == ".codex/config.toml":
            return False                    # 엔진 교체 함수의 실패 답(원본은 손대지 않음)
        return replace(dest_root, rel, payload, **kwargs)

    monkeypatch.setattr(adapter_baseline, "_atomic_write_dest_bytes", codex_folder_is_read_only)
    with pytest.raises(harness_ctx.HarnessCtxError) as caught:
        _apply(root, _global_dir(tmp_path))
    message = str(caught.value)
    assert message.startswith(
        "사용 한도·압축 비율을 .claude/settings.json, .claude/settings.local.json 에 반영한 뒤 멈췄습니다"), message
    assert ".codex/config.toml 를 쓰지 못했습니다" in message and "반영하지 않았습니다" not in message

    assert json.loads((root / LOCAL_FILES["claude"]).read_text(encoding="utf-8"))["autoCompactWindow"] == 170000
    entries = json.loads(records.read_text(encoding="utf-8"))["files"]
    assert entries[".claude/settings.json"] == {"sha256": adapter_baseline.content_sha256(settings), **recorded}
    assert config.read_bytes() == config_before and entries[".codex/config.toml"] == config_entry
    judged = {item.relpath: item.status
              for item in adapter_report.judge_adapter_configs(root, REPO, harnesses=["claude", "codex"])}
    assert judged[".claude/settings.json"] == "in-sync", judged      # PC 값을 지우면 출하본과 같다

    monkeypatch.setattr(adapter_baseline, "_atomic_write_dest_bytes", replace)
    assert _apply(root, _global_dir(tmp_path)) == (
        ".codex/config.toml model_auto_compact_token_limit 180000 → 170000",)
    judged = {item.relpath: item.status
              for item in adapter_report.judge_adapter_configs(root, REPO, harnesses=["claude", "codex"])}
    assert (judged[".claude/settings.json"], judged[".codex/config.toml"]) == ("in-sync", "unedited")


# ── AT-023 opencode 전역 읽기 실패 ───────────────────────────────────────────


def test_opencode_global_read_errors_stop_apply(tmp_path):
    """전역 설정 두 이름(`opencode.json`·`opencode.jsonc`)을 풀지 못하면 멈춘다 — 빈 전역으로 반영하지 않는다.
    opencode 2.x 가 읽지 않는 `config.json` 은 엔진도 읽지 않는다(풀 수 없는 내용이어도 반영이 끝난다)."""
    root = _project(tmp_path / "config-json", harnesses=("opencode",))
    _apply(root, _global_dir(tmp_path / "legacy", {"config.json": '{"provider": {"ollama": '}))
    assert _jsonc(root / LOCAL_FILES["opencode"])["compaction"] == {"reserved": 20000}

    for folder, name in (("broken-json", "opencode.json"), ("broken-jsonc", "opencode.jsonc")):
        broken_dir = _global_dir(tmp_path / folder, {name: '{"provider": {"ollama": '})
        root = _project(tmp_path / f"stop-{folder}", conf="ctx.compact_at_pct=85\n")
        _records(root, ".claude/settings.json", adapter_baseline.content_sha256(root / ".claude/settings.json"))
        watched = [root / relpath for _template, relpath in TEMPLATE_FILES.values()]
        watched.append(root / ".project_manager" / "adapter_baseline.json")
        before = {path: path.read_bytes() for path in watched}
        with pytest.raises(harness_ctx.HarnessCtxError) as caught:
            _apply(root, broken_dir)
        assert str(broken_dir / name) in str(caught.value), caught.value
        assert {path: path.read_bytes() for path in watched} == before, folder


def test_object_slots_are_checked_only_in_opencode_documents(tmp_path):
    """객체 자리 검사(`provider`·`compaction` …)는 opencode 문서에만 건다.

    claude 설정에 같은 이름의 키가 있어도 반영을 막지 않고, opencode 전역 문서의 `provider` 가 객체가
    아니면 그 파일과 키를 지목해 멈춘다(어느 파일도 쓰지 않는다)."""
    shipped = TEMPLATE_FILES["claude"][0].read_text(encoding="utf-8")
    claude_text = shipped.replace("{\n", '{\n  "provider": "anthropic",\n', 1)
    root = _project(tmp_path / "claude", harnesses=("claude",), conf="ctx.compact_at_pct=85\n",
                    texts={".claude/settings.json": claude_text})
    _apply(root, _global_dir(tmp_path))
    assert _jsonc(root / LOCAL_FILES["claude"])["autoCompactWindow"] == 170000

    broken_dir = _global_dir(tmp_path / "non-object", {"opencode.json": '{"provider": "x"}'})
    root = _project(tmp_path / "opencode", harnesses=("opencode",))
    before = (root / ".opencode" / "opencode.jsonc").read_bytes()
    with pytest.raises(harness_ctx.HarnessCtxError) as caught:
        _apply(root, broken_dir)
    assert f"{broken_dir / 'opencode.json'} 의 `provider` 가 객체가 아닙니다" in str(caught.value)
    assert (root / ".opencode" / "opencode.jsonc").read_bytes() == before


# ── 다른 테스트 파일이 쓰는 기록 설치 도우미 ─────────────────────────────────


def install_ctx_record(root, values=None, harness="claude", capacity=2000000, model="fixture-model") -> str:
    """격리 런타임 트리에 고정 모델 한도로 실제 적용한 압축 한도 기록을 설치한다 — 그 기록의 세션 모델 이름.

    `values` 가 있으면 local.conf 에 그 값을 쓴 뒤 적용한다(기록 입력과 local.conf 가 같다). 훅·구동기가
    그 트리의 엔진 사본을 싣도록 필요한 도구 파일을 복사한다."""
    root = Path(root)
    conf = root / ".project_manager" / "local.conf"
    conf.parent.mkdir(parents=True, exist_ok=True)
    if not conf.exists():
        conf.write_text("", encoding="utf-8")
    target = root / TEMPLATE_FILES[harness][1]
    if not target.exists():
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(TEMPLATE_FILES[harness][0], target)
    tools = root / ".project_manager" / "tools"
    tools.mkdir(parents=True, exist_ok=True)
    for name in ("local_conf.py", "python_floor.py"):
        if not (tools / name).exists():
            shutil.copyfile(TOOLS / name, tools / name)
    if not (tools / "pm_engine").exists():
        shutil.copytree(TOOLS / "pm_engine", tools / "pm_engine",
                        ignore=shutil.ignore_patterns("__pycache__"))
    if values:
        install_conf._write_conf_keys(conf, dict(values))
    # 고정 모델 한도와 실행 파일 있음은 이 적용 구간에만 건다(끝나면 원래 함수로 돌아간다). 반영은 PATH 에 실행
    #   파일이 없는 하네스를 건너뛰므로(T-1084) 시험 PC 의 CLI 유무와 무관하게 기록을 만든다.
    with pytest.MonkeyPatch.context() as patch:
        for name, override in known_ctx_overrides(capacity=capacity, context=3000000, model=model).items():
            patch.setattr(harness_ctx, name, override)
        patch.setattr(import_fill, "_harness_binary_available", lambda name: True)
        _apply(root, root / "global")
    return SHIPPED_MODEL if harness == "opencode" else model


# ── T-0943 적용 시점 고정 ─────────────────────────────────────────────────────
# 확정 값(설계 1절 · PM 홈 실측): Claude W 600,000 · C 967,000 · 압축 예약 d 33,000 → E 600,000 ·
# P 564,000 · autoCompactWindow 597,000. Codex 실효 창 600,000 × 95% → C 570,000 → E 570,000 ·
# P 535,800. OpenCode 대상 모델 최소 C 230,144 → E 200,000 · P 188,000 · reserved 12,000.

T0943_CONF = ("harness.claude.ctx_window_tokens=600000\nharness.codex.ctx_window_tokens=600000\n"
              "harness.opencode.ctx_window_tokens=200000\nctx.checkpoint_at_pct=80\n"
              "ctx.precompact_at_pct=90\nctx.compact_at_pct=94\n")
T0943_CLAUDE_RESERVE = 33000
T0943_CLAUDE_ROW = {"id": "claude-opus-5-5", "provider": "firstParty", "C": 967000,
                    "basis": {"model_window": 1000000, "auto_compact_threshold": 967000}}
T0943_CODEX_ROW = {"id": "gpt-6.1-sol", "provider": "openai", "C": 570000,
                   "basis": {"context_window": 272000, "max_context_window": 872000,
                             "model_context_window": 600000, "percent": 95}}
# 기록에 두지 않는 옛 근거 필드 — 만료·관측 시각·해시·환경변수·설치 파일·인증 정체·검증 분리.
T0943_RETIRED_FIELDS = ("verification", "physical", "fingerprint", "valid_until", "observed_at", "sha256",
                        "digest", "environment", "native", "profile", "identity", "receipt")


def _t0943_overrides(monkeypatch, *, threshold_offset=T0943_CLAUDE_RESERVE):
    """모델 한도 조회 교체 — 확정 값 행과 Claude 확인 조회(창 − d)."""
    def reader(root, harness, documents, models):
        if harness == "claude":
            return [dict(T0943_CLAUDE_ROW)]
        if harness == "codex":
            return [dict(T0943_CODEX_ROW)]
        return [{"id": model, "provider": provider, "C": 230144,
                 "basis": {"context": 262144, "output": 32000, "source": "opencode 모델 목록"}}
                for (provider, model) in models]
    monkeypatch.setattr(harness_ctx, "_read_harness_ctx_metadata", reader)
    monkeypatch.setattr(harness_ctx, "_ctx_claude_threshold", lambda root, window: window - threshold_offset)


def _t0943_applied(local_conf, tmp_path, monkeypatch):
    _t0943_overrides(monkeypatch)
    root = _project(tmp_path, conf=T0943_CONF)
    _apply(root, _global_dir(tmp_path))
    return root, local_conf.load(root / ".project_manager" / "local.conf").values


def _t0943_watched(root: Path) -> dict:
    paths = [root / relpath for _template, relpath in TEMPLATE_FILES.values()]
    paths += [root / relpath for relpath in LOCAL_FILES.values()]
    paths += [root / ".project_manager" / "local.conf", root / ".project_manager" / ".local" / "ctx-budget.json"]
    return {path: path.read_bytes() if path.exists() else None for path in paths}


def test_t0943_record_three_tools_fields_and_values(local_conf, tmp_path, monkeypatch):
    """AT-001 — 세 도구 적용 뒤 기록은 schema 5 의 정해진 필드뿐이고 E·P·설정값이 확정 값이다."""
    root, _values = _t0943_applied(local_conf, tmp_path, monkeypatch)
    text = (root / local_conf.CTX_BUDGET_RELPATH).read_text(encoding="utf-8")
    record = json.loads(text)
    assert set(record) == {"schema", "applied_at", "inputs", "harnesses"} and record["schema"] == 5
    assert record["inputs"] == {
        "harness.claude.ctx_window_tokens": "600000", "harness.codex.ctx_window_tokens": "600000",
        "harness.opencode.ctx_window_tokens": "200000", "ctx.checkpoint_at_pct": "80",
        "ctx.precompact_at_pct": "90", "ctx.compact_at_pct": "94"}
    for entry in record["harnesses"].values():
        assert set(entry) == {"models", "W", "C", "E", "P", "checkpoint", "precompact", "settings"}
        assert all(set(row) == {"id", "provider", "C", "basis"} for row in entry["models"])
    numbers = {harness: tuple(entry[key] for key in ("W", "C", "E", "P", "checkpoint", "precompact"))
               for harness, entry in record["harnesses"].items()}
    assert numbers == {"claude": (600000, 967000, 600000, 564000, 480000, 540000),
                       "codex": (600000, 570000, 570000, 535800, 456000, 513000),
                       "opencode": (200000, 230144, 200000, 188000, 160000, 180000)}
    assert record["harnesses"]["claude"]["settings"] == {"autoCompactWindow": 597000, "idleCompaction": False}
    assert record["harnesses"]["codex"]["settings"] == {"model_auto_compact_token_limit": 535800}
    assert record["harnesses"]["opencode"]["settings"] == {
        "compaction.reserved": 12000, f'provider.ollama.models."{SHIPPED_MODEL_ID}".limit.input': 200000}
    assert not [field for field in T0943_RETIRED_FIELDS if field in text]

    assert json.loads((root / LOCAL_FILES["claude"]).read_text(encoding="utf-8"))["autoCompactWindow"] == 597000
    assert tomllib.loads((root / ".codex/config.toml").read_text(encoding="utf-8"))[
        "model_auto_compact_token_limit"] == 535800
    opencode = _jsonc(root / LOCAL_FILES["opencode"])
    assert opencode["compaction"]["reserved"] == 12000
    assert opencode["provider"]["ollama"]["models"][SHIPPED_MODEL_ID]["limit"] == {"input": 200000}
    assert _apply(root, _global_dir(tmp_path)) == ()
    # 같은 값의 재적용은 기록도 다시 쓰지 않는다(적용 시각만 바뀌는 재기록 없음).
    assert (root / local_conf.CTX_BUDGET_RELPATH).read_text(encoding="utf-8") == text


def test_t0943_reader_value_survives_time_cache_environment_and_path(local_conf, tmp_path,
                                                                      monkeypatch):
    """AT-002 — 기록 값은 시각·Codex 캐시·환경변수·실행 파일 경로가 바뀌어도 그대로다(None 반환 없음)."""
    root, values = _t0943_applied(local_conf, tmp_path, monkeypatch)
    first = {harness: local_conf.read_ctx_budget(root, values, harness) for harness in conf_schema.CTX_HARNESSES}
    assert first["claude"] == {"E": 600000, "P": 564000, "checkpoint": 480000, "precompact": 540000,
                               "checkpoint_at_pct": 80, "precompact_at_pct": 90, "models": ["claude-opus-5-5"],
                               "applied_at": first["claude"]["applied_at"], "warning": None}
    assert [first[harness]["E"] for harness in conf_schema.CTX_HARNESSES] == [600000, 570000, 200000]

    path = root / local_conf.CTX_BUDGET_RELPATH
    record = json.loads(path.read_text(encoding="utf-8"))
    record["applied_at"] = "2026-10-06T00:00:00+00:00"        # 하루 전에 적용한 기록
    path.write_text(json.dumps(record), encoding="utf-8")
    codex_home = tmp_path / "codex-home"
    codex_home.mkdir()
    (codex_home / "models_cache.json").write_text('{"fetched_at": "2020-01-01T00:00:00Z", "models": []}',
                                                  encoding="utf-8")
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    monkeypatch.setenv("OPENCODE_CONFIG_DIR", str(tmp_path / "other-opencode-config"))
    monkeypatch.setenv("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE", "50")
    moved = tmp_path / "moved-bin"
    moved.mkdir()
    (moved / "claude").write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
    monkeypatch.setenv("PATH", str(moved) + os.pathsep + os.environ.get("PATH", ""))

    later = {harness: local_conf.read_ctx_budget(root, values, harness) for harness in conf_schema.CTX_HARNESSES}
    for harness in conf_schema.CTX_HARNESSES:
        assert {**later[harness], "applied_at": None} == {**first[harness], "applied_at": None}, harness
    assert all(row["status"] == "ok" for row in harness_ctx.ctx_budget_status(root, values).values())


@pytest.mark.parametrize("damage", ["missing", "broken", "schema4", "tool", "window", "ratio", "basis", "basis-type"])
def test_t0943_reader_errors_name_the_apply_command(local_conf, tmp_path, monkeypatch, damage):
    """AT-002 — 부재·손상·이전 형식·도구 항목 없음·입력 변경은 `CtxBudgetError`(`pm_config.py apply` 안내)다.
    모델 출처(basis)가 세 형식의 키를 갖추지 않았거나 값 형식이 다르면 읽기 단계의 기록 손상이다(F-004)."""
    root, values = _t0943_applied(local_conf, tmp_path, monkeypatch)
    path = root / local_conf.CTX_BUDGET_RELPATH
    record = json.loads(path.read_text(encoding="utf-8"))
    if damage == "missing":
        path.unlink()
    elif damage == "broken":
        path.write_text("{", encoding="utf-8")
    elif damage == "schema4":
        path.write_text(json.dumps({**record, "schema": 4}), encoding="utf-8")
    elif damage == "tool":
        del record["harnesses"]["claude"]
        path.write_text(json.dumps(record), encoding="utf-8")
    elif damage in ("basis", "basis-type"):
        basis = record["harnesses"]["claude"]["models"][0]["basis"]
        record["harnesses"]["claude"]["models"][0]["basis"] = {} if damage == "basis" else {
            **basis, "model_window": str(basis["model_window"])}
        path.write_text(json.dumps(record), encoding="utf-8")
    elif damage == "window":
        values = {**values, "harness.claude.ctx_window_tokens": "500000"}
    else:
        values = {**values, "ctx.compact_at_pct": "93"}
    with pytest.raises(conf_schema.CtxBudgetError, match="`pm_config.py apply`"):
        local_conf.read_ctx_budget(root, values, "claude", "claude-opus-5-5")
    status = harness_ctx.ctx_budget_status(root, values)["claude"]
    assert status == {"status": "error", "reason": status["reason"]}
    assert "`pm_config.py apply`" in status["reason"]


def test_t0943_reader_session_model_mismatch_warns_and_keeps_budget(local_conf, tmp_path,
                                                                    monkeypatch):
    """AT-002 — 세션 모델이 기록 모델과 다르면 값은 그대로이고 `warning` 만 붙는다."""
    root, values = _t0943_applied(local_conf, tmp_path, monkeypatch)
    read = local_conf.read_ctx_budget
    assert read(root, values, "claude", "claude-opus-5-5")["warning"] is None
    assert read(root, values, "codex", "gpt-6.1-sol")["warning"] is None
    assert read(root, values, "opencode", SHIPPED_MODEL)["warning"] is None
    assert read(root, values, "claude", "firstParty/claude-opus-5-5")["warning"] is None
    other = read(root, values, "claude", "claude-sonnet-5")
    assert other["E"] == 600000 and other["P"] == 564000
    assert "기록 claude-opus-5-5 · 현재 claude-sonnet-5" in other["warning"] and "firstParty" not in other["warning"]
    assert "`pm_config.py apply`" in other["warning"]
    assert read(root, values, "opencode", f"openrouter/{SHIPPED_MODEL_ID}")["warning"]


@pytest.mark.parametrize("basis", [
    {"context_window": 272000, "max_context_window": None, "model_context_window": None, "percent": 95},
    {"context": 400000, "input": 272000, "output": 16000, "source": "models.dev 목록"}])
def test_t0943_reader_accepts_every_basis_form(local_conf, tmp_path, monkeypatch, basis):
    """F-004 역방향 — 출처 형식 검사는 적용이 쓰는 형식을 거부하지 않는다. 세 도구 기본 형식은 AT-002 의
    `ctx_budget_status` 전부 ok 가 덮고, 여기는 Codex 설정 창 null·opencode input 있음을 본다(도구 이름 무관)."""
    root, values = _t0943_applied(local_conf, tmp_path, monkeypatch)
    path = root / local_conf.CTX_BUDGET_RELPATH
    record = json.loads(path.read_text(encoding="utf-8"))
    record["harnesses"]["claude"]["models"][0]["basis"] = basis
    path.write_text(json.dumps(record), encoding="utf-8")
    assert local_conf.read_ctx_budget(root, values, "claude")["E"] == 600000
    status = harness_ctx.ctx_budget_status(root, values)["claude"]
    assert status["status"] == "ok" and status["basis_text"]


def test_t0943_record_write_failure_returns_rc1(local_conf, tmp_path, monkeypatch, capsys):
    """F-005 — 쓰기 단계 실패는 바꾼 파일이 없어도 `apply` rc 1 이다. 같은 입력의 재적용에서 Claude 출처
    표시값만 달라 기록만 다시 써야 할 때 기록 쓰기가 실패하면 local.conf·설정 파일·기록은 그대로다.
    조회·검사 단계의 거부는 그대로 rc 3 이다(역방향). 사용 한도 키만 보내 렌더 단계는 돌지 않는다."""
    _t0943_overrides(monkeypatch)
    pm_config = _load("pm_config")
    parser = config_cmd.build_parser()
    root = _project(tmp_path, harnesses=("claude",), conf=T0943_CONF)
    same = ["apply", "--set", "ctx.compact_at_pct=94"]
    assert config_install.cmd_apply(pm_paths.home_at(pm_config.REPO), parser.parse_args(same), dest_root=root) == 0
    before = _t0943_watched(root)
    row = {**T0943_CLAUDE_ROW, "basis": {"model_window": 1000100, "auto_compact_threshold": 967100}}  # d 33,000 그대로
    monkeypatch.setattr(harness_ctx, "_read_harness_ctx_metadata", lambda *args: [dict(row)])
    replace = adapter_baseline._atomic_write_dest_bytes
    monkeypatch.setattr(adapter_baseline, "_atomic_write_dest_bytes", lambda dest_root, rel, payload, **kwargs: (
        False if Path(rel) == local_conf.CTX_BUDGET_RELPATH else replace(dest_root, rel, payload, **kwargs)))
    capsys.readouterr()

    assert config_install.cmd_apply(pm_paths.home_at(pm_config.REPO), parser.parse_args(same), dest_root=root) == 1
    assert "압축 한도 기록(.project_manager/.local/ctx-budget.json)을 쓰지 못했습니다" in capsys.readouterr().err
    assert _t0943_watched(root) == before

    refused = config_install.cmd_apply(pm_paths.home_at(pm_config.REPO), parser.parse_args(["apply", "--set", "ctx.precompact_at_pct=95"]),
                                  dest_root=root)
    assert refused == 3 and "ctx.precompact_at_pct=95" in capsys.readouterr().err
    assert _t0943_watched(root) == before


def _t0943_claude_protocol(calls, *, offset=T0943_CLAUDE_RESERVE):
    """Claude Code 무턴 조회 응답 — 기본 창 1,000,000/967,000, 창 X 를 주면 X/X − offset."""
    def protocol(command, root, requests):
        calls.append(command[command.index("--autocompact") + 1])
        assert command[0] == "claude" and "--version" not in command
        assert [name for name, _request, _notification in requests] == ["initialize", "context"]
        window = calls[-1]
        raw = 1000000 if window == "auto" else int(window)
        threshold = 967000 if window == "auto" else raw - offset
        return {"initialize": {"account": {"apiProvider": "firstParty"}},
                "context": {"model": "claude-opus-5-5", "rawMaxTokens": raw, "autoCompactThreshold": threshold}}
    return protocol


def test_t0943_claude_default_window_and_confirm_query(local_conf, tmp_path, monkeypatch):
    """AT-003 — 기본 창 조회로 C 967,000·d 33,000, 창 597,000 확인 조회의 압축 기준 = P 564,000."""
    _use_real_ctx_queries(monkeypatch)
    calls = []
    monkeypatch.setattr(harness_ctx, "_ctx_native_protocol", _t0943_claude_protocol(calls))
    root = _project(tmp_path, harnesses=("claude",), conf=T0943_CONF)
    assert _apply(root, _global_dir(tmp_path)) == (
        ".claude/settings.local.json autoCompactWindow (없음) → 597000",)
    assert calls == ["auto", "597000"]
    entry = json.loads((root / local_conf.CTX_BUDGET_RELPATH).read_text(encoding="utf-8"))["harnesses"]["claude"]
    assert entry["models"] == [T0943_CLAUDE_ROW]
    assert (entry["C"], entry["E"], entry["P"], entry["settings"]) == (
        967000, 600000, 564000, {"autoCompactWindow": 597000, "idleCompaction": False})


@pytest.mark.parametrize("case", ["threshold", "below-range"])
def test_t0943_claude_refuses_without_writing(local_conf, tmp_path, monkeypatch, case):
    """AT-003 — 확인 조회 압축 기준 ≠ P, 창이 100,000 미만이면 거부하고 어떤 파일도 바뀌지 않는다."""
    _use_real_ctx_queries(monkeypatch)
    calls = []
    offset = 30000 if case == "threshold" else T0943_CLAUDE_RESERVE
    monkeypatch.setattr(harness_ctx, "_ctx_native_protocol", _t0943_claude_protocol(calls, offset=offset))
    root = _project(tmp_path, harnesses=("claude",), conf=T0943_CONF)
    before = _t0943_watched(root)
    window = "600000" if case == "threshold" else "70000"          # 70,000 → P 65,800 → 창 98,800
    with pytest.raises(conf_apply.ConfApplyError) as caught:
        conf_apply.apply_conf(pm_paths.home_at(REPO), root, opencode_config_dir=_global_dir(tmp_path),
                             updates={"harness.claude.ctx_window_tokens": window})
    assert caught.value.write_stage is False
    assert _t0943_watched(root) == before
    if case == "threshold":
        assert calls == ["auto", "597000"] and "567000" in str(caught.value) and "564000" in str(caught.value)
    else:
        assert calls == ["auto"] and "98800" in str(caught.value) and "100000~1000000" in str(caught.value)


def _t0943_codex_cache(tmp_path: Path, monkeypatch, models) -> None:
    """Codex 모델 캐시 — 버전·받은 시각·인증 정체는 C 와 무관한 값이다."""
    home = tmp_path / "codex-home"
    home.mkdir()
    (home / "models_cache.json").write_text(json.dumps({
        "client_version": "9.9.9", "etag": "fixture", "fetched_at": "2020-01-01T00:00:00Z",
        "identity": "another-account", "models": models}), encoding="utf-8")
    monkeypatch.setenv("CODEX_HOME", str(home))


def _t0943_codex_protocol(calls):
    def protocol(command, root, requests):
        calls.append(list(command))
        assert list(command[:2]) == ["codex", "app-server"]
        assert [name for name, _request, _notification in requests] == ["initialize", "config", "models"]
        return {"initialize": {}, "config": {"config": {"model": "gpt-6.1-sol", "model_context_window": 600000}},
                "models": {"data": []}}
    return protocol


_T0943_CODEX_CACHE_ROW = {"slug": "gpt-6.1-sol", "context_window": 272000, "max_context_window": 872000,
                          "effective_context_window_percent": 95}


def test_t0943_codex_app_server_and_cache_row(local_conf, tmp_path, monkeypatch):
    """AT-004 — 실효 창 600,000(설정) ≤ 최대 872,000 × 95% = C 570,000 → E 570,000 · P 535,800."""
    _use_real_ctx_queries(monkeypatch)
    calls = []
    monkeypatch.setattr(harness_ctx, "_ctx_native_protocol", _t0943_codex_protocol(calls))
    _t0943_codex_cache(tmp_path, monkeypatch, [{"slug": "other", "context_window": 1}, _T0943_CODEX_CACHE_ROW])
    root = _project(tmp_path, harnesses=("codex",), conf=T0943_CONF)
    assert _apply(root, _global_dir(tmp_path)) == (
        ".codex/config.toml model_auto_compact_token_limit 180000 → 535800",)
    assert len(calls) == 1
    entry = json.loads((root / local_conf.CTX_BUDGET_RELPATH).read_text(encoding="utf-8"))["harnesses"]["codex"]
    assert entry["models"] == [T0943_CODEX_ROW]
    assert (entry["C"], entry["E"], entry["P"]) == (570000, 570000, 535800)


@pytest.mark.parametrize("case", ["missing-row", "above-limit"])
def test_t0943_codex_refuses_without_writing(local_conf, tmp_path, monkeypatch, case):
    """AT-004 — 캐시에 모델 행이 없거나 P 가 실효 창의 90% 를 넘으면 거부, 어떤 파일도 바뀌지 않는다."""
    _use_real_ctx_queries(monkeypatch)
    monkeypatch.setattr(harness_ctx, "_ctx_native_protocol", _t0943_codex_protocol([]))
    rows = [{**_T0943_CODEX_CACHE_ROW, "slug": "gpt-6.1"}] if case == "missing-row" else [_T0943_CODEX_CACHE_ROW]
    _t0943_codex_cache(tmp_path, monkeypatch, rows)
    root = _project(tmp_path, harnesses=("codex",), conf=T0943_CONF)
    before = _t0943_watched(root)
    with pytest.raises(conf_apply.ConfApplyError) as caught:
        # 95% → P 541,500 > 600,000 × 90% = 540,000
        conf_apply.apply_conf(pm_paths.home_at(REPO), root, opencode_config_dir=_global_dir(tmp_path),
                             updates={"ctx.compact_at_pct": "94" if case == "missing-row" else "95"})
    assert caught.value.write_stage is False
    assert _t0943_watched(root) == before
    expected = "gpt-6.1-sol 행이 없거나" if case == "missing-row" else "541500"
    assert expected in str(caught.value), caught.value


# opencode 모델 한도 조회는 `opencode api GET /api/model --standalone` 이다 — 가짜 실행 파일(`_fake_opencode`)이
# 2.3.0 실측 형식의 목록을 낸다. 대상 모델 5개: Ollama 2개(전역 설정) · openrouter 2개 · opencode 1개.
T0943_LISTING = {
    SHIPPED_MODEL: {"context": 1048576, "output": 32768},
    "ollama/qwen3.8:27b-unc": {"context": 262144, "output": 32000},
    "openrouter/anthropic/claude-x": {"context": 400000, "input": 272000, "output": 128000},
    "openrouter/z-ai/glm-x": {"context": 300000, "output": 64000},
    # 출력 상한 300,000 은 opencode 가 한 요청에 청하는 최댓값 256,000 으로 잘린다.
    "opencode/big-pickle": {"context": 1000000, "output": 300000},
}


_needs_posix_fake = pytest.mark.skipif(
    not posix_bash_supported(), reason="가짜 opencode 는 POSIX sh 스크립트다")


def _t0943_fake_listing(tmp_path: Path, monkeypatch, limits: dict, *, rc: int = 0) -> Path:
    """PATH 앞에 `limits` 목록을 내는 가짜 opencode 를 둔다. 반환은 그 폴더(호출 기록이 있다)."""
    listing = listing_for({name: () for name in limits}, limits)
    fakebin = install_fake_opencode(tmp_path / "fakebin", listing, rc=rc)
    monkeypatch.setenv("PATH", path_with(fakebin))
    contract._MODEL_LISTING_MEMO.clear()
    return fakebin


def _t0943_opencode_tree(tmp_path: Path) -> tuple[Path, Path]:
    """전역 설정에 대상 모델 4개를 더 적은 opencode 프로젝트 — (프로젝트, 전역 설정 폴더)."""
    global_dir = _global_dir(tmp_path, {"opencode.json": json.dumps({"provider": {
        "ollama": {"models": {"qwen3.8:27b-unc": {}}},
        "openrouter": {"models": {"anthropic/claude-x": {"limit": {"context": 400000, "output": 16000}},
                                  "z-ai/glm-x": {}}},
        "opencode": {"models": {"big-pickle": {}}}}})})
    root = _project(tmp_path, harnesses=("opencode",), conf=T0943_CONF)
    return root, global_dir


@_needs_posix_fake
def test_t0943_opencode_target_minimum_and_output_cap(local_conf, tmp_path, monkeypatch):
    """AT-005 — 대상 모델 5개의 C 최솟값(qwen 262,144 − 32,000 = 230,144)으로 E 200,000·P 188,000,
    reserved 12,000, 모든 `limit.input` 200,000. 출력 예약은 min(limit.output, 256,000) 이다. 조회는 프로젝트
    폴더에서 opencode 의 프로젝트 설정 찾기를 끄고 하며, 지난 반영이 쓴 프로젝트 `limit.input` 은 조회에 싣지 않는다."""
    _use_real_ctx_queries(monkeypatch)
    monkeypatch.setattr(harness_ctx, "_ctx_native_protocol", lambda *args: pytest.fail("opencode 는 JSON 줄 조회를 쓰지 않는다"))
    fakebin = _t0943_fake_listing(tmp_path, monkeypatch, T0943_LISTING)
    seen = []
    real_listing = contract.model_listing

    def spy(source, *, cwd, env):
        seen.append((Path(cwd), env.get("OPENCODE_DISABLE_PROJECT_CONFIG"), json.loads(env["OPENCODE_CONFIG_CONTENT"])))
        return real_listing(source, cwd=cwd, env=env)

    monkeypatch.setattr(contract, "model_listing", spy)
    root, global_dir = _t0943_opencode_tree(tmp_path)
    _apply(root, global_dir)
    entry = json.loads((root / local_conf.CTX_BUDGET_RELPATH).read_text(encoding="utf-8"))["harnesses"]["opencode"]
    capacities = {f"{row['provider']}/{row['id']}": row["C"] for row in entry["models"]}
    assert capacities == {
        SHIPPED_MODEL: 1048576 - 32768, "ollama/qwen3.8:27b-unc": 262144 - 32000,
        "openrouter/anthropic/claude-x": 272000, "openrouter/z-ai/glm-x": 300000 - 64000,
        "opencode/big-pickle": 1000000 - 256000}
    assert entry["C"] == 262144 - 32000 and (entry["E"], entry["P"]) == (200000, 188000)
    document = _jsonc(path=root / LOCAL_FILES["opencode"])
    assert document["compaction"]["reserved"] == 12000
    limits = [model["limit"] for provider in document["provider"].values() for model in provider["models"].values()]
    assert len(limits) == 5 and all(limit["input"] == 200000 for limit in limits)
    assert document["provider"]["ollama"]["models"]["qwen3.8:27b-unc"]["limit"] == {"input": 200000}
    text = harness_ctx.ctx_budget_status(root, local_conf.load(root / ".project_manager/local.conf").values)[
        "opencode"]["basis_text"]
    assert text == "ollama/qwen3.8:27b-unc · 창 262,144 − 출력 32,000 (opencode 모델 목록)"

    # 조회 자리 — 프로젝트 폴더에서 프로젝트 설정 찾기를 끄고 한 번. 실려 간 설정은 프로젝트 문서뿐이고
    # (전역 설정은 opencode 가 직접 읽는다) 프로젝트의 `limit.input` 은 빠진다.
    (cwd, project_config_off, overlay), = seen
    assert cwd == root and project_config_off == "1"
    assert [args for _cwd, args in calls(fakebin)] == ["api GET /api/model --standalone"]
    assert "input" not in overlay["provider"]["ollama"]["models"][SHIPPED_MODEL_ID]["limit"]
    assert "openrouter" not in overlay["provider"]

    # 반영 뒤 재조회도 같은 C — 반영이 쓴 E 가 다음 C 로 돌아오지 않는다.
    _apply(root, global_dir)
    assert seen[-1][2]["provider"]["ollama"]["models"][SHIPPED_MODEL_ID]["limit"] == {
        "context": 200000, "output": 32768}


# ── T-0955 opencode 모델 목록에 없는 대상 모델 ────────────────────────────────
# opencode 모델 목록(`/api/model`)에 없는 대상 모델은 opencode 가 쓸 수 없어 사용 한도 대상에서 빼고 표준오류로
# 알린다. 목록 조회 자체의 실패는 T-0943 대로 전체를 거부한다.

T0955_EXCLUDED = "opencode 사용 한도 대상에서 뺀 모델(opencode 모델 목록에 없음)"
T0955_NOT_APPLIED = "opencode 사용 한도를 반영하지 않았습니다 (쓸 수 있는 모델 없음)"
T0955_SHIPPED_LIMIT = {"context": 200000, "output": 32768}


def _t0955_record(root: Path, local_conf) -> dict:
    return json.loads((root / local_conf.CTX_BUDGET_RELPATH).read_text(encoding="utf-8"))


@_needs_posix_fake
def test_t0955_unlisted_model_is_excluded_and_named(local_conf, tmp_path, monkeypatch, capsys):
    """AT-001 — 목록에 없는 전역 설정 모델(lmstudio)은 빼고 이름을 알린다. 목록에 있는 대상 5개로 반영하고
    프로젝트 파일에 lmstudio 항목을 만들지 않는다."""
    _use_real_ctx_queries(monkeypatch)
    _t0943_fake_listing(tmp_path, monkeypatch, T0943_LISTING)
    root, global_dir = _t0943_opencode_tree(tmp_path)
    (global_dir / "opencode.jsonc").write_text('{"provider": {"lmstudio": {"models": {"local-x": {}}}}}',
                                               encoding="utf-8")
    capsys.readouterr()
    _apply(root, global_dir)
    entry = _t0955_record(root, local_conf)["harnesses"]["opencode"]
    assert sorted(f"{row['provider']}/{row['id']}" for row in entry["models"]) == sorted(T0943_LISTING)
    assert entry["C"] == 262144 - 32000 and entry["E"] == 200000
    assert "lmstudio" not in _jsonc(path=root / ".opencode/opencode.jsonc")["provider"]
    assert f"{T0955_EXCLUDED}: lmstudio/local-x" in capsys.readouterr().err


@_needs_posix_fake
@pytest.mark.parametrize("case", ["unlisted", "no-provider-block"])
def test_t0955_no_usable_opencode_model_is_not_applied(local_conf, tmp_path, monkeypatch, capsys, case):
    """AT-002 — 쓸 수 있는 opencode 모델이 0개면 반영하지 않는다. 반환 빈 튜플, 설정 파일 바이트 그대로,
    기록 `harnesses` 빈 객체, 미반영 알림. 출하 모델이 목록에 없으면 그 이름도 알린다."""
    _use_real_ctx_queries(monkeypatch)
    _t0943_fake_listing(tmp_path, monkeypatch, {"opencode/big-pickle": {"context": 200000, "output": 32000}})
    texts = None
    if case == "no-provider-block":
        shipped = TEMPLATE_FILES["opencode"][0].read_text(encoding="utf-8")
        start = shipped.index('  "provider": {\n')
        end = shipped.index("\n  },\n", start) + len("\n  },\n")
        texts = {".opencode/opencode.jsonc": shipped[:start] + shipped[end:]}
    root = _project(tmp_path, harnesses=("opencode",), conf=T0943_CONF, texts=texts)
    config = root / ".opencode" / "opencode.jsonc"
    before = config.read_bytes()
    capsys.readouterr()

    assert _apply(root, _global_dir(tmp_path)) == ()

    assert config.read_bytes() == before
    assert _t0955_record(root, local_conf)["harnesses"] == {}
    err = capsys.readouterr().err
    assert T0955_NOT_APPLIED in err, err
    if case == "no-provider-block":
        assert T0955_EXCLUDED not in err, err
    else:
        assert f"{T0955_EXCLUDED}: {SHIPPED_MODEL}" in err, err


@_needs_posix_fake
@pytest.mark.parametrize("case", ["query-fails", "limit-malformed"])
def test_t0955_model_list_failure_still_refuses(local_conf, tmp_path, monkeypatch, case):
    """AT-003 — 모델 목록 조회가 실패하거나 목록에 있는 대상 모델의 limit 이 양의 정수가 아니면 반영 전체를
    거부하고 어떤 파일도 바뀌지 않는다. 제외 규칙이 조회 실패로 넓어지면 실패한다."""
    _use_real_ctx_queries(monkeypatch)
    if case == "query-fails":
        _t0943_fake_listing(tmp_path, monkeypatch, T0943_LISTING, rc=7)
    else:
        _t0943_fake_listing(tmp_path, monkeypatch, {**T0943_LISTING, SHIPPED_MODEL: {"context": 0, "output": 32768}})
    root, global_dir = _t0943_opencode_tree(tmp_path)
    before = _t0943_watched(root)
    with pytest.raises(harness_ctx.HarnessCtxError) as caught:
        _apply(root, global_dir)
    # 조회 실패 사유에는 opencode 2.x 가 필요하다는 고정 문장이 실린다(1.x 는 도움말만 내고 rc 1 로 끝난다).
    expected = ("rc=7 (opencode 2.x 가 있어야 합니다): boom" if case == "query-fails"
                else f"{SHIPPED_MODEL} limit 이 양의 정수가 아닙니다")
    assert expected in str(caught.value), caught.value
    assert _t0943_watched(root) == before


def _t0955_path_without_opencode() -> str:
    """현재 PATH 에서 `opencode` 실행 파일이 있는 폴더를 뺀 값."""
    return os.pathsep.join(folder for folder in os.environ.get("PATH", "").split(os.pathsep)
                           if folder and shutil.which("opencode", path=folder) is None)


def _t0955_install(tmp_path: Path, path: str):
    import subprocess
    dest = tmp_path / "adopter"
    env = {**os.environ, "PATH": path, "PM_NONINTERACTIVE": "1"}
    completed = subprocess.run(
        [sys.executable, str(TOOLS / "pm_import.py"), "--new", str(dest), "--harness", "opencode",
         "--name", "P", "--fill", "manual", "--from", str(REPO)],
        cwd=str(tmp_path), env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True,
        encoding="utf-8", errors="replace", timeout=300)
    return dest, completed, f"--- stdout ---\n{completed.stdout[-3000:]}\n--- stderr ---\n{completed.stderr[-3000:]}"


@_needs_posix_fake
def test_t0955_opencode_install_with_unlisted_shipped_model(local_conf, tmp_path):
    """AT-004 — 출하 모델이 목록에 없는 opencode 에서 실제 `pm_import --new --harness opencode` 자식 프로세스가
    rc 0 으로 끝난다. 템플릿 `limit` 가 그대로이고 PC 전용 파일·기록에 opencode 가 없으며 표준오류가 그
    모델을 알린다."""
    fakebin = install_fake_opencode(tmp_path / "fakebin", listing_for(
        {"opencode/big-pickle": ()}, {"opencode/big-pickle": {"context": 200000, "output": 32000}}))
    dest, completed, output = _t0955_install(tmp_path, path_with(fakebin))
    assert completed.returncode == 0, output
    document = _jsonc(path=dest / ".opencode/opencode.jsonc")
    assert document["provider"]["ollama"]["models"][SHIPPED_MODEL_ID]["limit"] == T0955_SHIPPED_LIMIT
    assert "compaction" not in document
    assert not (dest / LOCAL_FILES["opencode"]).exists()
    assert "opencode" not in _t0955_record(dest, local_conf)["harnesses"]
    assert f"{T0955_EXCLUDED}: {SHIPPED_MODEL}" in completed.stderr, output


def test_t0955_opencode_install_without_opencode_refuses(tmp_path):
    """AT-004 — PATH 에 opencode 가 없으면 모델 한도를 알 수 없어 설치가 첫 파일 변경 전에 rc 1 로 멈추고
    PATH 부재를 알린다(판정을 얻지 못하면 막는다)."""
    dest, completed, output = _t0955_install(tmp_path, _t0955_path_without_opencode())
    assert completed.returncode == 1, output
    assert "--harness 로 고른 opencode 의 실행 파일이 PATH 에 없습니다" in completed.stderr, output
    assert not (dest / ".opencode").exists() and not (dest / ".git").exists(), output


@_needs_posix_fake
def test_t0955_update_apply_with_unlisted_shipped_model(tmp_path, monkeypatch, capsys):
    """AT-005 — 출하 모델이 목록에 없을 때 갱신의 반영 단계(`update_adapters.apply_harness_ctx_limits`)가 True 를
    돌려주고 멈춤 문구 없이 제외 모델을 알린다."""
    _use_real_ctx_queries(monkeypatch)
    _t0943_fake_listing(tmp_path, monkeypatch, {"opencode/big-pickle": {"context": 200000, "output": 32000}})
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path / "xdg-config"))
    root = _project(tmp_path, harnesses=("opencode",), conf=T0943_CONF)
    capsys.readouterr()
    assert update_adapters.apply_harness_ctx_limits(
        root, update_adapters.plan_harness_ctx_limits(root), write=True) is True
    err = capsys.readouterr().err
    assert SHIPPED_MODEL in err and "[중단]" not in err, err


# ── T-0949 설정 파일 값과 기록 settings 의 차이 ───────────────────────────────
# 반영(`_t0943_applied`)이 쓴 설정 파일의 값 리터럴을 한 곳 바꿔 차이를 만든다. 상태 조회는 모델 한도를
# 조회하지 않고(교체 지점 4개가 불리면 실패) 아무 파일도 쓰지 않는다.

T0949_LOOKUPS = ("_read_harness_ctx_metadata", "_ctx_claude_threshold", "_ctx_native_protocol")
T0949_GLM_INPUT = f'provider.ollama.models."{SHIPPED_MODEL_ID}".limit.input'


def _t0949_no_lookup(monkeypatch) -> None:
    for name in T0949_LOOKUPS:
        monkeypatch.setattr(harness_ctx, name, lambda *args, _name=name, **kwargs: pytest.fail(f"상태 조회가 {_name} 를 불렀다"))


def _t0949_rewrite(root: Path, relpath: str, old: str, new: str) -> None:
    """반영 결과 리터럴 한 곳을 바꾼다 — 그 리터럴이 파일에 정확히 한 번 있어야 한다."""
    path = root / relpath
    text = path.read_text(encoding="utf-8")
    assert text.count(old) == 1, (relpath, old)
    path.write_text(text.replace(old, new), encoding="utf-8")


def _t0949_status(root: Path, values) -> dict:
    """상태 조회 한 번 — 전후로 설정 파일 3개·local.conf·기록 바이트가 같다."""
    before = _t0943_watched(root)
    status = harness_ctx.ctx_budget_status(root, values)
    assert _t0943_watched(root) == before
    return status


@pytest.mark.parametrize("harness, relpath, old, new, path, file_value, record_value", [
    ("claude", ".claude/settings.local.json", '"autoCompactWindow": 597000', '"autoCompactWindow": 600000',
     "autoCompactWindow", 600000, 597000),
    ("codex", ".codex/config.toml", "model_auto_compact_token_limit = 535800",
     "model_auto_compact_token_limit = 600000", "model_auto_compact_token_limit", 600000, 535800),
    ("opencode", ".opencode/opencode.json", '"input": 200000', '"input": 210000',
     T0949_GLM_INPUT, 210000, 200000),
])
def test_t0949_settings_mismatch_each_tool(local_conf, tmp_path, monkeypatch, harness, relpath, old, new,
                                           path, file_value, record_value):
    """AT-001 — 반영 직후 세 도구 모두 빈 목록이고, 한 도구의 값을 바꾸면 그 도구만 경로·파일 값·기록 값 한 건."""
    root, values = _t0943_applied(local_conf, tmp_path, monkeypatch)
    _t0949_no_lookup(monkeypatch)
    untouched = _t0949_status(root, values)
    assert {name: row["status"] for name, row in untouched.items()} == dict.fromkeys(conf_schema.CTX_HARNESSES, "ok")
    assert {name: row["settings_mismatch"] for name, row in untouched.items()} == dict.fromkeys(
        conf_schema.CTX_HARNESSES, [])

    _t0949_rewrite(root, relpath, old, new)
    status = _t0949_status(root, values)
    assert status[harness]["settings_mismatch"] == [{"path": path, "file": file_value, "record": record_value}]
    assert {name: row["settings_mismatch"] for name, row in status.items() if name != harness} == dict.fromkeys(
        set(conf_schema.CTX_HARNESSES) - {harness}, [])
    # 차이는 오류가 아니다 — 기존 표시 필드 값은 그대로이고 차이 목록만 더한다.
    assert {key: value for key, value in status[harness].items() if key != "settings_mismatch"} == {
        key: value for key, value in untouched[harness].items() if key != "settings_mismatch"}


def test_t0949_absent_bool_and_unreadable(local_conf, tmp_path, monkeypatch):
    """AT-002 — 키가 없으면 `file` null, bool 은 정수로 보지 않는다. 풀지 못하는 설정 파일은 그 도구만 error 이고
    사유는 그 파일과 원인이다(반영 머리말 없음)."""
    root, values = _t0943_applied(local_conf, tmp_path, monkeypatch)
    _t0949_no_lookup(monkeypatch)
    _t0949_rewrite(root, ".codex/config.toml", "model_auto_compact_token_limit = 535800\n", "")
    _t0949_rewrite(root, LOCAL_FILES["claude"], '"autoCompactWindow": 597000', '"autoCompactWindow": true')
    status = _t0949_status(root, values)
    assert status["codex"]["settings_mismatch"] == [
        {"path": "model_auto_compact_token_limit", "file": None, "record": 535800}]
    assert status["claude"]["settings_mismatch"] == [{"path": "autoCompactWindow", "file": True, "record": 597000}]
    assert status["opencode"]["settings_mismatch"] == []

    codex = root / ".codex/config.toml"
    codex.write_text("<<<<<<< HEAD\n" + codex.read_text(encoding="utf-8"), encoding="utf-8")
    status = _t0949_status(root, values)
    assert set(status["codex"]) == {"status", "reason"} and status["codex"]["status"] == "error"
    assert status["codex"]["reason"].startswith(".codex/config.toml 를 풀지 못했습니다"), status["codex"]["reason"]
    assert "반영하지 않았습니다" not in status["codex"]["reason"]
    assert status["claude"]["status"] == "ok" and status["opencode"]["status"] == "ok"


def test_t0949_apply_reread_refuses_unwritten_value(tmp_path, monkeypatch):
    """AT-003 — 같음 규칙(`_harness_ctx_same`)을 반영 재판독과 함께 쓴다. 값을 쓰지 않는 JSONC 편집 대역으로
    반영하면 재판독이 거부하고 어떤 파일도 바뀌지 않는다."""
    _t0943_overrides(monkeypatch)
    root = _project(tmp_path, harnesses=("claude",), conf=T0943_CONF)
    monkeypatch.setattr(jsonc, "_jsonc_set_value", lambda text, path, value: (text, None))
    before = _t0943_watched(root)
    with pytest.raises(harness_ctx.HarnessCtxError) as caught:
        _apply(root, _global_dir(tmp_path))
    assert "반영 결과를 다시 읽었더니" in str(caught.value) and "autoCompactWindow" in str(caught.value)
    assert _t0943_watched(root) == before


def test_t0949_bool_is_not_integer_one():
    """F-001 — 같음 규칙은 bool 을 정수로 보지 않는다. 파이썬에서 `True == 1` 이라 bool 검사가 판정을 바꾸는
    기록 값은 1 뿐이다: 설정 파일 true · 기록 1 은 다름, 설정 파일 1 · 기록 1 은 같음."""
    assert harness_ctx._harness_ctx_same(True, True, 1) is False
    assert harness_ctx._harness_ctx_same(True, 1, 1) is True


# ── T-0952 유휴 압축 끄기 관리 키 ─────────────────────────────────────────────


def test_t0952_bool_target_equals_only_bool():
    """AT-012 — bool 목표는 같은 bool 만 같다. 정수 0·반대 bool·키 없음은 다르다."""
    assert harness_ctx._harness_ctx_same(True, False, False) is True
    assert harness_ctx._harness_ctx_same(True, 0, False) is False
    assert harness_ctx._harness_ctx_same(True, True, False) is False
    assert harness_ctx._harness_ctx_same(False, None, False) is False


def test_t0952_apply_manages_idle_compaction_false(local_conf, tmp_path):
    """AT-007 — `idleCompaction` 이 없는 Claude 설정 파일에 반영이 값 자리만 넣고, 기록·차이 표시가 함께 다룬다."""
    shipped = TEMPLATE_FILES["claude"][0].read_text(encoding="utf-8")
    idle_line = '  "idleCompaction": false,\n'
    assert shipped.count(idle_line) == 1
    without_idle = shipped.replace(idle_line, "", 1)
    root = _project(tmp_path, harnesses=("claude",), texts={".claude/settings.json": without_idle})
    config_dir = _global_dir(tmp_path)
    path = root / ".claude" / "settings.json"

    assert _apply(root, config_dir) == (".claude/settings.json idleCompaction (없음) → false",
                                        ".claude/settings.local.json autoCompactWindow (없음) → 180000")
    after = path.read_text(encoding="utf-8")
    assert _only_insertions(without_idle, after)
    assert after.count('"idleCompaction": false') == 1
    assert json.loads(after)["idleCompaction"] is False
    assert _apply(root, config_dir) == ()

    record = json.loads((root / local_conf.CTX_BUDGET_RELPATH).read_text(encoding="utf-8"))
    assert record["harnesses"]["claude"]["settings"] == {"autoCompactWindow": 180000, "idleCompaction": False}
    values = local_conf.load(root / ".project_manager" / "local.conf").values
    assert harness_ctx.ctx_budget_status(root, values)["claude"]["settings_mismatch"] == []

    path.write_text(after.replace('"idleCompaction": false', '"idleCompaction": true', 1), encoding="utf-8")
    assert harness_ctx.ctx_budget_status(root, values)["claude"]["settings_mismatch"] == [
        {"path": "idleCompaction", "file": True, "record": False}]
    assert _apply(root, config_dir) == (".claude/settings.json idleCompaction true → false",)
    assert path.read_text(encoding="utf-8") == after


def _t0949_set_jsonc(root: Path, relpath: str, path: tuple[str, ...], value) -> None:
    """엔진 JSONC 편집기로 값 하나를 쓴다(없던 경로는 만든다)."""
    target = root / relpath
    text, _old = jsonc._jsonc_set_value(target.read_text(encoding="utf-8"), path, value)
    target.write_text(text, encoding="utf-8")


@pytest.mark.parametrize("case", ["string", "float-equal", "other-key", "unrecorded-model", "parent-not-object",
                                  "missing-file", "not-utf8", "not-object", "record-missing"])
def test_t0949_file_state_matrix(local_conf, tmp_path, monkeypatch, case):
    """T-0949 열거 — 판독 실패·키 없음·bool(AT-002)·같음·다름 밖의 설정 파일 상태. 기록에 없는 경로·다른 키는
    비교하지 않고, 판독 실패는 차이 없음으로 바뀌지 않는다. 기록 오류이면 설정 파일을 읽지 않는다."""
    root, values = _t0943_applied(local_conf, tmp_path, monkeypatch)
    _t0949_no_lookup(monkeypatch)
    claude, opencode = ".claude/settings.json", LOCAL_FILES["opencode"]
    expected_claude: object = []
    if case == "string":
        _t0949_rewrite(root, LOCAL_FILES["claude"], '"autoCompactWindow": 597000', '"autoCompactWindow": "597000"')
        expected_claude = [{"path": "autoCompactWindow", "file": "597000", "record": 597000}]
    elif case == "float-equal":
        _t0949_rewrite(root, LOCAL_FILES["claude"], '"autoCompactWindow": 597000', '"autoCompactWindow": 597000.0')
    elif case == "other-key":
        _t0949_set_jsonc(root, claude, ("env", "UNRELATED_KEY"), "1")
    elif case == "unrecorded-model":
        _t0949_set_jsonc(root, opencode, ("provider", "ollama", "models", "new-model", "limit", "input"), 1)
    elif case == "parent-not-object":
        _t0949_set_jsonc(root, opencode, ("compaction",), 3)
    elif case == "missing-file":
        (root / claude).unlink()
        expected_claude = ".claude/settings.json 를 읽지 못했습니다"
    elif case == "not-utf8":
        (root / claude).write_bytes((root / claude).read_bytes().replace(b"{", "{\"한\": 1,".encode("cp949"), 1))
        expected_claude = ".claude/settings.json 가 UTF-8 이 아닙니다"
    elif case == "not-object":
        (root / claude).write_text("[]", encoding="utf-8")
        expected_claude = ".claude/settings.json 의 최상위가 객체가 아닙니다"
    else:
        # 설정 파일은 두되 풀 수 없는 글로 바꾸고 실행 파일은 있다고 고정한다 — 기록 오류면 설정 파일을 풀지
        # 않으므로 사유는 기록 오류 그대로다(설정 파일 판독 오류도, 설정 파일 없음·실행 파일 없음 사유도 아님).
        (root / local_conf.CTX_BUDGET_RELPATH).unlink()
        (root / claude).write_text("[]", encoding="utf-8")
        monkeypatch.setattr(import_fill, "_harness_binary_available", lambda harness: True)
        expected_claude = "압축 한도 기록이 없습니다"
    status = _t0949_status(root, values)
    if isinstance(expected_claude, list):
        assert status["claude"]["status"] == "ok" and status["claude"]["settings_mismatch"] == expected_claude
    else:
        assert set(status["claude"]) == {"status", "reason"} and status["claude"]["status"] == "error"
        assert status["claude"]["reason"].startswith(expected_claude), status["claude"]["reason"]
        assert "반영하지 않았습니다" not in status["claude"]["reason"]
        if case == "record-missing":
            assert "최상위가 객체가 아닙니다" not in status["claude"]["reason"]
    if case == "parent-not-object":
        assert status["opencode"]["settings_mismatch"] == [
            {"path": "compaction.reserved", "file": None, "record": 12000}]
    elif case != "record-missing":
        assert status["opencode"]["settings_mismatch"] == [] and status["codex"]["settings_mismatch"] == []


@pytest.mark.parametrize("case", ["config-missing", "binary-missing", "record-missing"])
def test_status_reason_for_unrecorded_harness(local_conf, tmp_path, monkeypatch, case):
    """압축 한도 기록에 없는 하네스의 상태 사유 — 다시 반영해도 이 PC 에서 바뀌지 않는 두 경우를 따로 말한다.

    그 하네스 설정 파일이 홈에 없으면 add-harness 안내, 설정 파일은 있고 이 PC 의 PATH 에 실행 파일이 없으면
    실행 파일 설치 안내, 그 밖은 기록 오류 그대로다. 사유만 다르고 꼴(`status`·`reason`)은 같으며 파일을 쓰지 않는다."""
    root, values = _t0943_applied(local_conf, tmp_path, monkeypatch)
    _t0949_no_lookup(monkeypatch)
    record_path = root / local_conf.CTX_BUDGET_RELPATH
    record = json.loads(record_path.read_text(encoding="utf-8"))
    del record["harnesses"]["codex"]
    record_path.write_text(json.dumps(record), encoding="utf-8")
    monkeypatch.setattr(import_fill, "_harness_binary_available", lambda harness: case != "binary-missing")
    if case == "config-missing":
        (root / ".codex" / "config.toml").unlink()

    status = _t0949_status(root, values)

    codex = status["codex"]
    assert set(codex) == {"status", "reason"} and codex["status"] == "error"
    if case == "config-missing":
        assert codex["reason"] == (
            "codex 설정 파일(.codex/config.toml)이 이 홈에 없어 사용 한도를 반영하지 않습니다. "
            "이 하네스를 쓰려면 `pm_config.py add-harness codex` 를 실행하십시오.")
    elif case == "binary-missing":
        assert codex["reason"] == (
            "이 PC 의 PATH 에 codex 실행 파일이 없어 사용 한도를 반영하지 않았습니다. "
            "실행 파일을 설치한 뒤 `pm_config.py apply` 를 다시 실행하십시오.")
    else:
        assert codex["reason"].startswith("codex 압축 한도 기록이 없습니다"), codex["reason"]
        assert codex["reason"].endswith("`pm_config.py apply` 를 다시 실행하십시오."), codex["reason"]
    assert status["claude"]["status"] == "ok" and status["opencode"]["status"] == "ok"


def test_apply_writes_the_planned_values_into_the_settings_text_of_that_moment(tmp_path):
    """쓰기 단계는 계획한 관리 키 값을 쓰는 시점의 설정 파일 텍스트에 넣는다.

    계획 뒤 같은 실행의 앞 단계가 관리 키 밖을 바꿨으면(갱신의 진입 문서 이관이 opencode `instructions` 를 더하는
    것과 같은 경우) 그 내용은 남고 관리 키만 계획 값이 된다."""
    root = _project(tmp_path, harnesses=("claude",), conf="ctx.compact_at_pct=85\n",
                    texts={".claude/settings.json": _old_generation_claude_settings()})
    conf_path = root / ".project_manager" / "local.conf"
    planned = harness_ctx.plan_harness_ctx(root, conf_store.load(conf_path).values, {})
    settings = root / ".claude" / "settings.json"
    document = json.loads(settings.read_text(encoding="utf-8"))
    document["env"]["ADDED_AFTER_PLAN"] = "1"
    settings.write_text(json.dumps(document, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    with fs.local_conf_write_lock(conf_path):
        written, lines = harness_ctx.apply_harness_ctx(root, planned)

    after = json.loads(settings.read_text(encoding="utf-8"))
    assert after["env"]["ADDED_AFTER_PLAN"] == "1"
    assert "autoCompactWindow" not in after
    assert json.loads((root / LOCAL_FILES["claude"]).read_text(encoding="utf-8"))["autoCompactWindow"] == 170000
    assert {".claude/settings.json", LOCAL_FILES["claude"]} <= set(written)
    assert lines == (".claude/settings.json autoCompactWindow 180000 → (지움)",
                     ".claude/settings.local.json autoCompactWindow (없음) → 170000")


def test_update_plan_lookup_failure_lists_moved_keys_without_value_instruction(tmp_path, monkeypatch):
    """옮길 옛 키가 있는 홈에서 모델 한도 조회가 실패하면, 갱신 계획의 문구는 옮기는 옛 키와 새 이름을 적고
    값 검사가 옮긴 값으로 됐다는 사실만 알린다(앞에 값 줄이 없으니 '위 값' 을 가리키지 않는다)."""
    root = _project(tmp_path, harnesses=("claude",),
                    conf="ctx.nudge_pct=30\nctx.stop_pct=20\nctx.window_tokens=200000\n")

    def lookup_fails(*args):
        raise harness_ctx.HarnessCtxError(["Claude Code 모델 한도를 확인하지 못했습니다 (claude 실행 파일 PATH 부재)."])

    monkeypatch.setattr(harness_ctx, "_read_harness_ctx_metadata", lookup_fails)
    with pytest.raises(harness_ctx.HarnessCtxError) as raised:
        update_adapters.plan_harness_ctx_limits(root)

    message = str(raised.value)
    assert "Claude Code 모델 한도를 확인하지 못했습니다" in message, message
    assert "`ctx.stop_pct=20` → `ctx.precompact_at_pct`" in message, message
    assert "값 검사는 옮긴 뒤의 값으로 했습니다" in message, message
    assert "위 값은 옮긴 뒤의 값입니다" not in message, message


def test_apply_skips_a_planned_harness_whose_settings_file_is_gone(tmp_path):
    """계획한 하네스 중 쓸 때 설정 파일이 없는 것은 쓰지도 기록하지도 않는다(설정 파일을 새로 만들지 않는다)."""
    root = _project(tmp_path, harnesses=("claude", "codex"), conf="ctx.compact_at_pct=85\n")
    conf_path = root / ".project_manager" / "local.conf"
    planned = harness_ctx.plan_harness_ctx(root, conf_store.load(conf_path).values, {})
    assert set(planned.entries) == {"claude", "codex"}
    codex_config = root / ".codex" / "config.toml"
    codex_config.unlink()

    with fs.local_conf_write_lock(conf_path):
        written, _lines = harness_ctx.apply_harness_ctx(root, planned)

    assert LOCAL_FILES["claude"] in written
    assert ".codex/config.toml" not in written
    assert not codex_config.exists()
    record = json.loads((root / conf_store.CTX_BUDGET_RELPATH).read_text(encoding="utf-8"))
    assert set(record["harnesses"]) == {"claude"}


def _t1082_codex_protocol(default_rows):
    """설정 층에 model 이 없는 Codex — 모델 목록의 기본 표시(isDefault) 행만 바꿔 준다."""
    def protocol(command, root, requests):
        return {"initialize": {}, "config": {"config": {"model": None, "model_context_window": 600000}},
                "models": {"data": default_rows}}
    return protocol


def test_t1082_codex_without_model_uses_the_default_model_row(local_conf, tmp_path, monkeypatch):
    """설정에 model 이 없으면 Codex 가 실제로 쓰는 모델 목록의 기본 모델로 한도를 잰다(T-1082 실측: 세션 model = isDefault 행)."""
    _use_real_ctx_queries(monkeypatch)
    monkeypatch.setattr(harness_ctx, "_ctx_native_protocol", _t1082_codex_protocol(
        [{"model": "other", "isDefault": False}, {"model": "gpt-6.1-sol", "isDefault": True}]))
    _t0943_codex_cache(tmp_path, monkeypatch, [_T0943_CODEX_CACHE_ROW])
    root = _project(tmp_path, harnesses=("codex",), conf=T0943_CONF)
    assert _apply(root, _global_dir(tmp_path)) == (
        ".codex/config.toml model_auto_compact_token_limit 180000 → 535800",)
    entry = json.loads((root / local_conf.CTX_BUDGET_RELPATH).read_text(encoding="utf-8"))["harnesses"]["codex"]
    assert entry["models"] == [T0943_CODEX_ROW]


@pytest.mark.parametrize("default_rows", [
    [{"model": "gpt-6.1-sol", "isDefault": False}],
    [{"model": "gpt-6.1-sol", "isDefault": True}, {"model": "gpt-6.2-sol", "isDefault": True}],
], ids=["no-default", "two-defaults"])
def test_t1082_codex_default_model_must_be_unique(local_conf, tmp_path, monkeypatch, default_rows):
    """기본 모델 행이 없거나 둘 이상이면 고르지 않고 멈춘다 — 어떤 파일도 바뀌지 않는다."""
    _use_real_ctx_queries(monkeypatch)
    monkeypatch.setattr(harness_ctx, "_ctx_native_protocol", _t1082_codex_protocol(default_rows))
    _t0943_codex_cache(tmp_path, monkeypatch, [_T0943_CODEX_CACHE_ROW])
    root = _project(tmp_path, harnesses=("codex",), conf=T0943_CONF)
    before = _t0943_watched(root)
    with pytest.raises(harness_ctx.HarnessCtxError) as caught:
        _apply(root, _global_dir(tmp_path))
    assert "기본 모델" in str(caught.value)
    assert _t0943_watched(root) == before


def test_t1082_codex_without_model_cache_names_codex_login(local_conf, tmp_path, monkeypatch):
    """로그인하지 않은 Codex 는 모델 캐시를 받지 못한다 — 파일 없음 대신 할 일(`codex login`)로 멈춘다."""
    _use_real_ctx_queries(monkeypatch)
    monkeypatch.setattr(harness_ctx, "_ctx_native_protocol", _t1082_codex_protocol(
        [{"model": "gpt-6.1-sol", "isDefault": True}]))
    home = tmp_path / "codex-home-without-login"
    home.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(home))
    root = _project(tmp_path, harnesses=("codex",), conf=T0943_CONF)
    before = _t0943_watched(root)
    with pytest.raises(harness_ctx.HarnessCtxError) as caught:
        _apply(root, _global_dir(tmp_path))
    assert ("로그인하지 않았으면 `codex login` 으로 로그인하고, 로그인했으면 네트워크를 쓸 수 있는 곳(샌드박스 밖)에서 "
            "다시 실행하십시오") in str(caught.value)
    assert _t0943_watched(root) == before


# ── T-1084 이 PC 의 PATH 에 실행 파일이 없는 하네스 ─────────────────────────────────
T1084_SKIP_LINE = (
    "사용 한도를 반영하지 않은 하네스(이 PC 의 PATH 에 실행 파일 없음): opencode, codex. "
    "실행 파일을 설치한 뒤 `pm_config.py apply` 를 다시 실행하십시오.")


def _t1084_only_claude_on_path(tmp_path: Path, monkeypatch) -> None:
    """PATH 를 가짜 claude 하나만 있는 폴더로 바꾼다(codex·opencode 실행 파일 없음)."""
    folder = tmp_path / "only-claude"
    folder.mkdir()
    command = folder / ("claude.exe" if os.name == "nt" else "claude")
    command.write_text("#!/bin/sh\nexit 91\n", encoding="utf-8")
    command.chmod(0o755)
    monkeypatch.setenv("PATH", str(folder))


def test_t1084_update_skips_a_harness_whose_cli_is_not_on_path(local_conf, tmp_path, monkeypatch, capsys):
    """설정 파일이 셋인 PM 홈을 PATH 에 claude 만 있는 PC 에서 갱신해도 멈추지 않는다 — codex·opencode 는 묻지 않고
    그 설정 파일을 그대로 두며 한 줄로 알린다. 조회는 실제 함수이고 교체 지점(`_ctx_native_protocol`)도 실제 함수의
    첫 줄과 같이 `contract.resolve_executable` 로 실행 파일을 찾는다."""
    _use_real_ctx_queries(monkeypatch)
    calls = []
    claude_protocol = _t0943_claude_protocol(calls)

    def protocol(command, root, requests):
        contract.resolve_executable(command[0], None)
        return claude_protocol(command, root, requests)

    monkeypatch.setattr(harness_ctx, "_ctx_native_protocol", protocol)
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path / "xdg-config"))
    _t1084_only_claude_on_path(tmp_path, monkeypatch)
    root = _project(tmp_path, conf=T0943_CONF)
    before = _t0943_watched(root)
    capsys.readouterr()

    assert update_adapters.apply_harness_ctx_limits(
        root, update_adapters.plan_harness_ctx_limits(root), write=True) is True

    assert capsys.readouterr().err == T1084_SKIP_LINE + "\n"
    assert calls == ["auto", "597000"]
    for relpath in (".codex/config.toml", ".opencode/opencode.jsonc"):
        assert (root / relpath).read_bytes() == before[root / relpath], relpath
    record = json.loads((root / local_conf.CTX_BUDGET_RELPATH).read_text(encoding="utf-8"))
    assert set(record["harnesses"]) == {"claude"}


def test_t1084_skipped_harness_is_applied_once_its_cli_is_on_path(local_conf, tmp_path, monkeypatch, capsys):
    """건너뛴 하네스는 실행 파일이 PATH 에 생긴 뒤의 다음 반영이 따라잡는다 — 건너뜀을 어디에도 적어 두지 않는다."""
    root = _project(tmp_path, conf=T0943_CONF)
    monkeypatch.setattr(import_fill, "_harness_binary_available", lambda harness: harness == "claude")
    _apply(root, _global_dir(tmp_path))
    monkeypatch.setattr(import_fill, "_harness_binary_available", lambda harness: True)
    capsys.readouterr()

    lines = _apply(root, _global_dir(tmp_path))

    assert "사용 한도를 반영하지 않은 하네스" not in capsys.readouterr().err
    assert ".codex/config.toml model_auto_compact_token_limit 180000 → 188000" in lines
    record = json.loads((root / local_conf.CTX_BUDGET_RELPATH).read_text(encoding="utf-8"))
    assert set(record["harnesses"]) == {"claude", "codex", "opencode"}


def test_t1084_ctx_record_helper_does_not_need_the_pcs_cli(tmp_path, monkeypatch):
    """`install_ctx_record` 는 시험 PC 의 PATH 에 하네스 CLI 가 없어도 기록을 만든다 — 훅·상태줄·구동기 시험이 이
    도우미로 기록을 깔고, 반영은 PATH 에 실행 파일이 없는 하네스를 건너뛴다(T-1084)."""
    empty = tmp_path / "empty-path"
    empty.mkdir()
    monkeypatch.setenv("PATH", str(empty))
    root = tmp_path / "runtime"

    install_ctx_record(root)

    record = json.loads((root / conf_store.CTX_BUDGET_RELPATH).read_text(encoding="utf-8"))
    assert set(record["harnesses"]) == {"claude"}
