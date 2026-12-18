"""관리자 화면(Rust) 빌드와 브라우저 시험.

사용 (저장소 뿌리에서):
    python3 tools/uidev/ui.py build          화면 산출물을 manager-rs/target/ui-dist/ 에 만든다
    python3 tools/uidev/ui.py browser-test   wasm 시험을 화면 없는 Firefox 에서 돌린다
    python3 tools/uidev/ui.py window-smoke   관리자 창 실행 파일(dist 빌드)의 창 확인을 가상 화면(xvfb-run)에서 돌린다(Linux)

빌드 도구(wasm-bindgen, wasm-opt, Tailwind 독립 실행 파일)는 처음 실행 때 아래 표(TOOLS)의 판을 GitHub 릴리즈에서
받아 sha256 을 확인한 뒤 manager-rs/target/uidev-tools/<도구>-<판>/ 에 둔다. 표에 없는 플랫폼이거나 체크섬이 다르면
그 자리에서 실패한다(다른 판이나 PATH 의 같은 이름 도구로 넘어가지 않는다). 어느 단계든 실패하면 종료 코드 1 이다.
"""
import argparse
import hashlib
import os
import platform
import re
import shutil
import signal
import subprocess
import sys
import tarfile
import time
import urllib.request
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
WORKSPACE = REPO_ROOT / "manager-rs"
TARGET = WORKSPACE / "target"
TOOLS_DIR = TARGET / "uidev-tools"
DIST = TARGET / "ui-dist"
UI_CRATE = WORKSPACE / "crates" / "pm-manager-ui"
UI_PACKAGE = "pm-manager-ui"
WASM_TARGET = "wasm32-unknown-unknown"
WASM_NAME = "pm_manager_ui"
TAILWIND_CONFIG = UI_CRATE / "tailwind.config.js"
GLOBAL_CSS = UI_CRATE / "global.css"
ICON = REPO_ROOT / "manager" / "assets" / "icon.svg"
DOWNLOAD_TIMEOUT_SECONDS = 120
DOWNLOAD_CHUNK_BYTES = 1 << 20
EXECUTABLE_MODE = 0o755
# 하위 프로세스에 물려주지 않는 환경 변수. PC 마다 달라 결과를 바꾸는 것만 다룬다: 출력 해석(인코딩), cargo 의
# 빌드 폴더·대상·플래그·컴파일러·프로필, wasm-bindgen 의 출력 설정, Tailwind 가 읽는 CSS 대상 브라우저(browserslist).
# RUSTUP_*·CARGO_HOME·PATH·HOME 처럼 도구가 돌기 위해 필요한 것은 그대로 둔다.
DROPPED_NAMES = ("PYTHONIOENCODING", "PYTHONLEGACYWINDOWSSTDIO", "RUSTFLAGS", "RUSTC", "RUSTC_WRAPPER",
                 "RUSTC_WORKSPACE_WRAPPER")
