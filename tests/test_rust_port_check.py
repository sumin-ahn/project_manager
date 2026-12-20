"""`tests/rust_port_check.py`(Python 시험 대응 확인, T-1160 R9-04)의 인정 규칙과 판정.

작은 표본 트리와 board 를 `tmp_path` 에 만들고 스크립트를 자식 프로세스로 띄워 표준 출력과 종료 코드를
본다. 갈래 낱말과 시험 이름은 모두 표본 트리의 것이다(설계 테스트 전략 표 T-1).
"""
from __future__ import annotations

import subprocess
import sys
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "rust_port_check.py"

FILE_A = """\
def test_alpha_one():
    pass


def test_alpha_two():
    pass


def test_alpha_three():
    pass


def test_alpha_four():
    pass


def test_alpha_five():
    pass


def test_alpha_six():
    pass


def test_dup_case():
    pass
"""

FILE_B = """\
def test_beta_one():
    pass


def test_beta_g_x():
    pass


def test_beta_g_y():
    pass


def test_beta_two():
    pass


def test_beta_three():
    pass


def test_beta_four():
    pass


def test_beta_line():
    pass


def test_dup_case():
    pass


class TestSame:
    def test_same_name_case(self):
        pass
"""

FILE_C = """\
def test_gamma_one():
    pass


def test_gamma_two():
    pass
"""

RUST_LIB = """\
pub fn helper() {}

#[cfg(test)]
mod tests {
    #[test]
    fn alpha_one() {}

    #[test]
    #[should_panic]
    fn same_name_case() {}

    #[test]
    fn dup_case() {}
}
"""

PYTHON_FILES = {"test_a.py": FILE_A, "test_b.py": FILE_B, "test_c.py": FILE_C}
TICKETS = {
    "T-0001": ("done", "R2-01 시험 대상 (v2.0.0 2단계 R2-01)"),
    "T-0002": ("claimed", "R2-02 시험 대상 (v2.0.0 2단계 R2-02)"),
    "T-0003": ("open", "다른 판 시험 대상 (v1.10.1)"),
}
FUNCTION_TABLE_HEADER = "| 시험 | 처리 | Rust 시험 |\n|---|---|---|\n"


def function_names(file_name: str) -> list[str]:
    return [
        line.strip()[len("def test_"):].split("(")[0]
        for line in PYTHON_FILES[file_name].splitlines()
        if line.strip().startswith("def test_")
    ]


def beta_line_number() -> int:
    return FILE_B.splitlines().index("def test_beta_line():") + 1


def make_tree(root: Path, *, with_tests: bool = True) -> Path:
    tree = root / "tree"
    (tree / "tests").mkdir(parents=True)
    if with_tests:
        for name, text in PYTHON_FILES.items():
            (tree / "tests" / name).write_text(text, encoding="utf-8")
    rust_dir = tree / "crates" / "x" / "src"
    rust_dir.mkdir(parents=True)
    (rust_dir / "lib.rs").write_text(RUST_LIB, encoding="utf-8")
    return tree


def make_board(root: Path, rounds: dict[tuple[str, str], str]) -> Path:
    board = root / "board"
    for ticket, (state, title) in TICKETS.items():
        state_dir = board / "tickets" / state
        state_dir.mkdir(parents=True, exist_ok=True)
        (state_dir / f"{ticket}-sample.md").write_text(
            f"---\nid: {ticket}\ntitle: {title}\nstatus: {state}\n---\n\n# {ticket}\n", encoding="utf-8",
        )
    (board / "tickets" / "rounds").mkdir(parents=True, exist_ok=True)
    for (ticket, round_name), text in rounds.items():
        round_dir = board / "tickets" / "rounds" / ticket
        round_dir.mkdir(parents=True, exist_ok=True)
        (round_dir / round_name).write_text(text, encoding="utf-8")
    return board


