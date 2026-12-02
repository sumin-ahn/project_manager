"""pre-push 회귀 통과 조건 훅 (층: infra).

훅 본문과 버전 표기, git 이 해소한 훅 폴더, 설치와 버전 불일치 차단 안내를 소유한다.
"""
from __future__ import annotations

import contextlib
import os
import re
import subprocess
import sys
from pathlib import Path

from pm_engine.infra import fs, pm_paths, python_env


# ── 회귀 통과 조건 ──────────────────────────────────────────────────────
# PM 홈 push 의 회귀 통과 조건은 엔진의 `regression check --cwd .`(실패면 `regression run --cwd .`)다.
# PM 홈이 어느 등록 저장소의 트리인지는 엔진 판정(`verification.tree_target`·원격 주소·areas.md·풀)이
# 정한다 — 코드가 PM 홈 git 에 있는 설치(임베드 형상)는 그 저장소의 검증 값으로 판정하고, 코드가
# 슬롯에만 있는 설치(분리 형상)는 "검증 대상 아님" rc0 이라 lint 통과 조건만 남는다. 본문은 형상·
# 저장소 이름을 싣지 않아 설치마다 같다(인터프리터만 다르다).

def _hooks_dir_resolution(home) -> tuple[Path | None, str | None]:
    """git 이 해소한 훅 디렉토리와 **판정 불능 사유** — 훅 위치 질의의 단일 git 호출 지점.

    반환은 세 경우뿐이고, 사유 유무가 곧 호출부의 방향을 가른다:
      · `(Path, None)`  — 해소 성공.
      · `(None, 사유)`  — **git 은 있는데 답을 못 했다**(rc≠0). 이 저장소의 훅 위치를 확정할 수
        없다는 뜻이라 판정 불능이다. 실측 클래스: global config 에 Windows 경로가 이스케이프
        없이 적혀(`hooksPath = C:\\Users\\…`) git 이 파싱에 실패하는 경우 — 그 repo 의 **모든**
        git 호출이 rc=128 이 되고, 종전 침묵 None 은 이 경우에 훅 버전 판정을 통째로 no-op 으로
        만들었다(가드가 없는 것과 같다).
      · `(None, None)` — **git 을 부르지 못했다**(바이너리 부재·spawn 실패). 이 트리에서는 훅
        자체가 실행되지 않으므로 판정 대상이 없다(종전 '위치 해소 불가 = 무영향'과 같은 결론).

    git 은 이 트리의 저장소만 답한다(`GIT_CEILING_DIRECTORIES` 를 트리의 부모로 둬 조상 저장소로
    올라가지 않는다). `.git` 이 저장소가 아닌 트리에서는 조상 저장소의 훅 폴더 대신 rc≠0 이 된다.
    """
    # encoding 명시 — git path 출력(Korean 경로 가능)을 cp949 로 디코딩하지 않도록 utf-8 고정.
    try:
        r = subprocess.run(["git", "-C", str(home.root), "rev-parse", "--git-path", "hooks"],
                           capture_output=True, text=True,
                           encoding="utf-8", errors="replace",
                           env={**os.environ, "GIT_CEILING_DIRECTORIES": str(home.root.parent)})
    except OSError:
        return None, None                      # git 부재·spawn 실패 — 훅 실행도 없는 환경.
    if r.returncode != 0:
        detail = (r.stderr or r.stdout or "").strip().splitlines()
        first = detail[0] if detail else "사유 출력 없음"
        return None, f"git rev-parse --git-path hooks rc={r.returncode}: {first}"
    d = Path(r.stdout.strip())
    return (d if d.is_absolute() else home.root / d), None


def _hooks_dir(home) -> Path | None:
    """훅 디렉토리 (해소 실패는 None) — 설치 경로(`install_pre_push_hook`)가 쓰는 얇은 입구.

    사유가 필요한 판정 경로는 `_hooks_dir_resolution` 을 직접 쓴다.
    """
    return _hooks_dir_resolution(home)[0]


# 엔진이 설치한 훅임을 알아보는 서명 — 버전 판정이 남의 pre-push 훅까지 막지 않게 한다.
_PM_HOOK_SIGNATURE = "pm pre-push gate"

# 본문 버전 스탬프 — "이 훅이 어느 버전인가"를 파일 자신이 말하게 한다. 통과 조건 명령을 바꿀 때
# 이 값을 올리면, 이미 깔린 옛 훅이 스스로 옛 버전임을 드러낸다.
PM_HOOK_REV = 5
_PM_HOOK_REV_PREFIX = "# pm-hook-rev: "

# 설치된 훅에서 인터프리터를 되읽는 규칙 — 채택자의 런처 선택(`py -3.12` 등)이 버전 판정을
# 뒤집지 않게 한다(본문 대조를 그 인터프리터로 조립한다).
# (옛 판 rev 3·4 의 회귀 줄은 `[ -d tests ]` 블록 안이라 들여쓰기가 붙는다 — 앞 공백을 캡처 밖에서 흘린다.)
_PM_HOOK_INTERPRETER_RE = re.compile(
    r"^[ \t]*(?P<py>\S.*?) \.project_manager/tools/board\.py regression check", re.M,
)


