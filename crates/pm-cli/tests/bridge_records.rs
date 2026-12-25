//! 다리 본체 2(R9-03, N4) — 기록 항목 B22~B33 과 옛 log 나누기(B15)를 실행 파일 `pm` 으로 본다. v1.11.0 고정 홈(`fixtures/bridge_v111`)에
//! 옛 꼴 기록을 시험 글로 두고 v1 홈 `pm update`(다리) 전후 파일·출력 줄 차례와 다리 끝 홈의 `pm update --finish` 를 보고(T21), log 나누기와
//! 거절(T22), 다른 PC 의 클론 단계(T23), v2 새 홈(T24), 다리 뒤 옛 꼴이 엔진 오류나 건너뜀으로 끝나는 자리(T25), 구표기 키를 모르는 키로 읽는
//! 명령(T26)을 본다. 하네스는 PATH 에 두지 않는다.

use crate::bridge::{assert_same_tree, backup, pulled_pc2, status, v111_home};
use crate::common::{bare_remote, git};
use crate::common::update_home::{write, UpdateHome, CONF};
use pm_pycompat::pyjson::{loads, JValue};

const LEASES: &str = ".project_manager/.local/worktree-leases.json";
const PIN: &str = ".project_manager/engine.pin";
const LOG: &str = ".project_manager/wiki/log/current.md";
const OLD_LOG: &str = ".project_manager/wiki/log.md";
const ARCHIVE: &str = ".project_manager/wiki/log/archive/0000-legacy.md";
const ARCHIVE_KEEP: &str = ".project_manager/wiki/log/archive/.gitkeep";
const REGRESSION: &str = ".project_manager/.local/regression.json";
const DELEGATE: &str = ".project_manager/.local/delegate-rounds.jsonl";
const REVIEW: &str = ".project_manager/.local/review_rounds.json";
const SLOT_REVIEW: &str = "work/app_1/.project_manager/.local/review_rounds.json";
const OBSERVATIONS: &str = ".project_manager/.local/delegate-channel/codex-observations.jsonl";
const TODO: &str = ".project_manager/.local/tasks/main/todo.json";
const STATE_HEAD: &str = "2026-12-01\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n  - (아직 완료된 task 세션 없음)\n";
const RUN_ID: &str = "0123456789abcdef0123456789abcdef";
const CONF_REL: &str = ".project_manager/local.conf";
const REVIEWER_CONF: &str = "additional_reviewer.harness=codex\nadditional_reviewer.model=gpt-test\nadditional_reviewer.paths=CLAUDE.md\n";

fn state_rel(task: &str) -> String {
    format!(".project_manager/.local/tasks/{task}/pm_state.md")
}

/// 묶음 칸 없는 v1.10 위임 행(끝나지 않음, 사본 없음).
fn old_delegate_row(home: &UpdateHome, ticket: &str) -> String {
    let copy = home.tmp.0.join("copies").join(format!("{ticket}.md"));
    format!(
        r#"{{"board_rel":"tickets/rounds/{ticket}/01-architect.md","collected_at":null,"copy":{},"ordinal":1,"prepared_at":"2026-01-01T00:00:00+00:00","role":"architect","run_id":"{RUN_ID}","ticket":"{ticket}"}}"#,
        pm_pycompat::pyjson::dumps_str(&copy.display().to_string())
    )
}

