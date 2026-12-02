"""render 엔진 단위 테스트 (T-0131·ADR-0028·ADR-0031·§3.2~3.4).

세 대상을 합성 입력(실 템플릿/manifest 무의존)으로 검증한다:
  1. pm_render.render_adapter — operational plain replace·leak raise·미해소 토큰 드러냄.
     (free-form value-fill 기계 = overlay/slot-fill/conditional-omit 은 ADR-0031 로 제거됨 —
      free-form 은 pm_import FILL 채널이 canonical home 에서 전담.)
  2. manifest_store.read_manifest(@render 파싱·후방호환) + plan/apply render 분기(합성 manifest).
  3. render_lint.lint_render_leak — @render 산출물 한정·활성화 전 안 걸림·blocking(advisory 밖).

실 트리/네트워크 무의존 — tmp_path 합성 + 모듈 직접 로드(다른 엔진 테스트 패턴과 같은 방식).
"""
from __future__ import annotations

from _manager_home import render_home
from _opencode_model import SHIPPED_MODEL
from pm_engine.app import adapter_render
from pm_engine.app import import_fill
from pm_engine.app import import_render
from pm_engine.domain import render_rules

import ast
import importlib.util
import subprocess
from pathlib import Path

import pytest

from _repo_owned_inventory import OWNED, repo_owned_paths
from _textio import write_lf
from pm_engine.infra import manifest_store
from pm_engine.infra.harness import contract
from pm_engine.app import update_plan
from pm_engine.app import update_render
from pm_engine.infra import install_conf
from pm_engine.infra import pm_paths
from pm_engine.infra import skill_inventory
from pm_engine.app import render_lint
from pm_engine.cli import board_lint

REPO = Path(__file__).resolve().parents[1]
TOOLS = REPO / ".project_manager" / "tools"


def _local_conf_of(pm_update, root):
    """dest 의 local.conf 값 — 계획·렌더가 받는 conf (디스크 읽기는 호출 경계 한 번)."""
    return install_conf._read_local_conf(Path(root) / ".project_manager" / "local.conf")