def pre_push_hook_body(py: str | None = None) -> str:
    """pre-push 훅 본문 **단일 진실** — 설치·버전 대조가 같은 문자열을 본다.

    두 쪽이 각자 본문을 알면 "설치된 훅이 현행인가"를 물을 수 없다(그게 옛 버전 훅이 조용히
    사는 채널이었다). `py` 미지정이면 호출 시점 인터프리터를 탐지한다.

    본문은 **통과 조건 둘**을 싣는다:
      1. **회귀 통과 조건** — `regression check --cwd .`, rc≠0 이면 `regression run --cwd .`. 훅은 push
         되는 트리의 루트에서 실행되므로(git) `--cwd .` 가 곧 PM 홈이다. `--cwd` 는 대여 슬롯 순회를
         끈다. 검증 여부는 엔진 판정이 정한다 — 분리 형상 PM 홈은 "검증 대상 아님" rc0, 임베드 형상은
         그 저장소의 검증 값(정하지 않음 rc1 · 없음 rc0 · 명령 실행 green rc0/red rc1).
      2. **lint 통과 조건** — 대상이 그 트리 자신의 board/wiki 라 코드 유무와 무관하다. **항상** 돈다
         (차단을 강제하는 상시 호출자는 이 훅 하나뿐이다)."""
    interpreter = py if py is not None else python_env._detect_py()
    return (
        "#!/bin/sh\n"
        "# pm pre-push gate — 회귀 통과 조건(PM 홈이 담은 등록 저장소의 검증 방법) AND lint 통과 조건(항상). "
        "board.py init 이 설치.\n"
        f"{_PM_HOOK_REV_PREFIX}{PM_HOOK_REV}\n"
        f"{interpreter} .project_manager/tools/board.py regression check --cwd . || \\\n"
        f"  {interpreter} .project_manager/tools/board.py regression run --cwd . || exit 1\n"
        f"{interpreter} .project_manager/tools/board.py lint --blocking || exit 1\n"
    )


def _legacy_pre_push_hook_bodies(py: str) -> tuple[str, ...]:
    """**알려진 옛 버전 본문** 전수 (rev 미표기·rev 2·rev 3·rev 4 네 버전) — 정확일치 registry.

    차단 여부는 이 registry 가 아니라 "현행 본문인가" 하나로 갈린다(비-현행은 전부 차단). registry
    가 가르는 것은 안내의 사유 낱말뿐이다 — 아는 버전이면 "옛 버전", 모르는 본문이면 "엔진이 모르는
    본문"이라고 말해 채택자가 자기 훅에 무슨 일이 있었는지 구분할 수 있게 한다.
    """
    return (
        # rev 미표기 버전 — 회귀 통과 조건이 `--final` 없이 FULL 을 요구하던 본문. 활성 리뷰 사이클
        # 중에는 축소 실행의 rc0 을 push 허가로 읽어 통과 조건이 열린다(차단의 직접 대상).
        "#!/bin/sh\n"
        "# pm pre-push gate — green 회귀 AND lint 게이트만 push. board.py init 이 설치.\n"
        f"{py} .project_manager/tools/board.py regression check || \\\n"
        f"  {py} .project_manager/tools/board.py regression run || exit 1\n"
        f"{py} .project_manager/tools/board.py lint --gate || exit 1\n",
        # rev 2 — 회귀 통과 조건이 트리를 보지 않고 **항상** 돌던 본문. 코드가 없는 분리 구성 PM 홈
        # 에서도 회귀를 요구해, 슬롯 스위트 전량이 board/wiki push 의 조건이 됐다(채택자 제보).
        # 이 훅이 남아 있으면 갱신·부트스트랩이 현행 본문으로 다시 쓴다(`pm-config init` 도 다시 쓴다).
        "#!/bin/sh\n"
        "# pm pre-push gate — green 회귀 AND lint 게이트만 push. board.py init 이 설치.\n"
        f"{_PM_HOOK_REV_PREFIX}2\n"
        f"{py} .project_manager/tools/board.py regression check || \\\n"
        f"  {py} .project_manager/tools/board.py regression run --final || exit 1\n"
        f"{py} .project_manager/tools/board.py lint --gate || exit 1\n",
        # rev 3: lint 줄이 지금의 `--blocking` 대신 옛 플래그(아래 리터럴)를 쓰던 본문. 그 이름이 없어져 이 훅의 lint 줄은
        # argparse 가 거부한다. 갱신·부트스트랩이 현행 본문으로 다시 쓴다(`pm-config init` 도 다시 쓴다).
        "#!/bin/sh\n"
        "# pm pre-push gate — 회귀 게이트(tests/ 있는 트리만) AND lint 게이트(항상). "
        "board.py init 이 설치.\n"
        f"{_PM_HOOK_REV_PREFIX}3\n"
        "if [ -d tests ]; then\n"
        f"  {py} .project_manager/tools/board.py regression check || \\\n"
        f"    {py} .project_manager/tools/board.py regression run --final || exit 1\n"
        "else\n"
        '  echo "pre-push: 회귀 게이트 비대상 — 이 트리에 tests/ 없음(PM 홈) · lint 게이트만"\n'
        "fi\n"
        f"{py} .project_manager/tools/board.py lint --gate || exit 1\n",
        # rev 4: 회귀 줄이 `[ -d tests ]` 블록 안에서 `regression run --final` 을 부르던 본문. `--final` 이
        # 없어져 그 줄은 argparse 가 거부하고, 시험 폴더 이름으로 PM 홈을 가렸다. 갱신·부트스트랩이 현행
        # 본문으로 다시 쓴다(`pm-config init` 도 다시 쓴다).
        "#!/bin/sh\n"
        "# pm pre-push gate — 회귀 통과 조건(tests/ 있는 트리만) AND lint 통과 조건(항상). "
        "board.py init 이 설치.\n"
        f"{_PM_HOOK_REV_PREFIX}4\n"
        "if [ -d tests ]; then\n"
        f"  {py} .project_manager/tools/board.py regression check || \\\n"
        f"    {py} .project_manager/tools/board.py regression run --final || exit 1\n"
        "else\n"
        '  echo "pre-push: 회귀 통과 조건 비대상 — 이 트리에 tests/ 없음(PM 홈) · lint 통과 조건만"\n'
        "fi\n"
        f"{py} .project_manager/tools/board.py lint --blocking || exit 1\n",
    )


