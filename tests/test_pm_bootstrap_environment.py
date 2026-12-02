"""T-0679 finite OS/config environment matrix."""

from __future__ import annotations

from pm_engine.cli import bootstrap as bootstrap_cli
from pm_engine.cli import bootstrap_card
from pm_engine.cli import bootstrap_report
from pm_engine.infra import fs
from pm_engine.infra import pm_paths
from pm_engine.infra import process
from pm_engine.infra import python_env

import datetime
import importlib.util
import os
from pathlib import Path
import re
import types

import pytest

# 검증 표시 사전 — 정하지 않은 저장소·보유 슬롯 없음.
_NO_VERIFY = {"unset_repos": [], "slots": []}


REPO = Path(__file__).resolve().parents[1]
BOOTSTRAP = REPO / ".project_manager" / "tools" / "pm_bootstrap.py"


def _load():
    spec = importlib.util.spec_from_file_location("pm_bootstrap_environment", BOOTSTRAP)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


OS_CASES = {
    "windows": ("Windows", "posix", "windows", ("py", "-3"), "separate-lines"),
    "linux": ("Linux", "posix", "linux", ("python3",), "and-if"),
    "darwin": ("Darwin", "posix", "macos", ("python3",), "and-if"),
    "unknown": ("FreeBSD", "posix", "other", ("python3",), "separate-lines"),
}
CONFIG_CASES = ("valid", "absent", "empty", "read-error")


def _configure(tmp_path: Path, monkeypatch, state: str, mod=None) -> None:
    if state == "absent":
        return
    conf_dir = tmp_path / ".project_manager"
    conf_dir.mkdir()
    conf = conf_dir / "local.conf"
    if state == "valid":
        conf.write_text("runtime.py=ignored\nruntime.py=custom-python\n", encoding="utf-8")
    elif state == "empty":
        conf.write_text("runtime.py=ignored\nruntime.py=\n", encoding="utf-8")
    elif state == "read-error":
        conf.write_text("runtime.py=ignored\n", encoding="utf-8")
        # conf 판독은 공유 읽기 함수를 지난다([[T-0729]]) — 주입도 그 자리에 건다.
        # `Path.read_text` 에 걸면 엔진이 그 호출을 더는 하지 않아 이 케이스가 공허해진다.
        override = fs
        original = override.read_text_shared

        def _read_text(path, *args, **kwargs):
            if Path(path) == conf:
                raise OSError("unreadable local.conf")
            return original(path, *args, **kwargs)

        monkeypatch.setattr(override, "read_text_shared", _read_text)
    else:  # pragma: no cover - parametrization is closed above.
        raise AssertionError(state)


def _card(mod, environment, *, tmp_path) -> str:
    inst = bootstrap_cli.PmBootstrap.__new__(bootstrap_cli.PmBootstrap)
    inst._command_environment = environment
    inst._task_name = "env-task"
    return bootstrap_card._build_command_card_markdown(pm_paths.home_at(tmp_path), getattr(inst, '_task_name', None), environment=getattr(inst, '_command_environment', None))


def _command_suffixes(card: str) -> list[str]:
    marker = ".project_manager/tools/"
    return [line.split(marker, 1)[1] for line in card.splitlines() if marker in line]


