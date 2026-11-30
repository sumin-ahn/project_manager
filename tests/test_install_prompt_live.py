"""릴리즈 카드의 설치 프롬프트로 세 하네스 에이전트가 프레임워크를 설치하는지 (release tier · 기본 skip, T-1082).

에이전트에게 주는 글은 카드 3단계 설치 프롬프트 블록에서 저장소 주소·태그·PM 홈 경로만 바꾼 것이다.
받을 저장소는 시험 중인 작업 트리를 커밋 하나로 담고 엔진 판 태그를 단 로컬 폴더다(네트워크로 받지 않는다).
통과 여부는 세션이 끝난 뒤의 명령 결과(`_install_problems`)로만 정하고, 모델 출력은 실패 메시지에만 싣는다.
설치되는 하네스 수는 보지 않는다(`--harness` 생략은 이 PC 의 PATH 에 있는 하네스만 깐다).
"""
from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

import pm_engine
from pm_engine.domain import install_rules
from pm_engine.infra import conf_store

from conftest import codex_auth_available, drop_codex_auth, make_codex_home, run_codex_exec
from _manager_home import make_committed_source
from _opencode_model import LIVE_MODEL
from test_fresh_adopter_runtime_smoke import CLAUDE_MODEL, _baseline_adopter, _import_adopter, _live_env
from test_manager_release_card import ROOT_CARD, _release_section
from test_release_cluster import CODEX_MODEL, _run_opencode_live

REPO = Path(__file__).resolve().parents[1]
_RELEASE_LIVE = os.environ.get("PM_ORCH_LIVE_RELEASE") == "1"
_CLAUDE_TIMEOUT = int(os.environ.get("PM_ORCH_LIVE_RELEASE_CLAUDE_TIMEOUT", "600"))
_CODEX_TIMEOUT = int(os.environ.get("PM_ORCH_LIVE_RELEASE_CODEX_TIMEOUT", "600"))
_OPENCODE_TIMEOUT = int(os.environ.get("PM_ORCH_LIVE_RELEASE_TIMEOUT", "600"))

# 카드 3단계의 설치 프롬프트 블록 — 라벨 줄 바로 뒤 text 블록 하나.
_INSTALL_BLOCK = re.compile(r"^   설치 프롬프트:\n\n   ```text\n(.*?)^   ```", re.MULTILINE | re.DOTALL)
# 채우는 자리 세 종류: 저장소 주소(https 하나), 태그(vX.Y.Z), PM 홈 경로(<경로>).
_FILL_SLOTS = re.compile(r"https://\S+|vX\.Y\.Z|<경로>")


def _install_prompt_template(section: str) -> str:
    """카드 3절에서 설치 프롬프트 블록 하나를 집는다 — 블록이 1개가 아니거나 자리 수가 다르면 채우기 전에 실패한다."""
    blocks = _INSTALL_BLOCK.findall(section)
    assert len(blocks) == 1, f"릴리즈 카드 3단계의 설치 프롬프트 블록이 {len(blocks)}개다"
    template = textwrap.dedent(blocks[0])
    slots = _FILL_SLOTS.findall(template)
    assert sum(s.startswith("https://") for s in slots) == 1 and "vX.Y.Z" in slots and slots.count("<경로>") == 1, template
    return template


def _install_prompt(source: Path, tag: str, dest: Path, section: str | None = None) -> str:
    """카드 문구에서 저장소 주소·태그·경로 자리만 바꾼다(나머지 글자는 그대로)."""
    template = _install_prompt_template(_release_section(ROOT_CARD) if section is None else section)
    return _FILL_SLOTS.sub(
        lambda m: str(source) if m.group(0).startswith("https://") else {"vX.Y.Z": tag, "<경로>": str(dest)}[m.group(0)],
        template)


def _install_source(root: Path) -> tuple[Path, str, str]:
    """시험 중인 작업 트리를 커밋 하나로 담은 저장소에 엔진 판 태그를 단다 → (경로, 태그, HEAD)."""
    source = make_committed_source(root)
    tag = pm_engine.ENGINE_REV
    subprocess.run(["git", "-C", str(source), "tag", tag], check=True)
    head = subprocess.run(["git", "-C", str(source), "rev-parse", "HEAD"], capture_output=True,
                          text=True, check=True).stdout.strip()
    return source, tag, head


def _run(argv, cwd: Path) -> subprocess.CompletedProcess:
    return subprocess.run(argv, cwd=str(cwd), capture_output=True, text=True, encoding="utf-8",
                          errors="replace", env={**os.environ, "PM_NONINTERACTIVE": "1"})


