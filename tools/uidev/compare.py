"""React 화면과 Rust 화면의 구조 비교 (전환 기간 전용, 로컬에서만 돌린다).

사용 (저장소 뿌리에서):
    python3 tools/uidev/compare.py [--work <없는 폴더>] [--chrome <Chrome 실행 파일>]

1. 화면 빌드 명령(ui.py build)과 같은 일을 먼저 한다.
2. 작업 폴더에 시험 홈 둘(두 판 대조 장치의 생성 홈 A, B. A 에는 아이들·readonly 슬롯을 더한다)과 그 둘만 적힌
   등록부를 만든다.
3. React 화면: manager/ui 와 manager/assets 의 추적 파일을 작업 폴더로 복사해 npm ci, npm run build.
4. 각본(scenarios/*.json)마다, 화면마다 serve.py 로 Python 뒤쪽을 띄우고 node/dump.mjs 로 각본대로 눌러 구조를
   뽑은 뒤 서버를 끈다.
5. 단계마다 data-testid 요소(태그·data-dot·글, 시각 가림)와 탭 상태, 화면이 보낸 /api 호출(이름·인자·손님)의
   집합을 비교한다.

마지막 줄은 `구조 비교 결과: 같음` 또는 `구조 비교 결과: 다름` 이다. 종료 코드 0 은 모든 각본·단계·호출이 같을
때뿐이다. 0 이고 --work 가 없으면 작업 폴더를 지우고, 그 밖에는 남긴다(다름이면 경로를 표준 오류에 적는다).
창을 띄우지 않고(headless) 작업 폴더 안의 임시 프로필·npm 캐시·등록부만 쓴다.
"""
import argparse
import json
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

UIDEV = Path(__file__).resolve().parent
REPO_ROOT = UIDEV.parents[1]
SCENARIOS = UIDEV / "scenarios"
NODE_SOURCES = UIDEV / "node"
NODE_FILES = ("package.json", "package-lock.json", "dump.mjs")
DEFAULT_CHROME = "/usr/bin/google-chrome"
NPM_FLAGS = ("--no-audit", "--no-fund", "--no-update-notifier")
# 하위 프로세스에 물려주지 않는 인코딩 환경 변수.
ENCODING_VARIABLES = ("PYTHONIOENCODING", "PYTHONLEGACYWINDOWSSTDIO")
# 시각 글(브라우저 로케일 두 꼴)은 실행마다 달라 가린다.
CLOCK = re.compile(r"\d{1,2}시 \d{1,2}분 \d{1,2}초|\d{1,2}:\d{2}:\d{2}")
CLOCK_MASK = "<시각>"
SERVER_STOP_TIMEOUT_SECONDS = 30
SCREENS = ("react", "rust")

sys.path.insert(0, str(REPO_ROOT / "tools" / "twoway"))
import twoway  # noqa: E402
import ui  # noqa: E402


def use_utf8_console() -> None:
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")


def log(message: str) -> None:
    print(f"[compare] {message}", flush=True)


def child_environment(work: Path) -> dict[str, str]:
    """두 판 대조 장치의 격리 환경(작업 폴더 안 git 설정·XDG_CONFIG_HOME·가짜 하네스)에서 인코딩 변수를 뺀 것."""
    environment = twoway.isolated_environment(work)
    for name in ENCODING_VARIABLES:
        environment.pop(name, None)
    return environment


def timed(label: str, argv: list, cwd: Path, environment: dict[str, str]) -> None:
    started = time.monotonic()
    subprocess.run([str(part) for part in argv], cwd=cwd, env=environment, check=True, stdin=subprocess.DEVNULL,
                   stdout=subprocess.DEVNULL)
    log(f"{label}: {time.monotonic() - started:.1f}초")