@pytest.mark.parametrize("os_case", OS_CASES, ids=OS_CASES)
@pytest.mark.parametrize("config_state", CONFIG_CASES)
def test_environment_matrix_16(
    tmp_path, monkeypatch, os_case: str, config_state: str
):
    """4 OS × 4 config states = the complete finite surface (card mode option is gone)."""
    mod = _load()
    _configure(tmp_path, monkeypatch, config_state, mod)
    system, os_name, label, default_argv, policy = OS_CASES[os_case]
    environment = python_env._detect_command_environment(
        pm_paths.home_at(tmp_path), system=system, os_name=os_name
    )
    expected_argv = ("custom-python",) if config_state == "valid" else default_argv

    assert environment.os_label == label
    assert environment.python_argv == expected_argv
    assert environment.python_argv
    assert environment.python_source == (
        "local-conf" if config_state == "valid" else "os-default"
    )
    assert environment.chain_policy == policy

    card = _card(mod, environment, tmp_path=tmp_path)
    prefix = f"{' '.join(expected_argv)} .project_manager/tools/"
    # Execution rows begin with the resolved launcher after Markdown indentation
    # is stripped.  Prose pointers may mention the same path mid-line and are not
    # shell rows.
    command_lines = [
        line.strip() for line in card.splitlines() if line.strip().startswith(prefix)
    ]
    assert command_lines
    if label == "windows":
        assert all("&&" not in line for line in command_lines)

    baseline = python_env._CommandEnvironment(label, ("baseline-python",), "local-conf", policy)
    assert _command_suffixes(card) == _command_suffixes(_card(mod, baseline, tmp_path=tmp_path))

    inst = bootstrap_cli.PmBootstrap(pm_paths.home_at(tmp_path), run_git_fn=lambda _args: (0, ''))
    inst._command_environment = environment
    board = {
        "counts": {"done": 0, "open": 0, "claimed": 0, "blocked": 0},
        "open_tickets": [], "lint": "clean",
    }
    git = {"branch": "main", "commits": [], "working_tree": "clean"}
    markdown = bootstrap_report._build_markdown(board, _NO_VERIFY, git, None, 'ts', environment=getattr(inst, '_command_environment', None) or python_env._detect_command_environment(pm_paths.home_at(tmp_path)), task_name=getattr(inst, '_task_name', None), state_path=inst._pm_state_display_path())
    line = bootstrap_card._render_environment_line(environment)
    assert markdown.count("현재 환경:") == 1
    assert markdown.count(line) == 1
    data = bootstrap_report._build_json(board, _NO_VERIFY, git, None, 'ts', environment=getattr(inst, '_command_environment', None) or python_env._detect_command_environment(pm_paths.home_at(tmp_path)), task_name=getattr(inst, '_task_name', None))
    assert data["environment"] == {
        "os": label,
        "python": " ".join(expected_argv),
        "python_argv": list(expected_argv),
        "python_source": environment.python_source,
        "chain_policy": policy,
        "policy_basis": "os-safe-rendering-not-shell-detection",
    }


def test_final_nonempty_py_wins_and_final_empty_preserves_fallback(tmp_path):
    mod = _load()
    conf_dir = tmp_path / ".project_manager"
    conf_dir.mkdir()
    conf = conf_dir / "local.conf"
    conf.write_text("runtime.py=first\nruntime.py=second\n", encoding="utf-8")
    assert python_env._resolve_python_argv(pm_paths.home_at(tmp_path), "windows") == (("second",), "local-conf")
    conf.write_text("runtime.py=first\nruntime.py=\n", encoding="utf-8")
    assert python_env._resolve_python_argv(pm_paths.home_at(tmp_path), "windows") == (("py", "-3"), "os-default")


def test_configured_launcher_is_one_argv_token_not_shell_parsed(tmp_path):
    mod = _load()
    conf_dir = tmp_path / ".project_manager"
    conf_dir.mkdir()
    (conf_dir / "local.conf").write_text("runtime.py=launcher --not-a-shell-flag\n", encoding="utf-8")
    argv, source = python_env._resolve_python_argv(pm_paths.home_at(tmp_path), "linux")
    assert argv == ("launcher --not-a-shell-flag",)
    assert source == "local-conf"


def test_os_name_probe_override_is_what_the_label_resolver_reads(monkeypatch):
    """os_name 판정은 모듈 교체 지점 하나를 지난다 — 전역 변이 없이 양쪽 분기를 태운다.

    교체 지점을 소비하지 않으면 주입한 `nt` 가 무시되고 호스트 값이 그대로 나오므로, 이 단언이
    "주입이 실제로 판정에 닿는다"의 근거가 된다(두 OS 에서 같은 성질).
    """
    mod = _load()
    assert process._probe_os_name() == os.name, "기본 프로브가 인터프리터 값과 다르다"

    monkeypatch.setattr(process, "_probe_os_name", lambda: "nt")
    assert python_env._command_os_label(system="") == "windows"
    monkeypatch.setattr(process, "_probe_os_name", lambda: "posix")
    assert python_env._command_os_label(system="") == "other"