def _normalized(path: Path) -> Path:
    """대소문자·심볼릭 링크·`..` 를 걷어낸 경로(자기 `.git` 안인지 견줄 때 쓴다)."""
    return Path(os.path.normcase(str(path.resolve(strict=False))))


def install_pre_push_hook(home) -> bool:
    """Install the pre-push check (회귀 + lint). Idempotent. 자기 저장소의 훅 폴더에만 쓴다.

    두 단계를 AND 로 묶는다:
      1. 회귀 통과 조건 — `regression check --cwd .` 실패 시 `regression run --cwd .`. PM 홈이 담은
         등록 저장소가 있을 때만(임베드 형상) 그 검증 값으로 판정하고, 없으면(분리 형상) 엔진이
         "검증 대상 아님" rc0 을 낸다 — 판정은 엔진(`verification.tree_target`)이 push 시점에 한다.
      2. lint 통과 조건 — `lint --blocking` 차단 카테고리(dangling/unstable-ref/
         dependency/thin) 발견 시 push 실패. status drift 자문성은 차단 안 함. 두 구성 모두 돈다.

    **쓰는 자리는 `REPO/.git` 아래 하나다.** git 은 훅 위치를 물으면 트리를 걸어올라가 답하므로
    (비-git 폴더에서 물으면 상위 저장소의 훅 폴더를, `core.hooksPath` 가 선언돼 있으면 그 폴더를
    돌려준다), 그 답을 그대로 쓰면 남의 저장소 pre-push 를 덮는다(실측: `pm_import --into <남의
    저장소의 비-git 하위>` 가 그 저장소의 훅을 교체 · 원본 소실). 판정 입력은 세 값(자기 `.git`,
    해소한 훅 폴더, 이미 있는 pre-push 의 서명 바이트)이고, 넷 중 어느 관문에서 멈추든 사유가 stderr 에
    1줄 남는다(침묵 False 없음). 서명 없는 남의 훅은 덮지 않는다(lint 판정과 같은 `_is_pm_hook`). 그 훅을
    읽지 못하면 예외가 그대로 올라간다. `pm-config init` 이 (재)설치하므로 멱등·재설치 안전.
    """
    # 자기 `.git` 이 디렉터리인 트리만 plain 훅의 대상이다 — 비-git 폴더·linked worktree
    # (`.git` 이 gitfile)는 여기서 멈춘다(슬롯의 보호훅은 worktree_pool 이 설치한다).
    own = home.root / ".git"
    if not own.is_dir():
        print(f"{PM_HOOK_NOTICE_PREFIX}설치 생략 — 자기 `.git` 디렉터리가 없습니다 "
              f"({own}) · 훅은 자기 저장소의 `.git/hooks` 에만 씁니다.", file=sys.stderr)
        return False
    hooks = _hooks_dir(home)
    if hooks is None:
        print(f"{PM_HOOK_NOTICE_PREFIX}설치 생략 — git 이 훅 디렉토리를 해소하지 못해 "
              "설치할 자리를 확정할 수 없습니다.", file=sys.stderr)
        return False
    # 대소문자·심볼릭 링크·`..` 를 걷어낸 뒤 비교한다(`Path.is_relative_to` 는 문자열 비교라
    # 정규화 전 경로로는 같은 자리를 다른 자리로 읽는다 · `app.session_snapshot._wip_probe_targets` 와 같은 관용구).
    own_resolved = _normalized(own)
    hooks_resolved = _normalized(hooks)
    if not hooks_resolved.is_relative_to(own_resolved):
        print(f"{PM_HOOK_NOTICE_PREFIX}설치 생략 — 해소된 훅 폴더가 자기 `.git` 밖입니다 "
              f"(훅 폴더 {hooks_resolved} · 자기 .git {own_resolved}).", file=sys.stderr)
        return False
    hook = hooks / "pre-push"
    if hook.is_file() and not _is_pm_hook(fs.read_bytes_shared(hook)):
        print(_FOREIGN_HOOK_KEPT.format(hook=hook), file=sys.stderr)
        return False
    hooks.mkdir(parents=True, exist_ok=True)
    _write_hook_atomic(hook, pre_push_hook_body())
    return True


