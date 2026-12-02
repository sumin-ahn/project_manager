"""가짜 GitHub 릴리즈 서버와 가짜 관리자 자산 — `pm-config manager` 시험들이 함께 쓴다 (T-1081).

서버는 시험 프로세스 안 스레드다(127.0.0.1 의 빈 포트). GitHub 과 같은 세 모양을 낸다:
  - API `GET /repos/<소유자>/<저장소>/releases/tags/<판>` → JSON(`assets[]` 의 name·size·digest·browser_download_url)
  - 받기 주소 `/<소유자>/<저장소>/releases/download/<판>/<이름>` → 302 로 본문 주소에 넘김
  - 본문 주소 `/store/<이름>` → 자산 바이트
받은 요청 경로를 `requests` 에 적는다. 끊김(`cut`)은 Content-Length 는 다 적고 본문은 절반만 보낸 뒤 연결을
닫고, digest 다름(`bad_digest`)은 API 기록의 sha256 을 틀리게 적고, 사라짐(`gone`)은 API 기록에는 두고 받기
주소를 404 로 낸다. 판이 다르면 404 다(릴리즈 없음).

가짜 관리자는 그 OS 의 자산 꼴이다. Linux 는 묶음(`pm-manager-linux-source.tar.gz`, 최상위
`pm-manager-linux-source/`) 안 `pm-manager.sh` 자리의 셸 스크립트, Windows 는 `pm-manager-windows-x86_64.exe`
자리의 실행 파일이다. Windows 가짜는 pip 가 콘솔 명령 .exe 를 만드는 꼴(pip 에 든 distlib 실행기 `t64.exe` +
`#!"<파이썬>"` 줄 + `__main__.py` 하나를 담은 zip)이라 실행기가 그 파이썬으로 자기 파일을 zip 앱으로 돌린다
(PyInstaller 빌드 없음). 엔진은 GitHub 주소를 상수 `GITHUB_API` 로만 고르므로, 시험은 그 값만 이 서버 주소로
바꾼다(같은 프로세스면 모듈 속성, PM 홈 사본이면 그 파일의 한 줄).
"""
from __future__ import annotations

import hashlib
import http.server
import io
import json
import os
import signal
import sys
import tarfile
import threading
import time
import zipfile
from pathlib import Path

OWNER = "example"
REPO_NAME = "project_manager"
# 가짜 관리자가 찍는 주소 — 연결할 일이 없는 자리(디스카드 포트)다.
FAKE_ADDRESS = "http://127.0.0.1:9/fake-manager"
STARTED_RECORD = "fake-manager-started.txt"
# 판정 때까지 살아 있어야 한다 — 라이브 시험의 하네스 시간 제한(600초)보다 길다.
FAKE_MANAGER_SECONDS = 900
LINUX_TOP = "pm-manager-linux-source"
LAUNCHER = "pm-manager.sh"
# 관리자의 rc 3(설치하면 풀리는 부족) 모양 — 두 OS 가짜가 같은 두 줄을 낸다.
MISSING_LINES = ("[중단] 창을 열 웹뷰가 없다 (PyGObject, WebKitGTK 4.1). 이 배포판에서는 다음 한 줄로 설치한다:",
                 "  sudo apt install -y python3-gi gir1.2-webkit2-4.1")
# Windows 가짜가 띄울 때·끝날 때 자기 기록 파일(`<pid>-<time_ns>.json`) 하나를 만드는 두 폴더와, 생기면 스스로
# 끝나는 파일. 프로세스마다 파일을 따로 만든다 — 공유 파일 덧붙이기는 Windows 에서 프로세스 사이 원자가 아니다.
# 기록은 임시 이름(`.json.tmp`)에 다 쓴 뒤 `.json` 이름으로 올린다 — 읽는 쪽이 쓰다 만 빈 파일을 보지 않는다.
WINDOWS_STARTED = "fake-manager-started"
WINDOWS_ENDED = "fake-manager-ended"
WINDOWS_STOP = "fake-manager-stop"
# 멈춤 파일을 만든 뒤 Windows 가짜가 모두 끝나기를 기다리는 상한.
STOP_WAIT_SECONDS = 10
STILL_ACTIVE = 259


