// `pm delegate <하위 명령>` 실행 파일 시험(R4-10). 임시 홈은 R4-08 풀 구성(`delegate_support`)이고 진입 홈은 `--home` 으로 박는다.
// 하네스·Python 해석기는 띄우지 않는다. 확인 명령은
// `git --version`(Python 아님)이다. Python 시험 이름은 함수마다 doc 주석에 적었다(라운드 파일의 시험 대응표와 같음).

use crate::delegate_support;

#[path = "../../pm-infra/tests/support/review_fixture.rs"]
#[allow(dead_code)]
mod review_fixture;

use delegate_support::{DelegateHome, Run};
use pm_pycompat::pyjson::{loads, JValue};
use std::path::{Path, PathBuf};

const MARK_OPENCODE: (&str, &str) = ("OPENCODE", "1");
const OPENCODE_CONF: &str = "delegate.architect.harness=opencode\ndelegate.architect.model=p/m\ndelegate.developer.harness=opencode\n\
delegate.developer.model=p/m\ndelegate.code-reviewer.harness=opencode\ndelegate.code-reviewer.model=p/m\n";

/// 슬롯 경로 — 도우미가 `/` 가 든 글로 이은 경로를 마디마다 다시 이어 이 OS 의 구분자로 적는다(제품 출력과 맞대는 기대값).
fn tree(home: &DelegateHome) -> String {
    home.flow.tree.components().collect::<PathBuf>().display().to_string()
}

fn prepare(home: &DelegateHome, ticket: &str, role: &str, marks: &[(&str, &str)]) -> Run {
    let tree = tree(home);
    home.pm_with(&["ticket", "prepare", "--ticket", ticket, "--role", role, "--cwd", &tree], marks)
}

/// 기계 줄 하나(JSON 객체).
fn machine(run: &Run) -> JValue {
    let line = run.out.lines().next().unwrap_or_else(|| panic!("기계 줄 없음: {}{}", run.out, run.err));
    loads(line).unwrap()
}

fn text(value: &JValue, key: &str) -> String {
    match value.get(key) {
        Some(JValue::Str(text)) => text.clone(),
        other => panic!("{key}: {other:?}"),
    }
}

/// 소유 홈 상태(board HEAD·상태, 홈 상태, 위임 기록, 사본) — 부작용 없음 단언용.
fn state(home: &DelegateHome) -> (String, String, String, Option<Vec<u8>>, Vec<String>) {
    home.flow.state()
}

/// 열린 티켓 둘만 든 묶음 `C-two`(board 에 커밋).
fn open_cluster(home: &DelegateHome) {
    let board = &home.flow.board;
    std::fs::write(
        board.join("tickets").join("clusters").join("C-two.md"),
        format!("---\nid: C-two\ntickets:\n- T-0001\n- T-0002\n{}---\n# C-two\n", delegate_support::copy_flow::BUDGET),
    )
    .unwrap();
    home.flow.git(board, &["add", "-A"]);
    home.flow.git(board, &["commit", "-qm", "cluster"]);
}

// ── 위임 스위치 ─────────────────────────────────────────────

/// `test_master_switch_off_denies_native_role_prepare_before_any_side_effect` — 스위치 꺼짐은 두 줄과 종료 3, 아무것도 만들지 않는다.
#[test]
fn switch_off_refuses_before_any_side_effect() {
    let home = DelegateHome::new("dsub-off");
    home.add_conf("delegate.enabled=false");
    let before = state(&home);
    let run = prepare(&home, "T-0001", "architect", &[MARK_OPENCODE]);
    assert_eq!(run.code, 3, "{}", run.err);
    let conf = home.flow.home.join(".project_manager").join("local.conf");
    assert_eq!(
        run.err,
        format!(
            "위임이 꺼져 있습니다 — 채널(native/cross) 무관 (local.conf: {} · delegate.enabled=false).\n켜기: local.conf 에서 `delegate.enabled=true` (또는 그 줄을 지우면 기본 허용).\n",
            conf.display()
        )
    );
    assert_eq!(run.out, "");
    assert_eq!(state(&home), before);
}