def _is_pm_hook(data: bytes) -> bool:
    """훅 바이트에 PM 서명이 있는가 — 서명 바이트를 견주는 곳은 여기 하나다(lint 판정·설치 공용)."""
    return _PM_HOOK_SIGNATURE.encode("utf-8") in data


def _write_hook_atomic(hook: Path, body: str) -> None:
    """훅 파일을 temp + `fs.atomic_replace` 로 **원자 교체**한다 (`fs.write_json_atomic` 과 같은 방식).

    같은 inode 에 truncate-rewrite 하면 **실행 중인 훅을 자기 자신이 덮을 수 있다** — shell 은
    스크립트를 실행하며 읽으므로 파일 오프셋이 바뀐 바이트를 이어 읽어 구문이 깨진다(정렬에 따라
    fail-open 방향도 나온다). 새 inode 로 갈아끼우면 실행 중인 shell 은 옛 fd 를 그대로 읽어
    끝까지 온전하다.
    실행 권한은 **교체 전 tmp 에** 준다 — 교체 뒤에 chmod 하면 그 사이 훅이 실행 불가다.
    **어느 단계가 실패하든 tmp 를 지운다** — 쓰기·chmod·교체 세 단계가 모두 정리 범위다(교체만
    감싸면 앞 단계 실패에서 잔재가 남아 서술과 어긋난다). `pre-push.<pid>.tmp` 는 git 이 실행하지
    않는 이름이라 무해했지만, 실패마다 훅 디렉토리에 잔재가 쌓인다. 실패 자체는 그대로
    올린다(호출부가 판정)."""
    tmp = hook.with_name(f"{hook.name}.{os.getpid()}.tmp")
    try:
        tmp.write_text(body, encoding="utf-8", newline="\n")
        tmp.chmod(0o755)
        fs.atomic_replace(tmp, hook)
    except OSError:
        with contextlib.suppress(OSError):
            tmp.unlink()
        raise


# ── 구형 서명 훅 감지 (fail-closed) ─────────────────────────────────────────
# 훅 본문은 **설치 시점에 고정**되므로 엔진이 통과 조건 명령을 바꿔도 이미 설치된 훅은 옛 명령을
# 계속 돈다. 실측 클래스: 축소 실행(`--final` 부재) 훅이 targeted 결과 rc0 을 push 허가로 해석해
# FULL 플래그 없이 push 가 열린다. 그래서 회귀 통과 조건이 진입할 때 버전을 대조하고, 현행이 아니면
# **차단**한다(고치지 않는다).
#
# 자동 교체(치유)를 두지 않는 이유: 교체는 *다음* 실행부터 유효한데 지금 돌고 있는 것은 교체 전
# 본문이라, 그 실행의 축소 rc0 을 옛 훅이 push 허가로 읽는다. 그 창을 닫으려면 "방금 고쳤다"를
# 별 프로세스(훅 `check || run` 2단계)에 전달해야 하고, 그건 공유 상태이며 공유 상태는 경합·TTL·
# 표시 탈취를 낳는다(4라운드 실증). 차단은 상태가 필요 없다 — 판정 한 번이 곧 결론이다.

# git config 순수 파서 — `core.hooksPath` 값 하나만 읽는다(subprocess 0). git 은 섹션·키 이름을
# **대소문자 무관**으로 다루므로 매칭도 그렇게 한다(`[CORE] HooksPath` 도 같은 키다).
_GIT_CONFIG_SECTION_RE = re.compile(r"^\s*\[(?P<name>[^\]\s]+)(?:\s+\"(?P<sub>[^\"]*)\")?\]")
_GIT_CONFIG_ENTRY_RE = re.compile(r"^\s*(?P<key>[A-Za-z][A-Za-z0-9-]*)\s*=\s*(?P<value>.*)$")

# 이 섹션이 있으면 값 해석을 포기한다 — 포함 파일의 선언이 최종 값을 뒤집을 수 있는데, 그 파일까지
# 따라가는 것은 git config 해소를 다시 구현하는 일이다(fail-open 이 안전한 방향).
_GIT_CONFIG_INCLUDE_SECTIONS = frozenset({"include", "includeif"})
_HOOKS_PATH_KEY = "hookspath"
_HOOKS_PATH_SECTION = "core"