DROPPED_PREFIXES = ("CARGO_TARGET_", "CARGO_BUILD_", "CARGO_PROFILE_", "WASM_BINDGEN_", "BROWSERSLIST")
# 장치가 정하는 cargo 환경: 빌드 폴더(산출물을 읽는 자리와 같게)와 rustc 플래그 없음(빈 값은 RUSTFLAGS 와
# cargo 설정 파일의 rustflags 보다 앞선다).
BUILD_VARIABLES = {"CARGO_TARGET_DIR": str(TARGET), "CARGO_ENCODED_RUSTFLAGS": ""}
# 브라우저 시험에서 더 지우는 변수: 창(화면), 실행기의 대화형 모드·서버 주소(WASM_BINDGEN_ 은 위에서 지운다),
# GECKODRIVER 밖의 driver 선택(경로·원격 주소·인자). driver 는 GECKODRIVER, 없으면 PATH 의 geckodriver 다.
DISPLAY_VARIABLES = ("DISPLAY", "WAYLAND_DISPLAY", "NO_HEADLESS")
DRIVER_SUFFIXES = ("DRIVER", "DRIVER_REMOTE", "DRIVER_ARGS")
KEPT_DRIVER = "GECKODRIVER"
TEST_RUNNER_VARIABLE = "CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER"
# 시험 실행기(wasm-bindgen-test-runner)가 브라우저 시험 전부에 거는 시간 상한(초). 실행기 기본값은 20초이고 이 변수로만
# 바뀐다. 사용자 환경의 같은 변수는 위 WASM_BINDGEN_ 지우기로 빠지고 이 값만 넘긴다. 시험 87개가 6.8초(CPU 하나로
# 묶으면 10.6초) 걸리는 데 여유를 둔 값이다.
TEST_TIMEOUT_VARIABLE = "WASM_BINDGEN_TEST_TIMEOUT"
TEST_TIMEOUT_SECONDS = 120
# 시험 실행기 요약 줄. 통과한 시험이 0개면 실패로 본다.
TEST_RESULT = re.compile(r"test result: ok\. (\d+) passed")
# 묶음이 아닌 내려받기(실행 파일 하나)의 꺼낼 파일 자리.
WHOLE_FILE = ""
# 창 확인 장치: 관리자 실행 파일의 dist 빌드를 처음부터 만든 실행 환경(임시 HOME·XDG·런타임 폴더, 화면·D-Bus·하네스 변수 없음)과
# 가상 화면(xvfb-run -a)에서 `--smoke` 로 돌리고, 출력·남긴 파일·끝난 뒤 세션에 남은 프로세스를 본다. 사용자 화면에 닿는 길이 없다.
MANAGER_PACKAGE = "pm-manager"
MANAGER_PROFILE = "dist"
MANAGER_EXECUTABLE = TARGET / MANAGER_PROFILE / "pm-manager"
WINDOW_SMOKE_DIR = TARGET / "window-smoke"
VIRTUAL_DISPLAY_RUNNER = "xvfb-run"
RUNTIME_MODE = 0o700
WINDOW_SMOKE_TIMEOUT_SECONDS = 120
SESSION_EMPTY_WAIT_SECONDS = 5
SESSION_POLL_SECONDS = 0.1
ADDRESS_LINE = re.compile(r"관리자 주소: http://127\.0\.0\.1:(\d+)")
SMOKE_OK_LINE = "smoke ok — 화면 로드 · 등록 프로젝트 0개"
WEB_PROCESS_LEFT = "WebProcess didn't exit"
WEBVIEW_FOLDER = ("project_manager", "manager", "webview")
# /proc/<pid>/stat 의 이름 칸(괄호) 뒤 칸들 가운데 세션 번호의 자리(state ppid pgrp session).
STAT_SESSION_FIELD = 3

# (platform.system(), platform.machine()) -> (도구, 판, 주소, sha256, {묶음 안 경로: 둘 이름}).
TOOLS = {
    ("Linux", "x86_64"): (
        ("wasm-bindgen", "0.2.130",
         "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/0.2.130/"
         "wasm-bindgen-0.2.130-x86_64-unknown-linux-musl.tar.gz",
         "9687f3bb551b9f66f37ed32a40d7913a00f7962db653054e56857bc306c3227f",
         {"wasm-bindgen-0.2.130-x86_64-unknown-linux-musl/wasm-bindgen": "wasm-bindgen",
          "wasm-bindgen-0.2.130-x86_64-unknown-linux-musl/wasm-bindgen-test-runner": "wasm-bindgen-test-runner"}),
        ("binaryen", "version_133",
         "https://github.com/WebAssembly/binaryen/releases/download/version_133/"
         "binaryen-version_133-x86_64-linux.tar.gz",
         "2dc9c7813f5375db93d96ead4b78222fcc3e2677bbb832297af4797782a37489",
         {"binaryen-version_133/bin/wasm-opt": "wasm-opt"}),
        ("tailwindcss", "v3.4.19",
         "https://github.com/tailwindlabs/tailwindcss/releases/download/v3.4.19/tailwindcss-linux-x64",
         "4af3198c015616ea7d6617974ec3d70d987ecc00c1ca8463b0a30fd65cc7c06e",
         {WHOLE_FILE: "tailwindcss"}),
    ),
}


def use_utf8_console() -> None:
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")


def log(message: str) -> None:
    print(f"[uidev] {message}", flush=True)


def without_variables(environment: dict[str, str], names: tuple[str, ...],
                      prefixes: tuple[str, ...] = ()) -> dict[str, str]:
    """이름이 `names` 에 있거나 `prefixes` 로 시작하는 변수를 뺀 환경."""
    return {name: value for name, value in environment.items()
            if name not in names and not name.startswith(prefixes)}