def closing_lines(excluded: set[str] = frozenset()) -> str:
    """제외한 함수 밖의 표본 함수를 모두 `T1` 목록 줄로 닫는다."""
    lines = []
    for file_name in PYTHON_FILES:
        names = [name for name in function_names(file_name) if name not in excluded]
        if names:
            lines.append(f"- {file_name}, T1: {', '.join(names)}")
    return "\n".join(lines) + "\n"


def run_check(tmp_path: Path, rounds, *extra: str, tree: Path | None = None, board: Path | None = None):
    tree = tree or make_tree(tmp_path)
    board = board or make_board(tmp_path, rounds)
    return subprocess.run(
        [sys.executable, "-B", str(SCRIPT), "--board", str(board), "--tree", str(tree), *extra],
        capture_output=True, encoding="utf-8", check=False,
    )


def listing(result) -> dict[str, list[tuple[str, str]]]:
    """`--list` 줄 → 이름(`파일::함수`) 별 (구분, 단서) 목록."""
    found: dict[str, list[tuple[str, str]]] = {}
    for line in result.stdout.splitlines():
        parts = line.split("\t")
        if len(parts) == 3:
            found.setdefault(parts[1], []).append((parts[0], parts[2]))
    return found


def kinds(result, name: str) -> set[str]:
    return {kind for kind, _clue in listing(result).get(name, [])}


def open_kinds(result, name: str) -> set[str]:
    """닫히지 않은 구분(이름 없음·사슬 열림·9단계로 넘김). 비면 닫힘."""
    return kinds(result, name) & {"이름 없음", "사슬 열림", "9단계로 넘김"}


def summary(result) -> list[str]:
    return [line for line in result.stdout.splitlines() if "\t" not in line]


def test_function_row_closes_by_finished_ticket_table(tmp_path):
    rounds = {("T-0001", "02-developer.md"): FUNCTION_TABLE_HEADER + "| test_a.py::alpha_one | 옮김 | lib.rs::alpha_one |\n"}
    result = run_check(tmp_path, rounds, "--list")
    assert result.returncode == 0, result.stderr
    assert open_kinds(result, "test_a.py::test_alpha_one") == set()
    assert "닫힘 2 (끝난 티켓 표 1, Rust 같은 이름 1, 진행 중 티켓 표 0)" in summary(result)


def test_names_listed_inside_a_cell_take_the_nearest_category(tmp_path):
    text = (
        "| 파일 | 처리 |\n|---|---|\n"
        "| test_a.py 3 | 옮김 1: alpha_two. 넘김 R2-02 1: alpha_three. 옮기지 않음 T3 1: alpha_four |\n"
    )
    result = run_check(tmp_path, {("T-0001", "02-developer.md"): text}, "--list")
    assert open_kinds(result, "test_a.py::test_alpha_two") == set()
    assert open_kinds(result, "test_a.py::test_alpha_four") == set()
    assert listing(result)["test_a.py::test_alpha_three"] == [("사슬 열림", "T-0001 넘김 R2-02")]


def test_list_line_closes_with_its_category(tmp_path):
    rounds = {("T-0001", "02-developer.md"): "- test_b.py, 옮기지 않음, T1: beta_one\n"}
    result = run_check(tmp_path, rounds, "--list")
    assert open_kinds(result, "test_b.py::test_beta_one") == set()


def test_name_pattern_closes_every_matching_function_of_the_caption_file(tmp_path):
    text = "test_b.py 의 묶음 이름\n\n| 시험 | 처리 |\n|---|---|\n| `beta_g_*` | 옮김 |\n"
    result = run_check(tmp_path, {("T-0001", "02-developer.md"): text}, "--list")
    assert open_kinds(result, "test_b.py::test_beta_g_x") == set()
    assert open_kinds(result, "test_b.py::test_beta_g_y") == set()
    assert open_kinds(result, "test_b.py::test_beta_one") == {"이름 없음"}


