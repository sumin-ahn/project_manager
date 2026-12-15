"""파이썬 upstream 값 규칙과 설치 쓰기의 순수 규칙을 입력마다 돌린 결과를 hex 로 적는다 (Rust `pm-core` 대조 입력, R6-02).

사용: python3 tools/twoway/gen_upstream_rule_cases.py [--engine <엔진 tools 폴더>] [--out <파일>]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/upstream_rule_cases.hex` 다.

한 줄은 `함수 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력은 인자 목록의 JSON, 결과는 반환값의 JSON 이다(`classify_upstream` 은 글,
`validate_upstream_value` 는 [통과, 사유], `_parse_status_dirty` 는 정렬한 목록, `session_reopen_notice` 는 글 또는 null,
`_is_notation_fallback_scope` 는 참거짓). 같은 엔진이면 다시 만들어도 바이트가 같다.
"""
import argparse
import json
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "upstream_rule_cases.hex"

UPSTREAM_VALUES = [
    "https://example.com/o/r.git", "HTTPS://example.com/r", "ssh://git@example.com/r", "ssh://example.com:22/r",
    "file:///tmp/r", "file://host/r", "http://example.com/r", "git://example.com/r", "ftp://example.com/r",
    "ext::sh -c touch", "fd::3", "git@example.com:o/r.git", "example.com:o/r", "host:path@v1.git", "host:sub/dir@ref",
    "user:pass@host:path", "u@-h:x", "-h:x", "h:x::y", "a@b@c:d", "x:y", "1x:y", "_x:y", "x.y-z:path",
    "C:\\repo", "c:/repo", "C:", "C:repo", "Z:\\a b\\c", "\\\\server\\share\\r", "//server/share/r", "./a://b",
    "../up", "/abs/path", "relative/path", "", " ", "\t\n", "-", "--upload-pack=x", "https://u:p@example.com/r",
    "https://u@example.com/r", "https://-oProxy/r", "ssh://-oProxyCommand=x/r", "ssh://git@-oProxy/r",
    "ssh://-u@host/r", "https://example.com", "https://", "ssh://", "file://", "h:x\n", "h:x\n\n", "https://h/r\n",
    "C:\\r\n", "한글/경로", "호스트:경로", "사용자@호스트:경로", "a b:c", "host:", ":path", "@host:path", "user@:path",
    "ssh://a@b:c@d/r", "https://h/p?q=a@b", "file://-x/r", "git+ssh://h/r", "svn+ssh://h/r", "a/b:c", "a\\b:c",
]

STATUS_OUTPUTS = [
    "", " M a.txt\0", "?? new.md\0 M x/y.md\0", "R  new.md\0old.md\0 M a\0", "C  copy.md\0orig.md\0?? u\0",
    "RM moved.md\0was.md\0", "?? dir/\0", "M  staged\0D  gone\0", "\0\0", " M 한글.md\0", "AM\0", "AB\0",
    " M a b.txt\0R  c\0", "R  only-new\0",
]

REOPEN_PATHS = [
    [".claude/agents/developer.md"], [".codex/agents/pm.toml"], [".opencode/agents/pm.md"], [".claude/agents/.gitignore"],
    [".claude/agents/sub/x.md"], ["x/agents/y.md"], [".agents/skills/x/SKILL.md"], [], ["./.claude/agents/a.md"],
    [".claude//agents/a.md"], [".claude/agents/a.md/"], ["/.claude/agents/a.md"], [".opencode/agents/a.md", ".codex/agents/b"],
    [".claude/agents"], [".CLAUDE/agents/a.md"],
]

FALLBACK_PATHS = [
    ".project_manager/wiki/status.md", ".project_manager/wiki/", ".project_manager/wiki", ".project_manager/tools/board.py",
    ".claude/skills/x/SKILL.md", "AGENTS.md", "x/.project_manager/wiki/a.md", ".project_manager/wikis/a.md", "",
]


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    arguments = parser.parse_args()
    sys.path.insert(0, str(arguments.engine))
    from pm_engine.app import agent_cards
    from pm_engine.domain import upstream_rules
    from pm_engine.infra import install_files, install_git

    rows = []
    for value in UPSTREAM_VALUES:
        rows.append(("classify_upstream", [value], upstream_rules.classify_upstream(value)))
        rows.append(("validate_upstream_value", [value], list(upstream_rules.validate_upstream_value(value))))
    for output in STATUS_OUTPUTS:
        rows.append(("parse_status_dirty", [output], sorted(install_git._parse_status_dirty(output))))
    for paths in REOPEN_PATHS:
        rows.append(("session_reopen_notice", [paths], agent_cards.session_reopen_notice(paths)))
    for rel in FALLBACK_PATHS:
        rows.append(("is_notation_fallback_scope", [rel], install_files._is_notation_fallback_scope(rel)))

    def dumps(value):
        return json.dumps(value, ensure_ascii=False, separators=(",", ":"))

    lines = [f"{name}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}" for name, args, result in rows]
    arguments.out.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print("cases", len(rows))
    return 0


if __name__ == "__main__":
    sys.exit(main())
