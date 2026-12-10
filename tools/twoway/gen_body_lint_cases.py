"""파이썬 티켓 본문 검사(형식 검사, `파일:줄` 인용 판정, 펜스·코드 지우기)를 입력마다 돌린 결과를 hex 로 적는다 (Rust 대조 입력).

사용: python3 tools/twoway/gen_body_lint_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/body_lint_cases.hex` 다.

한 줄은 `묶음 이름<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 묶음은 셋이다.
- `format`: [본문, 엄격 여부, 머리말 YAML 글] → `_body_lint_issues` 의 이슈 목록(`[tid, 종류, 글]`).
- `citations`: [산문, {상대 경로: 글}] → 그 파일을 둔 임시 트리 하나를 소유 트리로 한 `_citation_issues` 의 (이슈 목록, 판정불능 수).
- `fence`: 본문 → [`_FENCED_CODE_RE.sub(" ", 본문)`, `_strip_code(본문)`].
자료에 적지 않고 줄만 지나는 호출(파일 읽기 실패, 소유 트리 겹침, 색인의 실재 안 하는 경로, 사실 검사 켜기)은 Rust 가 다르게
가거나(`pm-infra` 의 시험이 본다) 한 트리 흉내로 옮기지 못하는 자리다. 끝에 대상 함수마다 지나지 않은 줄 수를 찍고, 0 이
아니거나 자료에 0건인 묶음이 있으면 종료 코드 1 로 끝난다.
"""
import argparse
import json
import os
import sys
import tempfile
import types
import warnings
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "body_lint_cases.hex"
GROUPS = ("format", "citations", "fence")
TID = "T-0001"

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
arguments = parser.parse_args()
for name in list(os.environ):
    if name.startswith("GIT_"):
        del os.environ[name]
sys.path.insert(0, str(arguments.engine))
import yaml  # noqa: E402

# 임시 트리는 git 저장소가 아니라 파일 열거가 전수 순회로 낮췄다는 경고가 난다(값은 같다).
warnings.simplefilter("ignore")
from pm_engine.app import body_lint  # noqa: E402
from pm_engine.domain import markdown_text  # noqa: E402
from pm_engine.infra import fs, repo_files, ticket_store  # noqa: E402

TEMPLATE = arguments.engine.parent / "wiki" / "tickets" / "_template.md"
_, TEMPLATE_BODY = ticket_store.load_ticket(TEMPLATE)

FILLED = """# T-0001 — 채운 티켓

## 목표
본문 검사 대조.

## 인터페이스
`body_lint` 함수.

## 결정
손 검사로 옮긴다.

## 설계
- **경계 실측**: 생성 홈에서 쟀다.
- **불변식**: 같은 입력에 같은 결과.
- **표면 상한**: 유한하다.
- **테스트 전략**: 비교 자료.

## 완료 조건 (Definition of Done)
- [ ] 시험 통과

## 참고
- ADR-0114

## 메모
"""
FENCED = """# T-0001

```text
## 목표
무엇을 만들 / 바꿀 / 검증할지
## 인터페이스
```

## 결정
`<제목>` 과 `T-XXXX` 는 인라인 코드라 산문이 아니다.

~~~
## 완료 조건
[[xxxxx]]
~~~

## 참고
"""
BODIES = [
    TEMPLATE_BODY,
    TEMPLATE_BODY.replace("\n", "\r\n"),
    TEMPLATE_BODY.replace("<제목>", "실제 제목"),
    FILLED,
    FILLED.replace("## 인터페이스\n", "").replace("## 결정\n", "## 결정사항\n"),
    FILLED.replace("- **불변식**: 같은 입력에 같은 결과.\n", "- **불변식**:\n"),
    FILLED.replace("- **경계 실측**: 생성 홈에서 쟀다.", "- **경계 실측**: 무엇으로 실측했는지"),
    FILLED.replace("## 설계\n", "## 설계 (초안)\n"),
    FILLED.replace("## 설계\n", "## 설계 검토 이력\n"),
    FENCED,
    "",
    "## 목표\n## 완료 조건\n## 참고\n",
    "##목표\n## 완료조건\n## 참 고\n<제목> T-XXXX [[architecture]] 관련 절\n",
    "﻿## 목표\n핵심 산출물 (파일, 동작)\n## 완료 조건\n## 참고\n이 ticket 이 만들거나 바꾸는 것\n",
]
DESIGNS = ["", "design: required\n", "design: done\n", "design: n/a\n", "design: bogus\n", "design: 3\n",
           "design: ''\n", "design: ' Done '\n", "design:\n", "design: [a]\n"]

CITATION_FILES = {
    "src/one.py": "a\nb\nc\n",
    "src/two.rs": "only\r\nline\rthree four",
    ".project_manager/wiki/decisions/0001-x.md": "x\n" * 5,
    "x/a/b.md": "1\n2\n",
    "y/a/b.md": "1\n",
    "node_modules/pkg/dep.js": "z\n",
    "deep/node_modules/inner.md": "z\n",
    "empty/zero.md": "",
}
PROSES = [
    "",
    "인용 없음 `src/one.py` 와 src/one.py:1",
    "`src/one.py:1` `src/one.py:3` `src/one.py:4` `src/one.py:0` `src/one.py:1`",
    "`src/two.rs:4` `src/two.rs:5` `src\\two.rs:2`",
    "`wiki/decisions/0001-x.md:5` `wiki/decisions/0001-x.md:6` `decisions/0001-x.md:2`",
    "`a/b.md:1` `a/b.md:1` `b.md:1`",
    "`board.py:11726` `/abs/path.py:1` `~/x.py:2` `../up.py:3` `..x/y.py:1`",
    "`missing/file.py:1` `pkg/dep.js:1` `node_modules/pkg/dep.js:1` `inner.md:1` `node_modules/inner.md:1`",
    "`src/one.py:99999999999999999999999` `src/one.py:١` `src/one.py:٤`",
    "`empty/zero.md:1` `empty/zero.md:0`",
    "`src/one.py:1`x`src/one.py:2` `src/o ne.py:1` `src/one.toolongext:1` `src/one.py :1` `src/one.py:2 `",
    "`가나/다.md:1` `src/one.py:+1` ``src/one.py:2``",
    "`src/one.py:1`\n```\n`src/one.py:4`\n```\n",
]