def _install_problems(dest: Path, harness: str, source_head: str) -> list[str]:
    """설치가 끝났는지 명령으로 본다 — 어긋난 항목 목록(빈 목록이면 통과)."""
    receipt = dest / ".project_manager" / "install.json"
    if not receipt.is_file():
        return [f"PM 홈 설치 기록 없음: {receipt}"]
    problems = []
    harnesses = json.loads(receipt.read_text(encoding="utf-8"))["harnesses"]
    if harness not in harnesses:
        problems.append(f"설치 하네스 {harnesses} 에 {harness} 없음")
    lint = _run([sys.executable, str(dest / ".project_manager" / "tools" / "board.py"), "lint", "--blocking"], dest)
    if lint.returncode != 0:
        problems.append(f"board.py lint --blocking rc={lint.returncode}\n{lint.stdout[-1500:]}{lint.stderr[-800:]}")
    count = _run(["git", "-C", str(dest), "rev-list", "--count", "HEAD"], dest)
    if count.stdout.strip() != "1":
        problems.append(f"커밋 수 {count.stdout.strip() or count.stderr.strip()} (첫 커밋 하나여야 한다)")
    porcelain = _run(["git", "-C", str(dest), "status", "--porcelain"], dest).stdout
    if porcelain.strip():
        problems.append(f"커밋 안 된 변경:\n{porcelain[-800:]}")
    tracked = set(_run(["git", "-C", str(dest), "ls-files"], dest).stdout.splitlines())
    for name in harnesses:
        dirs, entry_doc = install_rules.ADD_HARNESS_ADAPTER[name]
        missing = [d for d in dirs if not (dest / d).is_dir()]
        missing += [rel for rel in (entry_doc, *install_rules.ADAPTER_CONFIG_CHANNEL[name]) if rel not in tracked]
        if missing:
            problems.append(f"{name} 어댑터 누락(폴더·커밋된 파일): {sorted(set(missing))}")
    for created in ("work", ".repos"):
        if (dest / created).exists():
            problems.append(f"승인 없이 작업 폴더를 만들었다: {dest / created}")
    upstream_rev = conf_store.load(dest / ".project_manager" / "local.conf").values.get("upstream.rev")
    if upstream_rev != source_head:
        problems.append(f"설치 소스가 시험 중인 트리가 아니다: upstream.rev={upstream_rev} ≠ {source_head}")
    return problems


def _assert_installed(dest: Path, harness: str, source_head: str, proc) -> None:
    problems = _install_problems(dest, harness, source_head)
    assert not problems, (
        "\n".join(problems)
        + f"\n--- {harness} rc={proc.returncode} stdout(tail) ---\n{proc.stdout[-3000:]}"
        + f"\n--- stderr(tail) ---\n{proc.stderr[-1500:]}")


def _prepare(root: Path) -> tuple[str, Path, Path, str]:
    source, tag, head = _install_source(root)
    agent = root / "agent"
    agent.mkdir()
    dest = agent / "pm-home"
    return _install_prompt(source, tag, dest), agent, dest, head


@pytest.mark.release
@pytest.mark.skipif(not _RELEASE_LIVE or not shutil.which("claude"),
                    reason="설치 프롬프트 라이브(claude) — PM_ORCH_LIVE_RELEASE=1 + claude CLI 필요.")
def test_install_prompt_live_claude(harness_tmp_path):
    prompt, agent, dest, head = _prepare(harness_tmp_path)
    proc = subprocess.run(
        ["claude", "-p", "--model", CLAUDE_MODEL, "--allowedTools", "Bash", "--dangerously-skip-permissions", prompt],
        cwd=str(agent), capture_output=True, text=True, encoding="utf-8", errors="replace",
        env=_live_env(CLAUDE_MODEL), timeout=_CLAUDE_TIMEOUT)
    _assert_installed(dest, "claude", head, proc)


@pytest.mark.release
@pytest.mark.skipif(not _RELEASE_LIVE or not shutil.which("codex") or not codex_auth_available(),
                    reason="설치 프롬프트 라이브(codex) — PM_ORCH_LIVE_RELEASE=1 + codex auth 필요.")
def test_install_prompt_live_codex(harness_tmp_path):
    prompt, agent, dest, head = _prepare(harness_tmp_path)
    home = make_codex_home(harness_tmp_path)
    try:
        proc = run_codex_exec(prompt, agent, home, model=CODEX_MODEL, timeout=_CODEX_TIMEOUT,
                              sandbox="danger-full-access")
    finally:
        drop_codex_auth(home)
    _assert_installed(dest, "codex", head, proc)


