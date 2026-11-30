"""가짜 GitHub 릴리즈 서버와 가짜 관리자 자산 — `pm-config manager` 시험들이 함께 쓴다 (T-1081).

서버는 시험 프로세스 안 스레드다(127.0.0.1 의 빈 포트). GitHub 과 같은 세 모양을 낸다:
  - API `GET /repos/<소유자>/<저장소>/releases/tags/<판>` → JSON(`assets[]` 의 name·size·digest·browser_download_url)
  - 받기 주소 `/<소유자>/<저장소>/releases/download/<판>/<이름>` → 302 로 본문 주소에 넘김
  - 본문 주소 `/store/<이름>` → 자산 바이트
받은 요청 경로를 `requests` 에 적는다. 끊김(`cut`)은 Content-Length 는 다 적고 본문은 절반만 보낸 뒤 연결을
닫고, digest 다름(`bad_digest`)은 API 기록의 sha256 을 틀리게 적는다. 판이 다르면 404 다(릴리즈 없음).

가짜 관리자는 Linux 묶음(`pm-manager-linux-source.tar.gz`, 최상위 `pm-manager-linux-source/`) 안
`pm-manager.sh` 자리의 셸 스크립트다. 엔진은 GitHub 주소를 상수 `GITHUB_API` 로만 고르므로, 시험은 그 값만
이 서버 주소로 바꾼다(같은 프로세스면 모듈 속성, PM 홈 사본이면 그 파일의 한 줄).
"""
from __future__ import annotations

import hashlib
import http.server
import io
import json
import os
import signal
import tarfile
import threading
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


def _launcher_script(body: str) -> str:
    return "#!/bin/sh\n" + body


def started_manager_script(ready_prefix: str, seconds: int = FAKE_MANAGER_SECONDS) -> str:
    """기록 파일(pid·인자·작업 폴더)을 쓰고 주소 줄을 찍은 뒤 서 있는 가짜 관리자.

    `exec sleep` 이라 기록한 pid 가 서 있는 그 프로세스다."""
    return _launcher_script(
        'here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)\n'
        f'printf "%s\\n%s\\n%s\\n" "$$" "$*" "$(pwd)" > "$here/{STARTED_RECORD}"\n'
        f'echo "{ready_prefix}{FAKE_ADDRESS}"\n'
        f"exec sleep {seconds}\n")


def missing_packages_script() -> str:
    """관리자의 rc 3(설치하면 풀리는 부족) 모양 — `[중단]` 줄과 설치 한 줄."""
    return _launcher_script(
        'echo "[중단] 창을 열 웹뷰가 없다 (PyGObject, WebKitGTK 4.1). 이 배포판에서는 다음 한 줄로 설치한다:"\n'
        'echo "  sudo apt install -y python3-gi gir1.2-webkit2-4.1"\n'
        "exit 3\n")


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
                 cut: frozenset[str] = frozenset(), bad_digest: frozenset[str] = frozenset()) -> None:
        self.tag = tag
        self.assets = dict(assets)
        self.owner = owner
        self.repo = repo
        self.cut = cut
        self.bad_digest = bad_digest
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
                elif self.path.startswith(download) and self.path[len(download):] in release.assets:
                    self.send_response(302)
                    self.send_header("Location", f"{release.base}/store/{self.path[len(download):]}")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                elif self.path.startswith("/store/") and self.path[len("/store/"):] in release.assets:
                    name = self.path[len("/store/"):]
                    data = release.assets[name]
                    self._send(200, data[:len(data) // 2] if name in release.cut else data, length=len(data))
                else:
                    self._send(404, b'{"message": "Not Found"}')

        return Handler


def started_record(tag_dir: Path) -> Path:
    return tag_dir / LINUX_TOP / STARTED_RECORD


def started_pid(tag_dir: Path) -> int | None:
    record = started_record(tag_dir)
    if not record.is_file():
        return None
    return int(record.read_text(encoding="utf-8").splitlines()[0])


def stop_started_manager(tag_dir: Path) -> None:
    """기록 파일이 있으면 그 가짜 관리자를 끝낸다 — 이미 사라진 프로세스면 ProcessLookupError 로 드러난다."""
    pid = started_pid(tag_dir)
    if pid is not None:
        os.kill(pid, signal.SIGTERM)