# "선언은 있는데 git 없이 확정 불가" 를 "선언 없음"과 구분하는 표시.
_HOOKS_PATH_UNRESOLVED = object()


def _git_config_value(raw: str) -> str:
    """git config 값 한 줄에서 실제 값만 남긴다 — 인용 해제 + 인용 밖 주석(`#`/`;`) 절단.

    손편집 config 에 `hooksPath = .githooks  # 사내 표준` 같은 줄이 있으면 주석까지 경로로 읽는다
    (git 은 인용 밖 `#`/`;` 부터를 주석으로 본다)."""
    text = raw.strip()
    if text.startswith('"'):
        end = text.find('"', 1)
        return text[1:end] if end != -1 else text[1:]
    for comment in ("#", ";"):
        cut = text.find(comment)
        if cut != -1:
            text = text[:cut]
    return text.strip()


def _config_hooks_path(text: str) -> object | None:
    """git config 원문에서 `core.hooksPath` 선언 값을 순수 파싱한다.

    반환은 셋 중 하나다:
      · `str` — 선언된 값(마지막 선언이 이긴다 · git 의 last-wins 와 같다).
      · `None` — 선언 없음(훅은 기본 위치).
      · `_HOOKS_PATH_UNRESOLVED` — include/includeIf 가 있거나 값이 비어 git 없이 확정 불가.
    """
    section = ""
    value: object | None = None
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped or stripped[0] in "#;":
            continue
        header = _GIT_CONFIG_SECTION_RE.match(line)
        if header is not None:
            section = header.group("name").lower()
            if section in _GIT_CONFIG_INCLUDE_SECTIONS:
                return _HOOKS_PATH_UNRESOLVED
            continue
        if section != _HOOKS_PATH_SECTION:
            continue
        entry = _GIT_CONFIG_ENTRY_RE.match(line)
        if entry is None or entry.group("key").lower() != _HOOKS_PATH_KEY:
            continue
        resolved = _git_config_value(entry.group("value"))
        if not resolved:
            return _HOOKS_PATH_UNRESOLVED
        value = resolved
    return value


def _repo_git_dir(home) -> Path | None:
    """REPO 의 **공용 git 디렉토리** (`.git` 부재·해소 불가면 None = 비-repo).

    규칙:
      · `REPO/.git` 디렉토리 → 그 경로.
      · `REPO/.git` 파일(linked worktree·`gitdir: <경로>`) → 그 gitdir 의 `commondir` 을 따라
        **공용 git 디렉토리**로 올라간다 (훅은 worktree 간 공유다).

    반환 None 은 "이 트리는 판정 대상이 아니다"라는 뜻이다 — 훅 버전 판정도 그 자리에서 끝내고
    git 조회조차 하지 않는다(REPO 가 repo 루트가 아닌 트리에서 조상 repo 의 훅을 끌어오지
    않는다·종전 무영향 보존).
    """
    try:
        git_path = home.root / ".git"
        if git_path.is_dir():
            git_dir = git_path
        elif git_path.is_file():
            pointer = fs.read_text_shared(git_path, encoding="utf-8").strip()
            if not pointer.startswith("gitdir:"):
                return None
            target = Path(pointer[len("gitdir:"):].strip())
            git_dir = target if target.is_absolute() else (home.root / target)
        else:
            return None
        common = git_dir / "commondir"
        if common.is_file():
            relative = fs.read_text_shared(common, encoding="utf-8").strip()
            if relative:
                shared = Path(relative)
                git_dir = shared if shared.is_absolute() else (git_dir / shared)
        return git_dir
    except (OSError, UnicodeError, ValueError):
        return None


def _pure_hooks_dir(home) -> Path | None:
    """훅 디렉토리를 **git 호출 없이** 해소한다 (해소 불가면 None).

    회귀 통과 조건 진입은 hot path 라 여기에 subprocess 를 더하지 않는다 — `_hooks_dir()`(git
    `rev-parse --git-path`)는 설치 경로가 계속 쓰고, 버전 판정은 이 순수 해소를 먼저 쓴다
    (권위 해소는 이 자리에서 훅을 못 찾았거나 이 자리의 훅이 거절로 갈 때만·`_pre_push_hook_verdict`). 규칙:
      · `REPO/.git`(디렉토리·linked worktree 파일) → 공용 git 디렉토리 아래 `hooks/`.
      · repo config 에 `core.hooksPath` 선언이 있으면 **그 값을 파싱해** 훅 위치로 쓴다. 상대
        경로는 git 과 같이 worktree 루트(`REPO`) 기준이고 `~` 는 확장한다(확장 규칙은
        `_expanded_user_path` — 없는 `~user` 는 플랫폼 무관 해소 실패). 존재-only 로 보고
        포기하면 *기본 위치를 가리키는 선언*까지 버전 관리 밖에 남는다.
      · include/includeIf 가 있거나 값이 비면 **None** — 포함 파일의 선언이 최종 값을 뒤집을 수
        있어 git 없이 확정할 수 없다(그 경우는 권위 해소가 받는다).
      · `~user` 미확장도 **None** — 이 순수 해소로는 위치를 확정할 수 없다는 뜻이라 권위 해소가
        그 자리를 받는다(POSIX 만 RuntimeError 로 터지던 비대칭 제거).
    """
    git_dir = _repo_git_dir(home)
    if git_dir is None:
        return None
    try:
        config = git_dir / "config"
        if config.is_file():
            declared = _config_hooks_path(fs.read_text_shared(config, encoding="utf-8"))
            if declared is _HOOKS_PATH_UNRESOLVED:
                return None
            if isinstance(declared, str):
                hooks = pm_paths._expanded_user_path(declared)
                # 상대 `core.hooksPath` 는 git 이 worktree 루트 기준으로 해소한다(프로세스 cwd 아님).
                return (hooks if hooks.is_absolute() else (home.root / hooks)).resolve()
        return (git_dir / "hooks").resolve()
    except (OSError, UnicodeError, ValueError, RuntimeError):
        return None


