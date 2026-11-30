"""`pm-config manager` — 이 엔진 판의 관리자 앱을 GitHub 릴리즈에서 받아 띄운다 (층: cli).

하는 일(인자·플래그·설정 키·환경 변수 없음):
  1. OS·아키텍처로 자산 이름을 고른다(Linux 는 소스 묶음, Windows·macOS 는 실행 파일).
  2. 판은 이 엔진 사본의 `pm_engine.ENGINE_REV` 다.
  3. 릴리즈를 받을 저장소는 local.conf `upstream.path` 다. 로컬 저장소(경로·`file://`)면 origin 을 GitHub
     주소가 나올 때까지 따라간다(네트워크 없음).
  4. 자료 자리 `<자료 폴더>/project_manager/manager/<판>/` 에 그 판이 이미 있으면 받지 않는다.
  5. 받은 파일은 크기와 sha256 이 GitHub API 기록과 같을 때만 자리에 놓는다(`<이름>.partial` → 원자 교체).
  6. Linux 묶음은 시스템 `tar` 로 푼다(Python 3.11.2 의 `tarfile` 에는 `filter` 인자가 없다).
  7. 창 프로세스를 떼어 띄우고, 기록에 주소 줄이 나오거나 프로세스가 끝나면 곧바로 돌아온다.

종료 코드: 0 = 창을 띄움, 1 = 받기·확인·띄우기 실패(`[중단]` 첫 줄), 그 밖 = 관리자의 rc 그대로(3 = 설치하면
풀리는 부족). 지우는 코드가 없다(옛 판 폴더·`.partial`·풀기 폴더 포함).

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
TRAIL_JOIN = " → "
SHOW_HINT = ("  ./pm-config.sh upstream show 로 upstream 값을 확인하라. "
             "upstream 이나 그 origin 사슬이 GitHub 저장소에 닿아야 한다.")
UNKNOWN_REPO = "[중단] 릴리즈를 받을 GitHub 저장소를 알 수 없다: "
# 출력에 주소를 찍을 때 지우는 자리 — `://` 뒤 `@` 앞(사용자 이름·토큰).
URL_USER_PART = re.compile(r"(?<=://)[^/@]*@")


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
    """그 판 릴리즈의 자산 하나를 받아 크기·sha256 이 API 기록과 같을 때만 `final` 에 놓는다."""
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
    final.parent.mkdir(parents=True, exist_ok=True)
    partial = final.with_name(final.name + ".partial")
    digest = hashlib.sha256()
    size = 0
    with partial.open("wb") as out:
        def keep(chunk: bytes) -> None:
            nonlocal size
            digest.update(chunk)
            size += len(chunk)
            out.write(chunk)

        found = fetch(source, keep)
    if not found:
        raise Stop(1, f"[중단] 내려받지 못했다: {source} (404)")
    got = f"sha256:{digest.hexdigest()}"
    if size != asset["size"] or got != asset["digest"]:
        raise Stop(1, f"[중단] 받은 파일이 릴리즈 기록과 다르다: {name} "
                      f"({size}/{asset['size']}바이트, {got} / {asset['digest']})",
                   "  같은 명령을 다시 실행하라.")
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


def launch(argv: list[str], log_path: Path) -> str:
    """창 프로세스를 떼어 띄우고 주소를 돌려준다.

    표준 입력은 닫고 표준 출력·오류는 기록 파일로 돌린다(에이전트 셸 도구가 출력을 끝까지 읽어도 묶이지
    않는다). 주소 줄이 나오면 곧바로 돌아온다. 그 전에 프로세스가 끝나면 rc 0 이면 [중단] rc 1, 그 밖의
    rc 면 기록 줄을 그대로 싣고 그 rc 로 [중단] 한다.
    """
    with log_path.open("w", encoding="utf-8", newline="\n") as log:
        options: dict = {"stdin": subprocess.DEVNULL, "stdout": log, "stderr": subprocess.STDOUT}
        if os.name == "nt":
            options["creationflags"] = subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP
        else:
            options["start_new_session"] = True
        child = subprocess.Popen(argv, **options)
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


def cmd_manager(home: home_paths.Home, args: argparse.Namespace) -> int:
    """`manager` — 이 엔진 판의 관리자 앱을 받아(이미 있으면 그대로) 띄우고 결과 한 줄을 낸다."""
    system, machine = platform.system(), platform.machine()
    tag = pm_engine.ENGINE_REV
    try:
        name = asset_name(system, machine)
        tag_dir = data_root(system) / tag
        if not (tag_dir / (LINUX_TOP if system == "Linux" else name)).exists():
            owner, repo = release_repo(home)
            download(owner, repo, tag, name, tag_dir / name)
        program = prepare(system, tag_dir, name)
        log_path = tag_dir / LOG_NAME
        address = launch([str(program)], log_path)
    except Stop as stop:
        print("\n".join(stop.lines))
        return stop.rc
    print(f"관리자 창을 띄웠다: {tag} ({address}, 기록 {log_path})")
    return 0
