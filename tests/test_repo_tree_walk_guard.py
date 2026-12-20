"""repo-owned 열거 공용 함수를 우회하는 재귀 tree-walk 등가 API 재발 방지 정적 가드."""

from __future__ import annotations

import ast
from collections import Counter
from dataclasses import dataclass
from pathlib import Path

import pytest


REPO = Path(__file__).resolve().parents[1]
WalkKey = tuple[str, str, str, str]


@dataclass(frozen=True)
class WalkException:
    reason: str
    expected_count: int = 1


# 아직 공용 함수로 전환하지 않은 repo 인벤토리 소비처. 담당 티켓이 전환할 때 코드와 이 예외를
# 함께 지운다. 키 = (repo-relative 파일, 함수, 호출 종류, 첫 인자 AST).
MIGRATION_EXCEPTIONS: dict[WalkKey, WalkException] = {
    (
        "tests/test_template_ignore_files_tracked.py",
        "_ondisk_ignore_relpaths",
        "rglob",
        "'*'",
    ): WalkException(
        "실 디스크의 ignored 미추적 ignore 규칙 파일 검출이 판정의 본질이라 OWNED "
        "(--exclude-standard)로는 자기-은닉 결함이 누락됨; T-0492 sensitivity가 이를 고정"),
}


# repo 소유 인벤토리가 아닌 닫힌 트리 관리/fixture 판정과 canonical 공용 함수 자체. 새 호출은 이
# 기록에 사유와 기대 개수를 명시하지 않는 한 red다.
REVIEWED_NON_INVENTORY_EXCEPTIONS: dict[WalkKey, WalkException] = {
    (
        "tests/test_tests_text_io_discipline.py",
        "test_path_read_write_text_calls_declare_encoding",
        "rglob",
        "'*.py'",
    ): WalkException(
        "닫힌 tests/ Python 소스의 encoding 규율 전수 검사 — repo 소유 인벤토리가 아니라 "
        "정적 테스트 소스 자체가 판정 대상"
    ),
    (
        "tests/test_tests_windows_portability_discipline.py",
        "test_tests_do_not_mutate_the_global_os_name",
        "rglob",
        "'*.py'",
    ): WalkException(
        "닫힌 tests/ Python 소스의 전역 os.name 변이 전수 검사 — repo 소유 인벤토리가 아니라 "
        "정적 테스트 소스 자체가 판정 대상(T-0741)"
    ),
    (
        "tests/test_tests_windows_portability_discipline.py",
        "test_tests_python_child_subprocess_calls_declare_encoding",
        "rglob",
        "'*.py'",
    ): WalkException(
        "닫힌 tests/ Python 소스의 python 자식 subprocess encoding 규율 전수 검사 — repo 소유 "
        "인벤토리가 아니라 정적 테스트 소스 자체가 판정 대상(T-0741)"
    ),
    (
        "tests/test_pm_delegate_rounds.py",
        "test_no_role_round_limit_symbol_remains",
        "rglob",
        "'*.py'",
    ): WalkException(
        "닫힌 엔진·tests Python 소스의 삭제 심볼 전수 검사 — repo 소유 인벤토리가 아니라 "
        "정적 소스 자체가 판정 대상(T-0901 · 지운 역할별 라운드 상한 이름의 재발 방지)"
    ),
    (
        "tests/test_pm_update_opencode.py",
        "test_templates_do_not_ship_github_workflows",
        "rglob",
        "'*'",
    ): WalkException(
        "templates/*/.github/workflows라는 닫힌 출하 금지 범위에 실파일이 0개임을 검증"
    ),
    (
        "tests/test_template_scaffold_parity.py",
        "_unresolved_wiki_links",
        "rglob",
        "'*.md'",
    ): WalkException("출하 wiki 전 파일 링크 해소 검증 — 대상 열거 자체가 판정의 본질"),
    (
        "tests/test_pm_update_url_cache.py",
        "_snapshot",
        "rglob",
        "'*'",
    ): WalkException(
        "비-git tmp dest 트리의 실행 전후 파일 복사본 — clone/fetch 실패가 dest 를 한 바이트도 "
        "건드리지 않았음을 파일 단위로 재는 것이 판정의 본질이다(T-0908). repo-owned 공용 함수는 "
        "git 추적분만 세어 이 트리에서 0건을 낸다."
    ),
    (
        "tests/test_pm_config_status_json.py",
        "_tree_digest",
        "rglob",
        "'*'",
    ): WalkException(
        "tmp PM 홈 `.project_manager/` 픽스처 트리의 조회 전후 해시 — 읽기 전용 JSON 경로가 "
        "파일을 만들지도 고치지도 않았음을 재는 것이 판정의 본질이다(T-0907). repo-owned 공용 함수는 "
        "git 추적분만 세어 조회가 새로 만든 미추적 파일을 놓친다."
    ),
    (
        "tests/_manager_home.py",
        "tree_snapshot",
        "rglob",
        "'*'",
    ): WalkException(
        "tmp PM 홈 트리의 조회·저장 전후 파일별 해시 — 관리자가 직접 쓰는 파일이 local.conf "
        "하나뿐임을 이름 단위로 재는 것이 판정의 본질이다(T-0911). repo-owned 공용 함수는 git "
        "추적분만 세어 저장이 만든 미추적 락 파일과 tmp 홈 전체를 놓친다."
    ),
    (
        "tests/conftest.py",
        "_snapshot_repo_board_outputs",
        "rglob",
        "'*'",
    ): WalkException(
        "라이브 board 소유 루트의 세션 전후 복사본 — 산출 파일명을 나열하지 않고 소유 루트를 "
        "단일 진실로 두는 것이 오염 검출의 본질이다(T-0654 세션 가드). repo-owned 공용 함수는 "
        "git 추적분만 세어 테스트가 새로 만든 미추적 산출을 놓친다."
    ),
    (
        ".project_manager/tools/pm_engine/infra/repo_files.py",
        "list_repo_owned_entries",
        "rglob",
        "'*'",
    ): WalkException("canonical 공용 함수의 loud filesystem fallback 구현"),
    (
        ".project_manager/tools/pm_engine/infra/doc_page_store.py",
        "load_pages",
        "rglob",
        "'*.md'",
    ): WalkException("인스턴스가 관리하는 domain 페이지 디렉토리만 읽는 좁은 페이지 로더"),
    (
        ".project_manager/tools/pm_engine/cli/board_prefix.py",
        "collect_rewrite_targets",
        "rglob",
        "'*.md'",
    ): WalkException("board/wiki/log 엔진 관리 디렉토리의 ID rewrite 대상만 열거"),
    (
        ".project_manager/tools/pm_engine/app/wikilink_lint.py",
        "_collect_wikilink_files",
        "rglob",
        "'*.md'",
    ): WalkException("wiki/tickets/adapter scaffold라는 닫힌 엔진 관리 문서 집합만 열거", 3),
    (
        ".project_manager/tools/pm_engine/app/render_lint.py",
        "lint_render_leak",
        "rglob",
        "'*'",
    ): WalkException("engine.manifest @render가 선언한 닫힌 경로만 검사"),
    (
        "tests/_engine_tree.py",
        "engine_python_files",
        "rglob",
        "'*.py'",
    ): WalkException(
        "엔진 전수 규율 스캔의 단일 열거 — 평면 진입 파일과 `pm_engine/` 패키지 모듈을 함께 본다. "
        "repo-owned 공용 함수는 git 추적분만 세어 아직 추적되지 않은 엔진 코드를 놓친다."
    ),
    (
        "tests/test_repo_tree_walk_guard.py",
        "_walk_calls",
        "rglob",
        "'*.py'",
    ): WalkException("정적 가드가 guarded 하위 디렉토리의 Python 파일 자체를 재귀 발견"),
    (
        "tests/test_entry_doc_migration.py",
        "test_scenario_unmodified_auto_migrate",
        "rglob",
        "'AGENTS.md'",
    ): WalkException("tmp_path adopter에서 migrate가 생성한 중앙 백업 fixture만 검증"),
    (
        "tests/test_fresh_adopter_e2e.py",
        "test_fresh_adopter_excludes_framework_internal_readme",
        "rglob",
        "'*.md'",
    ): WalkException("tmp_path에 fresh import한 adopter fixture의 dangling 문서 링크만 검증"),
    (
        "tests/test_fresh_adopter_e2e.py",
        "_snapshot_tree",
        "rglob",
        "'*'",
    ): WalkException("tmp_path에 생성한 adopter fixture의 add-harness 전후 바이트 복사본"),
    (
        "tests/test_pm_update.py",
        "test_fresh_adopter_card_model_follows_delegate_conf_across_updates",
        "rglob",
        "'*'",
    ): WalkException(
        "tmp_path fresh import 산출물(`.claude/`)에 미해소 `{{…}}` 토큰이 남았는지 전수 검사 — "
        "repo 소유 인벤토리가 아니라 그 fixture 트리 자체가 판정 대상(T-0731 카드 model 토큰 leak 0)"
    ),
    (
        "tests/test_fresh_adopter_e2e.py",
        "test_fresh_opencode_adopter_engine_mutate_propagates_and_render_drift0",
        "rglob",
        "'*'",
    ): WalkException(
        "tmp_path adopter fixture를 CRLF 체크아웃 등가로 재표기하고(1회) 전파 트리 바이트를 "
        "재기록 여부 대조용으로 복사해 둔다(1회). repo 소유 인벤토리가 아니라 그 fixture 트리 "
        "자체가 판정 대상이라 공용 함수가 답할 수 있는 질문이 아니다",
        expected_count=2,
    ),
    (
        "tests/test_pm_import.py",
        "_grep_token_files",
        "rglob",
        "'*'",
    ): WalkException("tmp_path import/add-harness 산출 fixture의 토큰 잔존만 검사"),
    (
        "tests/test_pm_import.py",
        "_opencode_dest_with_token",
        "rglob",
        "'*'",
    ): WalkException("tmp_path에 import한 opencode fixture를 토큰 치환 전 상태로 되돌리는 테스트 준비"),
    (
        "tests/test_pm_import.py",
        "_copied_relpaths_of",
        "rglob",
        "'*'",
    ): WalkException("tmp_path import fixture 전체를 함수 단위 copied_relpaths 입력으로 모델링"),
    (
        "tests/test_pm_import.py",
        "test_add_harness_apply_claude_creates_adapter_and_preserves_devstate",
        "rglob",
        "'SKILL.md'",
    ): WalkException("tmp_path live-instance fixture의 add-harness 전 스킬 바이트 복사본"),
    (
        "tests/test_pm_import.py",
        "test_non_git_target_all_central_backup_no_siblings",
        "rglob",
        "'*.backup.*'",
    ): WalkException("tmp_path non-git adopter fixture에 분산 형제 백업이 생기지 않았음을 검증"),
    (
        "tests/test_pm_import.py",
        "test_add_harness_apply_refresh_backs_up_and_stays_scoped",
        "rglob",
        "'agents/pm.md'",
    ): WalkException("tmp_path refresh fixture가 만든 중앙 backup 산출물만 검증"),
    (
        "tests/test_pm_import.py",
        "test_add_harness_opencode_added_harness_cross_ns_skills_by_host",
        "rglob",
        "'SKILL.md'",
    ): WalkException("tmp_path host fixture에 add-harness가 landing한 cross-namespace 스킬을 검증"),
    (
        "tests/test_pm_import.py",
        "test_codex_scaffold_no_unresolved_token_leak",
        "rglob",
        "'*'",
    ): WalkException("tmp_path에 fresh import한 codex scaffold fixture의 토큰 leak만 검증"),
    (
        "tests/test_pm_import.py",
        "_lite_md_files",
        "rglob",
        "'*.lite.md'",
    ): WalkException("tmp_path import fixture에 배치 후 남은 lite 변종이 없는지 검증"),
    (
        "tests/test_pm_import.py",
        "test_import_excludes_pycache",
        "rglob",
        "'__pycache__'",
    ): WalkException("tmp_path import fixture에서 제외돼야 할 cache 디렉토리 산출만 검증"),
    (
        "tests/test_pm_import.py",
        "test_import_excludes_pycache",
        "rglob",
        "'*.pyc'",
    ): WalkException("tmp_path import fixture에서 제외돼야 할 bytecode 산출만 검증"),
    (
        "tests/test_pm_import.py",
        "test_add_harness_codex_refresh_quietly_preserves_identical_instance_config",
        "rglob",
        "Path(rel).name",
    ): WalkException("tmp_path refresh fixture가 불필요한 config backup을 만들지 않았음을 검증"),
    (
        "tests/test_pm_import.py",
        "test_add_harness_apply_zero_operational_token_leak",
        "rglob",
        "'*'",
    ): WalkException("tmp_path add-harness fixture의 각 landing namespace가 nonempty인지 검증"),
    (
        "tests/test_board_lifecycle_rejections.py",
        "_tickets_tree_snapshot",
        "rglob",
        "'*'",
    ): WalkException(
        "tmp_path 합성 tickets 트리(비-git)의 거부 전후 전수 바이트 복사본 — 판정이 '거부인데 "
        "파일이 하나라도 생기거나 옮겨지지 않았다'라 전수 열거가 본질이고, repo-owned 공용 함수는 "
        "git 추적분만 세어 거부가 새로 만든 미추적 산출을 놓친다(conftest 세션 복사본과 같은 기준)"),
    (
        "tests/test_pm_update.py",
        "_landed",
        "rglob",
        "'*'",
    ): WalkException(
        "tmp_path 합성 dest fixture에 **무엇이 착지했는가** 전수 확인 — 경로 스코프의 판정이 "
        "'요청 밖 파일이 하나도 안 왔다'라 열거 자체가 본질(공용 함수 열거로는 미착지 증명 불가)"),
    (
        "tests/test_pm_update.py",
        "_tree_digest",
        "rglob",
        "'*'",
    ): WalkException(
        "tmp_path 합성 dest fixture의 read-only 불변식 복사본 — `--changes` 판정이 '어떤 파일도 "
        "추가/수정되지 않았다'라 전수 해시가 본질(좁힌 열거는 예기치 못한 write를 놓친다)"),
    (
        "tests/test_adapter_token_substitution.py",
        "_token_leaks",
        "rglob",
        "'*'",
    ): WalkException("tmp_path에 fresh import한 adapter fixture의 치환 결과만 검사"),
    (
        "tests/test_s9_hook_declarations.py",
        "_tree_bytes",
        "rglob",
        "'*'",
    ): WalkException(
        "tmp_path 합성 상류 checkout의 read-only 불변식 복사본 — 선언 조회가 '어떤 파일도 추가/수정하지 "
        "않았다'가 판정 대상이라 전수 bytes 가 본질(좁힌 열거는 예기치 못한 write를 놓친다)"),
    (
        "tests/test_s9_hook_declarations.py",
        "_listing_child",
        "rglob",
        "'*'",
    ): WalkException(
        "실행 Home 임시 루트에 엔진이 만든 staging 트리(repo 아님)의 파일 목록 — 원문만 내려가고 "
        "바이트코드 캐시가 섞이지 않았는지가 판정 대상"),
    (
        "tests/rust_port_check.py",
        "rust_source_files",
        "os.walk",
        "base",
    ): WalkException(
        "Python 시험 대응 확인(T-1160)의 Rust 시험 이름 전수 — `--tree` 로 받은 트리(git 없는 시험용 "
        "tmp 트리 포함)의 crates/·manager-rs/ 아래 .rs 전부가 판정 대상이라 git 추적분 열거로는 "
        "tmp 트리에서 0건이 된다. R9-05 가 도구와 함께 지운다"),
}