/// D2 — 스위치 모르는 값은 R4-06 글로 종료 1(Python 은 꺼짐으로 보고 3).
#[test]
fn unknown_switch_value_is_an_error() {
    let home = DelegateHome::new("dsub-flase");
    home.add_conf("delegate.enabled=flase");
    let before = state(&home);
    let run = prepare(&home, "T-0001", "architect", &[MARK_OPENCODE]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("오류: ticket prepare 실패: delegate.enabled 값을 알 수 없습니다: 'flase'"), "{}", run.err);
    assert_eq!(state(&home), before);
}

/// 진입 홈(board 없음)과 소유 홈이 다른 꼴 — `test_master_switch_denial_follows_owner_conf_not_engine_copy_conf`,
/// `test_prepare_denies_using_owner_conf_even_when_engine_copy_conf_lacks_mapping`(바꿔 옮김). 스위치는 소유 홈 설정만 본다.
#[test]
fn the_switch_follows_the_owner_conf() {
    let home = DelegateHome::new("dsub-owner");
    let entry = home.flow.tmp.join("entry");
    std::fs::create_dir_all(entry.join(".project_manager").join(".local")).unwrap();
    delegate_support::engine_pin::write_engine_pin(&entry);
    std::fs::write(entry.join(".project_manager").join("local.conf"), "delegate.enabled=true\n").unwrap();
    home.add_conf("delegate.enabled=false");
    let tree = tree(&home);
    let run = |marks: &[(&str, &str)]| {
        let output = delegate_support::pm_cleared(home.env())
            .envs(marks.iter().map(|(k, v)| (k.to_string(), v.to_string())))
            .current_dir(&entry)
            .arg("--home")
            .arg(&entry)
            .args(["delegate", "ticket", "prepare", "--ticket", "T-0001", "--role", "architect", "--cwd", &tree])
            .output()
            .unwrap();
        (output.status.code().unwrap(), String::from_utf8_lossy(&output.stderr).into_owned())
    };
    let (code, err) = run(&[MARK_OPENCODE]);
    assert_eq!(code, 3, "{err}");
}

/// `test_collect_and_copies_are_outside_the_check` — 스위치가 꺼져도 돌려받기·조회는 된다.
#[test]
fn collect_and_copies_are_outside_the_check() {
    let home = DelegateHome::new("dsub-outside");
    home.conf(OPENCODE_CONF);
    let run = prepare(&home, "T-0001", "architect", &[MARK_OPENCODE]);
    let copy = text(&machine(&run), "copy");
    home.add_conf("delegate.enabled=false");
    home.flow.fill(Path::new(&copy), "\n설계 산출.\n");
    let tree = tree(&home);
    let collected = home.pm(&["ticket", "collect", "--copy", &copy, "--cwd", &tree]);
    assert_eq!(collected.code, 0, "{}", collected.err);
    assert_eq!(collected.out, format!("{{\"changed\": true, \"copy\": {}, \"sync_ready\": true}}\n", pm_pycompat::pyjson::dumps_str(&copy)));
    let copies = home.pm(&["ticket", "copies"]);
    assert_eq!(copies.code, 0, "{}", copies.err);
    assert!(copies.out.contains(" · 돌려받음("), "{}", copies.out);
}

// ── ticket 넷 ───────────────────────────────────────────────────────────

/// `test_pm_delegate_ticket_cli_json_is_utf8`, `test_t0928_formal_prepare_preserves_single_ticket_machine_stdout` — 기계 줄은 키 정렬,
/// 비 ASCII 는 `\uXXXX`, 한 줄이고 `verify_missing` 이 없다(D5). 비 ASCII 슬롯 경로에서 본다.
#[test]
fn machine_lines_are_sorted_ascii_json() {
    let home = DelegateHome::new("dsub-ascii");
    home.conf(OPENCODE_CONF);
    let run = prepare(&home, "T-0001", "architect", &[MARK_OPENCODE]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.out.lines().count(), 1, "{}", run.out);
    let line = run.out.trim_end();
    assert!(line.starts_with("{\"copy\": \"") && line.contains("\", \"ordinal\": 1, \"run_dir\": \""), "{line}");
    assert!(line.is_ascii());
    let copy = text(&machine(&run), "copy");
    home.flow.fill(Path::new(&copy), "\n설계 산출 — 한글.\n");
    let collected = home.pm(&["ticket", "collect", "--copy", &copy, "--cwd", &tree(&home)]);
    assert!(!collected.out.contains("verify_missing"), "{}", collected.out);
}