def _launcher_script(body: str) -> str:
    return "#!/bin/sh\n" + body


def started_manager_script(ready_prefix: str, seconds: int = FAKE_MANAGER_SECONDS) -> str:
    """띄워질 때마다 기록 파일에 pid 한 줄을 더하고 주소 줄을 찍은 뒤 서 있는 가짜 관리자.

    `exec sleep` 이라 기록한 pid 가 서 있는 그 프로세스다."""
    return _launcher_script(
        'here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)\n'
        f'printf "%s\\n" "$$" >> "$here/{STARTED_RECORD}"\n'
        f'echo "{ready_prefix}{FAKE_ADDRESS}"\n'
        f"exec sleep {seconds}\n")


def missing_packages_script() -> str:
    """관리자의 rc 3(설치하면 풀리는 부족) 모양 — `[중단]` 줄과 설치 한 줄."""
    return _launcher_script("".join(f'echo "{line}"\n' for line in MISSING_LINES) + "exit 3\n")


def early_exit_script() -> str:
    """주소 줄 없이 rc 0 으로 끝나는 실행."""
    return _launcher_script('echo "hello"\nexit 0\n')


def silent_script(seconds: int) -> str:
    """주소 줄을 찍지 않고 서 있는 실행."""
    return _launcher_script(f"exec sleep {seconds}\n")


def linux_bundle(launcher: str) -> bytes:
    """최상위 `pm-manager-linux-source/` 아래 0755 `pm-manager.sh` 하나를 담은 tar.gz 바이트."""
    data = launcher.encode("utf-8")
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        folder = tarfile.TarInfo(LINUX_TOP)
        folder.type = tarfile.DIRTYPE
        folder.mode = 0o755
        archive.addfile(folder)
        member = tarfile.TarInfo(f"{LINUX_TOP}/{LAUNCHER}")
        member.size = len(data)
        member.mode = 0o755
        archive.addfile(member, io.BytesIO(data))
    return buffer.getvalue()


def sha256_digest(data: bytes) -> str:
    return "sha256:" + hashlib.sha256(data).hexdigest()


