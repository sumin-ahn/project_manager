"""git 경로 조건(`:(glob)`, 글자 그대로)이 잎 경로마다 맞는가를 실제 git 으로 재어 hex 로 적는다 (Rust `git_pathspec` 대조 입력).

사용: python3 tools/twoway/gen_git_pathspec_cases.py [--engine <엔진 tools 폴더>] [--out <파일>] [--check]
기본 엔진은 이 저장소의 `.project_manager/tools`, 기본 출력은 `crates/pm-core/tests/fixtures/git_pathspec_cases.hex` 다.
`--check` 는 파일을 쓰지 않고 다시 만든 자료가 저장소 자료와 바이트로 같은지 본다(다르면 종료 코드 1).

정답은 Linux git 이다(Windows 의 Git for Windows 는 대괄호·역사선 조건을 다르게 읽는다. T-1111 다른 동작 2·3). 그래서
Windows 에서는 돌지 않고 끝난다. 저장소 하나에 잎(일반 파일, 심볼릭 링크, gitlink)을 index 로만 넣고 커밋한다(작업 트리에
파일을 만들지 않는다). 조건마다 Python 판과 같은 `git diff --name-only -z <빈 트리> HEAD -- <조건>` 의 결과(맞은 잎)가 정답이다.

한 줄은 `묶음 이름<TAB>입력 hex<TAB>결과 hex` 다. 입력·결과는 JSON 이고 경로 바이트는 hex 글이다.
- `leaves`: 입력 `[잎 hex]`, 결과 `"file"`·`"link"`·`"gitlink"`.
- `covers`·`random`·`prefix`: 입력 `[covers 글롭, 하위 폴더 접두]`, 결과는 맞은 잎 hex 의 정렬 목록이거나 null(Python
  `covers_glob_pathspec` 이 조건을 만들지 않음).
- `literal`: 입력 `[글자 그대로 조건, 접두]`, 결과는 맞은 잎 hex 목록이거나 null(git 이 저장소 밖이라 거절, 종료 코드 128).
`random` 은 잎에서 만든 13가지 바꿈 × 300(씨앗 고정)이고 바꿈 이름은 입력 셋째 칸이다. git 은 전역·시스템 설정 없이, 이름·시각
고정으로 돈다. 끝에 `covers_glob_pathspec` 이 지나는 함수의 지나지 않은 줄 수와 합계를 찍는다. 0건인 묶음이 있으면 실패다.
"""
import argparse
import json
import os
import random
import subprocess
import sys
import tempfile
import unicodedata
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ENGINE = REPO_ROOT / ".project_manager" / "tools"
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "git_pathspec_cases.hex"
GROUPS = ("leaves", "covers", "random", "prefix", "literal")
SEED = 1111
RANDOM_PER_KIND = 300
PREFIX_ROWS = 400
PREFIX = "sub/"
EMPTY_TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
FIXED_DATE = "1700000000 +0000"
GITLINK_OID = "1" * 40

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--engine", type=Path, default=DEFAULT_ENGINE)
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
parser.add_argument("--check", action="store_true")
arguments = parser.parse_args()
if os.name == "nt":
    sys.exit("이 생성기는 Linux git 을 정답으로 쓴다 — Windows 에서는 돌지 않는다(T-1111 다른 동작 2·3)")
for name in list(os.environ):
    if name.startswith("GIT_"):
        del os.environ[name]
sys.path.insert(0, str(arguments.engine))
from pm_engine.domain import doc_pages  # noqa: E402


# ── 입력 ─────────────────────────────────────────────────────────────────

