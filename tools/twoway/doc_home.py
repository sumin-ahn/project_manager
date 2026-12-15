"""두 판 대조 장치의 문서 검사용 홈 — 실제 홈 사본 뿌리를 git 저장소로 만들기, 생성 홈 D 와 실패 홈 둘.

`twoway.py` 가 부른다. 모든 git 호출은 장치의 격리 환경으로 돌고, 실제 홈과 그 upstream 폴더에는 읽기 명령
(`ls-files`, `rev-parse`)과 `clone --shared --no-checkout` 의 원본 읽기만 쓴다. 만든 저장소에는 원격이 없다.
"""
import os
import engine_pin
import re
import subprocess
import sys
from pathlib import Path

# 커밋 시각(고정). 생성 홈 D 와 사본 뿌리 저장소의 커밋은 모두 이 시각 뒤로 늘어선다.
FIXED_EPOCH = 1_767_225_600  # 2026-01-01T00:00:00Z
ROOT_COMMIT_MESSAGE = "twoway: 사본 뿌리"
UPSTREAM_KEY = "upstream.path"
WINDOWS = os.name == "nt"


def run(argv: list, cwd: Path, environment: dict, data: bytes | None = None, extra: dict | None = None) -> bytes:
    """명령 하나. 실패하면 출력을 남기고 그 자리에서 예외로 끝난다."""
    env = dict(environment, **(extra or {}))
    completed = subprocess.run(argv, cwd=cwd, env=env, input=data, capture_output=True,
                               stdin=None if data is not None else subprocess.DEVNULL)
    if completed.returncode != 0:
        sys.stderr.write(f"[twoway] 명령 실패 rc={completed.returncode}: {argv} (cwd={cwd})\n")
        sys.stderr.write(completed.stderr.decode("utf-8", "replace"))
        raise subprocess.CalledProcessError(completed.returncode, argv, completed.stdout, completed.stderr)
    return completed.stdout


def dated(epoch: int) -> dict:
    stamp = f"{epoch} +0000"
    return {"GIT_AUTHOR_DATE": stamp, "GIT_COMMITTER_DATE": stamp}


def commit_root(home: Path, relatives: list[str], environment: dict, epoch: int, message: str) -> str:
    """`home` 을 저장소로 만들고(없으면) `relatives` 를 더해 커밋한다. 커밋 OID 를 돌려준다."""
    if not (home / ".git").exists():
        run(["git", "init", "-q", "-b", "main", str(home)], home, environment)
        run(["git", "-C", str(home), "config", "core.autocrlf", "false"], home, environment)
    if relatives:
        data = b"".join(relative.encode("utf-8") + b"\0" for relative in relatives)
        run(["git", "-C", str(home), "add", "--pathspec-from-file=-", "--pathspec-file-nul"], home, environment, data=data)
    run(["git", "-C", str(home), "commit", "-q", "--allow-empty", "-m", message], home, environment, extra=dated(epoch))
    return run(["git", "-C", str(home), "rev-parse", "HEAD"], home, environment).decode("ascii").strip()


def set_local_conf_value(home: Path, key: str, value: str) -> None:
    """사본 local.conf 의 `key=` 줄을 바꾼다(없으면 끝에 더한다)."""
    conf = home / ".project_manager" / "local.conf"
    text = conf.read_text(encoding="utf-8") if conf.exists() else ""
    pattern = re.compile(rf"^{re.escape(key)}\s*=.*$", re.M)
    if pattern.search(text):
        text = pattern.sub(lambda _: f"{key}={value}", text, count=1)
    else:
        text = text + ("" if text.endswith("\n") or not text else "\n") + f"{key}={value}\n"
    conf.write_bytes(text.encode("utf-8"))


def local_conf_value(home: Path, key: str) -> str | None:
    conf = home / ".project_manager" / "local.conf"
    if not conf.exists():
        return None
    for line in conf.read_text(encoding="utf-8").splitlines():
        name, separator, value = line.strip().partition("=")
        if separator and name.strip() == key:
            return value.strip()
    return None