def child_environment() -> dict[str, str]:
    environment = without_variables(dict(os.environ), DROPPED_NAMES, DROPPED_PREFIXES)
    environment.update(BUILD_VARIABLES)
    return environment


def download(url: str, destination: Path) -> str:
    """주소의 파일을 받아 두고 sha256 을 돌려준다."""
    digest = hashlib.sha256()
    with urllib.request.urlopen(url, timeout=DOWNLOAD_TIMEOUT_SECONDS) as response, destination.open("wb") as out:
        while chunk := response.read(DOWNLOAD_CHUNK_BYTES):
            digest.update(chunk)
            out.write(chunk)
    return digest.hexdigest()


def fetch_tool(name: str, version: str, url: str, sha256: str, members: dict[str, str]) -> Path:
    """도구 자리에 꺼낼 파일이 모두 있으면 그대로 쓰고, 없으면 받아 확인한 뒤 꺼낸다."""
    folder = TOOLS_DIR / f"{name}-{version}"
    if all((folder / out).is_file() for out in members.values()):
        return folder
    started = time.monotonic()
    staging = TOOLS_DIR / f".{name}-{version}.part"
    if staging.exists():
        shutil.rmtree(staging)
    staging.mkdir(parents=True)
    archive_file = staging / "download"
    digest = download(url, archive_file)
    if digest != sha256:
        raise RuntimeError(f"{name} {version} 체크섬이 다르다: 기대 {sha256}, 받은 {digest} ({url})")
    if list(members) == [WHOLE_FILE]:
        archive_file.rename(staging / members[WHOLE_FILE])
    else:
        with tarfile.open(archive_file, "r:gz") as archive:
            for member, out in members.items():
                source = archive.extractfile(member)
                if source is None:
                    raise RuntimeError(f"{name} {version} 묶음의 {member} 가 파일이 아니다")
                (staging / out).write_bytes(source.read())
        archive_file.unlink()
    for out in members.values():
        (staging / out).chmod(EXECUTABLE_MODE)
    if folder.exists():
        shutil.rmtree(folder)
    staging.rename(folder)
    log(f"{name} {version} 받음 ({time.monotonic() - started:.1f}초)")
    return folder


def tools() -> dict[str, Path]:
    """표의 도구를 모두 준비하고 실행 파일 이름 -> 경로를 돌려준다."""
    key = (platform.system(), platform.machine())
    if key not in TOOLS:
        raise RuntimeError(f"이 플랫폼의 빌드 도구 표가 없다: {key}")
    paths = {}
    for name, version, url, sha256, members in TOOLS[key]:
        folder = fetch_tool(name, version, url, sha256, members)
        for out in members.values():
            paths[out] = folder / out
    return paths


def run(argv: list, cwd: Path, environment: dict[str, str]) -> None:
    started = time.monotonic()
    subprocess.run([str(part) for part in argv], cwd=cwd, env=environment, check=True, stdin=subprocess.DEVNULL)
    log(f"{Path(str(argv[0])).name} {argv[1]}: {time.monotonic() - started:.1f}초")


def relative_to_repository(path: Path) -> str:
    return path.relative_to(REPO_ROOT).as_posix()


def build() -> None:
    """화면 산출물을 화면 산출물 폴더에 새로 만든다(그 폴더는 매번 지우고 다시 만든다)."""
    paths = tools()
    environment = child_environment()
    run(["cargo", "build", "--release", "--locked", "--target", WASM_TARGET, "-p", UI_PACKAGE], WORKSPACE, environment)
    if DIST.exists():
        shutil.rmtree(DIST)
    DIST.mkdir(parents=True)
    wasm = TARGET / WASM_TARGET / "release" / f"{WASM_NAME}.wasm"
    run([paths["wasm-bindgen"], "--target", "web", "--no-typescript", "--out-dir", DIST, wasm], WORKSPACE, environment)
    bindgen_wasm = DIST / f"{WASM_NAME}_bg.wasm"
    run([paths["wasm-opt"], "-Oz", "--enable-bulk-memory", "--enable-nontrapping-float-to-int",
         "-o", bindgen_wasm, bindgen_wasm], WORKSPACE, environment)
    shutil.copyfile(UI_CRATE / "index.html", DIST / "index.html")
    shutil.copyfile(ICON, DIST / "icon.svg")
    run([paths["tailwindcss"], "-c", TAILWIND_CONFIG,
         "-i", GLOBAL_CSS, "-o", DIST / "style.css", "--minify"], REPO_ROOT, environment)
    files = [path for path in DIST.rglob("*") if path.is_file()]
    total = sum(path.stat().st_size for path in files)
    print(f"화면 산출물: {relative_to_repository(DIST)} (파일 {len(files)}개, {total} 바이트)", flush=True)


