#!/usr/bin/env python3
"""v1.10.x 홈을 v2 로 올리는 다리 갱신기(v2.0.x 동안만 둔다, v2.1.0 에서 지운다).

v1.10.x 갱신기가 엔진 사본 자리(`.project_manager/tools/pm_update.py`)에 이 파일을 받아 완료 단계로 띄운다.
이 파일은 `.project_manager/bin/pm` 을 두고 `pm --home <홈> bridge` 를 부른 뒤 pm 의 종료 코드로 끝난다.
판단과 변환은 모두 pm 이 한다. 표준 라이브러리만 쓰고 홈의 `pm_engine` 을 부르지 않는다.
"""
import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
from pathlib import Path

RELEASE_BASE = "https://github.com/sumin-ahn/project_manager/releases"
RELEASE_VERSION = "v2.0.0"
BRIDGE_ARGS = ("bridge",)

HANDOFF_ENV = "PM_UPDATE_COMPLETION"
CAPTURE_ENV = "PM_CONSOLE_CAPTURE_ENCODING"
WINDOWS = sys.platform == "win32"
PM_NAME = "pm.exe" if WINDOWS else "pm"
LINUX_ASSET = "pm-x86_64-unknown-linux-musl"
WINDOWS_ASSET = "pm-x86_64-pc-windows-msvc.exe"
SUPPORTED_MACHINES = ("x86_64", "amd64")
SUMS_NAME = "SHA256SUMS"
VERSION_TIMEOUT_SECONDS = 15
EXIT_STOP = 1
EXIT_INTERRUPT = 130
SIGNAL_EXIT_BASE = 128
SHORT_COMMIT = 12
SHORT_SUM = 12
# curl 인자는 Rust `curl_argv` 와 같은 차례다(`-q` 가 맨 앞이어야 설정 파일을 읽지 않는다).
CURL_ARGS = (
    "-q", "--fail", "--location", "--silent", "--show-error", "--proto", "=https,file", "--proto-redir", "=https",
    "--connect-timeout", "30", "--speed-limit", "1024", "--speed-time", "60",
)
IDENTITY_PATTERN = re.compile(r"pm (v[0-9]+\.[0-9]+\.[0-9]+) \(([0-9a-f]{40})\)")
SUMS_LINE_PATTERN = re.compile(r"([0-9a-f]{64})(?:  | \*)(.+)")
CAPTURE_PATTERN = re.compile(r"([0-9]+):cp([0-9]+)")
DESCRIPTION = "v1.10.x 홈을 v2 로 올리는 다리 갱신기(v2.0.x 동안만 둔다)"


class Stop(Exception):
    """멈춤 갈래. 글은 `[중단]` 뒤에 나간다."""


class Staging:
    """`bin/` 아래 받는 중 파일. 새로 만든 것만 기억해 실패와 Ctrl+C 에서 지운다."""

    def __init__(self):
        self.created = []

    def reserve(self, path):
        try:
            with open(path, "xb"):
                pass
        except FileExistsError:
            raise Stop(f"받는 중 파일이 이미 있다: {path}") from None
        except OSError as error:
            raise Stop(f"받는 중 파일 만들기 하지 못했다: {path} ({error})") from None
        self.created.append(path)

    def cleanup(self):
        for path in self.created:
            path.unlink(missing_ok=True)


def parse_args(argv):
    parser = argparse.ArgumentParser(prog="pm_update.py", description=DESCRIPTION, allow_abbrev=False)
    parser.add_argument("--from", dest="source", metavar="경로", help="pm 을 빌드한 git checkout")
    parser.add_argument("--dry-run", action="store_true", help="받지도 쓰지도 않고 계획만 낸다")
    return parser.parse_args(argv)


def configure_output():
    """출력 인코딩을 스트림마다 맞추고 pm 에게 넘길 코드페이지 값(없으면 None)을 돌려준다."""
    capture = os.environ.get(CAPTURE_ENV) if WINDOWS else None
    matched = CAPTURE_PATTERN.fullmatch(capture) if capture else None
    captured = matched is not None and int(matched.group(1)) == os.getppid()
    for stream in (sys.stdout, sys.stderr):
        encoding = f"cp{matched.group(2)}" if captured and not stream.isatty() else "utf-8"
        stream.reconfigure(encoding=encoding, errors="replace")
    return f"{os.getpid()}:cp{matched.group(2)}" if captured else None