/// `test_cli_prepare_and_collect_round_trip_over_a_run_dir` — 묶음 준비는 멤버마다 기계 줄과 요약 줄, run-dir 돌려받기는 거부 수를
/// 종료 코드로.
#[test]
fn cluster_prepare_and_run_dir_collect() {
    let home = DelegateHome::new("dsub-cluster");
    home.conf(OPENCODE_CONF);
    open_cluster(&home);
    let tree = tree(&home);
    let run = home.pm_with(&["ticket", "prepare", "--cluster", "C-two", "--role", "architect", "--cwd", &tree], &[MARK_OPENCODE]);
    assert_eq!(run.code, 0, "{}", run.err);
    let lines: Vec<JValue> = run.out.lines().filter(|line| line.starts_with('{')).map(|line| loads(line).unwrap()).collect();
    assert!(!lines.is_empty());
    let run_dir = text(&lines[0], "run_dir");
    assert!(run.out.lines().last().unwrap().starts_with(&format!("ticket prepare: C-two 라운드 {}건 · run-dir={run_dir}", lines.len())), "{}", run.out);
    for line in &lines {
        home.flow.fill(Path::new(&text(line, "copy")), "\n설계 산출.\n");
    }
    let collected = home.pm(&["ticket", "collect", "--copy", &run_dir, "--cwd", &tree]);
    assert_eq!(collected.code, 0, "{}", collected.err);
    assert!(collected.out.ends_with(&format!("ticket collect: 교체 {} · 산출 없음 0 · 거부 0 (run-dir={run_dir})\n", lines.len())), "{}", collected.out);
}

/// `test_cli_abandon_runs_the_real_board_graph_without_deadlocking`, `test_cli_reports_the_convergence_assertion_as_machine_fields`,
/// `test_cli_abandon_without_explicit_confirmation_is_refused`, `test_cli_abandon_wires_the_discard_reason_flag`,
/// `test_cli_abandon_wires_the_superseded_by_flag`, `test_cli_copies_query_labels_abandoned_rows`.
#[test]
fn abandon_flags_and_machine_fields() {
    let home = DelegateHome::new("dsub-abandon");
    home.conf(OPENCODE_CONF);
    let tree = tree(&home);
    let copy = text(&machine(&prepare(&home, "T-0001", "architect", &[MARK_OPENCODE])), "copy");
    let refused = home.pm(&["ticket", "abandon", "--copy", &copy, "--cwd", &tree]);
    assert_eq!(refused.code, 1);
    assert!(refused.err.starts_with("오류: ticket abandon 실패: "), "{}", refused.err);
    let done = home.pm(&["ticket", "abandon", "--copy", &copy, "--cwd", &tree, "--assume-dead"]);
    assert_eq!(done.code, 0, "{}", done.err);
    let fields = machine(&done);
    let keys: Vec<&str> = match &fields { JValue::Obj(pairs) => pairs.iter().map(|(key, _)| key.as_str()).collect(), _ => unreachable!() };
    assert_eq!(keys, ["board_removed", "changed", "converged", "copy", "run_dir_removed", "sync_ready"]);
    assert_eq!((fields.get("converged"), fields.get("board_removed")), (Some(&JValue::Bool(true)), Some(&JValue::Bool(true))));
    assert!(!Path::new(&copy).exists());
    let discard_copy = text(&machine(&prepare(&home, "T-0002", "architect", &[MARK_OPENCODE])), "copy");
    home.flow.fill(Path::new(&discard_copy), "\n버릴 산출.\n");
    let discarded = home.pm(&["ticket", "abandon", "--copy", &discard_copy, "--cwd", &tree, "--assume-dead", "--discard-reason", "범위 밖"]);
    assert_eq!(discarded.code, 0, "{}", discarded.err);
    let superseded = home.pm(&["ticket", "abandon", "--copy", &discard_copy, "--cwd", &tree, "--superseded-by", "0"]);
    assert_eq!(superseded.code, 1, "{}", superseded.err);
    assert!(superseded.err.starts_with("오류: ticket abandon 실패: 대체 라운드 ordinal 이 올바르지 않습니다(자기 자신이거나 1 미만): --superseded-by=0"), "{}", superseded.err);
    let copies = home.pm(&["ticket", "copies"]);
    assert!(copies.out.contains(" · 포기("), "{}", copies.out);
}