ALL_EXCEPTIONS = {**MIGRATION_EXCEPTIONS, **REVIEWED_NON_INVENTORY_EXCEPTIONS}


class _WalkVisitor(ast.NodeVisitor):
    def __init__(self, relative: str) -> None:
        self.relative = relative
        self.functions: list[str] = []
        self.calls: list[WalkKey] = []
        self.os_modules: set[str] = {"os"}
        self.ast_modules: set[str] = {"ast"}
        self.glob_modules: set[str] = {"glob"}
        self.os_walk_functions: set[str] = set()
        self.os_fwalk_functions: set[str] = set()
        self.glob_functions: set[str] = set()
        self.iglob_functions: set[str] = set()

    def visit_Import(self, node: ast.Import) -> None:
        for alias in node.names:
            local = alias.asname or alias.name
            if alias.name == "os":
                self.os_modules.add(local)
            elif alias.name == "ast":
                self.ast_modules.add(local)
            elif alias.name == "glob":
                self.glob_modules.add(local)
        self.generic_visit(node)

    def visit_ImportFrom(self, node: ast.ImportFrom) -> None:
        for alias in node.names:
            local = alias.asname or alias.name
            if node.module == "os" and alias.name == "walk":
                self.os_walk_functions.add(local)
            elif node.module == "os" and alias.name == "fwalk":
                self.os_fwalk_functions.add(local)
            elif node.module == "glob" and alias.name == "glob":
                self.glob_functions.add(local)
            elif node.module == "glob" and alias.name == "iglob":
                self.iglob_functions.add(local)
        self.generic_visit(node)

    def visit_FunctionDef(self, node: ast.FunctionDef) -> None:
        self.functions.append(node.name)
        self.generic_visit(node)
        self.functions.pop()

    visit_AsyncFunctionDef = visit_FunctionDef

    def visit_Call(self, node: ast.Call) -> None:
        kind = None
        if isinstance(node.func, ast.Attribute) and node.func.attr == "rglob":
            kind = "rglob"
        elif (
            isinstance(node.func, ast.Attribute)
            and node.func.attr == "walk"
            and isinstance(node.func.value, ast.Name)
            and node.func.value.id in self.os_modules
        ):
            kind = "os.walk"
        elif (
            isinstance(node.func, ast.Name)
            and node.func.id in self.os_walk_functions
        ):
            kind = "os.walk"
        elif (
            isinstance(node.func, ast.Attribute)
            and node.func.attr == "fwalk"
            and isinstance(node.func.value, ast.Name)
            and node.func.value.id in self.os_modules
        ):
            kind = "os.fwalk"
        elif (
            isinstance(node.func, ast.Name)
            and node.func.id in self.os_fwalk_functions
        ):
            kind = "os.fwalk"
        elif (
            isinstance(node.func, ast.Attribute)
            and node.func.attr == "walk"
            and not (
                isinstance(node.func.value, ast.Name)
                and node.func.value.id in self.ast_modules
            )
        ):
            kind = "Path.walk"
        elif recursive_glob_kind := self._recursive_glob_kind(node):
            kind = recursive_glob_kind
        elif self._is_recursive_path_glob_call(node):
            kind = "Path.glob(recursive pattern)"
        if kind is not None:
            argument = ast.unparse(node.args[0]) if node.args else ""
            function = self.functions[-1] if self.functions else "<module>"
            self.calls.append((self.relative, function, kind, argument))
        self.generic_visit(node)

    def _recursive_glob_kind(self, node: ast.Call) -> str | None:
        if isinstance(node.func, ast.Attribute):
            if not (
                isinstance(node.func.value, ast.Name)
                and node.func.value.id in self.glob_modules
                and node.func.attr in {"glob", "iglob"}
            ):
                return None
            function_name = node.func.attr
        else:
            if not isinstance(node.func, ast.Name):
                return None
            if node.func.id in self.glob_functions:
                function_name = "glob"
            elif node.func.id in self.iglob_functions:
                function_name = "iglob"
            else:
                return None
        recursive = any(
            keyword.arg == "recursive"
            and isinstance(keyword.value, ast.Constant)
            and keyword.value.value is True
            for keyword in node.keywords
        )
        return f"glob.{function_name}(recursive=True)" if recursive else None

    def _is_recursive_path_glob_call(self, node: ast.Call) -> bool:
        if not (
            isinstance(node.func, ast.Attribute)
            and node.func.attr == "glob"
            and node.args
            and isinstance(node.args[0], ast.Constant)
            and isinstance(node.args[0].value, str)
        ):
            return False
        pattern_parts = node.args[0].value.replace("\\", "/").split("/")
        return "**" in pattern_parts


