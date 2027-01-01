//! 다리 본체 2(R9-03, N4) — 기록 항목(B22·B26·B33)과 옛 log 나누기(B15)를 실행 파일 `pm` 으로 본다. v1.11.0 고정 홈(`fixtures/bridge_v111`)에
//! 옛 꼴 기록을 시험 글로 두고 v1 홈 `pm update`(다리) 전후 파일·출력 줄 차례와 다리 끝 홈의 `pm update --finish` 를 보고(T21), log 나누기와
//! 거절(T22), 다른 PC 의 클론 단계(T23), v2 새 홈(T24), 다리 뒤 옛 꼴이 엔진 오류나 건너뜀으로 끝나는 자리(T25), 구표기 키를 모르는 키로 읽는
//! 명령(T26)을 본다. 하네스는 PATH 에 두지 않는다.

use crate::bridge::{assert_same_tree, backup, pulled_pc2, status, v111_home};
use crate::common::saved::Stage;
use crate::common::{bare_remote, git, Tmp};
use crate::common::update_home::{write, UpdateHome, CONF};
use pm_pycompat::pyjson::{loads, JValue};

const LEASES: &str = ".project_manager/.local/worktree-leases.json";
const PIN: &str = ".project_manager/engine.pin";
const LOG: &str = ".project_manager/wiki/log/current.md";
const OLD_LOG: &str = ".project_manager/wiki/log.md";
const ARCHIVE: &str = ".project_manager/wiki/log/archive/0000-legacy.md";
const ARCHIVE_KEEP: &str = ".project_manager/wiki/log/archive/.gitkeep";
const REGRESSION: &str = ".project_manager/.local/regression.json";
const TODO: &str = ".project_manager/.local/tasks/main/todo.json";
const STATE_HEAD: &str = "2026-12-01\n## 세션 식별 (현재까지 사용된 이름)\n최근 N 차 (sliding window, 기본 3 차):\n  - (아직 완료된 task 세션 없음)\n";
const CONF_REL: &str = ".project_manager/local.conf";

fn state_rel(task: &str) -> String {
    format!(".project_manager/.local/tasks/{task}/pm_state.md")
}