def read_handoff(home):
    """인계 값을 꺼내 원본(없으면 None)을 돌려준다. 환경에서는 지운다."""
    raw = os.environ.pop(HANDOFF_ENV, None)
    if raw is None:
        return None, False
    try:
        value = json.loads(raw)
    except ValueError as error:
        raise Stop(f"완료 단계 인계 값({HANDOFF_ENV})이 올바르지 않다: JSON 이 아니다 ({error})") from None
    if not isinstance(value, dict):
        raise Stop(f"완료 단계 인계 값({HANDOFF_ENV})이 올바르지 않다: JSON 객체가 아니다")
    paths = {}
    for key in ("dest", "source"):
        text = value.get(key)
        if not isinstance(text, str) or not os.path.isabs(text):
            raise Stop(f"완료 단계 인계 값({HANDOFF_ENV})이 올바르지 않다: {key} 가 절대경로 문자열이 아니다")
        paths[key] = Path(text)
    if paths["dest"].resolve() != home:
        raise Stop(f"완료 단계 인계 값의 대상({paths['dest']})이 이 갱신기의 위치({home})와 다르다")
    return paths["source"], True


def stays_in_home(home, path):
    """링크·접합점을 따라가도 홈 아래 같은 이름 자리인지."""
    expected = os.path.join(os.path.realpath(home), *path.relative_to(home).parts)
    return os.path.normcase(os.path.realpath(path)) == os.path.normcase(expected)


def check_places(home, bin_dir, pm_path):
    """실행 파일 자리가 홈 안의 폴더·일반 파일 꼴인지 읽기만 한다(링크·접합점이면 홈 밖으로 나간다)."""
    project_dir = home / ".project_manager"
    checks = (
        (project_dir, stays_in_home(home, project_dir) and project_dir.is_dir()),
        (bin_dir, not os.path.lexists(bin_dir) or (stays_in_home(home, bin_dir) and bin_dir.is_dir())),
        (pm_path, not os.path.lexists(pm_path) or (stays_in_home(home, pm_path) and pm_path.is_file())),
    )
    for path, safe in checks:
        if not safe:
            raise Stop(f"실행 파일 자리가 안전하지 않다(링크·폴더·일반 파일 아님): {path.relative_to(home).as_posix()}")


def probe_identity(exe):
    """`pm --version` 의 정체 줄을 읽는다. (판, 커밋) 또는 (None, 까닭)."""
    try:
        done = subprocess.run([str(exe), "--version"], capture_output=True, timeout=VERSION_TIMEOUT_SECONDS)
    except subprocess.TimeoutExpired:
        return None, f"{VERSION_TIMEOUT_SECONDS}초 안에 끝나지 않았다"
    except OSError as error:
        return None, str(error)
    if done.returncode != 0:
        return None, f"종료 코드 {done.returncode}"
    line = done.stdout.decode("utf-8", errors="replace")
    line = line.removesuffix("\n").removesuffix("\r") if line.endswith("\n") else line
    matched = IDENTITY_PATTERN.fullmatch(line)
    if matched is None:
        return None, "정체 줄 꼴이 아니다"
    return (matched.group(1), matched.group(2)), ""


def require_identity(exe):
    found, reason = probe_identity(exe)
    if found is None:
        raise Stop(f"받은 실행 파일의 판을 읽지 못했다: {exe} ({reason})")
    return found


def head_commit(source):
    try:
        done = subprocess.run(["git", "-C", str(source), "rev-parse", "HEAD"], capture_output=True, text=True)
    except OSError as error:
        raise Stop(f"git 띄우기 하지 못했다: {source} ({error})") from None
    if done.returncode != 0:
        reason = (done.stderr.strip().splitlines() or ["출력 없음"])[0]
        raise Stop(f"checkout HEAD 를 읽지 못했다: {source} ({reason})")
    return done.stdout.strip()


def release_asset():
    machine = platform.machine().lower()
    if sys.platform.startswith("linux") and machine in SUPPORTED_MACHINES:
        return LINUX_ASSET
    if WINDOWS and machine in SUPPORTED_MACHINES:
        return WINDOWS_ASSET
    raise Stop(f"이 OS·아키텍처({sys.platform} {platform.machine()})용 pm 은 릴리즈에 없다 — pm 을 빌드한 checkout 을 --from 으로 준다")