def make_real_root_repository(source: Path, home: Path, work: Path, environment: dict) -> dict:
    """실제 홈 사본 뿌리를 저장소로 만든다(T-1111 "대조 장치 사례"). 수만 담은 요약을 돌려준다.

    1. 실제 홈의 `.project_manager` 추적 목록(읽기)에서 사본에 있는 경로만 더해 커밋한다.
    2. local.conf `upstream.path` 가 로컬 checkout 이면 `clone --shared --no-checkout` 으로 작업 폴더에 받고, HEAD 를 실제
       upstream 의 HEAD 커밋에 맞추고, 원격을 지운 뒤 사본 local.conf 를 그 자리로 바꾼다. URL 이거나 없으면 그대로 둔다.
    """
    listed = run(["git", "-C", str(source), "ls-files", "-z", "--", ".project_manager"], source, environment)
    tracked = [name for name in listed.decode("utf-8", "surrogateescape").split("\0") if name]
    present = [name for name in tracked if os.path.lexists(home / name)]
    commit_root(home, present, environment, FIXED_EPOCH, ROOT_COMMIT_MESSAGE)
    summary = {"tracked": len(tracked), "added": len(present), "upstream": "없음"}
    upstream = local_conf_value(home, UPSTREAM_KEY)
    if not upstream:
        return summary
    if "://" in upstream or re.match(r"^[^/\\:]+@[^/\\:]+:.+$", upstream):
        summary["upstream"] = "URL"
        return summary
    real_upstream = Path(os.path.expanduser(upstream))
    if not real_upstream.is_absolute():
        real_upstream = source / real_upstream
    real_upstream = real_upstream.resolve()
    if not (real_upstream / ".git").exists():
        summary["upstream"] = "checkout 아님"
        return summary
    head = run(["git", "-C", str(real_upstream), "rev-parse", "--verify", "HEAD^{commit}"], work, environment)
    clone = work / "real-upstream"
    run(["git", "clone", "-q", "--shared", "--no-checkout", str(real_upstream), str(clone)], work, environment)
    run(["git", "-C", str(clone), "remote", "remove", "origin"], work, environment)
    run(["git", "-C", str(clone), "update-ref", "--no-deref", "HEAD", head.decode("ascii").strip()], work, environment)
    remotes = run(["git", "-C", str(clone), "remote"], work, environment).decode("utf-8").split()
    if remotes:
        raise RuntimeError(f"사본 upstream 에 원격이 남았습니다: {remotes}")
    set_local_conf_value(home, UPSTREAM_KEY, str(clone))
    summary["upstream"] = "복제"
    return summary


# ── 생성 홈 D ────────────────────────────────────────────────────────────

UPSTREAM_COMMITS = 600
UPSTREAM_MERGE_EVERY = 15  # 15 커밋마다 옆 가지 하나를 병합(40 병합)
SIDE_BRANCH_COMMITS = 2
GITLINK_PATH = "vendor/sub"
SYMLINK_PATH = "links/to-a"
RENAME_FROM = "old/name.py"
RENAME_TO = "new/name.py"
REVIVE_PATH = "revive/r.py"
# Git for Windows 가 index·fast-import 에 받지 않는 이름(`?`, 역사선). Windows 에서는 upstream 이력에서 뺀다(다른 동작 2·3).
WINDOWS_INVALID_NAMES = ("brackets/q?.md", "back\\slash.txt")
UPSTREAM_FILES = tuple(
    name for name in ("src/a.py", "src/b.py", "src/nested/c.py", "docs/x.md", "lib/한글 이름.py", "dir with space/f.txt",
                      "brackets/[draft].md", "brackets/q?.md", "back\\slash.txt", "tools/t.py",
                      ".project_manager/tools/engine.py")
    if not (WINDOWS and name in WINDOWS_INVALID_NAMES))
NON_UTF8_NAME = b"raw/bad\xffname.txt"
# 생성 홈 D 의 git 대조에 쓰는 고정 커밋 자리(upstream 의 첫 부모 줄 차례).
PIN_STALE_INDEX = 520
PIN_DELETED_BEFORE_INDEX = 100


def quote_path(path: bytes) -> bytes:
    """fast-import 의 C 인용 경로."""
    out = bytearray(b'"')
    for byte in path:
        if byte in (0x22, 0x5c):
            out += b"\\" + bytes([byte])
        elif byte < 0x20 or byte >= 0x7f:
            out += f"\\{byte:03o}".encode("ascii")
        else:
            out.append(byte)
    out += b'"'
    return bytes(out)