/// `test_cli_abandon_actually_waits_on_the_board_lock` — 다른 쪽이 board 잠금을 쥔 동안 기다렸다가 끝난다.
#[test]
fn abandon_waits_on_the_board_lock() {
    let home = DelegateHome::new("dsub-lock");
    home.conf(OPENCODE_CONF);
    let tree = tree(&home);
    let copy = text(&machine(&prepare(&home, "T-0001", "architect", &[MARK_OPENCODE])), "copy");
    let lock = home.flow.home.join(".project_manager").join(".local").join("board.lock");
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        pm_infra::fs::exclusive_file_lock(&lock, pm_infra::fs::DEFAULT_LOCK_MODE, || {
            locked_tx.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1500));
            Ok(())
        })
        .unwrap();
    });
    locked_rx.recv().unwrap();
    let started = std::time::Instant::now();
    let done = home.pm(&["ticket", "abandon", "--copy", &copy, "--cwd", &tree, "--assume-dead"]);
    holder.join().unwrap();
    assert_eq!(done.code, 0, "{}", done.err);
    assert!(started.elapsed() >= std::time::Duration::from_millis(1000), "{:?}", started.elapsed());
}

/// `test_owner_pid_is_recorded_only_when_the_caller_owns_the_run` — 손 준비는 `owner_pid` 를 싣지 않는다.
#[test]
fn hand_prepare_records_no_owner_pid() {
    let home = DelegateHome::new("dsub-pid");
    home.conf(OPENCODE_CONF);
    assert_eq!(prepare(&home, "T-0001", "architect", &[MARK_OPENCODE]).code, 0);
    assert!(home.flow.records().iter().all(|row| row.get("owner_pid").is_none()));
}

/// `test_ticket_prepare_cli_refuses_the_review_role_without_a_round`, `test_cli_prepare_refuses_over_budget_with_the_stop_prescription`,
/// `test_cli_prepare_reopens_the_named_ordinal_and_refuses_a_zero` — R4-08 거절 글이 명령 머리말로 나간다. `--reopen-ordinal 0` 은 2.
#[test]
fn prepare_refusals_from_the_copy_flow() {
    let home = DelegateHome::new("dsub-refuse");
    home.conf(OPENCODE_CONF);
    let tree = tree(&home);
    let review = home.pm_with(&["ticket", "prepare", "--cluster", "C-gen", "--role", "code-reviewer", "--cwd", &tree], &[MARK_OPENCODE]);
    assert_eq!(review.code, 1, "{}", review.err);
    assert!(review.err.starts_with("오류: ticket prepare 실패: "), "{}", review.err);
    home.flow.architect_done("T-0001");
    let over = prepare(&home, "T-0001", "architect", &[MARK_OPENCODE]);
    assert_eq!(over.code, 1, "{}", over.err);
    assert!(over.err.starts_with("오류: ticket prepare 실패: "), "{}", over.err);
    let zero = home.pm_with(&["ticket", "prepare", "--ticket", "T-0001", "--role", "architect", "--reopen-ordinal", "0", "--cwd", &tree], &[MARK_OPENCODE]);
    assert_eq!(zero.code, 2);
    assert!(zero.err.contains("--reopen-ordinal 은 1 이상의 라운드 순번이어야 합니다"), "{}", zero.err);
    let reopened = home.pm_with(&["ticket", "prepare", "--ticket", "T-0001", "--role", "architect", "--reopen-ordinal", "1", "--cwd", &tree], &[MARK_OPENCODE]);
    assert_eq!(reopened.code, 0, "{}", reopened.err);
    assert_eq!(machine(&reopened).get("ordinal"), Some(&JValue::Int(1)));
}