def make_homes(work: Path, environment: dict[str, str]) -> Path:
    """시험 홈 A·B 와 그 둘만 적힌 등록부를 만들고 등록부 경로를 돌려준다."""
    started = time.monotonic()
    home_a, _ = twoway.make_home_a(work, environment)
    home_b, _ = twoway.make_home_b(work, environment)
    # 공용 탭에 설 슬롯 둘(아이들, readonly)을 A 에 더한다 — 점 세 색과 공용 탭 행이 비교에 들어온다.
    config = [sys.executable, twoway.engine_tool(home_a, "pm_config.py")]
    twoway.run_checked([*config, "worktree", "add", "code", "--user-ack", "code"], home_a, environment)
    twoway.run_checked([*config, "worktree", "add", "code", "--readonly", "--user-ack", "code"], home_a, environment)
    registry = work / "registry" / "projects.json"
    registry.parent.mkdir()
    registry.write_text(json.dumps([str(home_a), str(home_b)]), encoding="utf-8")
    log(f"시험 홈 A, B: {time.monotonic() - started:.1f}초")
    return registry


def build_react(work: Path, environment: dict[str, str]) -> Path:
    """React 화면을 저장소 밖 복사본에서 만든다(manager/ 아래에 파일을 만들지 않는다)."""
    root = work / "react"
    listed = subprocess.run(["git", "ls-files", "-z", "manager/ui", "manager/assets"], cwd=REPO_ROOT, check=True,
                            capture_output=True, encoding="utf-8", stdin=subprocess.DEVNULL).stdout
    for relative in filter(None, listed.split("\0")):
        target = root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(REPO_ROOT / relative, target)
    ui_root = root / "manager" / "ui"
    npm_environment = dict(environment, npm_config_cache=str(work / "npm-cache"))
    timed("React npm ci", ["npm", "ci", *NPM_FLAGS], ui_root, npm_environment)
    timed("React npm run build", ["npm", "run", "build"], ui_root, npm_environment)
    return ui_root / "dist"


def install_dump(work: Path, environment: dict[str, str]) -> Path:
    node = work / "node"
    node.mkdir()
    for name in NODE_FILES:
        shutil.copyfile(NODE_SOURCES / name, node / name)
    timed("구조 뽑기 npm ci", ["npm", "ci", *NPM_FLAGS], node,
          dict(environment, npm_config_cache=str(work / "npm-cache")))
    return node


def server_url(server: subprocess.Popen) -> str:
    line = server.stdout.readline().strip()
    prefix, separator, url = line.partition(": ")
    if not separator or not url.startswith("http://"):
        raise RuntimeError(f"serve.py 첫 줄이 주소가 아니다: {line!r}")
    return url


def dump(scenario: Path, screen: str, dist: Path, registry: Path, node: Path, chrome: str, work: Path,
         environment: dict[str, str]) -> dict:
    """화면 하나를 띄워 각본대로 구조를 뽑는다. 서버는 끝날 때 늘 끈다."""
    profile = work / f"profile-{screen}"
    if profile.exists():
        shutil.rmtree(profile)
    out = work / f"dump-{scenario.stem}-{screen}.json"
    server = subprocess.Popen(
        [sys.executable, str(UIDEV / "serve.py"), "--dist", str(dist), "--registry", str(registry)],
        cwd=work, env=environment, stdout=subprocess.PIPE, encoding="utf-8", stdin=subprocess.DEVNULL)
    try:
        url = server_url(server)
        started = time.monotonic()
        subprocess.run(["node", str(node / "dump.mjs"), url, str(out), chrome, str(profile), str(scenario)],
                       cwd=node, env=environment, check=True, stdin=subprocess.DEVNULL)
        log(f"{scenario.stem} {screen} 구조 뽑기: {time.monotonic() - started:.1f}초")
    finally:
        server.terminate()
        server.wait(timeout=SERVER_STOP_TIMEOUT_SECONDS)
        server.stdout.close()
    return json.loads(out.read_text(encoding="utf-8"))


def normalized(elements: list) -> list:
    return [(element["testid"], element["tag"], element["dot"], CLOCK.sub(CLOCK_MASK, element["text"]))
            for element in elements]


