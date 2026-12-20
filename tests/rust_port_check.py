#!/usr/bin/env python3
"""Python 시험 대응 확인 (v2.0.0 9단계 R9-04, T-1160).

Python 시험 함수(`tests/test_*.py`)가 모두 v2.0.0 티켓 라운드 파일의 대응표에 갈래와 함께 있거나
같은 이름의 Rust 시험이 있는지 대조한다. 읽기만 하고 어떤 파일도 쓰지 않는다.

    python3 -B tests/rust_port_check.py --board <PM 홈>/.project_manager/board [--tree <뿌리>] [--list] [--final]

규격은 T-1160 설계 라운드 5장이다. 라운드 글에서 인정하는 꼴은 함수 행, 칸 안 이름 목록, 목록 줄,
이름 꼴, 파일 통째, 줄 번호 목록뿐이고 그 밖의 글은 어떤 시험도 닫지 않는다.
"""
from __future__ import annotations

import argparse
import ast
import fnmatch
import os
import re
import sys
from collections import defaultdict
from dataclasses import dataclass, field
from pathlib import Path

# ---------------------------------------------------------------- 갈래 낱말 (설계 표 5-2)

NOT_MOVED = "NOT"
PENDING = "PENDING"
CHANGED = "CHANGED"
HANDED = "HANDED"
EARLIER = "EARLIER"
MERGED = "MERGED"
REMOVAL_CODE = "TCODE"
MOVED = "MOVED"

CATEGORY_PATTERNS = (
    (NOT_MOVED, r"옮기지\s*않(?:음|는다|고|는)"),
    (PENDING, r"옮기지\s*못(?:함|한)"),
    (CHANGED, r"바꿔\s*옮김|바꿔 옮긴다|비교\s*자료로"),
    (HANDED, r"넘김|넘긴다|넘겨"),
    (EARLIER, r"이미\s*Rust|앞\s*티켓|앞\s*위임"),
    (MERGED, r"(?<![가-힣])묶음(?![가-힣])|합친다|합침"),
    (REMOVAL_CODE, r"(?<![A-Za-z0-9])T[1-5](?![0-9])"),
    (MOVED, r"(?<!바꿔 )(?<!바꿔)옮김|옮긴다"),
)
CATEGORY_RE = re.compile("|".join(f"(?P<{name}>{pattern})" for name, pattern in CATEGORY_PATTERNS))
TERMINAL = frozenset({NOT_MOVED, CHANGED, MERGED, REMOVAL_CODE, MOVED})
MOVED_LIKE = frozenset({MOVED, CHANGED, MERGED})
NOT_MOVED_LIKE = frozenset({NOT_MOVED, REMOVAL_CODE})

RECEIVER_RE = re.compile(r"R\d-\d\d|UI-\d|BE-\d|[2-9]단계|관리자 계획|릴리즈|뒤 단계")
STAGE9_TICKET_RE = re.compile(r"R9-\d\d")
THIS_TICKET_CODE = "R9-04"

# ---------------------------------------------------------------- 표와 줄 (설계 5.3절)

IDENT_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*(?:…|\*)?")
FILE_TOKEN_RE = re.compile(r"(?<![A-Za-z0-9_])(test_[A-Za-z0-9_*]+\.py)")
SKIPPED_TABLE_RE = re.compile(r"재현|경우|민감도|바꿈과 잡는|지적|조건에 따라|더한 단언|도는 OS|확인 방법|확인하는 것")
CATEGORY_COLUMN_RE = re.compile(r"처리|갈래|분류|판정|이 티켓")
SUBJECT_COLUMN_RE = re.compile(r"시험|함수|이름")
EXCLUDED_COLUMN_RE = re.compile(r"Rust|재현|새 |자리|까닭|이유|비고|근거|받는|넘긴 곳")
FILE_COLUMN_RE = re.compile(r"파일")
SEPARATOR_ROW_RE = re.compile(r"^\|\s*:?-{3,}")
SENTENCE_END_IN_CELL_RE = re.compile(r"다\.|니다|였다|이다\b")
SENTENCE_BREAK_RE = re.compile(r"(?<=다)\.\s|(?<=다)\.$")
LINE_LIST_RE = re.compile(r"(옮기지 않음|바꿔 옮김|옮김|넘김(?: R\d-\d\d)?|T[1-5]|앞 티켓 몫|묶음)\s*\d+\s*\(([^)]*)\)")
LINE_NUMBER_RE = re.compile(r"(?<![\d.\-])(\d{2,4})(?![\d.])")
WHOLE_FILE_LEFTOVER_RE = re.compile(r"test_[A-Za-z0-9_*]+\.py|[`()\s,·]|\d+|정의|개|수집|펼침|매개변수|사례|중|tests/")
WHOLE_FILE_IGNORED_NUMBERS_RE = re.compile(
    r"test_[A-Za-z0-9_*]+\.py|R\d-\d\d|T-\d+|[2-9]단계|PM 확인 \d+|D\d+|펼침[^)]*|\(\d+\)|T[1-5]|C[1-5]"
)
CELL_GAP_LIMIT = 400
NAME_PATTERN_MIN_LENGTH = 3