def plan_executable(source, bin_dir, pm_path, state):
    """실행 파일 원본을 정한다(원본 규칙 표). ("checkout", 빌드, 정체) / ("keep", 정체) / ("release", 자산)."""
    built = source / "target" / "release" / PM_NAME if source is not None else None
    if built is not None and built.is_file():
        state["checkout"] = source
        if not (source / ".git").exists():
            raise Stop(f"{source} 는 git checkout 이 아니다(.git 없음)")
        found = require_identity(built)
        head = head_commit(source)
        if found[1] != head:
            raise Stop(f"checkout HEAD({head[:SHORT_COMMIT]})와 빌드한 실행 파일({found[1][:SHORT_COMMIT]})이 다르다 — 다시 빌드한다")
        return ("checkout", built, found)
    if pm_path.is_file():
        current, _reason = probe_identity(pm_path)
        if current is not None and current[0] == RELEASE_VERSION:
            return ("keep", current)
    return ("release", release_asset())


def run_os(what, path, action):
    try:
        return action()
    except OSError as error:
        raise Stop(f"{what} 하지 못했다: {path} ({error})") from None


def stage_name(bin_dir, suffix=""):
    return bin_dir / f".pm-fetch-{os.getpid()}{suffix}{'.exe' if WINDOWS and not suffix else ''}"


def put_in_place(staged, pm_path):
    if not WINDOWS:
        run_os("실행 권한 주기", staged, lambda: os.chmod(staged, 0o755))
    run_os("바꾸기", pm_path, lambda: os.replace(staged, pm_path))


def copy_checkout(built, found, bin_dir, pm_path, staging):
    print(f"실행 파일 원본: {built} · {found[0]} ({found[1][:SHORT_COMMIT]})")
    run_os("폴더 만들기", bin_dir, lambda: bin_dir.mkdir(exist_ok=True))
    staged = stage_name(bin_dir)
    staging.reserve(staged)
    run_os("복사", staged, lambda: shutil.copyfile(built, staged))
    put_in_place(staged, pm_path)


def download(curl, url, target):
    done = run_os("curl 띄우기", curl, lambda: subprocess.run([curl, *CURL_ARGS, "--output", str(target), url], capture_output=True))
    if done.returncode != 0:
        first = (done.stderr.decode("utf-8", errors="replace").strip().splitlines() or ["출력 없음"])[0]
        raise Stop(f"받지 못했다: {url} (curl 종료 코드 {done.returncode}: {first})")


def sums_entry(text, asset, url):
    """`SHA256SUMS` 에서 자산의 sha256. Rust `sums_entry` 와 같은 꼴 규칙이다."""
    body = text.removesuffix("\n")
    found = []
    for number, raw in enumerate(body.split("\n"), start=1):
        matched = SUMS_LINE_PATTERN.fullmatch(raw.removesuffix("\r"))
        if matched is None:
            raise Stop(f"SHA256SUMS 꼴이 틀렸다({number}째 줄): {url}")
        if matched.group(2) == asset:
            found.append(matched.group(1))
    if len(found) != 1:
        raise Stop(f"SHA256SUMS 에 {asset} 줄이 하나가 아니다: {url}")
    return found[0]


def fetch_release(asset, bin_dir, pm_path, staging):
    base = f"{RELEASE_BASE}/download/{RELEASE_VERSION}"
    curl = shutil.which("curl")
    if curl is None:
        raise Stop(f"curl 을 찾지 못했다 — curl 을 설치하거나 {base}/{asset} 을 받아 {pm_path} 에 둔다")
    print(f"실행 파일 받기: {base}/{asset}")
    run_os("폴더 만들기", bin_dir, lambda: bin_dir.mkdir(exist_ok=True))
    sums, staged = stage_name(bin_dir, ".sums"), stage_name(bin_dir)
    staging.reserve(sums)
    staging.reserve(staged)
    sums_url = f"{base}/{SUMS_NAME}"
    download(curl, sums_url, sums)
    try:
        sums_text = sums.read_text(encoding="utf-8")
    except UnicodeDecodeError:
        raise Stop(f"SHA256SUMS 꼴이 틀렸다(1째 줄): {sums_url}") from None
    want = sums_entry(sums_text, asset, sums_url)
    download(curl, f"{base}/{asset}", staged)
    got = hashlib.sha256(staged.read_bytes()).hexdigest()
    if got != want:
        raise Stop(f"받은 {asset} 의 sha256({got})이 SHA256SUMS({want})와 다르다")
    if not WINDOWS:
        run_os("실행 권한 주기", staged, lambda: os.chmod(staged, 0o755))
    found = require_identity(staged)
    if found[0] != RELEASE_VERSION:
        raise Stop(f"받은 판({found[0]} ({found[1][:SHORT_COMMIT]}))이 요청한 판({RELEASE_VERSION})과 다르다")
    print(f"✓ 실행 파일 확인: {asset} sha256 {got[:SHORT_SUM]} · {found[0]} ({found[1][:SHORT_COMMIT]})")
    sums.unlink()
    put_in_place(staged, pm_path)