def test_platform_probe_exception_fails_soft_to_other(monkeypatch, tmp_path):
    mod = _load()

    def _boom():
        raise RuntimeError("probe failed")

    monkeypatch.setattr(python_env.platform, "system", _boom)
    # 엔진의 os_name 프로브 교체 지점에 건다 — 전역 `os.name` 을 바꾸면 이 프로세스의 pathlib 이
    # 그 값으로 경로 규칙을 고르느라 Windows 호스트에서 경로 연산 자체가 무너진다.
    monkeypatch.setattr(process, "_probe_os_name", lambda: "posix")
    with pytest.raises(RuntimeError, match="probe failed"):
        python_env._detect_command_environment(pm_paths.home_at(tmp_path))


@pytest.mark.parametrize(
    ("system", "expected"),
    [
        ("Windows", ("windows", ("py", "-3"), "separate-lines")),
        ("Linux", ("linux", ("python3",), "and-if")),
        ("Darwin", ("macos", ("python3",), "and-if")),
    ],
)
def test_real_platform_override_is_mockable(monkeypatch, tmp_path, system, expected):
    """The production no-argument probe consumes stdlib platform, without subprocess."""
    mod = _load()
    monkeypatch.setattr(python_env.platform, "system", lambda: system)
    # 같은 이유로 전역 `os.name` 이 아니라 엔진 교체 지점을 갈아끼운다(Windows 에서 pathlib 보존).
    monkeypatch.setattr(process, "_probe_os_name", lambda: "posix")
    environment = python_env._detect_command_environment(pm_paths.home_at(tmp_path))
    assert (
        environment.os_label,
        environment.python_argv,
        environment.chain_policy,
    ) == expected


# ── 부트스트랩의 에이전트 카드 다시 그리기 ─────────────────────────────────────────────────────
# 카드는 git 이 추적하지 않아 pull 이 엔진(카드 원본 사본)만 새 판으로 바꾼다. 부트스트랩은 과제 묶기 뒤
# 카드를 그려 보고 없거나 디스크 글과 다른 카드만 다시 쓴다(따로 남기는 표시 파일 없이 바이트 비교).
from _git_fixture import git as _git  # noqa: E402
from _opencode_model import SHIPPED_MODEL  # noqa: E402
from pm_engine.app import agent_cards  # noqa: E402
from pm_engine.app import import_fill  # noqa: E402
from pm_engine.app import update_render  # noqa: E402
from pm_engine.cli import import_cmd  # noqa: E402
from pm_engine.domain import conf_schema  # noqa: E402
from pm_engine.infra import conf_store  # noqa: E402
from pm_engine.infra import task_store  # noqa: E402
from pm_engine.infra.harness import contract  # noqa: E402

_BOOT_TASK = "main"
_REDRAWN_NOTICE = "✓ 에이전트 카드 2개를 엔진 원본과 이 PC 의 local.conf 로 다시 그렸다"
_RENDER_FAILURE_NOTICE = "⚠ 에이전트 카드를 다시 그리지 못했다(지금 카드는 그대로)"


def _installed_home(tmp_path: Path, monkeypatch, conf_lines: tuple[str, ...] = ()) -> Path:
    monkeypatch.setattr(import_fill, "_real_models_runner", lambda source, root: (False, []))
    home = tmp_path / "home"
    assert import_cmd.main(pm_paths.home_at(REPO), [
        "--new", str(home), "--harness", "all", "--name", "Boot", "--fill", "manual"]) == 0
    if conf_lines:
        conf = home / ".project_manager" / "local.conf"
        conf.write_text(conf.read_text(encoding="utf-8") + "".join(f"{line}\n" for line in conf_lines),
                        encoding="utf-8", newline="\n")
    _git(home, "add", "-A")
    _git(home, "commit", "-qm", "home")
    return home


def _home_conf(home: Path) -> dict:
    return conf_schema.renamed_values(conf_store.load(home / ".project_manager" / "local.conf"))


