"""`pm-config manager` — 관리자 앱 받기·확인·풀기·띄우기와 저장소 정하기 (T-1081).

받기 경우는 같은 프로세스의 가짜 릴리즈 서버(`_fake_release`)로 잰다. 엔진은 GitHub 주소를 상수
`GITHUB_API` 로만 고르므로 시험은 그 모듈 속성만 서버 주소로 바꾸고, 자료 자리는 `XDG_DATA_HOME` 을 임시
폴더로 돌린다. 받기·풀기·띄우기가 함께 도는 경우는 Linux 묶음(가짜 관리자 셸 스크립트)이라 Linux 에서만
돌고, 저장소 정하기(origin 사슬, 임시 git 저장소)와 플랫폼 값 경우는 모든 OS 에서 돈다.
"""
from __future__ import annotations

import argparse
import hashlib
import os
import socket
import subprocess
import sys
import time
from pathlib import Path

import pytest

import pm_engine
from pm_engine.cli import config_cmd, config_manager
from pm_engine.infra import pm_paths

import _fake_release as fake

linux_only = pytest.mark.skipif(sys.platform != "linux", reason="가짜 자산이 Linux 묶음")
TAG = pm_engine.ENGINE_REV
GITHUB_URL = f"https://github.com/{fake.OWNER}/{fake.REPO_NAME}"
GITHUB_SSH = f"git@github.com:{fake.OWNER}/{fake.REPO_NAME}.git"
# 띄운 뒤 곧바로 돌아오는가 — 주소 줄을 본 즉시 돌아와야 한다(창 프로세스를 기다리지 않는다).
RETURN_SECONDS = 1.0
SHORT_WAIT_SECONDS = 1
SILENT_SECONDS = 5


def _home(root: Path, upstream: str | None):
    """local.conf 하나만 있는 PM 홈 — 저장소 정하기와 받기에 필요한 것은 `upstream.path` 뿐이다."""
    (root / ".project_manager").mkdir(parents=True)
    text = "" if upstream is None else f"upstream.path={upstream}\n"
    (root / ".project_manager" / "local.conf").write_text(text, encoding="utf-8")
    return pm_paths.home_at(root)


def _git(*argv: str) -> None:
    env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull}
    subprocess.run(["git", *argv], check=True, capture_output=True, env=env)


def _repo(path: Path, *, bare: bool = False, origin: str | None = None) -> Path:
    _git("init", "-q", *(["--bare"] if bare else []), str(path))
    if origin is not None:
        _git("-C", str(path), "remote", "add", "origin", origin)
    return path.resolve()


@pytest.fixture
def data_home(tmp_path, monkeypatch):
    data = tmp_path / "data"
    monkeypatch.setenv("XDG_DATA_HOME", str(data))
    tag_dir = data / "project_manager" / "manager" / TAG
    yield tag_dir
    fake.stop_started_manager(tag_dir)


def _run_manager(home, capsys) -> tuple[int, list[str]]:
    rc = config_cmd.main(home, ["manager"])
    return rc, capsys.readouterr().out.splitlines()


def _serve(monkeypatch, assets: dict[str, bytes], **options) -> fake.FakeRelease:
    server = fake.FakeRelease(TAG, assets, **options)
    monkeypatch.setattr(config_manager, "GITHUB_API", server.base)
    return server


def _bundle(script: str) -> dict[str, bytes]:
    return {config_manager.LINUX_ASSET: fake.linux_bundle(script)}


def _started() -> str:
    return fake.started_manager_script(config_manager.READY_PREFIX)


# ── 받아 띄움 ──────────────────────────────────────────────────────────────────