def _has_pre_push(hooks: Path) -> bool:
    """그 훅 디렉토리에 `pre-push` 파일이 실재하는가 (읽기 실패는 False·fail-soft)."""
    try:
        return (hooks / "pre-push").is_file()
    except OSError:
        return False


def _installed_hook_interpreter(body: str) -> str | None:
    """설치된 훅이 쓰는 인터프리터 (통과 조건 줄이 없으면 None)."""
    match = _PM_HOOK_INTERPRETER_RE.search(body)
    return match.group("py") if match else None


# 훅 버전 안내의 **호출 경로 중립 접두** — 이 판정은 `regression`(스위트 있는 트리)과
# `lint --blocking`(두 구성 모두) 두 진입에서 나온다. 접두가 한 채널 이름(`regression:`)이면 다른
# 채널의 소비자가 그 출력을 자기 채널 산출로 읽다가 파싱에 실패한다(pm_bootstrap 의 lint dump
# 가 `check error (unparsed)` 로 저하되던 자리). 부트스트랩은 이 접두가 아니라 아래 거절 줄 접두로
# 거절을 가린다(이 접두는 해소 실패 알림·설치 생략 줄에도 붙는다).
PM_HOOK_NOTICE_PREFIX = "pre-push 훅: "

# 거절 줄의 접두 — lint·회귀가 훅 판정에서 막을 때 내는 세 줄만 이것으로 시작한다(해소 실패 알림·설치
# 생략 줄은 아님). 부트스트랩(`bootstrap_report._hook_generation_notice`)이 lint 출력에서 거절 줄을
# 가릴 때 이 값을 쓴다 — 사본을 두면 문구를 바꿀 때 조용히 어긋난다.
PM_HOOK_REFUSAL_PREFIX = f"{PM_HOOK_NOTICE_PREFIX}설치된 pre-push 훅"

# 거절 줄 셋 — 안내는 따르면 풀리는 방법만 적는다.
#   · 자기 `.git` 안의 현행 아닌 PM 훅: `pm-config init` 이 현행 본문으로 다시 쓴다(갱신·부트스트랩도 다시 쓴다).
#   · 자기 `.git` 밖 훅 폴더(core.hooksPath)의 현행 아닌 PM 훅: 엔진은 거기 쓰지 않는다. 사용자가 설정을
#     지우고 init 하거나 그 파일을 지운다.
#   · 읽지 못한 훅: 서명 유무를 모른다. 읽게 하면 다음 판정이 서명 바이트로 갈린다.
_STALE_HOOK_REFUSAL = (
    f"{PM_HOOK_REFUSAL_PREFIX}이 {{kind}}입니다 ({{hook}}) — "
    "pm-config init 을 실행한 뒤 다시 시도하십시오."
)
_OUTSIDE_HOOK_REFUSAL = (
    f"{PM_HOOK_REFUSAL_PREFIX}이 {{kind}}입니다 ({{hook}}) — 이 훅 폴더는 자기 .git 밖이라 "
    "엔진이 다시 쓰지 않습니다(pm-config init 도 쓰지 않음). core.hooksPath 설정을 지우고 "
    "pm-config init 을 실행하거나, 이 파일을 지운 뒤 다시 시도하십시오."
)
_UNREADABLE_HOOK_REFUSAL = (
    f"{PM_HOOK_REFUSAL_PREFIX}을 읽지 못해 버전을 판정할 수 없습니다 "
    "({hook}: {error}) — 이 파일을 읽을 수 있게 한 뒤 다시 시도하십시오."
)

# 설치가 남의 훅(서명 없음)을 만났을 때의 생략 줄 — 덮지 않고, 검사가 돌지 않는다는 사실과 켜는 방법을 적는다.
_FOREIGN_HOOK_KEPT = (
    f"{PM_HOOK_NOTICE_PREFIX}설치 생략 — 이미 있는 pre-push 가 PM 훅이 아니라 그대로 둡니다({{hook}}). "
    "이 상태로는 push 때 PM 의 회귀·lint 검사가 돌지 않습니다. 검사를 쓰려면 그 파일을 다른 곳으로 옮긴 뒤 "
    "pm-config init 을 다시 실행하십시오."
)