/// 옛 꼴 기록 전부(clone 마다 있는 자리라 추적 안 됨). log 는 커밋한다.
fn put_old_records(home: &UpdateHome) {
    write(&home.path(LOG), "# log\n\n## [2026-12-01] handoff | PM 4차 (task:main) → 다음\n".as_bytes());
    write(
        &home.path(LEASES),
        br#"{"leases": [{"slot": "work/app_1", "repo": "app", "branch": "x", "pid": 1, "session": "", "started": "t", "state": "idle"}], "tasks": [{"name": "main", "prefix": null, "session": "", "started": "t", "open": false, "pid": 2, "todos": []}, {"name": "side", "prefix": null, "started": "t"}, {"name": "odd", "prefix": null, "started": "t"}]}"#,
    );
    write(&home.path(&state_rel("main")), STATE_HEAD.as_bytes());
    write(&home.path(&state_rel("odd")), "# 세션 식별 절 없음\n".as_bytes());
    write(&home.path(REGRESSION), b"{broken");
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
/// 않는다.
#[test]
fn old_records_become_new_shapes_and_second_run_is_quiet() {
    let home = v111_home("brec-full");
    put_old_records(&home);
    home.commit();
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_in_order(
        &run.out,
        &[
            "  [클론] local.conf ".to_string(),
            "  [클론] 대여 기록 옛 칸 지움: 대여 1행, task 1행 (백업: ".to_string(),
            "  [클론] 옛 시험 기록 지움: regression.json (백업: ".to_string(),
            "  [클론] 할 일 등록 시각 채움: main #1 ('' → ".to_string(),
            "✓ 다리 끝: ".to_string(),
        ],
    );
    // 대여 기록: 옛 칸 없음.
    let leases = json(&home, LEASES);
    assert!(rows(&leases, "leases")[0].get("branch").is_none() && rows(&leases, "leases")[0].get("pid").is_none());
    let JValue::Obj(main) = &rows(&leases, "tasks")[0] else { panic!() };
    assert_eq!(main.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(), ["name", "prefix", "started"]);
    // 상태 문서는 백업 자리로 옮긴다.
    for (task, text) in [("odd", "# 세션 식별 절 없음\n"), ("main", STATE_HEAD)] {
        assert!(!home.path(&state_rel(task)).exists(), "{task}");
        assert_eq!(std::fs::read_to_string(backup(&home, &state_rel(task))).unwrap(), text);
    }
    assert!(!home.path(&state_rel("side")).exists());
    assert!(!home.path(REGRESSION).exists() && backup(&home, REGRESSION).is_file());
    let todo = json(&home, TODO);
    let created = rows(&todo, "todos")[0].get("created").and_then(JValue::as_str).unwrap().to_string();
    assert!(created.ends_with("+00:00") && created.len() == 25, "{created}");

    home.commit();
    let before = home.snapshot();
    let again = home.pm(&["update", "--finish"]);
    assert_eq!(again.code, 0, "{}", again.err);
    assert!(!again.out.contains("[클론] ") && !again.out.contains("pm_state"), "{}", again.out);
    assert_same_tree(&home.snapshot(), &before, "다리 뒤 update --finish");
    assert_eq!(status(&home), "");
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
    let before = pc2.snapshot();
    let read = pc2.pm(&["board", "list"]);
    assert_eq!(read.code, 0, "{}\n{}", read.out, read.err);
    assert_same_tree(&pc2.snapshot(), &before, "읽기 명령");
    let run = pc2.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(!run.out.contains("다리: v1.11 홈을") && run.out.contains("✓ 다리 끝") && !run.out.contains("커밋했다"), "{}", run.out);
    assert_in_order(
        &run.out,
        &[
            "  [클론] local.conf ".to_string(),
            "  [클론] 대여 기록 옛 칸 지움: 대여 1행, task 0행 (백업: ".to_string(),
        ],
    );
    assert!(rows(&json(&pc2, LEASES), "leases")[0].get("branch").is_none());
    drop(pc1);
}

/// v2 새 꼴 기록 전부.
fn put_new_records(home: &UpdateHome) {
    write(&home.path(LEASES), br#"{"leases": [{"slot": "work/app_1", "repo": "app", "session": "", "started": "t", "state": "idle"}], "tasks": [{"name": "main", "prefix": null, "started": "t", "closed_session": 2}]}"#);
    write(&home.path(&state_rel("main")), STATE_HEAD.as_bytes());
    write(&home.path(TODO), "{\n  \"next_id\": 2,\n  \"todos\": [{\"id\": 1, \"text\": \"t\", \"created\": \"2026-12-01T00:00:00+00:00\"}]\n}\n".as_bytes());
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

/// T25: 다리 뒤 다시 생긴 옛 꼴 — 등록 시각이 빈 할 일은 엔진 오류 1.
#[test]
fn old_todo_after_the_bridge_ends_in_an_engine_error() {
    let home = UpdateHome::new("brec-after", &format!("{CONF}identity.user=me\n"));
    put_new_records(&home);
    write(&home.path(TODO), br#"{"next_id": 2, "todos": [{"id": 1, "text": "a", "created": ""}]}"#);
    let todo = home.pm(&["config", "task", "todo", "list", "main"]);
    assert_eq!(todo.code, 1, "{}\n{}", todo.out, todo.err);
    assert!(todo.err.contains("[엔진 오류]"), "{}", todo.err);
}

/// T26: 구표기 키(`delegate_enabled`)가 든 local.conf — `pm board list --mine` 은 멈추지 않고, lint 는 모르는 키 줄을 내고, 현황 JSON 은
/// `conf.legacy` 없이 `conf.unknown` 에 그 키를 싣는다. 클론 단계는 이제 없는 기능의 그 키를 지운다.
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
    assert!(!text.contains("delegate_enabled") && !text.contains("delegate.enabled"), "{text}");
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
    // 열린 티켓에는 난이도 칸을 함께 채운다.
    let ready = |id: &str, status: &str| ticket(id, status).replace("\n---\n\n", "\ntier: normal\n---\n\n");
    assert_eq!(on_remote("tickets/draft/T-0003-c.md"), ready("T-0003", "draft"));
    assert_eq!(on_remote("tickets/open/T-0002-b.md"), ready("T-0002", "open"));
    assert_eq!(on_remote("tickets/open/T-0001-a.md"), format!("{}고친 줄\n", ready("T-0001", "open")));
    assert_eq!(on_remote(".gitignore"), "*.bak\n");
    assert!(home.path(&format!("{TICKETS}/draft/T-0003-c.md")).is_file() && !home.path(&format!("{TICKETS}/.drafts")).exists());
    assert_eq!(git(&home.tmp, &home.path(BOARD), &["status", "--porcelain"]), "");
    assert_eq!(on_remote("tickets/_template.md"), home.read(&format!("{TICKETS}/_template.md")));
    assert_in_order(&run.out, &["  [board] 초안을 draft/ 로 옮겼다: T-0003-c.md".to_string(), "  [board] 올리지 않은 변경 1개를 올렸다".to_string(), "✓ 다리 끝: ".to_string()]);
}

/// 초안을 올리는 동안 그 옛 파일에 저장한 글은 새 자리에 남는다(push 훅이 편집기다).
#[cfg(unix)]
#[test]
fn text_saved_in_an_old_draft_during_the_push_stays() {
    let home = v111_board_home("brec-late");
    let old = home.path(&format!("{TICKETS}/.drafts/T-0003-c.md"));
    crate::common::fake_exec::write_executable(&home.path(&format!("{BOARD}/.git/hooks/pre-push")), &format!("#!/bin/sh\n[ ! -f '{0}' ] || echo 나중 줄 >> '{0}'\n", old.display()));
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

/// 올린 뒤 옛 파일을 지우기 전에 끊겼으면 내용이 같은 옛 파일만 지운다. 올릴 것이 없어도 board 를 먼저 받으므로, 원격에 닿지 못하면 아무것도 바꾸지 않고 멈춘다.
#[test]
fn the_board_is_received_even_with_nothing_to_share() {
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
    // 끝난 티켓은 고칠 것이 없다.
    std::fs::create_dir_all(board.join("tickets/done")).unwrap();
    for name in ["T-0001-a.md", "T-0002-b.md"] {
        std::fs::rename(board.join("tickets/open").join(name), board.join("tickets/done").join(name)).unwrap();
    }
    git(&quiet.tmp, &board, &["add", "-A"]);
    git(&quiet.tmp, &board, &["commit", "-q", "-m", "held"]);
    git(&quiet.tmp, &board, &["push", "-q", "origin", "HEAD:main"]);
    std::fs::rename(quiet.tmp.0.join("board.git"), quiet.tmp.0.join("away.git")).unwrap();
    // 원격에 묻고 남는 것은 잠금과 git 의 받은 기록뿐이다.
    let tree = || quiet.snapshot().into_iter().filter(|(rel, _)| !rel.ends_with("board-git.lock") && !rel.ends_with("FETCH_HEAD")).collect::<Vec<_>>();
    let before = tree();
    let run = quiet.pm(&["update"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.err.contains("원격에 닿지 못했다. 바뀐 것은 없다") && run.err.ends_with("다시 돌리기: pm update\n"), "{}", run.err);
    assert_same_tree(&tree(), &before, "받지 못함");
    std::fs::rename(quiet.tmp.0.join("away.git"), quiet.tmp.0.join("board.git")).unwrap();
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
        git(&home.tmp, &home.home, &["show", "--name-only", "--format=%s", "HEAD^"]),
        format!("1.x 기록 올리기\n\n{tickets}/draft/T-0002-b.md\n{tickets}/open/T-0001-a.md\n")
    );
    assert!(git(&home.tmp, &home.home, &["show", "-s", "--format=%s", "HEAD"]).ends_with(": 1.x 에서 옮김\n"));
    assert!(status(&home) == "?? mine.txt\n" && !home.path(&format!("{tickets}/.drafts")).exists());
}

const RECORD: &str = ".project_manager/.local/delegate-rounds.jsonl";

pub fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let place = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &place);
        } else {
            std::fs::copy(entry.path(), place).unwrap();
        }
    }
}