@linux_only
def test_manager_fetches_checks_unpacks_and_launches(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    assets = _bundle(_started())
    with _serve(monkeypatch, assets) as server:
        rc, lines = _run_manager(home, capsys)
    log = data_home / config_manager.LOG_NAME
    assert rc == 0, lines
    assert lines == [f"관리자 창을 띄웠다: {TAG} ({fake.FAKE_ADDRESS}, 기록 {log})"]
    archive = data_home / config_manager.LINUX_ASSET
    assert hashlib.sha256(archive.read_bytes()).digest() == hashlib.sha256(assets[config_manager.LINUX_ASSET]).digest()
    assert not archive.with_name(archive.name + ".partial").exists()
    assert server.api_requests() == [f"/repos/{fake.OWNER}/{fake.REPO_NAME}/releases/tags/{TAG}"]
    pid = fake.started_pid(data_home)
    assert pid is not None and os.getsid(pid) == pid      # 자기 세션의 첫 프로세스로 떼어 띄웠다
    assert any(line.startswith(config_manager.READY_PREFIX)
               for line in log.read_text(encoding="utf-8").splitlines())


@linux_only
def test_manager_returns_right_after_the_address_line_and_the_window_keeps_running(tmp_path):
    folder = tmp_path / "launch"
    (folder / fake.LINUX_TOP).mkdir(parents=True)
    launcher = folder / fake.LINUX_TOP / fake.LAUNCHER
    launcher.write_text(_started(), encoding="utf-8")
    launcher.chmod(0o755)
    started = time.monotonic()
    address = config_manager.launch([str(launcher)], folder / config_manager.LOG_NAME)
    elapsed = time.monotonic() - started
    try:
        assert address == fake.FAKE_ADDRESS
        assert elapsed < RETURN_SECONDS, elapsed
        pid = fake.started_pid(folder)
        assert os.getsid(pid) == pid
        os.kill(pid, 0)                                    # 명령이 돌아온 뒤에도 살아 있다
    finally:
        fake.stop_started_manager(folder)


@linux_only
def test_manager_uses_the_version_already_in_place_without_network(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    with _serve(monkeypatch, _bundle(_started())) as server:
        assert _run_manager(home, capsys)[0] == 0
        fake.stop_started_manager(data_home)
        requests_before = list(server.requests)
    # 서버를 닫은 뒤(주소가 죽어 있음)에도 같은 판이 자리에 있으면 받지 않고 띄운다.
    rc, lines = _run_manager(home, capsys)
    assert rc == 0, lines
    assert lines[0].startswith(f"관리자 창을 띄웠다: {TAG} (")
    assert server.requests == requests_before


# ── 받기 실패 (rc 1, 자리에 아무것도 놓지 않음) ────────────────────────────────


def _api(base: str) -> str:
    return f"{base}/repos/{fake.OWNER}/{fake.REPO_NAME}/releases/tags/{TAG}"


@linux_only
def test_manager_stops_when_the_release_has_no_asset_for_this_os(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    others = {name: b"exe" for name in config_manager.EXECUTABLE_ASSETS.values()}
    with _serve(monkeypatch, others):
        rc, lines = _run_manager(home, capsys)
    assert rc == 1
    assert lines == [f"[중단] {TAG} 릴리즈에 이 OS 의 관리자 자산 {config_manager.LINUX_ASSET} 이 없다 "
                     "(있는 것: pm-manager-macos-arm64, pm-manager-windows-x86_64.exe)."]
    assert not data_home.exists()


@linux_only
def test_manager_stops_when_the_version_has_no_release(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    server = fake.FakeRelease("v0.0.0-other", _bundle(_started()))
    monkeypatch.setattr(config_manager, "GITHUB_API", server.base)
    with server:
        rc, lines = _run_manager(home, capsys)
    assert rc == 1
    assert lines == [f"[중단] {fake.OWNER}/{fake.REPO_NAME} 에 {TAG} 릴리즈가 없다 ({_api(server.base)})."]


@linux_only
@pytest.mark.parametrize("broken", ["cut", "bad_digest"])
def test_manager_keeps_nothing_in_place_when_the_download_differs_from_the_record(
        tmp_path, data_home, monkeypatch, capsys, broken):
    home = _home(tmp_path / "home", GITHUB_URL)
    assets = _bundle(_started())
    data = assets[config_manager.LINUX_ASSET]
    with _serve(monkeypatch, assets, **{broken: frozenset(assets)}):
        rc, lines = _run_manager(home, capsys)
    got = len(data) // 2 if broken == "cut" else len(data)
    recorded = fake.sha256_digest(data + b"x") if broken == "bad_digest" else fake.sha256_digest(data)
    assert rc == 1
    assert lines[0].startswith(f"[중단] 받은 파일이 릴리즈 기록과 다르다: {config_manager.LINUX_ASSET} "
                               f"({got}/{len(data)}바이트, sha256:"), lines
    assert lines[0].endswith(f" / {recorded})")
    assert lines[1] == "  같은 명령을 다시 실행하라."
    assert not (data_home / config_manager.LINUX_ASSET).exists()
    assert not (data_home / fake.LINUX_TOP).exists()


@linux_only
def test_manager_stops_when_the_network_refuses(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    with socket.socket() as probe:                      # 비어 있는 포트 하나 — 닫은 뒤 아무도 듣지 않는다
        probe.bind(("127.0.0.1", 0))
        base = f"http://127.0.0.1:{probe.getsockname()[1]}"
    monkeypatch.setattr(config_manager, "GITHUB_API", base)
    rc, lines = _run_manager(home, capsys)
    assert rc == 1
    assert lines[0].startswith(f"[중단] 내려받지 못했다: {_api(base)} (<urlopen error "), lines
    assert "Connection refused" in lines[0]
    assert lines[1] == "  네트워크를 확인한 뒤 같은 명령을 다시 실행하라."


# ── 띄우기 결과 ────────────────────────────────────────────────────────────────


@linux_only
def test_manager_passes_the_managers_rc_3_and_its_output_through(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    with _serve(monkeypatch, _bundle(fake.missing_packages_script())):
        rc, lines = _run_manager(home, capsys)
    assert rc == 3
    assert lines == ["[중단] 창을 열 웹뷰가 없다 (PyGObject, WebKitGTK 4.1). 이 배포판에서는 다음 한 줄로 설치한다:",
                     "  sudo apt install -y python3-gi gir1.2-webkit2-4.1"]


@linux_only
def test_manager_reports_rc_1_when_the_manager_ends_with_rc_0_before_the_address(
        tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    with _serve(monkeypatch, _bundle(fake.early_exit_script())):
        rc, lines = _run_manager(home, capsys)
    assert rc == 1
    assert lines == [f"[중단] 관리자가 주소를 알리기 전에 끝났다 (rc 0, 기록 {data_home / config_manager.LOG_NAME})."]


@linux_only
def test_manager_stops_when_no_address_comes_in_time(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    monkeypatch.setattr(config_manager, "WAIT_SECONDS", SHORT_WAIT_SECONDS)
    with _serve(monkeypatch, _bundle(fake.silent_script(SILENT_SECONDS))):
        rc, lines = _run_manager(home, capsys)
    assert rc == 1
    assert lines == [f"[중단] {SHORT_WAIT_SECONDS}초 안에 관리자 주소가 나오지 않았다 "
                     f"(기록: {data_home / config_manager.LOG_NAME})."]


# ── 저장소 정하기 (origin 사슬, 네트워크 없음) ─────────────────────────────────


def _this_pm_home_shape(case: Path) -> tuple[str, None]:
    shared = _repo(case / "shared.git", bare=True, origin=GITHUB_SSH)
    return str(_repo(case / "upstream", origin=str(shared))), None


def _relative_origin(case: Path):
    _repo(case / "shared.git", bare=True, origin=GITHUB_URL)
    return str(_repo(case / "upstream", origin="../shared.git")), None


def _file_origin(case: Path):
    shared = _repo(case / "shared.git", bare=True, origin=f"ssh://git@github.com/{fake.OWNER}/{fake.REPO_NAME}.git")
    return str(_repo(case / "upstream", origin=shared.as_uri())), None


def _two_local_steps(case: Path):
    shared = _repo(case / "shared.git", bare=True, origin=GITHUB_SSH)
    middle = _repo(case / "mid.git", bare=True, origin=str(shared))
    return str(_repo(case / "upstream", origin=str(middle))), None


def _relative_upstream(case: Path):
    shared = _repo(case / "shared.git", bare=True, origin=GITHUB_SSH)
    _repo(case / "upstream", origin=str(shared))
    return "../upstream", None


def _url_upstream(case: Path):
    return GITHUB_URL, None


@pytest.mark.parametrize("build", [_this_pm_home_shape, _relative_origin, _file_origin, _two_local_steps,
                                   _relative_upstream, _url_upstream])
def test_release_repo_follows_the_origin_chain_to_github(tmp_path, build):
    upstream, _ = build(tmp_path)
    home = _home(tmp_path / "home", upstream)
    assert config_manager.release_repo(home) == (fake.OWNER, fake.REPO_NAME)


def _unknown(reason: str) -> str:
    return f"[중단] 릴리즈를 받을 GitHub 저장소를 알 수 없다: {reason}"


def _no_upstream(case: Path):
    return None, "[중단] local.conf 에 upstream.path 가 없어 릴리즈를 받을 저장소를 알 수 없다."


def _upstream_without_origin(case: Path):
    upstream = _repo(case / "upstream")
    return str(upstream), _unknown(f"{upstream} 에 origin 이 없거나 쓸 수 없는 주소다 (따라간 길: {upstream}).")


def _chain_end_without_origin(case: Path):
    shared = _repo(case / "shared.git", bare=True)
    upstream = _repo(case / "upstream", origin=str(shared))
    return str(upstream), _unknown(f"{shared} 에 origin 이 없거나 쓸 수 없는 주소다 (따라간 길: {upstream} → {shared}).")


def _missing_path(case: Path):
    missing = (case / "없는-폴더").resolve()
    return str(missing), _unknown(f"{missing} 에 origin 이 없거나 쓸 수 없는 주소다 (따라간 길: {missing}).")


def _points_at_itself(case: Path):
    upstream = _repo(case / "upstream")
    _git("-C", str(upstream), "remote", "add", "origin", str(upstream))
    return str(upstream), _unknown(f"origin 이 이미 지난 저장소로 되돌아온다 (따라간 길: {upstream} → {upstream}).")


def _comes_back(case: Path):
    first = _repo(case / "a.git", bare=True)
    second = _repo(case / "b.git", bare=True, origin=str(first))
    _git("-C", str(first), "remote", "add", "origin", str(second))
    upstream = _repo(case / "upstream", origin=str(first))
    return str(upstream), _unknown(f"origin 이 이미 지난 저장소로 되돌아온다 "
                                   f"(따라간 길: {upstream} → {first} → {second} → {first}).")


def _not_github(case: Path):
    gitlab = "https://gitlab.com/example/project_manager.git"
    shared = _repo(case / "shared.git", bare=True, origin=gitlab)
    upstream = _repo(case / "upstream", origin=str(shared))
    return str(upstream), _unknown(f"GitHub 주소가 아니다 (따라간 길: {upstream} → {shared} → {gitlab}).")


def _url_upstream_not_github(case: Path):
    gitlab = "https://gitlab.com/example/project_manager.git"
    return gitlab, _unknown(f"GitHub 주소가 아니다 (upstream={gitlab}).")


def _refused_origin_address(case: Path):
    upstream = _repo(case / "upstream", origin=f"http://github.com/{fake.OWNER}/{fake.REPO_NAME}")
    return str(upstream), _unknown(f"{upstream} 에 origin 이 없거나 쓸 수 없는 주소다 (따라간 길: {upstream}).")


@pytest.mark.parametrize("build", [_no_upstream, _upstream_without_origin, _chain_end_without_origin, _missing_path,
                                   _points_at_itself, _comes_back, _not_github, _url_upstream_not_github,
                                   _refused_origin_address])
def test_release_repo_stops_with_the_set_first_line(tmp_path, build):
    upstream, first_line = build(tmp_path)
    home = _home(tmp_path / "home", upstream)
    with pytest.raises(config_manager.Stop) as stopped:
        config_manager.release_repo(home)
    assert stopped.value.rc == 1
    assert stopped.value.lines == (first_line, config_manager.SHOW_HINT)


def test_manager_command_prints_the_chain_stop_and_returns_1(tmp_path, monkeypatch, capsys):
    """명령 경로에서도 같은 두 줄과 rc 1 이다 — 저장소를 정하지 못하면 받기 전에 멈춘다."""
    monkeypatch.setenv("XDG_DATA_HOME", str(tmp_path / "data"))
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path / "data"))
    upstream, first_line = _url_upstream_not_github(tmp_path)
    rc, lines = _run_manager(_home(tmp_path / "home", upstream), capsys)
    assert (rc, lines) == (1, [first_line, config_manager.SHOW_HINT])


# ── 플랫폼 값 (띄우지 않음) ───────────────────────────────────────────────────


@pytest.mark.parametrize(("system", "machine", "name"), [
    ("Linux", "x86_64", "pm-manager-linux-source.tar.gz"),
    ("Linux", "aarch64", "pm-manager-linux-source.tar.gz"),
    ("Windows", "AMD64", "pm-manager-windows-x86_64.exe"),
    ("Darwin", "arm64", "pm-manager-macos-arm64"),
])
def test_asset_name_per_platform(system, machine, name):
    assert config_manager.asset_name(system, machine) == name


@pytest.mark.parametrize(("system", "machine"), [("Darwin", "x86_64"), ("Windows", "ARM64"), ("FreeBSD", "amd64")])
def test_asset_name_stops_for_platforms_without_an_asset(system, machine):
    with pytest.raises(config_manager.Stop) as stopped:
        config_manager.asset_name(system, machine)
    assert stopped.value.rc == 1
    assert stopped.value.lines == (f"[중단] 이 OS·아키텍처({system} {machine})용 관리자 자산은 내지 않는다.",)


def test_data_root_per_platform(tmp_path, monkeypatch):
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path / "local"))
    assert config_manager.data_root("Windows") == tmp_path / "local" / "project_manager" / "manager"
    assert config_manager.data_root("Darwin") == (
        Path.home() / "Library" / "Application Support" / "project_manager" / "manager")
    monkeypatch.setenv("XDG_DATA_HOME", str(tmp_path / "xdg"))
    assert config_manager.data_root("Linux") == tmp_path / "xdg" / "project_manager" / "manager"
    for ignored in ("", "relative/data"):                    # 절대경로가 아니면 기본 자리
        monkeypatch.setenv("XDG_DATA_HOME", ignored)
        assert config_manager.data_root("Linux") == Path.home() / ".local" / "share" / "project_manager" / "manager"


def test_data_root_stops_when_localappdata_is_empty(monkeypatch):
    monkeypatch.setenv("LOCALAPPDATA", "")
    with pytest.raises(config_manager.Stop) as stopped:
        config_manager.data_root("Windows")
    assert stopped.value.lines == ("[중단] LOCALAPPDATA 가 비어 관리자 앱을 둘 자리를 정하지 못했다.",)


@pytest.mark.skipif(os.name == "nt", reason="실행 권한 비트는 POSIX 파일 시스템 값")
def test_prepare_gives_the_macos_executable_its_run_permission(tmp_path):
    executable = tmp_path / "pm-manager-macos-arm64"
    executable.write_bytes(b"binary")
    executable.chmod(0o644)
    assert config_manager.prepare("Darwin", tmp_path, executable.name) == executable
    assert executable.stat().st_mode & 0o777 == 0o755


def test_windows_runs_the_downloaded_executable_itself(tmp_path):
    name = "pm-manager-windows-x86_64.exe"
    assert config_manager.prepare("Windows", tmp_path, name) == tmp_path / name


# ── 명령 표면과 상수 ──────────────────────────────────────────────────────────


def test_manager_subcommand_takes_no_arguments():
    parser = config_cmd.build_parser()
    assert parser.parse_args(["manager"]).func is config_manager.cmd_manager
    with pytest.raises(SystemExit) as refused:
        parser.parse_args(["manager", "--from", "x"])
    assert refused.value.code == 2


def test_engine_constants_match_the_manager_product():
    """엔진 사본은 `manager/` 를 import 하지 않는다 — 자산 이름과 주소 줄 머리가 제품 값과 같아야 한다."""
    from manager import build, server, smoke

    assert config_manager.LINUX_ASSET == build.asset_filename(system="Linux", machine="x86_64")
    assert config_manager.LINUX_TOP == build.LINUX_SOURCE_BUNDLE
    for (system, machine), name in config_manager.EXECUTABLE_ASSETS.items():
        assert name == build.asset_filename(system=system, machine=machine)
    assert config_manager.READY_PREFIX == server.URL_NOTICE_PREFIX
    assert config_manager.WAIT_SECONDS == smoke.SMOKE_TIMEOUT_SECONDS
    assert config_manager.GITHUB_API == "https://api.github.com"


def test_command_handler_signature_is_the_dispatch_shape(tmp_path, monkeypatch, capsys):
    """디스패처는 `func(home, args)` 로 부른다 — 이 OS 에 자산이 없으면 받기 전에 rc 1 로 끝난다."""
    monkeypatch.setattr(config_manager.platform, "system", lambda: "FreeBSD")
    monkeypatch.setattr(config_manager.platform, "machine", lambda: "amd64")
    rc = config_manager.cmd_manager(_home(tmp_path / "home", GITHUB_URL), argparse.Namespace())
    assert rc == 1
    assert capsys.readouterr().out == "[중단] 이 OS·아키텍처(FreeBSD amd64)용 관리자 자산은 내지 않는다.\n"
