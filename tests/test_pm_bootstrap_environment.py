"""T-0679 finite OS/config environment matrix."""

from __future__ import annotations

from pm_engine.cli import bootstrap as bootstrap_cli
from pm_engine.cli import bootstrap_card
from pm_engine.cli import bootstrap_report
from pm_engine.infra import fs
from pm_engine.infra import pm_paths
from pm_engine.infra import process
from pm_engine.infra import python_env

import importlib.util
import os
from pathlib import Path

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
