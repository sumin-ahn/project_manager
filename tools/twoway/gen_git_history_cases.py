"""git 이력 단순화(범위·날짜 질문)와 일괄 조회 출력 해석의 정답을 실제 git 으로 재어 hex 로 적는다 (Rust `git_history` 대조 입력).

사용: python3 tools/twoway/gen_git_history_cases.py [--out <파일>] [--check]
기본 출력은 `crates/pm-core/tests/fixtures/git_history_cases.hex` 다. `--check` 는 파일을 쓰지 않고 다시 만든 자료가 저장소 자료와
바이트로 같은지 본다(다르면 종료 코드 1).

정답은 Linux git 이다(Windows 에서는 돌지 않는다). 저장소마다 plumbing(`update-index -z --index-info`, `write-tree`,
`commit-tree`)으로 무작위 커밋 그래프를 만든다: 병합(부모 2~3, 병합에서만 바뀐 내용 포함), 부모보다 이른 커밋 시각, 같은 시각,
고아 뿌리, 지웠다 되살린 경로, gitlink 로 바뀌었다 파일로 돌아오는 경로, 인용이 필요한 이름(공백, 따옴표, 탭, 줄바꿈, 한글,
UTF-8 아닌 바이트). 커밋마다 시간대를 달리해 `%cI` 가 커밋마다 다르게 한다(같은 시각 커밋도 날짜 질문의 답으로 가린다).

한 줄은 `묶음 이름<TAB>입력 hex<TAB>결과 hex` 다(JSON).
- `history`: 입력 `[저장소 번호]`, 결과는 Rust 일괄 조회와 같은 인자의 `git log` 출력 전체(`HISTORY_ARGS` + `HEAD`).
- `limited`: 입력 `[저장소, HEAD, 아래끝, [covers 글롭]]`, 결과는 `git log --format=%H <아래끝>..HEAD -- <:(glob) 조건>` 이 비지 않은가.
- `union`: `limited` 와 같은 꼴에 글롭 둘.
- `first`: 입력 `[저장소, HEAD, [글롭]]`, 결과는 `git log -1 --format=%cI -- <조건>` 의 글(빈 출력이면 null).
- `parse`: 입력 `[저장소, 커밋, 부모 또는 null]`, 결과는 `git diff-tree` 가 낸 바뀐 잎 `[[경로 hex, gitlink 인가]…]`(정렬).
범위 답이 모두 참이거나 모두 거짓이면, 분포(병합, 이른 시각, 지움, gitlink, 고아 뿌리, 인용 이름)가 0 이면, 0건인 묶음이 있으면
실패로 끝난다. git 은 전역·시스템 설정 없이, 이름·시각 고정으로 돈다.
"""
import argparse
import json
import os
import random
import subprocess
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_OUT = REPO_ROOT / "crates" / "pm-core" / "tests" / "fixtures" / "git_history_cases.hex"
GROUPS = ("history", "limited", "union", "first", "parse")
SEED = 1111
REPOS = 24
BOTTOMS = 8
UNIONS = 6
START_EPOCH = 1_700_000_000
EMPTY_TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
GITLINK_MODE = b"160000"
# Rust `doc_git::HISTORY_ARGS`(일괄 조회 이력 조각의 인자)와 같다. 조각 인자(`--skip`·`--max-count`)만 뺐다.
HISTORY_ARGS = ["-c", "core.quotePath=true", "-c", "log.diffMerges=separate", "-c", "diff.relative=false", "log", "--no-color",
                "--no-renames", "--no-show-signature", "--ignore-submodules=none", "--root", "-m", "--raw", "-t",
                "--format=%x01%H %T %ct %cI%x01%P", "HEAD"]
PATHS = [b"a.txt", b"b.txt", b"d1/x.py", b"d1/y.py", b"d1/sub/z.py", b"d2/w.md", b"d2/v.md", b"e", b"g",
         "한글/파일.md".encode(), b"sp ace/q\"x.txt", b"[x]/y", b"tab\there", b"nl\nname", b"raw/\xff.bin", b"back\\slash"]