FILES = [
    b"p", b"p.py", b"pq", b"p-q", b"p q", b"P", b"A.py", b"aa/x", b"a/x.py", b"a/y.txt", b"a/b/c.py", b"a/b/d/e.py",
    b"a/b.py/x", b"src/x.py", b"src/X.py", b"src/sub/x.py", b"src/sub/deep/y.py", b"src.py", b"src-x/y",
    b"srcdir/z", b"docs/a?b.md", b"docs/axb.md", b"docs/[draft].md", b"docs/d.md", b"docs/sub/[draft].md",
    b"docs/star*.md", b"docs/starx.md", b"back\\slash", b"back/slash", b"x/**/y", b"x/a/y", b"x/y",
    "한글/파일.md".encode(), "한글/sub/파일.md".encode(), unicodedata.normalize("NFD", "한글/파일.md").encode(),
    "café/é.md".encode(), unicodedata.normalize("NFD", "café/é.md").encode(), b".hidden/h", b".gitignore", b"tools/pm_engine/app/x.py",
    b"tools/board.py", b"tools/README.md", b"tools/sub/board.py", b"z/a/b/c/d/e/f.txt", b"trail /x", b"trail",
    b"dot./y", b"sp ace/f g.md", b"x/z/y", b"x/a/b/y", b"m/n.py", b"m.n/o", b"deep/1/2/3/4/5/6/7/8/leaf",
    b"raw/\xff\xfe.bin", b"sub/p.py", b"sub/a/x.py", b"sub/docs/[draft].md", b"sub/x/y", b"sub/deep/1/2/leaf",
]
LINKS = {b"link-to-p": b"p", b"src/link": b"x.py"}
GITLINKS = [b"sub-gitlink", b"nested/gitlink", b"sub/inner-gitlink"]

COVERS = [
    "p", "p.py", "p/", "a", "a/", "a/x.py", "a/*", "a/*.py", "a/**", "a/**/c.py", "a/**/*.py", "**/x.py", "**/c.py", "**",
    "**/*", "*", "*.py", "*/x.py", "*/*/c.py", "a/*/c.py", "src", "src/", "src/*", "src/**", "src/sub", "src/sub/",
    "src/*/x.py", "src/**/y.py", "src/**/*.py", "docs/a?b.md", "docs/[draft].md", "docs/*.md", "docs/**/[draft].md",
    "docs/star*.md", "back\\slash", "back/slash", "x/**/y", ".", "./a", "a/./x.py", "a//x.py", "./", "src/.",
    "한글", "한글/*.md", "한글/**", "**/파일.md", ".hidden", ".hidden/*", "*/h", ".gitignore", "tools",
    "tools/*.py", "tools/**", "tools/pm_engine", "tools/pm_engine/**", "nested", "nested/", "sub-gitlink",
    "sub-gitlink/", "nested/gitlink/", "nested/gitlink", "link-to-p", "src/link", "z/**", "z/a/**/f.txt",
    "z/**/d/**/f.txt", "P", "A.py", "SRC/x.py", "./p", "p/.", "missing/file.py", "missing/**", "a/b", "a/b/", "a/b/d",
    "Z/**", "a/x.py/", " src/x.py ", "a/b.py", "trail ", "trail /x", "trail/", "dot./y", "café/*", "café/é.md",
    "**/é.md", "sp ace/*.md", "x/*/y", "x/**", "**/y", "m.n/*", "m/*.py", "deep/**/leaf", "deep/*/2/**", "*/1/**",
    "a\\x.py", "src\\x.py", "docs\\*.md", "src/*\\x.py", "~", "~/x", "a:b", ":p", "raw/*", "raw/**", "**/*.bin",
    "**.py", "src/**.py", "a**b", "***", "*/**", "src/*/**", "/abs/**", "../up/**", "a/../b", "C:/x", "", "   ",
    "sub", "sub/", "sub/**", "sub/*.py", "**/[draft].md", "*//x.py", "a/**/", "**/", "x//**//y",
]
LITERALS = [
    ".project_manager/tools", "a", "a/", "a/b", "src/sub", "src/sub/", "docs/[draft].md", "docs/a?b.md", "x/**/y",
    "docs/star*.md", ".", "./a", "a//x.py", "a/./x.py", "nested/gitlink", "nested/gitlink/", "sub-gitlink/",
    "back\\slash", "../x", "a/../src", "a/../..", "missing", "/a", "//a", "한글", "raw", "sub", "sub/p.py",
    "src/x.py/", "p/", "trail ", "tools/", "deep/1/2", "deep/1/2/", "./", "x/a", "*", "**", "link-to-p",
    "sub/inner-gitlink", "sub/inner-gitlink/", "café", "dot.", "dot./", "z/a/b/c/d/e", "src.py", "src-x",
    ".hidden", "A.py", "a.py", "m.n", "m", "x", "x/", "docs", "docs/sub/", "p q", "p-q", "pq",
]


# ── git ──────────────────────────────────────────────────────────────────

