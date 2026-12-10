"""Python 판 문서 검사 함수 넷의 결과를 글로 찍는다 (Rust 쪽은 `crates/pm-infra/examples/doc_freshness.rs`, 형식이 같다).

사용: python3 tools/twoway/doc_freshness.py <엔진 tools 폴더> <홈 뿌리> <수 파일>

`lint_domain`, `lint_architecture_freshness`, `lint_status_freshness`, `lint_domain_freshness` 를 이 차례로 부르고(board
`lint` 의 차례) 함수마다 `## <이름>` 머리 줄 아래 finding 마다 JSON 한 줄(`[라벨, 종류, 글]`, board 차례)을 찍는다.
경고(`warnings.warn`)는 표준 오류에 `이름: 글` 한 줄로 찍는다(Rust 판의 꼴, T-1111 다른 동작 16). 예외는 잡지 않는다
(traceback 은 대조 장치 규칙 3 으로 비교한다). git 호출 수와 걸린 시간(초)은 수 파일에 `calls <수>` 와 `seconds <초>`
두 줄로 적는다.
"""
import json
import subprocess
import sys
import time
import warnings
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8", newline="\n")
sys.stderr.reconfigure(encoding="utf-8", newline="\n")
sys.path.insert(0, sys.argv[1])
from pm_engine.app import doc_lint, freshness_lint  # noqa: E402
from pm_engine.infra import pm_paths  # noqa: E402

GIT_PROGRAM = "git"
calls = {"count": 0, "seconds": 0.0}
original_run = subprocess.run


def counting_run(argv, *args, **kwargs):
    """git 프로세스만 센다(엔진의 모든 git 호출은 `subprocess.run` 을 지난다)."""
    if argv and Path(str(argv[0])).name in (GIT_PROGRAM, f"{GIT_PROGRAM}.exe"):
        calls["count"] += 1
        started = time.perf_counter()
        try:
            return original_run(argv, *args, **kwargs)
        finally:
            calls["seconds"] += time.perf_counter() - started
    return original_run(argv, *args, **kwargs)


def one_line_warning(message, category, _filename, _lineno, file=None, line=None):
    sys.stderr.write(f"{category.__name__}: {message}\n")


subprocess.run = counting_run
warnings.showwarning = one_line_warning
warnings.simplefilter("always")


def write_counts() -> None:
    Path(sys.argv[3]).write_text(f"calls {calls['count']}\nseconds {calls['seconds']:.3f}\n", encoding="utf-8")


home = pm_paths.home_at(Path(sys.argv[2]))
try:
    for name, function in (("lint_domain", doc_lint.lint_domain),
                           ("lint_architecture_freshness", freshness_lint.lint_architecture_freshness),
                           ("lint_status_freshness", freshness_lint.lint_status_freshness),
                           ("lint_domain_freshness", doc_lint.lint_domain_freshness)):
        print(f"## {name}")
        for finding in function(home):
            print(json.dumps([str(part) for part in finding], ensure_ascii=False))
finally:
    write_counts()