# ---------------------------------------------------------------- Rust 시험 (설계 5.2절, 5.6절)

RUST_TEST_ATTRIBUTES = frozenset({"#[test]", "#[wasm_bindgen_test]"})
RUST_FN_SEARCH_LINES = 7
RUST_FN_RE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)")
RUST_ROOTS = ("crates", "manager-rs")
RUST_BUILD_DIR = "target"
PATH_REFERENCE_RE = re.compile(r"[A-Za-z0-9_\-/.]+(?:::[A-Za-z_][A-Za-z0-9_]*)+")
RUST_TEST_NAME_RE = re.compile(r"[a-z0-9_]+")
SAMPLE_SIZE = 5

ROUND_FILE_RE = re.compile(r"(\d\d)-(architect|developer)\.md")
TICKET_FILE_RE = re.compile(r"(T-\d+).*\.md")
TICKET_DIR_RE = re.compile(r"T-\d+")
DONE_STATE = "done"
ROUNDS_DIR = "rounds"
VERSION_MARK = "v2.0.0"

# 목록 구분과 차례 (설계 5.1절)
UNNAMED = "이름 없음"
CHAIN_OPEN = "사슬 열림"
RUST_MISSING = "Rust 시험 없음"
STAGE9_HANDED = "9단계로 넘김"
SAMPLE = "표본"
LIST_ORDER = (UNNAMED, CHAIN_OPEN, RUST_MISSING, STAGE9_HANDED, SAMPLE)
CLUE_LIMIT = 3

CLOSED_DONE = "끝난 티켓 표"
CLOSED_SAME_NAME = "Rust 같은 이름"
CLOSED_ACTIVE = "진행 중 티켓 표"


class InputError(Exception):
    """board·트리 입력이 대조할 수 없는 꼴이다(요약 없이 한 줄 오류, rc 1)."""


@dataclass(frozen=True)
class Row:
    """라운드 글 한 곳에서 인정한 (함수, 갈래)."""

    ticket: str
    round_name: str
    line: int
    category: str
    word: str
    receiver: str | None
    text: str

    @property
    def ordinal(self) -> int:
        return int(self.round_name[:2])


@dataclass
class Inventory:
    """Python 시험 함수와 Rust 시험 이름."""

    keys: list[tuple[str, str]]
    functions_by_file: dict[str, list[str]]
    key_by_def_line: dict[tuple[str, int], tuple[str, str]]
    keys_by_name: dict[str, set[tuple[str, str]]]
    files_by_short_name: dict[str, set[str]]
    rust_names: set[str]
    rust_count: int

    @property
    def files(self) -> list[str]:
        return sorted(self.functions_by_file)


@dataclass
class Readings:
    """라운드 파일에서 읽은 행과 갈래 없이 이름만 나온 자리."""

    rows: dict[tuple[str, str], list[Row]] = field(default_factory=lambda: defaultdict(list))
    mentions: dict[tuple[str, str], set[str]] = field(default_factory=lambda: defaultdict(set))
    ambiguous: dict[tuple[str, str], set[str]] = field(default_factory=lambda: defaultdict(set))


# ---------------------------------------------------------------- 읽기


def short_name(qualified: str) -> str:
    return qualified.split("::")[-1]


def bare_name(qualified: str) -> str:
    name = short_name(qualified)
    return name[5:] if name.startswith("test_") else name[4:]