# `g` 는 gitlink 가 되기도 한다.
GITLINK_CAPABLE = {b"g", b"e"}
SPECS = ["a.txt", "d1", "d1/*.py", "d1/**", "**/z.py", "d2/*", "e", "*.txt", "d1/sub", "missing", "d2/v.md", "**", "g/",
         "g", "한글/**", "sp ace/*", "[x]/y", "**/*here", "nl*", "raw/*", "back\\slash", "e/"]

sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
parser.add_argument("--check", action="store_true")
arguments = parser.parse_args()
if os.name == "nt":
    sys.exit("이 생성기는 Linux git 을 정답으로 쓴다 — Windows 에서는 돌지 않는다(T-1111 다른 동작 2·3)")
for name in list(os.environ):
    if name.startswith("GIT_"):
        del os.environ[name]


def pathspec(glob: str) -> str:
    """Python `covers_glob_pathspec` 과 같은 이스케이프(`\\` 먼저, 다음 `?[]`)."""
    escaped = glob.replace("\\", "\\\\")
    for special in "?[]":
        escaped = escaped.replace(special, "\\" + special)
    return ":(glob)" + escaped


class Builder:
    """plumbing 으로 커밋을 만드는 저장소 하나."""

    def __init__(self, root: Path, work: Path):
        self.root = root
        self.env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
        self.env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=str(work / "no-gitconfig"), GIT_AUTHOR_NAME="t",
                        GIT_AUTHOR_EMAIL="t@t", GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@t",
                        GIT_CEILING_DIRECTORIES=str(work), LC_ALL="C", LANGUAGE="", TZ="UTC")
        self.blobs: dict[bytes, str] = {}
        self.commits = 0
        root.mkdir()
        self.git("init", "-q", "-b", "main")

    def git(self, *args, data: bytes | None = None, extra: dict | None = None) -> bytes:
        env = dict(self.env)
        env.update(extra or {})
        result = subprocess.run(["git", "-C", str(self.root), *args], input=data, capture_output=True, env=env)
        if result.returncode != 0:
            raise SystemExit(f"git {args}: {result.stderr.decode('utf-8', 'replace')}")
        return result.stdout

    def blob(self, content: bytes) -> str:
        if content not in self.blobs:
            self.blobs[content] = self.git("hash-object", "-w", "--stdin", data=content).decode().strip()
        return self.blobs[content]

    def tree(self, state: dict[bytes, bytes]) -> str:
        index = self.root / ".git" / "gen-index"
        if index.exists():
            index.unlink()
        records = []
        for path, content in sorted(state.items()):
            if content.startswith(b"gitlink:"):
                oid = self.blob(content)  # gitlink 은 객체가 없어도 되지만 정해진 40자 OID 가 필요하다.
                records.append(GITLINK_MODE + b" " + oid.encode() + b"\t" + path + b"\0")
            else:
                records.append(b"100644 " + self.blob(content).encode() + b"\t" + path + b"\0")
        self.git("update-index", "-z", "--add", "--index-info", data=b"".join(records), extra={"GIT_INDEX_FILE": str(index)})
        return self.git("write-tree", extra={"GIT_INDEX_FILE": str(index)}).decode().strip()

    def commit(self, state, parents, when: int, message: str) -> str:
        args = ["commit-tree", self.tree(state), "-m", message]
        for parent in parents:
            args += ["-p", parent]
        # 시간대를 커밋마다 달리해 `%cI` 를 커밋마다 다르게 한다(정렬은 초 단위 시각만 본다).
        self.commits += 1
        minutes = self.commits % (14 * 60)
        sign = "-" if self.commits % 2 else "+"
        stamp = f"{when} {sign}{minutes // 60:02d}{minutes % 60:02d}"
        return self.git(*args, extra={"GIT_AUTHOR_DATE": stamp, "GIT_COMMITTER_DATE": stamp}).decode().strip()


