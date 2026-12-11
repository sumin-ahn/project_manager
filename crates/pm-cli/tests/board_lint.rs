//! `pm board lint`·`pm board refresh` 를 실제 실행 파일로 돌린다(Python `cli/board_lint.cmd_lint`·`cmd_refresh`).
//!
//! 머리 줄·줄 앞 표시·종료 코드(권고만 있을 때 `--blocking` 은 0), 채택자 lint 훅 파일(실행하지 않고 차단 finding, 다른 동작 1),
//! `refresh` 의 `board.md`·표준 오류 건수 줄(훅 파일은 세지 않음), local.conf 의 `runtime.py`(모르는 키, 다른 동작 3), 머리말에
//! `id` 가 없는 티켓(파일 이름 ID 로 끝까지, 다른 동작 4)을 본다. 시험 하나가 홈 여럿을 차례로 만든다.

mod common;

use common::{pm_in, Home, Run};

const AREAS: &str = "| repo | prefix | git | verify | owner |\n|---|---|---|---|---|\n| code | | | | |\n";
const UNION: &str = ".project_manager/areas.md merge=union\n";
const STATUS_DONE_ROWS: usize = 31;
const HOOK_REL: &str = ".project_manager/hooks/lint_demo.py";
const CLEAN_LINE: &str = "✓ no lint issues";

/// 다른 검사가 0건인 최소 홈(등록 repo 하나, union 선언, local.conf 없음).
fn quiet_home(tag: &str) -> Home {
    let home = Home::inline(tag, None);
    std::fs::write(home.pm_dir().join("areas.md"), AREAS).unwrap();
    std::fs::write(home.root.join(".gitattributes"), UNION).unwrap();
    home
}

fn write(home: &Home, rel: &str, text: &str) {
    let path = home.root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn status_rows(home: &Home) {
    let rows: String = (0..STATUS_DONE_ROWS).map(|i| format!("| | m{i} | f{i}.py | ✅ | done |\n")).collect();
    write(home, ".project_manager/wiki/status.md", &format!("# 상태\n\n{rows}"));
}

fn lint(home: &Home, args: &[&str]) -> Run {
    let mut argv = vec!["lint"];
    argv.extend(args);
    pm_in(&home.tmp, &home.root, &home.root, &argv, &[])
}

/// 읽기 홈 첫 줄(`대상 저장소: … (PM 홈)`)을 확인하고 뗀 lint 보고 줄.
fn report_lines(run: &Run) -> Vec<&str> {
    let mut lines = run.out.lines();
    let anchor = lines.next().unwrap_or_default();
    assert!(anchor.starts_with("대상 저장소: ") && anchor.ends_with(" (PM 홈)"), "{run:?}");
    lines.collect()
}

fn check_clean_and_advisory() {
    let home = quiet_home("lint-clean");
    let run = lint(&home, &[]);
    assert_eq!((run.code, report_lines(&run)), (0, vec![CLEAN_LINE]), "{run:?}");

    status_rows(&home);
    let run = lint(&home, &[]);
    assert_eq!(run.code, 1, "{run:?}");
    let lines = report_lines(&run);
    assert_eq!(lines[0], "⚠️  1 lint issue(s):");
    assert!(lines[1].starts_with("  [status-done-accum] status.md: "), "{lines:?}");
    let run = lint(&home, &["--blocking"]);
    assert_eq!(run.code, 0, "권고만 있으면 --blocking 은 0: {run:?}");
    let lines = report_lines(&run);
    assert_eq!(lines[0], "⚠️  1 lint issue(s) (0 blocking 차단):");
    assert!(lines[1].starts_with("    [status-done-accum] "), "{lines:?}");
}

fn check_hook_file_and_refresh() {
    let home = quiet_home("lint-hook");
    status_rows(&home);
    write(&home, HOOK_REL, "def check(home):\n    return ['x']\n");
    write(&home, ".project_manager/hooks/README.md", "# 훅\n");
    let run = lint(&home, &[]);
    assert_eq!(run.code, 1, "{run:?}");
    let lines = report_lines(&run);
    assert_eq!(lines[0], "⚠️  2 lint issue(s):");
    // 라벨은 다른 finding 과 같이 저장소 기준 상대 경로의 OS 표기다(Windows 는 `\`).
    let shown = HOOK_REL.replace('/', std::path::MAIN_SEPARATOR_STR);
    assert!(lines[2].starts_with(&format!("  [lint-hook-removed] {shown}: 채택자 lint 훅 계약은 v2.0.0 에서 없어져")), "{lines:?}");
    let run = lint(&home, &["--blocking"]);
    assert_eq!(run.code, 1, "{run:?}");
    let lines = report_lines(&run);
    assert_eq!(lines[0], "⚠️  2 lint issue(s) (1 blocking 차단):");
    assert!(lines[1].starts_with("    [status-done-accum] ") && lines[2].starts_with("  ✗ [lint-hook-removed] "), "{lines:?}");

    let run = pm_in(&home.tmp, &home.root, &home.root, &["refresh"], &[]);
    assert_eq!(run.code, 0, "{run:?}");
    let board_md = ".project_manager/wiki/board.md".replace('/', std::path::MAIN_SEPARATOR_STR);
    assert_eq!(run.out.lines().last(), Some(format!("board refreshed: {board_md}").as_str()), "{run:?}");
    assert!(home.board_root.join("board.md").is_file());
    // 훅 파일은 세지 않는다(Python `cmd_refresh` 는 `lint_tickets` 건수만).
    assert_eq!(run.err.lines().collect::<Vec<_>>(), ["⚠️  1 lint issue(s) — run `board.py lint` for detail"], "{run:?}");

    let quiet = quiet_home("refresh-quiet");
    let run = pm_in(&quiet.tmp, &quiet.root, &quiet.root, &["refresh"], &[]);
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{run:?}");
}

fn check_runtime_key_and_missing_id() {
    let home = quiet_home("lint-runtime");
    write(&home, ".project_manager/local.conf", "runtime.py=python3\n");
    write(&home, ".project_manager/wiki/tickets/open/T-0001-x.md", "---\ntitle: x\ndepends_on: [T-0001]\n---\n# T-0001\n\n## 목표\nx\n\n## 완료 조건 (Definition of Done)\n- [ ] x\n\n## 참고\n- x\n");
    let run = lint(&home, &[]);
    assert_eq!(run.code, 1, "{run:?}");
    let lines = report_lines(&run);
    assert_eq!(lines[0], "⚠️  2 lint issue(s):", "{lines:?}");
    assert_eq!(lines[1], "  [self-reference] T-0001: depends_on contains itself");
    let conf = ".project_manager/local.conf".replace('/', std::path::MAIN_SEPARATOR_STR);
    assert!(lines[2].starts_with(&format!("  [local-conf-unknown-key] {conf}: 엔진이 모르는 local.conf 키: `runtime.py` (")), "{lines:?}");
    assert_eq!(run.err, "", "{run:?}");
}

#[test]
fn lint_and_refresh_commands() {
    check_clean_and_advisory();
    check_hook_file_and_refresh();
    check_runtime_key_and_missing_id();
}
