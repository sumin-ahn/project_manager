"""Python 판 설정·등록부 쓰기를 홈 사본에 돌리고 결과를 글로 찍는다 (Rust 쪽은 `crates/pm-infra/examples/conf_write.rs`, 형식이 같다).

사용: python3 tools/twoway/conf_write.py <엔진 tools 폴더> <홈 사본 뿌리>

차례: (1) local.conf init 병합, (2) 행 더하기(repo·prefix `twoway-w`, owner `twoway`), (3) 그 행 verify 칸 고치기,
(4) 그 행 protected 칸 고치기(앞뒤 공백 있는 값), (5) 없는 저장소의 칸 고치기, (6) 등록된 저장소마다와 없는 저장소의 보호
목록·base·verify, (7) 쓴 뒤 local.conf·areas.md 의 줄(줄 끝도 글로), (8) `.project_manager` 아래 파일 목록(`.git` 이라는
이름과 그 아래는 뺀다). 오류는 `오류 <이름>: <글>` 한 줄이고 사본 경로는 `{홈}` 으로 바꾼다. 인터프리터 탐지는 `twoway-runtime` 으로 고정한다
(대조 장치가 그 `runtime.py=` 줄을 빼고 비교한다, 두 판 대조 규칙 12).
"""
import sys
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8", newline="\n")
sys.path.insert(0, sys.argv[1])
from pm_engine.app import areas_registry  # noqa: E402
from pm_engine.infra import areas_store, conf_store, pm_paths, python_env  # noqa: E402

FIXED_RUNTIME = "twoway-runtime"
NEW_REPO = "twoway-w"
ABSENT_REPO = "twoway-absent"
HOME_MARK = "{홈}"
python_env._detect_py = lambda: FIXED_RUNTIME
home = pm_paths.home_at(Path(sys.argv[2]))


def shown(text: str) -> str:
    text = text.replace(str(home.root), HOME_MARK)
    return text.replace("\\", "\\\\").replace("\r", "\\r").replace("\n", "\\n").replace("\t", "\\t")


def step(label: str, func) -> None:
    try:
        result = func()
    except Exception as exc:  # noqa: BLE001 — 오류 이름과 글을 그대로 찍어 비교한다
        print(f"{label}: 오류 {type(exc).__name__}: {shown(str(exc))}")
    else:
        print(f"{label}: {'완료' if result is None else shown(' -> '.join(result))}")


def show_file(label: str, path: Path) -> None:
    if not path.exists():
        print(f"{label}: (없음)")
        return
    print(f"{label}:")
    for line in path.read_bytes().decode("utf-8").splitlines(keepends=True):
        print(f"  {shown(line)}")


step("init", lambda: conf_store._write_init_local_conf(home))
step("행 더하기", lambda: areas_registry.areas_append(home, NEW_REPO, "", "twoway", repo=NEW_REPO))
step("verify", lambda: areas_registry.areas_set_cell(home, NEW_REPO, "verify", "command: python3 -V"))
step("protected", lambda: areas_registry.areas_set_cell(home, NEW_REPO, "protected", " main,release "))
step("없는 저장소", lambda: areas_registry.areas_set_cell(home, ABSENT_REPO, "base", "x"))
try:
    repos = sorted(areas_store.registered_repos(home))
except Exception as exc:  # noqa: BLE001
    print(f"저장소: 오류 {type(exc).__name__}: {shown(str(exc))}")
    repos = []
for repo in [*repos, ABSENT_REPO]:
    try:
        protected = ",".join(areas_store._repo_protected(home, repo))
        base, verify = areas_store._repo_base(home, repo), areas_store._repo_verify(home, repo)
    except Exception as exc:  # noqa: BLE001
        print(f"저장소 {shown(repo)}: 오류 {type(exc).__name__}: {shown(str(exc))}")
    else:
        print(f"저장소 {shown(repo)}: protected={shown(protected)} base={shown(str(base))} verify={shown(str(verify))}")
show_file("local.conf", home.local_conf)
show_file("areas.md", pm_paths.areas_file(home))
pm_dir = home.root / ".project_manager"
print("파일:")
for path in sorted(p.relative_to(pm_dir).as_posix() for p in pm_dir.rglob("*")
                   if p.is_file() and ".git" not in p.relative_to(pm_dir).parts):
    print(f"  {shown(path)}")
