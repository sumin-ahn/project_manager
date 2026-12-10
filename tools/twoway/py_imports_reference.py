"""import 읽기의 Python 쪽 기준 — `app/tier_signals._shared_tool_code` 의 `ast.walk` 순회 몸통과 같은 규칙.

`scan(source)` 은 원본 글 하나에서 가져가는 이름(마지막 마디) 집합과 엔진 패키지 안 대상(`pm_engine/x/y.py` 의 마디 목록)
집합을 낸다. `shared_tool_code(tools_dir)` 는 같은 규칙으로 두 파일 이상이 가져가는 파일을 세어, 생성기가 엔진의 실제
`_shared_tool_code` 결과와 한 번 맞대 본다(복사본이 원본과 어긋나는 것을 막음).
"""
import ast
from pathlib import Path

ENGINE_PACKAGE = "pm_engine"


def scan(source: str) -> tuple[list[str], list[list[str]]]:
    names: set[str] = set()
    targets: set[tuple[str, ...]] = set()
    for node in ast.walk(ast.parse(source)):
        if isinstance(node, ast.Import):
            names.update(alias.name.rsplit(".", 1)[-1] for alias in node.names)
        elif isinstance(node, ast.ImportFrom):
            if node.module and node.module.split(".")[0] == ENGINE_PACKAGE:
                targets.update((*node.module.split("."), f"{alias.name}.py") for alias in node.names)
            elif node.module:
                names.add(node.module.rsplit(".", 1)[-1])
            elif node.level:
                names.update(alias.name.rsplit(".", 1)[-1] for alias in node.names)
    return sorted(names), sorted(list(target) for target in targets)


def shared_tool_code(tools_dir: Path, owned: list[str], is_test_file) -> list[str]:
    repo = tools_dir.parent.parent
    subtree = tools_dir.relative_to(repo)
    prefix = subtree.as_posix().rstrip("/") + "/"
    python_files = sorted({repo / Path(path) for path in owned if Path(path).as_posix().startswith(prefix)
                           and Path(path).suffix == ".py"
                           and not is_test_file(Path(path).relative_to(subtree).as_posix())})
    by_stem: dict[str, list[Path]] = {}
    for path in python_files:
        by_stem.setdefault(path.stem, []).append(path)
    importers: dict[Path, set[Path]] = {path: set() for path in python_files}
    for importer in python_files:
        try:
            names, targets = scan(importer.read_text(encoding="utf-8"))
        except (OSError, UnicodeError, SyntaxError):
            continue
        for name in names:
            candidates = by_stem.get(name, ())
            if len(candidates) == 1 and candidates[0] != importer:
                importers[candidates[0]].add(importer)
        for parts in targets:
            target = tools_dir.joinpath(*parts)
            if target in importers and target != importer:
                importers[target].add(importer)
    return [f".project_manager/tools/{path.relative_to(tools_dir).as_posix()}" for path in python_files
            if len(importers[path]) >= 2]