class FakeRelease:
    """판 하나의 릴리즈를 내는 서버. `with FakeRelease(...) as server:` 로 띄우고 닫는다."""

    def __init__(self, tag: str, assets: dict[str, bytes], *, owner: str = OWNER, repo: str = REPO_NAME,
                 cut: frozenset[str] = frozenset(), bad_digest: frozenset[str] = frozenset(),
                 gone: frozenset[str] = frozenset(), body_delay_seconds: float = 0) -> None:
        self.tag = tag
        self.assets = dict(assets)
        self.owner = owner
        self.repo = repo
        self.cut = cut
        self.bad_digest = bad_digest
        self.gone = gone
        self.body_delay_seconds = body_delay_seconds
        self.requests: list[str] = []
        self._server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), self._handler())
        self.base = f"http://127.0.0.1:{self._server.server_address[1]}"
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def __enter__(self) -> "FakeRelease":
        self._thread.start()
        return self

    def __exit__(self, *exc_info) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join()

    def api_requests(self) -> list[str]:
        return [path for path in self.requests if path.startswith("/repos/")]

    def body_requests(self) -> list[str]:
        return [path for path in self.requests if path.startswith("/store/")]

    def release_json(self) -> dict:
        assets = []
        for name, data in sorted(self.assets.items()):
            digest = sha256_digest(data + b"x") if name in self.bad_digest else sha256_digest(data)
            assets.append({
                "name": name, "size": len(data), "digest": digest,
                "browser_download_url": f"{self.base}/{self.owner}/{self.repo}/releases/download/{self.tag}/{name}"})
        return {"tag_name": self.tag, "assets": assets}

    def _handler(self):
        release = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args) -> None:
                return None

            def _send(self, code: int, body: bytes, *, length: int | None = None) -> None:
                self.send_response(code)
                self.send_header("Content-Length", str(len(body) if length is None else length))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:
                release.requests.append(self.path)
                api = f"/repos/{release.owner}/{release.repo}/releases/tags/"
                download = f"/{release.owner}/{release.repo}/releases/download/{release.tag}/"
                if self.path == api + release.tag:
                    self._send(200, json.dumps(release.release_json()).encode("utf-8"))
                elif (self.path.startswith(download) and self.path[len(download):] in release.assets
                      and self.path[len(download):] not in release.gone):
                    self.send_response(302)
                    self.send_header("Location", f"{release.base}/store/{self.path[len(download):]}")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                elif self.path.startswith("/store/") and self.path[len("/store/"):] in release.assets:
                    name = self.path[len("/store/"):]
                    data = release.assets[name]
                    time.sleep(release.body_delay_seconds)
                    self._send(200, data[:len(data) // 2] if name in release.cut else data, length=len(data))
                else:
                    self._send(404, b'{"message": "Not Found"}')

        return Handler


def started_record(tag_dir: Path) -> Path:
    return tag_dir / LINUX_TOP / STARTED_RECORD


def started_pids(tag_dir: Path) -> list[int]:
    """띄운 가짜 관리자들의 pid(띄운 차례) — Windows 는 판 폴더(실행 파일 자리)의 기록, Linux 는 묶음 폴더의 기록."""
    if os.name == "nt":
        return [start["pid"] for start in windows_starts(tag_dir)]
    record = started_record(tag_dir)
    if not record.is_file():
        return []
    return [int(line) for line in record.read_text(encoding="utf-8").split()]


def started_pid(tag_dir: Path) -> int | None:
    """마지막으로 띄운 가짜 관리자의 pid."""
    pids = started_pids(tag_dir)
    return pids[-1] if pids else None


def stop_started_manager(tag_dir: Path) -> None:
    """기록된 가짜 관리자를 모두 끝낸다 — 이미 사라진 프로세스면 ProcessLookupError 로 드러난다.

    끝낸 pid 는 기록에서 비운다(같은 폴더에서 다시 띄운 가짜만 다음 멈춤이 끝낸다). Windows 는 판 폴더의 Windows
    가짜를 모두 멈춘다(`stop_windows_managers`).
    """
    if os.name == "nt":
        stop_windows_managers(tag_dir)
        return
    for pid in started_pids(tag_dir):
        os.kill(pid, signal.SIGTERM)
    if started_record(tag_dir).is_file():
        started_record(tag_dir).write_text("", encoding="utf-8")


# ── Windows 가짜 관리자 (실행 파일) ───────────────────────────────────────────

WINDOWS_SCRIPT = """import json, os, sys, time
here = os.path.dirname(os.path.abspath(sys.argv[0]))
def say(text):
    sys.stdout.buffer.write((text + "\\n").encode("utf-8"))
    sys.stdout.buffer.flush()
def wait(seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end and not os.path.exists(os.path.join(here, {stop!r})):
        time.sleep(0.1)
mode, lines = {mode!r}, {lines!r}
def record(folder, entry):
    os.makedirs(os.path.join(here, folder), exist_ok=True)
    name = os.path.join(here, folder, str(os.getpid()) + "-" + str(time.time_ns()) + ".json")
    with open(name + ".tmp", "x", encoding="utf-8") as out:
        out.write(json.dumps(entry))
    os.replace(name + ".tmp", name)
if mode in ("ready", "silent"):
    record({started!r}, {{"pid": os.getpid(), "printed": time.time()}})
def ended():
    record({ended!r}, {{"pid": os.getpid(), "ended": time.time()}})
if mode == "ready":
    say({ready!r})
    wait({seconds})
    ended()
elif mode == "rc3":
    for line in lines:
        say(line)
    sys.exit(3)
elif mode == "early0":
    say("hello")
elif mode == "silent":
    wait({seconds})
    ended()
"""


def windows_manager(mode: str, ready_prefix: str, seconds: float = FAKE_MANAGER_SECONDS) -> bytes:
    """Windows 가짜 관리자 실행 파일의 바이트 — mode: ready(기록·주소 줄 뒤 서 있음), rc3, early0, silent.

    ready·silent 는 띄워질 때 기록 폴더(`WINDOWS_STARTED`)에 자기 파일 하나를 만들고 `seconds` 동안 서 있다가 끝난다.
    그 전에 같은 폴더에 `WINDOWS_STOP` 이 생기면 곧 끝난다. 끝날 때 끝 기록 폴더(`WINDOWS_ENDED`)에 자기 파일을 만든다.
    """
    script = WINDOWS_SCRIPT.format(mode=mode, lines=MISSING_LINES, stop=WINDOWS_STOP, started=WINDOWS_STARTED,
                                   ended=WINDOWS_ENDED, ready=f"{ready_prefix}{FAKE_ADDRESS}", seconds=seconds)
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as bundle:
        bundle.writestr("__main__.py", script)
    import pip  # 실행기 파일만 읽는다(pip 이 콘솔 명령을 만들 때 쓰는 그 파일)

    launcher = (Path(pip.__file__).parent / "_vendor" / "distlib" / "t64.exe").read_bytes()
    return launcher + f'#!"{sys.executable}"\n'.encode("utf-8") + archive.getvalue()


def _windows_records(folder: Path, key: str) -> list[dict]:
    """기록 폴더의 파일마다 한 기록 — `key` 시각 순. 폴더가 없으면 빈 목록."""
    if not folder.is_dir():
        return []
    entries = [json.loads(path.read_text(encoding="utf-8")) for path in folder.glob("*.json")]
    return sorted(entries, key=lambda entry: entry[key])


def windows_starts(folder: Path) -> list[dict]:
    """그 폴더의 Windows 가짜가 띄워질 때마다 남긴 기록(pid, 주소 줄을 찍은 시각) — 찍은 시각 순, 없으면 빈 목록."""
    return _windows_records(folder / WINDOWS_STARTED, "printed")


def alive(pid: int) -> bool:
    """그 pid 의 프로세스가 아직 도는가 — 읽기만 한다(Windows 의 `os.kill(pid, 0)` 은 프로세스를 끝낸다)."""
    if os.name != "nt":
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return False
        return True
    import ctypes
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel32.GetExitCodeProcess.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    handle = kernel32.OpenProcess(0x1000, False, pid)
    if not handle:
        return False
    code = wintypes.DWORD()
    kernel32.GetExitCodeProcess(handle, ctypes.byref(code))
    kernel32.CloseHandle(handle)
    return code.value == STILL_ACTIVE


def windows_ends(folder: Path) -> list[dict]:
    """그 폴더의 Windows 가짜가 끝날 때마다 남긴 기록(pid, 끝난 시각) — 끝난 시각 순, 없으면 빈 목록."""
    return _windows_records(folder / WINDOWS_ENDED, "ended")


def stop_windows_managers(folder: Path) -> None:
    """그 폴더의 Windows 가짜를 모두 멈춘다 — 멈춤 파일을 만들고 띄운 기록마다 끝 기록이 생기기를 기다린 뒤 그 파일을 치운다.

    pid 로 프로세스를 끝내지도, 살았는지 보지도 않는다(Windows 는 끝난 pid 를 곧 다시 쓴다 — 다시 받은 다른 프로세스를
    가짜로 셀 수 있다). 상한 안에 끝 기록이 다 생기지 않으면 AssertionError.
    """
    starts = windows_starts(folder)
    if len(windows_ends(folder)) >= len(starts):
        return
    stop = folder / WINDOWS_STOP
    stop.write_text("", encoding="utf-8")
    deadline = time.monotonic() + STOP_WAIT_SECONDS
    while len(windows_ends(folder)) < len(starts):
        if time.monotonic() > deadline:
            raise AssertionError(f"가짜 관리자 {len(starts)}개 가운데 {len(windows_ends(folder))}개만 "
                                 f"{STOP_WAIT_SECONDS}초 안에 끝났다: {[start['pid'] for start in starts]}")
        time.sleep(0.1)
    stop.unlink()