def read_python_tests(tree: Path) -> list[tuple[str, str, int]]:
    tests_dir = tree / "tests"
    found: list[tuple[str, str, int]] = []
    if not tests_dir.is_dir():
        return found
    for path in sorted(tests_dir.iterdir()):
        if not (path.name.startswith("test_") and path.name.endswith(".py") and path.is_file()):
            continue
        module = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
        for node in module.body:
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name.startswith("test"):
                found.append((path.name, node.name, node.lineno))
            elif isinstance(node, ast.ClassDef) and node.name.startswith("Test"):
                for inner in node.body:
                    if isinstance(inner, (ast.FunctionDef, ast.AsyncFunctionDef)) and inner.name.startswith("test"):
                        found.append((path.name, f"{node.name}::{inner.name}", inner.lineno))
    return found


def rust_source_files(tree: Path) -> list[Path]:
    files: list[Path] = []
    for root_name in RUST_ROOTS:
        base = tree / root_name
        if not base.is_dir():
            continue
        for directory, subdirectories, names in os.walk(base):
            subdirectories[:] = sorted(name for name in subdirectories if name != RUST_BUILD_DIR)
            files.extend(Path(directory) / name for name in sorted(names) if name.endswith(".rs"))
    return files


def read_rust_test_names(tree: Path) -> list[str]:
    names: list[str] = []
    for path in rust_source_files(tree):
        lines = path.read_text(encoding="utf-8").splitlines()
        for index, line in enumerate(lines):
            if line.strip() not in RUST_TEST_ATTRIBUTES:
                continue
            for following in lines[index + 1:index + 1 + RUST_FN_SEARCH_LINES]:
                match = RUST_FN_RE.match(following)
                if match:
                    names.append(match.group(1))
                    break
    return names


def build_inventory(tree: Path) -> Inventory:
    python_tests = read_python_tests(tree)
    rust_names = read_rust_test_names(tree)
    if not python_tests:
        raise InputError("Python 시험 함수 이 0개다")
    if not rust_names:
        raise InputError("Rust 시험 이 0개다")
    functions_by_file: dict[str, list[str]] = defaultdict(list)
    key_by_def_line: dict[tuple[str, int], tuple[str, str]] = {}
    keys_by_name: dict[str, set[tuple[str, str]]] = defaultdict(set)
    files_by_short_name: dict[str, set[str]] = defaultdict(set)
    for file_name, qualified, line in python_tests:
        key = (file_name, qualified)
        functions_by_file[file_name].append(qualified)
        key_by_def_line[(file_name, line)] = key
        keys_by_name[short_name(qualified)].add(key)
        keys_by_name[bare_name(qualified)].add(key)
        files_by_short_name[short_name(qualified)].add(file_name)
    return Inventory(
        keys=sorted((file_name, qualified) for file_name, qualified, _ in python_tests),
        functions_by_file=dict(functions_by_file),
        key_by_def_line=key_by_def_line,
        keys_by_name=dict(keys_by_name),
        files_by_short_name=dict(files_by_short_name),
        rust_names=set(rust_names),
        rust_count=len(rust_names),
    )


def ticket_title(path: Path) -> str:
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.startswith("title:"):
            return line[len("title:"):].strip()
    return ""


def read_tickets(board: Path) -> dict[str, bool]:
    """v2.0.0 티켓 번호 → 끝났는가(`done` 폴더)."""
    tickets_dir = board / "tickets"
    tickets: dict[str, bool] = {}
    for state_dir in sorted(tickets_dir.iterdir()):
        if state_dir.name == ROUNDS_DIR or not state_dir.is_dir():
            continue
        for path in sorted(state_dir.iterdir()):
            match = TICKET_FILE_RE.fullmatch(path.name)
            if not match or not path.is_file() or VERSION_MARK not in ticket_title(path):
                continue
            ticket = match.group(1)
            tickets[ticket] = tickets.get(ticket, False) or state_dir.name == DONE_STATE
    if not tickets:
        raise InputError("v2.0.0 티켓 이 0개다")
    return tickets


def round_files(board: Path, tickets: dict[str, bool]) -> list[tuple[str, str, Path]]:
    rounds_dir = board / "tickets" / ROUNDS_DIR
    found: list[tuple[str, str, Path]] = []
    for ticket_dir in sorted(rounds_dir.iterdir()):
        if not TICKET_DIR_RE.fullmatch(ticket_dir.name) or ticket_dir.name not in tickets:
            continue
        for path in sorted(ticket_dir.iterdir()):
            if ROUND_FILE_RE.fullmatch(path.name) and path.is_file():
                found.append((ticket_dir.name, path.name, path))
    if not found:
        raise InputError("라운드 파일 이 0개다")
    return found


# ---------------------------------------------------------------- 라운드 글 읽기


