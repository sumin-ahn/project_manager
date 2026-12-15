"""도구 호출 가드 Python 시험 입력 목록 추출기 (T-1144 설계 10.3절).

사용: python3 -B tools/twoway/gen_guard_list_cases.py [--out <파일>] [--check]

`tests/test_git_check_guard.py`·`tests/test_slot_write_guard.py` 의 모듈 수준 매개변수 목록(슬롯 파괴 형태·읽기 형태, 저수준
형태, 파일 삭제 막음·통과, 슬롯 쓰기 형태 표)과 멈춤 글 상수를 코드 실행 없이 글자 값으로 읽어
`crates/pm-infra/tests/fixtures/guard_python_lists.json` 으로 적는다. Rust 시험(`guard_python_lists.rs`)이 같은 입력을 같은 기대로
돈다. `str.format` 자리(`{slot}`·`{home}`·`{outside}`)는 `<<SLOT>>`·`<<HOME>>`·`<<OUTSIDE>>` 로 바꾸고 `{{}}` 는 풀어 둔다.
`--check` 는 저장소 파일과 바이트가 같은지 보고 다르면 종료 코드 1 이다. 어느 OS 에서 만들어도 같은 바이트다.
"""
import argparse
import ast
import json
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-infra" / "tests" / "fixtures" / "guard_python_lists.json"
GIT_CHECK_TESTS = REPO_ROOT / "tests" / "test_git_check_guard.py"
SLOT_WRITE_TESTS = REPO_ROOT / "tests" / "test_slot_write_guard.py"
PLACES = {"slot": "<<SLOT>>", "home": "<<HOME>>", "outside": "<<OUTSIDE>>"}
# (출력 키, 파일, 상수 이름)
LISTS = (
    ("slot_destructive", GIT_CHECK_TESTS, "_SLOT_DESTRUCTIVE_CASES"),
    ("slot_allowed", GIT_CHECK_TESTS, "_SLOT_ALLOWED_CASES"),
    ("low_level_destructive", GIT_CHECK_TESTS, "_LOW_LEVEL_DESTRUCTIVE"),
    ("removal_denied", GIT_CHECK_TESTS, "_REMOVAL_DENIED"),
    ("removal_allowed", GIT_CHECK_TESTS, "_REMOVAL_ALLOWED"),
    ("slot_write_forms", SLOT_WRITE_TESTS, "_T0931_GIT_FORMS"),
)
TEXTS = (
    ("stop_line", "_STOP_LINE"), ("ask_with_grant", "_ACTION_ASK_WITH_GRANT"), ("slot_remove", "_ACTION_SLOT_REMOVE"),
)


def module_values(path: Path) -> dict:
    """모듈 맨 위 `이름 = 값` 가운데 글자 값(앞에서 정한 글자 상수 이름을 쓰는 목록 포함)."""
    known: dict = {}
    for node in ast.parse(path.read_text(encoding="utf-8")).body:
        if not (isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name)):
            continue
        value = node.value
        if all(not isinstance(item, ast.Name) or item.id in known for item in ast.walk(value)):
            # 이름 자리를 앞서 읽은 글자 값으로 바꾼 뒤 글자 값으로 읽는다(코드를 실행하지 않는다).
            class Inline(ast.NodeTransformer):
                def visit_Name(self, name):
                    return ast.copy_location(ast.Constant(known[name.id]), name)
            try:
                known[node.targets[0].id] = ast.literal_eval(Inline().visit(value))
            except ValueError:
                continue
    return known


def placed(value):
    if isinstance(value, str):
        return value.format(**PLACES) if any("{" + key + "}" in value for key in PLACES) or "{{" in value else value
    if isinstance(value, (list, tuple)):
        return [placed(item) for item in value]
    return value


def render() -> bytes:
    values = {GIT_CHECK_TESTS: module_values(GIT_CHECK_TESTS), SLOT_WRITE_TESTS: module_values(SLOT_WRITE_TESTS)}
    document = {key: placed(values[path][name]) for key, path, name in LISTS}
    document.update({key: values[GIT_CHECK_TESTS][name] for key, name in TEXTS})
    for key, value in document.items():
        if not value:
            raise SystemExit(f"빈 목록: {key}")
    return (json.dumps(document, ensure_ascii=False, indent=1) + "\n").encode("utf-8")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--check", action="store_true")
    arguments = parser.parse_args(argv)
    data = render()
    if arguments.check:
        same = arguments.out.read_bytes() == data
        print("저장소 파일과 바이트 같음" if same else "저장소 파일과 다름")
        return 0 if same else 1
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_bytes(data)
    print(f"{arguments.out.name}: {len(data)}바이트")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