fn cluster_record(id: &str, ticket: &str) -> String {
    format!("---\nid: {id}\ntickets:\n- {ticket}\nbase_branch: main\nbranch: null\nstatus: open\n---\n")
}

/// 다른 PC 가 먼저 넘기며 초안 T-0005 와 그 라운드를 올렸고, 이 PC 에도 T-0005 의 초안, 라운드, 묶음 기록, 그것을 가리키는 초안이 있다. 이 PC 의 홈은
/// `split` 이면 board 를 뗀 것이고, 아니면 한 저장소다. `pushed` 이면 이 PC 의 묶음 기록은 1.11 의 `cluster new` 처럼 이미 커밋하고 올렸다. 첫 값이 먼저 넘긴
/// PC, 둘째 값이 이 PC 다.
pub fn same_number_homes(tag: &str, split: bool, cluster: &str, pushed: bool) -> (UpdateHome, UpdateHome) {
    static KINDS: [(bool, &str, bool); 6] = [(true, "C-two", true), (true, "C-two", false), (true, "C-T-0005", true), (true, "C-T-0005", false), (true, "C-first", false), (false, "C-T-0005", true)];
    static STAGES: [Stage<()>; 6] = [const { Stage::new() }; 6];
    let kind = KINDS.iter().position(|kind| *kind == (split, cluster, pushed)).expect("준비를 두지 않은 꼴");
    let tmp = Tmp::new(tag);
    STAGES[kind].copy(&tmp, || {
        let homes = made_same_number_homes(tag, split, cluster, pushed);
        let root = homes.0.tmp.0.clone();
        (homes, root, ())
    });
    let (first, second) = (tmp.0.join("home"), tmp.0.join(SECOND));
    (UpdateHome { tmp, home: first }, UpdateHome { tmp: Tmp::new(&format!("{tag}-two")), home: second })
}

/// 이 PC 의 홈 폴더 이름. 먼저 넘긴 PC 의 시험 폴더 안에 둔다.
const SECOND: &str = "second";

fn made_same_number_homes(tag: &str, split: bool, cluster: &str, pushed: bool) -> (UpdateHome, UpdateHome) {
    let first = if split { v111_board_home(tag) } else { v111_home(tag) };
    let tickets = if split { TICKETS } else { ".project_manager/wiki/tickets" };
    // 시험의 자료에는 1.11 의 훅이 부르는 엔진이 없다.
    std::fs::remove_file(first.path(".git/hooks/pre-push")).unwrap();
    bare_remote(&first.tmp, &first.tmp.0.join("home.git"));
    git(&first.tmp, &first.home, &["remote", "add", "origin", first.tmp.0.join("home.git").to_str().unwrap()]);
    git(&first.tmp, &first.home, &["push", "-q", "-u", "origin", "main"]);
    // 등록된 저장소의 홈은 커밋까지만 한다. 이 시험은 올리는 홈을 본다.
    let areas = first.read(".project_manager/areas.md");
    // 저장소의 주소는 커밋되어 사본에서 고칠 수 없으므로 시험 폴더의 경로를 뺀다. 이전은 이 칸으로 PM 홈 자신의 행인지만 가린다.
    let areas = areas.replace(&format!("file://{}/", first.home.display()), "https://lab.invalid/");
    write(&first.path(".project_manager/areas.md"), areas.lines().filter(|line| !line.starts_with("| pmhome ")).map(|line| format!("{line}\n")).collect::<String>().as_bytes());
    first.commit();
    git(&first.tmp, &first.home, &["push", "-q"]);
    let copy = first.tmp.0.join(SECOND);
    copy_tree(&first.home, &copy);
    let second = UpdateHome { tmp: Tmp::new(&format!("{tag}-two")), home: copy };
    let draft = |line: &str, extra: &str| format!("---\nid: T-0005\ntitle: t\nstatus: draft\n{extra}---\n\n{line}\n");
    let put = |home: &UpdateHome, rel: &str, text: &str| write(&home.path(&format!("{tickets}/{rel}")), text.as_bytes());
    // 제목이 숫자로 끝나 이름만으로는 번호가 갈린다.
    put(&first, ".drafts/T-0005-coupon-2.md", &draft("첫 PC 의 쿠폰", ""));
    put(&first, "rounds/T-0005/01-architect.md", "## 설계 (architect · 2026-12-26)\n\n첫 PC 의 설계\n");
    put(&first, "clusters/C-first.md", &cluster_record("C-first", "T-0005"));
    put(&second, ".drafts/T-0005-refund.md", &draft("둘째 PC 의 환불. T-0005 의 설계를 본다", &format!("cluster: {cluster}\n")));
    put(&second, ".drafts/T-0006-next.md", "---\nid: T-0006\ntitle: t\nstatus: draft\ndepends_on:\n- T-0005\n---\n\n[[T-0005]] 다음이다.\n");
    put(&second, "rounds/T-0005/01-architect.md", "## 설계 (architect · 2026-12-26)\n\n둘째 PC 의 T-0005 설계\n");
    put(&second, &format!("clusters/{cluster}.md"), &cluster_record(cluster, "T-0005"));
    if pushed {
        let board = if split { second.path(BOARD) } else { second.home.clone() };
        let record = second.path(&format!("{tickets}/clusters/{cluster}.md"));
        git(&second.tmp, &board, &["add", record.to_str().unwrap()]);
        git(&second.tmp, &board, &["commit", "-q", "-m", "cluster new"]);
        git(&second.tmp, &board, &["push", "-q", "origin", "HEAD:main"]);
    }
    let run = first.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    (first, second)
}

