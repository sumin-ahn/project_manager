"""add-harness 소스 해소 테스트 (T-0282 · ADR-0048 gap).

`pm_config add-harness <harness>` 가 **imported 인스턴스**(scoped-core 사본·`templates/` 부재·
② PM 홈 구조)에서 어댑터 소스를 못 찾던 갭을 닫는다. 소스 해소 우선순위(add_harness 단일 진실):

    explicit `--from`  >  dest local.conf upstream(path·templates 보유)  >  dest 자신(templates
    보유·framework-checkout 자기전환)  >  친화 FileNotFoundError

URL upstream 은 로컬 소스(경로 upstream·dest 자기전환)가 없을 때 **로컬 캐시 checkout**
(`resolve_upstream_url_cache` — clone/fetch)으로 해소한다(T-0908). 캐시 실패는 다음 후보로
미끄러지지 않고 `UpstreamCacheError` 로 멈춘다. 실 clone 산출물 판정은
`tests/test_pm_update_url_cache.py`(로컬 bare + file://) 소관이고, 여기선 연결과 우선순위만 본다.

커버:
  - 소스 해소 precedence(_resolve_add_harness_source) — explicit·upstream(절대/상대)·URL 캐시·
    dest 자기전환·친화 에러·local.conf 부재.
  - add_harness end-to-end(source_root=None) — imported 인스턴스 자동 upstream 해소로 `.opencode/**`
    +`AGENTS.md` plan 산출 · explicit --from override.
  - pm_config `--from` 노출 + source_root forward(cmd_add_harness·dispatch·help surface).
"""
from __future__ import annotations

from pm_engine.app import harness_ctx
from pm_engine.app import import_fill
from pm_engine.infra import install_git

import argparse
import datetime
import importlib.util
import json
from pathlib import Path

import pytest

from _manager_home import _known_ctx_installation
from pm_engine.app import add_harness
from pm_engine.domain import install_rules
from pm_engine.infra import upstream_git
from pm_engine.infra import pm_paths

REPO = Path(__file__).resolve().parents[1]
# 설치·추가를 실행하는 엔진 Home(이 checkout).
ENGINE_HOME = pm_paths.home_at(REPO)
TOOLS = REPO / ".project_manager" / "tools"