def test_whole_file_row_closes_only_when_the_count_matches(tmp_path):
    matching = run_check(tmp_path / "ok", {("T-0001", "02-developer.md"): "| 파일 | 처리 |\n|---|---|\n| test_c.py 2 | T1 |\n"}, "--list")
    assert open_kinds(matching, "test_c.py::test_gamma_one") == set()
    assert open_kinds(matching, "test_c.py::test_gamma_two") == set()
    wrong = run_check(tmp_path / "bad", {("T-0001", "02-developer.md"): "| 파일 | 처리 |\n|---|---|\n| test_c.py 3 | T1 |\n"}, "--list")
    assert open_kinds(wrong, "test_c.py::test_gamma_one") == {"이름 없음"}
    assert open_kinds(wrong, "test_c.py::test_gamma_two") == {"이름 없음"}


def test_file_row_with_a_mistyped_name_does_not_close_the_file(tmp_path):
    text = "| 파일 | 시험 | 처리 |\n|---|---|---|\n| test_c.py | gamma_typo | 옮기지 않음 |\n"
    result = run_check(tmp_path, {("T-0001", "02-developer.md"): text}, "--list")
    assert open_kinds(result, "test_c.py::test_gamma_one") == {"이름 없음"}
    assert open_kinds(result, "test_c.py::test_gamma_two") == {"이름 없음"}


def test_count_only_row_closes_nothing(tmp_path):
    text = "| 파일 | 처리 |\n|---|---|\n| test_c.py 2 | 옮김 1, 넘김 1 |\n"
    result = run_check(tmp_path, {("T-0001", "02-developer.md"): text}, "--list")
    assert open_kinds(result, "test_c.py::test_gamma_one") == {"이름 없음"}
    assert open_kinds(result, "test_c.py::test_gamma_two") == {"이름 없음"}


def test_name_in_an_excluded_column_is_only_a_mention(tmp_path):
    text = FUNCTION_TABLE_HEADER + "| test_a.py::alpha_five | 옮김 | test_a.py::alpha_six 와 같음 T2 |\n"
    result = run_check(tmp_path, {("T-0001", "02-developer.md"): text}, "--list")
    assert open_kinds(result, "test_a.py::test_alpha_five") == set()
    assert listing(result)["test_a.py::test_alpha_six"] == [("이름 없음", "이름만 나옴 T-0001/02-developer.md:3")]


def test_later_round_of_the_same_ticket_wins(tmp_path):
    rounds = {
        ("T-0001", "01-architect.md"): FUNCTION_TABLE_HEADER + "| test_a.py::alpha_three | 옮김 | |\n",
        ("T-0001", "02-developer.md"): FUNCTION_TABLE_HEADER + "| test_a.py::alpha_three | 넘김 R2-02 | |\n",
    }
    result = run_check(tmp_path, rounds, "--list")
    assert listing(result)["test_a.py::test_alpha_three"] == [("사슬 열림", "T-0001 넘김 R2-02")]


def test_handover_is_closed_by_the_receiving_ticket_table(tmp_path):
    rounds = {
        ("T-0001", "02-developer.md"): FUNCTION_TABLE_HEADER + "| test_a.py::alpha_three | 넘김 R2-02 | |\n",
        ("T-0002", "01-architect.md"): FUNCTION_TABLE_HEADER + "| test_a.py::alpha_three | 옮김 | |\n",
    }
    result = run_check(tmp_path, rounds, "--list")
    assert open_kinds(result, "test_a.py::test_alpha_three") == set()
    assert "닫힘 3 (끝난 티켓 표 0, Rust 같은 이름 2, 진행 중 티켓 표 1)" in summary(result)


def test_same_named_rust_test_closes_without_a_row(tmp_path):
    result = run_check(tmp_path, {("T-0001", "01-architect.md"): "글만 있는 설계\n"}, "--list")
    assert open_kinds(result, "test_b.py::TestSame::test_same_name_case") == set()
    assert open_kinds(result, "test_a.py::test_alpha_one") == set()
    assert "닫힘 2 (끝난 티켓 표 0, Rust 같은 이름 2, 진행 중 티켓 표 0)" in summary(result)