def _append_to_card_source(home: Path, harness: str, name: str) -> None:
    """판 올림 흉내 — 엔진 패키지의 카드 원본 사본 하나에 줄을 더해 커밋한다."""
    source = home / agent_cards.CARD_SOURCE_RELPATH / harness / name
    source.write_text(source.read_text(encoding="utf-8") + "\n새 판에서 더한 줄\n", encoding="utf-8")
    _git(home, "add", "-A")
    _git(home, "commit", "-qm", "engine bump")


def _bootstrap_home(home: Path, capsys):
    task_store.record_task_session_claim(pm_paths.home_at(home), _BOOT_TASK, "S-boot")
    capsys.readouterr()
    rc = bootstrap_cli.main(pm_paths.home_at(home), ["--task", _BOOT_TASK])
    return rc, capsys.readouterr()


class _MinuteSteppingClock:
    """부를 때마다 1분 뒤를 돌려주는 시계 — 두 실행의 머리 줄 시각이 달라도 견줌이 서는지 본다."""

    def __init__(self) -> None:
        self._calls = 0

    def now(self, tz=None) -> datetime.datetime:
        self._calls += 1
        return datetime.datetime(2026, 1, 1, 9, self._calls, tzinfo=tz)


def _section_headings(out: str) -> list[str]:
    """`#` 줄에서 머리 줄의 실행 시각을 뺀 것 — 시각은 실행마다 다르다."""
    return [re.sub(r" \(\d{4}-\d{2}-\d{2} \d{2}:\d{2} KST\)$", "", line)
            for line in out.splitlines() if line.startswith("#")]


def _card_stats(home: Path) -> dict:
    """카드 폴더 파일마다 (바이트, mtime) — 쓰지 않았는지 본다."""
    return {path.relative_to(home).as_posix(): (path.read_bytes(), path.stat().st_mtime_ns)
            for card_dir in (".claude/agents", ".codex/agents", ".opencode/agents")
            for path in sorted((home / card_dir).iterdir())}


@pytest.mark.usefixtures("known_ctx_io")
def test_bootstrap_redraws_missing_or_stale_agent_cards(tmp_path, monkeypatch, capsys):
    """없는 카드와 원본이 바뀐 카드만 다시 그리고 한 줄로 알린다. 같으면 쓰지도 출력하지도 않는다."""
    home = _installed_home(tmp_path, monkeypatch)
    (home / ".opencode" / "agents" / "pm.md").unlink()
    _append_to_card_source(home, "claude", "developer.md")

    rc, captured = _bootstrap_home(home, capsys)

    assert rc == 0, captured.err
    notices = [line for line in captured.err.splitlines() if "에이전트 카드" in line]
    assert len(notices) == 1 and notices[0].startswith(_REDRAWN_NOTICE), captured.err
    assert ".claude/agents/developer.md" in notices[0] and ".opencode/agents/pm.md" in notices[0]
    assert "새 판에서 더한 줄" in (home / ".claude" / "agents" / "developer.md").read_text(encoding="utf-8")
    assert agent_cards.plan_agent_cards(pm_paths.home_at(home), home, _home_conf(home)) == []
    assert _git(home, "status", "--porcelain").stdout == ""

    before = _card_stats(home)
    rc, captured = _bootstrap_home(home, capsys)
    assert rc == 0, captured.err
    assert "에이전트 카드" not in captured.err, captured.err
    assert _card_stats(home) == before