class Stream:
    """fast-import 입력을 모은다."""

    def __init__(self):
        self.parts: list[bytes] = []
        self.mark = 0

    def blob(self, content: bytes) -> int:
        self.mark += 1
        self.parts.append(b"blob\nmark :%d\ndata %d\n%s\n" % (self.mark, len(content), content))
        return self.mark

    def commit(self, ref: str, epoch: int, message: str, parents: list, changes: list[bytes]) -> int:
        self.mark += 1
        text = message.encode("utf-8")
        head = b"commit %s\nmark :%d\ncommitter t <t@t> %d +0000\ndata %d\n%s\n" % (
            ref.encode("ascii"), self.mark, epoch, len(text), text)
        for index, parent in enumerate(parents):
            head += (b"from " if index == 0 else b"merge ") + (b":%d\n" % parent if isinstance(parent, int) else parent)
        self.parts.append(head + b"".join(changes) + b"\n")
        return self.mark


def modify(path: str | bytes, mark: int, mode: bytes = b"100644") -> bytes:
    raw = path if isinstance(path, bytes) else path.encode("utf-8")
    return b"M " + mode + b" :%d " % mark + quote_path(raw) + b"\n"


def gitlink(path: str, commit_hex: str) -> bytes:
    return b"M 160000 " + commit_hex.encode("ascii") + b" " + quote_path(path.encode("utf-8")) + b"\n"


def delete(path: str) -> bytes:
    return b"D " + quote_path(path.encode("utf-8")) + b"\n"


def upstream_stream() -> tuple[bytes, dict]:
    """D-upstream 이력. 병합, 과거로 가는 시각, 같은 시각, 지웠다 되살림, 이름 바꿈, gitlink 바뀜, 특수 이름을 담는다."""
    stream = Stream()
    epoch = FIXED_EPOCH
    files = list(UPSTREAM_FILES) + [RENAME_FROM, REVIVE_PATH]
    first = [modify(name, stream.blob(f"{name} 0\n".encode("utf-8"))) for name in files]
    first.append(modify(".gitmodules", stream.blob(
        f'[submodule "sub"]\n\tpath = {GITLINK_PATH}\n\turl = ./nowhere\n\tignore = all\n'.encode("utf-8"))))
    first.append(gitlink(GITLINK_PATH, "1" * 40))
    if not WINDOWS:
        first.append(modify(NON_UTF8_NAME, stream.blob(b"raw\n")))
    first.append(modify(SYMLINK_PATH, stream.blob(b"../src/a.py"), b"120000"))
    main = stream.commit("refs/heads/main", epoch, "root", [], first)
    main_line = [main]
    side_count = 0
    for index in range(1, UPSTREAM_COMMITS):
        epoch += (60, 60, 0, 120, -600)[index % 5]
        name = files[index % len(files)]
        changes = [modify(name, stream.blob(f"{name} {index}\n".encode("utf-8")))]
        if index == PIN_DELETED_BEFORE_INDEX + 1:
            changes = [delete("docs/x.md")]
        if index == 200:
            changes = [delete(REVIVE_PATH)]
        if index == 300:
            changes = [modify(REVIVE_PATH, stream.blob(b"revived\n"))]
        if index == 350:
            changes = [delete(RENAME_FROM), modify(RENAME_TO, stream.blob(f"{RENAME_FROM} 0\n".encode("utf-8")))]
        if index % 97 == 0:
            changes.append(gitlink(GITLINK_PATH, f"{index:040x}"))
        if index == PIN_STALE_INDEX + 30:
            changes.append(modify("late/after-pin.py", stream.blob(b"late\n")))
        if index == PIN_STALE_INDEX + 40:
            changes.append(delete("late/after-pin.py"))
        if index % UPSTREAM_MERGE_EVERY == 0:
            side_count += 1
            side_parent = main_line[-1]
            for step in range(SIDE_BRANCH_COMMITS):
                side_parent = stream.commit(
                    "refs/heads/merging", epoch - 30 * (step + 1), f"side {side_count}.{step}", [side_parent],
                    [modify(f"side/s{side_count % 7}.py", stream.blob(f"side {side_count} {step}\n".encode("utf-8")))])
            mark = stream.commit("refs/heads/main", epoch, f"merge {index}", [main_line[-1], side_parent], changes)
        else:
            mark = stream.commit("refs/heads/main", epoch, f"c{index}", [main_line[-1]], changes)
        main_line.append(mark)
    side = stream.commit("refs/heads/sidebranch", epoch + 60, "옆 가지", [main_line[PIN_STALE_INDEX]],
                         [modify("side/only.py", stream.blob(b"side only\n"))])
    marks = {"main": main_line, "side": side}
    return b"".join(stream.parts) + b"done\n", marks


