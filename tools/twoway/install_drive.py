"""설치 파일 쓰기 묶음의 Python 쪽 구동기(R6-02). Rust 쪽은 `crates/pm-infra/examples/install_drive.rs` 이고 같은 출력 규약이다.

사용: python3 -B tools/twoway/install_drive.py <저장소 뿌리> <설치 대상>

저장소 뿌리의 `.project_manager/tools` 엔진으로 `pm_import --into` 의 복사 차례를 claude full 판 하나로 돈다: git 안전 집합
(`git_safe_relpaths`) → 대상 뿌리 신원 → `instance_owned_existing` → `plan_copy`(백업 뿌리 `.pm_import_backups/2026-12-10`) →
계획 줄·`[keep]` 줄·`[lacking] <경로> <판>` 줄 → `apply_copy_plan` → `report_copy_apply_anomalies` → `  copied <수>`. 계획 거절과
뿌리 신원 실패는 `오류: {글}` 과 종료 코드 1 이다(`import_cmd` 와 같다). 그 밖의 예외는 잡지 않는다(traceback, 종료 코드 1).
그대로 두는 경로는 `import_cmd` 처럼 `Path` 차례로 찍는다.
"""
import sys
from pathlib import Path

BACKUP_DATE = "2026-12-10"
TEMPLATE_DIR = "claude_code"
WEIGHT = "full"


def main(argv: list[str]) -> int:
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    sys.stderr.reconfigure(encoding="utf-8", newline="\n")
    root, dest = Path(argv[0]).resolve(), Path(argv[1]).resolve()
    sys.path.insert(0, str(root / ".project_manager" / "tools"))
    from pm_engine.app import install_plan
    from pm_engine.domain import install_rules
    from pm_engine.infra import install_files, install_git

    template_roots = [root / "templates" / TEMPLATE_DIR]
    backup_root = dest / install_rules.BACKUP_DIR_NAME / BACKUP_DATE
    git_safe = install_git.git_safe_relpaths(dest)
    try:
        root_identity = install_files.dest_root_identity(dest)
    except install_files.UnsafeDestPathError as exc:
        print(f"오류: {exc}", file=sys.stderr)
        return 1
    try:
        kept, lacking = install_plan.instance_owned_existing(template_roots, dest, WEIGHT)
        actions = install_plan.plan_copy(template_roots, dest, backup_root, WEIGHT, git_safe=git_safe,
                                         skip_existing_relpaths=kept, backup_dir_name=install_rules.BACKUP_DIR_NAME)
    except (install_files.FileVsDirConflict, install_files.AncestorConflict) as exc:
        print(f"오류: {exc}", file=sys.stderr)
        return 1
    for action in actions:
        print(action.describe())
    for rel in sorted(kept):
        print(install_plan.describe_kept(rel))
    for rel in sorted(lacking):
        print(f"  [lacking] {rel.as_posix()} {lacking[rel].name}")
    sys.stdout.flush()
    outcome = install_files.apply_copy_plan(actions, dest, root_identity=root_identity)
    install_files.report_copy_apply_anomalies(outcome)
    print(f"  copied {len(outcome.copied)}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