def _load(name: str):
    spec = importlib.util.spec_from_file_location(name, TOOLS / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


@pytest.fixture(scope="module")
def pm_render():
    return adapter_render


@pytest.fixture(scope="module")
def pm_update():
    return _load("pm_update")


@pytest.fixture(scope="module")
def board():
    return _load("board")


@pytest.fixture(scope="module")
def pm_import():
    return _load("pm_import")


# ── 1. render_adapter — operational plain replace ───────────────────────────

def test_operational_plain_replace_no_omit(render_home, pm_render):
    """operational 토큰은 plain replace(omit 없음·값으로 치환·host 행 유지)."""
    tpl = "session for {{PROJECT_NAME}} — {{PROJECT_TAGLINE}}\n"
    out = adapter_render.render_adapter(render_home,
        tpl, operational={"PROJECT_NAME": "acme", "PROJECT_TAGLINE": "tools"},
        skill_names=skill_inventory._installed_skill_entry_names(render_home))
    assert out == "session for acme — tools\n"


def test_operational_token_alone_not_dropped(render_home, pm_render):
    """operational 토큰 단독 행은 drop 대상 아님(plain replace·host 행 유지)."""
    tpl = "{{PROJECT_TAGLINE}}\n"
    out = adapter_render.render_adapter(render_home, tpl, operational={"PROJECT_TAGLINE": "한 줄"}, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    assert out == "한 줄\n"


def test_operational_missing_key_leaks_not_silently_emptied(render_home, pm_render):
    """OPERATIONAL_KEYS 에 있으나 operational dict 에 부재인 키(intentional-TODO 아님)는 빈
    문자열로 silently 치환하지 않고 토큰을 남겨 RenderLeakError 로 잡는다 (codex·침묵 비움 금지).

    회귀: `_fill_operational` 가 `.get(key, "")` 였을 때 미보유 키가 `` 로 *조용히 비워져*
    탐지 신호가 사라졌다. 미보유 키는 잔존→leak 으로 드러내야 한다. (OPENCODE_PRO_MODEL 은
    intentional-TODO 예외라 별도 — test_opencode_pro_model_missing_graceful_todo_not_leak 참조.)
    """
    tpl = "tagline: {{PROJECT_TAGLINE}}\n"
    with pytest.raises(render_rules.RenderLeakError):
        # operational 에 다른 키만 보유·PROJECT_TAGLINE 부재 → 빈 치환 아닌 leak.
        adapter_render.render_adapter(render_home, tpl, operational={"PROJECT_NAME": "acme"}, skill_names=skill_inventory._installed_skill_entry_names(render_home))


def test_operational_empty_value_leaks_not_silently_emptied(render_home, pm_render):
    """operational dict 에 *있되 빈 문자열* 인 키는 빈 치환하지 않고 토큰을 남겨 RenderLeakError.

    T-0218 발단(PM 49차 라이브): local.conf `project.name=` 빈값 → 렌더가 `{{PROJECT_NAME}}` 를
    `` 로 silent 치환 → description 이 " 프로젝트"(이름 빈칸)로 커밋·전파. `_assert_no_leak` 는
    *남은 토큰* 만 보므로 통과했다. 빈값 항목은 치환하지 않아 토큰이 잔존→leak 으로 드러내야
    한다(silent-empty = leak 클래스·렌더러 이중화·호출자 무관). 에러엔 빈값 힌트가 실린다.
    """
    tpl = "{{PROJECT_NAME}} 프로젝트\n"
    with pytest.raises(render_rules.RenderLeakError) as exc:
        adapter_render.render_adapter(render_home, tpl, operational={"PROJECT_NAME": ""}, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    msg = str(exc.value)
    assert "{{PROJECT_NAME}}" in msg
    # 빈값 원인 힌트: local.conf `<key>=` 가 빈값 — 값을 채우라.
    assert "`project.name=`" in msg
    assert "빈값" in msg


def test_operational_empty_value_hint_only_for_leaked_token(render_home, pm_render):
    """빈값 키라도 그 토큰이 텍스트에 없으면 힌트에 등장하지 않는다(스퓨리어스 힌트 0).

    PROJECT_TAGLINE 이 빈값이지만 템플릿엔 `{{PROJECT_TAGLINE}}` 이 없다 → leak 아님. 반면 UNKNOWN 은
    다른 원인의 leak. 힌트는 *빈값이라 leak 된* 토큰에만 붙어야 한다(_assert_no_leak 정밀도).
    """
    tpl = "value: {{UNKNOWN}}\n"
    with pytest.raises(render_rules.RenderLeakError) as exc:
        adapter_render.render_adapter(render_home,
            tpl, operational={"PROJECT_NAME": "acme", "PROJECT_TAGLINE": ""}, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    msg = str(exc.value)
    assert "{{UNKNOWN}}" in msg
    # PROJECT_TAGLINE 은 빈값이나 텍스트에 없어 leak 아님 → 빈값 힌트 부재.
    assert "project.tagline" not in msg
    assert "빈값" not in msg


def test_multiple_operational_tokens_one_line_both_resolved(render_home, pm_render):
    """한 행의 operational 토큰 2개 모두 plain replace 로 해소(whole-text 패스·남은 토큰 0)."""
    tpl = "{{PROJECT_NAME}}: {{PROJECT_TAGLINE}}\n"
    out = adapter_render.render_adapter(render_home,
        tpl, operational={"PROJECT_NAME": "acme", "PROJECT_TAGLINE": "한 줄"}, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    assert out == "acme: 한 줄\n"
    assert "{{" not in out


def test_opencode_pro_model_in_operational_keys(pm_render):
    """OPENCODE_PRO_MODEL ∈ OPERATIONAL_KEYS — opencode 어댑터 토큰이 operational 채널에 등록됨(T-0133)."""
    assert "OPENCODE_PRO_MODEL" in render_rules.OPERATIONAL_KEYS


def test_opencode_pro_model_operational_resolved(render_home, pm_render):
    """operational 에 OPENCODE_PRO_MODEL 공급 → `{{OPENCODE_PRO_MODEL}}` plain replace 해소(leak 0)."""
    tpl = "pro model: {{OPENCODE_PRO_MODEL}}\n"
    out = adapter_render.render_adapter(render_home,
        tpl, operational={"OPENCODE_PRO_MODEL": "anthropic/claude-opus-4"}, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    assert out == "pro model: anthropic/claude-opus-4\n"
    assert "{{" not in out


# ── 1. render_adapter — intentional-TODO graceful (T-0310·import↔self-update 대칭) ──

def test_opencode_pro_model_missing_graceful_todo_not_leak(render_home, pm_render):
    """OPENCODE_PRO_MODEL 미해소(local.conf 미보유)는 leak(자족 위반)이 아니라 intentional-TODO
    로 graceful 중화된다 (T-0310·불변식 c 예외·import 대칭).

    회귀 반전: @source 전파(ADR-0054) 후 opencode 채택자 self-update 가 미해소 토큰을 leak 으로
    rc-fail(update 전멸)해 릴리즈 라이브 통과 조건이 포착했다. 이제 import(--fill manual)와 대칭 —
    model: 줄을 주석화·토큰 제거해 자족 유지하고 채택자-fill 지점만 남긴다(rc0).
    """
    tpl = 'model: "{{OPENCODE_PRO_MODEL}}"\nbody\n'
    out = adapter_render.render_adapter(render_home, tpl, operational={"PROJECT_NAME": "acme"}, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    # 리터럴 토큰 제거(자족 유지) — render leak 안 남.
    assert "{{OPENCODE_PRO_MODEL}}" not in out
    # model: 줄 주석화(YAML frontmatter 에 model 키 부재 → opencode 기본 모델·T-0077).
    assert out.splitlines()[0].startswith("# model:")
    # 채택자 발견경로: 형식 힌트 + TODO 안내 + 본문 무손상.
    assert "<provider/model>" in out
    assert "TODO" in out
    assert "body" in out


def test_leak_assert_integrity_other_token_still_leaks_with_model_todo(render_home, pm_render):
    """불변식 c: OPENCODE_PRO_MODEL 이 graceful 중화돼도 산출물의 *다른* 미해소 토큰은 여전히
    leak fail-loud — intentional-TODO placeholder 만 예외(false-green 근절 유지·T-0310).
    """
    tpl = 'model: "{{OPENCODE_PRO_MODEL}}"\nvalue: {{GENUINELY_UNWIRED}}\n'
    with pytest.raises(render_rules.RenderLeakError) as exc:
        adapter_render.render_adapter(render_home, tpl, operational={}, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    msg = str(exc.value)
    # 진짜 연결 안 된 토큰은 leak 목록에 올라 fail-loud.
    assert "{{GENUINELY_UNWIRED}}" in msg
    # OPENCODE_PRO_MODEL 은 중화됐으므로 leak 목록에 없다(예외만 허용).
    assert "{{OPENCODE_PRO_MODEL}}" not in msg


def test_opencode_pro_model_off_model_line_still_leaks(render_home, pm_render):
    """intentional-TODO 예외는 `model:` 필드 줄 한정 — 산문/헤더의 미해소 OPENCODE_PRO_MODEL 은
    중화 대상 아님 → 여전히 leak(진짜 연결 안 된 토큰·불변식 c·false-green 근절)."""
    tpl = "설명: {{OPENCODE_PRO_MODEL}} 사용 예시\n"
    with pytest.raises(render_rules.RenderLeakError) as exc:
        adapter_render.render_adapter(render_home, tpl, operational={}, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    assert "{{OPENCODE_PRO_MODEL}}" in str(exc.value)


def test_opencode_pro_model_empty_in_conf_still_leaks(render_home, pm_render):
    """`harness.opencode.pro_model=` 빈값(present-but-empty)은 intentional-TODO 로 중화하지 않고 leak 한다
    (T-0218 빈값 가드 보존·codex T-0310 must-fix). 부재(absent)만 graceful TODO — 빈값은 오설정 신호.

    회귀: T-0310 의 neutralize 가 `_assert_no_leak` *전에* 토큰을 제거하면 빈값 케이스가 조용히
    TODO 로 swallow 돼 T-0218 빈값-leak(값을 채우라)을 우회한다(false-green). 부재 vs 빈값을 구분해
    빈값은 leak 시켜야 한다. pm_import 는 해소 시에만 키를 쓰므로 빈값=손-편집/손상 신호.
    """
    tpl = 'model: "{{OPENCODE_PRO_MODEL}}"\n'
    # 경로 ①: operational 에 빈 문자열로 존재 → _fill_operational 가 detected_empty 로 기록.
    with pytest.raises(render_rules.RenderLeakError) as exc:
        adapter_render.render_adapter(render_home, tpl, operational={"OPENCODE_PRO_MODEL": ""}, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    assert "{{OPENCODE_PRO_MODEL}}" in str(exc.value)
    assert "빈값" in str(exc.value), "빈값 원인 힌트(값을 채우라)가 소실."
    # 경로 ②: 호출자(pm_update)가 local.conf `harness.opencode.pro_model=` 를 excluded → empty_keys 로 전달.
    with pytest.raises(render_rules.RenderLeakError) as exc2:
        adapter_render.render_adapter(render_home,
            tpl, operational={"PROJECT_NAME": "acme"}, empty_keys=["OPENCODE_PRO_MODEL"], skill_names=skill_inventory._installed_skill_entry_names(render_home))
    assert "{{OPENCODE_PRO_MODEL}}" in str(exc2.value)


# ── 1. neutralize_model_todo — 공유 중화(단일 진실) 단위 ─────────────────────

def test_neutralize_model_todo_comments_and_neutralizes(pm_render):
    """model: 줄을 주석화하고 토큰을 <provider/model> 로 중화 + TODO 꼬리(가용목록 없음 형식)."""
    text = 'model: "{{OPENCODE_PRO_MODEL}}"\n'
    out, marked = render_rules.neutralize_model_todo(text)
    assert marked is True
    assert out == (
        '# model: "<provider/model>"'
        "  # TODO: pm-config apply --set harness.opencode.pro_model=<provider/model>"
        f"(예: {SHIPPED_MODEL}) 을 실행하면 이 줄이 그 값으로 그려진다\n"
    )


def test_neutralize_model_todo_noop_without_token(pm_render):
    """토큰 부재(이미 해소된 model 값)면 무동작·marked False(회귀 0)."""
    text = 'model: "anthropic/opus"\nbody\n'
    out, marked = render_rules.neutralize_model_todo(text)
    assert marked is False
    assert out == text


def test_neutralize_model_todo_idempotent(pm_render):
    """이미 주석/TODO 붙은 줄은 재처리 안 함 — 멱등(self-update 재렌더 안정)."""
    text = 'model: "{{OPENCODE_PRO_MODEL}}"\n'
    once, marked1 = render_rules.neutralize_model_todo(text)
    twice, marked2 = render_rules.neutralize_model_todo(once)
    assert marked1 is True
    assert marked2 is False
    assert twice == once


def test_neutralize_model_todo_only_model_field_line(pm_render):
    """`model:` 시작 줄만 대상 — 산문 줄의 토큰은 안 건드린다(markdown 무손상)."""
    text = "설명: {{OPENCODE_PRO_MODEL}} 예시\n"
    out, marked = render_rules.neutralize_model_todo(text)
    assert marked is False
    assert out == text


def test_model_todo_line_keeps_crlf_line_ending(pm_render):
    """CRLF 원본(Windows 에서 autocrlf 로 받은 checkout)의 모델 줄 TODO 는 줄 끝 CRLF 앞에 꼬리를 붙인다 —
    줄 가운데 CR 이 남지 않고 다른 줄의 CRLF 는 그대로다. LF 원본의 산출은 줄 끝만 다르고 같다.
    opencode 모델 줄과 위임 모델 줄이 같은 줄 변환을 쓴다."""
    cases = (
        (render_rules.neutralize_model_todo,
         'mode: primary\nmodel: "{{OPENCODE_PRO_MODEL}}"\n',
         '# model: "<provider/model>"' + render_rules._model_todo_tail()),
        (render_rules.neutralize_delegate_model_todo,
         "name: developer\nmodel: {{DELEGATE_MODEL_DEVELOPER}}\n",
         "# model: <model>" + render_rules._delegate_model_todo_tail("delegate.developer.model")),
    )
    for neutralize, lf_text, todo_line in cases:
        lf_text = "---\n" + lf_text + "---\n"
        crlf_text = lf_text.replace("\n", "\r\n")
        crlf_out, crlf_marked = neutralize(crlf_text)
        lf_out, lf_marked = neutralize(lf_text)
        assert crlf_marked and lf_marked
        assert todo_line + "\r\n" in crlf_out
        assert crlf_out.replace("\r\n", "").count("\r") == 0
        assert crlf_out.count("\r\n") == crlf_text.count("\r\n")
        assert todo_line + "\n" in lf_out and "\r" not in lf_out
        assert lf_out == crlf_out.replace("\r\n", "\n")


# ── 1. render_adapter — leak assertion ──────────────────────────────────────

def test_leak_raises_on_unknown_token(render_home, pm_render):
    """allow-list 밖 토큰(`{{FOO}}`)이 산출물에 잔존하면 RenderLeakError."""
    tpl = "value: {{FOO}}\n"
    with pytest.raises(render_rules.RenderLeakError) as exc:
        adapter_render.render_adapter(render_home, tpl, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    assert "{{FOO}}" in str(exc.value)


def test_render_file_leak_reports_source(render_home, pm_render, tmp_path):
    """render_file 의 leak 에러에 source 파일 경로가 실린다(진단)."""
    p = tmp_path / "developer.md"
    p.write_text("v: {{UNKNOWN}}\n", encoding="utf-8")
    with pytest.raises(render_rules.RenderLeakError) as exc:
        import_render.render_file(render_home, p)
    assert str(p) in str(exc.value)
    assert "{{UNKNOWN}}" in str(exc.value)


def test_stray_omit_marker_raises(render_home, pm_render):
    """옛 free-form drop-section 마커(ADR-0031 제거)가 잔존하면 RenderLeakError(미마이그 드러냄).

    어댑터는 free-form-free(ADR-0030)라 `<!-- pm:omit-if-empty ... -->` 류 마커가 절대 없어야
    한다 — 잔존하면 미마이그레이션 신호로 무음 출하를 막는다(_assert_no_leak·stray 검출).
    """
    tpl = "body\n<!-- /pm:omit-if-empty -->\ntail\n"
    with pytest.raises(render_rules.RenderLeakError) as exc:
        adapter_render.render_adapter(render_home, tpl, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    assert "omit-marker" in str(exc.value)


def test_unfilled_operational_token_is_leak_strict(render_home, pm_render):
    """operational 토큰을 안 채우면(값 미공급) 남은 리터럴 → RenderLeakError(엄격·자족 산출물).

    이전 allow-list 는 미해소 operational 을 통과시켰으나, ADR-0028 자족 산출물 = 토큰 0 이므로
    이제 미해소 토큰은 *침묵 출하 대신* 큰소리로 드러낸다(D17-2 forward-flag 의 fail-loud 근거).
    """
    tpl = "host: {{PROJECT_NAME}}\n"
    with pytest.raises(render_rules.RenderLeakError) as exc:
        adapter_render.render_adapter(render_home, tpl, operational={}, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    assert "{{PROJECT_NAME}}" in str(exc.value)


def test_filled_operational_token_no_leak(render_home, pm_render):
    """operational 토큰을 값으로 채우면 남은 0 → leak 아님(plain replace 정상 경로)."""
    tpl = "host: {{PROJECT_NAME}}\n"
    out = adapter_render.render_adapter(render_home, tpl, operational={"PROJECT_NAME": "acme"}, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    assert out == "host: acme\n"
    assert "{{" not in out


def test_freeform_token_left_literal_is_leak(render_home, pm_render):
    """free-form 토큰(`{{PROTECTED_PATHS}}` 등)은 이 엔진이 채우지 않으므로 잔존 → RenderLeakError.

    ADR-0031 로 free-form value-fill 기계가 제거됐다 — free-form 은 pm_import FILL 채널이
    canonical home 에서 전담하므로 어댑터엔 free-form 토큰이 없어야 한다(ADR-0030 free-form-free).
    잔존하면 엄격 가드가 자족 위반(미마이그레이션)으로 드러낸다.
    """
    tpl = "보호: {{PROTECTED_PATHS}}\n"
    with pytest.raises(render_rules.RenderLeakError) as exc:
        adapter_render.render_adapter(render_home, tpl, operational={"PROJECT_NAME": "acme"}, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    assert "{{PROTECTED_PATHS}}" in str(exc.value)


# ── 2. read_manifest @render 파싱 (후방호환) ────────────────────────────────

def _write_manifest(root: Path, lines: list[str]) -> Path:
    m = root / ".project_manager" / "engine.manifest"
    m.parent.mkdir(parents=True, exist_ok=True)
    m.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return m


def _track_source_tree(root: Path) -> None:
    """directory manifest 합성 source를 실제 tracked checkout으로 만든다."""
    subprocess.run(
        ["git", "-C", str(root), "init", "-q"],
        capture_output=True,
        text=True,
        check=True,
    )
    subprocess.run(
        ["git", "-C", str(root), "add", "-A"],
        capture_output=True,
        text=True,
        check=True,
    )


def test_read_manifest_render_flag_parsed(pm_update, tmp_path):
    """`  @render` 태그 → 그 항목 .render=True, 순수 경로만 값으로 남는다."""
    m = _write_manifest(tmp_path, [
        "# comment",
        ".project_manager/tools/board.py",
        ".claude/agents    @render",
    ])
    entries = manifest_store.read_manifest(m)
    assert ".project_manager/tools/board.py" in entries  # str 동작 유지(후방호환)
    assert ".claude/agents" in entries  # @render 태그 떼고 순수 경로
    by_path = {str(e): e.render for e in entries}
    assert by_path[".project_manager/tools/board.py"] is False
    assert by_path[".claude/agents"] is True


def test_read_manifest_backcompat_str_ops(pm_update, tmp_path):
    """ManifestEntry 가 str 처럼 동작 — startswith/in/== (기존 테스트 계약 미파괴)."""
    m = _write_manifest(tmp_path, [".claude/agents @render", ".github/workflows/x.yml"])
    entries = manifest_store.read_manifest(m)
    claude = [e for e in entries if e.startswith(".claude/")]
    assert claude == [".claude/agents"]
    assert all(isinstance(e, str) for e in entries)


# ── 2. plan/apply render 분기 (합성·operational 채널) ───────────────────────

def _seed_render_dest(dest_root: Path, local_conf: str | None = None) -> None:
    pm = dest_root / ".project_manager"
    pm.mkdir(parents=True, exist_ok=True)
    if local_conf is not None:
        (pm / "local.conf").write_text(local_conf, encoding="utf-8")


def test_iter_files_yields_posix_rel_keys(pm_update, tmp_path):
    """_iter_files 디렉토리 재귀 relpath 는 posix(슬래시) key — Windows 역슬래시 금지(T-0212).

    plan change 튜플 key 가 소비자/테스트(슬래시 규약)와 일치하려면 디렉토리 하위 파일 relpath
    가 OS-네이티브 `str(Path)`(Windows `\\`)가 아니라 `as_posix()` 여야 한다. 이 직접 단언이
    `.claude/agents` 같은 디렉토리 manifest 항목의 역슬래시 회귀를 못박는다(POSIX 는 항상 슬래시).
    """
    root = tmp_path / "root"
    nested = root / ".claude" / "agents"
    nested.mkdir(parents=True)
    (nested / "developer.md").write_text("x\n", encoding="utf-8")
    (nested / "reviewer.md").write_text("y\n", encoding="utf-8")
    subprocess.run(
        ["git", "-C", str(root), "init", "-q"],
        capture_output=True, text=True, check=True)
    subprocess.run(
        ["git", "-C", str(root), "add", "-A"],
        capture_output=True, text=True, check=True)
    rels = [r for r, _sp in manifest_store._iter_files(root, ".claude/agents")]
    assert rels == [".claude/agents/developer.md", ".claude/agents/reviewer.md"]
    assert all("\\" not in r for r in rels)


def test_plan_non_render_uses_copy_semantics(pm_update, tmp_path):
    """@render 없는 항목(평문 str manifest)은 filecmp 기반 — 후방호환(byte-copy)."""
    src = tmp_path / "src"
    dst = tmp_path / "dst"
    (src / ".project_manager/tools").mkdir(parents=True)
    (src / ".project_manager/tools/board.py").write_text("# new\n", encoding="utf-8")
    (dst / ".project_manager/tools").mkdir(parents=True)
    (dst / ".project_manager/tools/board.py").write_text("# old\n", encoding="utf-8")
    # 출하 인벤토리는 `git ls-files` 가 낸다 — 픽스처 트리가 자기 checkout 이라고 선언한다.
    _track_source_tree(src)
    # 평문 str manifest (레거시 호출) → render=False.
    changes, missing = update_plan.plan(pm_paths.home_at(pm_update.REPO), src, [".project_manager/tools/board.py"], dest_root=dst, conf=_local_conf_of(pm_update, dst))
    assert missing == []
    assert len(changes) == 1
    assert changes[0][3] == "update"
    assert getattr(changes[0][2], "render", False) is False


def test_plan_render_path_compares_rendered_output(pm_update, tmp_path):
    """render path: dst 가 *렌더 산출물* 과 같으면 변경 없음(템플릿≠산출물 오보 회피·§3.3)."""
    src = tmp_path / "src"
    dst = tmp_path / "dst"
    rel = ".claude/agents/developer.md"
    (src / ".claude/agents").mkdir(parents=True)
    write_lf(src / rel, "- {{PROJECT_NAME}}\nbody\n")
    _seed_render_dest(dst, local_conf="project.name=acme\n")
    # dst 에 *렌더 산출물* 을 미리 둔다 — 같으면 change 없어야.
    (dst / ".claude/agents").mkdir(parents=True)
    write_lf(dst / rel, "- acme\nbody\n")

    manifest = manifest_store.read_manifest(
        _write_manifest(src, [".claude/agents @render"]))
    _track_source_tree(src)
    changes, missing = update_plan.plan(pm_paths.home_at(pm_update.REPO), src, manifest, dest_root=dst, conf=_local_conf_of(pm_update, dst))
    assert missing == []
    # 템플릿("- {{PROJECT_NAME}}\nbody\n") != dst, 그러나 *렌더 산출물* == dst → 변경 없음.
    rendered_paths = [c for c in changes if c[0] == rel]
    assert rendered_paths == [], f"render path 가 오보로 update 처리됨: {changes}"


def test_plan_render_path_update_when_output_differs(pm_update, tmp_path):
    """render 산출물이 dst 와 다르면 update 로 잡힌다(정직 판정)."""
    src = tmp_path / "src"
    dst = tmp_path / "dst"
    rel = ".claude/agents/developer.md"
    (src / ".claude/agents").mkdir(parents=True)
    write_lf(src / rel, "- {{PROJECT_NAME}}\nbody\n")
    _seed_render_dest(dst, local_conf="project.name=acme\n")
    (dst / ".claude/agents").mkdir(parents=True)
    write_lf(dst / rel, "- STALE\nbody\n")

    manifest = manifest_store.read_manifest(
        _write_manifest(src, [".claude/agents @render"]))
    _track_source_tree(src)
    changes, missing = update_plan.plan(pm_paths.home_at(pm_update.REPO), src, manifest, dest_root=dst, conf=_local_conf_of(pm_update, dst))
    target = [c for c in changes if c[0] == rel]
    assert len(target) == 1
    assert target[0][3] == "update"
    assert getattr(target[0][2], "render", False) is True


def test_apply_render_writes_rendered_output(pm_update, tmp_path):
    """apply 가 render path 를 render_adapter 산출물로 기록(byte-copy 아님)."""
    src = tmp_path / "src"
    dst = tmp_path / "dst"
    rel = ".claude/agents/developer.md"
    (src / ".claude/agents").mkdir(parents=True)
    (src / rel).write_text("- {{PROJECT_NAME}}\n- {{PROJECT_TAGLINE}}\nbody\n",
                           encoding="utf-8")
    _seed_render_dest(dst, local_conf="project.name=acme\nproject.tagline=한 줄\n")
    manifest = manifest_store.read_manifest(
        _write_manifest(src, [".claude/agents @render"]))
    _track_source_tree(src)
    changes, missing = update_plan.plan(pm_paths.home_at(pm_update.REPO), src, manifest, dest_root=dst, conf=_local_conf_of(pm_update, dst))
    update_render.apply(pm_paths.home_at(pm_update.REPO), changes)
    written = (dst / rel).read_text(encoding="utf-8")
    # operational 토큰 둘 다 해소·남은 토큰 0.
    assert written == "- acme\n- 한 줄\nbody\n"
    assert "{{" not in written


def test_render_dir_text_files_rendered_binary_copied(pm_update, tmp_path):
    """@render 디렉토리 하위는 **텍스트면 확장자 무관 render** · 바이너리는 byte-copy (T-0424).

    옛 규칙은 `.md` 한정이었다 — 확장자 열거라, codex 가 들여온 `.codex/agents/*.toml`(@render
    선언 O)이 byte-copy 로 새어 채택자에게 `{{PROJECT_NAME}}` 리터럴을 전파했다. 이제 render
    대상 판정은 manifest `@render` 선언 + "UTF-8 텍스트로 읽히는가"(`_is_text_source`)뿐이라
    네 번째 하니스의 새 형식도 자동 편입된다. 텍스트로 못 읽는 리소스는 계속 byte-copy.
    """
    src = tmp_path / "src"
    dst = tmp_path / "dst"
    md_rel = ".claude/agents/developer.md"
    toml_rel = ".claude/agents/developer.toml"
    bin_rel = ".claude/agents/icon.bin"
    (src / ".claude/agents").mkdir(parents=True)
    (src / md_rel).write_text("- {{PROJECT_NAME}}\nbody\n", encoding="utf-8")
    # 새 하니스 형식(TOML): @render 선언 하위라면 확장자와 무관하게 렌더된다.
    (src / toml_rel).write_text('description = "{{PROJECT_NAME}}"\n', encoding="utf-8")
    # 바이너리(UTF-8 디코드 불가) — render 대상 아님(byte-copy·자족 산출물 아님).
    (src / bin_rel).write_bytes(b"\xff\xfe\x00binary\x00")
    _seed_render_dest(dst, local_conf="project.name=acme\n")
    manifest = manifest_store.read_manifest(
        _write_manifest(src, [".claude/agents @render"]))
    _track_source_tree(src)
    changes, missing = update_plan.plan(pm_paths.home_at(pm_update.REPO), src, manifest, dest_root=dst, conf=_local_conf_of(pm_update, dst))
    assert missing == []
    by_rel = {c[0]: c for c in changes}
    # 텍스트(.md·.toml) → render=True, 바이너리 → render=False(copy2).
    assert getattr(by_rel[md_rel][2], "render", False) is True
    assert getattr(by_rel[toml_rel][2], "render", False) is True
    assert getattr(by_rel[bin_rel][2], "render", False) is False
    update_render.apply(pm_paths.home_at(pm_update.REPO), changes)
    assert (dst / md_rel).read_text(encoding="utf-8") == "- acme\nbody\n"
    assert (dst / toml_rel).read_text(encoding="utf-8") == 'description = "acme"\n'
    assert (dst / bin_rel).read_bytes() == b"\xff\xfe\x00binary\x00"


def test_apply_non_render_byte_copies(pm_update, tmp_path):
    """평문 Path dst(레거시 apply 직접 호출)는 copy2(후방호환·현 동작 불변)."""
    src = tmp_path / "src"
    dst = tmp_path / "dst"
    src_f = src / ".project_manager/tools/board.py"
    dst_f = dst / ".project_manager/tools/board.py"
    src_f.parent.mkdir(parents=True)
    src_f.write_text("# engine {{NOT_A_RENDER_TOKEN}}\n", encoding="utf-8")
    dst_f.parent.mkdir(parents=True)
    dst_f.write_text("# old\n", encoding="utf-8")
    # 평문 Path dst 로 직접 change 구성 → render 속성 없음 → copy2 그대로.
    changes = [(".project_manager/tools/board.py", src_f, dst_f, "update")]
    update_render.apply(pm_paths.home_at(pm_update.REPO), changes)
    # 토큰이 있어도 byte-copy(렌더 안 함) — 순수 엔진 후방호환.
    assert dst_f.read_text(encoding="utf-8") == "# engine {{NOT_A_RENDER_TOKEN}}\n"


# ── 3. render_lint.lint_render_leak — @render 한정·활성화 전 안 걸림·blocking ───────

def test_render_leak_not_advisory_is_blocking(board):
    """render-leak 은 `_ADVISORY_LINT_KINDS` 밖 → `--blocking` 차단(blocking)."""
    assert "render-leak" not in board_lint._ADVISORY_LINT_KINDS


def test_render_leak_silent_when_no_render_path(board, monkeypatch, tmp_path):
    """@render manifest path 0 → 검사 대상 0 → 안 걸림 (트리 검사가 아닌 *본 로직* 검증).

    렌더 산출물 트리(local.conf 존재)로 두어 트리 검사(T-0170)를 통과시킨 뒤, manifest 에
    @render 항목이 없음 자체로 걸리지 않음을 본다 — local.conf 부재 면제와 *별개*인 경로.
    """
    # manifest 에 @render 항목이 없는 합성 repo 로 REPO 를 가리킨다.
    fake_repo = tmp_path / "repo"
    m = fake_repo / ".project_manager" / "engine.manifest"
    m.parent.mkdir(parents=True)
    m.write_text(".project_manager/tools/board.py\n.claude/agents\n", encoding="utf-8")
    # local.conf 존재 → 트리 검사 통과(이 안 걸림은 @render 부재 때문이지 트리 면제가 아님).
    (fake_repo / ".project_manager" / "local.conf").write_text(
        "project.name=acme\n", encoding="utf-8")
    # 토큰을 가진 어댑터가 있어도 @render 가 아니므로 검사 안 함.
    adapter = fake_repo / ".claude/agents/developer.md"
    adapter.parent.mkdir(parents=True)
    adapter.write_text("- {{PROTECTED_PATHS}}\n", encoding="utf-8")
    monkeypatch.setattr(board, "REPO", fake_repo)
    assert render_lint.lint_render_leak(pm_paths.home_at(board.REPO)) == []


def test_render_leak_flags_token_in_render_managed_path(board, monkeypatch, tmp_path):
    """@render 활성화된 path 산출물에 리터럴 `{{...}}` 잔존 → render-leak finding(blocking).

    렌더 산출물 트리(채택 인스턴스)임을 local.conf 존재로 표시한다 — 트리 검사(T-0170)는
    local.conf 부재 트리(토큰-form 소스·① canonical)만 면제하고, 산출물 트리의 leak 실행은 보존.
    """
    fake_repo = tmp_path / "repo"
    m = fake_repo / ".project_manager" / "engine.manifest"
    m.parent.mkdir(parents=True)
    m.write_text(".claude/agents @render\n", encoding="utf-8")
    # local.conf 존재 → 채택 인스턴스(render 산출물 트리·트리 검사 통과해 실 leak 검사).
    (fake_repo / ".project_manager" / "local.conf").write_text(
        "project.name=acme\n", encoding="utf-8")
    adapter = fake_repo / ".claude/agents/developer.md"
    adapter.parent.mkdir(parents=True)
    adapter.write_text("- {{PROTECTED_PATHS}}\nbody\n", encoding="utf-8")
    monkeypatch.setattr(board, "REPO", fake_repo)
    findings = render_lint.lint_render_leak(pm_paths.home_at(board.REPO))
    assert len(findings) == 1
    label, kind, detail = findings[0]
    assert kind == "render-leak"
    assert "{{PROTECTED_PATHS}}" in detail
    assert label.endswith("developer.md")


def test_render_leak_clean_when_render_path_fully_rendered(board, monkeypatch, tmp_path):
    """@render path 라도 남은 토큰이 없으면(완전 렌더) finding 0 (산출물 트리에서 검증).

    렌더 산출물 트리(local.conf 존재)로 트리 검사(T-0170)를 통과시킨 뒤, 완전 렌더된 어댑터엔
    토큰이 없어 걸리지 않음을 본다 — 트리 면제가 아닌 본 leak-스캔 경로.
    """
    fake_repo = tmp_path / "repo"
    m = fake_repo / ".project_manager" / "engine.manifest"
    m.parent.mkdir(parents=True)
    m.write_text(".claude/agents @render\n", encoding="utf-8")
    # local.conf 존재 → 산출물 트리(트리 검사 통과·실 스캔이 토큰 0 으로 돌지 않음).
    (fake_repo / ".project_manager" / "local.conf").write_text(
        "project.name=acme\n", encoding="utf-8")
    adapter = fake_repo / ".claude/agents/developer.md"
    adapter.parent.mkdir(parents=True)
    adapter.write_text("- core/**\nbody\n", encoding="utf-8")
    monkeypatch.setattr(board, "REPO", fake_repo)
    assert render_lint.lint_render_leak(pm_paths.home_at(board.REPO)) == []


# ── 2. plan render_enabled=False (--target copy2·토큰-form 보존·T-0133) ───────
# --target(루트→templates/<name>) 은 *템플릿* manifest 를 읽는데 거기에 @render 가 있으면
# plan/apply 가 루트 어댑터를 렌더하려 든다 — 템플릿엔 local.conf 가 없어 operational 토큰이
# 미해소 leak → _assert_no_leak crash. 템플릿은 토큰-form 소스라 절대 렌더 대상이 아니므로
# --target 일 때 render_enabled=False 로 @render 를 무시하고 전부 copy2(토큰 보존)한다.

def test_plan_render_disabled_forces_copy_for_render_manifest(pm_update, tmp_path):
    """(a) --target(render_enabled=False) + @render manifest → copy2(render=False·예외 없음)."""
    src = tmp_path / "src"
    dst = tmp_path / "dst"
    rel = ".claude/agents/developer.md"
    (src / ".claude/agents").mkdir(parents=True)
    # 토큰-form 소스 (templates/ 의 어댑터처럼 operational 토큰 보유).
    src_text = "- {{PROJECT_NAME}}\nbody\n"
    (src / rel).write_text(src_text, encoding="utf-8")
    # dst(=템플릿 타깃)엔 local.conf 없음 — 렌더 시 leak 날 환경.
    manifest = manifest_store.read_manifest(
        _write_manifest(src, [".claude/agents @render"]))
    _track_source_tree(src)

    # render_enabled=False → @render 무시·copy2. leak/crash 없이 new 변경 1건.
    changes, missing = update_plan.plan(pm_paths.home_at(pm_update.REPO),
        src, manifest, dest_root=dst, render_enabled=False, conf=_local_conf_of(pm_update, dst))
    assert missing == []
    target = [c for c in changes if c[0] == rel]
    assert len(target) == 1
    assert target[0][3] == "new"
    assert getattr(target[0][2], "render", False) is False
    # apply 도 copy2 — 토큰-form 이 byte 그대로 보존(렌더 안 됨).
    update_render.apply(pm_paths.home_at(pm_update.REPO), changes)
    assert (dst / rel).read_text(encoding="utf-8") == src_text


def test_plan_render_enabled_still_renders_for_adopter(pm_update, tmp_path):
    """(b) 비-target(render_enabled=True 기본) + @render + local.conf → render(토큰 해소·회귀)."""
    src = tmp_path / "src"
    dst = tmp_path / "dst"
    rel = ".claude/agents/developer.md"
    (src / ".claude/agents").mkdir(parents=True)
    (src / rel).write_text("- {{PROJECT_NAME}}\nbody\n", encoding="utf-8")
    # 채택자 dest — local.conf(operational) 보유.
    _seed_render_dest(dst, local_conf="project.name=acme\n")
    manifest = manifest_store.read_manifest(
        _write_manifest(src, [".claude/agents @render"]))
    _track_source_tree(src)

    # 기본 render_enabled=True → render path (dst 가 산출물과 다르므로 render 변경).
    changes, missing = update_plan.plan(pm_paths.home_at(pm_update.REPO), src, manifest, dest_root=dst, conf=_local_conf_of(pm_update, dst))
    assert missing == []
    target = [c for c in changes if c[0] == rel]
    assert len(target) == 1
    assert getattr(target[0][2], "render", False) is True
    update_render.apply(pm_paths.home_at(pm_update.REPO), changes)
    written = (dst / rel).read_text(encoding="utf-8")
    # PROJECT_NAME(local.conf) 해소·남은 토큰 0.
    assert written == "- acme\nbody\n"
    assert "{{" not in written


def test_opencode_pro_model_local_conf_mapping(pm_update, tmp_path):
    """local.conf `harness.opencode.pro_model=...` → operational dict 의 OPENCODE_PRO_MODEL 매핑(T-0133)."""
    assert update_render._LOCAL_CONF_TO_OPERATIONAL["harness.opencode.pro_model"] == "OPENCODE_PRO_MODEL"
    dst = tmp_path / "dst"
    _seed_render_dest(dst, local_conf="harness.opencode.pro_model=anthropic/claude-opus-4\n")
    operational, empty_keys = update_render._operational_from_local_conf(_local_conf_of(pm_update, dst))
    assert operational["OPENCODE_PRO_MODEL"] == "anthropic/claude-opus-4"
    assert empty_keys == []


def test_opencode_pro_model_render_resolved_from_local_conf(pm_update, tmp_path):
    """apply render 가 local.conf 의 harness.opencode.pro_model 로 `{{OPENCODE_PRO_MODEL}}` 해소(end-to-end)."""
    src = tmp_path / "src"
    dst = tmp_path / "dst"
    rel = ".opencode/agents/architect.md"
    (src / ".opencode/agents").mkdir(parents=True)
    (src / rel).write_text("model: {{OPENCODE_PRO_MODEL}}\nbody\n", encoding="utf-8")
    _seed_render_dest(dst, local_conf="harness.opencode.pro_model=anthropic/claude-opus-4\n")
    manifest = manifest_store.read_manifest(
        _write_manifest(src, [".opencode/agents @render"]))
    _track_source_tree(src)
    changes, missing = update_plan.plan(pm_paths.home_at(pm_update.REPO), src, manifest, dest_root=dst, conf=_local_conf_of(pm_update, dst))
    assert missing == []
    update_render.apply(pm_paths.home_at(pm_update.REPO), changes)
    written = (dst / rel).read_text(encoding="utf-8")
    assert written == "model: anthropic/claude-opus-4\nbody\n"
    assert "{{" not in written


def test_opencode_pro_model_unresolved_self_update_graceful(pm_update, tmp_path):
    """self-update apply 가 harness.opencode.pro_model *미해소*(local.conf 부재) model: 템플릿을 렌더할
    때 leak crash 하지 않고 graceful TODO 중화한다 (T-0310·@source 자기-update 근본fix).

    발단: opencode 채택자가 opencode 없이 import → local.conf 에 harness.opencode.pro_model 부재 →
    @source 재렌더(.opencode/agents)가 `{{OPENCODE_PRO_MODEL}}` 을 leak → apply RenderLeakError
    → self-update 전체 실패(엔진 update 까지 막힘). 이제 중화·rc0 동치(라이브 통과 조건 포착 회귀).
    """
    src = tmp_path / "src"
    dst = tmp_path / "dst"
    rel = ".opencode/agents/architect.md"
    (src / ".opencode/agents").mkdir(parents=True)
    (src / rel).write_text('model: "{{OPENCODE_PRO_MODEL}}"\nbody\n', encoding="utf-8")
    # 채택자 dest — local.conf 에 harness.opencode.pro_model *부재*(해소 못 한 채택자).
    _seed_render_dest(dst, local_conf="project.name=acme\n")
    manifest = manifest_store.read_manifest(
        _write_manifest(src, [".opencode/agents @render"]))
    _track_source_tree(src)
    changes, missing = update_plan.plan(pm_paths.home_at(pm_update.REPO), src, manifest, dest_root=dst, conf=_local_conf_of(pm_update, dst))
    assert missing == []
    # apply 가 crash 하지 않고 중화 산출을 기록(leak 0).
    update_render.apply(pm_paths.home_at(pm_update.REPO), changes)
    written = (dst / rel).read_text(encoding="utf-8")
    assert "{{OPENCODE_PRO_MODEL}}" not in written          # 리터럴 토큰 제거(자족)
    assert written.splitlines()[0].startswith("# model:")   # model: 줄 주석화
    assert "body" in written


def test_self_update_partial_graceful_engine_still_updates(pm_update, tmp_path):
    """불변식 b: harness.opencode.pro_model 한 토큰 미해소가 엔진/타 파일 update 전체를 막지 않는다
    (부분-graceful·T-0310). @render 미해소 파일은 중화되고 일반 엔진 파일은 정상 update·crash 0."""
    src = tmp_path / "src"
    dst = tmp_path / "dst"
    # (1) @render opencode agent — 미해소 model 토큰.
    (src / ".opencode/agents").mkdir(parents=True)
    (src / ".opencode/agents/architect.md").write_text(
        'model: "{{OPENCODE_PRO_MODEL}}"\n', encoding="utf-8")
    # (2) 일반 엔진 파일(비-@render·byte-copy).
    (src / ".project_manager/tools").mkdir(parents=True)
    (src / ".project_manager/tools/board.py").write_text("v2\n", encoding="utf-8")
    _seed_render_dest(dst, local_conf="project.name=acme\n")
    (dst / ".project_manager/tools").mkdir(parents=True, exist_ok=True)
    (dst / ".project_manager/tools/board.py").write_text("v1\n", encoding="utf-8")
    manifest = manifest_store.read_manifest(_write_manifest(src, [
        ".opencode/agents @render",
        ".project_manager/tools/board.py",
    ]))
    _track_source_tree(src)
    changes, missing = update_plan.plan(pm_paths.home_at(pm_update.REPO), src, manifest, dest_root=dst, conf=_local_conf_of(pm_update, dst))
    assert missing == []
    update_render.apply(pm_paths.home_at(pm_update.REPO), changes)  # 한 토큰 미해소로 전체가 막히지 않음(crash 0).
    # 엔진 파일 정상 update.
    assert (dst / ".project_manager/tools/board.py").read_text(encoding="utf-8") == "v2\n"
    # @render agent 는 graceful 중화(리터럴 토큰 0).
    agent = (dst / ".opencode/agents/architect.md").read_text(encoding="utf-8")
    assert "{{OPENCODE_PRO_MODEL}}" not in agent


# ── 4. 빈값 operational silent-empty 가드 (T-0218·pm_update·pm_import 경로) ────

def test_operational_from_local_conf_excludes_empty_value(pm_update, tmp_path):
    """local.conf `project.name=`(빈값) → operational dict 에서 제외·empty_keys 로 드러냄(T-0218).

    빈값을 그대로 넘기면 렌더가 토큰을 빈 문자열로 silent 치환한다(PM 49차 " 프로젝트" 오염).
    부재와 동일 취급으로 제외 → 토큰 잔존 → render 가 leak 으로 잡는다. 정상값은 무영향(회귀).
    """
    dst = tmp_path / "dst"
    # project_name 은 빈값, tagline 은 정상값 — 빈값만 제외되고 정상값은 보존돼야 한다.
    _seed_render_dest(dst, local_conf="project.name=\nproject.tagline=tools\n")
    operational, empty_keys = update_render._operational_from_local_conf(_local_conf_of(pm_update, dst))
    assert "PROJECT_NAME" not in operational  # 빈값 → dict 에서 제외(부재 동일 취급)
    assert empty_keys == ["PROJECT_NAME"]  # 빈값 token-key 드러냄
    assert operational["PROJECT_TAGLINE"] == "tools"  # 정상값은 보존(회귀 무변경)


def test_operational_from_local_conf_all_normal_no_empty_keys(pm_update, tmp_path):
    """정상값만 있으면 empty_keys 는 빈 리스트(빈값 가드가 정상 경로를 오탐 안 함·회귀)."""
    dst = tmp_path / "dst"
    _seed_render_dest(dst, local_conf="project.name=acme\nproject.tagline=tools\n")
    operational, empty_keys = update_render._operational_from_local_conf(_local_conf_of(pm_update, dst))
    assert operational["PROJECT_NAME"] == "acme"
    assert operational["PROJECT_TAGLINE"] == "tools"
    assert empty_keys == []


def test_render_text_empty_local_conf_raises_with_hint(pm_update, tmp_path):
    """빈값 local.conf 로 재렌더하면 RenderLeakError + 빈값 힌트(pm_update end-to-end·T-0218).

    발단 재현: 채택자 local.conf `project.name=` 빈값·어댑터에 `{{PROJECT_NAME}}` → 재렌더가
    silent 로 " 프로젝트" 를 쓰던 것을 이제 큰소리로 실패시킨다(값을 채우라 힌트).
    """
    src = tmp_path / "src"
    dst = tmp_path / "dst"
    src_f = src / ".claude/agents/developer.md"
    src_f.parent.mkdir(parents=True)
    src_f.write_text("description: {{PROJECT_NAME}} 프로젝트\n", encoding="utf-8")
    _seed_render_dest(dst, local_conf="project.name=\n")
    # RenderLeakError 는 RuntimeError 서브클래스 — pm_update 가 pm_render 를 격리 로드하므로
    # 클래스 동일성 대신 base + 이름으로 잡는다(모듈 인스턴스 간 클래스 객체 상이).
    with pytest.raises(RuntimeError) as exc:
        update_render._render_text(pm_paths.home_at(pm_update.REPO), src_f, _local_conf_of(pm_update, dst), skill_names=skill_inventory._installed_skill_entry_names(pm_paths.home_at(pm_update.REPO)))
    assert type(exc.value).__name__ == "RenderLeakError"
    msg = str(exc.value)
    assert "{{PROJECT_NAME}}" in msg
    assert "`project.name=`" in msg
    assert "빈값" in msg


def test_apply_render_empty_local_conf_raises(pm_update, tmp_path):
    """apply(render) 도 빈값 local.conf 면 hard-fail — silent 로 빈 이름을 기록하지 않는다(T-0218)."""
    src = tmp_path / "src"
    dst = tmp_path / "dst"
    rel = ".claude/agents/developer.md"
    (src / ".claude/agents").mkdir(parents=True)
    (src / rel).write_text("description: {{PROJECT_NAME}} 프로젝트\n", encoding="utf-8")
    _seed_render_dest(dst, local_conf="project.name=\n")
    manifest = manifest_store.read_manifest(
        _write_manifest(src, [".claude/agents @render"]))
    _track_source_tree(src)
    changes, missing = update_plan.plan(pm_paths.home_at(pm_update.REPO), src, manifest, dest_root=dst, conf=_local_conf_of(pm_update, dst))
    assert missing == []
    with pytest.raises(RuntimeError) as exc:  # RenderLeakError (격리 로드·base 로 잡음)
        update_render.apply(pm_paths.home_at(pm_update.REPO), changes)
    assert type(exc.value).__name__ == "RenderLeakError"
    # silent 로 빈 이름(" 프로젝트")이 기록되지 않았음을 확인(파일 미생성 or 토큰 보존).
    assert not (dst / rel).exists()


def _seed_render_managed_tree(dest_root: Path, rel: str, body: str) -> None:
    """@render manifest(.claude/agents) + 해당 산출물 파일 — render_managed_files 대상 트리."""
    pm = dest_root / ".project_manager"
    pm.mkdir(parents=True, exist_ok=True)
    (pm / "engine.manifest").write_text(".claude/agents @render\n", encoding="utf-8")
    f = dest_root / rel
    f.parent.mkdir(parents=True, exist_ok=True)
    f.write_text(body, encoding="utf-8")


def test_render_managed_files_empty_sub_leaks(render_home, pm_import, tmp_path):
    """pm_import 경로(render_managed_files)도 빈값 sub → RenderLeakError(동일 가드·T-0218 DoD ③).

    subs 의 값이 빈 문자열이면 렌더가 토큰을 silent 로 비우지 않고 leak 으로 드러내야 한다
    (호출자 무관 이중화·_fill_operational 방어). render_managed_files 는 leak 을 삼키지 않고
    전파 → 빈 이름이 파일에 기록되지 않는다.
    """
    dest = tmp_path / "adopter"
    rel = ".claude/agents/developer.md"
    _seed_render_managed_tree(dest, rel, "description: {{PROJECT_NAME}} 프로젝트\n")
    # RenderLeakError 는 RuntimeError 서브클래스 — pm_import 가 pm_render 를 격리 로드하므로
    # base + 이름으로 잡는다(모듈 인스턴스 간 클래스 객체 상이).
    with pytest.raises(RuntimeError) as exc:
        import_render.render_managed_files(render_home,
            dest, subs={"{{PROJECT_NAME}}": ""}, copied_relpaths={Path(rel)}, conf={})
    assert type(exc.value).__name__ == "RenderLeakError"
    # silent 로 빈 이름이 기록되지 않고 원본(토큰) 보존 — 파일이 " 프로젝트" 로 안 덮임.
    assert (dest / rel).read_text(encoding="utf-8") == "description: {{PROJECT_NAME}} 프로젝트\n"


def test_render_managed_files_normal_sub_renders(render_home, pm_import, tmp_path):
    """정상값 sub 는 render_managed_files 가 정상 치환·기록(회귀 무변경·T-0218 DoD ②)."""
    dest = tmp_path / "adopter"
    rel = ".claude/agents/developer.md"
    _seed_render_managed_tree(dest, rel, "description: {{PROJECT_NAME}} 프로젝트\n")
    changed = import_render.render_managed_files(render_home,
        dest, subs={"{{PROJECT_NAME}}": "acme"}, copied_relpaths={Path(rel)}, conf={})
    assert changed == 1
    written = (dest / rel).read_text(encoding="utf-8")
    assert written == "description: acme 프로젝트\n"
    assert "{{" not in written


# ── 출하 트리의 머신-가변 토큰 재도입 방지 ─────────────────────────────────
# {{PY}}/{{TEST_CMD}} 는 폐기(문서=python3 고정 표기 + 부트스트랩 `python=` 안내·검증 명령=`pm-config verify`).
# 인터프리터 이름은 clone(PC)마다 다르다 — 출하 파일에 그려지면 다른 PC 의 갱신·다시 깔기가 추적 파일을 바꾼다.
# 검사 범위는 출하 트리 전체다: `templates/<타깃>/` 의 텍스트 파일(엔진 코드 `.project_manager/tools/` 와
# 타깃 맨 위 `README.md` 제외)과 제품 루트 `.claude/`(claude 카드 원본).
_MACHINE_VARIANT_TOKENS = ("{{PY}}", "{{TEST_CMD}}")


def _shipped_text_files():
    roots = [REPO / ".claude"] + sorted(
        path for path in (REPO / "templates").iterdir() if path.is_dir() and not path.name.startswith("."))
    for root in roots:
        for path in repo_owned_paths(REPO, root.relative_to(REPO), mode=OWNED):
            rel = path.relative_to(root).as_posix()
            if rel.startswith(".project_manager/tools/") or (root.parent.name == "templates" and rel == "README.md"):
                continue
            try:
                yield path, path.read_bytes().decode("utf-8")
            except UnicodeDecodeError:
                continue


def test_adapter_surfaces_no_machine_variant_tokens():
    """출하 트리 전체에 {{PY}}·{{TEST_CMD}} 가 없다 — 인터프리터 이름을 추적 파일에 그리지 않는다."""
    offenders = [
        f"{path.relative_to(REPO).as_posix()}: {token}"
        for path, text in _shipped_text_files()
        for token in _MACHINE_VARIANT_TOKENS
        if token in text
    ]
    assert not offenders, "머신-가변 토큰 재도입 (clone 마다 다른 값이 추적 파일에 그려짐):\n" + "\n".join(offenders)


# ── 위임 모델 토큰 — 하네스별 카드(claude md · codex toml · opencode md) ────────
# 카드의 model 은 local.conf `delegate.<role>[.<tier>].{model,reasoning}` 의 렌더 파생물이다.
# 하네스마다 파일 형식이 달라도 해소 표와 줄-중화 판정은 하나여야 import 와 self-update 가 같은
# 산출을 낸다(왕복 0).

_CODEX_HARD_TOML = (
    'name = "developer-hard"\n'
    'model = "{{DELEGATE_MODEL_DEVELOPER_HARD}}"\n'
    'model_reasoning_effort = "{{DELEGATE_REASONING_DEVELOPER_HARD}}"\n'
    'sandbox_mode = "workspace-write"\n'
)
_CODEX_HARD_SOURCE = "templates/codex/.codex/agents/developer-hard.toml"
# 하네스 판정 입력은 **인스턴스 상대 좌표**다(상류 경로 아님) — 계획의 dest 좌표.
_CODEX_HARD_CARD = ".codex/agents/developer-hard.toml"
# 추론 필드가 있는 두 형식(claude·codex)의 허용값 — 렌더가 그대로 싣는지 재는 기대값이다. 렌더는
# 이 값을 넘겨받지 않고 하네스 계약 `contract.reasoning_allowed`(설정 어휘 `conf_schema.REASONING_ALLOWED`)를
# 직접 읽는다(`test_reasoning_allowed_is_read_from_sibling_pm_relay` 가 확인한다).
_REASONING_LADDER = ("low", "medium", "high", "xhigh", "max")


def _model_fields(text: str) -> dict:
    """TOML 텍스트의 model 계열 필드 줄 → {필드명: 줄} (중화된 주석 줄 포함)."""
    fields = {}
    for line in text.splitlines():
        body = line.lstrip("# ")
        for field in ("model_reasoning_effort", "model"):
            if body.startswith(field):
                fields.setdefault(field, line)
                break
    return fields


def test_card_harness_from_path_uses_first_component(pm_render):
    """카드 하네스는 **인스턴스 상대 경로의 첫 컴포넌트**(어댑터 네임스페이스)가 정한다."""
    assert render_rules.card_harness_from_path(_CODEX_HARD_CARD) == "codex"
    assert render_rules.card_harness_from_path(".claude/agents/developer.md") == "claude"
    assert render_rules.card_harness_from_path(".opencode/agents/developer.md") == "opencode"
    # 한 인스턴스가 담은 타 네임스페이스 파일(cross-ns 의존물)도 그 네임스페이스 소속이다.
    assert render_rules.card_harness_from_path(".claude/skills/pm-x/SKILL.md") == "claude"
    # 판정 불가(어댑터 밖·인메모리 렌더)는 None — 미사용 프로필 규칙이 돌지 않는다.
    assert render_rules.card_harness_from_path(".project_manager/wiki/README.md") is None
    assert render_rules.card_harness_from_path(None) is None


def test_card_harness_ignores_components_outside_instance_root(pm_render):
    """저장소 **밖** 경로 컴포넌트는 판정에 쓰이지 않는다 (가드 검사 범위 == 판정 범위).

    체크아웃이 `~/.claude/...` 아래면 절대경로 훑기는 어댑터 밖 파일(공유 wiki·엔진 문서)까지
    claude 로 오분류한다 — 그 오분류는 토큰이 산문으로 번지는 순간 조용한 오중화가 된다."""
    assert render_rules.card_harness_from_path(
        "/home/me/.claude/projects/inst/.project_manager/wiki/README.md") is None
    assert render_rules.card_harness_from_path(
        "/home/me/.claude/projects/inst/.codex/agents/developer-hard.toml") is None
    # 상류 좌표(`templates/<variant>/…`)도 인스턴스 상대가 아니므로 판정 대상이 아니다.
    assert render_rules.card_harness_from_path(_CODEX_HARD_SOURCE) is None


def test_codex_tier_toml_renders_hard_profile_values(render_home, pm_render):
    """codex 티어 프로필 TOML 이 `delegate.developer.hard.*` 해소값으로 렌더된다(모델+추론)."""
    out = adapter_render.render_adapter(render_home,
        _CODEX_HARD_TOML,
        operational={
            "DELEGATE_MODEL_DEVELOPER_HARD": "gpt-5.6-sol",
            "DELEGATE_REASONING_DEVELOPER_HARD": "high",
        },
        source=_CODEX_HARD_SOURCE,
        card_path=_CODEX_HARD_CARD,
        delegate_harness={
            "DELEGATE_MODEL_DEVELOPER_HARD": "codex",
            "DELEGATE_REASONING_DEVELOPER_HARD": "codex",
        }, skill_names=skill_inventory._installed_skill_entry_names(render_home),
    )
    fields = _model_fields(out)
    assert fields["model"] == 'model = "gpt-5.6-sol"'
    assert fields["model_reasoning_effort"] == 'model_reasoning_effort = "high"'
    assert "{{" not in out


def test_codex_tier_toml_unset_conf_is_graceful_todo(render_home, pm_render):
    """위임 매핑 미설정 채택자 — TOML 도 leak 대신 intentional-TODO 중화(키 부재 = config 기본 상속)."""
    out = adapter_render.render_adapter(render_home, _CODEX_HARD_TOML, operational={},
                                   source=_CODEX_HARD_SOURCE, card_path=_CODEX_HARD_CARD, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    fields = _model_fields(out)
    assert fields["model"].startswith('# model = "<model>"')
    assert fields["model_reasoning_effort"].startswith(
        '# model_reasoning_effort = "<reasoning>"'), \
        "추론 토큰이 `<model>` 형식힌트로 중화됐다(채울 값의 종류를 오해시킨다)"
    assert "delegate.developer.hard.model=" in fields["model"]
    assert "{{" not in out
    # 멱등 — 중화 산출물을 다시 렌더해도 같은 bytes(재렌더 왕복 0).
    assert adapter_render.render_adapter(render_home,
        out, operational={}, source=_CODEX_HARD_SOURCE, card_path=_CODEX_HARD_CARD, skill_names=skill_inventory._installed_skill_entry_names(render_home)) == out


def test_unused_profile_neutralizes_instead_of_filling_other_harness_model(render_home, pm_render):
    """conf 하네스 ≠ 카드 하네스면 **해소값이 있어도** 값 대신 사유를 남긴다(미사용 프로필)."""
    out = adapter_render.render_adapter(render_home,
        _CODEX_HARD_TOML,
        operational={
            "DELEGATE_MODEL_DEVELOPER_HARD": "opus",
            "DELEGATE_REASONING_DEVELOPER_HARD": "xhigh",
        },
        source=_CODEX_HARD_SOURCE,
        card_path=_CODEX_HARD_CARD,
        delegate_harness={
            "DELEGATE_MODEL_DEVELOPER_HARD": "claude",
            "DELEGATE_REASONING_DEVELOPER_HARD": "claude",
        }, skill_names=skill_inventory._installed_skill_entry_names(render_home),
    )
    model_line = _model_fields(out)["model"]
    assert model_line.startswith('# model = "<model>"'), model_line
    assert "claude" in model_line, "중화 사유(conf 의 그 역할 하네스)가 안 실렸다"
    assert "delegate.developer.hard.harness" in model_line, \
        "고칠 곳(local.conf 하네스 키)을 지목하지 않는다"
    assert "opus" not in out and "xhigh" not in out, "다른 하네스 값이 카드에 새어 들어갔다"


def test_unused_profile_judgment_is_per_role(render_home, pm_render):
    """미사용 프로필 판정은 역할별이다 — 한 역할이 타 하네스라고 다른 역할까지 중화하지 않는다."""
    tpl = 'model: "{{DELEGATE_MODEL_DEVELOPER}}"\n'
    out = adapter_render.render_adapter(render_home,
        tpl,
        operational={"DELEGATE_MODEL_DEVELOPER": "sonnet"},
        card_path=".claude/agents/developer.md",
        delegate_harness={
            "DELEGATE_MODEL_DEVELOPER": "claude",      # 이 카드의 하네스 — 그대로 렌더.
            "DELEGATE_MODEL_ARCHITECT": "codex",       # 다른 역할이 타 하네스여도 무관.
        }, skill_names=skill_inventory._installed_skill_entry_names(render_home),
    )
    assert out == 'model: "sonnet"\n'


def test_delegate_harness_unknown_keeps_current_render(render_home, pm_render):
    """conf 하네스 미설정(판정 불가)은 미사용 프로필이 아니다 — 해소값이 있으면 그대로 렌더한다."""
    tpl = 'model: "{{DELEGATE_MODEL_DEVELOPER}}"\n'
    out = adapter_render.render_adapter(render_home,
        tpl, operational={"DELEGATE_MODEL_DEVELOPER": "sonnet"},
        card_path=".codex/agents/developer.toml", delegate_harness={}, skill_names=skill_inventory._installed_skill_entry_names(render_home))
    assert out == 'model: "sonnet"\n'


# ── 카드 필드 표 · claude `effort` 렌더 · 추론 값 검증 ───────────────────────────

_CLAUDE_ARCHITECT_CARD = ".claude/agents/architect.md"
_CLAUDE_ARCHITECT_TEMPLATE = (
    "---\n"
    "name: architect\n"
    'model: "{{DELEGATE_MODEL_ARCHITECT}}"\n'
    'effort: "{{DELEGATE_REASONING_ARCHITECT}}"\n'
    "---\n"
)
_CLAUDE_ARCHITECT_HARNESS = {
    "DELEGATE_MODEL_ARCHITECT": "claude",
    "DELEGATE_REASONING_ARCHITECT": "claude",
}


def _effort_line(text: str) -> str:
    """claude 카드 frontmatter 의 effort 줄(해소·중화 양쪽) — 없으면 빈 문자열."""
    for line in text.splitlines():
        if line.lstrip("# ").startswith("effort:"):
            return line
    return ""


def test_card_field_table_is_per_adapter_dir(pm_render):
    """카드 필드 표는 어댑터 디렉터리 행 셋이고, 중화 줄 판정 정규식은 그 필드 합집합에서 파생된다."""
    assert render_rules.CARD_FIELD_TOKEN_PREFIXES == {
        ".claude": {"DELEGATE_MODEL_": "model", "DELEGATE_REASONING_": "effort"},
        ".codex": {"DELEGATE_MODEL_": "model", "DELEGATE_REASONING_": "model_reasoning_effort"},
        ".opencode": {"DELEGATE_MODEL_": "model", "DELEGATE_REASONING_": "variant"},
    }
    assert set(render_rules.CARD_FIELD_TOKEN_PREFIXES) == set(
        render_rules.CARD_HARNESS_BY_ADAPTER_DIR), \
        "카드 필드 표의 키가 어댑터 네임스페이스 디렉터리 집합과 갈렸다"
    assert set(render_rules._CARD_FIELD_NAMES) == {
        field
        for fields in render_rules.CARD_FIELD_TOKEN_PREFIXES.values()
        for field in fields.values()
    }, "중화 줄 판정의 필드 이름이 표의 합집합에서 파생되지 않았다"
    field_line = render_rules._MODEL_FIELD_LINE_RE
    for line in ('effort: "x"', 'model: "x"', 'model = "x"', 'model_reasoning_effort = "x"',
                 'variant: "x"'):
        assert field_line.match(line), f"카드 필드 줄인데 판정이 놓쳤다: {line!r}"
    for line in ("efforts: x", "reasoning: x", "modelx: y"):
        assert not field_line.match(line), f"카드 필드 줄이 아닌데 판정이 잡았다: {line!r}"


def test_claude_effort_renders_conf_value(render_home, pm_render):
    """claude 카드의 `effort` 줄이 그 프로필의 `delegate.<role>.reasoning` 값으로 렌더된다."""
    out = adapter_render.render_adapter(render_home,
        _CLAUDE_ARCHITECT_TEMPLATE,
        operational={
            "DELEGATE_MODEL_ARCHITECT": "opus",
            "DELEGATE_REASONING_ARCHITECT": "max",
        },
        card_path=_CLAUDE_ARCHITECT_CARD,
        delegate_harness=_CLAUDE_ARCHITECT_HARNESS, skill_names=skill_inventory._installed_skill_entry_names(render_home),
    )
    assert out == '---\nname: architect\nmodel: "opus"\neffort: "max"\n---\n'


def test_claude_effort_unresolved_is_neutralized(render_home, pm_render):
    """추론 키 부재(위임 매핑 미설정)는 leak 이 아니라 model 줄과 같은 TODO 중화다.

    채울 값이 없으면 검증도 없다(pm_import 최초 렌더가 이 경우다).
    """
    out = adapter_render.render_adapter(render_home,
        _CLAUDE_ARCHITECT_TEMPLATE,
        operational={"DELEGATE_MODEL_ARCHITECT": "opus"},
        card_path=_CLAUDE_ARCHITECT_CARD, skill_names=skill_inventory._installed_skill_entry_names(render_home),
    )
    line = _effort_line(out)
    assert line.startswith('# effort: "<reasoning>"'), line
    assert "delegate.architect.reasoning=" in line, "TODO 가 채울 conf 키를 지목하지 않는다"
    assert 'model: "opus"\n' in out, "추론 중화가 해소된 model 줄을 건드렸다"
    assert "{{" not in out
    assert adapter_render.render_adapter(render_home,
        out, operational={"DELEGATE_MODEL_ARCHITECT": "opus"},
        card_path=_CLAUDE_ARCHITECT_CARD, skill_names=skill_inventory._installed_skill_entry_names(render_home)) == out, "중화 산출물 재렌더가 멱등하지 않다"


def test_claude_effort_unused_profile_is_neutralized(render_home, pm_render):
    """conf 하네스 ≠ claude 면 effort 줄도 model 줄과 함께 사유 중화된다(값은 싣지 않는다)."""
    out = adapter_render.render_adapter(render_home,
        _CLAUDE_ARCHITECT_TEMPLATE,
        operational={
            "DELEGATE_MODEL_ARCHITECT": "gpt-5.6-sol",
            "DELEGATE_REASONING_ARCHITECT": "max",
        },
        card_path=_CLAUDE_ARCHITECT_CARD,
        delegate_harness={
            "DELEGATE_MODEL_ARCHITECT": "codex",
            "DELEGATE_REASONING_ARCHITECT": "codex",
        }, skill_names=skill_inventory._installed_skill_entry_names(render_home),
    )
    line = _effort_line(out)
    assert line.startswith('# effort: "<reasoning>"'), line
    assert "codex" in line and "delegate.architect.harness" in line, \
        "중화 사유(conf 하네스 키)가 안 실렸다"
    assert out.splitlines()[2].startswith('# model: "<model>"'), "model 줄이 함께 중화되지 않았다"
    assert "max" not in out and "gpt-5.6-sol" not in out, "다른 하네스 값이 카드에 새어 들어갔다"


def test_unused_profile_skips_reasoning_value_check(render_home, pm_render):
    """미사용 프로필의 추론 값은 이 카드에 실리지 않으므로 이 카드 하네스의 허용값으로 재지 않는다.

    opencode 로 가는 역할의 `minimal`(그 모델 variant 일 수 있는 값·claude 허용값 밖)이 claude 카드
    렌더를 멈추면, 그 역할을 다른 하네스로 보낸 정상 경우에 갱신 전체가 막힌다.
    """
    out = adapter_render.render_adapter(render_home,
        _CLAUDE_ARCHITECT_TEMPLATE,
        operational={
            "DELEGATE_MODEL_ARCHITECT": "ollama/glm-5.2:cloud",
            "DELEGATE_REASONING_ARCHITECT": "minimal",
        },
        card_path=_CLAUDE_ARCHITECT_CARD,
        delegate_harness={
            "DELEGATE_MODEL_ARCHITECT": "opencode",
            "DELEGATE_REASONING_ARCHITECT": "opencode",
        }, skill_names=skill_inventory._installed_skill_entry_names(render_home),
    )
    assert _effort_line(out).startswith('# effort: "<reasoning>"')
    assert "minimal" not in out


def test_claude_effort_empty_value_is_loud_leak(render_home, pm_render):
    """`delegate.<role>.reasoning=` 빈값(오설정)은 중화하지 않고 leak 으로 드러낸다."""
    for operational, empty_keys in (
        ({"DELEGATE_MODEL_ARCHITECT": "opus"}, ["DELEGATE_REASONING_ARCHITECT"]),
        ({"DELEGATE_MODEL_ARCHITECT": "opus", "DELEGATE_REASONING_ARCHITECT": ""}, None),
    ):
        with pytest.raises(render_rules.RenderLeakError) as excinfo:
            adapter_render.render_adapter(render_home,
                _CLAUDE_ARCHITECT_TEMPLATE, operational=operational, empty_keys=empty_keys,
                card_path=_CLAUDE_ARCHITECT_CARD, delegate_harness=_CLAUDE_ARCHITECT_HARNESS, skill_names=skill_inventory._installed_skill_entry_names(render_home),
                    )
        assert "delegate.architect.reasoning=" in str(excinfo.value), excinfo.value


@pytest.mark.parametrize("value", ["ultra", "3", "minimal", "HIGH"])
def test_reasoning_outside_ladder_fails_render(render_home, pm_render, value):
    """claude 카드에 채울 추론 값이 허용값 밖이면(정수·다른 하네스 어휘·대소문자 포함) 렌더 에러다.

    claude 는 무효 effort 를 에러 없이 버리고 세션 effort 로 스폰한다 — 렌더가 멈추지 않으면 conf
    선언이 실행면에 닿지 않는 사실이 조용히 묻힌다.
    """
    with pytest.raises(render_rules.RenderLeakError) as excinfo:
        adapter_render.render_adapter(render_home,
            _CLAUDE_ARCHITECT_TEMPLATE,
            operational={
                "DELEGATE_MODEL_ARCHITECT": "opus",
                "DELEGATE_REASONING_ARCHITECT": value,
            },
            card_path=_CLAUDE_ARCHITECT_CARD,
            delegate_harness=_CLAUDE_ARCHITECT_HARNESS, skill_names=skill_inventory._installed_skill_entry_names(render_home),
            )
    message = str(excinfo.value)
    assert f"delegate.architect.reasoning={value}" in message, message
    assert "xhigh" in message, "허용값 목록을 메시지에 싣지 않는다"


def test_codex_reasoning_outside_ladder_fails_render(render_home, pm_render):
    """codex 카드도 같은 규칙이다 — `model_reasoning_effort` 에 허용값 밖 값을 싣지 않는다."""
    with pytest.raises(render_rules.RenderLeakError) as excinfo:
        adapter_render.render_adapter(render_home,
            _CODEX_HARD_TOML,
            operational={
                "DELEGATE_MODEL_DEVELOPER_HARD": "gpt-5.6-sol",
                "DELEGATE_REASONING_DEVELOPER_HARD": "ultra",
            },
            source=_CODEX_HARD_SOURCE,
            card_path=_CODEX_HARD_CARD, skill_names=skill_inventory._installed_skill_entry_names(render_home),
            )
    assert "delegate.developer.hard.reasoning=ultra" in str(excinfo.value)


@pytest.mark.parametrize("value", _REASONING_LADDER)
@pytest.mark.parametrize("harness", ["claude", "codex"])
def test_reasoning_ladder_values_render_on_both_formats(render_home, pm_render, harness, value):
    """허용값 5개는 claude·codex 두 형식 모두에서 그대로 렌더된다(검증이 정상 값을 막지 않는다)."""
    if harness == "claude":
        template, card_path, token = (
            _CLAUDE_ARCHITECT_TEMPLATE, _CLAUDE_ARCHITECT_CARD, "ARCHITECT")
        expected = f'effort: "{value}"'
    else:
        template, card_path, token = _CODEX_HARD_TOML, _CODEX_HARD_CARD, "DEVELOPER_HARD"
        expected = f'model_reasoning_effort = "{value}"'
    out = adapter_render.render_adapter(render_home,
        template,
        operational={f"DELEGATE_MODEL_{token}": "m", f"DELEGATE_REASONING_{token}": value},
        card_path=card_path, skill_names=skill_inventory._installed_skill_entry_names(render_home),
    )
    assert expected in out.splitlines(), out


def test_reasoning_fill_without_card_harness_fails(render_home, pm_render):
    """채울 추론 값이 있는데 카드 하네스를 판정할 수 없으면(card_path 부재) 렌더 에러다."""
    with pytest.raises(render_rules.RenderLeakError) as excinfo:
        adapter_render.render_adapter(render_home,
            _CLAUDE_ARCHITECT_TEMPLATE,
            operational={
                "DELEGATE_MODEL_ARCHITECT": "opus",
                "DELEGATE_REASONING_ARCHITECT": "max",
            }, skill_names=skill_inventory._installed_skill_entry_names(render_home),
            )
    assert "delegate.architect.reasoning=max" in str(excinfo.value)


# ── 허용값 판독 위치 — pm_render 가 하네스 계약(contract)을 직접 부른다 ─────────────

def test_reasoning_allowed_is_read_from_sibling_pm_relay():
    """허용값은 `contract.reasoning_allowed` 하나에서 오고 pm_render 에 사본이 없다."""
    assert contract.reasoning_allowed("claude", "opus", cwd=REPO, env={}) == _REASONING_LADDER
    tree = ast.parse((TOOLS / "pm_engine" / "app" / "adapter_render.py").read_text(encoding="utf-8"))
    literals = {
        node.value for node in ast.walk(tree)
        if isinstance(node, ast.Constant) and isinstance(node.value, str)
    }
    assert not set(_REASONING_LADDER) & literals, "pm_render 에 허용값 사본이 생겼다"


# ── opencode 카드 `variant` — 그 모델의 variants 안 값만 싣는다 (T-0946) ─────────────────────────
# 허용집합은 렌더 프로세스 env 의 모델 목록 조회(`opencode api GET /api/model --standalone`)가 정한다. 가짜 실행
# 파일이 실제 출력 형식을 내고, PATH 앞에 둔다.
from _fake_opencode import OLLAMA_LISTING, calls, install_fake_opencode, path_with  # noqa: E402
from _win_skip import posix_bash_supported  # noqa: E402

_OPENCODE_RESEARCHER_TEMPLATE = (
    REPO / "templates" / "opencode" / ".opencode" / "agents" / "researcher.md")
_OPENCODE_RESEARCHER_CARD = ".opencode/agents/researcher.md"
_OPENCODE_RESEARCHER_HARNESS = {
    "DELEGATE_MODEL_RESEARCHER": "opencode",
    "DELEGATE_REASONING_RESEARCHER": "opencode",
}
_needs_posix_fake = pytest.mark.skipif(
    not posix_bash_supported(), reason="가짜 opencode 는 POSIX sh 스크립트다")


def _render_opencode_researcher(pm_render, operational, *, render_home, **kwargs):
    return adapter_render.render_adapter(render_home,
        _OPENCODE_RESEARCHER_TEMPLATE.read_text(encoding="utf-8"),
        operational={"PROJECT_NAME": "Acme", **operational},
        card_path=_OPENCODE_RESEARCHER_CARD,
        **{"delegate_harness": _OPENCODE_RESEARCHER_HARNESS, **kwargs}, skill_names=skill_inventory._installed_skill_entry_names(render_home),
    )


@pytest.fixture
def fake_opencode_path(tmp_path, monkeypatch):
    """PATH 앞에 실측 형식(`OLLAMA_LISTING`)을 내는 가짜 opencode 를 둔다. 반환은 그 폴더."""
    fakebin = install_fake_opencode(tmp_path / "fakebin", OLLAMA_LISTING)
    monkeypatch.setenv("PATH", path_with(fakebin))
    return fakebin


@_needs_posix_fake
def test_opencode_card_renders_variant_from_model_variants(render_home, pm_render, fake_opencode_path):
    """그 모델의 variants 에 있는 값은 카드 `model:` 다음 줄 `variant:` 로 실린다."""
    out = _render_opencode_researcher(pm_render, {
        "DELEGATE_MODEL_RESEARCHER": "ollama/ornith1.5:35b-a3b",
        "DELEGATE_REASONING_RESEARCHER": "high",
    }, render_home=render_home)
    lines = out.splitlines()
    assert lines[3] == 'model: "ollama/ornith1.5:35b-a3b"'
    assert lines[4] == 'variant: "high"'
    assert [args for _cwd, args in calls(fake_opencode_path)] == ["api GET /api/model --standalone"]


@_needs_posix_fake
def test_opencode_card_refuses_reasoning_the_model_lacks(render_home, pm_render, tmp_path, monkeypatch,
                                                         fake_opencode_path):
    """그 모델이 받지 않는 variant·모델 없음·조회 불가는 카드에 싣지 않고 렌더를 멈춘다."""
    with pytest.raises(render_rules.RenderLeakError) as excinfo:
        _render_opencode_researcher(pm_render, {
            "DELEGATE_MODEL_RESEARCHER": "ollama/glm-5.2:cloud",
            "DELEGATE_REASONING_RESEARCHER": "high",
        }, render_home=render_home)
    message = str(excinfo.value)
    for expected in ("delegate.researcher.reasoning=high", "ollama/glm-5.2:cloud", "저장이면",
                     "pm-config update 를 다시 실행"):
        assert expected in message, message

    with pytest.raises(render_rules.RenderLeakError) as excinfo:
        _render_opencode_researcher(pm_render, {"DELEGATE_REASONING_RESEARCHER": "high"}, render_home=render_home)
    assert "delegate.researcher.reasoning=high" in str(excinfo.value)

    empty = tmp_path / "empty-bin"
    empty.mkdir()
    monkeypatch.setenv("PATH", str(empty))
    with pytest.raises(render_rules.RenderLeakError) as excinfo:
        _render_opencode_researcher(pm_render, {
            "DELEGATE_MODEL_RESEARCHER": "ollama/ornith1.5:35b-a3b",
            "DELEGATE_REASONING_RESEARCHER": "high",
        }, render_home=render_home)
    assert "PATH 부재" in str(excinfo.value)


@_needs_posix_fake
def test_opencode_variant_line_neutralized_without_lookup(render_home, pm_render, fake_opencode_path):
    """추론 값이 없거나 미사용 프로필이면 `variant` 줄은 중화되고 모델 목록을 조회하지 않는다."""
    unset = _render_opencode_researcher(
        pm_render, {"DELEGATE_MODEL_RESEARCHER": "ollama/glm-5.2:cloud"}, render_home=render_home).splitlines()[4]
    assert unset.startswith("# variant: ")
    assert unset.endswith(render_rules._delegate_model_todo_tail("delegate.researcher.reasoning"))

    unused = _render_opencode_researcher(
        pm_render,
        {"DELEGATE_MODEL_RESEARCHER": "opus", "DELEGATE_REASONING_RESEARCHER": "high"},
        delegate_harness={"DELEGATE_MODEL_RESEARCHER": "claude",
                          "DELEGATE_REASONING_RESEARCHER": "claude"}, render_home=render_home,
    ).splitlines()[4]
    assert unused.startswith("# variant: ") and "delegate.researcher.harness" in unused

    assert not (fake_opencode_path / "opencode-calls.txt").exists(), "조회가 일어났다"
    with pytest.raises(render_rules.RenderLeakError):
        _render_opencode_researcher(
            pm_render, {"DELEGATE_MODEL_RESEARCHER": "ollama/ornith1.5:35b-a3b"},
            empty_keys=["DELEGATE_REASONING_RESEARCHER"], render_home=render_home)


# ── PC 값 토큰의 자리 — 추적하지 않는 에이전트 카드의 원본과 그 엔진 패키지 사본뿐이다 ─────────────
# 위임 모델·추론과 opencode 모델은 clone(PC)마다 다른 local.conf 값이다. 그 값을 받는 토큰은 어댑터별
# `agents/.gitignore` 가 적은 카드(채택자 홈에서 git 이 추적하지 않는다)와 그 카드 원본의 엔진 패키지
# 사본(`pm_engine/agent_cards/<하네스>/`)에만 있어야 한다. 엔진 코드·manifest 의 토큰 설명과 출하하지
# 않는 타깃 맨 위 README 는 그려지지 않는 문서라 대상이 아니다.
import re as _re  # noqa: E402

from pm_engine.app import agent_cards  # noqa: E402
from pm_engine.infra import native_agent_card  # noqa: E402

_PC_VALUE_TOKEN = _re.compile(r"\{\{(?:DELEGATE_MODEL_[A-Z_]+|DELEGATE_REASONING_[A-Z_]+|OPENCODE_PRO_MODEL)\}\}")
_HARNESS_BY_ADAPTER = render_rules.CARD_HARNESS_BY_ADAPTER_DIR
_CARD_COPY_PREFIX = agent_cards.CARD_SOURCE_RELPATH.as_posix() + "/"


def _shipping_roots() -> list[Path]:
    return [REPO] + sorted(path for path in (REPO / "templates").iterdir()
                           if path.is_dir() and not path.name.startswith("."))


def _listed_card_names(card_dir: Path) -> set[str]:
    ignore = card_dir / native_agent_card.AGENT_CARD_IGNORE_NAME
    return set(native_agent_card.agent_card_names(ignore)) if ignore.is_file() else set()


def _token_files(root: Path) -> list[str]:
    scopes = [".claude", _CARD_COPY_PREFIX.rstrip("/")] if root == REPO else ["."]
    found = []
    for scope in scopes:
        for path in repo_owned_paths(REPO, (root / scope).relative_to(REPO), mode=OWNED):
            rel = path.relative_to(root).as_posix()
            if (rel.startswith(".project_manager/tools/") and not rel.startswith(_CARD_COPY_PREFIX)) \
                    or rel == ".project_manager/engine.manifest" or (root != REPO and rel == "README.md"):
                continue
            try:
                text = path.read_bytes().decode("utf-8")
            except UnicodeDecodeError:
                continue
            if _PC_VALUE_TOKEN.search(text):
                found.append(rel)
    return found


def test_pc_value_tokens_only_in_listed_agent_cards():
    """PC 값 토큰을 가진 출하 파일은 그 폴더 `agents/.gitignore` 가 적은 카드이거나 그 카드의 엔진 패키지 사본이다.
    적힌 이름은 모두 그 폴더의 추적 파일이다."""
    offenders = []
    for root in _shipping_roots():
        for rel in _token_files(root):
            parts = rel.split("/")
            if len(parts) == 3 and parts[0] in _HARNESS_BY_ADAPTER and parts[1] == "agents":
                listed = parts[2] in _listed_card_names(root / parts[0] / "agents")
            elif rel.startswith(_CARD_COPY_PREFIX) and len(parts) == len(_CARD_COPY_PREFIX.split("/")) + 1:
                harness, name = parts[-2], parts[-1]
                adapter = next(key for key, value in _HARNESS_BY_ADAPTER.items() if value == harness)
                listed = name in _listed_card_names(agent_cards._card_source_dir(REPO, adapter, harness))
            else:
                listed = False
            if not listed:
                offenders.append(f"{root.relative_to(REPO).as_posix()}:{rel}")
    assert not offenders, "PC 값 토큰이 추적하지 않는 카드 밖에 있다:\n" + "\n".join(offenders)

    checked = 0
    for root in _shipping_roots():
        for adapter in _HARNESS_BY_ADAPTER:
            card_dir = root / adapter / "agents"
            names = _listed_card_names(card_dir)
            if not names:
                continue
            tracked = subprocess.run(
                ["git", "-C", str(REPO), "ls-files", "--", card_dir.relative_to(REPO).as_posix()],
                capture_output=True, text=True, encoding="utf-8", check=True).stdout.split()
            assert names <= {Path(name).name for name in tracked}, (card_dir, names)
            checked += 1
    assert checked >= len(_HARNESS_BY_ADAPTER), checked


def test_package_card_sources_match_adapter_sources():
    """제품 루트와 템플릿 엔진 사본의 카드 원본 사본은 카드 원본 폴더(`.gitignore` 제외)와 이름·바이트가 같다."""
    for root in _shipping_roots():
        for adapter, harness in _HARNESS_BY_ADAPTER.items():
            source_dir = agent_cards._card_source_dir(REPO, adapter, harness)
            expected = {path.name: path.read_bytes() for path in source_dir.iterdir()
                        if path.is_file() and path.name != native_agent_card.AGENT_CARD_IGNORE_NAME}
            copy_dir = root / agent_cards.CARD_SOURCE_RELPATH / harness
            actual = {path.name: path.read_bytes() for path in copy_dir.iterdir() if path.is_file()}
            assert sorted(actual) == sorted(expected), (copy_dir, sorted(actual), sorted(expected))
            stale = sorted(name for name in expected if actual[name] != expected[name])
            assert not stale, f"{copy_dir}: 카드 원본과 다르다 — pm_update.py --from . --all-targets: {stale}"


@pytest.mark.usefixtures("known_ctx_io")
def test_unchanged_cards_skip_the_reasoning_lookup(tmp_path, monkeypatch):
    """비교 렌더는 추론 허용집합을 묻지 않는다 — 같은 카드는 opencode 모델 목록을 조회하지 않는다.
    원본이 바뀐 카드는 검증 렌더를 하고, 조회가 실패하면 `RenderLeakError` 다."""
    from pm_engine.cli import import_cmd
    from pm_engine.infra import conf_store
    from pm_engine.domain import conf_schema

    monkeypatch.setattr(import_fill, "_real_models_runner", lambda source, root: (False, []))
    dest = tmp_path / "home"
    engine_home = pm_paths.home_at(REPO)
    assert import_cmd.main(engine_home, [
        "--new", str(dest), "--harness", "opencode", "--name", "Acme", "--fill", "manual"]) == 0
    conf = {**conf_schema.renamed_values(conf_store.load(dest / ".project_manager" / "local.conf")),
            "delegate.researcher.harness": "opencode", "delegate.researcher.model": SHIPPED_MODEL,
            "delegate.researcher.reasoning": "high"}
    lookups = []

    def listing(source, *, cwd, env):
        lookups.append(cwd)
        return contract.ModelListing((SHIPPED_MODEL,), {SHIPPED_MODEL: ("low", "medium", "high")}, None)

    monkeypatch.setattr(contract, "model_listing", listing)
    outputs = agent_cards.plan_agent_cards(engine_home, dest, conf)
    assert [output.relpath for output in outputs] == [".opencode/agents/researcher.md"] and len(lookups) == 1
    update_render._write_render_outputs(outputs)

    def refuse(source, *, cwd, env):
        raise contract.HarnessContractError("모델 목록 조회 금지(시험)")

    monkeypatch.setattr(contract, "model_listing", refuse)
    assert agent_cards.plan_agent_cards(engine_home, dest, conf) == []

    source = dest / agent_cards.CARD_SOURCE_RELPATH / "opencode" / "researcher.md"
    source.write_text(source.read_text(encoding="utf-8") + "\n덧붙인 줄\n", encoding="utf-8")
    with pytest.raises(render_rules.RenderLeakError, match="delegate.researcher.reasoning=high"):
        agent_cards.plan_agent_cards(engine_home, dest, conf)


from pm_engine.infra import install_receipt  # noqa: E402


def test_product_checkout_draws_no_agent_cards():
    """제품 checkout 은 설치 기록이 없어 카드를 그리지 않는다(추적 중인 카드 원본을 덮지 않는다)."""
    assert install_receipt.read_install_receipt(REPO) is None
    assert agent_cards.plan_agent_cards(pm_paths.home_at(REPO), REPO, {}) == []


def test_delegate_todo_names_the_value_kind():
    """위임 TODO 꼬리의 자리표시는 값의 종류다 — 추론 키는 `<추론>`, 모델 키는 `<모델>`."""
    reasoning = render_rules._delegate_model_todo_tail("delegate.architect.reasoning")
    assert "--set delegate.architect.reasoning=<추론> " in reasoning
    assert "<모델>" not in reasoning
    model = render_rules._delegate_model_todo_tail("delegate.architect.model")
    assert "--set delegate.architect.model=<모델> " in model