def mark_oids(repo: Path, environment: dict) -> dict[int, str]:
    exported = repo / ".git" / "fast-import-marks"
    result = {}
    for line in exported.read_text(encoding="ascii").splitlines():
        mark, oid = line.split()
        result[int(mark[1:])] = oid
    return result


def make_upstream(work: Path, environment: dict) -> dict:
    repo = work / "D-upstream"
    run(["git", "init", "-q", "-b", "main", str(repo)], work, environment)
    data, marks = upstream_stream()
    run(["git", "-C", str(repo), "fast-import", "--quiet", "--done",
         f"--export-marks={repo / '.git' / 'fast-import-marks'}"], work, environment, data=data)
    oids = mark_oids(repo, environment)
    main = [oids[mark] for mark in marks["main"]]
    run(["git", "-C", str(repo), "symbolic-ref", "HEAD", "refs/heads/main"], work, environment)
    # 16진 이름 브랜치(해소한 OID 가 이름으로 시작하지 않는다).
    run(["git", "-C", str(repo), "branch", "deadbeef", main[10]], work, environment)
    numeric = next((oid for oid in main if oid[:9].isdigit() and oid[0] != "0"), None)
    return {"repo": repo, "main": main, "side": oids[marks["side"]], "numeric": numeric}


PAGE_HEADER = "---\n{fields}---\n"


def page(fields: dict, body: str) -> str:
    lines = "".join(f"{key}: {value}\n" for key, value in fields.items())
    return PAGE_HEADER.format(fields=lines) + body


HISTORY_BODY = (
    "# 개요\n\n현재 동작 설명 [[d-up-ok]] 와 [[D 페이지 self-stale]].\n\n"
    "## 2026-01-02 변경 기록\n내용\n\n> 2026-01-03 바뀜\n> 이어지는 줄\n> 2026-01-04 또 바뀜\n>\n> v1.2 checkpoint 기록\n\n"
    "**T-1234 재검증** 요약\n\n- **PM 3차 changelog** 항목\n\n```\n## 2026-09-09 울타리 안\n```\n\n## 변경 이력\n\n## History\n"
)