# git 이 훅 위치 자체를 답하지 못한 경우 — **사유를 실어 알린다**(침묵 no-op 금지). 차단이
# 아니라 경고인 이유는 이 rc≠0 이 두 경우를 합치기 때문이다: (1) config 파싱 실패(실측 원인 —
# git config 는 값의 백슬래시를 이스케이프로 읽으므로 `C:\path\to\hooks` 는 파싱 실패고
# `C:/path/to/hooks` 또는 `\\` 이스케이프로 적어야 한다), (2) git 이 보기엔 저장소가 아닌 트리·dubious ownership
# 등 **환경적 판정불가**. 둘은 rc·문구(로케일 의존)로 갈리지 않는데, 후자를 차단하면 훅을 쓰지
# 않는 정상 경우의 `regression run` 까지 멈춘다. 두 경우 모두 그 git 으로는 push 자체가 서지
# 않으므로 push 통과 조건이 이 침묵으로 우회되지도 않는다 — 잃던 것은 **관측성**이었다(판정이 돌아
# 통과한 것인지 아예 안 돈 것인지 구분 불가). 그 관측성만 되돌린다.
# (`_sha_pin_status` 의 rc≥2 fatal = 환경적 판정불가 규약과 같은 방향이다.)
_UNRESOLVED_HOOKS_NOTICE = (
    f"{PM_HOOK_NOTICE_PREFIX}훅 디렉토리를 해소하지 못해 버전 판정을 생략합니다 ({{reason}}) — "
    "훅을 쓰는 구성이면 git 설정(core.hooksPath 등)을 확인하십시오"
    "(Windows 경로는 `C:/path/to/hooks` 표기 또는 백슬래시 이스케이프)."
)


def _pre_push_hook_verdict(home) -> tuple[str | None, bool]:
    """(거절 줄, 다시 쓸 대상인가). 판정 대상은 git 이 실행하는 pre-push 다.

    순수 해소 자리에 훅이 있으면 그 파일로 판정한다. 통과(현행·남의 훅)면 git 을 부르지 않는다.
    거절로 가는 길에서만 git 의 권위 해소를 한 번 묻고, 훅 폴더가 다르면 순수 자리의 파일은 git 이
    실행하지 않는 남은 파일이라 권위 자리의 훅으로 판정한다(없으면 무영향). git 이 답하지 못하면
    순수 자리 판정을 그대로 쓴다. 남은 파일은 지우지 않는다."""
    if _repo_git_dir(home) is None:
        return None, False                            # 비-repo 트리 — 판정 대상 밖(git 호출 0).
    hooks = _pure_hooks_dir(home)
    if hooks is not None and _has_pre_push(hooks):
        verdict = _hook_file_verdict(home, hooks)
        if verdict[0] is None:
            return verdict                            # 현행·남의 훅 — git 호출 0(지금과 같음).
        authoritative = _hooks_dir_resolution(home)[0]
        if authoritative is None or _normalized(authoritative) == _normalized(hooks):
            return verdict
        return _hook_file_verdict(home, authoritative)
    authoritative, unresolved_reason = _hooks_dir_resolution(home)
    if unresolved_reason is not None:
        # git 이 훅 위치를 답하지 못했다 — 판정을 생략하되 **사유를 남긴다**. 침묵하면
        # "판정이 돌아서 통과"와 "판정이 아예 안 돎"이 같은 결과로 보인다(Windows 실측에서
        # 가드가 통째로 no-op 이었는데도 green 이던 자리).
        print(_UNRESOLVED_HOOKS_NOTICE.format(reason=unresolved_reason), file=sys.stderr)
    hooks = authoritative or hooks
    if hooks is None:
        return None, False                            # 위치 해소 불가 — 비-훅 상태 차단 금지.
    return _hook_file_verdict(home, hooks)


def _hook_file_verdict(home, hooks: Path) -> tuple[str | None, bool]:
    """훅 폴더 하나의 pre-push 를 바이트로 한 번 읽어 (거절 줄, 다시 쓸 대상인가)."""
    hook = hooks / "pre-push"
    try:
        if not hook.is_file():
            return None, False                        # 미설치 — 무영향.
        data = fs.read_bytes_shared(hook)
    except OSError as exc:
        return _UNREADABLE_HOOK_REFUSAL.format(hook=hook, error=exc), False
    if not _is_pm_hook(data):
        return None, False                            # 남의 훅(인코딩 무관) — 대상 아님.
    interpreter = (_installed_hook_interpreter(data.decode("utf-8", errors="replace"))
                   or python_env._detect_py())
    # 본문 비교는 줄 끝을 맞춘 바이트로 한다 — 줄 끝 표기(CRLF·LF)는 판의 차이가 아니다. 서명 유무는 그대로 바이트로 본다.
    body = data.replace(b"\r\n", b"\n")
    if body == pre_push_hook_body(interpreter).encode("utf-8"):
        return None, False                            # 현행 버전 — 무소음 통과.
    legacy = {known.encode("utf-8") for known in _legacy_pre_push_hook_bodies(interpreter)}
    kind = "구버전" if body in legacy else "엔진이 모르는 본문"
    if not _normalized(hooks).is_relative_to(_normalized(home.root / ".git")):
        return _OUTSIDE_HOOK_REFUSAL.format(kind=kind, hook=hook), False
    return _STALE_HOOK_REFUSAL.format(kind=kind, hook=hook), True