def content(rng: random.Random, path: bytes, label: str) -> bytes:
    if path in GITLINK_CAPABLE and rng.random() < 0.35:
        return b"gitlink:" + path + label.encode()
    return path + b"-" + label.encode() + b"\n"


def build(rng: random.Random, root: Path, work: Path, stats: dict):
    builder = Builder(root, work)
    clock = START_EPOCH
    states: dict[str, dict] = {}
    dates: dict[str, int] = {}
    state0 = {path: content(rng, path, "0") for path in rng.sample(PATHS, rng.randint(3, len(PATHS)))}
    first = builder.commit(state0, [], clock, "root")
    states[first], dates[first] = state0, clock
    tips, everything = [first], [first]
    for step in range(rng.randint(20, 45)):
        clock += rng.choice([60, 60, 60, 120, 0, -600])
        roll = rng.random()
        if roll < 0.05:
            state = {path: content(rng, path, f"orphan-{step}") for path in rng.sample(PATHS, rng.randint(1, 4))}
            when = clock
            commit = builder.commit(state, [], when, f"orphan{step}")
            stats["orphans"] += 1
            tips.append(commit)
        elif roll < 0.55 or len(tips) < 2:
            base = rng.choice(tips) if rng.random() < 0.8 else rng.choice(everything)
            state = dict(states[base])
            for _ in range(rng.randint(0, 3)):
                path = rng.choice(PATHS)
                op = rng.random()
                if op < 0.18 and path in state:
                    del state[path]
                    stats["deletions"] += 1
                elif op < 0.33:
                    old = states[rng.choice(everything)]
                    if path in old:
                        state[path] = old[path]
                    elif path in state:
                        del state[path]
                        stats["deletions"] += 1
                else:
                    state[path] = content(rng, path, f"{step}-{rng.randint(0, 3)}")
            when = clock if rng.random() > 0.15 else dates[base] - 30
            commit = builder.commit(state, [base], when, f"c{step}")
            if base in tips and rng.random() < 0.8:
                tips.remove(base)
            tips.append(commit)
        else:
            count = 3 if rng.random() < 0.15 else 2
            pool = list(dict.fromkeys(tips + rng.sample(everything, min(2, len(everything)))))
            parents = rng.sample(pool, min(count, len(pool)))
            if len(set(parents)) < 2:
                continue
            state = {}
            ours = rng.random() < 0.2
            for path in PATHS:
                source = states[parents[0]] if ours else states[rng.choice(parents)]
                if path in source:
                    state[path] = source[path]
            if rng.random() < 0.2:
                path = rng.choice(PATHS)
                state[path] = content(rng, path, f"evil-{step}")
            when = clock if rng.random() > 0.15 else min(dates[p] for p in parents) - 30
            commit = builder.commit(state, parents, when, f"m{step}")
            for parent in parents:
                if parent in tips and rng.random() < 0.7:
                    tips.remove(parent)
            tips.append(commit)
        states[commit], dates[commit] = state, when
        everything.append(commit)
    head = tips[-1]
    if len(tips) > 1 and rng.random() < 0.8:
        clock += 60
        state = dict(states[tips[-1]])
        head = builder.commit(state, tips[-3:], clock, "final")
        states[head], dates[head] = state, clock
        everything.append(head)
    builder.git("update-ref", "refs/heads/main", head)
    builder.git("symbolic-ref", "HEAD", "refs/heads/main")
    return builder, head


def changed(builder: Builder, commit: str, parent: str | None) -> list:
    """`git diff-tree` 가 낸 바뀐 잎(경로 hex, gitlink 인가) — 일괄 조회 출력의 부모별 묶음 정답."""
    base = parent if parent is not None else EMPTY_TREE
    out = builder.git("diff-tree", "-z", "-r", "--raw", "--no-renames", "--ignore-submodules=none", base, commit)
    fields = out.split(b"\0")
    leaves = []
    index = 0
    while index + 1 < len(fields) and fields[index]:
        meta = fields[index].lstrip(b":").split(b" ")
        leaves.append([fields[index + 1].hex(), GITLINK_MODE in (meta[0], meta[1])])
        index += 2
    return sorted(leaves)