/// `--cwd` 가 git 작업공간이 아니면 `ticket_cli_owner` 글(A42~A44), 상대 `--copy` 는 해석 오류 2.
#[test]
fn cwd_and_copy_checks() {
    let home = DelegateHome::new("dsub-cwd");
    let outside = home.flow.tmp.join("plain");
    std::fs::create_dir_all(&outside).unwrap();
    let outside = outside.display().to_string();
    let run = home.pm_with(&["ticket", "prepare", "--ticket", "T-0001", "--role", "architect", "--cwd", &outside], &[MARK_OPENCODE]);
    assert_eq!(run.code, 1);
    assert_eq!(run.err, format!("오류: ticket prepare 실패: --cwd 는 파일시스템 루트가 아닌 git 작업공간이어야 합니다: {outside}\n"));
    let relative = home.pm(&["ticket", "collect", "--copy", "x.md", "--cwd", &tree(&home)]);
    assert_eq!(relative.code, 2);
    assert!(relative.err.contains("--copy 는 prepare가 출력한 절대경로여야 합니다"), "{}", relative.err);
}

// ── raw ─────────────────────────────────────────────────────────────────

fn raw_record(home: &DelegateHome, rows: &str) -> PathBuf {
    let path = home.flow.home.join(".project_manager").join(".local").join("raw_outputs.json");
    std::fs::write(&path, format!("{{\"version\": 1, \"records\": [{rows}]}}")).unwrap();
    path
}

fn raw_row(id: &str, started: &str, finished: Option<&str>, pid: &str, raw_path: &str) -> String {
    let finish = finished.map_or_else(String::new, |at| format!(", \"finished_at\": \"{at}\", \"rc\": 0, \"elapsed_sec\": 1.0, \"silence_sec\": null, \"finish_note\": null"));
    format!(
        "{{\"id\": \"{id}\", \"surface\": \"delegate\", \"harness\": \"codex\", \"model\": \"m\", \"role\": \"developer\", \"attempt\": 1, \"pid\": {pid}, \"started_at\": \"{started}\", \"raw_path\": \"{raw_path}\"{finish}}}"
    )
}

fn now_minus_days(days: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 - days * 86_400;
    let (z, secs) = (now.div_euclid(86_400) + 719_468, now.rem_euclid(86_400));
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}+00:00", secs / 3600, secs % 3600 / 60, secs % 60)
}

/// `test_raw_empty_still_prints_resolved_record_on_first_line`, `test_raw_output_dir_reads_that_record`,
/// `test_raw_queries_never_delete_files`(바꿔 옮김: 명령 몫) — 첫 줄은 기록 실경로, 비면 `최근 raw 없음`, `--output-dir` 은 그 기록,
/// 조회는 파일을 지우지 않는다.
#[test]
fn raw_list_reads_the_record_and_deletes_nothing() {
    let home = DelegateHome::new("dsub-raw");
    let record = home.flow.home.join(".project_manager").join(".local").join("raw_outputs.json");
    let run = home.pm(&["raw"]);
    assert_eq!((run.code, run.out.clone()), (0, format!("조회 기록 파일: {}\n최근 raw 없음\n", record.display())));
    let started = now_minus_days(1);
    raw_record(&home, &format!("{}, {}", raw_row("a1", &started, None, "null", "/x/a"), raw_row("b2", &started, Some(&started), "null", "/x/b")));
    let run = home.pm(&["raw", "--unfinished"]);
    assert_eq!(run.out, format!("조회 기록 파일: {}\n미마감 raw 1건\n{started} · 미마감 · delegate · codex · role=developer · pid=None · raw=/x/a\n", record.display()));
    let other = home.flow.tmp.join("other-raw");
    std::fs::create_dir_all(&other).unwrap();
    let run = home.pm(&["raw", "--output-dir", &other.display().to_string()]);
    assert_eq!(run.out, format!("조회 기록 파일: {}\n최근 raw 없음\n", other.join("raw_outputs.json").display()));
    assert!(record.exists());
}