def _stale_pre_push_hook_refusal(home) -> str | None:
    """설치된 pre-push 훅이 **현행 버전이 아니면** 차단 안내 1줄, 아니면 None.

    차단 대상은 **pm 서명을 가진 비-현행 훅** 하나다(옛 버전 registry 일치 · 엔진이 모르는 본문
    둘 다). 아는 버전만 골라 다루던 옛 경계는 자동 교체가 있을 때의 것이었다 — 덮어쓰지 않는
    지금은 커스터마이즈 본문도 "이 통과 조건이 무엇을 강제하는지 확정할 수 없는 훅"이라 같은 결론이다.
    registry 는 남아서 안내의 사유 낱말만 가른다(구버전인지, 엔진이 모르는 본문인지).

    **무영향으로 두는 경우 셋**: 훅 미설치 · 서명 바이트 없는 훅(인코딩 무관) · 훅 위치 해소 불가. 셋 다
    "이 트리에 엔진 push 통과 조건이 없다"는 뜻이라, 차단하면 훅을 안 쓰는 정상 경우까지 막는다.
    다만 셋째는 **조용히 두지 않는다** — git 이 훅 위치를 답하지 못하면(rc≠0) 사유를 stderr 에
    남기고 판정을 생략한다(`_UNRESOLVED_HOOKS_NOTICE`). 침묵하면 "판정이 돌아서 통과"와 "판정이
    아예 안 돎"이 호출부에서 같은 값(None)이라, 가드가 통째로 no-op 인 경우가 green 으로 보인다
    (Windows 실측: global config 의 `hooksPath = C:\\Users\\…` 미이스케이프 → 그 repo 의 모든
    git 호출 rc=128 → 버전 판정 전면 no-op).

    서명은 ASCII 바이트라 git 이 실행하는 셸 스크립트라면 인코딩과 무관하게 바이트에 그대로 있다.
    서명 바이트가 없는 파일은 엔진의 통과 조건일 수 없어 남의 훅과 같다. 파일을 읽지 못할 때만
    서명 유무를 몰라 **차단 방향**이고, 안내는 파일을 읽게 하는 것이다. 자기 `.git` 밖 훅 폴더의
    현행 아닌 PM 훅은 엔진이 쓰지 않는 자리라 다시 쓰지 않고, 사용자가 할 일을 거절 줄로 낸다.

    인터프리터는 **설치된 훅의 것**으로 대조한다 — 채택자의 런처 선택(`py -3.12`)이 버전 판정을
    뒤집지 않게.

    판정 대상은 git 이 실행하는 pre-push 다. 훅 위치는 세 갈래다:
      1. 순수 해소(`_pure_hooks_dir`) 자리에 `pre-push` 가 **실재하고 통과**(현행·남의 훅)면 그대로
         끝낸다 — git 을 부르지 않는다(회귀 진입에 subprocess 0).
      2. 그 파일이 거절로 가면 그때만 **git 의 권위 해소**(`_hooks_dir_resolution`)를 한 번 묻는다.
         폴더가 같거나 git 이 답하지 못하면 그 판정을 쓴다. 폴더가 다르면(repo config 밖
         global/system 의 `core.hooksPath`) 순수 자리의 파일은 git 이 실행하지 않는 남은 파일이라
         권위 자리의 훅으로 판정한다(없으면 무영향). 남은 파일은 판정을 막지 않으며, 지우는 것은
         사용자 몫이다.
      3. 순수 자리에 훅이 없으면 권위 해소를 묻는다. 훅은 그 경로에 설치돼 실행되는데 순수 해소는
         `.git/hooks` 를 보고 "미설치"로 읽는 경우다. git 이 **답을 못 하면 사유를 stderr 에
         남기고**, 부르지 못하면(부재·대역) 조용히 순수 해소 결과를 쓴다.

    `REPO` 가 repo 루트가 아닌 트리(`.git` 부재)는 그 앞에서 끝낸다 — 조상 repo 의 훅을 이 트리의
    판정으로 끌어오지 않는다(종전 '위치 해소 불가 = 무영향'과 같은 결론·git 호출 0)."""
    return _pre_push_hook_verdict(home)[0]


def pm_hook_to_rewrite(home) -> bool:
    """서명 있는 현행 아닌 훅인가(갱신 완료·부트스트랩이 다시 쓸 대상). 훅을 다시 읽지 않는다."""
    return _pre_push_hook_verdict(home)[1]
