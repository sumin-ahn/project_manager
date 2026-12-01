"""`pm-config manager` — 이 엔진 판의 관리자 앱을 GitHub 릴리즈에서 받아 띄운다 (층: cli).

하는 일(인자·플래그·설정 키·환경 변수 없음):
  1. OS·아키텍처로 자산 이름을 고른다(Linux 는 소스 묶음, Windows·macOS 는 실행 파일).
  2. 판은 이 엔진 사본의 `pm_engine.ENGINE_REV` 다.
  3. 릴리즈를 받을 저장소는 local.conf `upstream.path` 다. 로컬 저장소(경로·`file://`)면 origin 을 GitHub
     주소가 나올 때까지 따라간다(네트워크 없음).
  4. 자료 자리 `<자료 폴더>/project_manager/manager/<판>/` 에 그 판이 이미 있으면 받지 않는다.
  5. 받은 파일은 메모리에 받아 크기와 sha256 이 GitHub API 기록과 같을 때만 자리에 놓는다(`<이름>.partial` → 원자 교체).
     받기·확인이 실패하면 판 폴더와 받다 만 파일을 만들지 않는다(판 잠금 파일은 남는다).
  6. Linux 묶음은 시스템 `tar` 로 푼다(Python 3.11.2 의 `tarfile` 에는 `filter` 인자가 없다).
  7. 창 프로세스를 떼어 띄우고, 기록에 주소 줄이 나오거나 프로세스가 끝나면 곧바로 돌아온다. POSIX 는 새 세션,
     Windows 는 Job Object 밖에 있는 WMI 공급자가 만든다(하네스가 명령을 "닫히면 모두 끝냄" Job 안에서 돌린다).
  8. 같은 판의 4~7번은 판 폴더 옆 잠금 파일(`<판>.lock`) 안에서 한 실행씩 한다. 함께 부른 실행은 앞 실행이 띄우고
     주소를 읽을 때까지 기다린 뒤, 자리에 놓인 판을 받지 않고 띄운다.

종료 코드: 0 = 창을 띄움, 1 = 받기·확인·띄우기 실패(`[중단]` 첫 줄), 그 밖 = 관리자의 rc 그대로(3 = 설치하면
풀리는 부족). 지우는 코드가 없다(옛 판 폴더·풀기 폴더·판 잠금 파일 포함).

엔진은 `manager/` 를 import 하지 않는다(채택자 사본에 없다). 자산 이름과 주소 줄 머리는 여기 상수로 두고,
제품 시험이 `manager/build.py`·`manager/server.py` 의 값과 같음을 지킨다.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Callable
from pathlib import Path

import pm_engine
from pm_engine.domain import home as home_paths
from pm_engine.domain import upstream_rules
from pm_engine.infra import conf_store, fs, upstream_git

GITHUB_API = "https://api.github.com"
# `manager/server.py` 의 `URL_NOTICE_PREFIX` 와 같은 값(제품 시험이 지킨다).
READY_PREFIX = "관리자 주소: "
# `manager/smoke.py` 의 `SMOKE_TIMEOUT_SECONDS` 와 같은 뜻 — 창이 주소를 알릴 때까지 기다리는 상한.
WAIT_SECONDS = 60
POLL_SECONDS = 0.1
REQUEST_TIMEOUT_SECONDS = 30
DOWNLOAD_CHUNK_BYTES = 1 << 16
# `manager/build.py` 의 `asset_filename` 과 같은 값(제품 시험이 지킨다). 압축 파일 이름에서 `.tar.gz` 를 뗀
# 값이 묶음 최상위 폴더 이름이다.
LINUX_ASSET = "pm-manager-linux-source.tar.gz"
LINUX_TOP = "pm-manager-linux-source"
LINUX_LAUNCHER = "pm-manager.sh"
EXECUTABLE_ASSETS = {
    ("Windows", "x86_64"): "pm-manager-windows-x86_64.exe",
    ("Darwin", "arm64"): "pm-manager-macos-arm64",
}
ARCHITECTURES = {"x86_64": "x86_64", "AMD64": "x86_64", "amd64": "x86_64",
                 "arm64": "arm64", "aarch64": "arm64"}
# https 꼴은 사용자 이름 자리(`https://<이름>@github.com/…`, 토큰을 넣는 흔한 꼴)가 있어도 맞는다. 소유자·이름은
# 경로에서만 읽는다. `user:pass` 꼴은 그 앞에서 `upstream_git.derive_origin_url` 이 거부한다.
GITHUB_REPO = re.compile(r"^(?:https://(?:[^@/:]+@)?github\.com/|ssh://git@github\.com/|git@github\.com:)"
                         r"(?P<owner>[A-Za-z0-9_.-]+)/(?P<repo>[A-Za-z0-9_.-]+?)(?:\.git)?/?$")
LOG_NAME = "manager.log"
# Windows 관리자 실행 파일(PyInstaller 단일 파일)의 실행기는 자기 경로를 환경 변수로 자식에게 넘기고 되읽을 때 `%이름%` 을
# 그 변수 값으로 바꿔 읽는다(PyInstaller 6.22.3 부트로더 `pyi_getenv` 의 ExpandEnvironmentStringsW, 실측). 경로가
# 달라 보인 자식은 다시 실행기가 되어 자기를 또 띄우므로, 그 자리의 관리자는 주소를 내지 못하고 프로세스와 임시 폴더를
# 끝없이 늘린다. 그래서 자료 자리에 `%이름%` 꼴(두 % 사이에 한 글자 이상)이 있으면 받기 전에 멈춘다.
PERCENT_NAME = re.compile(r"%[^%]+%")
TRAIL_JOIN = " → "
SHOW_HINT = ("  ./pm-config.sh upstream show 로 upstream 값을 확인하라. "
             "upstream 이나 그 origin 사슬이 GitHub 저장소에 닿아야 한다.")
UNKNOWN_REPO = "[중단] 릴리즈를 받을 GitHub 저장소를 알 수 없다: "
# 출력에 주소를 찍을 때 지우는 자리 — `://` 뒤 `@` 앞(사용자 이름·토큰).
URL_USER_PART = re.compile(r"(?<=://)[^/@]*@")
# Windows 띄우기. 하네스가 명령을 "닫히면 모두 끝냄" Job Object 에 넣고 벗어남을 막으면(OpenCode 2.3 실측) 그 안에서
# 만든 프로세스는 떼어 띄워도(DETACHED_PROCESS, CREATE_BREAKAWAY_FROM_JOB) 하네스와 함께 끝난다. 그래서 Job 밖에 있는
# WMI 공급자가 cmd 를 만들고(Win32_Process.Create), cmd 가 감싸는 파이썬(이 엔진을 돌리는 인터프리터 옆 pythonw.exe)을
# 돌리고, 감싸는 파이썬이 판 폴더에서 관리자를 돌리며 출력을 기록 파일로 보낸다. 셋 모두 관리자의 rc 로 끝난다.
# cmd 를 거치는 까닭: WMI 는 앱 실행 별칭(Microsoft Store 판 Python 의 sys.executable)을 시작하지 못한다(반환값 8, 실측).
# cmd 는 멈춘 채 만들어 손잡이를 연 뒤 풀어 준다(손잡이를 열기 전에 끝나 종료 코드를 잃는 일이 없다). CreateFlags 는
# Win32_ProcessStartup 문서 값이다: CREATE_BREAKAWAY_FROM_JOB(공급자 호스트의 Job 에 묶이지 않음) | Detached_Process(콘솔
# 없음) | Create_Suspended.
WINDOWS_CREATE_FLAGS = 0x01000000 | 0x00000008 | 0x00000004
WINDOWS_START_FAILED = "[중단] 관리자를 하네스 밖에서 띄우지 못했다"
# WMI 로 cmd 를 만드는 PowerShell 호출의 상한 — WMI 서비스가 답하지 않아도 명령이 [중단] 으로 끝난다.
WINDOWS_START_SECONDS = 60
# 감싸는 파이썬이 돌리는 코드(-I: 작업 폴더와 PYTHON* 환경 변수를 읽지 않는다). 인자: 관리자 실행 파일 이름, 기록 파일 이름.
# 둘 다 판 폴더(작업 폴더) 안이고, 실행 파일은 `.\이름` 으로 부른다(검색 경로를 타지 않고 폴더 경로가 명령 줄에 들어가지
# 않는다). 기록 파일은 쓰기 공유로 열리고(관리자가 떠 있는 동안 다시 불러도 비울 수 있다) 감싸는 파이썬 자기 오류도 받는다.
# 관리자는 창 없는 콘솔로 돈다(cmd 와 pythonw 에는 콘솔이 없다).
WINDOWS_WRAPPER = ("import os, subprocess, sys; sys.stderr = log = open(sys.argv[2], 'w', encoding='utf-8'); "
                   "sys.exit(subprocess.call([os.path.join(os.curdir, sys.argv[1])], stdin=subprocess.DEVNULL, "
                   "stdout=log, stderr=subprocess.STDOUT, creationflags=subprocess.CREATE_NO_WINDOW))")
SYNCHRONIZE = 0x00100000
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
THREAD_SUSPEND_RESUME = 0x0002
TH32CS_SNAPTHREAD = 0x00000004
WAIT_TIMEOUT = 0x00000102
# PowerShell 은 작은따옴표 다섯 글자(' 와 유니코드 꼴 넷)를 모두 작은따옴표 문자열 경계로 읽는다.
PS_SINGLE_QUOTES = re.compile("['\u2018\u2019\u201a\u201b]")


class Stop(Exception):
    """사용자에게 알릴 중단 — 출력할 줄들과 rc."""

    def __init__(self, rc: int, *lines: str) -> None:
        super().__init__(lines[0])
        self.rc = rc
        self.lines = lines


def _local_repo(value: str, base: Path) -> Path | None:
    """origin(또는 upstream) 값이 로컬 저장소(경로·`file://`)면 그 절대경로, 원격 주소면 None.

    상대 경로는 `base`(그 값을 가진 저장소 폴더, upstream 이면 PM 홈) 기준으로 푼다(git 과 같다).
    """
    if value.startswith("file://"):
        return Path(urllib.request.url2pathname(urllib.parse.urlparse(value).path)).resolve()
    if upstream_rules.classify_upstream(value) == "path":
        return (base / Path(value).expanduser()).resolve()
    return None


def _shown(url: str) -> str:
    """출력에 찍을 주소 — `://` 뒤 `@` 앞 자리를 지운다."""
    return URL_USER_PART.sub("", url)


def _trail(paths: list[Path]) -> str:
    return TRAIL_JOIN.join(str(path) for path in paths)


def release_repo(home: home_paths.Home) -> tuple[str, str]:
    """upstream 값에서 릴리즈를 받을 GitHub 저장소 (소유자, 이름) 를 정한다 (네트워크 없음).

    upstream 이 로컬 저장소면 origin 을 GitHub 주소가 나올 때까지 따라간다. 같은 저장소를 두 번 지나기
    전에 끝난다. 끝 조건: origin 을 읽지 못함(없음·쓸 수 없는 주소), 지난 저장소로 되돌아옴, GitHub 아닌 주소.
    """
    value = conf_store.local_config(home).get("upstream.path", "").strip()
    if not value:
        raise Stop(1, "[중단] local.conf 에 upstream.path 가 없어 릴리즈를 받을 저장소를 알 수 없다.", SHOW_HINT)
    current = _local_repo(value, home.root)
    url = value
    trail: list[Path] = []
    while current is not None:
        trail.append(current)
        origin = upstream_git.derive_origin_url(current)
        if origin is None:
            raise Stop(1, f"{UNKNOWN_REPO}{current} 에 origin 이 없거나 쓸 수 없는 주소다 "
                          f"(따라간 길: {_trail(trail)}).", SHOW_HINT)
        url = origin
        current = _local_repo(url, current)
        if current is not None and current in trail:
            raise Stop(1, f"{UNKNOWN_REPO}origin 이 이미 지난 저장소로 되돌아온다 "
                          f"(따라간 길: {_trail([*trail, current])}).", SHOW_HINT)
    match = GITHUB_REPO.match(url)
    if match is None:
        where = f"따라간 길: {_trail(trail)}{TRAIL_JOIN}{_shown(url)}" if trail else f"upstream={_shown(url)}"
        raise Stop(1, f"{UNKNOWN_REPO}GitHub 주소가 아니다 ({where}).", SHOW_HINT)
    return match["owner"], match["repo"]


def asset_name(system: str, machine: str) -> str:
    """이 OS·아키텍처의 릴리즈 자산 이름 — 내지 않는 조합이면 [중단]."""
    if system == "Linux":
        return LINUX_ASSET
    name = EXECUTABLE_ASSETS.get((system, ARCHITECTURES.get(machine, machine)))
    if name is None:
        raise Stop(1, f"[중단] 이 OS·아키텍처({system} {machine})용 관리자 자산은 내지 않는다.")
    return name


def data_root(system: str) -> Path:
    """받은 관리자 앱을 두는 폴더(판 폴더의 부모)."""
    if system == "Windows":
        local = os.environ.get("LOCALAPPDATA", "")
        if not local:
            raise Stop(1, "[중단] LOCALAPPDATA 가 비어 관리자 앱을 둘 자리를 정하지 못했다.")
        if PERCENT_NAME.search(local):
            raise Stop(1, f"[중단] 관리자 앱을 둘 자리({local})에 %이름% 꼴이 있어 띄우지 않는다 "
                          "(Windows 관리자 실행 파일은 그 꼴을 환경 변수 값으로 바꿔 읽어 뜨지 못한다).")
        return Path(local) / "project_manager" / "manager"
    if system == "Darwin":
        return Path.home() / "Library" / "Application Support" / "project_manager" / "manager"
    configured = os.environ.get("XDG_DATA_HOME", "")
    base = Path(configured) if os.path.isabs(configured) else Path.home() / ".local" / "share"
    return base / "project_manager" / "manager"


def fetch(url: str, sink: Callable[[bytes], object]) -> bool:
    """받기 경계 — 응답을 열고 본문을 끝까지 `sink` 에 조각으로 넘긴 뒤 닫는다. 404 는 False.

    응답 열기와 본문 읽기가 같은 경계 안이다: `URLError`(`HTTPError` 포함)·`TimeoutError` 는 어느 쪽에서
    나도 [중단] 이다. 그 밖의 예외는 잡지 않는다.
    """
    try:
        with urllib.request.urlopen(url, timeout=REQUEST_TIMEOUT_SECONDS) as response:
            while chunk := response.read(DOWNLOAD_CHUNK_BYTES):
                sink(chunk)
    except urllib.error.HTTPError as exc:
        if exc.code == 404:
            return False
        raise Stop(1, f"[중단] 내려받지 못했다: {url} ({exc})") from exc
    except (urllib.error.URLError, TimeoutError) as exc:
        raise Stop(1, f"[중단] 내려받지 못했다: {url} ({exc})",
                   "  네트워크를 확인한 뒤 같은 명령을 다시 실행하라.") from exc
    return True


def download(owner: str, repo: str, tag: str, name: str, final: Path) -> None:
    """그 판 릴리즈의 자산 하나를 받아 크기·sha256 이 API 기록과 같을 때만 `final` 에 놓는다.

    본문은 메모리에 받는다 — 받기·확인이 실패하면 자리(판 폴더 포함)에 아무것도 만들지 않는다.
    """
    api = f"{GITHUB_API}/repos/{owner}/{repo}/releases/tags/{tag}"
    record = bytearray()
    if not fetch(api, record.extend):
        raise Stop(1, f"[중단] {owner}/{repo} 에 {tag} 릴리즈가 없다 ({api}).")
    assets = {asset["name"]: asset for asset in json.loads(bytes(record))["assets"]}
    if name not in assets:
        present = ", ".join(sorted(assets)) or "없음"
        raise Stop(1, f"[중단] {tag} 릴리즈에 이 OS 의 관리자 자산 {name} 이 없다 (있는 것: {present}).")
    asset = assets[name]
    source = asset["browser_download_url"]
    body = bytearray()
    if not fetch(source, body.extend):
        raise Stop(1, f"[중단] 내려받지 못했다: {source} (404)")
    got = f"sha256:{hashlib.sha256(body).hexdigest()}"
    if len(body) != asset["size"] or got != asset["digest"]:
        raise Stop(1, f"[중단] 받은 파일이 릴리즈 기록과 다르다: {name} "
                      f"({len(body)}/{asset['size']}바이트, {got} / {asset['digest']})",
                   "  같은 명령을 다시 실행하라.")
    final.parent.mkdir(parents=True, exist_ok=True)
    partial = final.with_name(final.name + ".partial")
    partial.write_bytes(body)
    fs.atomic_replace(partial, final)


def prepare(system: str, tag_dir: Path, name: str) -> Path:
    """받은 자산을 실행할 수 있게 하고 실행할 파일을 돌려준다."""
    if system == "Linux":
        launcher = tag_dir / LINUX_TOP / LINUX_LAUNCHER
        if not launcher.is_file():
            staging = tag_dir / ".extract"
            staging.mkdir(exist_ok=True)
            proc = subprocess.run(["tar", "-xzf", str(tag_dir / name), "-C", str(staging)],
                                  stdin=subprocess.DEVNULL, capture_output=True, text=True,
                                  encoding="utf-8", errors="replace")
            if proc.returncode != 0:
                raise Stop(1, f"[중단] 받은 묶음을 풀지 못했다 (tar rc {proc.returncode}): {proc.stderr.strip()}")
            fs.atomic_replace(staging / LINUX_TOP, tag_dir / LINUX_TOP)
        return launcher
    executable = tag_dir / name
    if system == "Darwin":
        executable.chmod(0o755)
    return executable


def _ps_literal(text: str) -> str:
    """PowerShell 작은따옴표 문자열 — 안의 작은따옴표 글자는 두 번 쓴다(그 밖의 글자는 그대로 읽힌다)."""
    return "'" + PS_SINGLE_QUOTES.sub(lambda match: match.group(0) * 2, text) + "'"


def windows_start_script(program: Path, log_path: Path, cmd: str, python: str) -> str:
    """PowerShell 5.1 스크립트 — WMI 로 cmd 를 Job 밖에서 멈춘 채 만들고 ReturnValue 와 ProcessId 를 한 줄씩 낸다.

    cmd 는 `/d`(AutoRun 안 읽음) `/v:off`(`!` 펼치지 않음) `/s /c "<감싸는 파이썬 명령 줄>"` 로 돈다. 관리자 실행 파일과
    기록 파일은 같은 판 폴더에 있고 이름만 넘기며, 폴더는 WMI 의 CurrentDirectory 로 넘긴다. PowerShell 문자열은 모두
    작은따옴표 글자다.
    """
    # 인터프리터 경로는 늘 큰따옴표로 묶는다 — list2cmdline 은 공백이 있을 때만 묶어, 공백 없는 경로의 & ^ 를 cmd 가
    # 명령 구분과 이스케이프로 읽는다(Windows 경로에는 큰따옴표 글자가 들 수 없다).
    wrapper = f'"{python}" ' + subprocess.list2cmdline(["-I", "-c", WINDOWS_WRAPPER, program.name, log_path.name])
    command_line = f'{cmd} /d /v:off /s /c "{wrapper}"'
    return ("$ErrorActionPreference = 'Stop'; "
            "$s = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property "
            f"@{{CreateFlags = [uint32]{WINDOWS_CREATE_FLAGS}}}; "
            "$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments "
            f"@{{CommandLine = {_ps_literal(command_line)}; CurrentDirectory = {_ps_literal(str(log_path.parent))}; "
            "ProcessStartupInformation = $s}; $r.ReturnValue; $r.ProcessId")


class _OutsideJobChild:
    """WMI 가 멈춘 채 만든 cmd — 손잡이를 연 뒤 첫 스레드를 풀어 준다. `poll()` 은 `Popen.poll()` 과 같은 뜻이다."""

    def __init__(self, pid: int) -> None:
        import ctypes
        from ctypes import wintypes

        class ThreadEntry(ctypes.Structure):  # THREADENTRY32 (읽지 않는 우선순위 두 칸은 묶었다)
            _fields_ = [("dwSize", wintypes.DWORD), ("cntUsage", wintypes.DWORD),
                        ("th32ThreadID", wintypes.DWORD), ("th32OwnerProcessID", wintypes.DWORD),
                        ("priorities", wintypes.LONG * 2), ("dwFlags", wintypes.DWORD)]

        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel32.OpenProcess.restype = wintypes.HANDLE
        kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        kernel32.OpenThread.restype = wintypes.HANDLE
        kernel32.OpenThread.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        kernel32.ResumeThread.restype = wintypes.DWORD
        kernel32.ResumeThread.argtypes = [wintypes.HANDLE]
        kernel32.CreateToolhelp32Snapshot.restype = wintypes.HANDLE
        kernel32.CreateToolhelp32Snapshot.argtypes = [wintypes.DWORD, wintypes.DWORD]
        kernel32.Thread32First.argtypes = [wintypes.HANDLE, ctypes.POINTER(ThreadEntry)]
        kernel32.Thread32Next.argtypes = [wintypes.HANDLE, ctypes.POINTER(ThreadEntry)]
        kernel32.WaitForSingleObject.restype = wintypes.DWORD
        kernel32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
        kernel32.GetExitCodeProcess.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
        kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
        self._ctypes, self._wintypes, self._kernel32 = ctypes, wintypes, kernel32
        self._handle = kernel32.OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
        if not self._handle:
            raise ctypes.WinError(ctypes.get_last_error())
        snapshot = kernel32.CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)
        if snapshot in (None, wintypes.HANDLE(-1).value):
            raise ctypes.WinError(ctypes.get_last_error())
        entry = ThreadEntry(dwSize=ctypes.sizeof(ThreadEntry))
        found = kernel32.Thread32First(snapshot, ctypes.byref(entry))
        while found:
            if entry.th32OwnerProcessID == pid:
                thread = kernel32.OpenThread(THREAD_SUSPEND_RESUME, False, entry.th32ThreadID)
                if not thread or kernel32.ResumeThread(thread) == 0xFFFFFFFF:
                    raise ctypes.WinError(ctypes.get_last_error())
                kernel32.CloseHandle(thread)
            found = kernel32.Thread32Next(snapshot, ctypes.byref(entry))
        kernel32.CloseHandle(snapshot)

    def poll(self) -> int | None:
        if self._kernel32.WaitForSingleObject(self._handle, 0) == WAIT_TIMEOUT:
            return None
        code = self._wintypes.DWORD()
        if not self._kernel32.GetExitCodeProcess(self._handle, self._ctypes.byref(code)):
            raise self._ctypes.WinError(self._ctypes.get_last_error())
        return code.value

    def close(self) -> None:
        self._kernel32.CloseHandle(self._handle)


def _start_outside_job(program: Path, log_path: Path) -> _OutsideJobChild:
    """Windows — WMI 로 Job 밖에서 관리자를 띄운다. 만들지 못하면 [중단] rc 1(옛 방식으로 되돌아가지 않는다)."""
    system32 = os.path.join(os.environ["SystemRoot"], "System32")
    pythonw = os.path.join(os.path.dirname(sys.executable), "pythonw.exe")
    script = windows_start_script(program, log_path, os.path.join(system32, "cmd.exe"), pythonw)
    kept = f"  받은 관리자 앱은 그대로 있다: {program} 을 탐색기나 터미널에서 직접 실행할 수 있다."
    try:
        proc = subprocess.run([os.path.join(system32, "WindowsPowerShell", "v1.0", "powershell.exe"), "-NoProfile",
                               "-NonInteractive", "-Command", script],
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, encoding="oem",
                              errors="replace", creationflags=subprocess.CREATE_NO_WINDOW,
                              timeout=WINDOWS_START_SECONDS)
    except subprocess.TimeoutExpired as exc:
        raise Stop(1, f"{WINDOWS_START_FAILED} (PowerShell 이 {WINDOWS_START_SECONDS}초 안에 끝나지 않았다).",
                   kept) from exc
    values = proc.stdout.split()
    if proc.returncode != 0 or len(values) != 2 or values[0] != "0":
        first_error = (proc.stderr.strip().splitlines() or [""])[0].strip()
        detail = (f"PowerShell rc {proc.returncode}: {first_error}"
                  if proc.returncode != 0 else f"Win32_Process.Create 반환값 {' '.join(values) or '없음'}")
        raise Stop(1, f"{WINDOWS_START_FAILED} ({detail}).", kept)
    return _OutsideJobChild(int(values[1]))


def launch(program: Path, log_path: Path) -> str:
    """창 프로세스를 떼어 띄우고 주소를 돌려준다.

    표준 입력은 닫고 표준 출력·오류는 기록 파일로 돌린다(에이전트 셸 도구가 출력을 끝까지 읽어도 묶이지
    않는다). POSIX 는 새 세션으로, Windows 는 Job 밖에서(WMI) 띄운다. 주소 줄이 나오면 곧바로 돌아온다. 그 전에
    프로세스가 끝나면 rc 0 이면 [중단] rc 1, 그 밖의 rc 면 기록 줄을 그대로 싣고 그 rc 로 [중단] 한다.
    """
    if os.name == "nt":
        # 지난 실행의 주소 줄을 읽지 않게 비운다(지우지 않는다). 감싸는 파이썬이 같은 이름으로 다시 연다.
        log_path.open("w", encoding="utf-8", newline="\n").close()
        child = _start_outside_job(program, log_path)
    else:
        with log_path.open("w", encoding="utf-8", newline="\n") as log:
            child = subprocess.Popen([str(program)], stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                                     start_new_session=True)
    try:
        deadline = time.monotonic() + WAIT_SECONDS
        while time.monotonic() < deadline:
            # 끝났는지를 먼저 본다 — 끝난 뒤 읽은 기록은 마지막 줄까지 다 있다(읽은 뒤 끝나면 줄을 잃는다).
            rc = child.poll()
            # 창 프로세스가 쓰고 있는 기록을 읽는다 — Windows 에서도 쓰기와 공존하는 공유 읽기다.
            lines = fs.read_text_shared(log_path, encoding="utf-8", errors="replace").splitlines()
            for line in lines:
                if line.startswith(READY_PREFIX):
                    return line[len(READY_PREFIX):]
            if rc == 0:
                raise Stop(1, f"[중단] 관리자가 주소를 알리기 전에 끝났다 (rc 0, 기록 {log_path}).")
            if rc is not None:
                raise Stop(rc, *(lines or [f"[중단] 관리자가 rc {rc} 로 끝났다 (기록 {log_path})."]))
            time.sleep(POLL_SECONDS)
        raise Stop(1, f"[중단] {WAIT_SECONDS}초 안에 관리자 주소가 나오지 않았다 (기록: {log_path}).")
    finally:
        if os.name == "nt":
            child.close()


def cmd_manager(home: home_paths.Home, args: argparse.Namespace) -> int:
    """`manager` — 이 엔진 판의 관리자 앱을 받아(이미 있으면 그대로) 띄우고 결과 한 줄을 낸다.

    같은 판의 받을지 판정·받기·풀기·띄우기·주소 읽기는 판 폴더 옆 잠금 파일(`<판>.lock`) 안에서 한 실행씩 한다.
    함께 부른 실행은 앞 실행이 띄우고 주소를 읽을 때까지 기다린 뒤, 자리에 놓인 판을 받지 않고 띄운다.
    """
    system, machine = platform.system(), platform.machine()
    tag = pm_engine.ENGINE_REV
    try:
        name = asset_name(system, machine)
        root = data_root(system)
        tag_dir = root / tag
        with fs.exclusive_file_lock(root / f"{tag}.lock"):
            if not (tag_dir / (LINUX_TOP if system == "Linux" else name)).exists():
                owner, repo = release_repo(home)
                download(owner, repo, tag, name, tag_dir / name)
            program = prepare(system, tag_dir, name)
            log_path = tag_dir / LOG_NAME
            address = launch(program, log_path)
    except Stop as stop:
        print("\n".join(stop.lines))
        return stop.rc
    print(f"관리자 창을 띄웠다: {tag} ({address}, 기록 {log_path})")
    return 0