def categories_in(text: str) -> list[tuple[int, str, str]]:
    return [(match.start(), match.lastgroup, match.group(0)) for match in CATEGORY_RE.finditer(text)]


def split_cells(line: str) -> list[str]:
    stripped = line.strip()
    stripped = stripped[1:] if stripped.startswith("|") else stripped
    stripped = stripped[:-1] if stripped.endswith("|") else stripped
    cells: list[str] = []
    current = ""
    in_code = False
    for character in stripped:
        if character == "`":
            in_code = not in_code
        if character == "|" and not in_code:
            cells.append(current)
            current = ""
        else:
            current += character
    cells.append(current)
    return [cell.strip() for cell in cells]


def in_explanation(text: str, category_position: int, category_word: str, position: int) -> bool:
    """갈래 낱말 바로 뒤 괄호 `갈래(…`·`갈래[…` 안의 이름은 그 갈래의 설명이다."""
    after = text[category_position + len(category_word):position].lstrip()
    if not after or after[0] not in "([":
        return False
    closing = ")" if after[0] == "(" else "]"
    return closing not in after


class RoundReader:
    """라운드 파일 한 개를 읽어 인정한 행을 `Readings` 에 더한다."""

    def __init__(self, inventory: Inventory, readings: Readings, ticket: str, round_name: str):
        self.inventory = inventory
        self.readings = readings
        self.ticket = ticket
        self.round_name = round_name

    def where(self, line: int) -> str:
        return f"{self.ticket}/{self.round_name}:{line}"

    def files_in(self, text: str) -> list[tuple[int, str]]:
        found: list[tuple[int, str]] = []
        for match in FILE_TOKEN_RE.finditer(text):
            token = match.group(1)
            if "*" in token:
                found.extend((match.start(), name) for name in self.inventory.files if fnmatch.fnmatch(name, token))
            elif token in self.inventory.functions_by_file:
                found.append((match.start(), token))
        return found

    def names_in(self, text: str) -> list[tuple[int, str]]:
        found: list[tuple[int, str]] = []
        for match in IDENT_RE.finditer(text):
            token = match.group(0)
            base = token.rstrip("…*")
            if token.endswith(("…", "*")) and "_" in base and len(base) >= NAME_PATTERN_MIN_LENGTH:
                found.append((match.start(), token))
            elif base in self.inventory.keys_by_name:
                found.append((match.start(), base))
        return found

    def resolve(self, token: str, context_files: list[str], line: int) -> tuple[set[tuple[str, str]], bool]:
        """이름 토큰 → (함수들, 이름 꼴인가). 겹친 이름이면 빈 집합."""
        if token.endswith(("…", "*")):
            stem = token[:-1]
            keys = {
                (file_name, qualified)
                for file_name in context_files
                for qualified in self.inventory.functions_by_file[file_name]
                if short_name(qualified).startswith(stem) or short_name(qualified).startswith("test_" + stem)
            }
            return keys, True
        hits = self.inventory.keys_by_name.get(token, set())
        if context_files:
            inside = {hit for hit in hits if hit[0] in context_files}
            if inside:
                return inside, False
        if len({hit[0] for hit in hits}) == 1:
            return set(hits), False
        for hit in hits:
            self.readings.ambiguous[hit].add(self.where(line))
        return set(), False

    def credit(self, keys, line: int, category: tuple[int, str, str], receiver: str | None, text: str) -> None:
        for key in keys:
            self.readings.rows[key].append(
                Row(self.ticket, self.round_name, line, category[1], category[2], receiver, text)
            )

    def mention(self, keys, line: int) -> None:
        for key in keys:
            self.readings.mentions[key].add(self.where(line))

    def mention_names(self, text: str, context_files: list[str], line: int) -> None:
        for _position, token in self.names_in(text):
            keys, _pattern = self.resolve(token, context_files, line)
            self.mention(keys, line)

    def read(self, text: str) -> None:
        caption_files: list[str] = []
        header: list[str] | None = None
        in_table = False
        skipped_table = False
        for number, raw in enumerate(text.splitlines(), 1):
            line = raw.strip()
            if line.startswith("#"):
                caption_files, header, in_table = [], None, False
            if not line.startswith("|"):
                in_table, header = False, None
                caption_files = self.read_text_line(line, number, caption_files)
                continue
            if SEPARATOR_ROW_RE.match(line):
                in_table = True
                skipped_table = header is not None and bool(SKIPPED_TABLE_RE.search(" | ".join(header)))
                continue
            cells = split_cells(line)
            if not in_table:
                header = cells
                continue
            if header is None or skipped_table:
                self.mention_names(line, caption_files, number)
                continue
            self.read_table_row(header, cells, line, number, caption_files)

    def read_text_line(self, line: str, number: int, caption_files: list[str]) -> list[str]:
        """목록 줄(R4). 글 줄이면 표·줄 위 맥락 파일을 바꿔 돌려준다."""
        line_files = self.files_in(line)
        if line_files and not line.startswith(("-", "*")):
            caption_files = sorted({name for _position, name in line_files})
        tokens = self.names_in(line)
        if not tokens:
            return caption_files
        categories = categories_in(line)
        breaks = [match.end() for match in SENTENCE_BREAK_RE.finditer(line)]
        for position, token in tokens:
            sentence_start = max([cut for cut in breaks if cut <= position], default=0)
            before = [item for item in categories if sentence_start <= item[0] < position]
            context = [name for at, name in line_files if at < position][-1:] or caption_files
            keys, _pattern = self.resolve(token, context, number)
            if not keys:
                continue
            if before and in_explanation(line, before[-1][0], before[-1][2], position):
                before = []
            if not before:
                self.mention(keys, number)
                continue
            receivers = RECEIVER_RE.findall(line[before[-1][0]:position])
            self.credit(keys, number, before[-1], receivers[0] if receivers else None, line)
        return caption_files

    def read_table_row(self, header: list[str], cells: list[str], line: str, number: int,
                       caption_files: list[str]) -> None:
        category_columns = [
            index for index, title in enumerate(header)
            if CATEGORY_COLUMN_RE.search(title) and not EXCLUDED_COLUMN_RE.search(title)
        ]
        subject_columns = [
            index for index, title in enumerate(header)
            if SUBJECT_COLUMN_RE.search(title) and not EXCLUDED_COLUMN_RE.search(title)
            and index not in category_columns
        ]
        has_file_column = any(FILE_COLUMN_RE.search(title) for title in header)
        subject_in_category_header = any(SUBJECT_COLUMN_RE.search(header[index]) for index in category_columns)
        if not category_columns or not (subject_columns or has_file_column or subject_in_category_header):
            self.mention_names(line, caption_files, number)
            return
        file_columns = [
            index for index, title in enumerate(header)
            if FILE_COLUMN_RE.search(title) and index not in category_columns
        ]
        row_files = sorted({name for cell in cells for _position, name in self.files_in(cell)})
        file_column_files = sorted({
            name for index in file_columns if index < len(cells) for _position, name in self.files_in(cells[index])
        })
        context = file_column_files or caption_files or (row_files if len(row_files) == 1 else [])
        used = self.read_line_number_lists(line, number, file_column_files or row_files)
        used = self.read_cell_names(header, cells, line, number, context, category_columns, subject_columns) or used
        if not used:
            self.read_whole_file(header, cells, line, number, category_columns, subject_columns,
                                 file_columns, file_column_files)

    def read_line_number_lists(self, line: str, number: int, files: list[str]) -> bool:
        """줄 번호 목록(R7): `<갈래> <수>(<줄>, …)` 의 수가 그 파일의 `def` 줄과 같은 것만."""
        used = False
        for match in LINE_LIST_RE.finditer(line):
            keys = {
                self.inventory.key_by_def_line[(name, int(value))]
                for value in LINE_NUMBER_RE.findall(match.group(2))
                for name in files
                if (name, int(value)) in self.inventory.key_by_def_line
            }
            categories = categories_in(match.group(1))
            if keys and categories:
                self.credit(keys, number, categories[0], None, line)
                used = True
        return used

    def read_cell_names(self, header, cells, line, number, context, category_columns, subject_columns) -> bool:
        """함수 행(R1), 칸 안 이름 목록(R2), 제외 칸(R3), 이름 꼴(R5)."""
        used = False
        for index, cell in enumerate(cells):
            if index < len(header) and EXCLUDED_COLUMN_RE.search(header[index]):
                self.mention_names(cell, context, number)
                continue
            cell_files = self.files_in(cell)
            cell_categories = categories_in(cell)
            for position, token in self.names_in(cell):
                here = [name for at, name in cell_files if at < position][-1:]
                keys, _pattern = self.resolve(token, here or context, number)
                if not keys:
                    continue
                before = [item for item in cell_categories if item[0] < position]
                if before:
                    gap = cell[before[-1][0]:position]
                    if (SENTENCE_END_IN_CELL_RE.search(gap) or len(gap) > CELL_GAP_LIMIT
                            or in_explanation(cell, before[-1][0], before[-1][2], position)):
                        before = []
                if before:
                    receivers = RECEIVER_RE.findall(cell[before[-1][0]:position])
                    self.credit(keys, number, before[-1], receivers[0] if receivers else None, line)
                    used = True
                    continue
                if index not in subject_columns:
                    self.mention(keys, number)
                    continue
                source = [item for column in category_columns if column < len(cells)
                          for item in categories_in(cells[column])]
                if not source and any(column < len(cells) and cells[column].strip("` ") == "이 티켓"
                                      for column in category_columns):
                    source = [(0, MOVED, "이 티켓")]
                if not source:
                    self.mention(keys, number)
                    continue
                tail = " ".join(cells[other] for other in range(len(cells)) if other != index)
                receivers = RECEIVER_RE.findall(tail)
                self.credit(keys, number, source[0], receivers[0] if receivers else None, line)
                used = True
        return used

    def read_whole_file(self, header, cells, line, number, category_columns, subject_columns,
                        file_columns, file_column_files) -> None:
        """파일 통째(R6): 이름 없는 행이 네 조건을 모두 만족하면 그 파일 함수 전부."""
        categories = categories_in(" ".join(cells[1:]) if len(cells) > 1 else line)
        subject_indexes = subject_columns or [0]
        subject_files = sorted(
            {name for index in subject_indexes if index < len(cells) for _position, name in self.files_in(cells[index])}
            | set(file_column_files)
        )
        category_cell = next((cells[index] for index in category_columns if index < len(cells) and cells[index]), None)
        if category_cell is None and len(cells) > 1:
            category_cell = next((cell for cell in cells[1:] if categories_in(cell)), "")
        starts_with_category = bool(category_cell) and bool(categories_in(category_cell)) \
            and categories_in(category_cell)[0][0] == 0
        subject_text = " ".join(
            cells[index] for index in sorted(set(subject_indexes) | set(file_columns)) if index < len(cells)
        )
        leftover = WHOLE_FILE_LEFTOVER_RE.sub("", subject_text)
        if not (subject_files and len(categories) == 1 and starts_with_category and not leftover):
            return
        total = sum(len(self.inventory.functions_by_file[name]) for name in subject_files)
        numbers = {int(value) for value in re.findall(r"\d+", WHOLE_FILE_IGNORED_NUMBERS_RE.sub(" ", line))}
        if not numbers <= {total}:
            return
        keys = {(name, qualified) for name in subject_files for qualified in self.inventory.functions_by_file[name]}
        receivers = RECEIVER_RE.findall(line)
        self.credit(keys, number, categories[0], receivers[0] if receivers else None, line)