def _walk_calls(repo_root: Path) -> list[WalkKey]:
    calls: list[WalkKey] = []
    for relative_dir in (".project_manager/tools", "scripts", "tests"):
        directory = repo_root / relative_dir
        if not directory.is_dir():
            continue
        for path in sorted(directory.rglob("*.py")):
            visitor = _WalkVisitor(path.relative_to(repo_root).as_posix())
            visitor.visit(ast.parse(path.read_text(encoding="utf-8"), filename=str(path)))
            calls.extend(visitor.calls)
    return calls


def _audit(repo_root: Path, exceptions: dict[WalkKey, WalkException] = ALL_EXCEPTIONS):
    actual = Counter(_walk_calls(repo_root))
    expected = Counter({
        key: exception.expected_count
        for key, exception in exceptions.items()
    })
    unauthorized = actual - expected
    stale_or_count_mismatch = expected - actual
    blank_reasons = [
        key for key, exception in exceptions.items() if not exception.reason.strip()
    ]
    return unauthorized, stale_or_count_mismatch, blank_reasons


def test_repo_tree_walks_have_reviewed_nonempty_exceptions_only():
    unauthorized, stale, blank = _audit(REPO)
    assert not blank, f"repo tree walk 예외 사유가 비어 있음: {blank}"
    assert not unauthorized, (
        "repo-owned 열거 공용 함수를 우회한 신규 재귀 tree-walk 호출: "
        f"{list(unauthorized.elements())}"
    )
    assert not stale, (
        "사라졌거나 개수가 바뀐 repo tree walk 예외를 기록에서 제거/재검토하라: "
        f"{list(stale.elements())}"
    )