def _load(name: str):
    spec = importlib.util.spec_from_file_location(name, TOOLS / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


@pytest.fixture(scope="module")
def pm_import():
    return _load("pm_import")


@pytest.fixture(scope="module")
def pm_config():
    return _load("pm_config")


@pytest.fixture(autouse=True)
def _known_native_capacity(tmp_path,monkeypatch):
    from _manager_home import known_ctx_overrides
    for name,override in known_ctx_overrides(capacity=200000,context=232000).items():
        monkeypatch.setattr(harness_ctx,name,override)


@pytest.fixture(autouse=True)
def _hermetic_opencode_models(monkeypatch):
    """T-0033 과 같은 방식 — apply 경로(resolve_opencode_model)가 라이브 opencode 모델 목록 조회 를 치지
    않도록 (False, []) 고정(미설치 동치). 이 파일의 add_harness 는 전부 dry_run 이라 실제로 도달
    하지 않지만 hermetic 보험."""
    monkeypatch.setattr(import_fill, "_real_models_runner", lambda source, root: (False, []))


# ── 헬퍼 ──────────────────────────────────────────────────────────────────────

# 테스트 kwargs 는 python 식별자라 dot 표기를 담을 수 없다 — conf 키로 옮겨 쓴다.
_CONF_KEY_ALIASES = {"upstream": "upstream.path", "project_name": "project.name",
                     "py": "runtime.py", "user": "identity.user"}


def _write_local_conf(dest_root: Path, **keys: str) -> None:
    """dest_root/.project_manager/local.conf 를 주어진 키로 쓴다."""
    conf_dir = dest_root / ".project_manager"
    conf_dir.mkdir(parents=True, exist_ok=True)
    lines = [f"{_CONF_KEY_ALIASES.get(k, k)}={v}" for k, v in keys.items()]
    (conf_dir / "local.conf").write_text("\n".join(lines) + "\n", encoding="utf-8")


def _make_fake_framework(root: Path, harness: str) -> Path:
    """root 에 templates/<dir>/ 만 갖춘 최소 프레임워크 checkout 을 만든다(helper 해소 프로브용)."""
    for name in {"claude": "claude_code", "opencode": "opencode"}[harness].split():
        (root / "templates" / name).mkdir(parents=True, exist_ok=True)
        (root / "templates" / name / ".keep").write_text("x", encoding="utf-8")
    return root


def _build_live_instance(pm_import, dest: Path, harness: str) -> Path:
    """`--new` 로 라이브 인스턴스 트리를 만든다(scoped-core·templates 부재)."""
    rc = import_cmd.main(pm_paths.home_at(pm_import.REPO), ["--new", str(dest), "--harness", harness, "--name", "Live Inst"])
    assert rc == 0, f"라이브 인스턴스 셋업 실패(rc={rc}·harness={harness})."
    return dest


def _set_conf_upstream(dest_root: Path, value: str) -> None:
    """dest 의 local.conf upstream= 값을 결정적으로 덮는다(테스트 격리)."""
    conf = dest_root / ".project_manager" / "local.conf"
    text = conf.read_text(encoding="utf-8") if conf.is_file() else ""
    lines = [l for l in text.splitlines() if not l.strip().startswith("upstream.path=")]
    lines.append(f"upstream.path={value}")
    conf.write_text("\n".join(lines) + "\n", encoding="utf-8")


def _plan_relpaths(plan, dest: Path) -> list[str]:
    return sorted(a.dst.resolve().relative_to(dest.resolve()).as_posix() for a in plan)


# 어댑터 네임스페이스 참조 규칙(구현과 독립). ADR-0070 D5 ①: adapter dir 는 튜플(codex 는 이중
# `.codex`+`.agents`·나머지는 단일). render_excl = @render 엔진 리소스(claude 만 — codex/opencode 는 없음).
_ADD_HARNESS_NS = {
    "opencode": ((".opencode",), "AGENTS.md", ()),
    "claude": ((".claude",), "CLAUDE.md", (".claude/agents/", ".claude/skills/")),
    "codex": ((".codex", ".agents"), "AGENTS.md", ()),
}


def _rel_in_namespace(rel: str, added_harness: str) -> bool:
    adapter_dirs, root_doc, render_excl = _ADD_HARNESS_NS[added_harness]
    in_ns = rel == root_doc or any(rel.startswith(d + "/") for d in adapter_dirs)
    return in_ns and not any(rel.startswith(x) for x in render_excl)


# ── 소스 해소 precedence (_resolve_add_harness_source) ────────────────────────

def test_resolve_source_prefers_explicit(pm_import, tmp_path):
    """explicit `--from` 은 upstream 보다 우선하고 그대로 resolve 된다(기존 계약)."""
    dest = tmp_path / "inst"
    _make_fake_framework(dest, "opencode")            # dest 도 templates 보유(자기전환 후보)
    _write_local_conf(dest, upstream=str(_make_fake_framework(tmp_path / "up", "opencode")))
    explicit = _make_fake_framework(tmp_path / "explicit_fw", "opencode")
    got = upstream_git._resolve_add_harness_source(dest, "opencode", explicit)
    assert got == explicit.resolve()


def test_resolve_source_from_upstream_absolute_path(pm_import, tmp_path):
    """dest 에 templates 부재(imported) → local.conf upstream(절대 path·templates 보유)에서 해소."""
    fw = _make_fake_framework(tmp_path / "fw", "opencode")
    dest = tmp_path / "inst"
    _write_local_conf(dest, upstream=str(fw))         # dest 자신엔 templates 없음
    got = upstream_git._resolve_add_harness_source(dest, "opencode", None)
    assert got == fw.resolve()


def test_resolve_source_from_upstream_relative_path(pm_import, tmp_path):
    """상대 upstream 은 인스턴스 루트(dest) 기준으로 해소된다(cwd 무관)."""
    dest = tmp_path / "inst"
    _make_fake_framework(dest / "fw", "opencode")     # dest/fw 에 templates
    _write_local_conf(dest, upstream="fw")            # 상대 경로
    got = upstream_git._resolve_add_harness_source(dest, "opencode", None)
    assert got == (dest / "fw").resolve()


def test_resolve_source_url_upstream_failure_is_loud(pm_import, tmp_path):
    """URL upstream 은 캐시로 해소한다 — 그 캐시를 못 만들면 친화 에러로 바꾸지 않고 멈춘다.

    옛 계약(URL skip → 말단 FileNotFoundError)은 "소스가 없다" 로 읽혀 채택자가 --from 을 찾게
    했지만, 실제 사유는 "상류를 못 받았다" 다. 도달 불가 `file://`(네트워크 0)로 그 구분을 박는다.
    """
    dest = tmp_path / "inst"
    _write_local_conf(dest, upstream=(tmp_path / "absent.git").as_uri())
    with pytest.raises(upstream_git.UpstreamCacheError) as exc:
        upstream_git._resolve_add_harness_source(dest, "opencode", None)
    assert "clone 실패" in str(exc.value)


def test_resolve_source_prefers_dest_self_over_url_cache(pm_import, tmp_path):
    """dest 에 templates 가 있으면 URL upstream 이어도 캐시를 만들지 않는다(네트워크는 마지막 수단)."""
    dest = _make_fake_framework(tmp_path / "fwdest", "opencode")
    _write_local_conf(dest, upstream=(tmp_path / "absent.git").as_uri())

    assert upstream_git._resolve_add_harness_source(dest, "opencode", None) == dest.resolve()
    assert not (dest / ".project_manager" / ".local" / "upstream-cache").exists(), \
        "로컬 소스로 끝나는 경우에 캐시 clone 을 시도했다"


def test_resolve_source_dest_self_when_has_templates(pm_import, tmp_path):
    """framework-checkout 자기전환: upstream 미해소여도 dest 에 templates 있으면 dest(회귀 보존)."""
    dest = _make_fake_framework(tmp_path / "fwdest", "opencode")
    _write_local_conf(dest, upstream="")              # 쓸 만한 upstream 없음
    got = upstream_git._resolve_add_harness_source(dest, "opencode", None)
    assert got == dest.resolve()


def test_resolve_source_friendly_error_when_unresolvable(pm_import, tmp_path):
    """dest templates 부재 + upstream 부재 → actionable FileNotFoundError."""
    dest = tmp_path / "inst"
    _write_local_conf(dest, project_name="X")         # upstream 키 없음·templates 없음
    with pytest.raises(FileNotFoundError) as exc:
        upstream_git._resolve_add_harness_source(dest, "opencode", None)
    msg = str(exc.value)
    assert "--from" in msg and "upstream" in msg


def test_resolve_source_no_local_conf_falls_through(pm_import, tmp_path):
    """local.conf 부재 + dest templates 부재 → 친화 에러(침묵 대체 동작 없음)."""
    dest = tmp_path / "inst"
    dest.mkdir()
    with pytest.raises(FileNotFoundError):
        upstream_git._resolve_add_harness_source(dest, "opencode", None)


def test_resolve_source_upstream_without_templates_falls_to_error(pm_import, tmp_path):
    """upstream 이 path 이나 templates/<harness> 부재면 skip → 말단 에러(오해소 방지)."""
    bare = tmp_path / "bare"                            # templates 없는 디렉토리
    bare.mkdir()
    dest = tmp_path / "inst"
    _write_local_conf(dest, upstream=str(bare))
    with pytest.raises(FileNotFoundError):
        upstream_git._resolve_add_harness_source(dest, "opencode", None)


def test_resolve_source_harness_specific_templates(pm_import, tmp_path):
    """해소 프로브는 harness 별 어댑터 디렉토리를 본다 — opencode 만 있는 upstream 은 claude 미해소."""
    fw = _make_fake_framework(tmp_path / "fw", "opencode")   # templates/opencode 만
    dest = tmp_path / "inst"
    _write_local_conf(dest, upstream=str(fw))
    # opencode 는 해소.
    assert upstream_git._resolve_add_harness_source(dest, "opencode", None) == fw.resolve()
    # claude(templates/claude_code 부재)는 upstream 스킵 → dest-self 도 없어 에러.
    with pytest.raises(FileNotFoundError):
        upstream_git._resolve_add_harness_source(dest, "claude", None)


# ── add_harness end-to-end (source_root=None → upstream 자동 해소) ────────────

def test_add_harness_auto_resolves_upstream_end_to_end(pm_import, tmp_path):
    """imported 인스턴스(templates 부재)에 add-harness → upstream(REPO)에서 opencode 어댑터 plan.

    ② 케이스의 하네스-독립 재현: dest 는 claude 로 만든 scoped-core(templates 없음)·local.conf
    upstream=REPO(templates 보유). source_root 미지정으로 add_harness 를 걸면 더 이상 templates
    부재 에러가 아니라 upstream 에서 `.opencode/**`+`AGENTS.md` plan 을 산출한다.
    """
    dest = _build_live_instance(pm_import, tmp_path / "imported", "claude")
    assert not (dest / "templates").exists(), "imported 인스턴스는 scoped-core(templates 부재)여야."
    _set_conf_upstream(dest, str(REPO))
    plan = add_harness.add_harness(ENGINE_HOME, dest, "opencode", dry_run=True)   # source_root=None
    rels = _plan_relpaths(plan, dest)
    assert rels, "plan 이 비어 있다 — upstream 에서 opencode 어댑터가 해소돼야 한다."
    assert "AGENTS.md" in rels
    assert ".opencode/agents/pm.md" in rels
    assert all(_rel_in_namespace(r, "opencode") for r in rels), rels
    # dry-run = 파일시스템 미변경.
    assert not (dest / ".opencode").exists()


def test_add_harness_explicit_from_overrides_upstream(pm_import, tmp_path):
    """explicit source_root(--from)은 upstream 자동 해소를 override 한다(기존 계약 보존)."""
    dest = _build_live_instance(pm_import, tmp_path / "imported2", "claude")
    _set_conf_upstream(dest, (tmp_path / "absent.git").as_uri())  # URL — 자동 해소면 실패할 값
    # explicit REPO 를 주면 upstream 무관하게 그대로 소스로 쓴다.
    plan = add_harness.add_harness(ENGINE_HOME, dest, "opencode", dry_run=True, source_root=REPO)
    rels = _plan_relpaths(plan, dest)
    assert "AGENTS.md" in rels and ".opencode/agents/pm.md" in rels


def test_add_harness_imported_instance_reports_cache_failure(pm_import, tmp_path, capsys):
    """imported 인스턴스 + 도달 불가 URL upstream — 캐시 실패가 CLI 경계에서 rc 1 로 번역된다."""
    dest = _build_live_instance(pm_import, tmp_path / "imported3", "claude")
    _set_conf_upstream(dest, (tmp_path / "absent.git").as_uri())
    with pytest.raises(upstream_git.UpstreamCacheError):
        add_harness.add_harness(ENGINE_HOME, dest, "opencode", dry_run=True)      # source_root=None

    capsys.readouterr()
    rc = add_harness.add_harness_cli(ENGINE_HOME, dest, "opencode", dry_run=True)
    assert rc == 1, "캐시 실패가 rc 1 로 번역되지 않음(traceback 노출)"
    assert "clone 실패" in capsys.readouterr().err


# ── codex add-harness (세 번째 하네스·ADR-0070 D5·T-0403) ─────────────────────
# codex 어댑터 네임스페이스 = `.codex/**`(agents·config·hooks·relay) + `.agents/**`(skills remap) +
# `AGENTS.md`(공통 코어). 라이브 호스트(claude 또는 opencode)에 비파괴 추가. AGENTS.md 는 opencode 와
# byte-identical(공통 코어) → opencode 호스트에선 git-safe skip 으로 무충돌(D3 C-v2 부수 이득).

import shutil as _shutil_for_git       # noqa: E402 — 실 git 가용 여부(explicit commit 케이스).
import subprocess as _sp_for_git       # noqa: E402
from pm_engine.cli import config_install
from pm_engine.cli import import_cmd

requires_git = pytest.mark.skipif(
    _shutil_for_git.which("git") is None,
    reason="git 바이너리 부재 — 실 git commit 통합 케이스 skip(dry-run 케이스는 항상 실행).",
)


def _git_commit_all(dest: Path) -> None:
    """dest git repo 의 현재 트리를 전부 커밋 — 이후 파일이 '추적&미변경'(git-safe)이 되게 한다."""
    ident = ["-c", "user.email=t@t", "-c", "user.name=t"]
    _sp_for_git.run(["git", "-C", str(dest), "add", "-A"], check=True, capture_output=True)
    _sp_for_git.run(["git", "-C", str(dest), *ident, "commit", "-m", "seed"],
                    check=True, capture_output=True)


def test_add_harness_codex_onto_claude_host_lays_down_adapter(pm_import, tmp_path):
    """claude 호스트에 codex add(dry-run): codex 어댑터(.codex/**·.agents/skills·AGENTS.md)만 산출·
    엔진/wiki/claude 어댑터 불가침·전부 codex 네임스페이스 안(dual-namespace 스코프 정확성)."""
    dest = _build_live_instance(pm_import, tmp_path / "cl_host", "claude")
    _set_conf_upstream(dest, str(REPO))
    plan = add_harness.add_harness(ENGINE_HOME, dest, "codex", dry_run=True)      # source_root=None
    rels = _plan_relpaths(plan, dest)
    assert rels, "plan 이 비어 있다 — codex 어댑터가 해소돼야 한다."
    assert "AGENTS.md" in rels                                     # claude 호스트엔 없던 공통 코어 신규
    assert any(r.startswith(".codex/agents/") for r in rels), rels
    assert any(r.startswith(".agents/skills/") for r in rels), rels
    # 전부 codex 네임스페이스 안(불변식).
    assert all(_rel_in_namespace(r, "codex") for r in rels), rels
    # 네임스페이스 밖(엔진·wiki·claude 어댑터·파사드)은 0개.
    assert not [r for r in rels if r.startswith(".project_manager/")], rels
    assert not [r for r in rels if r.startswith(".claude/")], rels
    assert "CLAUDE.md" not in rels
    # dry-run = 파일시스템 미변경.
    assert not (dest / ".codex").exists()
    assert not (dest / ".agents").exists()


def test_add_harness_applies_ctx_values(pm_import, tmp_path, capsys):
    """T-0923 AT-015 — 더한 하네스의 설정 파일에도 local.conf 사용 한도가 들어간다(어댑터 설정 기록을 적은 뒤).

    claude 프로젝트에 `ctx.compact_at_pct=85` 를 두고 codex 를 더하면 codex 설정 파일의 압축
    지점이 170000(200000 × 85%), 창이 200000 이다 — 템플릿 값 180000 에 멈추지 않는다."""
    import tomllib

    dest = _build_live_instance(pm_import, tmp_path / "ctx_host", "claude")
    _set_conf_upstream(dest, str(REPO))
    conf = dest / ".project_manager" / "local.conf"
    conf.write_text(conf.read_text(encoding="utf-8").replace(
        "ctx.compact_at_pct=90", "ctx.compact_at_pct=85"), encoding="utf-8")
    capsys.readouterr()

    add_harness.add_harness(ENGINE_HOME, dest, "codex", dry_run=False)

    document = tomllib.loads((dest / ".codex" / "config.toml").read_text(encoding="utf-8"))
    assert document["model_auto_compact_token_limit"] == 170000
    assert "model_context_window" not in document
    out = capsys.readouterr().out
    assert ".codex/config.toml model_auto_compact_token_limit 180000 → 170000" in out
    # 이미 있던 claude 설정(사용 한도는 PC 전용 파일)도 같은 conf 로 맞춰진다(반영은 있는 하네스 전부다).
    settings = json.loads((dest / ".claude" / "settings.local.json").read_text(encoding="utf-8"))
    assert settings["autoCompactWindow"] == 170000


def test_add_harness_skips_harness_ctx_apply_while_legacy_keys_remain(pm_import, tmp_path, capsys):
    """옛 키(`ctx.window_tokens`)가 남은 conf 에서도 add-harness 는 끝까지 간다(rc 0).

    반영만 건너뛰고 그 사실과 옛 키를 한 줄로 알린다 — 이름 이동은 pm-update 가 하고 그 실행이
    반영한다. 이미 있던 설정 파일은 그대로다(옛 값 300000 으로 추측해 쓰지 않는다)."""
    dest = _build_live_instance(pm_import, tmp_path / "legacy_host", "claude")
    _set_conf_upstream(dest, str(REPO))
    conf = dest / ".project_manager" / "local.conf"
    conf.write_text(conf.read_text(encoding="utf-8") + "ctx.window_tokens=300000\n",
                    encoding="utf-8")
    settings = dest / ".claude" / "settings.json"
    settings_before = settings.read_bytes()
    capsys.readouterr()

    assert add_harness.add_harness_cli(ENGINE_HOME, dest, "codex", dry_run=False) == 0

    out = capsys.readouterr().out
    assert "하네스 설정 반영을 건너뜁니다" in out and "ctx.window_tokens" in out
    assert (dest / ".codex" / "config.toml").is_file()
    assert settings.read_bytes() == settings_before


def test_add_harness_codex_namespace_invariant_zero_outside(pm_import, tmp_path):
    """불변식(ADR-0048 Decision 5·codex): codex add plan 이 codex 네임스페이스 밖 relpath 0개."""
    dest = _build_live_instance(pm_import, tmp_path / "cl_host_inv", "claude")
    _set_conf_upstream(dest, str(REPO))
    plan = add_harness.add_harness(ENGINE_HOME, dest, "codex", dry_run=True)
    rels = _plan_relpaths(plan, dest)
    outside = [r for r in rels if not _rel_in_namespace(r, "codex")]
    assert outside == [], f"codex add plan 에 네임스페이스 밖 relpath 포함(불변식 위반): {outside}"


@requires_git
def test_add_harness_codex_onto_opencode_host_agents_md_git_safe_skip(pm_import, tmp_path):
    """opencode 호스트에 codex add: AGENTS.md 는 공통 코어라 git 추적&미변경이면 git-safe skip
    (백업 없이 덮기) — 파괴적 백업 churn 없이 무충돌(D3 C-v2 부수 이득). codex 어댑터는 신규 안착."""
    dest = _build_live_instance(pm_import, tmp_path / "oc_host", "opencode")
    agents_before = (dest / "AGENTS.md").read_bytes()
    _git_commit_all(dest)                                         # AGENTS.md 를 추적&미변경으로
    _set_conf_upstream(dest, str(REPO))                          # (local.conf 만 dirty·AGENTS.md 는 clean)
    plan = add_harness.add_harness(ENGINE_HOME, dest, "codex", dry_run=True)     # source_root=None
    agents = next((a for a in plan if a.dst == dest / "AGENTS.md"), None)
    assert agents is None, "추적된 instance-owned AGENTS.md가 plan에 들어가면 안 된다."
    assert (dest / "AGENTS.md").read_bytes() == agents_before
    # codex 고유 어댑터는 opencode 호스트엔 없어 신규 안착.
    rels = _plan_relpaths(plan, dest)
    assert any(r.startswith(".codex/agents/") for r in rels), rels
    assert any(r.startswith(".agents/skills/") for r in rels), rels


def test_add_harness_render_failure_stops_with_one_line(pm_import, tmp_path, capsys):
    """허용 밖 추론 값으로 카드 렌더가 멈춘 하네스 추가는 traceback 대신 `[중단]` 한 줄과 rc 1 로 끝난다."""
    dest = _build_live_instance(pm_import, tmp_path / "render_stop", "claude")
    _set_conf_upstream(dest, str(REPO))
    conf = dest / ".project_manager" / "local.conf"
    conf.write_text(conf.read_text(encoding="utf-8") + "delegate.architect.reasoning=bogus\n", encoding="utf-8")
    capsys.readouterr()

    rc = add_harness.add_harness_cli(ENGINE_HOME, dest, "codex", dry_run=False)

    err = capsys.readouterr().err
    assert rc == 1
    stop = [line for line in err.splitlines() if line.startswith("[중단] 하네스 추가를 마치지 못했습니다: ")]
    assert len(stop) == 1, err
    assert "`delegate.architect.reasoning=bogus`" in stop[0]
    assert stop[0].endswith("고친 뒤 같은 명령을 다시 실행하십시오."), stop[0]
    assert "Traceback" not in err


def test_add_harness_codex_apply_prints_trust_guidance(pm_import, tmp_path, capsys):
    """codex add-harness 실적용 완료 출력에 loud 2단계 trust 안내(D5) + 실제 laydown sanity."""
    dest = _build_live_instance(pm_import, tmp_path / "cl_host_apply", "claude")
    _set_conf_upstream(dest, str(REPO))
    add_harness.add_harness(ENGINE_HOME, dest, "codex", dry_run=False)           # 실적용
    out = capsys.readouterr().out
    assert "2단계 trust 승인" in out              # loud 헤더(copy 로그 `.../hooks/` 경로와 충돌 회피)
    assert "hook trust" in out
    assert "trust_level" not in out and "안 먹는다" not in out   # `-c` 신뢰 지정이 안 먹는다는 틀린 문장 없음
    # 실제로 laydown 됐는지 sanity.
    assert (dest / "AGENTS.md").is_file()
    assert (dest / ".codex" / "agents").is_dir()
    assert (dest / ".agents" / "skills").is_dir()


# ── add-harness 백업 → 백업 폴더 안 .gitignore 위생 ────────
# add_harness 가 중앙 백업(`.pm_import_backups/`)을 만들면 백업 폴더 안 `.gitignore`(`*`)가
# 함께 생겨 채택자 git status 오염을 막고 루트 `.gitignore` 는 바뀌지 않는다. 백업은
# instance-owned AGENTS.md가 아니라 model override 없는 engine-managed agent 충돌로 유도한다.


def _git_commit_paths(dest: Path, *relpaths: str) -> None:
    """dest git repo 에서 *지정 경로만* 커밋 — 그 파일만 '추적&미변경'(git-safe)이 되고 나머지는
    미커밋 fresh(untracked)로 남는다(.gitignore=git-safe·researcher agent=fresh → 백업 발생 유도)."""
    ident = ["-c", "user.email=t@t", "-c", "user.name=t"]
    _sp_for_git.run(["git", "-C", str(dest), "add", *relpaths], check=True, capture_output=True)
    _sp_for_git.run(["git", "-C", str(dest), *ident, "commit", "-m", "seed subset"],
                    check=True, capture_output=True)


def _git_ignores(dest: Path, relpath: str) -> bool:
    """`git check-ignore <relpath>` rc==0 이면 무시됨(True)."""
    r = _sp_for_git.run(["git", "-C", str(dest), "check-ignore", relpath],
                        capture_output=True, text=True)
    return r.returncode == 0


@requires_git
def test_add_harness_backup_gitignores_backup_dir(pm_import, tmp_path):
    """① 백업 발생(opencode 호스트 + codex add·researcher agent 충돌) → `.pm_import_backups/`
    가 .gitignore 로 무시된다(main import :3289 대칭·채택자 git status 오염 폐쇄)."""
    dest = _build_live_instance(pm_import, tmp_path / "oc_gi", "opencode")
    (dest / ".codex" / "agents").mkdir(parents=True, exist_ok=True)
    (dest / ".codex" / "agents" / "researcher.toml").write_text("LOCAL ENGINE-MANAGED EDIT\n", encoding="utf-8")
    (dest / ".gitignore").write_text("node_modules/\n", encoding="utf-8")   # 사용자 루트 무시 파일
    _git_commit_paths(dest, ".gitignore")            # .gitignore=git-safe·researcher=fresh
    _set_conf_upstream(dest, str(REPO))
    today = datetime.date.today().isoformat()
    add_harness.add_harness(ENGINE_HOME, dest, "codex", dry_run=False)
    backup_root = dest / install_rules.BACKUP_DIR_NAME / today
    # AGENTS.md는 instance-owned라 백업하지 않고, engine-managed researcher 충돌이 백업을 유도한다.
    assert (backup_root / ".codex" / "agents" / "researcher.toml").is_file()
    # 결과: 폴더 안 `.gitignore` 로 git 이 무시하고 루트 `.gitignore` 에는 패턴을 더하지 않는다.
    assert (dest / install_rules.BACKUP_DIR_NAME / ".gitignore").read_text(encoding="utf-8") == "*\n"
    assert f"{install_rules.BACKUP_DIR_NAME}/" not in (dest / ".gitignore").read_text(encoding="utf-8")
    assert _git_ignores(dest, f"{install_rules.BACKUP_DIR_NAME}/{today}/.codex/agents/researcher.toml"), \
        "백업 디렉토리가 git 에 무시되지 않음."


@requires_git
def test_add_harness_no_backup_leaves_gitignore_untouched(pm_import, tmp_path):
    """② 백업 미발생(전부 커밋 → instance-owned AGENTS.md skip) → .gitignore 무변."""
    dest = _build_live_instance(pm_import, tmp_path / "oc_nobk", "opencode")
    (dest / ".gitignore").write_text("node_modules/\n", encoding="utf-8")   # 사용자 루트 무시 파일
    _git_commit_all(dest)                            # AGENTS.md·.gitignore 전부 git-safe
    _set_conf_upstream(dest, str(REPO))              # (local.conf 만 dirty·AGENTS.md 는 clean)
    # 생성 산출물 pm_state.md 는 git-ignored(per-clone·버려도 되는 로컬)라 git-safe 가 아니고,
    #   하네스를 추가하면 표기 병기로 재렌더되며 그 직전 백업이 생긴다(T-0541). 이 케이스의 주제는
    #   *백업이 없을 때* .gitignore 를 안 건드리는지이므로, 재생성 가능한 그 파일을 치워 전제를
    #   유지한다(board init 이 언제든 template 에서 다시 만든다).
    (dest / ".project_manager" / "wiki" / "pm_state.md").unlink()
    before = (dest / ".gitignore").read_text(encoding="utf-8")
    assert f"{install_rules.BACKUP_DIR_NAME}/" not in before   # sanity: 원래 패턴 없음
    today = datetime.date.today().isoformat()
    add_harness.add_harness(ENGINE_HOME, dest, "codex", dry_run=False)
    backup_root = dest / install_rules.BACKUP_DIR_NAME / today
    assert not backup_root.exists(), "백업이 없어야 하는데 중앙 백업 디렉토리가 생성됨(전제 붕괴)."
    assert (dest / ".gitignore").read_text(encoding="utf-8") == before, \
        "무백업 add 가 .gitignore 를 편집함(최소 변경 위반)."


@requires_git
def test_add_harness_backup_leaves_root_gitignore_byte_identical(pm_import, tmp_path):
    """③ 백업이 생겨도 채택자 루트 .gitignore 는 바이트 그대로다(무시는 백업 폴더 안 파일이 맡는다)."""
    dest = _build_live_instance(pm_import, tmp_path / "oc_custom", "opencode")
    (dest / ".codex" / "agents").mkdir(parents=True, exist_ok=True)
    (dest / ".codex" / "agents" / "researcher.toml").write_text("LOCAL ENGINE-MANAGED EDIT\n", encoding="utf-8")
    (dest / ".gitignore").write_text("my-secret-artifacts/\n", encoding="utf-8")   # 사용자 커스텀만
    _git_commit_paths(dest, ".gitignore")            # 커스텀 .gitignore=git-safe·AGENTS.md=fresh
    _set_conf_upstream(dest, str(REPO))
    add_harness.add_harness(ENGINE_HOME, dest, "codex", dry_run=False)
    assert (dest / ".gitignore").read_text(encoding="utf-8") == "my-secret-artifacts/\n", \
        "채택자 루트 .gitignore 가 바뀜(백업 무시는 폴더 안 파일이 맡는다)."


def test_add_harness_backup_on_non_git_adopter_creates_no_gitignore(
        pm_import, tmp_path, monkeypatch):
    """비-git 채택자 + 백업 발생 → 루트 `.gitignore` 는 만들지 않는다(무시는 백업 폴더 안 파일이 맡는다).

    @requires_git 불요 — 비-git 코드경로(plain 디렉토리)를 탄다."""
    dest = tmp_path / "nongit_inst"
    dest.mkdir()
    _write_local_conf(dest, project_name="NonGit", upstream=str(REPO))  # 소스 해소용
    (dest / ".codex" / "agents").mkdir(parents=True, exist_ok=True)
    (dest / ".codex" / "agents" / "researcher.toml").write_text("existing agent\n", encoding="utf-8")
    today = datetime.date.today().isoformat()
    # "채택자가 git work tree 가 아니다"가 이 테스트의 입력이다 — 픽스처 위치가 그 답을 정하지
    # 않도록 엔진의 runner 주입 교체 지점으로 비-repo(rc 128)를 명시한다.
    monkeypatch.setattr(
        install_git, "_real_git_runner", lambda _cwd: lambda _argv: (128, ""))
    add_harness.add_harness(ENGINE_HOME, dest, "codex", dry_run=False)             # source_root=None → upstream 해소
    backup_root = dest / install_rules.BACKUP_DIR_NAME / today
    # 전제: 비-git 이라 engine-managed 충돌이 중앙 백업됨(git_safe None → 전부 백업).
    assert (backup_root / ".codex" / "agents" / "researcher.toml").is_file()
    # 결과: 루트 .gitignore 는 만들지 않는다.
    assert not (dest / ".gitignore").exists(), "비-git 채택자 루트에 .gitignore 가 생성됨."


# ── pm_config `--from` 노출 + source_root forward ─────────────────────────────

class _FakePmImport:
    """`app.add_harness.add_harness_cli` 대역 — 호출 인자(특히 source_root)를 기록한다.

    `install(monkeypatch)` 가 실제 소유 함수 자리에 이 대역을 붙인다."""

    def __init__(self, rc: int = 0):
        self.calls: list[dict] = []
        self._rc = rc

    def install(self, monkeypatch):
        monkeypatch.setattr(add_harness, "add_harness_cli", self.add_harness_cli)
        return self

    def add_harness_cli(self, home, dest_root, harness, *, dry_run, source_root=None):
        self.calls.append(
            {"home": home, "dest_root": dest_root, "harness": harness,
             "dry_run": dry_run, "source_root": source_root})
        return self._rc


def test_cmd_add_harness_forwards_source_root(pm_config, monkeypatch):
    """`--from` 값(args.source)이 add_harness_cli 로 source_root 로 forward 된다."""
    fake = _FakePmImport().install(monkeypatch)
    args = argparse.Namespace(harness="opencode", dry_run=True, source=str(REPO))
    rc = config_install.cmd_add_harness(pm_paths.home_at(pm_config.REPO), args, dest_root=Path("/live/inst"))
    assert rc == 0
    assert fake.calls[0]["source_root"] == str(REPO)


def test_cmd_add_harness_source_defaults_none(pm_config, monkeypatch):
    """source 미보유 Namespace(구 호출/테스트)도 getattr 대체 동작으로 source_root=None(하위호환)."""
    fake = _FakePmImport().install(monkeypatch)
    args = argparse.Namespace(harness="opencode", dry_run=False)   # source 없음
    rc = config_install.cmd_add_harness(pm_paths.home_at(pm_config.REPO), args, dest_root=Path("/x"))
    assert rc == 0
    assert fake.calls[0]["source_root"] is None


def test_add_harness_dispatch_forwards_from_flag(pm_config, monkeypatch):
    """`main(["add-harness","opencode","--from",<src>,"--dry-run"])` 가 source_root 로 forward."""
    fake = _FakePmImport().install(monkeypatch)
    rc = pm_config.main(["add-harness", "opencode", "--from", "/src/fw", "--dry-run"])
    assert rc == 0
    assert fake.calls[0]["source_root"] == "/src/fw"
    assert fake.calls[0]["dry_run"] is True


def test_add_harness_from_surfaced_in_help(pm_config, capsys):
    """`add-harness --help` 가 `--from` 을 노출한다(발견성)."""
    with pytest.raises(SystemExit) as exc:
        pm_config.main(["add-harness", "--help"])
    assert exc.value.code == 0
    assert "--from" in capsys.readouterr().out


def test_add_harness_changes_nothing_when_the_model_limit_lookup_fails(pm_import, tmp_path, monkeypatch, capsys):
    """더할 하네스의 모델 한도를 조회하지 못하면 add-harness 는 복사 전에 rc 1 로 멈춘다.

    홈의 파일(설치 기록·어댑터 설정 기록·local.conf 포함)이 실행 전과 같다. 조회 실패는 실제 조회 함수가 내는
    것과 같은 `HarnessCtxError` 로 대신한다(실행 파일 PATH 부재)."""
    from _manager_home import tree_snapshot

    dest = _build_live_instance(pm_import, tmp_path / "lookup_host", "claude")
    _set_conf_upstream(dest, str(REPO))
    known = harness_ctx._read_harness_ctx_metadata

    def lookup(dest_root, harness, documents, models):
        if harness == "codex":
            raise harness_ctx.HarnessCtxError(
                ["Codex 모델 한도를 확인하지 못했습니다 ([Errno 2] codex 실행 파일 PATH 부재)."])
        return known(dest_root, harness, documents, models)

    monkeypatch.setattr(harness_ctx, "_read_harness_ctx_metadata", lookup)
    before = tree_snapshot(dest)
    capsys.readouterr()

    assert add_harness.add_harness_cli(ENGINE_HOME, dest, "codex", dry_run=False) == 1

    captured = capsys.readouterr()
    assert "Codex 모델 한도를 확인하지 못했습니다" in captured.err
    assert "[pm_import add-harness]" not in captured.out, "조회 실패는 계획 출력 앞에서 판정한다"
    assert tree_snapshot(dest) == before


def test_add_harness_draws_the_homes_opencode_and_delegate_values(pm_import, tmp_path):
    """하네스를 더하면 새 카드를 이 홈 local.conf 의 opencode 모델·위임 값으로 그린다 — 다음 갱신이 다시 그릴 줄이 없다."""
    from _opencode_model import SHIPPED_MODEL
    dest = _build_live_instance(pm_import, tmp_path / "add-values", "claude")
    conf = dest / ".project_manager" / "local.conf"
    conf.write_text(conf.read_text(encoding="utf-8") + f"harness.opencode.pro_model={SHIPPED_MODEL}\n"
                    f"delegate.architect.harness=opencode\ndelegate.architect.model={SHIPPED_MODEL}\n", encoding="utf-8")

    add_harness.add_harness(ENGINE_HOME, dest, "opencode", dry_run=False, source_root=REPO)

    for card in ("pm.md", "architect.md"):
        lines = (dest / ".opencode" / "agents" / card).read_text(encoding="utf-8").splitlines()
        assert f'model: "{SHIPPED_MODEL}"' in lines, (card, lines[:6])

@requires_git
def test_add_harness_keeps_the_homes_entry_docs_and_settings(pm_import, tmp_path, capsys):
    """하네스를 다시 더하거나 진입 문서를 함께 쓰는 하네스를 더해도 이 홈의 진입 문서·하네스 설정은 그대로다.

    `--into` 와 같은 규칙이다. 함께 쓰는 `AGENTS.md` 는 표기만 두 하네스 병기로 다시 그린다."""
    again = _build_live_instance(pm_import, tmp_path / "claude-again", "claude")
    settings = again / ".claude" / "settings.json"
    data = json.loads(settings.read_text(encoding="utf-8"))
    data.setdefault("permissions", {}).setdefault("allow", []).append("Bash(local-tool:*)")
    settings.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    claude_md = again / "CLAUDE.md"
    claude_md.write_text(claude_md.read_text(encoding="utf-8") + "LOCAL LINE\n", encoding="utf-8")
    _git_commit_all(again)
    before = {rel: (again / rel).read_bytes() for rel in ("CLAUDE.md", ".claude/settings.json")}
    capsys.readouterr()

    add_harness.add_harness(ENGINE_HOME, again, "claude", dry_run=False, source_root=REPO)

    lines = capsys.readouterr().out.splitlines()
    assert {rel: (again / rel).read_bytes() for rel in before} == before
    assert "  [keep] CLAUDE.md" in lines and "  [keep] .claude/settings.json" in lines
    # 이 홈의 claude 설치가 깐 파일이라 출력 끝의 안내 줄은 없다.
    assert not any(line.startswith("⚠️  그대로 두는 파일 ") for line in lines)

    codex_home = _build_live_instance(pm_import, tmp_path / "codex-host", "codex")
    agents = codex_home / "AGENTS.md"
    agents.write_text(agents.read_text(encoding="utf-8") + "LOCAL LINE\n", encoding="utf-8")
    _git_commit_all(codex_home)
    capsys.readouterr()

    add_harness.add_harness(ENGINE_HOME, codex_home, "opencode", dry_run=False, source_root=REPO)

    assert agents.read_text(encoding="utf-8").endswith("LOCAL LINE\n")
    lines = capsys.readouterr().out.splitlines()
    assert "  [keep] AGENTS.md" in lines
    assert not any(line.startswith("⚠️  그대로 두는 파일 ") for line in lines)