/// 두 PC 가 같은 번호의 초안을 가졌으면 나중 PC 의 것을 안 쓴 번호로 바꿔 잇는다. 라운드, 묶음 기록, 그것을 가리키는 글도 함께 바뀌고 두 PC 의 글이 모두 남는다.
#[test]
fn a_draft_number_used_by_another_pc_moves() {
    for (tag, split, cluster, pushed, args) in [
        ("brec-num-split", true, "C-two", true, &["update"][..]),
        ("brec-num-inline", false, "C-T-0005", true, &["update"]),
        ("brec-num-finish", true, "C-two", true, &["update", "--finish"]),
        ("brec-num-unsent", true, "C-T-0005", false, &["update"]),
    ] {
        let (first, second) = same_number_homes(tag, split, cluster, pushed);
        if args.len() > 1 {
            git(&second.tmp, &second.home, &["pull", "-q", "--ff-only"]);
        }
        let tickets = if split { TICKETS } else { ".project_manager/wiki/tickets" };
        let run = second.pm(args);
        assert_eq!(run.code, 0, "{tag}\n{}\n{}", run.out, run.err);
        assert!(run.out.contains("  [board] 초안의 번호를 바꿨다: T-0005 → T-0007. 다른 PC 가 T-0005 를 쓴다(T-0005-coupon-2.md) (백업: "), "{}", run.out);
        let texts = run.out.lines().find(|line| line.starts_with("  [board] 그 번호를 함께 바꾼 글: ")).unwrap_or_else(|| panic!("{}", run.out));
        for name in ["rounds/T-0007/01-architect.md", ".drafts/T-0006-next.md", if cluster == "C-two" { "clusters/C-two.md" } else { "clusters/C-T-0007.md" }] {
            assert!(texts.contains(name), "{texts}");
        }
        assert!(!run.out.contains("정할 수 없어"), "{}", run.out);
        let (repo, folder) = if split { ("board.git", "tickets") } else { ("home.git", tickets) };
        let remote = |rel: &str| git(&first.tmp, &first.tmp.0.join(repo), &["show", &format!("main:{folder}/{rel}")]);
        assert!(remote("draft/T-0005-coupon-2.md").contains("첫 PC 의 쿠폰") && remote("rounds/T-0005/01-architect.md").contains("첫 PC 의 설계"));
        let moved = remote("draft/T-0007-refund.md");
        let moved_cluster = if cluster == "C-two" { "C-two" } else { "C-T-0007" };
        assert!(moved.contains("id: T-0007\n") && moved.contains("둘째 PC 의 환불. T-0007 의 설계를 본다") && moved.contains(&format!("cluster: {moved_cluster}\n")), "{moved}");
        assert!(remote("rounds/T-0007/01-architect.md").contains("둘째 PC 의 T-0007 설계"));
        let next = remote("draft/T-0006-next.md");
        assert!(next.contains("- T-0007\n") && next.contains("[[T-0007]]"), "{next}");
        assert!(remote("clusters/C-first.md").contains("- T-0005\n") && remote(&format!("clusters/{moved_cluster}.md")).contains("- T-0007\n"));
        assert!(!second.path(&format!("{tickets}/.drafts")).exists() && (cluster == "C-two" || !second.path(&format!("{tickets}/clusters/{cluster}.md")).exists()));
        let board = if split { second.path(BOARD) } else { second.home.clone() };
        assert_eq!(git(&second.tmp, &board, &["status", "--porcelain"]), "", "{tag}");
        let again = second.pm(&["update", "--finish"]);
        assert!(again.code == 0 && !again.out.contains("[board]"), "{}\n{}", again.out, again.err);
    }
}

/// 번호를 바꾸다 어디에서 끊겼어도(라운드만, 새 묶음 기록을 쓰고 옛 것을 지우기 전, 묶음 기록까지) 초안은 옛 번호이므로 같은 번호로 이어 한다. 묶음 기록은 이미 올린 것이다.
#[test]
fn a_stopped_renumbering_goes_on_with_the_same_number() {
    for (tag, cluster, moved, record, both) in [("brec-num-cut1", "C-two", "C-two", false, false), ("brec-num-cut2", "C-T-0005", "C-T-0007", true, true), ("brec-num-cut3", "C-T-0005", "C-T-0007", true, false), ("brec-num-cut4", "C-two", "C-two", true, false)] {
        let (first, second) = same_number_homes(tag, true, cluster, true);
        let rounds = |id: &str| second.path(&format!("{TICKETS}/rounds/{id}/01-architect.md"));
        let text = second.read(&format!("{TICKETS}/rounds/T-0005/01-architect.md")).replace("T-0005", "T-0007");
        write(&rounds("T-0007"), text.as_bytes());
        std::fs::remove_file(rounds("T-0005")).unwrap();
        let place = |id: &str| second.path(&format!("{TICKETS}/clusters/{id}.md"));
        if record {
            write(&place(moved), cluster_record(moved, "T-0007").as_bytes());
            if moved != cluster && !both {
                std::fs::remove_file(place(cluster)).unwrap();
            }
        }
        let run = second.pm(&["update"]);
        assert_eq!(run.code, 0, "{tag}\n{}\n{}", run.out, run.err);
        let board = first.tmp.0.join("board.git");
        let remote = |rel: &str| git(&first.tmp, &board, &["show", &format!("main:tickets/{rel}")]);
        assert!(remote("draft/T-0007-refund.md").contains("id: T-0007\n") && remote("rounds/T-0007/01-architect.md").contains("둘째 PC 의 T-0007 설계"));
        assert!(remote(&format!("clusters/{moved}.md")).contains("- T-0007\n") && remote("rounds/T-0005/01-architect.md").contains("첫 PC 의 설계"));
        assert_eq!(git(&first.tmp, &board, &["ls-tree", "--name-only", "main:tickets/clusters"]).lines().filter(|name| *name != "C-first.md" && name.starts_with("C-")).collect::<Vec<_>>(), [format!("{moved}.md")]);
        assert_eq!(git(&second.tmp, &second.path(BOARD), &["status", "--porcelain"]), "", "{tag}");
    }
}