def domain_pages(upstream: dict, root_pins: dict) -> dict[str, str]:
    """생성 홈 D 의 domain 아래 파일(상대 경로 → 글)."""
    main = upstream["main"]
    stale_pin = main[PIN_STALE_INDEX]
    head_pin = main[-1]
    pages: dict[str, str] = {}

    def add(relative: str, fields: dict, body: str = "본문 [[d-up-ok]]\n") -> None:
        pages[relative] = page(fields, body)

    add("d-up-ok.md", {"title": "D 위 그대로", "repo": "upstream", "verified_at": head_pin, "updated": "2026-01-01",
                       "covers": '["src/a.py", "src/*.py", "**/c.py", "dir with space/**", "lib/**"]'},
        "본문 [[d-up-stale]] [[D 위 그대로]]\n")
    add("d-up-stale.md", {"title": "D 위 낡음", "repo": "upstream", "verified_at": stale_pin, "updated": "'2026-01-01'",
                          "covers": '["src/**", "late/after-pin.py", "never/there.py", "docs/x.md", "new/name.py"]'})
    add("d-up-deleted-before.md", {"repo": " upstream ", "verified_at": main[PIN_DELETED_BEFORE_INDEX + 50],
                                   "updated": "2026-01-01T10:00:00", "covers": '["docs/x.md", "revive/r.py", "tools/t.py"]'})
    add("d-up-gitlink.md", {"repo": "upstream", "verified_at": stale_pin, "updated": "2026W011",
                            "covers": f'["{GITLINK_PATH}/", "{GITLINK_PATH}", "vendor/**"]'})
    add("d-up-unsupported.md", {"repo": "upstream", "verified_at": head_pin, "updated": "20260101xy",
                                "covers": '["src/**.py", "src/***", "/abs/x", "../out", "C:/x", "   ", "*", "**/x.py", "src/**/b.py", "src"]'})
    add("d-up-pins.md", {"repo": "upstream", "verified_at": "HEAD", "covers": '["src/a.py"]', "updated": "2026-1-1"})
    add("d-up-hexbranch.md", {"repo": "upstream", "verified_at": "deadbeef", "covers": '["src/a.py"]', "updated": ""})
    add("d-up-side.md", {"repo": "upstream", "verified_at": upstream["side"], "covers": '["src/a.py"]', "updated": 2026})
    add("d-up-otherrepo.md", {"repo": "upstream", "verified_at": root_pins["first"], "covers": "src/a.py"})
    add("d-up-short.md", {"repo": "upstream", "verified_at": "abcdef", "covers": '["src/a.py"]'})
    add("d-up-long.md", {"repo": "upstream", "verified_at": "a" * 65, "covers": '["src/a.py"]'})
    if upstream["numeric"] is not None:
        add("d-up-numeric.md", {"repo": "upstream", "verified_at": upstream["numeric"][:9], "covers": '["src/a.py"]'})
    if not WINDOWS:
        add("d-up-literal.md", {"repo": "upstream", "verified_at": stale_pin, "updated": "2026-01-01",
                                "covers": '["brackets/[draft].md", "brackets/q?.md", "back\\\\slash.txt", "raw/**"]'})
    add("d-self-stale.md", {"title": "D 페이지 self-stale", "verified_at": root_pins["first"], "updated": "2025-01-01",
                            "covers": '[".project_manager/wiki/domain/notes/**", "README-D.md", 7]'},
        "본문 [[d-up-ok]]\n" + "".join(f"줄 {n}\n" for n in range(205)))
    add("d-self-explicit.md", {"repo": "self", "verified_at": root_pins["second"], "updated": "2099-01-01",
                               "covers": '["README-D.md", ".project_manager/tools/board.py"]'}, HISTORY_BODY)
    for label, value in (("null", "null"), ("int", "7"), ("bool", "true"), ("empty", "''"), ("other", "other"),
                         ("list", "[a, b]"), ("date", "2026-01-01"), ("datetime", "2026-01-01 10:00:00+09:00")):
        add(f"repo-{label}.md", {"repo": value, "verified_at": head_pin, "covers": '["src/a.py"]'})
    add("no-verified.md", {"covers": '["src/a.py"]', "updated": "2026-01-01"})
    add("blank-covers.md", {"verified_at": head_pin, "covers": '["", "  "]'})
    add("sub/nested-page.md", {"title": "하위 폴더 페이지", "verified_at": root_pins["first"],
                               "covers": '["README-D.md"]'}, "[[d-up-ok]]\n")
    add("sub/README.md", {"title": "하위 README"})
    add("sub/_template.md", {"title": "하위 템플릿"})
    add("draft-page.md", {"title": "초안", "status": "draft", "covers": '["src/a.py"]'})
    add("a/b.md", {"title": "a-b 순서"})
    add("a-c.md", {"title": "a-c 순서"})
    add("Upper.md", {"title": "대문자"}, "[[a-c 순서]] [[upper]]\n")
    pages["notes/plain.md"] = "frontmatter 없는 메모\n"
    pages["notes/more.md"] = "\n\n# 메모\n"
    pages["plain-top.md"] = "\ufeff---\nBOM 으로 시작\n"
    pages["README.md"] = (
        "# domain\n\n<!-- domain-coverage-claim: complete -->\n\n집계: `py -3.12 .project_manager/tools/domain.py coverage`\n\n"
        "엔진 도구 면제 0 개.\n\n```\n<!-- domain-coverage-claim: incomplete -->\n```\n"
    )
    return pages


MANIFEST_EXTRA_LINES = (
    "# twoway 생성 홈 D",
    ".project_manager/tools",
    ".project_manager/tools/sourced_tool.py    @source=README-D.md",
    ".project_manager/tools/owned_missing.py    @target-owned",
)
ARCHITECTURE_TEXT = "---\ntitle: 아키텍처\nrepo: upstream\nverified_at: {pin}\n---\n본문\n"
STATUS_TEXT = "---\nverified_at: deadbeef\n---\n본문\n"


