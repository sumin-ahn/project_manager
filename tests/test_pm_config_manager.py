"""`pm-config manager` — 관리자 앱 받기·확인·풀기·띄우기와 저장소 정하기 (T-1081).

받기 경우는 같은 프로세스의 가짜 릴리즈 서버(`_fake_release`)로 잰다. 엔진은 GitHub 주소를 상수
`GITHUB_API` 로만 고르므로 시험은 그 모듈 속성만 서버 주소로 바꾸고, 자료 자리는 `XDG_DATA_HOME`·`LOCALAPPDATA`
를 임시 폴더로 돌린다. 받기·확인·띄우기가 함께 도는 경우는 그 OS 의 가짜 자산(Linux 는 가짜 관리자 셸
스크립트를 담은 묶음, Windows 는 가짜 관리자 실행 파일)으로 Linux 와 Windows 에서 돈다(macOS 는 재 볼 장비가
없어 가짜 자산을 두지 않았다). 저장소 정하기(origin 사슬, 임시 git 저장소)와 플랫폼 값 경우는 모든 OS 에서
돈다. Windows 띄우기(WMI 로 Job 밖에서 띄움, T-1083)는 가짜 관리자 실행 파일로 Windows 에서만 돌고, 그
PowerShell 스크립트 조립은 모든 OS 에서 돈다.
"""
from __future__ import annotations

import argparse
import errno
import hashlib
import http.server
import json
import os
import platform
import re
import shutil
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

import pm_engine
from pm_engine.cli import config_cmd, config_manager
from pm_engine.infra import pm_paths

import _fake_release as fake

linux_only = pytest.mark.skipif(sys.platform != "linux", reason="POSIX 띄우기(새 세션, 셸 스크립트 가짜)")
fake_asset_os = pytest.mark.skipif(sys.platform not in ("linux", "win32"),
                                   reason="가짜 자산은 Linux 묶음과 Windows 실행 파일이다(macOS 는 재 볼 장비 없음)")
windows_only = pytest.mark.skipif(os.name != "nt", reason="Windows 띄우기(WMI, Job Object)")
TAG = pm_engine.ENGINE_REV
GITHUB_URL = f"https://github.com/{fake.OWNER}/{fake.REPO_NAME}"
GITHUB_SSH = f"git@github.com:{fake.OWNER}/{fake.REPO_NAME}.git"
# 띄운 뒤 곧바로 돌아오는가 — 주소 줄을 본 즉시 돌아와야 한다(창 프로세스를 기다리지 않는다).
RETURN_SECONDS = 1.0
SHORT_WAIT_SECONDS = 1
SILENT_SECONDS = 5
# 멈춘 PowerShell 흉내가 자는 시간과, 상한을 1초로 줄였을 때 launch() 가 끝나야 하는 시간.
HANGING_SECONDS = 30
STOP_WITHIN_SECONDS = 20
# 기록 읽기 직후 관리자가 마지막 줄을 쓰고 끝나는 순간을 만든다 — 관리자가 먼저 기다리는 시간과 읽기 뒤 멈춤.
LATE_WRITE_SECONDS = 0.2
AFTER_READ_PAUSE_SECONDS = 0.6
# 받다 멈춘 본문 — 시험의 읽기 시간 제한과 서버가 연결을 연 채 버티는 시간.
STALL_TIMEOUT_SECONDS = 1
STALL_HOLD_SECONDS = 3
# 사슬 시험에서 origin 읽기를 허락하는 횟수 — 가장 긴 정상 경우(되돌아옴)가 3회다. 넘으면 사슬이 끝나지 않는 것이다.
CHAIN_READ_LIMIT = 8
# 함께 띄운 실행 — 실행 수, 받기 본문을 붙잡는 시간(모든 실행이 판 없음을 본 뒤 받기를 청할 만큼), 실행마다의 상한.
TOGETHER_RUNS = 3
BODY_HOLD_SECONDS = 2
TOGETHER_TIMEOUT_SECONDS = 120
# PM 홈 엔진 사본에서 가짜 서버 주소로 바꾸는 한 줄.
API_LINE = 'GITHUB_API = "https://api.github.com"\n'
TOKEN = "ghp_FAKETOKEN123"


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
    monkeypatch.setenv("LOCALAPPDATA", str(data))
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


def _started() -> str:
    return fake.started_manager_script(config_manager.READY_PREFIX)


# Linux 가짜 관리자(셸 스크립트) — 모드별: 주소 줄 뒤 서 있음, rc 3 과 설치 두 줄, 주소 줄 없이 rc 0, 말없이 서 있음.
LINUX_FAKES = {"ready": _started, "rc3": fake.missing_packages_script, "early0": fake.early_exit_script,
               "silent": lambda: fake.silent_script(SILENT_SECONDS)}


def _asset_name() -> str:
    return config_manager.asset_name(platform.system(), platform.machine())


def _asset(mode: str) -> dict[str, bytes]:
    """이 OS 의 관리자 자산 하나 — Linux 는 가짜 셸 스크립트를 담은 묶음, Windows 는 가짜 관리자 실행 파일."""
    if os.name == "nt":
        seconds = SILENT_SECONDS if mode == "silent" else fake.FAKE_MANAGER_SECONDS
        return {_asset_name(): fake.windows_manager(mode, config_manager.READY_PREFIX, seconds)}
    return {_asset_name(): fake.linux_bundle(LINUX_FAKES[mode]())}