def environment(work: Path) -> dict:
    env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=str(work / "no-gitconfig"), GIT_AUTHOR_NAME="t",
               GIT_AUTHOR_EMAIL="t@t", GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@t", GIT_AUTHOR_DATE=FIXED_DATE,
               GIT_COMMITTER_DATE=FIXED_DATE, GIT_CEILING_DIRECTORIES=str(work), LC_ALL="C", LANGUAGE="")
    return env


def git(cwd: Path, env: dict, *args, data: bytes | None = None, check: bool = True) -> subprocess.CompletedProcess:
    result = subprocess.run(["git", "-C", str(cwd), *args], input=data, capture_output=True, env=env)
    if check and result.returncode != 0:
        raise SystemExit(f"git {args}: {result.stderr.decode('utf-8', 'replace')}")
    return result


def build(root: Path, env: dict) -> dict[bytes, str]:
    """잎을 index 로만 넣고 커밋한다. 잎 → 종류."""
    root.mkdir()
    git(root, env, "init", "-q", "-b", "main")
    records = []
    for path in FILES:
        blob = git(root, env, "hash-object", "-w", "--stdin", data=path + b"\n").stdout.decode().strip()
        records.append(b"100644 " + blob.encode() + b"\t" + path + b"\0")
    for name, target in LINKS.items():
        blob = git(root, env, "hash-object", "-w", "--stdin", data=target).stdout.decode().strip()
        records.append(b"120000 " + blob.encode() + b"\t" + name + b"\0")
    for name in GITLINKS:
        records.append(b"160000 " + GITLINK_OID.encode() + b"\t" + name + b"\0")
    git(root, env, "update-index", "-z", "--add", "--index-info", data=b"".join(records))
    git(root, env, "commit", "-q", "-m", "leaves")
    (root / PREFIX).mkdir()   # 하위 폴더 접두 묶음이 `git -C <뿌리>/sub` 로 돈다.
    kinds = {}
    listing = git(root, env, "ls-tree", "--full-tree", "-r", "-z", "HEAD").stdout
    for record in listing.split(b"\0"):
        if record:
            meta, path = record.split(b"\t", 1)
            kinds[path] = {b"100644": "file", b"120000": "link", b"160000": "gitlink"}[meta.split(b" ")[0]]
    if len(kinds) != len(FILES) + len(LINKS) + len(GITLINKS):
        raise SystemExit(f"index 에 들어간 잎 수가 다르다: {len(kinds)}")
    return kinds


def matched(cwd: Path, env: dict, spec: str) -> list[str] | None:
    result = git(cwd, env, "diff", "--name-only", "-z", EMPTY_TREE, "HEAD", "--", spec, check=False)
    if result.returncode != 0:
        return None
    return sorted(path.hex() for path in result.stdout.split(b"\0") if path)


# ── 무작위 글롭 ──────────────────────────────────────────────────────────

RANDOM_KINDS = ("leaf", "dirprefix", "star_seg", "star_in_seg", "lead_ss", "mid_ss", "trail_ss", "case", "dot", "slash2",
                "trailing_slash", "two_star", "special")


def random_glob(rng: random.Random, kind: str, leaves: list[str]) -> str:
    """잎 경로 하나에서 바꿈 `kind` 로 만든 covers 글롭."""
    leaf = rng.choice(leaves)
    segs = leaf.split("/")
    if kind == "leaf":
        return leaf
    if kind == "dirprefix":
        return "/".join(segs[:rng.randint(1, max(1, len(segs) - 1))])
    if kind == "star_seg":
        i = rng.randrange(len(segs))
        return "/".join(segs[:i] + ["*"] + segs[i + 1:])
    if kind == "star_in_seg":
        i = rng.randrange(len(segs))
        s = segs[i]
        a = rng.randint(0, len(s))
        b = rng.randint(a, len(s))
        return "/".join(segs[:i] + [s[:a] + "*" + s[b:]] + segs[i + 1:])
    if kind == "lead_ss":
        return "**/" + "/".join(segs[rng.randint(1, len(segs)) - 1:])
    if kind == "mid_ss":
        if len(segs) < 3:
            return segs[0] + "/**/" + segs[-1]
        a = rng.randint(1, len(segs) - 2)
        b = rng.randint(a, len(segs) - 1)
        return "/".join(segs[:a]) + "/**/" + "/".join(segs[b:])
    if kind == "trail_ss":
        return "/".join(segs[:rng.randint(1, max(1, len(segs) - 1))]) + "/**"
    if kind == "case":
        return "".join(c.swapcase() if rng.random() < 0.3 else c for c in leaf)
    if kind == "dot":
        return rng.choice(["./", ""]) + leaf.replace("/", rng.choice(["/./", "/"]), 1)
    if kind == "slash2":
        return leaf.replace("/", "//", 1)
    if kind == "trailing_slash":
        return "/".join(segs[:rng.randint(1, len(segs))]) + "/"
    if kind == "two_star":
        return "*/" + "*/".join(segs[1:]) if len(segs) > 1 else "*" + leaf[1:]
    # special: `?`·`[`·`]`·역사선을 마디에 끼운다.
    i = rng.randrange(len(segs))
    s = segs[i]
    at = rng.randint(0, len(s))
    segs[i] = s[:at] + rng.choice(["?", "[", "]", "\\", "[x]"]) + s[at:]
    return "/".join(segs)