@pytest.mark.release
@pytest.mark.skipif(not _RELEASE_LIVE or not shutil.which("opencode"),
                    reason="설치 프롬프트 라이브(opencode) — PM_ORCH_LIVE_RELEASE=1 + opencode CLI 필요.")
def test_install_prompt_live_opencode(harness_tmp_path):
    prompt, agent, dest, head = _prepare(harness_tmp_path)
    proc = _run_opencode_live(
        ["opencode", "run", "--standalone", "--agent", "build", "--auto", "-m", LIVE_MODEL, prompt],
        cwd=agent, env=_live_env(LIVE_MODEL), timeout=_OPENCODE_TIMEOUT)
    _assert_installed(dest, "opencode", head, proc)


# ── 모델 없이 매 회귀에 도는 확인 ──────────────────────────────────────────────

def test_install_prompt_fill_changes_only_address_tag_and_path(tmp_path):
    """채움은 주소·태그·경로 자리만 바꾼다. 되돌리면 카드 원문과 글자 단위로 같고, 블록·자리 수가 어긋나면 채우지 않는다."""
    section = _release_section(ROOT_CARD)
    template = _install_prompt_template(section)
    source, dest = tmp_path / "src-repo", tmp_path / "home-dir"
    filled = _install_prompt(source, "v0.0.0-fill", dest)
    assert not _FILL_SLOTS.search(filled.replace(str(source), "")), filled
    restored = (filled.replace(str(source), re.search(r"https://\S+", template).group(0))
                .replace(str(dest), "<경로>").replace("v0.0.0-fill", "vX.Y.Z"))
    assert restored == template
    block = _INSTALL_BLOCK.search(section).group(0)
    for broken in (section.replace(block, ""),                      # 블록 0개
                   section.replace(block, block + "\n" + block),     # 블록 2개
                   section.replace("<경로>", "<경로> <경로>", 1)):      # 자리 수 불일치
        with pytest.raises(AssertionError):
            _install_prompt(source, "v0.0.0-fill", dest, broken)


def test_install_source_clones_at_the_engine_tag(tmp_path):
    source, tag, head = _install_source(tmp_path)
    clone = tmp_path / "clone"
    proc = _run(["git", "clone", "-q", "--branch", tag, str(source), str(clone)], tmp_path)
    assert proc.returncode == 0, proc.stderr
    assert _run(["git", "-C", str(clone), "rev-parse", "HEAD"], tmp_path).stdout.strip() == head
    assert (clone / "pm-import.sh").is_file() and (clone / "ADOPT.md").is_file()


def test_install_judgement_needs_one_commit_and_no_work_folder(tmp_path):
    dest = _import_adopter(tmp_path, "claude")
    head = _run(["git", "-C", str(REPO), "rev-parse", "HEAD"], REPO).stdout.strip()
    assert any("커밋 수" in p for p in _install_problems(dest, "claude", head))
    _baseline_adopter(dest)
    assert _install_problems(dest, "claude", head) == []
    assert any("opencode 없음" in p for p in _install_problems(dest, "opencode", head))
    (dest / "work").mkdir()
    assert any("작업 폴더" in p for p in _install_problems(dest, "claude", head))


def test_install_judgement_catches_each_remaining_item(tmp_path):
    """판정의 나머지 항목(설치 소스, .repos, 어댑터 파일 커밋과 커밋 안 된 변경, lint)도 어긋남을 하나씩 잡는다."""
    dest = _import_adopter(tmp_path, "claude")
    head = _run(["git", "-C", str(REPO), "rev-parse", "HEAD"], REPO).stdout.strip()
    _baseline_adopter(dest)
    assert _install_problems(dest, "claude", head) == []
    assert any("upstream.rev" in p for p in _install_problems(dest, "claude", "0" * 40))
    (dest / ".repos").mkdir()
    assert any("작업 폴더" in p for p in _install_problems(dest, "claude", head))
    (dest / ".repos").rmdir()
    untracked = _run(["git", "-C", str(dest), "rm", "-q", "--cached", ".claude/settings.json"], dest)
    assert untracked.returncode == 0, untracked.stderr
    problems = _install_problems(dest, "claude", head)
    assert any("어댑터 누락" in p for p in problems) and any("커밋 안 된 변경" in p for p in problems), problems
    ticket = dest / ".project_manager" / "wiki" / "tickets" / "open" / "T-0001-x.md"
    ticket.write_text("---\nid: T-0001\ntitle: x\nstatus: open\ndepends_on: [T-9999]\n---\n# T-0001\n",
                      encoding="utf-8")
    assert any("lint --blocking" in p for p in _install_problems(dest, "claude", head))
