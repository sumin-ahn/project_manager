"""에이전트 카드 그리기와 카드 원본 사본 맞춤 (층: app).

에이전트 카드(`<어댑터>/agents/` 의 PM 카드)는 위임 모델·추론과 opencode 모델 줄을 clone 마다 다른
local.conf 값으로 그리므로 git 이 추적하지 않는다. 카드 원본(토큰 꼴)의 사본은 엔진 패키지
`agent_cards/<하네스>/` 에 있어 설치·갱신·pull 이 엔진과 함께 나른다. 그래서 init·적용·설치 끝·
부트스트랩은 upstream 없이 이 clone 의 local.conf 로 카드를 그린다. 그리는 렌더는 갱신의 `@render`
와 같은 `update_render._render_text` 라 같은 원본·같은 local.conf 이면 같은 바이트다.
"""
from __future__ import annotations

from collections.abc import Mapping
from pathlib import Path
import shutil
from pm_engine.app import update_render
from pm_engine.domain import conf_schema
from pm_engine.domain import install_rules
from pm_engine.domain import render_rules
from pm_engine.infra import conf_store
from pm_engine.infra import fs
from pm_engine.infra import install_receipt
from pm_engine.infra import manifest_store
from pm_engine.infra import native_agent_card
from pm_engine.infra import skill_inventory

CARD_SOURCE_RELPATH = Path(".project_manager/tools/pm_engine/agent_cards")
# 부트스트랩 알림 줄에 적는 카드 경로 수 — 넘으면 ` …` 로 줄인다.
_NOTICE_PATH_LIMIT = 3
# 카드를 쓴 실행의 다시 열기 알림 — 이 문장은 여기 한 곳에서만 나온다.
SESSION_REOPEN_NOTICE = "Claude·Codex 세션은 새로 열면 새 카드를 쓴다."
# 열린 세션이 시작 때 읽은 카드로 위임하는 하네스. OpenCode 는 떠 있는 서버가 카드 변경을 곧바로 읽는다.
_REOPEN_HARNESSES = frozenset({"claude", "codex"})


def _card_sources(dest_root: Path) -> list[tuple[str, tuple[str, ...], Path]]:
    """설치 기록의 하네스마다 (카드 경로, 표기 판, 원본 사본 파일) — 이름 순.

    어댑터 폴더는 `render_rules.CARD_HARNESS_BY_ADAPTER_DIR`, 표기 판은 설치의 하네스 → 템플릿 표
    (`install_rules.HARNESS_TEMPLATE_DIRS`)에서 얻는다. 그리는 하네스는 어댑터 폴더 실재가 아니라 설치
    기록이 정한다(opencode 전용 홈에도 `.claude/skills` 가 있다). 기록이 없는 트리(제품 checkout)는 그리지 않는다."""
    installed = set(install_receipt.read_install_receipt(dest_root) or ())
    sources: list[tuple[str, tuple[str, ...], Path]] = []
    for adapter, harness in render_rules.CARD_HARNESS_BY_ADAPTER_DIR.items():
        if harness not in installed:
            continue
        for source in sorted((dest_root / CARD_SOURCE_RELPATH / harness).iterdir()):
            if source.is_file():
                sources.append((f"{adapter}/agents/{source.name}",
                                install_rules.HARNESS_TEMPLATE_DIRS[harness], source))
    return sources


def plan_agent_cards(home, dest_root: Path, conf: Mapping[str, str]) -> list[update_render._RenderOutput]:
    """없거나 디스크 글과 다른 카드만 그려 돌려준다(쓰지 않는다).

    비교는 추론 허용집합을 묻지 않는 렌더로 한다(같은 카드는 모델 목록을 조회하지 않는다). 쓸 카드만
    검증 렌더로 다시 그린다 — 검증은 글을 바꾸지 않는다. 렌더 오류(`RenderLeakError`)는 그대로 올린다."""
    dest_root = Path(dest_root)
    skill_names = skill_inventory._installed_skill_entry_names(home)
    outputs: list[update_render._RenderOutput] = []
    for relpath, template_dirs, source in _card_sources(dest_root):
        dst = dest_root / relpath
        draft = update_render._render_text(
            home, source, conf, template_dirs, card_path=relpath,
            skill_names=skill_names, check_reasoning=False)
        if update_render._rendered_text_matches_dest(draft, dst):
            continue
        text = update_render._render_text(
            home, source, conf, template_dirs, card_path=relpath, skill_names=skill_names)
        outputs.append(update_render._RenderOutput(relpath, dst, source, text))
    return outputs


def session_reopen_notice(relpaths) -> str | None:
    """쓴 경로 가운데 Claude·Codex 카드(`<어댑터>/agents/<파일>`, 점으로 시작하는 카드 폴더 무시 규칙 파일은 카드가
    아니다)가 하나라도 있으면 다시 열기 알림 문장, 아니면 None.

    카드 폴더는 `render_rules.CARD_HARNESS_BY_ADAPTER_DIR` 가 정한다. 같은 카드를 두 단계가 써도 문장은 한 번이다."""
    for relpath in relpaths:
        parts = Path(relpath).parts
        if (len(parts) == 3 and parts[1] == "agents" and not parts[2].startswith(".")
                and render_rules.CARD_HARNESS_BY_ADAPTER_DIR.get(parts[0]) in _REOPEN_HARNESSES):
            return SESSION_REOPEN_NOTICE
    return None


