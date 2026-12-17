//! `pm board lint`·`pm board refresh` 를 실제 실행 파일로 돌린다(Python `cli/board_lint.cmd_lint`·`cmd_refresh`).
//!
//! 머리 줄·줄 앞 표시·종료 코드(권고만 있을 때 `--blocking` 은 0), 채택자 lint 훅 파일(실행하지 않고 차단 finding, 다른 동작 1),
//! `refresh` 의 `board.md`·표준 오류 건수 줄(훅 파일은 세지 않음), local.conf 의 `runtime.py`(모르는 키, 다른 동작 3), 머리말에
//! `id` 가 없는 티켓(파일 이름 ID 로 끝까지, 다른 동작 4), Codex 관측 홈(잠금 파일을 만들지 않음, 못 읽는 줄은 엔진 오류)을 본다. 시험 하나가 홈 여럿을 차례로 만든다.

use crate::common;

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

/// 홈 아래 모든 항목의 상대 경로(정렬).
fn tree(home: &Home) -> Vec<String> {
    fn walk(dir: &std::path::Path, root: &std::path::Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            found.push(path.strip_prefix(root).unwrap().to_string_lossy().into_owned());
            if path.is_dir() {
                walk(&path, root, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(&home.root, &home.root, &mut found);
    found.sort();
    found
}

/// Codex 관측 로그만 있고 잠금 파일이 없는 홈: `lint` 는 잠금 파일을 만들지 않고 홈 파일 목록이 그대로다(읽기 명령). 짝 없는
/// `SubagentStart` 는 한 건. Python 이 읽는 줄을 Rust 가 읽지 못하면(겹침 200) 파일과 줄 번호를 담은 엔진 오류로 끝난다(다른 동작 14).
fn check_codex_observation_home() {
    let home = quiet_home("lint-codex");
    let observations = ".project_manager/.local/delegate-channel/codex-observations.jsonl";
    let start = r#"{"hook_event_name":"SubagentStart","session_id":"s","turn_id":"t","agent_id":"a"}"#;
    write(&home, observations, &format!("not json\n{start}\n"));
    let before = tree(&home);
    let run = lint(&home, &[]);
    assert_eq!(run.code, 1, "{run:?}");
    let lines = report_lines(&run);
    assert_eq!(lines[0], "⚠️  1 lint issue(s):", "{lines:?}");
    assert!(lines[1].starts_with("  [codex-delegate-matcher-miss] Codex SubagentStart: 일치하는 PreToolUse 처리 기록이 없는 SubagentStart 1건"), "{lines:?}");
    assert!(!home.root.join(format!("{observations}.lock")).exists(), "잠금 파일을 만들었다");
    assert_eq!(tree(&home), before, "lint 가 홈 파일을 바꿨다");

    let deep = format!(r#"{{"hook_event_name":"SubagentStart","x":{}{}}}"#, "[".repeat(200), "]".repeat(200));
    write(&home, observations, &format!("{start}\n{deep}\n"));
    let run = lint(&home, &[]);
    assert_eq!(run.code, 1, "{run:?}");
    let shown = home.root.join(observations.replace('/', std::path::MAIN_SEPARATOR_STR));
    let head = format!("[엔진 오류] RecursionError: Codex 관측 기록을 읽지 못했다: {}: line=2: ", shown.display());
    assert!(run.err.starts_with(&head), "{run:?}");
    assert_eq!(report_lines(&run), Vec::<&str>::new(), "{run:?}");
}

const BROKEN_FRONTMATTER: &str = "---\nid: T-0002\ntitle: 손상 티켓\ndesign: required: 인용 없는 콜론\n---\n## 목표\n본문\n";

fn healthy(tid: &str) -> String {
    format!("---\nid: {tid}\ntitle: 정상 티켓\nstatus: open\ndepends_on: []\n---\n## 목표\n실값\n\n## 완료 조건\n- [x] 끝\n\n## 참고\n- 없음\n")
}

/// YAML 이 깨진 티켓 하나(Python `_BROKEN_FRONTMATTER`): 순회하는 읽기(`lint`, `list`, `refresh`)는 그 티켓만 경고 한 줄 뒤 건너뛰고,
/// 그 티켓을 지목한 쓰는 명령은 실패로 끝나고 파일이 그대로다. `id` 가 없는 티켓은 파일 이름 ID 로 찾아 옮긴다(Python
/// `test_lint_survives_a_broken_ticket`·`test_list_survives_a_broken_ticket`·`test_board_refresh_survives_a_broken_ticket`·
/// `test_designated_mutation_stays_fail_loud*`·`test_missing_id_field_falls_back_to_filename_for_mutation`).
fn check_broken_ticket_home() {
    let home = quiet_home("lint-broken");
    let tickets = ".project_manager/wiki/tickets";
    write(&home, &format!("{tickets}/open/T-0002-seed.md"), BROKEN_FRONTMATTER);
    write(&home, &format!("{tickets}/open/T-0001-seed.md"), &healthy("T-0001"));
    let lint_run = lint(&home, &[]);
    assert_eq!(lint_run.code, 0, "{lint_run:?}");
    assert!(lint_run.err.contains("T-0002-seed.md"), "{lint_run:?}");
    let listed = pm_in(&home.tmp, &home.root, &home.root, &["list", "--all"], &[]);
    assert_eq!(listed.code, 0, "{listed:?}");
    assert!(listed.out.contains("T-0001") && !listed.out.contains("T-0002"), "{listed:?}");
    assert!(listed.err.contains("T-0002"), "{listed:?}");
    let refreshed = pm_in(&home.tmp, &home.root, &home.root, &["refresh"], &[]);
    assert_eq!(refreshed.code, 0, "{refreshed:?}");
    let rendered = std::fs::read_to_string(home.board_root.join("board.md")).unwrap();
    assert!(rendered.contains("T-0001") && !rendered.contains("T-0002"), "{rendered}");
    let broken = home.root.join(format!("{tickets}/open/T-0002-seed.md"));
    for argv in [&["block", "T-0002", "--reason", "사유"][..], &["discard", "T-0002", "merged", "--reason", "사유"], &["promote", "T-0002"]] {
        let run = pm_in(&home.tmp, &home.root, &home.root, argv, &[]);
        assert_ne!(run.code, 0, "{argv:?}: {run:?}");
        assert_eq!(std::fs::read_to_string(&broken).unwrap(), BROKEN_FRONTMATTER, "{argv:?}");
    }
    write(&home, &format!("{tickets}/open/T-0005-seed.md"), "---\ntitle: id 없는 티켓\nstatus: open\ndepends_on: []\n---\n## 목표\n실값\n");
    let blocked = pm_in(&home.tmp, &home.root, &home.root, &["block", "T-0005", "--reason", "사유"], &[]);
    assert_eq!(blocked.code, 0, "{blocked:?}");
    assert!(home.root.join(format!("{tickets}/blocked/T-0005-seed.md")).is_file(), "{blocked:?}");
    assert!(home.root.join(format!("{tickets}/open/T-0001-seed.md")).is_file());
    // 머리말이 매핑이 아닌 티켓: 기본 `list`(사용자 수를 먼저 센다)도 경고 뒤 이어 간다(Python
    // `test_default_list_view_survives_a_non_mapping_frontmatter_ticket`·`test_distinct_ticket_users_skips_non_mapping_frontmatter`).
    write(&home, &format!("{tickets}/open/T-0003-seed.md"), "---\n- a\n- b\n---\n## 목표\n본문\n");
    let default_view = pm_in(&home.tmp, &home.root, &home.root, &["list"], &[]);
    assert_eq!(default_view.code, 0, "{default_view:?}");
    assert!(default_view.err.contains("T-0003-seed.md"), "{default_view:?}");
}

#[test]
fn lint_and_refresh_commands() {
    check_clean_and_advisory();
    check_hook_file_and_refresh();
    check_runtime_key_and_missing_id();
    check_codex_observation_home();
    check_broken_ticket_home();
}