@pytest.mark.usefixtures("known_ctx_io")
def test_bootstrap_reports_card_render_failure_without_stopping(tmp_path, monkeypatch, capsys):
    """렌더 오류면 아무 카드도 쓰지 않고 한 줄로 알리며, rc 와 표준 출력은 다시 그리기가 없을 때와 같은 절을 낸다."""
    home = _installed_home(tmp_path, monkeypatch, (
        "delegate.researcher.harness=opencode", f"delegate.researcher.model={SHIPPED_MODEL}",
        "delegate.researcher.reasoning=high"))

    def listing(source, *, cwd, env):
        return contract.ModelListing((SHIPPED_MODEL,), {SHIPPED_MODEL: ("low", "medium", "high")}, None)

    monkeypatch.setattr(contract, "model_listing", listing)
    monkeypatch.setattr(bootstrap_cli, "datetime", types.SimpleNamespace(datetime=_MinuteSteppingClock()))
    agent_cards.draw_agent_cards(pm_paths.home_at(home), home)
    assert 'variant: "high"' in (home / ".opencode" / "agents" / "researcher.md").read_text(encoding="utf-8")
    rc, quiet = _bootstrap_home(home, capsys)
    assert rc == 0 and "에이전트 카드" not in quiet.err, quiet.err

    _append_to_card_source(home, "opencode", "researcher.md")

    def refuse(source, *, cwd, env):
        raise contract.HarnessContractError("opencode api GET /api/model --standalone 실패 rc=91")

    monkeypatch.setattr(contract, "model_listing", refuse)
    cards = {path: path.read_bytes() for path in sorted((home / ".opencode" / "agents").iterdir())}

    rc, captured = _bootstrap_home(home, capsys)

    assert rc == 0, captured.err
    notices = [line for line in captured.err.splitlines() if "에이전트 카드" in line]
    assert len(notices) == 1 and notices[0].startswith(_RENDER_FAILURE_NOTICE), captured.err
    assert notices[0].endswith(" 다시 그리는 명령: pm-config init"), notices[0]
    assert _section_headings(captured.out) == _section_headings(quiet.out)
    assert {path: path.read_bytes() for path in cards} == cards


@pytest.mark.usefixtures("known_ctx_io")
def test_bootstrap_rewrites_stale_pm_pre_push_hook(tmp_path, monkeypatch, capsys):
    """pull 로 판이 오른 clone 의 옛 판 서명 훅을 부트스트랩이 lint 앞에서 현행 본문으로 다시 쓴다."""
    from pm_engine.infra import pre_push_hook
    home = _installed_home(tmp_path, monkeypatch)
    hook = home / ".git" / "hooks" / "pre-push"
    current = hook.read_bytes()
    interpreter = pre_push_hook._installed_hook_interpreter(current.decode("utf-8"))
    rev4 = next(body for body in pre_push_hook._legacy_pre_push_hook_bodies(interpreter)
                if f"{pre_push_hook._PM_HOOK_REV_PREFIX}4" in body)
    hook.write_text(rev4, encoding="utf-8", newline="\n")

    rc, captured = _bootstrap_home(home, capsys)

    assert rc == 0, captured.err
    assert (f"✓ PM 홈 pre-push 훅을 판 {pre_push_hook.PM_HOOK_REV} 로 다시 썼다(설치된 훅이 현행 본문과 달랐다)."
            in captured.err.splitlines()), captured.err
    assert "pre-push 훅 버전 차단" not in captured.out
    assert hook.read_bytes() == current

    rc, captured = _bootstrap_home(home, capsys)
    assert rc == 0, captured.err
    assert "pre-push 훅을 판" not in captured.err


@pytest.mark.usefixtures("known_ctx_io")
def test_bootstrap_rewrites_a_signed_non_utf8_pm_hook(tmp_path, monkeypatch, capsys):
    """서명 바이트가 있고 UTF-8 이 아닌 PM 훅도 부트스트랩이 lint 앞에서 현행 본문으로 다시 쓴다."""
    from pm_engine.infra import pre_push_hook
    home = _installed_home(tmp_path, monkeypatch)
    hook = home / ".git" / "hooks" / "pre-push"
    current = hook.read_bytes()
    hook.write_bytes(current + "# 사내 메모\n".encode("cp949"))

    rc, captured = _bootstrap_home(home, capsys)

    assert rc == 0, captured.err
    assert (f"✓ PM 홈 pre-push 훅을 판 {pre_push_hook.PM_HOOK_REV} 로 다시 썼다(설치된 훅이 현행 본문과 달랐다)."
            in captured.err.splitlines()), captured.err
    assert hook.read_bytes() == current