def print_dry_run(plan, pm_path, home):
    where = {"checkout": lambda: str(plan[1]), "keep": lambda: "그대로", "release": lambda: f"{RELEASE_BASE}/download/{RELEASE_VERSION}/{plan[1]}"}
    print(f"[dry-run] 실행 파일: {where[plan[0]]()}")
    print(f"[dry-run] 다리 명령: {pm_path} --home {home} {' '.join(BRIDGE_ARGS)} (바꾸지 않음)")
    print(f"[dry-run] 다리가 바꾸는 것은 릴리즈 안내에 있다: {RELEASE_BASE}/tag/{RELEASE_VERSION}")


def launch_bridge(pm_path, home, capture_value):
    """pm 의 다리 명령을 띄우고 끝날 때까지 기다린다. Ctrl+C 를 받아도 pm 이 끝날 때까지 기다린다."""
    env = dict(os.environ)
    if capture_value is not None:
        env[CAPTURE_ENV] = capture_value
    sys.stdout.flush()
    sys.stderr.flush()
    child = run_os("pm 띄우기", pm_path, lambda: subprocess.Popen([str(pm_path), "--home", str(home), *BRIDGE_ARGS], env=env))
    while True:
        try:
            code = child.wait()
            break
        except KeyboardInterrupt:
            continue
    return SIGNAL_EXIT_BASE - code if code < 0 else code


def bridge(args, home, state, capture_value):
    source, handed_off = read_handoff(home)
    if not handed_off and args.source:
        source = Path(args.source).resolve()
    print(f"v1.10 홈을 v2 로 올린다: {home}")
    bin_dir = home / ".project_manager" / "bin"
    pm_path = bin_dir / PM_NAME
    check_places(home, bin_dir, pm_path)
    plan = plan_executable(source, bin_dir, pm_path, state)
    if args.dry_run:
        print_dry_run(plan, pm_path, home)
        return 0
    staging = state["staging"]
    if plan[0] == "checkout":
        copy_checkout(plan[1], plan[2], bin_dir, pm_path, staging)
    elif plan[0] == "release":
        fetch_release(plan[1], bin_dir, pm_path, staging)
    else:
        print(f"실행 파일: {plan[1][0]} ({plan[1][1][:SHORT_COMMIT]}) (그대로)")
    return launch_bridge(pm_path, home, capture_value)


def stop_guides(home, state):
    rerun = ".\\pm-update.cmd" if WINDOWS else "./pm-update.sh"
    if state["checkout"] is not None:
        rerun += f" --from {state['checkout']}"
    stay = "git restore .project_manager/tools/pm_update.py"
    if os.path.lexists(home / ".project_manager" / "bin" / PM_NAME):
        stay += " 그리고 .project_manager/bin 폴더를 지운다"
    return f"  다시 돌리기: {rerun}\n  v1.10 에 머물기: {stay}"


def main(argv):
    capture_value = configure_output()
    args = parse_args(argv)
    home = Path(__file__).resolve().parents[2]
    state = {"checkout": None, "staging": Staging()}
    try:
        return bridge(args, home, state, capture_value)
    except Stop as stop:
        print(f"[중단] {stop}", file=sys.stderr)
        print(stop_guides(home, state), file=sys.stderr)
        return EXIT_STOP
    except KeyboardInterrupt:
        print("[중단] Ctrl+C 로 멈췄다", file=sys.stderr)
        return EXIT_INTERRUPT
    finally:
        state["staging"].cleanup()


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