def make_home_d(work: Path, environment: dict, repo_root: Path, engine_tool) -> Path:
    """생성 홈 D: `pm_import --new` 뒤 문서를 덧씌우고 뿌리를 저장소로 만든다(커밋 둘, 둘째 커밋이 self covers 를 바꾼다)."""
    home = work / "D"
    run([sys.executable, engine_tool(repo_root, "pm_import.py"), "--new", str(home), "--harness", "all",
         "--from", str(repo_root)], work, environment)
    engine_pin.write_engine_pin(home)
    engine_pin.drop_drift_baseline(home)
    upstream = make_upstream(work, environment)
    (home / "README-D.md").write_bytes("처음\n".encode("utf-8"))
    notes = home / ".project_manager" / "wiki" / "domain" / "notes"
    notes.mkdir(parents=True, exist_ok=True)
    (notes / "keep.txt").write_bytes(b"keep\n")
    first = commit_tracked(home, environment, FIXED_EPOCH, "D: 처음")
    (home / "README-D.md").write_bytes("둘째\n".encode("utf-8"))
    (notes / "keep.txt").write_bytes(b"changed\n")
    second = commit_tracked(home, environment, FIXED_EPOCH + 86_400 * 400, "D: 둘째")
    # 16진 이름 브랜치(status.md 의 고정 커밋 글).
    run(["git", "-C", str(home), "branch", "deadbeef", first], home, environment)
    domain = home / ".project_manager" / "wiki" / "domain"
    for relative, text in domain_pages(upstream, {"first": first, "second": second}).items():
        target = domain / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(text.encode("utf-8"))
    wiki = home / ".project_manager" / "wiki"
    (wiki / "architecture.md").write_bytes(ARCHITECTURE_TEXT.format(pin=upstream["main"][PIN_STALE_INDEX]).encode("utf-8"))
    (wiki / "status.md").write_bytes(STATUS_TEXT.encode("utf-8"))
    set_local_conf_value(home, UPSTREAM_KEY, "../D-upstream")
    # manifest 에 폴더 항목(tools 전체), `@source` 항목, 원본 없는 `@target-owned` 항목을 더한다.
    manifest = home / ".project_manager" / "engine.manifest"
    manifest.write_bytes(manifest.read_bytes() + "\n".join(MANIFEST_EXTRA_LINES).encode("utf-8") + b"\n")
    # 출하 도구 하나는 추적하지 않은 채 둔다(미추적 수 안내).
    (home / ".project_manager" / "tools" / "zz_untracked_tool.py").write_bytes(b"# untracked\n")
    commit_tracked(home, environment, FIXED_EPOCH + 86_400 * 401, "D: 문서")
    return home


def commit_tracked(home: Path, environment: dict, epoch: int, message: str) -> str:
    """홈의 지금 파일을 모두 더해 커밋한다(첫 호출은 저장소를 만든다). 미추적으로 둘 파일은 이 뒤에 만든다."""
    if not (home / ".git").exists():
        run(["git", "init", "-q", "-b", "main", str(home)], home, environment)
        run(["git", "-C", str(home), "config", "core.autocrlf", "false"], home, environment)
    untracked_tool = home / ".project_manager" / "tools" / "zz_untracked_tool.py"
    run(["git", "-C", str(home), "add", "-A", "--", ".", f":(exclude){untracked_tool.relative_to(home).as_posix()}"],
        home, environment)
    run(["git", "-C", str(home), "commit", "-q", "--allow-empty", "-m", message], home, environment, extra=dated(epoch))
    return run(["git", "-C", str(home), "rev-parse", "HEAD"], home, environment).decode("ascii").strip()


FAILURE_TITLE_PAGE = "---\ntitle: 2026\ncovers: [src/a.py]\n---\n본문\n"
FAILURE_ARCHITECTURE = "---\n- 목록\n- 머리말\n---\n본문\n"


def make_failure_homes(work: Path, home_d: Path, environment: dict) -> list[tuple[str, Path]]:
    """실패 홈 둘(홈 D 사본에 한 곳씩): 제목이 정수인 페이지, 머리말이 목록인 architecture.md."""
    import shutil

    homes = []
    for name, relative, text in (("D-title", Path(".project_manager/wiki/domain/zz-title.md"), FAILURE_TITLE_PAGE),
                                 ("D-architecture", Path(".project_manager/wiki/architecture.md"), FAILURE_ARCHITECTURE)):
        copy = work / name
        shutil.copytree(home_d, copy, symlinks=True)
        (copy / relative).write_bytes(text.encode("utf-8"))
        homes.append((name, copy))
    return homes