/// `test_raw_cmd_surfaces_orphan_warning_and_list_even_when_record_is_empty`, `test_raw_cmd_orphan_list_respects_limit_and_notes_omission`.
#[test]
fn raw_list_shows_orphans_within_the_limit() {
    let home = DelegateHome::new("dsub-orphan");
    let dir = home.flow.home.join(".project_manager").join(".local").join("delegate");
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["pm_delegate_a.txt", "pm_delegate_b.txt", "pm_delegate_c.txt", "mine.txt"] {
        std::fs::write(dir.join(name), "xy").unwrap();
    }
    let run = home.pm(&["raw", "--limit", "2"]);
    assert_eq!(run.code, 0, "{}", run.err);
    let lines: Vec<&str> = run.out.lines().collect();
    assert_eq!(lines[1], "최근 raw 없음");
    assert_eq!(lines[2], "경고: 기록에 없는 원문 3건 6바이트 (엔진 명명 · 삭제 안 함 · 목록은 아래)");
    assert_eq!(lines.len(), 6, "{}", run.out);
    assert_eq!(lines[5], "  · (이하 1건 생략 — --limit 상향 시 더 표시)");
    assert!(dir.join("pm_delegate_a.txt").exists());
}

/// `test_raw_close_finishes_unfinished_record_with_fixed_abnormal_schema`, `test_raw_close_rejects_unknown_record_id`,
/// `test_raw_close_rejects_already_finished_record`, `test_raw_close_rejects_live_pid`,
/// `test_raw_close_force_bypasses_live_pid_and_preserves_note`, `test_raw_rows_without_run_id_or_copy_still_query_and_close_cleanly`.
#[test]
fn raw_close_checks_every_id_then_closes() {
    let home = DelegateHome::new("dsub-close");
    let started = now_minus_days(1);
    let me = std::process::id().to_string();
    let record = raw_record(
        &home,
        &format!(
            "{}, {}, {}",
            raw_row("a1", &started, None, "null", "/x/a"),
            raw_row("b2", &started, Some(&started), "null", "/x/b"),
            raw_row("c3", &started, None, &me, "/x/c")
        ),
    );
    let shown = record.display().to_string();
    let missing = home.pm(&["raw", "close", "zz"]);
    assert_eq!((missing.code, missing.err), (1, format!("오류: raw 출력 기록에 항목 없음: zz (기록 파일: {shown})\n")));
    let finished = home.pm(&["raw", "close", "a1", "b2"]);
    assert_eq!((finished.code, finished.err), (1, "오류: raw 출력 기록 항목 이미 마감: b2\n".to_string()));
    let alive = home.pm(&["raw", "close", "c3"]);
    assert_eq!((alive.code, alive.err), (1, format!("오류: raw 출력 기록 항목 PID가 실행 중이어서 마감 거부: c3 (pid={me}; 의도한 우회는 --force)\n")));
    let closed = home.pm(&["raw", "close", "a1", "a1", "c3", "--force", "--note", "손 마감"]);
    assert_eq!(closed.code, 0, "{}", closed.err);
    assert_eq!(closed.out, format!("raw 레코드 마감: a1\nraw 레코드 마감: c3\n마감 기록 파일: {shown}\n"));
    let text = std::fs::read_to_string(&record).unwrap();
    assert_eq!(text.matches("\"rc\": -1").count(), 2, "{text}");
    assert_eq!(text.matches("\"finish_note\": \"손 마감\"").count(), 2, "{text}");
}