def run_all(work: Path) -> list:
    rng = random.Random(SEED)
    stats = {"orphans": 0, "deletions": 0}
    rows = []
    for number in range(REPOS):
        builder, head = build(rng, work / f"repo{number}", work, stats)
        history = builder.git(*HISTORY_ARGS).decode("utf-8")
        rows.append(("history", [number], history))
        listing = builder.git("rev-list", "--parents", "HEAD").decode().split("\n")
        graph = {line.split(" ")[0]: line.split(" ")[1:] for line in listing if line}
        for commit, parents in graph.items():
            for parent in parents or [None]:
                rows.append(("parse", [number, commit, parent], changed(builder, commit, parent)))
        commits = sorted(graph)
        bottoms = rng.sample(commits, min(BOTTOMS, len(commits)))
        for glob in SPECS:
            shown = builder.git("log", "-1", "--format=%cI", "--", pathspec(glob)).decode().strip()
            rows.append(("first", [number, head, [glob]], shown or None))
            for bottom in bottoms:
                found = builder.git("log", "--format=%H", f"{bottom}..HEAD", "--", pathspec(glob)).decode().strip()
                rows.append(("limited", [number, head, bottom, [glob]], bool(found)))
        for _ in range(UNIONS):
            pair = rng.sample(SPECS, 2)
            bottom = rng.choice(bottoms)
            found = builder.git("log", "--format=%H", f"{bottom}..HEAD", "--", *map(pathspec, pair)).decode().strip()
            rows.append(("union", [number, head, bottom, pair], bool(found)))
    return rows, stats


def distribution(rows: list, stats: dict) -> dict:
    """자료의 입력 분포 — 일괄 조회 출력에서 센다."""
    merges = skewed = gitlinks = quoted = 0
    for group, _args, history in rows:
        if group != "history":
            continue
        times = {}
        parents_of = {}
        for line in history.split("\n"):
            if line.startswith("\x01"):
                head, parents = line[1:].split("\x01")
                fields = head.split(" ")
                times[fields[0]] = int(fields[2])
                parents_of[fields[0]] = parents.split(" ") if parents else []
            elif line.startswith(":"):
                gitlinks += "160000" in line.split("\t")[0]
                quoted += '\t"' in line
        merges += sum(1 for parents in parents_of.values() if len(parents) > 1)
        skewed += sum(1 for commit, parents in parents_of.items() if any(times[p] > times[commit] for p in parents))
    limited = [result for group, _args, result in rows if group == "limited"]
    return {"merges": merges, "skewed": skewed, "gitlink_lines": gitlinks, "quoted_lines": quoted,
            "orphans": stats["orphans"], "deletions": stats["deletions"], "limited_true": sum(limited),
            "limited_false": len(limited) - sum(limited)}


def dumps(value) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


with tempfile.TemporaryDirectory(prefix="gen-git-history-") as temporary:
    rows, stats = run_all(Path(temporary).resolve())
shape = distribution(rows, stats)
text = "".join(f"{group}\t{dumps(args).encode('utf-8').hex()}\t{dumps(result).encode('utf-8').hex()}\n"
               for group, args, result in rows)
empty = [group for group in GROUPS if not any(row[0] == group for row in rows)]
if empty:
    sys.exit(f"자료에 0건인 묶음: {', '.join(empty)}")
if not all(shape.values()):
    sys.exit(f"입력 분포에 0 인 꼴이 있다(한쪽 답뿐인 비교 포함): {shape}")
print("cases", len(rows))
for group in GROUPS:
    print(f"  {group} {sum(1 for row in rows if row[0] == group)}")
print("분포", json.dumps(shape, ensure_ascii=False))
data = text.encode("utf-8")
if arguments.check:
    if not arguments.out.exists() or arguments.out.read_bytes() != data:
        sys.exit("저장소 자료와 바이트 다름")
    print("저장소 자료와 바이트 같음", len(data))
else:
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_bytes(data)
    print("썼다", arguments.out, len(data))