# ---------------------------------------------------------------- 판정 (설계 5.5절, 5.6절)


@dataclass(frozen=True)
class Verdict:
    """한 티켓 안에서 한 함수의 판정(이긴 라운드의 행)."""

    terminal: bool
    category: str
    word: str
    receiver: str | None
    rows: tuple[Row, ...]


def ticket_verdicts(rows: list[Row]) -> dict[str, Verdict]:
    by_ticket: dict[str, list[Row]] = defaultdict(list)
    for row in rows:
        by_ticket[row.ticket].append(row)
    verdicts: dict[str, Verdict] = {}
    for ticket, ticket_rows in by_ticket.items():
        last = max(row.ordinal for row in ticket_rows)
        winning = sorted((row for row in ticket_rows if row.ordinal == last), key=lambda row: (row.round_name, row.line))
        terminal = [row for row in winning if row.category in TERMINAL]
        if terminal:
            verdicts[ticket] = Verdict(True, terminal[0].category, terminal[0].word, None, tuple(winning))
        else:
            latest = winning[-1]
            verdicts[ticket] = Verdict(False, latest.category, latest.word, latest.receiver, tuple(winning))
    return verdicts


def rust_references(text: str, python_files: set[str]) -> tuple[list[str], list[str]]:
    """행 글의 `…::이름` 가리킴 → (모든 이름, Rust 시험 자리 꼴의 이름)."""
    loose: list[str] = []
    strict: list[str] = []
    for match in PATH_REFERENCE_RE.finditer(text):
        segments = match.group(0).split("::")
        if segments[0].endswith(".py") or segments[0] + ".py" in python_files:
            continue
        last = segments[-1]
        if not RUST_TEST_NAME_RE.fullmatch(last) or last.startswith("test_"):
            continue
        loose.append(last)
        if segments[0].endswith(".rs") or segments[0].endswith("_tests") or "tests" in segments[:-1]:
            strict.append(last)
    return loose, strict