/// `test_raw_close_warns_when_old_completion_is_pruned` — 보존창(90일) 밖 시작 행은 마감과 함께 기록에서 빠지고 경고 한 줄.
#[test]
fn raw_close_warns_when_the_closed_row_is_pruned() {
    let home = DelegateHome::new("dsub-prune");
    let old = now_minus_days(100);
    let recent = now_minus_days(1);
    raw_record(&home, &format!("{}, {}", raw_row("old1", &old, None, "null", "/x/a"), raw_row("new1", &recent, None, "null", "/x/b")));
    let run = home.pm(&["raw", "close", "old1"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.contains("경고: raw 레코드 old1는 완료 보존창(90일) 밖이어서 마감과 동시에 기록에서 제거됨\n"), "{}", run.out);
}

/// 깨진 기록은 첫 줄 뒤 엔진 오류(C14·C15).
#[test]
fn broken_raw_record_is_an_engine_error() {
    let home = DelegateHome::new("dsub-rawbad");
    std::fs::write(home.flow.home.join(".project_manager").join(".local").join("raw_outputs.json"), "{broken").unwrap();
    let run = home.pm(&["raw"]);
    assert_eq!(run.code, 1);
    assert!(run.out.starts_with("조회 기록 파일: "));
    assert!(run.err.starts_with("[엔진 오류] JSON 오류: "), "{}", run.err);
}

/// 시간대 없는 `started_at`(2026-12-14T00:00:00) 의 미마감 행 — 목록과 손 마감 모두 기록 읽기에서 엔진 오류(ValueError)로 끝나고
/// Python 판의 `started_at 형식 오류` 거절 글은 나오지 않으며 기록 파일은 그대로다(설계 D9, R4-03 D3).
#[test]
fn raw_close_with_a_zoneless_started_at_is_an_engine_error() {
    let home = DelegateHome::new("dsub-rawzone");
    let record = raw_record(&home, &raw_row("a1", "2026-12-14T00:00:00", None, "null", "/x/a"));
    let before = std::fs::read(&record).unwrap();
    for args in [&["raw"][..], &["raw", "close", "a1"]] {
        let run = home.pm(args);
        assert_eq!(run.code, 1, "{args:?}: {}", run.err);
        assert!(run.err.starts_with("[엔진 오류] 값 오류: raw 출력 기록 형식 오류"), "{args:?}: {}", run.err);
        assert!(!run.err.contains("started_at 형식 오류"), "{args:?}: {}", run.err);
        assert_eq!(std::fs::read(&record).unwrap(), before, "{args:?}");
    }
}

// ── lint ────────────────────────────────────────────────────────────────

/// 제품 브랜치에 묶은 묶음 `C-two`(branch task/t1, base main).
fn bound_cluster(home: &DelegateHome) {
    let board = &home.flow.board;
    std::fs::write(
        board.join("tickets").join("clusters").join("C-two.md"),
        format!("---\nid: C-two\ntickets:\n- T-0001\n- T-0002\nbranch: task/t1\nbase_branch: main\n{}---\n# C-two\n", delegate_support::copy_flow::BUDGET),
    )
    .unwrap();
    home.flow.git(board, &["add", "-A"]);
    home.flow.git(board, &["commit", "-qm", "cluster"]);
}

// ── code-reviewer 같은 하네스 준비 ─────────────────────────────────────

/// 두 멤버의 architect·developer 라운드를 끝내고 슬롯 브랜치에 커밋 하나를 둔다(리뷰 준비 조건).
fn ready_for_review(home: &DelegateHome) {
    bound_cluster(home);
    for ticket in ["T-0001", "T-0002"] {
        home.flow.architect_done(ticket);
        let plan = home.flow.prepare(ticket, "developer").value.unwrap();
        home.flow.fill(&plan.path, "\n구현 산출.\n");
        home.flow.collect(&plan.path).value.unwrap();
    }
    std::fs::write(home.flow.tree.join("y.py"), "y = 2\n").unwrap();
    home.flow.git(&home.flow.tree, &["add", "y.py"]);
    home.flow.git(&home.flow.tree, &["commit", "-qm", "work"]);
}

/// `test_ticket_prepare_code_reviewer_writes_engine_prompt`, `test_ticket_prepare_code_reviewer_reopens_the_same_ordinal`,
/// `test_review_prepare_refuses_a_dirty_slot` — 같은 하네스 리뷰 준비는 프롬프트 파일을 새로 쓰고 멤버마다 기계 줄, 두 줄 안내.
#[test]
fn native_review_prepare_writes_the_prompt_file() {
    let home = DelegateHome::new("dsub-native");
    home.conf(OPENCODE_CONF);
    ready_for_review(&home);
    let tree = tree(&home);
    std::fs::write(home.flow.tree.join("dirty.txt"), "x").unwrap();
    let dirty = home.pm_with(&["ticket", "prepare", "--cluster", "C-two", "--role", "code-reviewer", "--cwd", &tree], &[MARK_OPENCODE]);
    assert_eq!(dirty.code, 1, "{}", dirty.err);
    assert!(dirty.err.starts_with("오류: ticket prepare 실패: "), "{}", dirty.err);
    std::fs::remove_file(home.flow.tree.join("dirty.txt")).unwrap();
    let run = home.pm_with(&["ticket", "prepare", "--cluster", "C-two", "--role", "code-reviewer", "--cwd", &tree], &[MARK_OPENCODE]);
    assert_eq!(run.code, 0, "{}", run.err);
    let lines: Vec<JValue> = run.out.lines().filter(|line| line.starts_with('{')).map(|line| loads(line).unwrap()).collect();
    assert_eq!(lines.len(), 2, "{}", run.out);
    let prompt = text(&lines[0], "prompt");
    assert_eq!(prompt, text(&lines[1], "prompt"));
    assert!(prompt.starts_with(&home.flow.home.join(".project_manager").join(".local").join("delegate").join("review-prompt-").display().to_string()), "{prompt}");
    assert!(!std::fs::read_to_string(&prompt).unwrap().is_empty());
    let run_dir = text(&lines[0], "run_dir");
    assert!(run.out.ends_with(&format!("ticket prepare: C-two 리뷰 라운드 2건 · run-dir={run_dir} · 프롬프트={prompt}\n  돌려받기: pm delegate ticket collect --copy {run_dir} --cwd {tree}\n")), "{}", run.out);
    let ordinal = lines[0].get("ordinal").cloned().unwrap();
    for line in &lines {
        let copy = text(line, "copy");
        home.flow.fill(Path::new(&copy), "\n리뷰 산출.\n");
        let abandoned = home.pm(&["ticket", "abandon", "--copy", &copy, "--cwd", &tree, "--assume-dead", "--discard-reason", "리뷰 뒤 슬롯이 앞서 감"]);
        assert_eq!(abandoned.code, 0, "{}", abandoned.err);
    }
    std::fs::write(home.flow.tree.join("y.py"), "y = 3\n").unwrap();
    home.flow.git(&home.flow.tree, &["commit", "-qam", "slot moves on"]);
    let new_head = home.flow.git(&home.flow.tree, &["rev-parse", "HEAD"]).trim().to_string();
    let JValue::Int(number) = ordinal else { panic!() };
    let reopened = home.pm_with(
        &["ticket", "prepare", "--cluster", "C-two", "--role", "code-reviewer", "--reopen-ordinal", &number.to_string(), "--cwd", &tree],
        &[MARK_OPENCODE],
    );
    assert_eq!(reopened.code, 0, "{}", reopened.err);
    let again: Vec<JValue> = reopened.out.lines().filter(|line| line.starts_with('{')).map(|line| loads(line).unwrap()).collect();
    assert!(again.iter().all(|line| line.get("ordinal") == Some(&JValue::Int(number))));
    let run_id = Path::new(&text(&again[0], "run_dir")).file_name().unwrap().to_string_lossy().into_owned();
    let latest: Vec<JValue> = home.flow.records().into_iter().filter(|row| row.get("run_id") == Some(&JValue::Str(run_id.clone()))).collect();
    assert!(!latest.is_empty() && latest.iter().all(|row| row.get("base_rev") == Some(&JValue::Str(new_head.clone()))));
}

/// 상대 `--output-dir` 은 현재 폴더 기준으로 푼다(C12, 고친 뒤의 회귀: 실경로 풀기가 상대 경로에서 멈추지 않는다).
#[test]
fn relative_output_dir_is_resolved_from_the_current_folder() {
    let home = DelegateHome::new("dsub-relraw");
    let close = home.pm(&["raw", "close", "--output-dir", "rel", "x"]);
    assert_eq!(close.code, 1, "{}", close.err);
    assert_eq!(close.err, format!("오류: raw 출력 기록에 항목 없음: x (기록 파일: {})\n", home.flow.home.join("rel").join("raw_outputs.json").display()));
    let list = home.pm(&["raw", "--output-dir", "rel"]);
    assert_eq!(list.code, 0, "{}", list.err);
    assert!(list.out.starts_with(&format!("조회 기록 파일: {}\n", home.flow.home.join("rel").join("raw_outputs.json").display())), "{}", list.out);
}