@pytest.mark.parametrize(
    ("filename", "body", "kind"),
    [
        ("future_tool.py", "def collect(root):\n    return root.rglob('*')\n", "rglob"),
        ("future_script.py", "import os\ndef collect(root):\n    return os.walk(root)\n", "os.walk"),
        (
            "future_os_alias.py",
            "import os as operating\ndef collect(root):\n    return operating.walk(root)\n",
            "os.walk",
        ),
        (
            "future_from_os.py",
            "from os import walk as tree_walk\ndef collect(root):\n    return tree_walk(root)\n",
            "os.walk",
        ),
        (
            "future_path_walk.py",
            "from pathlib import Path\ndef collect(root):\n    return Path(root).walk()\n",
            "Path.walk",
        ),
        (
            "future_recursive_glob.py",
            "import glob\ndef collect(root):\n"
            "    return glob.glob(str(root / '**' / '*.md'), recursive=True)\n",
            "glob.glob(recursive=True)",
        ),
        (
            "future_recursive_iglob.py",
            "import glob\ndef collect(root):\n"
            "    return glob.iglob(str(root / '**' / '*.md'), recursive=True)\n",
            "glob.iglob(recursive=True)",
        ),
        (
            "future_path_glob.py",
            "def collect(root):\n    return root.glob('**/*')\n",
            "Path.glob(recursive pattern)",
        ),
        (
            "future_fwalk.py",
            "import os\ndef collect(root):\n    return os.fwalk(root)\n",
            "os.fwalk",
        ),
        ("test_future_inventory.py", "def collect(root):\n    return root.rglob('*.md')\n", "rglob"),
    ],
)
def test_guard_sensitivity_rejects_new_walk_in_any_guarded_class(
        tmp_path, filename, body, kind):
    relative_dir = (
        "tests" if filename.startswith("test_")
        else "scripts" if "script" in filename
        else ".project_manager/tools"
    )
    target = tmp_path / relative_dir / filename
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(body, encoding="utf-8")

    unauthorized, _stale, _blank = _audit(tmp_path, exceptions={})

    assert any(key[2] == kind and key[0].endswith(filename) for key in unauthorized)