# ── 받아 띄움 ──────────────────────────────────────────────────────────────────


@fake_asset_os
def test_manager_fetches_checks_unpacks_and_launches(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    assets = _asset("ready")
    with _serve(monkeypatch, assets) as server:
        rc, lines = _run_manager(home, capsys)
    log = data_home / config_manager.LOG_NAME
    assert rc == 0, lines
    assert lines == [f"관리자 창을 띄웠다: {TAG} ({fake.FAKE_ADDRESS}, 기록 {log})"]
    downloaded = data_home / _asset_name()
    assert hashlib.sha256(downloaded.read_bytes()).digest() == hashlib.sha256(assets[_asset_name()]).digest()
    assert not downloaded.with_name(downloaded.name + ".partial").exists()
    assert server.api_requests() == [f"/repos/{fake.OWNER}/{fake.REPO_NAME}/releases/tags/{TAG}"]
    pid = fake.started_pid(data_home)
    assert pid is not None and fake.alive(pid)              # 명령이 돌아온 뒤에도 띄운 관리자가 서 있다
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
    try:
        address = config_manager.launch(launcher, folder / config_manager.LOG_NAME)
        elapsed = time.monotonic() - started
        assert address == fake.FAKE_ADDRESS
        assert elapsed < RETURN_SECONDS, elapsed
        pid = fake.started_pid(folder)
        assert os.getsid(pid) == pid
        os.kill(pid, 0)                                    # 명령이 돌아온 뒤에도 살아 있다
    finally:
        fake.stop_started_manager(folder)


@linux_only
def test_launch_keeps_the_managers_lines_when_it_ends_between_the_read_and_the_poll(tmp_path, monkeypatch):
    """관리자가 기록 읽기 직후 마지막 줄을 쓰고 rc 3 으로 끝나도 그 줄들을 그대로 낸다(끝났는지를 먼저 본다)."""
    launcher = tmp_path / "late.sh"
    launcher.write_text(f"#!/bin/sh\nsleep {LATE_WRITE_SECONDS}\n"
                        'echo "[중단] 창을 열 웹뷰가 없다."\necho "  sudo apt install -y python3-gi"\nexit 3\n',
                        encoding="utf-8")
    launcher.chmod(0o755)
    read = config_manager.fs.read_text_shared

    def read_then_pause(*args, **kwargs):
        text = read(*args, **kwargs)
        time.sleep(AFTER_READ_PAUSE_SECONDS)       # 읽은 뒤 끝을 보기 전에 관리자가 쓰고 끝난다
        return text

    monkeypatch.setattr(config_manager.fs, "read_text_shared", read_then_pause)
    with pytest.raises(config_manager.Stop) as stopped:
        config_manager.launch(launcher, tmp_path / config_manager.LOG_NAME)
    assert stopped.value.rc == 3
    assert stopped.value.lines == ("[중단] 창을 열 웹뷰가 없다.", "  sudo apt install -y python3-gi")


@fake_asset_os
def test_manager_uses_the_version_already_in_place_without_network(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    with _serve(monkeypatch, _asset("ready")) as server:
        assert _run_manager(home, capsys)[0] == 0
        fake.stop_started_manager(data_home)
        requests_before = list(server.requests)
    # 서버를 닫은 뒤(주소가 죽어 있음)에도 같은 판이 자리에 있으면 받지 않고 띄운다.
    rc, lines = _run_manager(home, capsys)
    assert rc == 0, lines
    assert lines[0].startswith(f"관리자 창을 띄웠다: {TAG} (")
    assert server.requests == requests_before


def test_windows_fake_managers_stop_by_their_end_records(tmp_path):
    """Windows 가짜 멈춤은 끝 기록으로 기다린다 — 둘을 띄워 멈추면 곧 돌아오고, 끝난 가짜의 pid 를 다른 프로세스가
    다시 받아도 기다리지 않는다(가짜 스크립트는 파이썬이라 어느 OS 에서나 돈다)."""
    script = tmp_path / "__main__.py"
    script.write_text(fake.WINDOWS_SCRIPT.format(
        mode="ready", lines=fake.MISSING_LINES, stop=fake.WINDOWS_STOP, started=fake.WINDOWS_STARTED,
        ended=fake.WINDOWS_ENDED, ready=f"관리자 주소: {fake.FAKE_ADDRESS}", seconds=900), encoding="utf-8")
    procs = [subprocess.Popen([sys.executable, str(script)], stdout=subprocess.DEVNULL) for _ in range(2)]
    deadline = time.monotonic() + fake.STOP_WAIT_SECONDS
    while len(fake.windows_starts(tmp_path)) < len(procs) and time.monotonic() < deadline:
        time.sleep(0.05)
    fake.stop_windows_managers(tmp_path)
    assert [proc.wait(timeout=fake.STOP_WAIT_SECONDS) for proc in procs] == [0, 0]
    assert len(fake.windows_ends(tmp_path)) == len(procs) and not (tmp_path / fake.WINDOWS_STOP).exists()

    reused = tmp_path / "reused"
    reused.mkdir()
    other = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
    try:
        for folder, entry in ((fake.WINDOWS_STARTED, {"pid": other.pid, "printed": 1.0}),
                              (fake.WINDOWS_ENDED, {"pid": other.pid, "ended": 2.0})):
            (reused / folder).mkdir()
            (reused / folder / f"{other.pid}-1.json").write_text(json.dumps(entry), encoding="utf-8")
        started = time.monotonic()
        fake.stop_windows_managers(reused)
        assert time.monotonic() - started < 1
    finally:
        other.kill()
        other.wait()


def test_windows_fake_manager_record_is_published_by_rename(tmp_path):
    """가짜 관리자 기록은 임시 이름에 다 쓴 뒤 `.json` 이름으로 올린다 — 쓰다 만 임시 파일은 읽는 쪽에 보이지 않는다."""
    assert "os.replace(" in fake.WINDOWS_SCRIPT
    ended = tmp_path / fake.WINDOWS_ENDED
    ended.mkdir()
    (ended / "1-1.json.tmp").write_text("", encoding="utf-8")
    assert fake.windows_ends(tmp_path) == []


def test_windows_fake_managers_record_each_start_and_end_in_own_file(tmp_path):
    """Windows 가짜는 띄울 때·끝날 때 기록 폴더에 자기 파일(`<pid>-<time_ns>.json`) 하나씩을 만든다 — 공유 파일에 덧붙이지
    않아 함께 뜬 가짜들의 기록이 겹치거나 사라지지 않는다(가짜 스크립트는 파이썬이라 어느 OS 에서나 돈다)."""
    script = tmp_path / "__main__.py"
    script.write_text(fake.WINDOWS_SCRIPT.format(
        mode="ready", lines=fake.MISSING_LINES, stop=fake.WINDOWS_STOP, started=fake.WINDOWS_STARTED,
        ended=fake.WINDOWS_ENDED, ready=f"관리자 주소: {fake.FAKE_ADDRESS}", seconds=900), encoding="utf-8")
    procs = [subprocess.Popen([sys.executable, str(script)], stdout=subprocess.DEVNULL) for _ in range(3)]
    deadline = time.monotonic() + fake.STOP_WAIT_SECONDS
    while len(fake.windows_starts(tmp_path)) < len(procs) and time.monotonic() < deadline:
        time.sleep(0.05)
    fake.stop_windows_managers(tmp_path)
    assert [proc.wait(timeout=fake.STOP_WAIT_SECONDS) for proc in procs] == [0, 0, 0]

    pids = sorted(proc.pid for proc in procs)
    for folder, key in ((fake.WINDOWS_STARTED, "printed"), (fake.WINDOWS_ENDED, "ended")):
        files = sorted((tmp_path / folder).iterdir())
        assert sorted(int(path.name.split("-", 1)[0]) for path in files) == pids, files
        assert all(re.fullmatch(r"\d+-\d+\.json", path.name) for path in files), files
        entries = [json.loads(path.read_text(encoding="utf-8")) for path in files]
        assert all(set(entry) == {"pid", key} for entry in entries), entries
    starts = fake.windows_starts(tmp_path)
    assert [start["printed"] for start in starts] == sorted(start["printed"] for start in starts)
    assert sorted(start["pid"] for start in starts) == pids
    assert sorted(end["pid"] for end in fake.windows_ends(tmp_path)) == pids


@fake_asset_os
def test_manager_runs_started_together_fetch_once_and_each_launch(tmp_path, data_home):
    """같은 판을 처음 받는 실행 여럿을 함께 띄워도 받기는 한 번이고, 모두 rc 0 으로 관리자를 하나씩 띄운다.

    받기 본문을 붙잡아(`BODY_HOLD_SECONDS`) 모든 실행이 자리에 판이 없다고 본 뒤 받기를 청하게 만든다. 판 잠금이
    없으면 실행마다 따로 받고, 같은 이름의 받다 만 파일·풀기 폴더를 함께 써 traceback 으로 끝나거나 실행 파일이 빠진
    판 폴더를 남긴다. 실행은 PM 홈 엔진 사본(GitHub 주소 한 줄만 가짜 서버로 바꿈)을 하위 프로세스로 돌린다.
    """
    home = tmp_path / "home"
    tools = Path(config_manager.__file__).resolve().parents[2]
    shutil.copytree(tools, home / ".project_manager" / "tools", ignore=shutil.ignore_patterns("__pycache__"))
    (home / ".project_manager" / "local.conf").write_text(f"upstream.path={GITHUB_URL}\n", encoding="utf-8")
    engine = home / ".project_manager" / "tools" / "pm_engine" / "cli" / "config_manager.py"
    text = engine.read_text(encoding="utf-8")
    assert text.count(API_LINE) == 1, f"{engine} 에 GitHub 주소 줄이 정확히 하나가 아니다"
    assets = _asset("ready")
    with fake.FakeRelease(TAG, assets, body_delay_seconds=BODY_HOLD_SECONDS) as server:
        engine.write_text(text.replace(API_LINE, f'GITHUB_API = "{server.base}"\n'), encoding="utf-8")
        argv = [sys.executable, str(home / ".project_manager" / "tools" / "pm_config.py"), "manager"]
        procs = [subprocess.Popen(argv, cwd=home, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True, encoding="utf-8", errors="replace")
                 for _ in range(TOGETHER_RUNS)]
        outputs = [proc.communicate(timeout=TOGETHER_TIMEOUT_SECONDS) for proc in procs]
    for proc, (out, err) in zip(procs, outputs):
        assert (proc.returncode, err) == (0, ""), out
        assert out.startswith(f"관리자 창을 띄웠다: {TAG} ("), out
    assert server.body_requests() == [f"/store/{_asset_name()}"], server.requests
    downloaded = data_home / _asset_name()
    assert hashlib.sha256(downloaded.read_bytes()).digest() == hashlib.sha256(assets[_asset_name()]).digest()
    assert not downloaded.with_name(downloaded.name + ".partial").exists()
    assert len(fake.started_pids(data_home)) == TOGETHER_RUNS


# ── 받기 실패 (rc 1, 자리에 아무것도 놓지 않음) ────────────────────────────────


def _api(base: str) -> str:
    return f"{base}/repos/{fake.OWNER}/{fake.REPO_NAME}/releases/tags/{TAG}"


@fake_asset_os
def test_manager_stops_when_the_release_has_no_asset_for_this_os(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    every = (config_manager.LINUX_ASSET, *config_manager.EXECUTABLE_ASSETS.values())
    others = {name: b"asset" for name in every if name != _asset_name()}
    with _serve(monkeypatch, others):
        rc, lines = _run_manager(home, capsys)
    assert rc == 1
    assert lines == [f"[중단] {TAG} 릴리즈에 이 OS 의 관리자 자산 {_asset_name()} 이 없다 "
                     f"(있는 것: {', '.join(sorted(others))})."]
    assert not data_home.exists()


@fake_asset_os
def test_manager_stops_when_the_version_has_no_release(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    server = fake.FakeRelease("v0.0.0-other", _asset("ready"))
    monkeypatch.setattr(config_manager, "GITHUB_API", server.base)
    with server:
        rc, lines = _run_manager(home, capsys)
    assert rc == 1
    assert lines == [f"[중단] {fake.OWNER}/{fake.REPO_NAME} 에 {TAG} 릴리즈가 없다 ({_api(server.base)})."]


@fake_asset_os
@pytest.mark.parametrize("broken", ["cut", "bad_digest"])
def test_manager_keeps_nothing_in_place_when_the_download_differs_from_the_record(
        tmp_path, data_home, monkeypatch, capsys, broken):
    home = _home(tmp_path / "home", GITHUB_URL)
    assets = _asset("ready")
    data = assets[_asset_name()]
    with _serve(monkeypatch, assets, **{broken: frozenset(assets)}):
        rc, lines = _run_manager(home, capsys)
    got = len(data) // 2 if broken == "cut" else len(data)
    recorded = fake.sha256_digest(data + b"x") if broken == "bad_digest" else fake.sha256_digest(data)
    assert rc == 1
    assert lines[0].startswith(f"[중단] 받은 파일이 릴리즈 기록과 다르다: {_asset_name()} "
                               f"({got}/{len(data)}바이트, sha256:"), lines
    assert lines[0].endswith(f" / {recorded})")
    assert lines[1] == "  같은 명령을 다시 실행하라."
    assert not data_home.exists()                     # 받다 만 파일도 판 폴더도 만들지 않는다


def test_a_download_address_that_is_gone_leaves_nothing_in_place(tmp_path, monkeypatch):
    """릴리즈 기록에는 있는데 받기 주소가 404 면 [중단] 한 줄이고 자리(판 폴더 포함)에 아무것도 만들지 않는다."""
    name = config_manager.LINUX_ASSET
    final = tmp_path / "data" / TAG / name
    with _serve(monkeypatch, {name: b"bundle"}, gone=frozenset({name})) as server:
        with pytest.raises(config_manager.Stop) as stopped:
            config_manager.download(fake.OWNER, fake.REPO_NAME, TAG, name, final)
    source = f"{server.base}/{fake.OWNER}/{fake.REPO_NAME}/releases/download/{TAG}/{name}"
    assert (stopped.value.rc, stopped.value.lines) == (1, (f"[중단] 내려받지 못했다: {source} (404)",))
    assert not final.parent.exists()


@fake_asset_os
def test_manager_stops_when_the_network_refuses(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    with socket.socket() as probe:                      # 비어 있는 포트 하나 — 닫은 뒤 아무도 듣지 않는다
        probe.bind(("127.0.0.1", 0))
        base = f"http://127.0.0.1:{probe.getsockname()[1]}"
    monkeypatch.setattr(config_manager, "GITHUB_API", base)
    rc, lines = _run_manager(home, capsys)
    assert rc == 1
    assert lines[0].startswith(f"[중단] 내려받지 못했다: {_api(base)} (<urlopen error "), lines
    assert f"{errno.ECONNREFUSED}]" in lines[0]                 # [Errno 111] · [WinError 10061]
    assert lines[1] == "  네트워크를 확인한 뒤 같은 명령을 다시 실행하라."


class _StallingHandler(http.server.BaseHTTPRequestHandler):
    """본문을 절반 보낸 뒤 연결을 연 채로 버틴다."""

    body = b"0123456789" * 100

    def log_message(self, *args) -> None:
        return None

    def do_GET(self) -> None:
        self.send_response(200)
        self.send_header("Content-Length", str(len(self.body)))
        self.end_headers()
        self.wfile.write(self.body[:len(self.body) // 2])
        self.wfile.flush()
        time.sleep(STALL_HOLD_SECONDS)


def test_manager_stops_when_the_download_stalls(tmp_path, monkeypatch):
    """본문을 받다 시간 제한을 넘기면 traceback 이 아니라 받기 경계의 [중단] 두 줄이다 — 자리에는 놓지 않는다."""
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _StallingHandler)
    server.daemon_threads = True
    url = f"http://127.0.0.1:{server.server_address[1]}/store/{config_manager.LINUX_ASSET}"
    assets = {"assets": [{"name": config_manager.LINUX_ASSET, "size": len(_StallingHandler.body),
                          "digest": fake.sha256_digest(_StallingHandler.body), "browser_download_url": url}]}
    record = json.dumps(assets).encode("utf-8")
    real_fetch = config_manager.fetch

    def api_from_memory(address, sink):
        if address.startswith(config_manager.GITHUB_API):
            sink(record)                             # 릴리즈 기록은 메모리에서 주고 본문만 서버에서 받는다
            return True
        return real_fetch(address, sink)

    monkeypatch.setattr(config_manager, "fetch", api_from_memory)
    monkeypatch.setattr(config_manager, "REQUEST_TIMEOUT_SECONDS", STALL_TIMEOUT_SECONDS)
    final = tmp_path / "data" / config_manager.LINUX_ASSET
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with pytest.raises(config_manager.Stop) as stopped:
            config_manager.download(fake.OWNER, fake.REPO_NAME, TAG, config_manager.LINUX_ASSET, final)
    finally:
        server.shutdown()
        server.server_close()
    assert stopped.value.rc == 1
    assert stopped.value.lines == (f"[중단] 내려받지 못했다: {url} (timed out)",
                                   "  네트워크를 확인한 뒤 같은 명령을 다시 실행하라.")
    assert not final.parent.exists()


# ── 띄우기 결과 ────────────────────────────────────────────────────────────────


@fake_asset_os
def test_manager_passes_the_managers_rc_3_and_its_output_through(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    with _serve(monkeypatch, _asset("rc3")):
        rc, lines = _run_manager(home, capsys)
    assert rc == 3
    assert lines == list(fake.MISSING_LINES)


@fake_asset_os
def test_manager_reports_rc_1_when_the_manager_ends_with_rc_0_before_the_address(
        tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    with _serve(monkeypatch, _asset("early0")):
        rc, lines = _run_manager(home, capsys)
    assert rc == 1
    assert lines == [f"[중단] 관리자가 주소를 알리기 전에 끝났다 (rc 0, 기록 {data_home / config_manager.LOG_NAME})."]


@fake_asset_os
def test_manager_stops_when_no_address_comes_in_time(tmp_path, data_home, monkeypatch, capsys):
    home = _home(tmp_path / "home", GITHUB_URL)
    monkeypatch.setattr(config_manager, "WAIT_SECONDS", SHORT_WAIT_SECONDS)
    with _serve(monkeypatch, _asset("silent")):
        rc, lines = _run_manager(home, capsys)
    assert rc == 1
    assert lines == [f"[중단] {SHORT_WAIT_SECONDS}초 안에 관리자 주소가 나오지 않았다 "
                     f"(기록: {data_home / config_manager.LOG_NAME})."]


# ── Windows 띄우기 (Job 밖, WMI) ──────────────────────────────────────────────

WINDOWS_PROGRAM = "pm-manager-windows-x86_64.exe"
# "닫히면 모두 끝냄" Job(벗어남 불허)에 자기를 넣고 launch() 를 부른 뒤 끝나는 하네스 흉내. 끝나면 Job 손잡이가 닫혀
# Job 안에 남은 프로세스가 모두 끝난다(OpenCode 2.3 이 셸 도구 명령을 두는 모양).
CLOSING_JOB_HARNESS = """import ctypes, json, sys
from ctypes import wintypes
from pathlib import Path
sys.path.insert(0, sys.argv[1])
from pm_engine.cli import config_manager

class Basic(ctypes.Structure):
    _fields_ = [("a", ctypes.c_longlong), ("b", ctypes.c_longlong), ("LimitFlags", wintypes.DWORD),
                ("c", ctypes.c_size_t), ("d", ctypes.c_size_t), ("e", wintypes.DWORD), ("f", ctypes.c_size_t),
                ("g", wintypes.DWORD), ("h", wintypes.DWORD)]

class Extended(ctypes.Structure):
    _fields_ = [("Basic", Basic), ("Io", ctypes.c_ulonglong * 6), ("i", ctypes.c_size_t * 4)]

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
kernel32.CreateJobObjectW.restype = wintypes.HANDLE
kernel32.GetCurrentProcess.restype = wintypes.HANDLE
kernel32.SetInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD]
kernel32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
job = kernel32.CreateJobObjectW(None, None)
limits = Extended()
limits.Basic.LimitFlags = 0x2000          # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, 벗어남 불허
assert kernel32.SetInformationJobObject(job, 9, ctypes.byref(limits), ctypes.sizeof(limits))
assert kernel32.AssignProcessToJobObject(job, kernel32.GetCurrentProcess())
folder = Path(sys.argv[2])
print(json.dumps({"address": config_manager.launch(folder / sys.argv[3], folder / "manager.log")}))
"""


@pytest.fixture
def manager_folder(tmp_path):
    """판 폴더 하나 — 시험이 어디서 끝나든 그 폴더에서 띄운 가짜 관리자를 끝에 모두 멈춘다."""
    folder = tmp_path / "manager"
    folder.mkdir()
    yield folder
    fake.stop_windows_managers(folder)


def _windows_manager(folder: Path, mode: str) -> Path:
    """판 폴더에 가짜 관리자 실행 파일을 둔다(그 OS 의 자산 이름)."""
    program = folder / WINDOWS_PROGRAM
    program.write_bytes(_asset(mode)[WINDOWS_PROGRAM])
    return program


def _windows_started(folder: Path) -> dict:
    return fake.windows_starts(folder)[-1]


@pytest.mark.parametrize("folder_name", ["v1.9.0", "a b&c %USERNAME% 한글", "it's", "q\u2019s [x] (1)", "100% & ^!"])
def test_windows_start_script_keeps_user_paths_out_of_the_command_line(tmp_path, folder_name):
    """명령 줄은 cmd 와 감싸는 파이썬, 판 폴더 안의 두 이름뿐이고 폴더는 CurrentDirectory 작은따옴표 문자열로 넘어간다."""
    folder = tmp_path / folder_name
    cmd, python = "C:\\WINDOWS\\System32\\cmd.exe", "C:\\Program Files\\it's Python\\pythonw.exe"
    script = config_manager.windows_start_script(folder / WINDOWS_PROGRAM, folder / config_manager.LOG_NAME, cmd, python)
    wrapper = subprocess.list2cmdline([python, "-I", "-c", config_manager.WINDOWS_WRAPPER, WINDOWS_PROGRAM, "manager.log"])
    line = f'{cmd} /d /v:off /s /c "{wrapper}"'
    assert f"CommandLine = '{line.replace(chr(39), chr(39) * 2)}';" in script
    doubled = str(folder).replace("'", "''").replace("\u2019", "\u2019\u2019")
    assert f"CurrentDirectory = '{doubled}';" in script
    assert str(folder) not in line
    assert "@{CreateFlags = [uint32]16777228}" in script    # CREATE_BREAKAWAY_FROM_JOB | Detached_Process | Create_Suspended


@pytest.mark.parametrize("python", [r"C:\Users\R&D\AppData\Local\Programs\Python\Python312\pythonw.exe",
                                    r"C:\Users\a^b\AppData\Local\Programs\Python\Python312\pythonw.exe"])
def test_cmd_reads_an_interpreter_path_without_spaces_as_one_name(tmp_path, python):
    """공백 없는 인터프리터 경로의 & ^ 도 cmd 가 따옴표 안으로 읽는다(명령을 가르거나 글자를 지우지 않는다)."""
    folder = tmp_path / "v1.9.0"
    script = config_manager.windows_start_script(folder / WINDOWS_PROGRAM, folder / config_manager.LOG_NAME,
                                                 "C:\\WINDOWS\\System32\\cmd.exe", python)
    line = script.split("CommandLine = '", 1)[1].split("'; CurrentDirectory", 1)[0].replace("''", "'")
    payload = line.split(' /s /c "', 1)[1][:-1]            # cmd /s /c 가 바깥 따옴표 둘을 뗀 나머지
    outside = "".join(part for index, part in enumerate(payload.split('"')) if index % 2 == 0)
    assert not set(outside) & set("&^|<>"), payload
    assert payload.startswith(f'"{python}" -I -c "'), payload


# PowerShell 이 작은따옴표로 읽는 다섯 글자(' 와 유니코드 꼴 넷).
PS_QUOTE_FORMS = "'\u2018\u2019\u201a\u201b"


def _powershell_literal_at(script: str, head: str) -> tuple[str, str]:
    """head 뒤 작은따옴표 문자열을 PowerShell 규칙(작은따옴표 글자 둘 = 그 글자 하나)으로 읽어 (값, 닫은 뒤 글자)."""
    index, value = script.index(head) + len(head), []
    while script[index] not in PS_QUOTE_FORMS or script[index + 1] in PS_QUOTE_FORMS:
        if script[index] in PS_QUOTE_FORMS:
            index += 1
        value.append(script[index])
        index += 1
    return "".join(value), script[index + 1]


def test_powershell_reads_a_folder_with_every_single_quote_form_as_one_string(tmp_path):
    """판 폴더 이름의 작은따옴표 다섯 글자 모두 PowerShell 문자열을 닫지 않는다 — 뒤 글자가 스크립트로 읽히지 않는다."""
    folder = tmp_path / f"q{PS_QUOTE_FORMS}; Remove-Item x; '"
    script = config_manager.windows_start_script(folder / WINDOWS_PROGRAM, folder / config_manager.LOG_NAME,
                                                 "C:\\WINDOWS\\System32\\cmd.exe", "C:\\Python312\\pythonw.exe")
    assert _powershell_literal_at(script, "CurrentDirectory = '") == (str(folder), ";")


@windows_only
def test_windows_launch_survives_the_closing_harness_job(tmp_path, manager_folder):
    """하네스가 닫히면 모두 끝내는 Job 안에서 띄워도 하네스가 끝난 뒤 관리자가 살아 있다."""
    folder = manager_folder
    _windows_manager(folder, "ready")
    harness = tmp_path / "harness.py"
    harness.write_text(CLOSING_JOB_HARNESS, encoding="utf-8")
    tools = Path(config_manager.__file__).resolve().parents[2]
    proc = subprocess.run([sys.executable, str(harness), str(tools), str(folder), WINDOWS_PROGRAM],
                          stdin=subprocess.DEVNULL, capture_output=True, text=True, encoding="utf-8",
                          errors="replace", timeout=120)
    assert proc.returncode == 0, proc.stderr
    assert json.loads(proc.stdout) == {"address": fake.FAKE_ADDRESS}
    time.sleep(1.0)                                                  # Job 이 닫히고 남은 것이 끝날 시간
    assert fake.alive(_windows_started(folder)["pid"])


@windows_only
def test_windows_launch_returns_right_after_the_address_line(manager_folder):
    folder = manager_folder
    launcher = _windows_manager(folder, "ready")
    address = config_manager.launch(launcher, folder / config_manager.LOG_NAME)
    returned = time.time()
    started = _windows_started(folder)
    assert address == fake.FAKE_ADDRESS
    assert returned - started["printed"] < RETURN_SECONDS, returned - started["printed"]
    assert fake.alive(started["pid"])


@windows_only
def test_windows_launch_runs_again_while_the_first_manager_is_up(manager_folder):
    """관리자가 떠 있는 동안 같은 판으로 다시 띄워도 두 번째 관리자가 뜬다 — 감싸는 파이썬은 기록 파일을 쓰기 공유로 연다."""
    folder = manager_folder
    launcher = _windows_manager(folder, "ready")
    log = folder / config_manager.LOG_NAME
    for _ in range(2):
        assert config_manager.launch(launcher, log) == fake.FAKE_ADDRESS
    pids = [start["pid"] for start in fake.windows_starts(folder)]
    assert len(set(pids)) == 2
    assert all(fake.alive(pid) for pid in pids)


@windows_only
@pytest.mark.parametrize(("mode", "rc", "lines"), [
    ("rc3", 3, fake.MISSING_LINES),
    ("early0", 1, None),
])
def test_windows_launch_passes_the_end_before_the_address_through(manager_folder, mode, rc, lines):
    folder = manager_folder
    launcher = _windows_manager(folder, mode)
    log = folder / config_manager.LOG_NAME
    with pytest.raises(config_manager.Stop) as stopped:
        config_manager.launch(launcher, log)
    assert stopped.value.rc == rc
    assert stopped.value.lines == (lines or (f"[중단] 관리자가 주소를 알리기 전에 끝났다 (rc 0, 기록 {log}).",))


@windows_only
def test_windows_launch_keeps_the_rc_of_a_manager_that_ends_at_once(manager_folder):
    """손잡이를 열기 전에 끝날 만큼 짧은 실행도 그 rc 를 낸다 — cmd 를 멈춘 채 만들고 손잡이를 연 뒤 풀어 준다."""
    folder = manager_folder
    (folder / "exit3.cmd").write_text("@exit /b 3\n", encoding="utf-8", newline="\r\n")
    log = folder / config_manager.LOG_NAME
    with pytest.raises(config_manager.Stop) as stopped:
        config_manager.launch(folder / "exit3.cmd", log)
    assert (stopped.value.rc, stopped.value.lines) == (3, (f"[중단] 관리자가 rc 3 로 끝났다 (기록 {log}).",))


@windows_only
def test_windows_launch_shows_why_the_manager_could_not_start(manager_folder):
    """감싸는 파이썬이 관리자를 시작하지 못하면 그 오류가 기록에 남고 rc 1 로 그 줄들을 낸다."""
    folder = manager_folder
    with pytest.raises(config_manager.Stop) as stopped:
        config_manager.launch(folder / WINDOWS_PROGRAM, folder / config_manager.LOG_NAME)
    assert stopped.value.rc == 1
    assert stopped.value.lines[0] == "Traceback (most recent call last):"
    assert stopped.value.lines[-1].startswith("FileNotFoundError: [WinError 2]"), stopped.value.lines


@windows_only
def test_windows_launch_stops_when_no_address_comes_in_time(manager_folder, monkeypatch):
    folder = manager_folder
    launcher = _windows_manager(folder, "silent")
    monkeypatch.setattr(config_manager, "WAIT_SECONDS", SHORT_WAIT_SECONDS)
    log = folder / config_manager.LOG_NAME
    with pytest.raises(config_manager.Stop) as stopped:
        config_manager.launch(launcher, log)
    assert (stopped.value.rc, stopped.value.lines) == (
        1, (f"[중단] {SHORT_WAIT_SECONDS}초 안에 관리자 주소가 나오지 않았다 (기록: {log}).",))


@windows_only
def test_windows_launch_stops_without_falling_back_when_wmi_fails(manager_folder, monkeypatch):
    """WMI 로 만들지 못하면 [중단] 두 줄과 rc 1 이다 — 다른 방법으로 띄우지 않는다(가짜 관리자 기록이 없다)."""
    folder = manager_folder
    launcher = _windows_manager(folder, "ready")
    build = config_manager.windows_start_script
    monkeypatch.setattr(config_manager, "windows_start_script", lambda *args: build(*args).replace(
        "Invoke-CimMethod -ClassName", "Invoke-CimMethod -Namespace root/no-such-namespace -ClassName"))
    with pytest.raises(config_manager.Stop) as stopped:
        config_manager.launch(launcher, folder / config_manager.LOG_NAME)
    assert stopped.value.rc == 1
    assert stopped.value.lines[0].startswith(f"{config_manager.WINDOWS_START_FAILED} (PowerShell rc 1: "), stopped.value.lines
    assert not stopped.value.lines[0].endswith(" )."), stopped.value.lines      # 오류 첫 줄 끝 공백은 뗀다
    assert stopped.value.lines[1] == f"  받은 관리자 앱은 그대로 있다: {launcher} 을 탐색기나 터미널에서 직접 실행할 수 있다."
    time.sleep(1.0)
    assert fake.windows_starts(folder) == []


@windows_only
def test_windows_start_stops_when_powershell_does_not_finish(manager_folder, monkeypatch):
    """PowerShell(WMI 호출)이 상한 안에 끝나지 않으면 [중단] 두 줄과 rc 1 이다 — 끝없이 기다리지 않는다."""
    folder = manager_folder
    launcher = _windows_manager(folder, "ready")
    monkeypatch.setattr(config_manager, "windows_start_script", lambda *args: f"Start-Sleep -Seconds {HANGING_SECONDS}")
    monkeypatch.setattr(config_manager, "WINDOWS_START_SECONDS", SHORT_WAIT_SECONDS)
    started = time.monotonic()
    with pytest.raises(config_manager.Stop) as stopped:
        config_manager.launch(launcher, folder / config_manager.LOG_NAME)
    assert time.monotonic() - started < STOP_WITHIN_SECONDS
    assert stopped.value.rc == 1
    assert stopped.value.lines == (
        f"{config_manager.WINDOWS_START_FAILED} (PowerShell 이 {SHORT_WAIT_SECONDS}초 안에 끝나지 않았다).",
        f"  받은 관리자 앱은 그대로 있다: {launcher} 을 탐색기나 터미널에서 직접 실행할 수 있다.")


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


def _user_part_github_origin(case: Path):
    """사용자 이름 자리(토큰)가 든 GitHub https origin — 소유자·이름은 경로에서만 읽는다."""
    return str(_repo(case / "upstream", origin=f"https://{TOKEN}@github.com/{fake.OWNER}/{fake.REPO_NAME}.git")), None


@pytest.mark.parametrize("build", [_this_pm_home_shape, _relative_origin, _file_origin, _two_local_steps,
                                   _relative_upstream, _url_upstream, _user_part_github_origin])
def test_release_repo_follows_the_origin_chain_to_github(tmp_path, monkeypatch, build):
    _bound_the_chain(monkeypatch)
    upstream, _ = build(tmp_path)
    home = _home(tmp_path / "home", upstream)
    assert config_manager.release_repo(home) == (fake.OWNER, fake.REPO_NAME)


def _bound_the_chain(monkeypatch) -> list[Path]:
    """origin 읽기를 센다 — 허락한 횟수를 넘으면 사슬이 끝나지 않는 것이라 멈추지 않고 곧바로 실패한다."""
    read_paths: list[Path] = []
    derive = config_manager.upstream_git.derive_origin_url

    def counted(checkout, *args, **kwargs):
        read_paths.append(checkout)
        if len(read_paths) > CHAIN_READ_LIMIT:
            raise AssertionError("origin 사슬이 끝나지 않는다")
        return derive(checkout, *args, **kwargs)

    monkeypatch.setattr(config_manager.upstream_git, "derive_origin_url", counted)
    return read_paths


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
def test_release_repo_stops_with_the_set_first_line(tmp_path, monkeypatch, build):
    _bound_the_chain(monkeypatch)
    upstream, first_line = build(tmp_path)
    home = _home(tmp_path / "home", upstream)
    with pytest.raises(config_manager.Stop) as stopped:
        config_manager.release_repo(home)
    assert stopped.value.rc == 1
    assert stopped.value.lines == (first_line, config_manager.SHOW_HINT)


def test_release_repo_leaves_the_user_part_out_of_the_stop_line(tmp_path):
    """GitHub 아닌 주소의 사용자 이름 자리(토큰)는 멈춤 문구에 찍지 않는다 — 사슬 끝 주소와 URL upstream 값 모두."""
    gitlab = f"https://{TOKEN}@gitlab.com/example/project_manager.git"
    shared = _repo(tmp_path / "chain" / "shared.git", bare=True, origin=gitlab)
    upstream = _repo(tmp_path / "chain" / "upstream", origin=str(shared))
    for name, value, where in (
            ("chain-home", str(upstream),
             f"따라간 길: {upstream} → {shared} → https://gitlab.com/example/project_manager.git"),
            ("url-home", gitlab, "upstream=https://gitlab.com/example/project_manager.git")):
        with pytest.raises(config_manager.Stop) as stopped:
            config_manager.release_repo(_home(tmp_path / name, value))
        assert stopped.value.lines == (_unknown(f"GitHub 주소가 아니다 ({where})."), config_manager.SHOW_HINT)
        assert TOKEN not in "\n".join(stopped.value.lines)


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
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path / "100% local"))     # % 하나는 이름 꼴이 아니다
    assert config_manager.data_root("Windows") == tmp_path / "100% local" / "project_manager" / "manager"
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path / "local"))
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


@pytest.mark.parametrize("local", [r"C:\Users\%USERNAME%&echo pwned\AppData\Local",
                                   r"C:\Users\a%NO_SUCH_NAME%b\AppData\Local"])
def test_data_root_stops_when_localappdata_has_a_percent_name(monkeypatch, local):
    """%이름% 꼴이 든 자리의 Windows 관리자 실행 파일은 뜨지 못하고 자기를 끝없이 다시 띄운다 — 받기 전에 멈춘다."""
    monkeypatch.setenv("LOCALAPPDATA", local)
    with pytest.raises(config_manager.Stop) as stopped:
        config_manager.data_root("Windows")
    assert (stopped.value.rc, stopped.value.lines) == (1, (
        f"[중단] 관리자 앱을 둘 자리({local})에 %이름% 꼴이 있어 띄우지 않는다 "
        "(Windows 관리자 실행 파일은 그 꼴을 환경 변수 값으로 바꿔 읽어 뜨지 못한다).",))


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
