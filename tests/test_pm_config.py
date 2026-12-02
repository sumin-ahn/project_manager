"""pm-config `add-harness` 위임 서브커맨드 테스트 (T-0270 · ADR-0048).

`pm_config add-harness <harness> [--dry-run]` 가 pm_import 의 main-style CLI 진입
`add_harness_cli(dest, harness, dry_run=)` 로 **verbatim 위임**함을 검증한다 — 복사 스코프
(어댑터 네임스페이스)·비파괴 백업·**계약 예외의 친화 번역(rc 1)** 은 전부 pm_import 가 단일
진실로 소유하고(T-0269 add_harness + T-0270 add_harness_cli 래퍼), pm_config 는 얇은
디스패처(로직 0)다. 실 복사 부작용은 mock 주입으로 격리한다(test_pm_config_facade.py 의
DI 교체 지점 동류).

커버:
  - forward 연결 — cmd_add_harness → pm_import.add_harness_cli(dest, harness, dry_run=) verbatim.
  - dest 해소 — 미주입 시 pm_config 규약(REPO=인스턴스 루트)을 대신 쓴다.
  - dispatch 라우팅 — `main(["add-harness", ...])` 가 이 핸들러로 간다.
  - usage prog 일치 — 서브파서 usage=`pm-config add-harness`(파일명 leak 0).
  - 엔진 부재 격리 — pm_import 부재면 명시 에러 rc 1.
  - **계약 예외 경계(codex)** — add_harness_cli 가 ValueError/FileNotFoundError/FileVsDirConflict/
    AncestorConflict 를 친화 메시지 + rc 1 로 번역(traceback 0·pm_import.main 과 같은 방식).
"""
from __future__ import annotations

from pm_engine.infra import install_files
from pm_engine.cli import config_cmd
from pm_engine.infra import lease_store
from pm_engine.infra import pm_paths
from pm_engine.app import adapter_accept, adapter_report, add_harness
from pm_engine.infra import install_receipt

import argparse
import hashlib
import importlib.util
import json
import os
import subprocess
from pathlib import Path

import pytest
from pm_engine.cli import config_adapter
from pm_engine.cli import config_install

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"
# 하네스 추가를 실행하는 엔진 Home(이 checkout).
ENGINE_HOME = pm_paths.home_at(REPO)
pytestmark = pytest.mark.usefixtures("known_ctx_io")