FENCE_TEXTS = [
    "", "```\na\n```", "x ```a``` y ~~~b~~~ z", "```\n열림만", "`a` `b\nc` d", "~~~\n```\n~~~\n```",
    "```py\n`x`\n```\n`y`", "a\r\n```\r\nb\r\n```\r\n",
]


def text_file(root, rel, content):
    path = Path(root, *rel.split("/"))
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="") as handle:
        handle.write(content)


class Run:
    def __init__(self):
        self.rows = []

    def add(self, group, args, result):
        self.rows.append((group, args, result))


def run_all():
    run = Run()
    for body in BODIES:
        for strict in (False, True):
            for design_yaml in DESIGNS:
                fm = yaml.safe_load(design_yaml) or {}
                issues = body_lint._body_lint_issues(None, TID, body, strict_sections=strict, design=fm.get("design"))
                run.add("format", [body, strict, design_yaml], [list(issue) for issue in issues])
    with tempfile.TemporaryDirectory(prefix="pm-body-lint-") as tmp:
        for rel, content in CITATION_FILES.items():
            text_file(tmp, rel, content)
        for prose in PROSES:
            issues, unverifiable = body_lint._citation_issues(TID, prose, [Path(tmp)])
            run.add("citations", [prose, CITATION_FILES], [[list(issue) for issue in issues], unverifiable])
        # 자료에 적지 않는 호출 — 사실 검사 켜기(홈 뿌리만), 소유 트리 겹침, 읽기 실패(Rust 는 엔진 오류, 다른 동작 7),
        # 색인이 돌려준 실재 안 하는 경로.
        home = types.SimpleNamespace(root=Path(tmp))
        body_lint._body_lint_issues(home, TID, FILLED, strict_sections=True, design=None, content_facts=True)
        text_file(tmp, "overlap/q/r/s.md", "1\n")
        body_lint._citation_issues(TID, "`r/s.md:1`", [Path(tmp), Path(tmp) / "overlap"])
        original_read = fs.read_text_shared

        def failing_read(path, **kwargs):
            raise OSError("읽기 막힘")

        fs.read_text_shared = failing_read
        try:
            body_lint._citation_issues(TID, "`src/one.py:1`", [Path(tmp)])
        finally:
            fs.read_text_shared = original_read
        original_list = repo_files.list_repo_owned_files
        repo_files.list_repo_owned_files = lambda root, base, mode: ["ghost/a/b.md"]
        try:
            body_lint._citation_issues(TID, "`a/b.md:1`", [Path(tmp)])
        finally:
            repo_files.list_repo_owned_files = original_list
    for text in FENCE_TEXTS + BODIES:
        run.add("fence", text, [markdown_text._FENCED_CODE_RE.sub(" ", text), markdown_text._strip_code(text)])
    return run


TARGETS = [body_lint._body_lint_issues, body_lint._citation_issues, body_lint._citation_suffix_index,
           body_lint._citation_suffix_matches, body_lint._exists_in_roots, markdown_text._strip_code]


def code_lines(code):
    lines = {line for _, _, line in code.co_lines() if line is not None and line != code.co_firstlineno}
    for const in code.co_consts:
        if hasattr(const, "co_lines"):
            lines |= code_lines(const)
    return lines


def traced(run):
    files = {Path(func.__code__.co_filename).resolve() for func in TARGETS}
    seen = set()

    def tracer(frame, event, _arg):
        if Path(frame.f_code.co_filename).resolve() in files:
            if event == "line":
                seen.add((Path(frame.f_code.co_filename).resolve(), frame.f_lineno))
            return tracer
        return None

    sys.settrace(tracer)
    try:
        result = run()
    finally:
        sys.settrace(None)
    missed = {}
    for func in TARGETS:
        path = Path(func.__code__.co_filename).resolve()
        missed[func.__qualname__] = sorted(line for line in code_lines(func.__code__) if (path, line) not in seen)
    return result, missed


def dumps(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


run, missed = traced(run_all)
lines = [f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}" for group, args, result in run.rows]
empty = [group for group in GROUPS if not any(row[0] == group for row in run.rows)]
arguments.out.parent.mkdir(parents=True, exist_ok=True)
arguments.out.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
print("cases", len(run.rows))
for group in GROUPS:
    print(f"  {group} {sum(1 for row in run.rows if row[0] == group)}")
for name, numbers in missed.items():
    print(f"  지나지 않은 줄 {name}: {numbers}" if numbers else f"  {name}: 0")
total = sum(len(numbers) for numbers in missed.values())
print("지나지 않은 줄 합계", total)
if empty or total:
    sys.exit(f"자료에 0건인 묶음: {', '.join(empty) or '없음'} / 지나지 않은 줄 {total}")