@dataclass
class Report:
    python_count: int
    python_file_count: int
    rust_count: int
    round_count: int
    ticket_count: int
    done_count: int
    closed: dict[str, int]
    stage9: int
    chain_open: int
    rust_missing: int
    unnamed: int
    listing: list[tuple[str, str, str]]

    def summary_lines(self) -> list[str]:
        closed_total = sum(self.closed.values())
        return [
            f"Python 시험 함수 {self.python_count} (파일 {self.python_file_count})",
            f"Rust 시험 {self.rust_count}",
            f"라운드 파일 {self.round_count} (v2.0.0 티켓 {self.ticket_count}, 끝난 티켓 {self.done_count})",
            f"닫힘 {closed_total} ({CLOSED_DONE} {self.closed[CLOSED_DONE]}, "
            f"{CLOSED_SAME_NAME} {self.closed[CLOSED_SAME_NAME]}, {CLOSED_ACTIVE} {self.closed[CLOSED_ACTIVE]})",
            f"{STAGE9_HANDED} {self.stage9}",
            f"{CHAIN_OPEN} {self.chain_open}",
            f"{RUST_MISSING} {self.rust_missing}",
            f"이름 없는 시험 {self.unnamed}",
        ]


def key_text(key: tuple[str, str]) -> str:
    return f"{key[0]}::{key[1]}"