/// 초안의 라운드가 올리지 않은 커밋에 있으면 까닭과 그 커밋을 푸는 명령을 보이고 아무것도 바꾸지 않는다. 그대로 치고 다시 부르면 번호를 바꿔 잇는다. 같은 이름의
/// 묶음도 저마다 만들었으면 고칠 자리를 보인다. 돌려받지 않은 위임이 있으면 옛 번호로 돌려받게 한다.
#[test]
fn a_number_that_cannot_move_says_what_to_do() {
    let tree = |home: &UpdateHome| home.snapshot().into_iter().filter(|(rel, _)| !rel.contains("/.git/") && !rel.starts_with(".git/") && !rel.ends_with(".lock")).collect::<Vec<_>>();
    let stopped = |home: &UpdateHome| {
        let before = tree(home);
        let run = home.pm(&["update"]);
        assert!(run.code == 1 && run.err.ends_with("다시 돌리기: pm update\n"), "{}\n{}", run.out, run.err);
        assert_same_tree(&tree(home), &before, &run.err);
        run.err
    };
    let (first, second) = same_number_homes("brec-num-sent", true, "C-two", true);
    let board = second.path(BOARD);
    git(&second.tmp, &board, &["add", "-A"]);
    git(&second.tmp, &board, &["commit", "-q", "-m", "rounds"]);
    let said = stopped(&second);
    assert!(said.contains("[중단] 이 PC 의 초안 T-0005 와 번호가 같은 티켓을 다른 PC 가 먼저 올렸다") && said.contains("rounds/T-0005/01-architect.md"), "{said}");
    let command = said.split('`').nth(1).unwrap();
    let base = command.rsplit(' ').next().unwrap();
    assert!(command.starts_with("git -C ") && command.contains(" reset --soft "), "{command}");
    git(&second.tmp, &board, &["reset", "--soft", base]);
    let run = second.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(git(&first.tmp, &first.tmp.0.join("board.git"), &["show", "main:tickets/rounds/T-0007/01-architect.md"]).contains("둘째 PC 의 T-0007 설계"));

    let (_first, second) = same_number_homes("brec-num-cluster", true, "C-first", false);
    let said = stopped(&second);
    assert!(said.contains("[중단] 묶음 C-first 를 다른 PC 도 만들었다. ") && said.contains("clusters/C-first.md 의 파일 이름과 `id:`"), "{said}");

    let (_first, second) = same_number_homes("brec-num-held", true, "C-two", true);
    let copy = second.path("copies/C-two/1/T-0005/01-architect.md");
    write(&copy, "설계\n".as_bytes());
    let row = format!("{{\"copy\":{},\"role\":\"architect\",\"ticket\":\"T-0005\",\"collected_at\":null}}\n", pm_pycompat::pyjson::dumps_str(&copy.display().to_string()));
    write(&second.path(RECORD), row.as_bytes());
    let said = stopped(&second);
    assert!(said.contains("[중단] 돌려받지 않은 위임이 1건 있다") && said.contains("  - T-0005 architect: "), "{said}");
}

/// 이 PC 의 초안 T-0005 를 올릴 수 있게 채운다.
fn fill_draft(second: &UpdateHome) {
    let filled = "# T-0005 — 환불\n\n## 목표\n채웠다.\n\n## 인터페이스\n채웠다.\n\n## 결정\n채웠다.\n\n## 완료 조건 (Definition of Done)\n- [ ] 채웠다\n\n## 참고\n- 채웠다\n";
    let head = "id: T-0005\ntitle: 환불\nstatus: draft\ncreated: 2026-12-26\ntouches:\n- none\ndepends_on: []\nestimate: small\ndesign: n/a\ncluster: C-two\n";
    write(&second.path(&format!("{TICKETS}/.drafts/T-0005-refund.md")), format!("---\n{head}---\n\n{filled}").as_bytes());
}

