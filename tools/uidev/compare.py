"""React 화면과 Rust 화면의 구조 비교 (전환 기간 전용, 로컬에서만 돌린다).

사용 (저장소 뿌리에서):
    python3 tools/uidev/compare.py [--work <없는 폴더>] [--chrome <Chrome 실행 파일>]

1. 화면 빌드 명령(ui.py build)과 같은 일을 먼저 한다.
2. 작업 폴더에 시험 홈 둘(두 판 대조 장치의 생성 홈 A, B. A 에는 아이들·readonly 슬롯과 둘째 task t2 를 더한다)과 그
   둘만 적힌 등록부를 만든다. 두 홈이 받는 원본은 작업 폴더 안 저장소(이 저장소 HEAD 를 clone 하고 엔진 판 하나 올림과
   codex 설정 한 줄 바꿈을 커밋해 그 판으로 태그를 단 것)로 돌린다. 그 뒤 처음 상태를 복사해 둔다.
3. React 화면: manager/ui 와 manager/assets 의 추적 파일을 작업 폴더로 복사해 npm ci, npm run build.
4. 각본(scenarios/*.json)마다, 화면마다 시험 홈을 처음 상태로 되돌리고 serve.py 로 Python 뒤쪽을 띄워
   node/dump.mjs 로 각본대로 누른 뒤(행 동작·구성 탭 동작은 시험 홈에 실제로 쓴다) 구조를 뽑고 서버를 끈다.
5. 단계마다 data-testid 요소(태그·data-dot·단추 꺼짐·체크 여부·글, 시각 가림), 탭 상태, 이름표 단 입력 칸, 화면이 보낸
   /api 호출(이름·인자·손님)의 집합을 비교한다. 쓰기 호출(run, conf_save, conf_reset, upstream_set, update_apply,
   adapter_accept)은 부른 순서까지 비교한다.

마지막 줄은 `구조 비교 결과: 같음` 또는 `구조 비교 결과: 다름` 이다. 종료 코드 0 은 모든 각본·단계·호출이 같을
때뿐이다. 0 이고 --work 가 없으면 작업 폴더를 지우고, 그 밖에는 남긴다(다름이면 경로를 표준 오류에 적는다).
창을 띄우지 않고(headless) 작업 폴더 안의 임시 프로필·npm 설정 파일·npm 캐시·등록부만 쓴다.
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
# 하위 프로세스(npm, node, Chrome, serve.py)에 물려주지 않는 환경 변수: 인코딩, Node 실행 설정, 빌드 방식(Vite 의
# NODE_ENV), puppeteer 설정, CSS 대상 브라우저, npm 설정(이름의 대소문자를 가리지 않는다).
DROPPED_NAMES = ("PYTHONIOENCODING", "PYTHONLEGACYWINDOWSSTDIO", "NODE_OPTIONS", "NODE_ENV")
DROPPED_PREFIXES = ("PUPPETEER_", "BROWSERSLIST")
NPM_CONFIG_PREFIX = "npm_config_"
# 시각 글(브라우저 로케일 두 꼴)은 실행마다 달라 가린다.
CLOCK = re.compile(r"\d{1,2}시 \d{1,2}분 \d{1,2}초|\d{1,2}:\d{2}:\d{2}")
CLOCK_MASK = "<시각>"
SERVER_STOP_TIMEOUT_SECONDS = 30
SCREENS = ("react", "rust")
# 쓰기 호출 — 각본의 동작마다 한 번이라 집합이 아니라 순서와 횟수까지 비교한다.
ORDERED_CALLS = ("run", "conf_save", "conf_reset", "upstream_set", "update_apply", "adapter_accept")
# 시험 홈 자리와 그 처음 상태 복사본 — 행 동작이 홈에 쓰므로 뽑기마다 되돌린다.
HOMES = "homes"
HOMES_INITIAL = "homes-initial"
# 각본의 키와 동작 꼴(click: data-testid, select: 이름표와 고를 값, type: 이름표와 바꿀 글, tab: 가운데 탭 단추의 글,
# press: data-testid 가 없는 단추의 글이나 이름표(in 이 있으면 그 data-testid 요소 안에서만 찾는다), check: 체크 칸의
# 이름표). 그 밖의 꼴은 받지 않는다.
SCENARIO_KEYS = {"note", "wait_for", "settle_ms", "calls_out_of_scope", "steps"}
STEP_KEYS = ({"click"}, {"select", "value"}, {"type", "text"}, {"tab"}, {"press"}, {"press", "in"}, {"check"})
# 시험 홈이 받는 원본에서 바꾸는 두 곳 — 엔진 판(끝 수 하나 올림)과 codex 설정 한 줄(무편집 파일에 상류 변경을 만든다).
ENGINE_INIT = Path(".project_manager/tools/pm_engine/__init__.py")
ENGINE_REV_LINE = re.compile(r'^ENGINE_REV = "v(\d+)\.(\d+)\.(\d+)"$', re.M)
CODEX_CONFIG = Path("templates/codex/.codex/config.toml")
CODEX_LINE = ('approval_policy = "on-request"', 'approval_policy = "never"')

sys.path.insert(0, str(REPO_ROOT / "tools" / "twoway"))
import twoway  # noqa: E402
import ui  # noqa: E402


def use_utf8_console() -> None:
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")


def log(message: str) -> None:
    print(f"[compare] {message}", flush=True)


def child_environment(work: Path) -> dict[str, str]:
    """두 판 대조 장치의 격리 환경(작업 폴더 안 git 설정·XDG_CONFIG_HOME·가짜 하네스)에서 PC 마다 다른 변수를 빼고
    npm 설정을 작업 폴더 안으로 정한 것. npm 은 사용자·전역 설정 파일 대신 작업 폴더의 빈 파일을 읽고, 새 판 조회를
    하지 않으며, 캐시를 작업 폴더에 둔다. 모든 하위 프로세스가 이 한 벌을 쓴다."""
    environment = {name: value for name, value in ui.without_variables(
                       twoway.isolated_environment(work), DROPPED_NAMES, DROPPED_PREFIXES).items()
                   if not name.lower().startswith(NPM_CONFIG_PREFIX)}
    npm_folder = work / "npm"
    npm_folder.mkdir()
    user_config, global_config = npm_folder / "user-npmrc", npm_folder / "global-npmrc"
    user_config.write_text("", encoding="utf-8")
    global_config.write_text("", encoding="utf-8")
    environment.update(npm_config_userconfig=str(user_config), npm_config_globalconfig=str(global_config),
                       npm_config_cache=str(npm_folder / "cache"), npm_config_update_notifier="false")
    return environment


def timed(label: str, argv: list, cwd: Path, environment: dict[str, str]) -> None:
    started = time.monotonic()
    subprocess.run([str(part) for part in argv], cwd=cwd, env=environment, check=True, stdin=subprocess.DEVNULL,
                   stdout=subprocess.DEVNULL)
    log(f"{label}: {time.monotonic() - started:.1f}초")


def make_homes(work: Path, environment: dict[str, str]) -> Path:
    """시험 홈 A·B 를 <작업 폴더>/homes 에, 처음 상태 복사본을 <작업 폴더>/homes-initial 에 두고, 그 둘만 적힌 등록부를
    만들어 등록부 경로를 돌려준다."""
    started = time.monotonic()
    homes = work / HOMES
    homes.mkdir()
    home_a, _ = twoway.make_home_a(homes, environment)
    home_b, _ = twoway.make_home_b(homes, environment)
    # 공용 탭에 설 슬롯 둘(아이들, readonly)을 A 에 더한다 — 점 세 색과 공용 탭 행이 비교에 들어온다.
    config = [sys.executable, twoway.engine_tool(home_a, "pm_config.py")]
    twoway.run_checked([*config, "worktree", "add", "code", "--user-ack", "code"], home_a, environment)
    twoway.run_checked([*config, "worktree", "add", "code", "--readonly", "--user-ack", "code"], home_a, environment)
    twoway.run_checked([*config, "task", "new", "t2"], home_a, environment)
    make_upstream(work, (home_a, home_b), environment)
    registry = work / "registry" / "projects.json"
    registry.parent.mkdir()
    registry.write_text(json.dumps([str(home_a), str(home_b)]), encoding="utf-8")
    shutil.copytree(homes, work / HOMES_INITIAL, symlinks=True)
    log(f"시험 홈 A, B: {time.monotonic() - started:.1f}초")
    return registry


def make_upstream(work: Path, homes: tuple[Path, Path], environment: dict[str, str]) -> None:
    """두 홈이 받는 원본을 <작업 폴더>/upstream 에 만든다. 이 저장소 HEAD 를 clone 해(이 저장소에는 쓰지 않는다) 엔진 판을
    하나 올리고 codex 설정 한 줄을 바꿔 커밋하고 그 판으로 태그를 단 뒤 두 홈의 원본 위치를 거기로 바꾼다. 원본이 로컬
    저장소라 미리 보기·적용·수용이 네트워크 없이 실행마다 같은 결과를 낸다. 바꿀 줄이 없으면 끝낸다."""
    source = work / "upstream"
    twoway.run_checked(["git", "clone", "-q", "--shared", "--no-tags", str(REPO_ROOT), str(source)], work, environment)
    engine = source / ENGINE_INIT
    text = engine.read_bytes().decode("utf-8")
    current = ENGINE_REV_LINE.search(text)
    if current is None:
        raise RuntimeError(f"엔진 판 줄을 찾지 못했다: {ENGINE_INIT}")
    bumped = f"v{current[1]}.{current[2]}.{int(current[3]) + 1}"
    engine.write_bytes(text.replace(current[0], f'ENGINE_REV = "{bumped}"', 1).encode("utf-8"))
    config = source / CODEX_CONFIG
    body = config.read_bytes().decode("utf-8")
    old, new = CODEX_LINE
    if body.count(old) != 1:
        raise RuntimeError(f"{CODEX_CONFIG} 에 바꿀 줄이 하나가 아니다: {old}")
    config.write_bytes(body.replace(old, new).encode("utf-8"))
    twoway.run_checked(["git", "commit", "-q", "-am", f"시험 원본 {bumped}"], source, environment)
    twoway.run_checked(["git", "tag", bumped], source, environment)
    for home in homes:
        twoway.run_checked([sys.executable, twoway.engine_tool(home, "pm_config.py"), "upstream", "set", str(source)], home,
                           environment)


def restore_homes(work: Path) -> None:
    """시험 홈을 처음 상태로 되돌린다(같은 자리라 git 작업 폴더 연결과 화면에 보이는 경로가 그대로다)."""
    shutil.rmtree(work / HOMES)
    shutil.copytree(work / HOMES_INITIAL, work / HOMES, symlinks=True)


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
    timed("React npm ci", ["npm", "ci", *NPM_FLAGS], ui_root, environment)
    timed("React npm run build", ["npm", "run", "build"], ui_root, environment)
    return ui_root / "dist"


def install_dump(work: Path, environment: dict[str, str]) -> Path:
    node = work / "node"
    node.mkdir()
    for name in NODE_FILES:
        shutil.copyfile(NODE_SOURCES / name, node / name)
    timed("구조 뽑기 npm ci", ["npm", "ci", *NPM_FLAGS], node, environment)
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
    restore_homes(work)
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
    return [(element["testid"], element["tag"], element["dot"], element["disabled"], element["checked"],
             CLOCK.sub(CLOCK_MASK, element["text"])) for element in elements]


def distinct_calls(document: dict, skipped: set) -> list:
    """서로 다른 호출 (이름, 인자 JSON, 손님). 주기 조회가 뽑는 동안 몇 번 도는지는 시각에 달려 집합으로 본다."""
    return sorted({(call["name"], json.dumps(call["args"], ensure_ascii=False), call["client"])
                   for call in document["calls"] if call["name"] not in skipped})


def ordered_calls(document: dict) -> list:
    """쓰기 호출 (이름, 인자 JSON, 손님) 을 부른 순서대로."""
    return [(call["name"], json.dumps(call["args"], ensure_ascii=False), call["client"])
            for call in document["calls"] if call["name"] in ORDERED_CALLS]


def require_material(document: dict, screen: str, scenario: dict, skipped: set) -> None:
    """비교할 것이 없으면(단계 수가 각본과 다름, 요소 0개인 단계, 범위 안 호출 0개) 같음으로 넘어가지 않고 끝낸다."""
    expected_stages = 1 + len(scenario["steps"])
    if len(document["stages"]) != expected_stages:
        raise RuntimeError(f"{screen} 단계 수가 각본과 다르다: 기대 {expected_stages}, 받은 {len(document['stages'])}")
    for stage in document["stages"]:
        if not stage["elements"]:
            raise RuntimeError(f"{screen} [{stage['name']}] 단계에 비교할 요소가 없다")
    if not distinct_calls(document, skipped):
        raise RuntimeError(f"{screen} 화면이 보낸 범위 안 /api 호출이 없다")


def compare(react: dict, rust: dict, scenario: dict) -> bool:
    skipped = set(scenario["calls_out_of_scope"])
    for screen, document in zip(SCREENS, (react, rust)):
        require_material(document, screen, scenario, skipped)
    same = True
    for base, other in zip(react["stages"], rust["stages"], strict=True):
        left, right = normalized(base["elements"]), normalized(other["elements"])
        elements_same, tabs_same = left == right, base["tabs"] == other["tabs"]
        controls_same = base["controls"] == other["controls"]
        log(f"[{base['name']}] 요소 React {len(left)}개, Rust {len(right)}개, 요소 같음={elements_same}, "
            f"탭 상태 같음={tabs_same}, 입력 칸 같음={controls_same}")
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
        if not controls_same:
            same = False
            log(f"  React 입력 칸: {base['controls']}")
            log(f"  Rust 입력 칸: {other['controls']}")
    react_calls, rust_calls = distinct_calls(react, skipped), distinct_calls(rust, skipped)
    log(f"서로 다른 호출 React {len(react_calls)}가지, Rust {len(rust_calls)}가지 "
        f"(전체 React {len(react['calls'])}건, Rust {len(rust['calls'])}건)")
    for call in react_calls:
        log(f"  호출: {call}")
    if react_calls != rust_calls:
        same = False
        log(f"  React 에만: {sorted(set(react_calls) - set(rust_calls))}")
        log(f"  Rust 에만: {sorted(set(rust_calls) - set(react_calls))}")
    react_writes, rust_writes = ordered_calls(react), ordered_calls(rust)
    log(f"쓰기 호출 React {len(react_writes)}건, Rust {len(rust_writes)}건, 순서까지 같음={react_writes == rust_writes}")
    if react_writes != rust_writes:
        same = False
        log(f"  React 쓰기 호출: {react_writes}")
        log(f"  Rust 쓰기 호출: {rust_writes}")
    log(f"콘솔 오류 React {len(react['errors'])}건, Rust {len(rust['errors'])}건")
    for screen, document in zip(SCREENS, (react, rust)):
        for error in document["errors"]:
            log(f"  {screen} 콘솔 오류: {error}")
    return same


def load_scenario(path: Path) -> dict:
    """각본 하나를 읽는다. 키가 다르거나, 동작이 0개이거나, 꼴을 모르는 동작이 있으면 비교 전에 끝낸다."""
    scenario = json.loads(path.read_text(encoding="utf-8"))
    if set(scenario) != SCENARIO_KEYS:
        raise RuntimeError(f"각본 {path.name} 의 키가 다르다: 기대 {sorted(SCENARIO_KEYS)}, 받은 {sorted(scenario)}")
    if not scenario["steps"]:
        raise RuntimeError(f"각본 {path.name} 에 동작이 없다")
    for step in scenario["steps"]:
        if set(step) not in STEP_KEYS:
            raise RuntimeError(f"각본 {path.name} 의 동작 꼴을 모른다: {step}")
    return scenario


def parse_arguments(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="React 화면과 Rust 화면의 구조 비교")
    parser.add_argument("--work", type=Path, help="작업 폴더(없는 자리). 주면 끝나도 남긴다")
    parser.add_argument("--chrome", default=DEFAULT_CHROME, help=f"Chrome 실행 파일 (기본 {DEFAULT_CHROME})")
    return parser.parse_args(argv)


def main(argv: list[str]) -> int:
    use_utf8_console()
    arguments = parse_arguments(argv)
    scenario_files = sorted(SCENARIOS.glob("*.json"))
    if not scenario_files:
        raise RuntimeError(f"비교 각본이 없다: {SCENARIOS}/*.json")
    scenarios = {path: load_scenario(path) for path in scenario_files}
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
    for scenario_file, scenario in scenarios.items():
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