def handover_clue(verdicts: dict[str, Verdict]) -> str:
    ticket = max(verdicts, key=lambda name: int(name[2:]))
    verdict = verdicts[ticket]
    return f"{ticket} {verdict.word} {verdict.receiver or '-'}"


def unnamed_clue(key: tuple[str, str], readings: Readings) -> str:
    clues = sorted(f"이름만 나옴 {place}" for place in readings.mentions.get(key, ()))
    clues += sorted(f"겹친 이름 {place}" for place in readings.ambiguous.get(key, ()))
    return ", ".join(clues[:CLUE_LIMIT])


def judge(inventory: Inventory, readings: Readings, tickets: dict[str, bool], round_count: int) -> Report:
    done = {ticket for ticket, finished in tickets.items() if finished}
    python_files = set(inventory.functions_by_file)
    verdicts = {key: ticket_verdicts(rows) for key, rows in readings.rows.items()}

    def same_name(key: tuple[str, str]) -> bool:
        return len(inventory.files_by_short_name[short_name(key[1])]) == 1 and bare_name(key[1]) in inventory.rust_names

    closed = {CLOSED_DONE: 0, CLOSED_SAME_NAME: 0, CLOSED_ACTIVE: 0}
    counts = {STAGE9_HANDED: 0, CHAIN_OPEN: 0, UNNAMED: 0}
    listing: list[tuple[str, str, str]] = []
    for key in inventory.keys:
        key_verdicts = verdicts.get(key, {})
        if any(ticket in done and verdict.terminal for ticket, verdict in key_verdicts.items()):
            closed[CLOSED_DONE] += 1
        elif same_name(key):
            closed[CLOSED_SAME_NAME] += 1
        elif any(ticket not in done and verdict.terminal for ticket, verdict in key_verdicts.items()):
            closed[CLOSED_ACTIVE] += 1
        elif any(verdict.category == HANDED and verdict.receiver and STAGE9_TICKET_RE.fullmatch(verdict.receiver)
                 and verdict.receiver != THIS_TICKET_CODE for verdict in key_verdicts.values()):
            counts[STAGE9_HANDED] += 1
            listing.append((STAGE9_HANDED, key_text(key), handover_clue(key_verdicts)))
        elif key_verdicts:
            counts[CHAIN_OPEN] += 1
            listing.append((CHAIN_OPEN, key_text(key), handover_clue(key_verdicts)))
        else:
            counts[UNNAMED] += 1
            listing.append((UNNAMED, key_text(key), unnamed_clue(key, readings)))

    missing_keys: set[tuple[str, str]] = set()
    text_only: dict[str, list[tuple[tuple[str, str], Row]]] = defaultdict(list)
    for key in inventory.keys:
        key_verdicts = verdicts.get(key, {})
        for ticket in sorted(key_verdicts):
            verdict = key_verdicts[ticket]
            if ticket not in done or not verdict.terminal or verdict.category not in MOVED_LIKE:
                continue
            loose: list[str] = []
            strict: list[str] = []
            for row in verdict.rows:
                row_loose, row_strict = rust_references(row.text, python_files)
                loose += row_loose
                strict += row_strict
            if any(name in inventory.rust_names for name in loose) or same_name(key):
                continue
            if not strict:
                text_only[ticket].append((key, verdict.rows[0]))
                continue
            if confirmed_elsewhere(ticket, key_verdicts, inventory, python_files):
                continue
            missing_keys.add(key)
            listing.append((RUST_MISSING, key_text(key), f"{ticket} {strict[0]}"))
    for ticket in sorted(text_only):
        entries = sorted(text_only[ticket], key=lambda entry: entry[0])
        total = len(entries)
        picks = range(total) if total <= SAMPLE_SIZE else sorted({(i * total) // SAMPLE_SIZE for i in range(SAMPLE_SIZE)})
        for index in picks:
            key, row = entries[index]
            listing.append((SAMPLE, key_text(key), f"{row.ticket}/{row.round_name}:{row.line}"))

    listing.sort(key=lambda item: (LIST_ORDER.index(item[0]), item[1], item[2]))
    return Report(
        python_count=len(inventory.keys),
        python_file_count=len(inventory.functions_by_file),
        rust_count=inventory.rust_count,
        round_count=round_count,
        ticket_count=len(tickets),
        done_count=len(done),
        closed=closed,
        stage9=counts[STAGE9_HANDED],
        chain_open=counts[CHAIN_OPEN],
        rust_missing=len(missing_keys),
        unnamed=counts[UNNAMED],
        listing=listing,
    )


def confirmed_elsewhere(ticket: str, key_verdicts: dict[str, Verdict], inventory: Inventory,
                        python_files: set[str]) -> bool:
    """다른 티켓의 이긴 행이 옮기지 않음이거나 있는 Rust 시험을 가리키면 확인됨."""
    for other, verdict in key_verdicts.items():
        if other == ticket or not verdict.terminal:
            continue
        if verdict.category in NOT_MOVED_LIKE:
            return True
        names = [name for row in verdict.rows for name in rust_references(row.text, python_files)[0]]
        if any(name in inventory.rust_names for name in names):
            return True
    return False


# ---------------------------------------------------------------- 명령


def build_report(board: Path, tree: Path) -> Report:
    if not (board / "tickets" / ROUNDS_DIR).is_dir():
        raise InputError(f"board 폴더가 아니다: {board}")
    inventory = build_inventory(tree)
    tickets = read_tickets(board)
    rounds = round_files(board, tickets)
    readings = Readings()
    for ticket, round_name, path in rounds:
        RoundReader(inventory, readings, ticket, round_name).read(path.read_text(encoding="utf-8"))
    return judge(inventory, readings, tickets, len(rounds))


def write_text(stream, text: str) -> None:
    stream.buffer.write(text.encode("utf-8"))
    stream.flush()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Python 시험 대응 확인 (v2.0.0 R9-04)")
    parser.add_argument("--board", required=True, help="PM 홈의 .project_manager/board 폴더")
    parser.add_argument("--tree", default=str(Path(__file__).resolve().parent.parent), help="공개 제품 뿌리")
    parser.add_argument("--list", action="store_true", help="남은 시험과 표본 목록을 요약 앞에 낸다")
    parser.add_argument("--final", action="store_true", help="끝 조건을 판정한다")
    args = parser.parse_args(argv)
    try:
        report = build_report(Path(args.board), Path(args.tree))
    except InputError as exc:
        write_text(sys.stderr, f"오류: {exc}\n")
        return 1
    lines: list[str] = []
    if args.list:
        lines += [f"{kind}\t{name}\t{clue}" for kind, name, clue in report.listing]
    lines += report.summary_lines()
    write_text(sys.stdout, "\n".join(lines) + "\n")
    if args.final and (report.chain_open or report.rust_missing or report.unnamed):
        write_text(
            sys.stderr,
            f"끝 조건 미충족: {CHAIN_OPEN} {report.chain_open}, {RUST_MISSING} {report.rust_missing}, "
            f"이름 없는 시험 {report.unnamed}\n",
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
