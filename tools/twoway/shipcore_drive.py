"""출하 핵심 묶음의 Python 쪽 구동기(T-1141). Rust 쪽은 `crates/pm-infra/examples/shipcore_drive.rs` 이고 같은 꼴의 줄을 낸다.

사용: python3 -B tools/twoway/shipcore_drive.py <저장소 뿌리> <쓸 수 있는 빈 폴더>
저장소 뿌리를 실행 홈으로 삼아(스킬 이름) 출하 파일 목록, manifest 항목 출하, 합친 manifest, 호출 표기 판 표, 출하 파일마다의
그리기 갈래와 설정 변형 V0~V5 의 그린 글 sha256(또는 `오류<TAB>종류<TAB>글`)을 표준 출력에 줄마다 쓴다. 그리기 갈래 판정은
갱신 계획(`update_plan.plan`)의 판정과 같다. 쓸 폴더에는 board 를 나눈 홈과 아닌 홈의 빈 뼈대만 만든다. 모델 목록 조회는
일어나지 않는다(opencode 카드는 미사용 프로필이거나 추론 확인을 끈 변형이다).
"""
import hashlib
import sys
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8", newline="\n")
ROOT = Path(sys.argv[1]).resolve()
WORK = Path(sys.argv[2]).resolve()
sys.path.insert(0, str(ROOT / ".project_manager" / "tools"))
from pm_engine.app import update_render  # noqa: E402
from pm_engine.domain import install_rules  # noqa: E402
from pm_engine.infra import fs, install_source, manifest_store, pm_paths, skill_inventory  # noqa: E402

ROLES = ("developer", "developer.hard", "researcher", "architect", "code-reviewer")


def delegate(harness, model, reasoning):
    conf = {}
    for role in ROLES:
        conf[f"delegate.{role}.harness"] = harness
        conf[f"delegate.{role}.model"] = model
        if reasoning is not None:
            conf[f"delegate.{role}.reasoning"] = reasoning
    return conf


BASE = {"project.name": "Demo"}
V1 = {**BASE, "project.tagline": "한 줄", "project.date": "2026-12-11", "harness.opencode.pro_model": "ollama/glm-5.3:cloud",
      **delegate("claude", "opus", "high")}
# (이름, conf, 추론 값 확인)
VARIANTS = (
    ("V0", dict(BASE), True),
    ("V1", V1, True),
    ("V2", {**BASE, "harness.opencode.pro_model": "ollama/glm-5.3:cloud", **delegate("codex", "gpt-5.5", "xhigh")}, True),
    ("V3", {**BASE, "harness.opencode.pro_model": "ollama/glm-5.3:cloud", **delegate("opencode", "ollama/glm-5.3:cloud", "high")}, False),
    ("V4", {"project.name": "", "harness.opencode.pro_model": ""}, True),
    ("V5", {**V1, **{f"delegate.{role}.reasoning": "ultra" for role in ROLES}}, True),
)
WEIGHTS = ("full", "lite")


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def key_of(path: Path) -> str:
    return Path(path).resolve().relative_to(ROOT).as_posix()


def flat(text: str) -> str:
    return text.replace("\\", "\\\\").replace("\n", "\\n")


def selections():
    dirs = [dirs[0] for dirs in install_rules.HARNESS_TEMPLATE_DIRS.values()]
    return [[name] for name in dirs] + [dirs]


def emit(*fields):
    print("\t".join(str(field) for field in fields))


def listing():
    for dirname in [dirs[0] for dirs in install_rules.HARNESS_TEMPLATE_DIRS.values()]:
        template_root = ROOT / "templates" / dirname
        for weight in WEIGHTS:
            for dest, source in install_source._iter_source_files(template_root, weight):
                executable = int(bool(source.stat().st_mode & 0o100))
                emit("files", dirname, weight, dest.as_posix(), key_of(source), sha(source.read_bytes()), executable)


def draw_of(entry, rel, r, sp, item_notation):
    text_source = update_render._is_text_source(sp)
    file_render = entry.render and text_source
    flat_skill = update_render._flat_command_skill_name(r) if rel.replace("\\", "/") == str(r).replace("\\", "/") else None
    codex_op = update_render._codex_operational_skill_name(r)
    notation_managed = entry.render or str(r).replace("\\", "/").startswith(".project_manager/wiki/")
    minimal = (not file_render and notation_managed and text_source
               and (item_notation is not None or flat_skill is not None or codex_op is not None))
    kind = "full" if file_render else ("minimal" if minimal else "copy")
    return kind, flat_skill, codex_op


def drawn(home, skills, kind, r, sp, item_notation, flat_skill, codex_op, conf, check):
    try:
        if kind == "full":
            text = update_render._render_text(home, Path(sp), conf, item_notation, flat_skill, codex_op, card_path=r,
                                              skill_names=skills, check_reasoning=check)
        else:
            text = fs.read_text_shared(Path(sp), encoding="utf-8")
            if item_notation is not None:
                text = update_render._render_skill_entry_text(home, Path(sp), item_notation)
            if flat_skill is not None:
                text = update_render._render_flat_command_reference(text, flat_skill)
            if codex_op is not None:
                text = update_render._render_codex_operational_detail(text, codex_op)
    except Exception as exc:  # 대조 기록: 오류 종류와 글을 그대로 적는다
        return f"오류\t{type(exc).__name__}\t{flat(str(exc))}"
    return sha(text.encode("utf-8"))


def selection_rows(home, skills, dests):
    for selection in selections():
        name = "+".join(selection)
        paths = [ROOT / "templates" / dirname / ".project_manager" / "engine.manifest" for dirname in selection]
        merged = manifest_store.merge_manifest_sources(paths)
        emit("merged", name, sha(merged["text"].encode("utf-8")), ",".join(merged["conflicts"]))
        notation = manifest_store._entry_notation_templates_from_manifests(paths, ROOT)
        for rel in sorted(notation):
            emit("notation", name, rel, ",".join(notation[rel]))
        entries = merged["entries"]
        for board, dest in dests:
            for index, entry in enumerate(entries):
                rel = str(entry)
                files, missing, owned = manifest_store.manifest_entry_shipping_inventory(ROOT, entries, index, dest)
                source = (entry.source_rel or rel).replace("\\", "/")
                emit("entry", name, board, index, rel, source, f"missing {int(owned)}" if missing else "files")
                for r, sp in files:
                    emit("ship", name, board, index, str(r).replace("\\", "/"), key_of(sp), sha(Path(sp).read_bytes()))
                    if board != "plain" or source.startswith(".project_manager/tools/"):
                        continue
                    item_notation = notation.get(rel.replace("\\", "/"))
                    kind, flat_skill, codex_op = draw_of(entry, rel, r, sp, item_notation)
                    if kind == "copy":
                        emit("draw", name, str(r).replace("\\", "/"), kind, sha(Path(sp).read_bytes()))
                        continue
                    results = [drawn(home, skills, kind, str(r).replace("\\", "/"), sp, item_notation, flat_skill, codex_op, conf, check)
                               for _label, conf, check in VARIANTS]
                    emit("draw", name, str(r).replace("\\", "/"), kind, *results)


def main():
    home = pm_paths.home_at(ROOT)
    skills = skill_inventory._installed_skill_entry_names(home)
    plain = WORK / "dest-plain"
    board = WORK / "dest-board"
    plain.mkdir(parents=True)
    (board / ".project_manager" / "board" / "tickets").mkdir(parents=True)
    emit("skills", ",".join(skills))
    listing()
    selection_rows(home, skills, (("plain", plain), ("board", board)))


main()