def test_guard_recursively_scans_nested_python_files(tmp_path):
    target = tmp_path / "tests" / "data" / "nested" / "inventory.py"
    target.parent.mkdir(parents=True)
    target.write_text(
        "def collect(root):\n    return root.rglob('*.md')\n",
        encoding="utf-8",
    )

    unauthorized, _stale, _blank = _audit(tmp_path, exceptions={})

    assert (
        "tests/data/nested/inventory.py",
        "collect",
        "rglob",
        "'*.md'",
    ) in unauthorized


@pytest.mark.parametrize(
    ("key", "body"),
    [
        (
            (
                "tests/test_pm_render.py",
                "test_adapter_surfaces_no_machine_variant_tokens",
                "rglob",
                "'*.md'",
            ),
            "def test_adapter_surfaces_no_machine_variant_tokens(surface):\n"
            "    return surface.rglob('*.md')\n",
        ),
        (
            (
                "tests/test_adapter_session_identity.py",
                "_scanned_files",
                "rglob",
                "'*.md'",
            ),
            "def _scanned_files(d):\n    return d.rglob('*.md')\n",
        ),
        (
            (
                "tests/test_adapter_free_form_free.py",
                "test_render_scoped_dir_present_and_nonempty",
                "rglob",
                "'*'",
            ),
            "def test_render_scoped_dir_present_and_nonempty(d):\n"
            "    return d.rglob('*')\n",
        ),
        (
            (
                "tests/test_adapter_free_form_free.py",
                "_render_scoped_text_files",
                "rglob",
                "'*'",
            ),
            "def _render_scoped_text_files(d):\n    return d.rglob('*')\n",
        ),
        (
            (
                "tests/test_manifest_template_parity.py",
                "_expand_manifest_files",
                "rglob",
                "'*'",
            ),
            "def _expand_manifest_files(p):\n    return p.rglob('*')\n",
        ),
        (
            (
                "tests/test_flag_unification_parity.py",
                "_scan_paths_for_old_flags",
                "rglob",
                "'*.md'",
            ),
            "def _scan_paths_for_old_flags(base):\n    return base.rglob('*.md')\n",
        ),
        (
            (
                "tests/test_settings_hygiene.py",
                "_long_engine_command_markdown",
                "rglob",
                "'*.md'",
            ),
            "def _long_engine_command_markdown(root):\n    return root.rglob('*.md')\n",
        ),
        (
            (
                "tests/test_pm_handoff_shipping.py",
                "_expand_manifest_shipping_paths",
                "os.walk",
                "abs_p",
            ),
            "import os\n"
            "def _expand_manifest_shipping_paths(abs_p):\n"
            "    return os.walk(abs_p)\n",
        ),
        (
            (
                "tests/test_opencode_command_skill_pairing.py",
                "_skill_files",
                "rglob",
                "'SKILL.md'",
            ),
            "def _skill_files(base):\n    return base.rglob('SKILL.md')\n",
        ),
        (
            (
                "tests/test_skill_command_existence.py",
                "_iter_md_files",
                "rglob",
                "'*.md'",
            ),
            "def _iter_md_files(base):\n    return base.rglob('*.md')\n",
        ),
        (
            (
                "tests/test_terminology.py",
                "_canonical_source_files",
                "glob.glob(recursive=True)",
                "str(REPO / g)",
            ),
            "import glob\n"
            "def _canonical_source_files(REPO, g):\n"
            "    return glob.glob(str(REPO / g), recursive=True)\n",
        ),
        (
            (
                "tests/test_opencode_adapter_v2_docs.py",
                "test_no_shipped_opencode_doc_points_to_removed_agents_anchors",
                "rglob",
                "'*.md'",
            ),
            "def test_no_shipped_opencode_doc_points_to_removed_agents_anchors():\n"
            "    return opencode_root.rglob('*.md')\n",
        ),
    ],
)
def test_removed_migration_walk_restoration_is_rejected(tmp_path, key, body):
    """T-0506 전환을 옛 disk walk로 되돌리면 실 기록 가드가 즉시 red다."""
    target = tmp_path / key[0]
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(body, encoding="utf-8")

    unauthorized, _stale, _blank = _audit(tmp_path, exceptions=ALL_EXCEPTIONS)

    assert key in unauthorized


def test_guard_rejects_blank_exception_reason(tmp_path):
    target = tmp_path / ".project_manager" / "tools" / "future.py"
    target.parent.mkdir(parents=True)
    target.write_text("def collect(root):\n    return root.rglob('*')\n", encoding="utf-8")
    key = (".project_manager/tools/future.py", "collect", "rglob", "'*'")

    _unauthorized, _stale, blank = _audit(
        tmp_path, exceptions={key: WalkException("   ")})

    assert blank == [key]
