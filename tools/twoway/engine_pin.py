"""두 판 대조 홈의 판 고정(R6-07) — Rust 판은 홈을 읽거나 쓰는 명령마다 `.project_manager/engine.pin` 의 판·커밋이 실행 파일 정체와
같은지 본다. 대조 홈을 만드는 자리(Python 설치 바로 뒤, 손으로 짓는 홈)는 모두 `write_engine_pin` 을 부른다. Python 판은 이 파일을
읽지 않는다. 글은 `target/release/pm --version` 정체 한 번으로 만든다(빈 받는 곳 = 개발 판 고정, shipped = 커밋)."""
import functools
import os
import re
import shutil
import subprocess
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
RUST_PM = REPO_ROOT / "target" / "release" / f"pm{'.exe' if os.name == 'nt' else ''}"
PIN_RELPATH = (".project_manager", "engine.pin")
ENGINE_COPY_RELPATH = (".project_manager", "tools")
LOCAL_CONF_RELPATH = (".project_manager", "local.conf")
# Python 설치가 적는 어댑터 어긋남 기준 키(R6-07 뒤 Rust 는 판 고정 `commit`·`shipped` 를 맞댄다, D14·D15).
_DRIFT_BASELINE_KEYS = ("upstream.rev=", "upstream.seen_rev=")
_IDENTITY_RE = re.compile(r"pm (v\d+\.\d+\.\d+) \(([0-9a-f]{40})\)\r?\n")


@functools.lru_cache(maxsize=1)
def engine_pin_text() -> str:
    completed = subprocess.run([str(RUST_PM), "--version"], capture_output=True, check=True)
    match = _IDENTITY_RE.fullmatch(completed.stdout.decode("utf-8"))
    if match is None:
        raise RuntimeError(f"Rust 판 정체 줄이 아니다: {completed.stdout!r}")
    version, commit = match.groups()
    return f"version={version}\ncommit={commit}\nrelease=\nshipped={commit}\n"


def drop_drift_baseline(home: Path) -> None:
    """local.conf 의 `upstream.rev`·`upstream.seen_rev` 줄을 지운다 — 두 판이 같은 홈에서 lint 를 맞대는 홈(설계 20장). 그러면 Python
    `adapter-drift` 는 기준값이 없어 0건, Rust 는 `shipped = commit` 이라 0건이다. 갱신 묶음(R6-06 `update.py`)과 어댑터 설정 묶음은
    그 줄을 쓰므로 부르지 않는다."""
    path = Path(home).joinpath(*LOCAL_CONF_RELPATH)
    lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
    path.write_text("".join(line for line in lines if not line.startswith(_DRIFT_BASELINE_KEYS)), encoding="utf-8", newline="")


def write_engine_pin(home: Path) -> None:
    path = Path(home).joinpath(*PIN_RELPATH)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(engine_pin_text(), encoding="utf-8", newline="\n")


def drop_engine_copy(home: Path) -> None:
    """Rust 쪽 사본의 v1 엔진 사본(`.project_manager/tools/`)을 지운다 — 판 고정이 있고 v1 엔진 표시이 있는 홈을 Rust `pm update` 는
    멈춘 다리로 보고 다리를 잇는다(R9-02). 갱신 대조는 v2 홈의 갱신을 맞대므로 Rust 쪽 사본을 다리를 마친 홈 꼴(판 고정만)로 둔다. 두 판
    끝 트리의 그 자리는 '엔진 사본 자리' 가 뺀다."""
    shutil.rmtree(Path(home).joinpath(*ENGINE_COPY_RELPATH))