def run_tests(argv: list, cwd: Path, environment: dict[str, str]) -> None:
    """시험 명령을 돌려 출력을 그대로 보이고, 실패하거나 통과한 시험이 0개면 예외로 끝난다."""
    started = time.monotonic()
    completed = subprocess.run([str(part) for part in argv], cwd=cwd, env=environment, stdin=subprocess.DEVNULL,
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8")
    sys.stdout.write(completed.stdout)
    sys.stdout.flush()
    completed.check_returncode()
    passed = sum(int(count) for count in TEST_RESULT.findall(completed.stdout))
    if passed == 0:
        raise RuntimeError("브라우저 시험이 하나도 돌지 않았다(통과 0개)")
    log(f"{Path(str(argv[0])).name} {argv[1]}: 통과 {passed}개, {time.monotonic() - started:.1f}초")


def browser_test() -> None:
    """wasm 시험(tests/browser.rs)을 화면 없는 Firefox 에서 돌린다. driver 는 실행기가 GECKODRIVER 나 PATH 에서 찾는다.
    시험 전부의 시간 상한은 장치가 정한다(TEST_TIMEOUT_SECONDS)."""
    paths = tools()
    environment = {name: value for name, value in without_variables(child_environment(), DISPLAY_VARIABLES).items()
                   if name == KEPT_DRIVER or not name.endswith(DRIVER_SUFFIXES)}
    environment[TEST_RUNNER_VARIABLE] = str(paths["wasm-bindgen-test-runner"])
    environment[TEST_TIMEOUT_VARIABLE] = str(TEST_TIMEOUT_SECONDS)
    run_tests(["cargo", "test", "--locked", "--target", WASM_TARGET, "-p", UI_PACKAGE, "--test", "browser"],
              WORKSPACE, environment)


def session_processes(session: int) -> list[int]:
    """그 세션 번호에 든 프로세스(이미 끝나 읽지 못하는 것은 빠진다)."""
    members = []
    for stat in Path("/proc").glob("[0-9]*/stat"):
        try:
            text = stat.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue  # 훑는 동안 끝난 프로세스다.
        fields = text[text.rindex(")") + 2:].split()
        if int(fields[STAT_SESSION_FIELD]) == session:
            members.append(int(stat.parent.name))
    return members


def end_session(session: int) -> list[int]:
    """세션이 빌 때까지 기다리고(상한 SESSION_EMPTY_WAIT_SECONDS), 남은 프로세스는 끊는다. 기다린 끝에 남았던 pid 를 돌려준다."""
    deadline = time.monotonic() + SESSION_EMPTY_WAIT_SECONDS
    while (left := session_processes(session)) and time.monotonic() < deadline:
        time.sleep(SESSION_POLL_SECONDS)
    for pid in left:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    return left


def window_smoke_environment(home: Path, runtime: Path, scratch: Path) -> dict[str, str]:
    """창 확인 실행 환경을 처음부터 만든다 — 화면(DISPLAY·WAYLAND_DISPLAY·XAUTHORITY), D-Bus, GDK·GTK, 하네스·PM_·GIT_ 변수를
    넘기지 않고, Wayland 기본 소켓을 찾는 런타임 폴더는 빈 임시 폴더다."""
    return {"PATH": os.environ.get("PATH", ""), "LANG": "C.UTF-8", "HOME": str(home),
            "XDG_CONFIG_HOME": str(home / "config"), "XDG_CACHE_HOME": str(home / "cache"),
            "XDG_DATA_HOME": str(home / "data"), "XDG_RUNTIME_DIR": str(runtime), "TMPDIR": str(scratch)}


def window_smoke_problems(rc: int, stdout: str, stderr: str, registry: Path, data_home: Path) -> list[str]:
    lines = stdout.splitlines()
    problems = []
    if rc != 0:
        problems.append(f"종료 코드 {rc}")
    address = ADDRESS_LINE.fullmatch(lines[0]) if lines else None
    if address is None or not 1 <= int(address.group(1)) <= 65535:
        problems.append("표준 출력 첫 줄이 주소 줄이 아니다")
    if not any(line.startswith(SMOKE_OK_LINE) for line in lines):
        problems.append(f"'{SMOKE_OK_LINE}' 줄이 없다")
    if WEB_PROCESS_LEFT in stdout or WEB_PROCESS_LEFT in stderr:
        problems.append(f"'{WEB_PROCESS_LEFT}' 줄이 있다(웹 프로세스를 끝내지 않았다)")
    if registry.exists():
        problems.append(f"등록부가 생겼다: {registry}")
    if not data_home.joinpath(*WEBVIEW_FOLDER).is_dir():
        problems.append("웹뷰 자료 폴더가 없다")
    if (data_home / "applications").exists():
        problems.append("데스크톱 등록 파일 폴더가 생겼다(창 확인은 등록하지 않는다)")
    return problems


def window_smoke() -> int:
    """관리자 창 실행 파일의 창 확인을 가상 화면에서 돌린다. 통과면 0, 아니면 출력 전체를 싣고 1."""
    if shutil.which(VIRTUAL_DISPLAY_RUNNER) is None:
        log(f"{VIRTUAL_DISPLAY_RUNNER} 이 없다 (Debian 계열: sudo apt-get install -y xvfb)")
        return 1
    run(["cargo", "build", "--locked", "--profile", MANAGER_PROFILE, "-p", MANAGER_PACKAGE], WORKSPACE, child_environment())
    if WINDOW_SMOKE_DIR.exists():
        shutil.rmtree(WINDOW_SMOKE_DIR)
    home, runtime, scratch = WINDOW_SMOKE_DIR / "home", WINDOW_SMOKE_DIR / "runtime", WINDOW_SMOKE_DIR / "tmp"
    for folder in (home, runtime, scratch):
        folder.mkdir(parents=True)
    runtime.chmod(RUNTIME_MODE)
    registry = scratch / "projects.json"
    environment = window_smoke_environment(home, runtime, scratch)
    started = time.monotonic()
    process = subprocess.Popen([VIRTUAL_DISPLAY_RUNNER, "-a", str(MANAGER_EXECUTABLE), "--smoke", "--registry", str(registry)],
                               cwd=scratch, env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, start_new_session=True)
    try:
        out, err = process.communicate(timeout=WINDOW_SMOKE_TIMEOUT_SECONDS)
        timed_out = False
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        out, err = process.communicate()
        timed_out = True
    stdout, stderr = out.decode("utf-8", errors="replace"), err.decode("utf-8", errors="replace")
    left = end_session(process.pid)
    problems = window_smoke_problems(process.returncode, stdout, stderr, registry, Path(environment["XDG_DATA_HOME"]))
    if timed_out:
        problems.insert(0, f"{WINDOW_SMOKE_TIMEOUT_SECONDS}초 안에 끝나지 않아 세션을 끊었다")
    if left:
        problems.append(f"끝난 뒤 {SESSION_EMPTY_WAIT_SECONDS}초 안에 세션이 비지 않았다(남은 pid {left})")
    if problems:
        log("창 확인 실패: " + "; ".join(problems))
        sys.stdout.write(f"--- 표준 출력\n{stdout}--- 표준 오류\n{stderr}")
        sys.stdout.flush()
        return 1
    ok_line = next(line for line in stdout.splitlines() if line.startswith(SMOKE_OK_LINE))
    log(f"창 확인 통과: {ok_line} ({time.monotonic() - started:.1f}초)")
    return 0


COMMANDS = {"build": build, "browser-test": browser_test, "window-smoke": window_smoke}


def main(argv: list[str]) -> int:
    use_utf8_console()
    parser = argparse.ArgumentParser(description="관리자 화면(Rust) 빌드·브라우저 시험과 관리자 창 확인")
    parser.add_argument("command", choices=sorted(COMMANDS))
    arguments = parser.parse_args(argv)
    return COMMANDS[arguments.command]() or 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