def _local_conf(dest_root: Path) -> dict[str, str]:
    return conf_schema.renamed_values(conf_store.load(Path(dest_root) / ".project_manager" / "local.conf"))


def draw_agent_cards(home, dest_root: Path) -> list[str]:
    """이 clone 의 local.conf 로 없거나 다른 카드를 그린다(init·설치 끝). 쓴 카드 경로를 돌려준다."""
    outputs = plan_agent_cards(home, dest_root, _local_conf(dest_root))
    update_render._write_render_outputs(outputs)
    if outputs:
        print(f"  ✓ 에이전트 카드 {len(outputs)}개를 이 PC 의 local.conf 값으로 그렸습니다")
    return [output.relpath for output in outputs]


def refresh_agent_cards(home, dest_root: Path) -> str | None:
    """부트스트랩용 — 없거나 다른 카드를 다시 그리고 알릴 한 줄을 돌려준다. 바뀐 것이 없으면 None.

    렌더 오류면 아무 카드도 쓰지 않고 그 원인을 한 줄로 돌려준다(세션 시작은 막지 않는다). 원인 글이 고칠 곳과
    방법을 말하므로 꼬리는 다시 그리는 명령만 적는다.
    다른 예외는 잡지 않는다."""
    try:
        outputs = plan_agent_cards(home, dest_root, _local_conf(dest_root))
    except render_rules.RenderLeakError as exc:
        return f"⚠ 에이전트 카드를 다시 그리지 못했다(지금 카드는 그대로): {exc} 다시 그리는 명령: pm-config init"
    if not outputs:
        return None
    update_render._write_render_outputs(outputs)
    shown = ", ".join(output.relpath for output in outputs[:_NOTICE_PATH_LIMIT])
    more = " …" if len(outputs) > _NOTICE_PATH_LIMIT else ""
    notice = (f"✓ 에이전트 카드 {len(outputs)}개를 엔진 원본과 이 PC 의 local.conf 로 다시 그렸다 "
              f"({shown}{more}).")
    reopen = session_reopen_notice([output.relpath for output in outputs])
    return f"{notice} {reopen}" if reopen else notice


def _card_source_dir(product_root: Path, adapter: str, harness: str) -> Path | None:
    """출하 manifest 의 카드 폴더 항목(`<어댑터>/agents`, `@source=` 가 있으면 그 경로)이 가리키는 원본 폴더.

    그 하네스의 출하 템플릿에 manifest 가 없거나 manifest 가 카드 폴더를 싣지 않으면 그 하네스는 카드 원본이
    없다 — None."""
    template_dir = install_rules.HARNESS_TEMPLATE_DIRS[harness][0]
    manifest = product_root / "templates" / template_dir / ".project_manager" / "engine.manifest"
    if not manifest.is_file():
        return None
    card_dir = f"{adapter}/agents"
    for entry in manifest_store.read_manifest(manifest):
        if str(entry) == card_dir:
            return product_root / (entry.source_rel or card_dir)
    return None


def sync_package_sources(product_root: Path, *, write: bool = True) -> int:
    """내보내기 — 엔진 패키지의 카드 원본 사본을 카드 원본 폴더와 바이트 그대로 맞춘다.

    원본 폴더는 하네스마다 출하 manifest 의 카드 폴더 항목이 정한다(항목이 없는 하네스는 맞출 원본이 없다).
    원본 폴더의 `.gitignore` 는 싣지 않는다. 원본에 없는 사본 파일은 지운다. `write=False` 면 세기만 한다.
    바뀐(바꿀) 파일 수를 돌려준다."""
    product_root = Path(product_root)
    changed = 0
    for adapter, harness in render_rules.CARD_HARNESS_BY_ADAPTER_DIR.items():
        source_dir = _card_source_dir(product_root, adapter, harness)
        if source_dir is None:
            continue
        copy_dir = product_root / CARD_SOURCE_RELPATH / harness
        sources = {path.name: path for path in source_dir.iterdir()
                   if path.is_file() and path.name != native_agent_card.AGENT_CARD_IGNORE_NAME}
        for name, source in sorted(sources.items()):
            copy = copy_dir / name
            if copy.is_file() and fs.read_bytes_shared(copy) == fs.read_bytes_shared(source):
                continue
            changed += 1
            if write:
                copy_dir.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(source, copy)
        stale = sorted(path for path in copy_dir.iterdir()
                       if path.is_file() and path.name not in sources) if copy_dir.is_dir() else []
        changed += len(stale)
        if write:
            for path in stale:
                path.unlink()
    return changed