/// task main 이 잡은 제품 폴더. 브랜치는 main 이다.
fn product_slot(home: &UpdateHome) {
    let slot = home.path("work/code_1");
    write(&slot.join("README.md"), b"x\n");
    for args in [&["init", "-q"][..], &["symbolic-ref", "HEAD", "refs/heads/main"], &["add", "-A"], &["commit", "-qm", "seed"]] {
        git(&home.tmp, &slot, args);
    }
    write(&home.path(LEASES), br#"{"leases": [{"slot": "work/code_1", "repo": "code", "session": "main", "state": "leased", "role": "work"}], "tasks": [{"name": "main"}]}"#);
}

/// 먼저 넘긴 PC 의 board 를 커밋하고 올린다.
fn send_board(first: &UpdateHome) {
    let board = first.path(BOARD);
    git(&first.tmp, &board, &["add", "-A"]);
    git(&first.tmp, &board, &["commit", "-q", "-m", "change"]);
    git(&first.tmp, &board, &["push", "-q", "origin", "HEAD:main"]);
}

/// 번호가 바뀐 초안의 묶음은 1.11 이 이미 올린 기록까지 새 번호를 담아, 넘긴 뒤에 검사, 승격, 묶음 종결의 앞 확인이 이어진다. 먼저 넘긴 PC 가 그 기록을 고쳐 두었어도 그렇다.
#[test]
fn a_moved_draft_stays_in_its_cluster() {
    let (first, second) = same_number_homes("brec-num-after", true, "C-two", true);
    fill_draft(&second);
    // 먼저 넘긴 PC 가 이 PC 의 묶음에 브랜치를 적었다. 번호의 바로 다음 줄이라, 따로 고쳐 합치면 겹친다.
    let record = format!("{TICKETS}/clusters/C-two.md");
    write(&first.path(&record), first.read(&record).replace("branch: null\n", "").replace("- T-0005\n", "- T-0005\nbranch: main\n").as_bytes());
    git(&first.tmp, &first.path(BOARD), &["commit", "-q", "-am", "branch"]);
    git(&first.tmp, &first.path(BOARD), &["push", "-q", "origin", "HEAD:main"]);
    let run = second.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let moved = second.read(&record);
    assert!(moved.contains("- T-0007\n") && !moved.contains("T-0005") && moved.contains("branch: main\n"), "{moved}");

    product_slot(&second);
    let lint = second.pm(&["board", "lint"]);
    assert!(!lint.out.contains("T-0007") && !lint.out.contains("C-two"), "{}", lint.out);
    let promote = second.pm(&["board", "promote", "T-0007"]);
    assert_eq!((promote.code, promote.out.as_str()), (0, "promoted T-0007\n"), "{}", promote.err);
    // 종결은 묶음의 티켓을 새 번호로 읽어, 아직 끝나지 않은 티켓이라고 말하는 데까지 간다.
    let finish = second.pm(&["finish", "--cluster", "C-two", "--task", "main", "--why", "x"]);
    assert!(finish.code != 0 && finish.err.contains("T-0007") && !finish.err.contains("T-0005"), "{}\n{}", finish.out, finish.err);
}

/// 먼저 넘긴 PC 가 자기 티켓을 다른 묶음으로 옮기며 이 PC 의 묶음에서 같은 번호를 뺐어도 새 번호가 그 묶음에 든다. 파일이 지워졌으면 되살리고, 닫혔으면 새로 묶는 명령을 보인다.
#[test]
fn a_moved_draft_joins_the_cluster_it_was_taken_from() {
    let record = format!("{TICKETS}/clusters/C-two.md");
    for (tag, pulled) in [("brec-join-taken", false), ("brec-join-pulled", true), ("brec-join-gone", false), ("brec-join-closed", false)] {
        let (first, second) = same_number_homes(tag, true, "C-two", true);
        fill_draft(&second);
        match tag {
            "brec-join-gone" => std::fs::remove_file(first.path(&record)).unwrap(),
            "brec-join-closed" => write(&first.path(&record), first.read(&record).replace("status: open", "status: done").as_bytes()),
            _ => {
                // 그 번호를 담은 기록이 이 PC 의 C-two 뿐이다.
                std::fs::remove_file(first.path(&format!("{TICKETS}/clusters/C-first.md"))).unwrap();
                send_board(&first);
                product_slot(&first);
                let two = first.read(&record);
                let run = first.pm(&["board", "cluster", "new", "next", "--tickets", "T-0005", "--task", "main"]);
                assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
                // 멤버가 없어진 기록은 지워진다. 1.x 가 남긴 빈 기록이 있는 board 로 만든다.
                assert!(!first.path(&record).exists() && two.contains("tickets:\n- T-0005\n"), "{two}");
                write(&first.path(&record), two.replace("tickets:\n- T-0005\n", "tickets: []\n").replace("branch: null", "branch: main").as_bytes());
            }
        }
        send_board(&first);
        if pulled {
            // 라운드가 겹치면 받을 수 없다.
            std::fs::remove_dir_all(second.path(&format!("{TICKETS}/rounds/T-0005"))).unwrap();
            git(&second.tmp, &second.path(BOARD), &["pull", "-q", "--rebase", "--autostash", "origin", "main"]);
        }
        let run = second.pm(&["update"]);
        assert_eq!(run.code, 0, "{tag}\n{}\n{}", run.out, run.err);
        product_slot(&second);
        if tag == "brec-join-closed" {
            let shown = "pm board cluster new <새 이름> --tickets T-0007 --task <task>";
            assert!(run.out.contains(&format!("  [할 일] 열린 묶음 기록 C-two 가 없어 T-0007 가 어느 묶음에도 들지 않았다. 새로 묶는다: `{shown}`")), "{}", run.out);
            assert!(second.read(&record).contains("- T-0005\n") && !second.read(&record).contains("T-0007"));
            let command = shown.replace("<새 이름>", "again").replace("<task>", "main");
            let made = second.pm(&command.split(' ').skip(1).collect::<Vec<_>>());
            assert_eq!(made.code, 0, "{}\n{}", made.out, made.err);
        } else {
            assert!(!run.out.contains("[할 일] 열린 묶음") && run.out.contains("clusters/C-two.md"), "{}", run.out);
            let text = second.read(&record);
            assert!(text.contains("- T-0007\n") && !text.contains("T-0005"), "{text}");
            if tag == "brec-join-gone" {
                write(&second.path(&record), text.replace("branch: null", "branch: main").as_bytes());
            }
            assert_eq!(git(&first.tmp, &first.tmp.0.join("board.git"), &["show", "main:tickets/clusters/C-two.md"]), text, "{tag}");
        }
        let promote = second.pm(&["board", "promote", "T-0007"]);
        assert_eq!((promote.code, promote.out.as_str()), (0, "promoted T-0007\n"), "{tag}\n{}", promote.err);
    }
}

/// 다른 PC 의 하나짜리 묶음 `C-T-0005` 를 받아도 그것은 다른 PC 의 것이다. 올리지 않았던 이 PC 의 묶음만 새 이름이 된다.
#[test]
fn a_received_cluster_of_the_same_name_is_not_taken() {
    let (first, second) = same_number_homes("brec-join-theirs", true, "C-T-0005", false);
    write(&first.path(&format!("{TICKETS}/clusters/C-T-0005.md")), cluster_record("C-T-0005", "T-0005").as_bytes());
    std::fs::remove_file(first.path(&format!("{TICKETS}/clusters/C-first.md"))).unwrap();
    send_board(&first);
    let run = second.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert_eq!(second.read(&format!("{TICKETS}/clusters/C-T-0005.md")), cluster_record("C-T-0005", "T-0005"));
    assert_eq!(second.read(&format!("{TICKETS}/clusters/C-T-0007.md")), cluster_record("C-T-0007", "T-0007"));
}

/// 바꾼 번호와 알림은 올리기 앞에 화면에 나온다. 올리는 중에 강제로 끊겨도 남는다. 원격의 훅이 그때까지 나온 글을 적어 둔다.
#[cfg(unix)]
#[test]
fn the_new_number_is_shown_before_the_upload() {
    for (tag, args) in [("brec-num-shown", &["update"][..]), ("brec-num-shown-finish", &["update", "--finish"])] {
        let (first, second) = same_number_homes(tag, true, "C-two", true);
        if args.len() > 1 {
            git(&second.tmp, &second.home, &["pull", "-q", "--ff-only"]);
        }
        let (out, seen) = (second.tmp.0.join("out.txt"), second.tmp.0.join("seen.txt"));
        let hook = first.tmp.0.join("board.git/hooks/pre-receive");
        crate::common::fake_exec::write_executable(&hook, &format!("#!/bin/sh\ncat '{}' > '{}'\n", out.display(), seen.display()));
        let code = second.command(args).stdout(std::fs::File::create(&out).unwrap()).stderr(std::process::Stdio::null()).status().unwrap();
        assert!(code.success());
        let seen = std::fs::read_to_string(&seen).unwrap();
        assert!(seen.contains("초안의 번호를 바꿨다: T-0005 → T-0007"), "{tag}: {seen}");
    }
}

/// 1.11 에서 버린 초안을 다시 열고 그 커밋을 올리지 못한 PC 하나의 홈은 자기 티켓이므로 번호가 그대로이고, 묶음도 그대로다.
#[test]
fn a_reopened_draft_is_not_another_pcs_ticket() {
    let home = v111_board_home("brec-reopened");
    let board = home.path(BOARD);
    let gone = home.path(&format!("{TICKETS}/discarded/T-0005-refund.md"));
    let draft = "---\nid: T-0005\ntitle: t\nstatus: draft\ncluster: C-two\n---\n\n환불\n";
    write(&gone, draft.replace("status: draft", "status: discarded\ndiscarded_from: draft").as_bytes());
    write(&home.path(&format!("{TICKETS}/clusters/C-two.md")), cluster_record("C-two", "T-0005").as_bytes());
    let commit = || {
        git(&home.tmp, &board, &["add", "-A", "tickets/discarded", "tickets/clusters"]);
        git(&home.tmp, &board, &["commit", "-q", "-m", "x"]);
    };
    commit();
    git(&home.tmp, &board, &["push", "-q", "origin", "HEAD:main"]);
    std::fs::remove_file(&gone).unwrap();
    std::fs::create_dir_all(gone.parent().unwrap()).unwrap();
    write(&gone.with_file_name(".gitkeep"), b"");
    write(&home.path(&format!("{TICKETS}/.drafts/T-0005-refund.md")), format!("{draft}\n## Reopened\n다시\n").as_bytes());
    commit();
    let run = home.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(!run.out.contains("초안의 번호를 바꿨다"), "{}", run.out);
    let files = git(&home.tmp, &home.tmp.0.join("board.git"), &["ls-tree", "-r", "--name-only", "main:tickets"]);
    assert!(files.contains("draft/T-0005-refund.md\n") && !files.contains("discarded/T-0005") && !files.contains("T-0006"), "{files}");
    assert!(home.read(&format!("{TICKETS}/clusters/C-two.md")).contains("- T-0005\n"));
}

/// 두 PC 의 같은 번호가 한 묶음에 들었다고 적혀 있으면 기록의 번호가 누구의 것인지 정할 수 없어 멈춘다. 화면의 말대로 하면 이어진다.
#[test]
fn a_cluster_both_pcs_claim_is_not_guessed() {
    let (first, second) = same_number_homes("brec-num-both", true, "C-two", true);
    let coupon = format!("{TICKETS}/draft/T-0005-coupon-2.md");
    write(&first.path(&coupon), first.read(&coupon).replace("status: draft\n", "status: draft\ncluster: C-two\n").as_bytes());
    git(&first.tmp, &first.path(BOARD), &["commit", "-q", "-am", "cluster"]);
    git(&first.tmp, &first.path(BOARD), &["push", "-q", "origin", "HEAD:main"]);
    let run = second.pm(&["update"]);
    let draft = format!("{TICKETS}/.drafts/T-0005-refund.md");
    assert!(run.code == 1 && run.err.contains("(T-0005-coupon-2.md) 가 모두 묶음 C-two 에 들었다고 적혀 있어") && run.err.contains("`cluster:` 를 `null` 로 고치고"), "{}\n{}", run.out, run.err);
    assert!(second.path(&draft).is_file() && second.path(&format!("{TICKETS}/rounds/T-0005/01-architect.md")).is_file());
    write(&second.path(&draft), second.read(&draft).replace("cluster: C-two", "cluster: null").as_bytes());
    let run = second.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    assert!(second.read(&format!("{TICKETS}/clusters/C-two.md")).contains("- T-0005\n") && second.read(&format!("{TICKETS}/draft/T-0007-refund.md")).contains("cluster: null\n"));
    assert!(!run.out.contains("정할 수 없어") && !run.out.contains("clusters/C-two.md"), "{}", run.out);
}

/// 이미 올린 티켓과 이 PC 의 할 일이 말하는 옛 번호는 누구의 것인지 정할 수 없으므로 바꾸지 않고 그 자리의 이름을 보인다.
#[test]
fn texts_of_unknown_owner_are_named_not_changed() {
    let (_first, second) = same_number_homes("brec-num-unknown", true, "C-two", true);
    let open = format!("{TICKETS}/open/T-0004-d.md");
    write(&second.path(&open), ticket("T-0004", "open").replace("\n---\n\n", "\ndepends_on:\n- T-0005\n---\n\n").as_bytes());
    git(&second.tmp, &second.path(BOARD), &["add", &format!("{}", second.path(&open).display())]);
    git(&second.tmp, &second.path(BOARD), &["commit", "-q", "-m", "new T-0004"]);
    // 커밋한 뒤 더 고치던 글이어도 그 번호는 바꾸지 않는다.
    write(&second.path(&open), format!("{}고치던 줄\n", second.read(&open)).as_bytes());
    write(&second.path(TODO), r#"{"next_id": 2, "todos": [{"id": 1, "text": "T-0005 를 본다", "created": ""}]}"#.as_bytes());
    let run = second.pm(&["update"]);
    assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
    let notice = run.out.lines().find(|line| line.contains("정할 수 없어 그대로 둔 글")).unwrap_or_else(|| panic!("{}", run.out));
    assert!(notice.starts_with("  [알림] ") && notice.contains("T-0005(이 PC 의 초안이면 T-0007): ") && notice.contains("open/T-0004-d.md") && notice.ends_with("tasks/main/todo.json"), "{notice}");
    assert!(!notice.contains("C-two") && !notice.contains("C-first") && !notice.contains("coupon"), "{notice}");
    let changed = run.out.lines().find(|line| line.contains("그 번호를 함께 바꾼 글")).unwrap();
    assert!(!changed.contains("T-0004-d.md") && !changed.contains("todo.json"), "{changed}");
    assert!(second.read(&open).contains("- T-0005\n") && second.read(&open).ends_with("고치던 줄\n") && second.read(TODO).contains("T-0005 를 본다"));
}

/// 초안을 올린 직후 끊기고 그 사이 다른 PC 가 그 티켓을 고치거나 옮겼어도 자기 초안인 줄 알아 하나 더 만들지 않는다. 올린 뒤에 이 PC 에서 고친 초안은 다른 글이므로 새 번호로 남긴다.
#[test]
fn an_uploaded_draft_changed_elsewhere_is_not_doubled() {
    for (tag, to, edited) in [("brec-sent-edit", "draft", false), ("brec-sent-open", "open", false), ("brec-sent-both", "draft", true)] {
        let (first, second) = same_number_homes(tag, true, "C-two", false);
        for rel in [".drafts/T-0005-refund.md", "rounds/T-0005/01-architect.md", "clusters/C-two.md"] {
            std::fs::remove_file(second.path(&format!("{TICKETS}/{rel}"))).unwrap();
        }
        let old = format!("{TICKETS}/.drafts/T-0006-next.md");
        let (board, at) = (first.path(BOARD), |folder: &str| first.path(&format!("{TICKETS}/{folder}/T-0006-next.md")));
        let save = |message: &str| {
            git(&first.tmp, &board, &["add", "-A"]);
            git(&first.tmp, &board, &["commit", "-q", "-m", message]);
        };
        let uploaded = second.read(&old).replace("\n---\n\n", "\ntier: normal\n---\n\n");
        write(&at("draft"), uploaded.as_bytes());
        save("upload");
        std::fs::remove_file(at("draft")).unwrap();
        write(&at(to), format!("{uploaded}다른 PC 의 줄\n").as_bytes());
        save("edit");
        git(&first.tmp, &board, &["push", "-q", "origin", "HEAD:main"]);
        if edited {
            write(&second.path(&old), format!("{}이 PC 의 줄\n", second.read(&old)).as_bytes());
        }
        let run = second.pm(&["update"]);
        assert_eq!(run.code, 0, "{}\n{}", run.out, run.err);
        assert!(!second.path(&old).exists() && second.read(&format!("{TICKETS}/{to}/T-0006-next.md")).ends_with("다른 PC 의 줄\n"));
        let doubled = second.path(&format!("{TICKETS}/draft/T-0007-next.md"));
        assert_eq!((doubled.exists(), run.out.contains("전에 올린 초안의 옛 파일을 지웠다: T-0006-next.md")), (edited, !edited), "{}", run.out);
        if edited {
            assert!(second.read(&format!("{TICKETS}/draft/T-0007-next.md")).ends_with("이 PC 의 줄\n"));
        } else {
            assert_eq!(std::fs::read_dir(second.path(&format!("{TICKETS}/draft"))).unwrap().filter(|entry| entry.as_ref().unwrap().file_name().to_string_lossy().contains("next")).count(), usize::from(to == "draft"));
        }
    }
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