def _load_pm_config():
    spec = importlib.util.spec_from_file_location("pm_config", TOOLS / "pm_config.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


@pytest.fixture(scope="module")
def pc():
    return _load_pm_config()


# ── add_harness_cli 대역 (실제 소유 함수 patch — hermetic) ──────────────────────


class FakePmImport:
    """`app.add_harness.add_harness_cli` 대역 — (home, dest, harness, dry_run=) 호출 인자를 기록한다.

    실 복사/plan_copy 없이 *pm_config 가 어떤 인자로 위임하는지*(연결)만 결정적으로 친다.
    on_call 훅으로 위임 *중* 동작을 주입할 수 있다.
    `install(monkeypatch)` 가 실제 소유 함수 자리에 이 대역을 붙인다.
    """

    def __init__(self, *, rc=0, on_call=None):
        self.calls: list[dict] = []
        self._rc = rc
        self._on_call = on_call

    def install(self, monkeypatch):
        monkeypatch.setattr(add_harness, "add_harness_cli", self.add_harness_cli)
        return self

    def add_harness_cli(self, home, dest_root, harness, *, dry_run, source_root=None):
        self.calls.append(
            {"home": home, "dest_root": dest_root, "harness": harness,
             "dry_run": dry_run, "source_root": source_root}
        )
        if self._on_call is not None:
            self._on_call()
        return self._rc


# ── forward 연결 — verbatim (cmd_add_harness → pm_import.add_harness_cli) ─────


def test_add_harness_forwards_to_pm_import(pc, monkeypatch):
    """`add-harness opencode` → add_harness.add_harness_cli(home, dest, "opencode", dry_run=False) 그대로."""
    fake = FakePmImport(rc=0).install(monkeypatch)
    args = argparse.Namespace(harness="opencode", dry_run=False)
    rc = config_install.cmd_add_harness(pm_paths.home_at(pc.REPO), args, dest_root=Path("/live/inst"))
    assert rc == 0
    assert len(fake.calls) == 1
    call = fake.calls[0]
    assert call["home"] == pm_paths.home_at(pc.REPO)
    assert call["dest_root"] == Path("/live/inst")
    assert call["harness"] == "opencode"
    assert call["dry_run"] is False


def test_add_harness_dry_run_flag_forwarded(pc, monkeypatch):
    """`--dry-run` 이 dry_run=True 로 위임된다 (플래그 verbatim 전달)."""
    fake = FakePmImport(rc=0).install(monkeypatch)
    args = argparse.Namespace(harness="claude", dry_run=True)
    rc = config_install.cmd_add_harness(pm_paths.home_at(pc.REPO), args, dest_root=Path("/x"))
    assert rc == 0
    assert fake.calls[0]["harness"] == "claude"
    assert fake.calls[0]["dry_run"] is True


def test_add_harness_propagates_returncode(pc, monkeypatch):
    """add_harness_cli 의 rc 가 그대로 전파된다 (위임·중복 로직 0)."""
    FakePmImport(rc=1).install(monkeypatch)
    args = argparse.Namespace(harness="opencode", dry_run=False)
    assert config_install.cmd_add_harness(pm_paths.home_at(pc.REPO), args, dest_root=Path("/x")) == 1


def test_add_harness_dest_defaults_to_repo(pc, monkeypatch):
    """dest_root 미주입 시 pm_config 규약(REPO=인스턴스 루트)으로 해소해 위임한다."""
    fake = FakePmImport(rc=0).install(monkeypatch)
    args = argparse.Namespace(harness="opencode", dry_run=False)
    rc = config_install.cmd_add_harness(pm_paths.home_at(pc.REPO), args)  # dest_root 미주입
    assert rc == 0
    assert fake.calls[0]["dest_root"] == pc.REPO


# ── dispatch 라우팅 — main(["add-harness", ...]) → cmd_add_harness ────────────


def test_add_harness_dispatch_routes_to_handler(pc, monkeypatch):
    """`main(["add-harness", "opencode", "--dry-run"])` 가 func-dispatch 로 핸들러에 도달한다."""
    fake = FakePmImport(rc=0).install(monkeypatch)
    rc = pc.main(["add-harness", "opencode", "--dry-run"])
    assert rc == 0
    assert len(fake.calls) == 1
    assert fake.calls[0]["harness"] == "opencode"
    assert fake.calls[0]["dry_run"] is True
    # dest 미주입(dispatch 경로) → REPO 를 대신 씀.
    assert fake.calls[0]["dest_root"] == pc.REPO


# ── usage prog 일치 (T-0249·ADR-0043) — 위임-경계 가드 + 서브파서 usage ──────


def _usage_line(text: str) -> str:
    return next(l for l in text.splitlines() if l.startswith("usage:"))


def test_add_harness_help_usage_shows_facade_prog(pc, capsys):
    """`add-harness --help` usage 줄은 `pm-config add-harness` — 파일명 leak 0 (T-0249·ADR-0043)."""
    with pytest.raises(SystemExit) as exc:
        pc.main(["add-harness", "--help"])
    assert exc.value.code == 0
    usage = _usage_line(capsys.readouterr().out)
    assert usage.startswith("usage: pm-config add-harness")   # facade+서브 표기(카드↔실행 일치)
    assert "pm_import.py" not in usage
    assert "pm_config.py" not in usage


def test_add_harness_error_usage_shows_facade_prog(pc, capsys):
    """`add-harness`(harness 누락) 인자 에러 usage 는 `pm-config add-harness`·파일명 leak 0."""
    with pytest.raises(SystemExit) as exc:
        pc.main(["add-harness"])   # required positional 누락 → argparse 에러
    assert exc.value.code == 2
    captured = capsys.readouterr()
    combined = captured.out + captured.err
    assert "pm-config add-harness" in combined
    assert "pm_import.py" not in combined
    assert "pm_config.py" not in combined


def test_add_harness_surfaced_in_help(pc, capsys):
    """`add-harness` 가 최상위 `--help` 서브커맨드 목록에 노출된다(발견성)."""
    rc = pc.main([])
    assert rc == 1
    assert "add-harness" in capsys.readouterr().out


# ── 계약 예외 경계 (codex) — add_harness_cli 가 친화 메시지 + rc 1 로 번역 ─────
# add_harness 는 내부 plan_copy 가 FileVsDirConflict/AncestorConflict 를, 입구 검증이
# ValueError(미지원 harness)/FileNotFoundError(dest 부재)를 던진다. CLI 노출 시 이를 잡지
# 않으면 traceback 이 사용자에게 샌다 — main-style 래퍼 add_harness_cli 가 pm_import.main 과
# *동일하게* 잡아 `오류: …`(stderr) + rc 1 로 번역함을 검증한다(에러 경계=CLI contract owner=app.add_harness).


@pytest.mark.parametrize("make_exc, needle", [
    (lambda: ValueError("미지원 harness"), "미지원 harness"),
    (lambda: FileNotFoundError("dest 없음"), "dest 없음"),
    (lambda: install_files.FileVsDirConflict("dst 에 디렉토리"), "dst 에 디렉토리"),
    (lambda: install_files.AncestorConflict("조상 symlink"), "조상 symlink"),
])
def test_add_harness_cli_translates_contract_exc_to_rc1(
    monkeypatch, capsys, make_exc, needle,
):
    """add_harness 가 던지는 계약 예외 4종 → add_harness_cli 가 rc 1 + 친화 메시지(traceback 0)."""
    exc = make_exc()

    def _raise(*a, **k):
        raise exc

    monkeypatch.setattr(add_harness, "add_harness", _raise)
    rc = add_harness.add_harness_cli(ENGINE_HOME, Path("/live/inst"), "opencode", dry_run=False)
    assert rc == 1
    err = capsys.readouterr().err
    assert needle in err            # 예외 메시지가 친화적으로 surface
    assert "오류:" in err           # main 과 같은 접두
    assert "Traceback" not in err   # traceback 0


def test_add_harness_cli_success_returns_zero(monkeypatch):
    """성공 시 add_harness 로 인자를 투명 전달하고 rc 0 (자체 출력 중복 0)."""
    called: dict = {}

    def _ok(home, dest_root, harness, *, dry_run, source_root=None):
        called["args"] = (home, dest_root, harness, dry_run, source_root)
        return ["fake-plan"]

    monkeypatch.setattr(add_harness, "add_harness", _ok)
    rc = add_harness.add_harness_cli(ENGINE_HOME, Path("/x"), "claude", dry_run=True, source_root=Path("/src"))
    assert rc == 0
    assert called["args"] == (ENGINE_HOME, Path("/x"), "claude", True, Path("/src"))


def test_add_harness_bad_harness_end_to_end_rc1(pc, tmp_path, capsys):
    """전체 스택(cmd_add_harness → 실 add_harness_cli → add_harness): 미지원 harness 는
    복사 전 입구 검증에서 ValueError → rc 1·부작용 0(어댑터 파일 미생성·traceback 0)."""
    args = argparse.Namespace(harness="both", dry_run=True)   # 'both' 는 최초 import 소관·add-harness 미지원
    rc = config_install.cmd_add_harness(pm_paths.home_at(pc.REPO), args, dest_root=tmp_path)
    assert rc == 1
    err = capsys.readouterr().err
    assert "Traceback" not in err
    assert list(tmp_path.iterdir()) == []   # 부작용 0


def test_add_harness_missing_dest_end_to_end_rc1(pc, tmp_path, capsys):
    """존재하지 않는 dest → 실 add_harness_cli 가 FileNotFoundError 를 rc 1 로 번역(traceback 0)."""
    missing = tmp_path / "no-such-instance"
    args = argparse.Namespace(harness="opencode", dry_run=True)
    rc = config_install.cmd_add_harness(pm_paths.home_at(pc.REPO), args, dest_root=missing)
    assert rc == 1
    err = capsys.readouterr().err
    assert "Traceback" not in err
    assert "디렉토리가 아니다" in err


# ── identity_args 공용 모듈 채택 (T-0317 · ADR-0057 §Consequences B-1) ──────────
#
# pm_config 로컬 `_leased_sessions`(구 pm_config.py:138) 를 제거하고 공용 `identity_args.
# leased_sessions` 로 위임한다. sibling 모듈이 스크립트 직접 실행 + 테스트(spec_from_file_
# location) 양쪽에서 동일하게 로드됨을 확인한다.


def test_pm_config_local_leased_sessions_removed(pc):
    """pm_config 로컬 `_leased_sessions` 사본이 제거됐다 — 공용 모듈로 완전히 옮김(ADR-0057 B-1)."""
    assert not hasattr(pc, "_leased_sessions")


def test_default_session_delegates_to_identity_args_leased_sessions(pc, tmp_path, monkeypatch):
    """공용 session_name이 명시 Home의 기록 경로와 leased_sessions 결과를 사용한다."""
    monkeypatch.setattr(pc, "REPO", tmp_path)
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    calls = []

    def leased_sessions(leases_file):
        calls.append(leases_file)
        return ["svc_1"]

    monkeypatch.setattr(lease_store, "leased_sessions", leased_sessions)
    assert lease_store.session_name(pm_paths.home_at(pc.REPO)) == "svc_1"
    assert calls == [tmp_path / ".project_manager" / ".local" / "worktree-leases.json"]


def test_default_session_identity_leased_zero_is_unresolved(pc, tmp_path, monkeypatch):
    """공용 기록 조회가 빈 결과면 local.conf session 값과 무관하게 미해소를 반환한다."""
    monkeypatch.setattr(pc, "REPO", tmp_path)
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    pm_dir = tmp_path / ".project_manager"
    pm_dir.mkdir(parents=True, exist_ok=True)
    (pm_dir / "local.conf").write_text("session=from-conf\n", encoding="utf-8")

    monkeypatch.setattr(lease_store, "leased_sessions", lambda leases_file: [])
    assert lease_store.session_name(pm_paths.home_at(pc.REPO)) is None


def test_default_session_no_identity_injected_uses_real_module(pc, tmp_path, monkeypatch):
    """기록과 설정이 없는 임시 Home에서 공용 조회가 미해소를 반환한다."""
    monkeypatch.setattr(pc, "REPO", tmp_path)
    monkeypatch.delenv("PM_SESSION_NAME", raising=False)
    monkeypatch.delenv("CLAUDE_SESSION_NAME", raising=False)
    # 기록·local.conf 둘 다 부재 → 미해소(None) — 크래시 없이 실 모듈 경로가 동작함을 확인.
    assert lease_store.session_name(pm_paths.home_at(pc.REPO)) is None


# ── sync-adapter-config --check 일치 검사 (T-0591) ─────────────────────────

_CHECK_HOOKS_REL = ".codex/hooks.json"
_CHECK_REPORT_REL = ".codex/config.toml"
_CHECK_UPSTREAM_HOOKS = '{"hooks": {"PreCompact": ["new"]}}\n'
_CHECK_OLD_HOOKS = '{"hooks": {"PreCompact": ["old"]}}\n'
_CHECK_EDITED_HOOKS = '{"hooks": {"PreCompact": ["edited"]}}\n'


def _sha(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def _make_check_case(tmp_path: Path, *, hooks: str, record_sha: str | None):
    source = tmp_path / "source"
    template = source / "templates" / "codex" / ".codex"
    template.mkdir(parents=True)
    (template / "hooks.json").write_text(_CHECK_UPSTREAM_HOOKS, encoding="utf-8")
    (template / "config.toml").write_text("upstream = true\n", encoding="utf-8")

    dest = tmp_path / "dest"
    (dest / ".codex").mkdir(parents=True)
    (dest / ".agents").mkdir()
    (dest / ".project_manager").mkdir()
    (dest / "AGENTS.md").write_text("# adopter\n", encoding="utf-8")
    (dest / _CHECK_HOOKS_REL).write_text(hooks, encoding="utf-8")
    # report-only 차이는 모든 case에 둔다. 이 차이는 출력되되 rc를 올리면 안 된다.
    (dest / _CHECK_REPORT_REL).write_text("adopter_knob = true\n", encoding="utf-8")
    (dest / ".project_manager" / "install.json").write_text(
        '{"schema": 1, "harnesses": ["codex"]}\n', encoding="utf-8")
    if record_sha is not None:
        document = {
            "schema": 1,
            "files": {
                _CHECK_HOOKS_REL: {
                    "sha256": record_sha,
                    "recorded_at": "2026-01-01T00:00:00+09:00",
                    "template_rev": "old",
                }
            },
        }
        (dest / ".project_manager" / "adapter_baseline.json").write_text(
            json.dumps(document, indent=2) + "\n", encoding="utf-8")
    return dest, source


@pytest.mark.parametrize(
    ("name", "hooks", "record_sha", "expected_rc", "fix"),
    [
        ("converged", _CHECK_UPSTREAM_HOOKS, _sha(_CHECK_UPSTREAM_HOOKS), 0, None),
        ("unrecorded", _CHECK_OLD_HOOKS, None, 1, "--accept .codex/hooks.json"),
        ("unedited", _CHECK_OLD_HOOKS, _sha(_CHECK_OLD_HOOKS), 1, "pm-update"),
        ("edited", _CHECK_EDITED_HOOKS, _sha(_CHECK_OLD_HOOKS), 1,
         "--accept .codex/hooks.json"),
        # byte가 같아도 durable 어댑터 설정 기록 증거가 없으면 false-green이다.
        ("in-sync-unrecorded", _CHECK_UPSTREAM_HOOKS, None, 1,
         "backfill"),
    ],
)
def test_sync_adapter_config_check_exit_and_actionable_fix(
        pc, tmp_path, capsys, name, hooks, record_sha, expected_rc, fix):
    dest, source = _make_check_case(tmp_path / name, hooks=hooks, record_sha=record_sha)
    records = dest / ".project_manager" / "adapter_baseline.json"
    before = records.read_bytes() if records.is_file() else None
    args = argparse.Namespace(
        list=False, check=True, accept=None, source=str(source))

    rc = config_adapter.cmd_sync_adapter_config(pm_paths.home_at(pc.REPO), args, dest_root=dest)

    captured = capsys.readouterr()
    assert rc == expected_rc
    assert _CHECK_REPORT_REL in captured.out, "report-only 차이가 판정 출력에서 사라짐"
    if fix is None:
        assert "일치 확인" in captured.out
    else:
        assert fix in captured.err, (name, captured.err)
        assert "불일치" in captured.err
    after = records.read_bytes() if records.is_file() else None
    assert after == before, "--check가 어댑터 설정 기록을 썼다(write 0 계약 위반)"
    assert (dest / _CHECK_HOOKS_REL).read_text(encoding="utf-8") == hooks


def test_sync_adapter_config_check_in_sync_unrecorded_prescribes_real_pm_update(
        pc, tmp_path, capsys):
    """byte 동일+어댑터 설정 기록 부재는 accept overwrite가 아니라 실 pm-update의 무변경 backfill 대상이다."""
    dest, source = _make_check_case(
        tmp_path, hooks=_CHECK_UPSTREAM_HOOKS, record_sha=None)
    args = argparse.Namespace(list=False, check=True, accept=None, source=str(source))

    assert config_adapter.cmd_sync_adapter_config(pm_paths.home_at(pc.REPO), args, dest_root=dest) == 1

    err = capsys.readouterr().err
    assert "pm-update" in err and "backfill" in err
    assert "--accept .codex/hooks.json" not in err


def test_sync_adapter_config_check_report_only_drift_is_nonblocking(
        pc, tmp_path, capsys):
    dest, source = _make_check_case(
        tmp_path, hooks=_CHECK_UPSTREAM_HOOKS, record_sha=_sha(_CHECK_UPSTREAM_HOOKS))
    args = argparse.Namespace(list=False, check=True, accept=None, source=str(source))

    assert config_adapter.cmd_sync_adapter_config(pm_paths.home_at(pc.REPO),
        args, dest_root=dest) == 0

    out = capsys.readouterr().out
    assert _CHECK_REPORT_REL in out and "report" in out


def test_sync_adapter_config_check_unavailable_is_rc1(pc, tmp_path, capsys, monkeypatch):
    def judge_adapter_configs(_dest, _source):
        raise OSError("records read failed")

    monkeypatch.setattr(adapter_accept, "resolve_adapter_config_source",
                        lambda _dest, explicit: Path(explicit))
    monkeypatch.setattr(adapter_report, "judge_adapter_configs", judge_adapter_configs)
    args = argparse.Namespace(
        list=False, check=True, accept=None, source=str(tmp_path / "source"))

    assert config_adapter.cmd_sync_adapter_config(pm_paths.home_at(pc.REPO),
        args, dest_root=tmp_path / "dest") == 1
    err = capsys.readouterr().err
    assert "unavailable" in err and "records read failed" in err


def test_sync_adapter_config_check_managed_dest_missing_source_template_is_rc1(
        pc, tmp_path, capsys):
    """managed dest가 있는데 source template이 없으면 빈 판정 rc0로 접지 않는다."""
    dest, source = _make_check_case(
        tmp_path, hooks=_CHECK_UPSTREAM_HOOKS, record_sha=_sha(_CHECK_UPSTREAM_HOOKS))
    (source / "templates" / "codex" / _CHECK_HOOKS_REL).unlink()
    args = argparse.Namespace(list=False, check=True, accept=None, source=str(source))

    assert config_adapter.cmd_sync_adapter_config(pm_paths.home_at(pc.REPO),
        args, dest_root=dest) == 1

    err = capsys.readouterr().err
    assert "unavailable" in err and _CHECK_HOOKS_REL in err
    assert "--from <framework checkout>" in err, "source 복구 해결 방법이 actionable하지 않음"


def test_sync_adapter_config_check_report_only_only_missing_managed_template_is_green(
        pc, tmp_path, capsys):
    """managed dest 후보가 아예 없고 report-only만 있으면 missing managed template은 비차단."""
    dest, source = _make_check_case(
        tmp_path, hooks=_CHECK_UPSTREAM_HOOKS, record_sha=_sha(_CHECK_UPSTREAM_HOOKS))
    (dest / _CHECK_HOOKS_REL).unlink()
    (source / "templates" / "codex" / _CHECK_HOOKS_REL).unlink()
    args = argparse.Namespace(list=False, check=True, accept=None, source=str(source))

    assert config_adapter.cmd_sync_adapter_config(pm_paths.home_at(pc.REPO),
        args, dest_root=dest) == 0
    out = capsys.readouterr().out
    assert _CHECK_REPORT_REL in out and "일치 확인" in out


def test_sync_adapter_config_check_partial_managed_dest_missing_template_is_rc1(
        pc, tmp_path, capsys):
    """영수증/완전 shape 없는 managed dest도 빈 판정 rc0로 접지 않는다."""
    source = tmp_path / "source"
    source.mkdir()
    dest = tmp_path / "partial-dest"
    hooks = dest / _CHECK_HOOKS_REL
    hooks.parent.mkdir(parents=True)
    hooks.write_text(_CHECK_OLD_HOOKS, encoding="utf-8")
    assert install_receipt.installed_harnesses(dest, source) == []
    args = argparse.Namespace(list=False, check=True, accept=None, source=str(source))

    assert config_adapter.cmd_sync_adapter_config(pm_paths.home_at(pc.REPO), args, dest_root=dest) == 1

    err = capsys.readouterr().err
    assert "unavailable" in err and _CHECK_HOOKS_REL in err


def test_sync_adapter_config_check_partial_managed_dest_unrecorded_is_rc1(
        pc, tmp_path, capsys):
    """partial managed 파일은 source가 정상이어도 durable baseline 없이는 green이 아니다."""
    source = tmp_path / "source"
    template = source / "templates" / "codex" / _CHECK_HOOKS_REL
    template.parent.mkdir(parents=True)
    template.write_text(_CHECK_UPSTREAM_HOOKS, encoding="utf-8")
    # 출하 인벤토리는 tracked-only 다 — source 를 임시 checkout 으로 만든다.
    subprocess.run(["git", "-C", str(source), "init", "-q"], check=True)
    subprocess.run(["git", "-C", str(source), "add", "-f", "-A"], check=True)
    dest = tmp_path / "partial-dest"
    hooks = dest / _CHECK_HOOKS_REL
    hooks.parent.mkdir(parents=True)
    hooks.write_text(_CHECK_OLD_HOOKS, encoding="utf-8")
    args = argparse.Namespace(list=False, check=True, accept=None, source=str(source))

    assert config_adapter.cmd_sync_adapter_config(pm_paths.home_at(pc.REPO), args, dest_root=dest) == 1

    err = capsys.readouterr().err
    assert "unrecorded" in err and "--accept .codex/hooks.json" in err


def test_sync_adapter_config_parser_check_is_exclusive(pc):
    parser = config_cmd.build_parser()
    checked = parser.parse_args(
        ["sync-adapter-config", "--check", "--from", "/tmp/framework"])
    assert checked.func is config_adapter.cmd_sync_adapter_config
    assert checked.check is True and checked.source == "/tmp/framework"
    with pytest.raises(SystemExit):
        parser.parse_args(["sync-adapter-config", "--check", "--list"])
    with pytest.raises(SystemExit):
        parser.parse_args(
            ["sync-adapter-config", "--check", "--accept", ".codex/hooks.json"])


# ── 수용 뒤 사용 한도 재반영 (T-0923 AT-012) ─────────────────────────────────


def test_accept_reapplies_harness_ctx(pc, tmp_path, capsys):
    """`sync-adapter-config --accept .codex/config.toml` 은 템플릿으로 되돌린 뒤 local.conf 의 사용
    한도를 다시 쓴다 — 템플릿 값(180000)에 멈추면 압축 지점이 conf 와 갈린다."""
    import tomllib

    dest = tmp_path / "dest"
    (dest / ".codex").mkdir(parents=True)
    (dest / ".agents").mkdir()
    (dest / ".project_manager").mkdir()
    (dest / "AGENTS.md").write_text("# adopter\n", encoding="utf-8")
    templates = REPO / "templates" / "codex" / ".codex"
    (dest / ".codex" / "hooks.json").write_bytes((templates / "hooks.json").read_bytes())
    # 앞 버전 채택자 파일(한도 키 하나 · 900000) — 수용이 템플릿으로 바꾼다.
    shipped = (templates / "config.toml").read_text(encoding="utf-8")
    managed = "model_context_window = 200000\nmodel_auto_compact_token_limit = 180000\n"
    (dest / ".codex" / "config.toml").write_text(
        shipped.replace(managed, "model_auto_compact_token_limit = 900000\n"), encoding="utf-8")
    (dest / ".project_manager" / "install.json").write_text(
        '{"schema": 1, "harnesses": ["codex"]}\n', encoding="utf-8")
    (dest / ".project_manager" / "local.conf").write_text(
        "ctx.compact_at_pct=85\n", encoding="utf-8")
    args = argparse.Namespace(list=False, check=False, accept=".codex/config.toml",
                              accept_all=False, source=str(REPO))

    rc = config_adapter.cmd_sync_adapter_config(pm_paths.home_at(pc.REPO), args, dest_root=dest)

    captured = capsys.readouterr()
    assert rc == 0, captured.err
    document = tomllib.loads((dest / ".codex" / "config.toml").read_text(encoding="utf-8"))
    assert document["model_auto_compact_token_limit"] == 170000, "템플릿 값에 멈췄다"
    assert "model_context_window" not in document
    assert ".codex/config.toml model_auto_compact_token_limit 180000 → 170000" in captured.out
    # 수용이 어댑터 설정 기록에 남긴 무편집 증언은 반영 뒤에도 유지된다(sha256 만 새 내용).
    judged = {item.relpath: item.status
              for item in adapter_report.judge_adapter_configs(dest, REPO, harnesses=["codex"])}
    assert judged[".codex/config.toml"] == "unedited"


def _ctx_budget_record(dest: Path) -> dict:
    """압축 한도 기록 — 반영이 조회해 고정한 도구 항목(`harnesses`)을 파일에서 읽는다."""
    return json.loads((dest / ".project_manager" / ".local" / "ctx-budget.json").read_text(encoding="utf-8"))


def test_apply_checks_before_writing_and_reports_json(pc, tmp_path, capsys):
    """`apply --set` — 거부된 값은 local.conf·설정 파일 어디에도 쓰이지 않는다(반영 전 거부 rc 3).

    통과하면 conf 에 쓰고 반영한 뒤 JSON 한 줄 `{"changed", "applied"}` 을 낸다. `키=` 는 줄 삭제다.
    `--set` 이 사용 한도 키만이면 렌더 단계는 돌지 않는다(카드 원본 사본이 없는 트리에서도 반영된다)."""
    dest = tmp_path / "dest"
    (dest / ".claude").mkdir(parents=True)
    (dest / ".project_manager").mkdir()
    settings = dest / ".claude" / "settings.json"
    settings.write_bytes((REPO / "templates" / "claude_code" / ".claude" / "settings.json").read_bytes())
    conf = dest / ".project_manager" / "local.conf"
    conf.write_text("ctx.compact_at_pct=85\nproject.name=demo\n", encoding="utf-8")
    parser = config_cmd.build_parser()
    conf_before, settings_before = conf.read_bytes(), settings.read_bytes()

    refused = config_install.cmd_apply(pm_paths.home_at(pc.REPO),
        parser.parse_args(["apply", "--json", "--set", "ctx.precompact_at_pct=85"]), dest_root=dest)
    captured = capsys.readouterr()
    assert refused == 3
    assert "ctx.precompact_at_pct=85" in captured.err and captured.out == ""
    assert conf.read_bytes() == conf_before and settings.read_bytes() == settings_before

    # 같은 값 — 현재 conf(압축 85%)로 검사·반영만 한다(conf 는 바꾸지 않는다).
    current = config_install.cmd_apply(pm_paths.home_at(pc.REPO), parser.parse_args(["apply", "--json", "--set", "ctx.compact_at_pct=85"]),
                           dest_root=dest)
    assert current == 0
    assert json.loads(capsys.readouterr().out) == {
        "changed": False,
        "applied": [".claude/settings.local.json autoCompactWindow (없음) → 170000"]}
    assert _ctx_budget_record(dest)["harnesses"]["claude"]["E"] == 200000
    assert conf.read_bytes() == conf_before

    applied = config_install.cmd_apply(pm_paths.home_at(pc.REPO),
        parser.parse_args(["apply", "--json", "--set", "ctx.compact_at_pct=",
                           "--set", "identity.user=me@example.invalid"]),
        dest_root=dest)
    captured = capsys.readouterr()
    assert applied == 0, captured.err
    assert json.loads(captured.out) == {
        "changed": True,
        "applied": [".claude/settings.local.json autoCompactWindow 170000 → 180000"]}
    assert _ctx_budget_record(dest)["harnesses"]["claude"]["P"] == 180000
    text = conf.read_text(encoding="utf-8")
    assert "ctx.compact_at_pct" not in text and "identity.user=me@example.invalid" in text

    # 바뀐 값이 없으면 changed=false · applied 빈 목록(멱등).
    again = config_install.cmd_apply(pm_paths.home_at(pc.REPO), parser.parse_args(["apply", "--json", "--set", "ctx.compact_at_pct="]),
                         dest_root=dest)
    assert again == 0
    assert json.loads(capsys.readouterr().out) == {"changed": False, "applied": []}

    # `키=값` 꼴이 아니면 인자 오류(rc 2)다.
    with pytest.raises(SystemExit) as caught:
        parser.parse_args(["apply", "--set", "no-equals"])
    assert caught.value.code == 2


def test_apply_rc1_for_missing_conf_and_write_stage_failure(pc, tmp_path, capsys, monkeypatch):
    """`apply` rc 1 갈래 — `--set` 인데 local.conf 가 없으면 반영 없이 rc 1, 반영 함수가 쓰기 단계에서
    멈추면(`write_stage` 참) rc 1, 반영 전 거부(`write_stage` 거짓)면 rc 3 이다."""
    from pm_engine.app import conf_apply
    parser = config_cmd.build_parser()
    dest = tmp_path / "dest"
    (dest / ".project_manager").mkdir(parents=True)
    called: list[object] = []
    monkeypatch.setattr(conf_apply, "apply_conf", lambda *args, **kwargs: called.append(args))

    missing = config_install.cmd_apply(pm_paths.home_at(pc.REPO), parser.parse_args(["apply", "--set", "ctx.compact_at_pct=85"]), dest_root=dest)
    captured = capsys.readouterr()
    assert missing == 1 and "local.conf 없음" in captured.err
    assert called == [] and sorted(p.name for p in (dest / ".project_manager").iterdir()) == []

    (dest / ".project_manager" / "local.conf").write_text("project.name=demo\n", encoding="utf-8")
    for write_stage, expected in ((True, 1), (False, 3)):
        def refuse(*_args, _stage=write_stage, **_kwargs):
            raise conf_apply.ConfApplyError(["거부 사유"], written=(), write_stage=_stage)
        monkeypatch.setattr(conf_apply, "apply_conf", refuse)
        rc = config_install.cmd_apply(pm_paths.home_at(pc.REPO), parser.parse_args(["apply", "--set", "ctx.compact_at_pct=85"]), dest_root=dest)
        captured = capsys.readouterr()
        assert rc == expected, (write_stage, captured.err)
        assert "거부 사유" in captured.err and captured.out == ""


def test_apply_forwards_same_values_to_conf_apply(pc, tmp_path, capsys, monkeypatch):
    """`apply` 는 반영 함수에 실행 Home(이 엔진 루트)·dest·updates(빈 값은 None)·opencode 전역 설정 폴더를
    그대로 넘기고, 그 결과를 JSON 한 줄로 낸다."""
    from pm_engine.app import conf_apply, harness_ctx
    parser = config_cmd.build_parser()
    dest = tmp_path / "dest"
    (dest / ".project_manager").mkdir(parents=True)
    (dest / ".project_manager" / "local.conf").write_text("project.name=demo\n", encoding="utf-8")
    seen: list[tuple] = []

    def observe(home, dest_root, *, updates, opencode_config_dir):
        seen.append((home, dest_root, updates, opencode_config_dir))
        return conf_apply.ConfApplyResult(True, ("반영 줄",))

    monkeypatch.setattr(conf_apply, "apply_conf", observe)
    rc = config_install.cmd_apply(pm_paths.home_at(pc.REPO), parser.parse_args(["apply", "--json", "--set", "ctx.compact_at_pct=85",
                                         "--set", "identity.user="]), dest_root=dest)
    assert rc == 0
    assert seen == [(pm_paths.home_at(pc.REPO), dest,
                     {"ctx.compact_at_pct": "85", "identity.user": None},
                     harness_ctx.opencode_global_config_dir(os.environ, Path.home()))]
    assert json.loads(capsys.readouterr().out) == {"changed": True, "applied": ["반영 줄"]}


def test_apply_cli_contract(pc, tmp_path, capsys):
    """AT-006 — 저장 명령은 `apply` 하나다: 옛 이름은 없는 명령(rc 2)이고, 반영 전 거부는 rc 3 으로
    local.conf·설정 파일을 바꾸지 않으며, `--json` 응답 키는 `changed`·`applied` 둘뿐이다."""
    from _manager_home import make_committed_source, make_pm_home
    with pytest.raises(SystemExit) as caught:
        pc.main(["ctx-apply", "--json"])
    assert caught.value.code == 2
    capsys.readouterr()

    source = make_committed_source(tmp_path / "source")
    home = make_pm_home(tmp_path / "home", upstream=source, source=source)
    parser = config_cmd.build_parser()
    conf = home / ".project_manager" / "local.conf"
    settings = home / ".claude" / "settings.json"
    conf_before, settings_before = conf.read_bytes(), settings.read_bytes()

    refused = config_install.cmd_apply(pm_paths.home_at(pc.REPO), parser.parse_args(["apply", "--json", "--set", "ctx.precompact_at_pct=95"]),
                           dest_root=home)
    captured = capsys.readouterr()
    assert refused == 3 and "ctx.precompact_at_pct=95" in captured.err and captured.out == ""
    assert conf.read_bytes() == conf_before and settings.read_bytes() == settings_before

    saved = config_install.cmd_apply(pm_paths.home_at(pc.REPO), parser.parse_args([
        "apply", "--json", "--set", "delegate.architect.harness=claude",
        "--set", "delegate.architect.model=opus", "--set", "delegate.architect.reasoning=high"]),
        dest_root=home)
    captured = capsys.readouterr()
    assert saved == 0, captured.err
    document = json.loads(captured.out)
    assert set(document) == {"changed", "applied"}, document
    assert document["changed"] is True
    assert ".claude/agents/architect.md 다시 그림" in document["applied"], document
    assert 'effort: "high"' in (home / ".claude" / "agents" / "architect.md").read_text(
        encoding="utf-8").splitlines()


def test_apply_draws_agent_cards_without_upstream(pc, tmp_path, capsys):
    """`apply` 는 upstream 없이 엔진 패키지의 카드 원본 사본에서 이 clone 의 카드를 그린다."""
    from pm_engine.cli import import_cmd
    dest = tmp_path / "home"
    assert import_cmd.main(ENGINE_HOME, [
        "--new", str(dest), "--harness", "claude", "--name", "Home", "--fill", "manual"]) == 0
    conf = dest / ".project_manager" / "local.conf"
    lines = [line for line in conf.read_text(encoding="utf-8").splitlines() if not line.startswith("upstream")]
    conf.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    parser = config_cmd.build_parser()
    capsys.readouterr()

    rc = config_install.cmd_apply(ENGINE_HOME, parser.parse_args([
        "apply", "--set", "delegate.architect.harness=claude", "--set", "delegate.architect.model=sonnet",
        "--set", "delegate.architect.reasoning=high"]), dest_root=dest)

    captured = capsys.readouterr()
    assert rc == 0, captured.err
    assert 'model: "sonnet"' in (dest / ".claude" / "agents" / "architect.md").read_text(encoding="utf-8")


def test_init_stops_with_one_line_when_cards_cannot_be_drawn(tmp_path):
    """그릴 수 없는 local.conf 값이면 `pm-config init` 이 traceback 대신 `[중단]` 한 줄·rc 1 로 끝나고 카드를 쓰지 않는다.

    원인 글이 고칠 곳을 말하므로 꼬리는 다시 그리는 명령만 적는다(고치라는 지시가 두 번 나오지 않는다)."""
    import sys
    from _manager_home import known_ctx_env
    from pm_engine.cli import import_cmd
    dest = tmp_path / "home"
    assert import_cmd.main(ENGINE_HOME, [
        "--new", str(dest), "--harness", "claude", "--name", "Home", "--fill", "manual"]) == 0
    conf = dest / ".project_manager" / "local.conf"
    conf.write_text(conf.read_text(encoding="utf-8") + "delegate.architect.harness=claude\n"
                    "delegate.architect.model=opus\ndelegate.architect.reasoning=bogus\n",
                    encoding="utf-8", newline="\n")
    card = dest / ".claude" / "agents" / "architect.md"
    before = card.read_bytes()

    done = subprocess.run(
        [sys.executable, str(dest / ".project_manager" / "tools" / "pm_config.py"), "init"],
        cwd=dest, capture_output=True, text=True, encoding="utf-8", errors="replace",
        env=known_ctx_env({**os.environ, "PM_NONINTERACTIVE": "1"}, native_bin=tmp_path / "bin"), timeout=120)

    assert done.returncode == 1, done.stdout + done.stderr
    assert "Traceback" not in done.stderr, done.stderr
    stops = [line for line in done.stderr.splitlines() if line.startswith("[중단]")]
    assert len(stops) == 1, done.stderr
    assert stops[0].startswith("[중단] 에이전트 카드를 그리지 못했습니다: "), stops[0]
    assert "delegate.architect.reasoning=bogus" in stops[0]
    assert stops[0].endswith(" 다시 그리는 명령: pm-config init"), stops[0]
    assert card.read_bytes() == before