def test_name_in_two_files_is_not_read_without_a_file(tmp_path):
    text = "| 시험 | 처리 |\n|---|---|\n| dup_case | 옮김 |\n"
    result = run_check(tmp_path, {("T-0001", "02-developer.md"): text}, "--list")
    for name in ("test_a.py::test_dup_case", "test_b.py::test_dup_case"):
        assert listing(result)[name] == [("이름 없음", "겹친 이름 T-0001/02-developer.md:3")]


def test_moved_row_pointing_at_a_missing_rust_test(tmp_path):
    moved = FUNCTION_TABLE_HEADER + "| test_a.py::alpha_two | 옮김 | lib.rs::missing_one |\n"
    result = run_check(tmp_path / "missing", {("T-0001", "02-developer.md"): moved}, "--list")
    assert listing(result)["test_a.py::test_alpha_two"] == [("Rust 시험 없음", "T-0001 missing_one")]
    assert "Rust 시험 없음 1" in summary(result)
    rounds = {
        ("T-0001", "02-developer.md"): moved,
        ("T-0002", "01-architect.md"): FUNCTION_TABLE_HEADER + "| test_a.py::alpha_two | 옮기지 않음 | |\n",
    }
    confirmed = run_check(tmp_path / "confirmed", rounds, "--list")
    assert "test_a.py::test_alpha_two" not in listing(confirmed)
    assert "Rust 시험 없음 0" in summary(confirmed)


def test_stage9_handover_does_not_block_final_but_a_bare_stage_does(tmp_path):
    closing = closing_lines({"alpha_three"})
    to_ticket = run_check(tmp_path / "ticket", {
        ("T-0002", "01-architect.md"): closing,
        ("T-0001", "02-developer.md"): FUNCTION_TABLE_HEADER + "| test_a.py::alpha_three | 넘김 R9-10 | |\n",
    }, "--list", "--final")
    assert listing(to_ticket)["test_a.py::test_alpha_three"] == [("9단계로 넘김", "T-0001 넘김 R9-10")]
    assert to_ticket.returncode == 0, to_ticket.stderr
    to_stage = run_check(tmp_path / "stage", {
        ("T-0002", "01-architect.md"): closing,
        ("T-0001", "02-developer.md"): FUNCTION_TABLE_HEADER + "| test_a.py::alpha_three | 넘김 9단계 | |\n",
    }, "--list", "--final")
    assert listing(to_stage)["test_a.py::test_alpha_three"] == [("사슬 열림", "T-0001 넘김 9단계")]
    assert to_stage.returncode == 1


def test_review_rounds_and_other_version_tickets_are_not_read(tmp_path):
    row = FUNCTION_TABLE_HEADER + "| test_c.py::gamma_one | 옮김 | |\n"
    rounds = {("T-0001", "03-code-reviewer.md"): row, ("T-0003", "01-architect.md"): row,
              ("T-0001", "01-architect.md"): "글만 있는 설계\n"}
    result = run_check(tmp_path, rounds, "--list")
    assert open_kinds(result, "test_c.py::test_gamma_one") == {"이름 없음"}
    assert "라운드 파일 1 (v2.0.0 티켓 2, 끝난 티켓 1)" in summary(result)


def test_line_number_list_closes_only_definition_lines(tmp_path):
    line = beta_line_number()
    assert line >= 10
    text = f"| 파일 | 처리 |\n|---|---|\n| test_b.py | 옮김 2({line}, 9999) |\n"
    result = run_check(tmp_path, {("T-0001", "02-developer.md"): text}, "--list")
    assert open_kinds(result, "test_b.py::test_beta_line") == set()
    assert open_kinds(result, "test_b.py::test_beta_one") == {"이름 없음"}