def distinct_calls(document: dict, skipped: set) -> list:
    """서로 다른 호출 (이름, 인자 JSON, 손님). 주기 조회가 뽑는 동안 몇 번 도는지는 시각에 달려 집합으로 본다."""
    return sorted({(call["name"], json.dumps(call["args"], ensure_ascii=False), call["client"])
                   for call in document["calls"] if call["name"] not in skipped})


def compare(react: dict, rust: dict, scenario: dict) -> bool:
    same = True
    for base, other in zip(react["stages"], rust["stages"], strict=True):
        left, right = normalized(base["elements"]), normalized(other["elements"])
        elements_same, tabs_same = left == right, base["tabs"] == other["tabs"]
        log(f"[{base['name']}] 요소 React {len(left)}개, Rust {len(right)}개, 요소 같음={elements_same}, "
            f"탭 상태 같음={tabs_same}")
        if not elements_same:
            same = False
            for item in left:
                if item not in right:
                    log(f"  React 에만: {item}")
            for item in right:
                if item not in left:
                    log(f"  Rust 에만: {item}")
            if sorted(left) == sorted(right):
                log("  요소는 같고 순서가 다르다")
        if not tabs_same:
            same = False
            log(f"  React 탭: {base['tabs']}")
            log(f"  Rust 탭: {other['tabs']}")
    skipped = set(scenario["calls_out_of_scope"])
    react_calls, rust_calls = distinct_calls(react, skipped), distinct_calls(rust, skipped)
    log(f"서로 다른 호출 React {len(react_calls)}가지, Rust {len(rust_calls)}가지 "
        f"(전체 React {len(react['calls'])}건, Rust {len(rust['calls'])}건)")
    for call in react_calls:
        log(f"  호출: {call}")
    if react_calls != rust_calls:
        same = False
        log(f"  React 에만: {sorted(set(react_calls) - set(rust_calls))}")
        log(f"  Rust 에만: {sorted(set(rust_calls) - set(react_calls))}")
    log(f"콘솔 오류 React {len(react['errors'])}건, Rust {len(rust['errors'])}건")
    for screen, document in zip(SCREENS, (react, rust)):
        for error in document["errors"]:
            log(f"  {screen} 콘솔 오류: {error}")
    return same


def parse_arguments(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="React 화면과 Rust 화면의 구조 비교")
    parser.add_argument("--work", type=Path, help="작업 폴더(없는 자리). 주면 끝나도 남긴다")
    parser.add_argument("--chrome", default=DEFAULT_CHROME, help=f"Chrome 실행 파일 (기본 {DEFAULT_CHROME})")
    return parser.parse_args(argv)


def main(argv: list[str]) -> int:
    use_utf8_console()
    arguments = parse_arguments(argv)
    ui.build()
    keep_work = arguments.work is not None
    if keep_work:
        arguments.work.mkdir(parents=True, exist_ok=False)
        work = arguments.work.resolve()
    else:
        work = Path(tempfile.mkdtemp(prefix="uidev-compare-")).resolve()
    log(f"작업 폴더: {work}")
    environment = child_environment(work)
    registry = make_homes(work, environment)
    dists = {"react": build_react(work, environment), "rust": ui.DIST}
    node = install_dump(work, environment)
    same = True
    for scenario_file in sorted(SCENARIOS.glob("*.json")):
        scenario = json.loads(scenario_file.read_text(encoding="utf-8"))
        log(f"각본 {scenario_file.name}")
        dumps = {screen: dump(scenario_file, screen, dists[screen], registry, node, arguments.chrome, work,
                              environment) for screen in SCREENS}
        same = compare(dumps["react"], dumps["rust"], scenario) and same
    if same and not keep_work:
        shutil.rmtree(work)
    elif not same:
        sys.stderr.write(f"[compare] 작업 폴더를 남겼다: {work}\n")
    print(f"구조 비교 결과: {'같음' if same else '다름'}", flush=True)
    return 0 if same else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