# ── 돌리기 ───────────────────────────────────────────────────────────────

def run_all(work: Path) -> list[tuple[str, list, object]]:
    env = environment(work)
    root = work / "corpus"
    kinds = build(root, env)
    rows: list[tuple[str, list, object]] = []
    for leaf in sorted(kinds):
        rows.append(("leaves", [leaf.hex()], kinds[leaf]))
    text_leaves = sorted(leaf.decode("utf-8") for leaf in kinds if is_utf8(leaf))

    def glob_row(group: str, glob: str, prefix: str, extra: list) -> None:
        spec = doc_pages.covers_glob_pathspec(glob)
        result = None if spec is None else matched(root / prefix if prefix else root, env, spec)
        if spec is not None and result is None:
            raise SystemExit(f"git 이 지원 꼴 조건을 거절했다: {glob!r}")
        rows.append((group, [glob, prefix] + extra, result))

    for glob in COVERS:
        glob_row("covers", glob, "", [])
    rng = random.Random(SEED)
    randoms = []
    for kind in RANDOM_KINDS:
        for _ in range(RANDOM_PER_KIND):
            glob = random_glob(rng, kind, text_leaves)
            randoms.append(glob)
            glob_row("random", glob, "", [kind])
    sub_leaves = [leaf[len(PREFIX):] for leaf in text_leaves if leaf.startswith(PREFIX)]
    for glob in (COVERS + randoms)[:PREFIX_ROWS // 2] + [random_glob(rng, rng.choice(RANDOM_KINDS), sub_leaves)
                                                         for _ in range(PREFIX_ROWS // 2)]:
        glob_row("prefix", glob, PREFIX, [])
    for text in LITERALS:
        for prefix in ("", PREFIX):
            rows.append(("literal", [text, prefix], matched(root / prefix if prefix else root, env, ":(literal)" + text)))
    return rows


def is_utf8(data: bytes) -> bool:
    try:
        data.decode("utf-8")
    except UnicodeDecodeError:
        return False
    return True


TARGETS = [doc_pages.covers_glob_pathspec, doc_pages._is_supported_covers_glob, doc_pages._escape_glob_literals]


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


with tempfile.TemporaryDirectory(prefix="gen-git-pathspec-") as temporary:
    rows, missed = traced(lambda: run_all(Path(temporary).resolve()))
text = "".join(f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}\n"
               for group, args, result in rows)
empty = [group for group in GROUPS if not any(row[0] == group for row in rows)]
unknown = sorted({row[0] for row in rows} - set(GROUPS))
if empty or unknown:
    sys.exit(f"자료에 0건인 묶음: {', '.join(empty)} / 모르는 묶음: {', '.join(unknown)}")
print("cases", len(rows))
for group in GROUPS:
    in_group = [row for row in rows if row[0] == group]
    nonempty = sum(1 for row in in_group if row[2])
    print(f"  {group} {len(in_group)} (맞은 잎이 있는 줄 {nonempty})")
for name, numbers in missed.items():
    print(f"  지나지 않은 줄 {name}: {numbers}" if numbers else f"  {name}: 0")
print("지나지 않은 줄 합계", sum(len(numbers) for numbers in missed.values()))
data = text.encode("utf-8")
if arguments.check:
    if not arguments.out.exists() or arguments.out.read_bytes() != data:
        sys.exit("저장소 자료와 바이트 다름")
    print("저장소 자료와 바이트 같음", len(data))
else:
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_bytes(data)
    print("썼다", arguments.out, len(data))