/// 옛 꼴 기록 전부(clone 마다 있는 자리라 추적 안 됨). log 는 커밋한다(닫은 차수 채우기가 읽는다).
fn put_old_records(home: &UpdateHome) {
    write(&home.path(LOG), "# log\n\n## [2026-12-01] handoff | PM 4차 (task:main) → 다음\n".as_bytes());
    write(
        &home.path(LEASES),
        br#"{"leases": [{"slot": "work/app_1", "repo": "app", "branch": "x", "pid": 1, "session": "", "started": "t", "state": "idle"}], "tasks": [{"name": "main", "prefix": null, "session": "", "started": "t", "open": false, "pid": 2, "todos": []}, {"name": "side", "prefix": null, "started": "t"}, {"name": "odd", "prefix": null, "started": "t"}]}"#,
    );
    write(&home.path(&state_rel("main")), STATE_HEAD.as_bytes());
    write(&home.path(&state_rel("odd")), "# 세션 식별 절 없음\n".as_bytes());
    write(&home.path(REGRESSION), b"{broken");
    write(&home.path(DELEGATE), format!("{}\n", old_delegate_row(home, "T-0001")).as_bytes());
    write(&home.path(REVIEW), br#"{"T-0001": {"acked_through": 1, "count": 0, "records": [{"id": "a", "number": 1}]}}"#);
    // 슬롯 옛 리뷰 기록은 예약 행 이전 꼴(records 칸 없음, v1.10 실제 기록의 27항목과 같은 꼴).
    write(&home.path(SLOT_REVIEW), br#"{"T-0002": {"acked_through": 2, "count": 2}}"#);
    let deep = format!("{}{}", "[".repeat(129), "]".repeat(129));
    write(&home.path(OBSERVATIONS), format!("{{\"event\": \"a\"}}\n{deep}\n{{broken\n").as_bytes());
    write(&home.path(TODO), br#"{"next_id": 2, "todos": [{"id": 1, "text": "a", "created": ""}]}"#);
}

/// 줄들이 출력에 그 차례로 있는가(사이에 다른 줄이 있어도 된다).
fn assert_in_order(out: &str, starts: &[String]) {
    let lines: Vec<&str> = out.lines().collect();
    let mut at = 0;
    for start in starts {
        let found = lines[at..].iter().position(|line| line.starts_with(start.as_str())).unwrap_or_else(|| panic!("{start} 가 차례대로 없다:\n{out}"));
        at += found + 1;
    }
}

fn json(home: &UpdateHome, rel: &str) -> JValue {
    loads(&home.read(rel)).unwrap()
}

fn rows<'a>(document: &'a JValue, key: &str) -> &'a [JValue] {
    match document.get(key) {
        Some(JValue::Arr(rows)) => rows,
        other => panic!("{key}: {other:?}"),
    }
}

/// 저장소 표의 머리와 구분선만 열한 칸이 되고 행은 그대로다. 옛 글은 백업에 남는다.
#[test]
fn the_repository_table_gets_the_new_columns() {
    let home = v111_home("brec-areas");
    let rel = if home.path(".project_manager/board/areas.md").exists() { ".project_manager/board/areas.md" } else { ".project_manager/areas.md" };
    let before = home.read(rel);
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let after = home.read(rel);
    let changed: Vec<&str> = before.lines().zip(after.lines()).filter(|(old, new)| old != new).map(|pair| pair.1).collect();
    assert_eq!(changed, [pm_core::areas_rules::areas_header_line(), pm_core::areas_rules::areas_separator_line()]);
    assert_eq!(before.lines().count(), after.lines().count());
    assert_eq!(std::fs::read_to_string(backup(&home, rel)).unwrap(), before);
}

/// T21: 옛 꼴 기록이 든 v1.11 홈 `pm update`(다리) — 항목 줄 차례, 파일마다 새 꼴, 백업. 커밋 뒤 `pm update --finish` 는 트리를 바꾸지
/// 않는다(알림만).
#[test]
fn old_records_become_new_shapes_and_second_run_is_quiet() {
    let home = v111_home("brec-full");
    put_old_records(&home);
    home.commit();
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let state_side = home.path(&state_rel("side")).display().to_string();
    let observations = home.path(OBSERVATIONS).display().to_string();
    assert_in_order(
        &run.out,
        &[
            "  [클론] local.conf ".to_string(),
            "  [클론] 대여 기록 옛 칸 지움: 대여 1행, task 1행 (백업: ".to_string(),
            "  [클론] 닫은 차수 채움: main=4".to_string(),
            format!("  [클론] pm_state 만듦: {state_side}"),
            "  [클론] 옛 시험 기록 지움: regression.json (백업: ".to_string(),
            "  [클론] 위임 기록 옛 행 1개에 묶음 칸 채움 (백업: ".to_string(),
            "  [클론] 끝나지 않은 옛 위임 닫음: T-0001 architect 1 — 사본 ".to_string(),
            "  [클론] 리뷰 라운드 기록 옮김: ".to_string(),
            "  [클론] 리뷰 라운드 기록 고침: acked_through 지움 2항목, 순번 채움 1행, count 맞춤 2항목(채운 행 2), 예산 절 없음 (백업: ".to_string(),
            format!("  [클론] Codex 관측 기록의 읽지 못하는 줄 지움: {observations} 줄 2 (백업: "),
            "  [클론] 할 일 등록 시각 채움: main #1 ('' → ".to_string(),
            format!("  [알림] 핸드오프가 읽지 못하는 pm_state: {} — ", home.path(&state_rel("odd")).display()),
            "✓ 다리 끝: ".to_string(),
        ],
    );
    // 대여 기록: 옛 칸 없음, 닫힌 main 에 닫은 차수(started 뒤).
    let leases = json(&home, LEASES);
    assert!(rows(&leases, "leases")[0].get("branch").is_none() && rows(&leases, "leases")[0].get("pid").is_none());
    let JValue::Obj(main) = &rows(&leases, "tasks")[0] else { panic!() };
    assert_eq!(main.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(), ["name", "prefix", "started", "closed_session"]);
    assert_eq!(main[3].1, JValue::Int(4));
    assert_eq!(home.read(&state_rel("odd")), "# 세션 식별 절 없음\n");
    assert!(home.path(&state_rel("side")).is_file());
    assert!(!home.path(REGRESSION).exists() && backup(&home, REGRESSION).is_file());
    // 위임 기록: 묶음 칸을 채운 행 + 닫는 행.
    let delegate = home.read(DELEGATE);
    let lines: Vec<&str> = delegate.lines().collect();
    assert_eq!(lines.len(), 2, "{delegate}");
    assert!(lines[0].contains(r#""cluster":"C-T-0001""#));
    assert!(loads(lines[1]).unwrap().get("abandoned_at").is_some());
    // 리뷰 기록: 슬롯 옛 자리에서 옮김, 옛 칸 없음, 옛 파일 지움.
    let review = json(&home, REVIEW);
    assert!(review.get("T-0001").unwrap().get("acked_through").is_none());
    let moved = review.get("T-0002").unwrap();
    assert_eq!((moved.get("acked_through"), moved.get("count"), rows(moved, "records").len()), (None, Some(&JValue::Int(2)), 2));
    assert!(!home.path(SLOT_REVIEW).exists() && backup(&home, SLOT_REVIEW).is_file());
    assert_eq!(home.read(OBSERVATIONS), "{\"event\": \"a\"}\n{broken\n");
    let todo = json(&home, TODO);
    let created = rows(&todo, "todos")[0].get("created").and_then(JValue::as_str).unwrap().to_string();
    assert!(created.ends_with("+00:00") && created.len() == 25, "{created}");

    home.commit();
    let before = home.snapshot();
    let again = home.pm(&["update", "--finish"]);
    assert_eq!(again.code, 0, "{}", again.err);
    let notice = format!("  [알림] 핸드오프가 읽지 못하는 pm_state: {} — ", home.path(&state_rel("odd")).display());
    assert!(again.out.lines().any(|line| line.starts_with(&notice)) && !again.out.contains("[클론] "), "{}", again.out);
    assert_same_tree(&home.snapshot(), &before, "다리 뒤 update --finish");
    assert_eq!(status(&home), "");

    // 다리 뒤 옮긴 항목의 교차 검토 예약은 count 확인을 지나 세션 예산 거절(종료 4)에서 멈춘다 — 하네스를 부르지 않는다. 대여 기록의 슬롯은
    // git 작업 폴더여야 한다.
    crate::common::git(&home.tmp, &home.path("work/app_1"), &["init", "-q"]);
    let conf = home.read(CONF_REL);
    write(&home.path(CONF_REL), format!("{conf}{REVIEWER_CONF}additional_reviewer.session_budget=0\n").as_bytes());
    let claude = home.read("CLAUDE.md");
    write(&home.path("CLAUDE.md"), format!("{claude}\n검토할 줄\n").as_bytes());
    let target = home.path("CLAUDE.md").display().to_string();
    let review = home.pm(&["additional-reviewer", "--review-ticket", "T-0002", "--paths", &target]);
    assert_eq!(review.code, 4, "{}\n{}", review.out, review.err);
    assert!(review.err.contains("오류: 세션 호출 예산 소진") && !review.err.contains("[엔진 오류]"), "{}", review.err);
}

/// T22: 옛 단일 `wiki/log.md` 를 머리 + 원문 바이트로 archive 에 옮기고 current·`.gitkeep` 을 만든다. log.md 에 커밋 안 된 변경이 있으면 R2
/// 거절이고 홈 그대로, 내용이 다른 archive 가 이미 있으면 엔진 오류로 멈추고 log.md 와 archive 를 그대로 둔다.
#[test]
fn old_single_log_is_split() {
    const ORIGINAL: &[u8] = b"# old log\r\n\r\n## [2026-01-01] handoff | PM 1\xec\xb0\xa8\r\nend";
    let home = v111_home("brec-log");
    write(&home.path(OLD_LOG), ORIGINAL);
    home.commit();
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains(&format!("  [옮김] {OLD_LOG} → {ARCHIVE}\n")) && run.out.contains(&format!("  [만듦] {LOG}\n")), "{}", run.out);
    assert!(!home.path(OLD_LOG).exists());
    let archive = std::fs::read(home.path(ARCHIVE)).unwrap();
    assert!(archive.ends_with(ORIGINAL) && archive.len() > ORIGINAL.len());
    assert_eq!(std::fs::read(home.path(ARCHIVE_KEEP)).unwrap(), b"");
    assert!(!home.read(LOG).lines().any(|line| line.starts_with("## [")), "{}", home.read(LOG));

    let dirty = v111_home("brec-log-dirty");
    write(&dirty.path(OLD_LOG), ORIGINAL);
    dirty.commit();
    write(&dirty.path(OLD_LOG), b"# old log\nuncommitted\n");
    let before = dirty.snapshot();
    let run = dirty.pm(&["update"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.err.starts_with("[중단] 다리가 바꿀 파일에 커밋 안 된 변경이 있다(1개).") && run.err.contains(&format!("  - {OLD_LOG}")), "{}", run.err);
    assert_same_tree(&dirty.snapshot(), &before, "거절에서 홈을 바꿨다");

    let differ = v111_home("brec-log-differ");
    write(&differ.path(OLD_LOG), ORIGINAL);
    write(&differ.path(ARCHIVE), b"# someone else\n");
    differ.commit();
    let run = differ.pm(&["update"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.err.contains("[엔진 오류]") && run.err.contains("내용이 달라 덮지 않는다"), "{}", run.err);
    assert_eq!(std::fs::read(differ.path(OLD_LOG)).unwrap(), ORIGINAL);
    assert_eq!(differ.read(ARCHIVE), "# someone else\n");
}

/// T23: 판 고정이 끝난 홈을 받은 다른 PC — 읽기 명령(`pm board list`)은 옛 꼴 기록을 바꾸지 않고, `pm update --finish` 는 다리 없이 클론
/// 단계를 돌아 기록을 고친다.
#[test]
fn other_pc_bridge_runs_only_the_clone_stage() {
    let (pc1, pc2) = pulled_pc2("brec-pc");
    write(&pc2.path(LEASES), br#"{"leases": [{"slot": "work/app_1", "repo": "app", "branch": "x", "state": "idle"}], "tasks": []}"#);
    write(&pc2.path(DELEGATE), format!("{}\n", old_delegate_row(&pc2, "T-0005")).as_bytes());
    let before = pc2.snapshot();
    let read = pc2.pm(&["board", "list"]);
    assert_eq!(read.code, 0, "{}\n{}", read.out, read.err);
    assert_same_tree(&pc2.snapshot(), &before, "읽기 명령");
    let run = pc2.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(!run.out.contains("다리: v1.11 홈을") && !run.out.contains("✓ 다리 끝"), "{}", run.out);
    assert_in_order(
        &run.out,
        &[
            "  [클론] local.conf ".to_string(),
            "  [클론] 대여 기록 옛 칸 지움: 대여 1행, task 0행 (백업: ".to_string(),
            "  [클론] 위임 기록 옛 행 1개에 묶음 칸 채움 (백업: ".to_string(),
            "  [클론] 끝나지 않은 옛 위임 닫음: T-0005 architect 1 — 사본 ".to_string(),
        ],
    );
    assert!(rows(&json(&pc2, LEASES), "leases")[0].get("branch").is_none());
    assert!(pc2.read(DELEGATE).contains(r#""cluster":"C-T-0005""#));
    drop(pc1);
}

/// v2 새 꼴 기록 전부.
fn put_new_records(home: &UpdateHome) {
    write(&home.path(LEASES), br#"{"leases": [{"slot": "work/app_1", "repo": "app", "session": "", "started": "t", "state": "idle"}], "tasks": [{"name": "main", "prefix": null, "started": "t", "closed_session": 2}]}"#);
    write(&home.path(&state_rel("main")), STATE_HEAD.as_bytes());
    write(&home.path(TODO), "{\n  \"next_id\": 2,\n  \"todos\": [{\"id\": 1, \"text\": \"t\", \"created\": \"2026-12-01T00:00:00+00:00\"}]\n}\n".as_bytes());
    let row = old_delegate_row(home, "T-0001").replace(r#""collected_at":null"#, r#""cluster":"C-T-0001","collected_at":"2026-01-02T00:00:00+00:00""#);
    write(&home.path(DELEGATE), format!("{row}\n").as_bytes());
    write(&home.path(REVIEW), br#"{"T-0001": {"count": 1, "sequence": 1, "records": [{"id": "a", "number": 1, "sequence": 1}]}}"#);
    write(&home.path(OBSERVATIONS), b"{\"event\": \"x\"}\n{broken\n");
}

/// T24: v2 로 설치한 홈은 새 꼴 기록이 있어도 `pm update --finish` 의 클론 단계가 바꿀 것이 없다 — 클론 줄 없음, `.local` 기록 바이트 그대로
/// (하네스 설정 반영 기록은 맞추기가 쓰는 것이라 뺀다).
#[test]
fn v2_home_with_new_records_is_untouched() {
    let home = UpdateHome::new("brec-v2", CONF);
    put_new_records(&home);
    let records = || home.snapshot().into_iter().filter(|(rel, _)| rel.starts_with(".project_manager/.local/") && !rel.ends_with(".lock") && rel != pm_infra::ctx_budget::CTX_BUDGET_RELPATH).collect::<Vec<_>>();
    let before = records();
    let run = home.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(!run.out.contains("[클론]") && !run.out.contains("다리"), "{}", run.out);
    assert_same_tree(&records(), &before, "v2 홈의 기록");
}

/// T25: 다리 뒤 다시 생긴 옛 꼴 — 묶음 칸 없는 위임 행은 경고와 함께 빼고 0, 등록 시각이 빈 할 일은 엔진 오류 1, 리뷰 기록의 `acked_through` 는
/// 엔진 오류 1.
#[test]
fn old_shapes_after_the_bridge_end_in_warnings_or_engine_errors() {
    let home = UpdateHome::new("brec-after", &format!("{CONF}identity.user=me\n{REVIEWER_CONF}"));
    put_new_records(&home);
    let delegate = home.read(DELEGATE);
    write(&home.path(DELEGATE), format!("{delegate}{}\n", old_delegate_row(&home, "T-0009")).as_bytes());
    let copies = home.pm(&["delegate", "ticket", "copies"]);
    assert_eq!(copies.code, 0, "{}\n{}", copies.out, copies.err);
    assert!(!copies.out.contains("T-0009"), "{}", copies.out);
    assert_eq!(copies.err.lines().count(), 1, "{}", copies.err);

    write(&home.path(TODO), br#"{"next_id": 2, "todos": [{"id": 1, "text": "a", "created": ""}]}"#);
    let todo = home.pm(&["config", "task", "todo", "list", "main"]);
    assert_eq!(todo.code, 1, "{}\n{}", todo.out, todo.err);
    assert!(todo.err.contains("[엔진 오류]"), "{}", todo.err);

    write(&home.path(REVIEW), br#"{"T-0001": {"acked_through": 1, "count": 0, "records": []}}"#);
    let claude = home.read("CLAUDE.md");
    write(&home.path("CLAUDE.md"), format!("{claude}\n검토할 줄\n").as_bytes());
    let review = home.pm(&["additional-reviewer", "--review-ticket", "T-0001"]);
    assert_eq!(review.code, 1, "{}\n{}", review.out, review.err);
    assert!(review.err.contains("[엔진 오류] 값 오류: 리뷰 라운드 기록에 옛 형식이 남아 있다: ") && review.err.contains("폐지 칸 `acked_through`"), "{}", review.err);
}

/// T26: 구표기 키(`delegate_enabled`)가 든 local.conf — `pm board list --mine` 은 멈추지 않고, lint 는 모르는 키 줄을 내고, 현황 JSON 은
/// `conf.legacy` 없이 `conf.unknown` 에 그 키를 싣는다. 클론 단계는 그 키를 옮긴다.
#[test]
fn legacy_conf_key_is_an_unknown_key() {
    let home = UpdateHome::new("brec-conf", &format!("{CONF}identity.user=me\ndelegate_enabled=true\n"));
    let mine = home.pm(&["board", "list", "--mine"]);
    assert_eq!(mine.code, 0, "{}\n{}", mine.out, mine.err);
    let lint = home.pm(&["board", "lint"]);
    assert!(lint.out.contains("delegate_enabled") || lint.err.contains("delegate_enabled"), "{}\n{}", lint.out, lint.err);
    let status = home.pm(&["config", "status", "--json"]);
    assert_eq!(status.code, 0, "{}", status.err);
    let document = loads(&status.out).unwrap();
    let conf = document.get("conf").unwrap();
    assert!(conf.get("legacy").is_none());
    assert!(rows(conf, "unknown").contains(&JValue::Str("delegate_enabled".into())), "{}", status.out);
    let run = home.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("  [클론] local.conf "), "{}", run.out);
    let text = home.read(CONF_REL);
    assert!(!text.contains("delegate_enabled") && text.contains("delegate.enabled=true"), "{text}");
}

// ── 1.11 의 초안과 올리지 않은 board 변경 ──

const BOARD: &str = ".project_manager/board";
const TICKETS: &str = ".project_manager/board/tickets";
/// 1.11 이 board `.gitignore` 에 넣던 글.
const OLD_IGNORE: &str = "# tickets/.drafts/ = 미충전 draft 티켓 — 설계상 board-git 미커밋(promote 가 open/ 으로 옮긴다).\n# 선언하지 않으면 draft 가 untracked 로 남아 dirty-tree 관측이 매번 남은 미커밋 변경으로 오탐한다.\ntickets/.drafts/\n";

fn ticket(id: &str, status: &str) -> String {
    format!("---\nid: {id}\ntitle: t\nstatus: {status}\n---\n\n본문\n")
}

/// board 를 따로 둔 1.11 홈. board 는 원격 `board.git` 의 clone 이고 초안 하나(무시됨), 커밋하지 않은 변경, 올리지 않은 커밋이 있다.
fn v111_board_home(tag: &str) -> UpdateHome {
    let home = v111_home(tag);
    let (remote, board) = (home.tmp.0.join("board.git"), home.path(BOARD));
    bare_remote(&home.tmp, &remote);
    write(&home.path(".gitignore"), format!("{}/{BOARD}/\n", home.read(".gitignore")).as_bytes());
    home.commit();
    git(&home.tmp, &home.home, &["clone", "-q", remote.to_str().unwrap(), BOARD]);
    write(&board.join(".gitignore"), format!("*.bak\n{OLD_IGNORE}").as_bytes());
    write(&board.join("tickets/open/T-0001-a.md"), ticket("T-0001", "open").as_bytes());
    git(&home.tmp, &board, &["add", "-A"]);
    git(&home.tmp, &board, &["commit", "-q", "-m", "seed"]);
    git(&home.tmp, &board, &["push", "-q", "-u", "origin", "HEAD:main"]);
    write(&board.join("tickets/open/T-0002-b.md"), ticket("T-0002", "open").as_bytes());
    git(&home.tmp, &board, &["add", "-A"]);
    git(&home.tmp, &board, &["commit", "-q", "-m", "new T-0002"]);
    write(&board.join("tickets/open/T-0001-a.md"), format!("{}고친 줄\n", ticket("T-0001", "open")).as_bytes());
    write(&board.join("tickets/.drafts/T-0003-c.md"), ticket("T-0003", "draft").as_bytes());
    home
}

/// 이전은 맞춘 판 기록을 쓰기 전에 초안을 `draft/` 로 옮기고, 커밋하지 않은 변경과 올리지 않은 커밋까지 원격에 올린다. 옛 폴더와 1.11 이 넣은
/// 무시 줄은 없어지고 사용자가 넣은 무시 줄은 남는다.
#[test]
fn bridge_shares_drafts_and_held_changes() {
    let home = v111_board_home("brec-share");
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let remote = home.tmp.0.join("board.git");
    let on_remote = |rel: &str| git(&home.tmp, &remote, &["show", &format!("main:{rel}")]);
    assert_eq!(on_remote("tickets/draft/T-0003-c.md"), ticket("T-0003", "draft"));
    assert_eq!(on_remote("tickets/open/T-0002-b.md"), ticket("T-0002", "open"));
    assert!(on_remote("tickets/open/T-0001-a.md").ends_with("고친 줄\n"));
    assert_eq!(on_remote(".gitignore"), "*.bak\n");
    assert!(home.path(&format!("{TICKETS}/draft/T-0003-c.md")).is_file() && !home.path(&format!("{TICKETS}/.drafts")).exists());
    // 다리가 새로 깐 양식만 남는다. 다음 `pm update` 가 올린다.
    assert_eq!(git(&home.tmp, &home.path(BOARD), &["status", "--porcelain"]), "?? tickets/_template.md\n");
    assert_in_order(&run.out, &["  [board] 초안을 draft/ 로 옮겼다: T-0003-c.md".to_string(), "  [board] 올리지 않은 변경 1개를 올렸다".to_string(), "✓ 다리 끝: ".to_string()]);
}

/// 초안을 올리는 동안 그 옛 파일에 저장한 글은 새 자리에 남는다(push 훅이 편집기다).
#[cfg(unix)]
#[test]
fn text_saved_in_an_old_draft_during_the_push_stays() {
    let home = v111_board_home("brec-late");
    let old = home.path(&format!("{TICKETS}/.drafts/T-0003-c.md"));
    crate::common::fake_exec::write_executable(&home.path(&format!("{BOARD}/.git/hooks/pre-push")), &format!("#!/bin/sh\necho 나중 줄 >> '{}'\n", old.display()));
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(home.read(&format!("{TICKETS}/draft/T-0003-c.md")), format!("{}나중 줄\n", ticket("T-0003", "draft")));
    assert!(!old.exists());
}

/// 엔진이 board 에 까는 양식은 board 의 원격으로, 나머지는 PM 홈의 원격으로 올라간다.
#[test]
fn update_pushes_board_files_to_the_board_remote() {
    let home = v111_board_home("brec-board-file");
    assert_eq!(home.pm(&["update"]).code, 0);
    let run = home.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let shipped = home.read(&format!("{TICKETS}/_template.md"));
    assert_eq!(git(&home.tmp, &home.tmp.0.join("board.git"), &["show", "main:tickets/_template.md"]), shipped);
    assert_eq!(git(&home.tmp, &home.path(BOARD), &["status", "--porcelain"]), "");
}

/// 번호가 겹치는 초안이나 닿지 못하는 원격이면 맞춘 판 기록을 쓰기 전에 멈추고 아무것도 바뀌지 않는다. 고친 뒤 같은 명령이 끝낸다.
#[test]
fn bridge_stops_before_the_pin_when_it_cannot_share() {
    let home = v111_board_home("brec-stop");
    let (old, remote) = (home.path(&format!("{TICKETS}/.drafts/T-0003-c.md")), home.tmp.0.join("board.git"));
    let clash = home.path(&format!("{TICKETS}/open/T-0003-other.md"));
    write(&clash, ticket("T-0003", "open").as_bytes());
    let state = || (home.path(PIN).exists(), old.is_file(), git(&home.tmp, &home.path(BOARD), &["status", "--porcelain"]), git(&home.tmp, &remote, &["rev-parse", "main"]));
    let before = state();
    assert!(!before.0 && before.1);
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(run.err.contains("[중단] 옛 초안과 번호가 같은 티켓이 있다: ") && run.err.contains("T-0003-other.md"), "{}", run.err);
    assert_eq!(state(), before);

    std::fs::remove_file(&clash).unwrap();
    let (before, away) = (state(), home.tmp.0.join("away.git"));
    std::fs::rename(&remote, &away).unwrap();
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 1, "{}\n{}", run.out, run.err);
    assert!(run.err.contains("원격에 닿지 못했다. 바뀐 것은 없다"), "{}", run.err);
    std::fs::rename(&away, &remote).unwrap();
    assert_eq!(state(), before);

    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(home.path(PIN).is_file() && !old.exists());
}

/// 올린 뒤 옛 파일을 지우기 전에 끊겼으면 내용이 같은 옛 파일만 지운다. 올릴 것이 없으면 원격에 가지 않는다(없는 원격이어도 끝난다).
#[test]
fn bridge_with_nothing_to_share_stays_offline() {
    let home = v111_board_home("brec-offline");
    let board = home.path(BOARD);
    write(&board.join("tickets/draft/T-0003-c.md"), ticket("T-0003", "draft").as_bytes());
    git(&home.tmp, &board, &["add", "-A"]);
    git(&home.tmp, &board, &["commit", "-q", "-m", "landed"]);
    git(&home.tmp, &board, &["push", "-q", "origin", "HEAD:main"]);
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(!board.join("tickets/.drafts").exists() && board.join("tickets/draft/T-0003-c.md").is_file());

    let quiet = v111_board_home("brec-quiet");
    let board = quiet.path(BOARD);
    std::fs::remove_dir_all(board.join("tickets/.drafts")).unwrap();
    git(&quiet.tmp, &board, &["commit", "-q", "-am", "held"]);
    git(&quiet.tmp, &board, &["push", "-q", "origin", "HEAD:main"]);
    std::fs::rename(quiet.tmp.0.join("board.git"), quiet.tmp.0.join("away.git")).unwrap();
    let run = quiet.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(!run.out.contains("[board]"), "{}", run.out);
}

/// board 를 떼지 않은 홈은 기록 자리만 커밋한다. 사용자의 다른 파일은 그대로 둔다.
#[test]
fn bridge_of_an_inline_home_commits_only_the_records() {
    let home = v111_home("brec-inline");
    let tickets = ".project_manager/wiki/tickets";
    write(&home.path(&format!("{tickets}/open/T-0001-a.md")), ticket("T-0001", "open").as_bytes());
    write(&home.path(&format!("{tickets}/.drafts/T-0002-b.md")), ticket("T-0002", "draft").as_bytes());
    write(&home.path("mine.txt"), b"mine\n");
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(
        git(&home.tmp, &home.home, &["show", "--name-only", "--format=%s", "HEAD"]),
        format!("1.x 기록 올리기\n\n{tickets}/draft/T-0002-b.md\n{tickets}/open/T-0001-a.md\n")
    );
    assert!(status(&home).contains("?? mine.txt") && !home.path(&format!("{tickets}/.drafts")).exists());
}

/// 다른 PC 의 초안은 그 PC 의 `pm update --finish` 가 옮긴다. 두 번째 실행은 옮길 것이 없다.
#[test]
fn another_pc_shares_its_own_drafts() {
    let (_pc1, pc2) = pulled_pc2("brec-pc2-draft");
    let draft = ".project_manager/wiki/tickets/.drafts/T-0044-x.md";
    write(&pc2.path(draft), ticket("T-0044", "draft").as_bytes());
    let run = pc2.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(run.out.contains("  [board] 초안을 draft/ 로 옮겼다: T-0044-x.md"), "{}", run.out);
    assert!(!pc2.path(draft).exists() && pc2.path(".project_manager/wiki/tickets/draft/T-0044-x.md").is_file());
    let again = pc2.pm(&["update", "--finish"]);
    assert!(again.code == 0 && !again.out.contains("[board]"), "{}", again.out);
}