def test_name_in_an_explanation_bracket_is_not_read(tmp_path):
    rounds = {("T-0001", "02-developer.md"): "- test_b.py, T2(beta_two 와 같은 동작): beta_three\n"}
    result = run_check(tmp_path, rounds, "--list")
    assert open_kinds(result, "test_b.py::test_beta_three") == set()
    assert open_kinds(result, "test_b.py::test_beta_two") == {"이름 없음"}


def test_category_column_rules(tmp_path):
    other_column = "| 시험 | 처리 | 비고 |\n|---|---|---|\n| test_b.py::beta_four | PM 확인 | 옮기면 묶음, 아니면 T1 |\n"
    result = run_check(tmp_path / "other", {("T-0001", "02-developer.md"): other_column}, "--list")
    assert open_kinds(result, "test_b.py::test_beta_four") == {"이름 없음"}
    this_ticket = "| 시험 | 처리 |\n|---|---|\n| test_b.py::beta_four | 이 티켓 |\n"
    result = run_check(tmp_path / "this", {("T-0001", "02-developer.md"): this_ticket}, "--list")
    assert open_kinds(result, "test_b.py::test_beta_four") == set()
    prose = "이 티켓은 beta_four 를 뺀다\n"
    result = run_check(tmp_path / "prose", {("T-0001", "02-developer.md"): prose}, "--list")
    assert open_kinds(result, "test_b.py::test_beta_four") == {"이름 없음"}


def test_final_passes_only_when_nothing_remains(tmp_path):
    done = run_check(tmp_path / "done", {("T-0002", "01-architect.md"): closing_lines()}, "--final")
    assert done.returncode == 0, done.stderr
    assert done.stdout.splitlines()[-1] == "이름 없는 시험 0"
    assert done.stderr == ""
    left = run_check(tmp_path / "left", {("T-0002", "01-architect.md"): closing_lines({"gamma_two"})}, "--final")
    assert left.returncode == 1
    assert left.stdout.splitlines()[-1] == "이름 없는 시험 1"
    assert left.stderr == "끝 조건 미충족: 사슬 열림 0, Rust 시험 없음 0, 이름 없는 시험 1\n"


def test_input_errors_end_with_one_line_and_no_summary(tmp_path):
    empty_board = tmp_path / "empty"
    empty_board.mkdir()
    result = run_check(tmp_path / "a", {}, "--list", board=empty_board)
    assert result.returncode == 1
    assert result.stdout == ""
    assert result.stderr == f"오류: board 폴더가 아니다: {empty_board}\n"
    no_tests = make_tree(tmp_path / "b", with_tests=False)
    result = run_check(tmp_path / "b", {("T-0001", "01-architect.md"): "글\n"}, tree=no_tests)
    assert result.returncode == 1
    assert result.stdout == ""
    assert result.stderr == "오류: Python 시험 함수 이 0개다\n"


def test_samples_of_text_only_rows_and_byte_identical_output(tmp_path):
    names = ["beta_one", "beta_two", "beta_three", "beta_four", "beta_g_x", "beta_g_y", "beta_line"]
    text = FUNCTION_TABLE_HEADER + "".join(f"| test_b.py::{name} | 옮김 | 같은 동작 |\n" for name in names)
    tree = make_tree(tmp_path)
    board = make_board(tmp_path, {("T-0001", "02-developer.md"): text})
    first = run_check(tmp_path, {}, "--list", tree=tree, board=board)
    second = run_check(tmp_path, {}, "--list", tree=tree, board=board)
    samples = [line.split("\t")[1] for line in first.stdout.splitlines() if line.startswith("표본\t")]
    assert samples == [
        "test_b.py::test_beta_four", "test_b.py::test_beta_g_x", "test_b.py::test_beta_g_y",
        "test_b.py::test_beta_one", "test_b.py::test_beta_three",
    ]
    assert first.stdout == second.stdout
