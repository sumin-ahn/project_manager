// `pm delegate <하위 명령>` 실행 파일 시험(R4-10). 임시 홈은 R4-08 풀 구성(`delegate_support`)이고 진입 홈은 `--home` 으로 박는다.
// 채널 확인 시험은 하네스 표식 환경 변수를 사례마다 하나씩 준다(없음·둘 포함). 하네스·Python 해석기는 띄우지 않는다. 확인 명령은
// `git --version`(Python 아님)이다. Python 시험 이름은 함수마다 doc 주석에 적었다(라운드 파일의 시험 대응표와 같음).

mod delegate_support;

#[path = "../../pm-infra/tests/support/review_fixture.rs"]
#[allow(dead_code)]
mod review_fixture;

use delegate_support::{DelegateHome, Run};
use pm_pycompat::pyjson::{loads, JValue};
use std::path::{Path, PathBuf};

const MARK_OPENCODE: (&str, &str) = ("OPENCODE", "1");
const MARK_CODEX: (&str, &str) = ("CODEX_THREAD_ID", "t");
const MARK_CLAUDE: (&str, &str) = ("CLAUDECODE", "1");
const OPENCODE_CONF: &str = "delegate.architect.harness=opencode\ndelegate.architect.model=p/m\ndelegate.developer.harness=opencode\n\
delegate.developer.model=p/m\ndelegate.code-reviewer.harness=opencode\ndelegate.code-reviewer.model=p/m\n";
const UNKNOWN_HARNESS_WARN: &str =
    "[pm-delegate/warn] PM 하네스를 알 수 없음(하네스 세션 환경 변수가 없거나 둘 이상) — cross 역할 거부 판정 없이 prepare 통과(fail-open)\n";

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

fn card(home: &DelegateHome, name: &str, body: &str) {
    let dir = home.flow.home.join(".claude").join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name), body).unwrap();
}

// ── 위임 스위치와 채널 확인 ─────────────────────────────────────────────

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

/// `test_cross_role_prepare_is_denied_with_no_board_or_record_side_effect`, `test_prepare_denial_follows_conf_not_role_name` — 매핑
/// 하네스가 PM 하네스와 다르면 cross 글로 거절하고 아무것도 만들지 않는다(역할 이름이 아니라 설정이 가른다).
#[test]
fn cross_prepare_is_refused_without_side_effects() {
    let home = DelegateHome::new("dsub-cross");
    let before = state(&home);
    let run = prepare(&home, "T-0001", "architect", &[MARK_CODEX]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.starts_with("오류: ticket prepare 실패: cross 역할은 수동 prepare 가 거부됩니다([delegate-channel/deny] "), "{}", run.err);
    assert!(run.err.contains("pm_delegate.py --role architect --ticket <T-NNNN> --cwd <worktree>"), "{}", run.err);
    assert_eq!(state(&home), before);
    home.conf(&OPENCODE_CONF.replace("delegate.architect.harness=opencode", "delegate.architect.harness=codex"));
    let run = prepare(&home, "T-0001", "architect", &[MARK_CODEX]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.err.lines().filter(|line| line.starts_with("[pm-delegate/warn]")).count(), 0, "{}", run.err);
}

/// D1 — 모델 없는 매핑(설정 오류)은 준비에서 그 사유로 거절(Python 은 경고 뒤 통과).
#[test]
fn prepare_refuses_a_config_error_mapping() {
    let home = DelegateHome::new("dsub-cfgerr");
    home.conf("delegate.architect.harness=opencode\n");
    let before = state(&home);
    let run = prepare(&home, "T-0001", "architect", &[MARK_OPENCODE]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.starts_with("오류: ticket prepare 실패: [delegate-channel/deny] "), "{}", run.err);
    assert_eq!(state(&home), before);
}

/// `test_fail_open_and_not_silent_when_no_delegate_mapping_exists`, `test_native_role_prepare_is_unaffected_by_a_cross_mapping_elsewhere`
/// — 이 역할 매핑이 없으면 경고 한 줄 뒤 통과하고, 다른 역할의 cross 매핑은 이 역할 준비에 닿지 않는다.
#[test]
fn unset_mapping_warns_and_other_roles_do_not_matter() {
    let home = DelegateHome::new("dsub-unset");
    home.conf("delegate.developer.harness=codex\ndelegate.developer.model=gpt\n");
    let run = prepare(&home, "T-0001", "architect", &[MARK_OPENCODE]);
    assert_eq!(run.code, 0, "{}", run.err);
    let warns: Vec<&str> = run.err.lines().filter(|line| line.starts_with("[pm-delegate/warn]")).collect();
    assert_eq!(warns.len(), 1, "{}", run.err);
    assert!(warns[0].ends_with(" — prepare 통과(fail-open)"), "{}", warns[0]);
    assert_eq!(machine(&run).get("ordinal"), Some(&JValue::Int(1)));
}

/// `test_fail_open_when_pm_harness_marker_is_absent`, `test_fail_open_when_pm_harness_markers_collide`,
/// `test_prepare_with_unknown_pm_harness_skips_the_cross_judgment_without_calling_decide`(바꿔 옮김: 깨진 카드가 있어도 읽지 않아
/// 통과) — 표식 없음·둘이면 경고 한 줄 뒤 통과(PM 확인 2 A 안).
#[test]
fn unknown_pm_harness_warns_and_passes_without_judging() {
    let home = DelegateHome::new("dsub-nomark");
    card(&home, "architect.md", "no front matter\n");
    for (ticket, marks) in [("T-0001", &[][..]), ("T-0002", &[MARK_CLAUDE, MARK_OPENCODE][..])] {
        let run = prepare(&home, ticket, "architect", marks);
        assert_eq!(run.code, 0, "{}", run.err);
        assert!(run.err.starts_with(UNKNOWN_HARNESS_WARN), "{}", run.err);
    }
}

/// `test_fail_open_and_single_stderr_line_when_decide_raises`(바꿔 옮김) — 판정이 실패하면(깨진 카드) 엔진 오류로 멈추고 예약하지
/// 않는다(통과시키지 않는다).
#[test]
fn judgment_failure_is_an_engine_error_without_reservation() {
    let home = DelegateHome::new("dsub-badcard");
    card(&home, "architect.md", "no front matter\n");
    let before = state(&home);
    let run = prepare(&home, "T-0001", "architect", &[MARK_CLAUDE]);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.starts_with("[엔진 오류] ValueError: "), "{}", run.err);
    assert_eq!(state(&home), before);
    card(&home, "architect.md", "---\nname: architect\nmodel: opus\n---\n본문\n");
    let run = prepare(&home, "T-0001", "architect", &[MARK_CLAUDE]);
    assert_eq!((run.code, run.err.contains("[pm-delegate/warn]")), (0, false), "{}", run.err);
}

/// `test_tier_hard_is_denied_when_only_hard_maps_cross`, `test_tier_hard_passes_when_only_normal_maps_cross` — 등급 키 묶음만 본다.
#[test]
fn tier_picks_its_own_mapping() {
    let home = DelegateHome::new("dsub-tier");
    home.conf(&format!("{OPENCODE_CONF}delegate.developer.hard.harness=codex\ndelegate.developer.hard.model=gpt\n"));
    let tree = tree(&home);
    home.flow.architect_done("T-0001");
    let hard = home.pm_with(&["ticket", "prepare", "--ticket", "T-0001", "--role", "developer", "--tier", "hard", "--cwd", &tree], &[MARK_OPENCODE]);
    assert_eq!(hard.code, 1, "{}", hard.err);
    assert!(hard.err.contains("cross 역할은 수동 prepare 가 거부됩니다"), "{}", hard.err);
    home.conf(&format!(
        "{}delegate.developer.harness=codex\ndelegate.developer.model=gpt\ndelegate.developer.hard.harness=opencode\ndelegate.developer.hard.model=p/m\n",
        OPENCODE_CONF.replace("delegate.developer.harness=opencode\ndelegate.developer.model=p/m\n", "")
    ));
    let pass = home.pm_with(&["ticket", "prepare", "--ticket", "T-0001", "--role", "developer", "--tier", "hard", "--cwd", &tree], &[MARK_OPENCODE]);
    assert_eq!(pass.code, 0, "{}", pass.err);
}

/// 진입 홈(board 없음)과 소유 홈이 다른 꼴 — `test_master_switch_denial_follows_owner_conf_not_engine_copy_conf`,
/// `test_prepare_denies_using_owner_conf_even_when_engine_copy_conf_lacks_mapping`(바꿔 옮김). 스위치와 매핑은 소유 홈 설정만 본다.
#[test]
fn switch_and_mapping_follow_the_owner_conf() {
    let home = DelegateHome::new("dsub-owner");
    let entry = home.flow.tmp.join("entry");
    std::fs::create_dir_all(entry.join(".project_manager").join(".local")).unwrap();
    std::fs::write(entry.join(".project_manager").join("local.conf"), "delegate.enabled=true\n").unwrap();
    home.add_conf("delegate.enabled=false");
    let tree = tree(&home);
    let run = |marks: &[(&str, &str)]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_pm"))
            .env_clear()
            .envs(home.env())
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
    home.conf("delegate.architect.harness=claude\ndelegate.architect.model=opus\n");
    std::fs::write(entry.join(".project_manager").join("local.conf"), "").unwrap();
    let (code, err) = run(&[MARK_CODEX]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("cross 역할은 수동 prepare 가 거부됩니다"), "{err}");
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
    assert!(run.err.starts_with("[엔진 오류] JSONDecodeError: "), "{}", run.err);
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
        assert!(run.err.starts_with("[엔진 오류] ValueError: raw 출력 기록 형식 오류"), "{args:?}: {}", run.err);
        assert!(!run.err.contains("started_at 형식 오류"), "{args:?}: {}", run.err);
        assert_eq!(std::fs::read(&record).unwrap(), before, "{args:?}");
    }
}

// ── lint ────────────────────────────────────────────────────────────────

/// `test_cmd_lint_subcommand_clean`, `test_cmd_lint_subcommand_never_blocks`.
#[test]
fn lint_reports_and_never_blocks() {
    let home = DelegateHome::new("dsub-lint");
    home.conf("delegate.developer.harness=codex\ndelegate.developer.model=gpt\ndelegate.code-reviewer.harness=opencode\ndelegate.code-reviewer.model=p/m\n");
    let clean = home.pm(&["lint"]);
    assert_eq!((clean.code, clean.out.as_str(), clean.err.as_str()), (0, "delegate lint: 동일-모델 dev/reviewer 경고 없음(설정 일치).\n", ""));
    home.conf("delegate.developer.harness=codex\ndelegate.developer.model=gpt\ndelegate.code-reviewer.harness=codex\ndelegate.code-reviewer.model=gpt\n");
    let warned = home.pm(&["lint"]);
    assert_eq!((warned.code, warned.out.as_str()), (0, ""));
    assert!(warned.err.starts_with("경고: "), "{}", warned.err);
}

// ── review 셋 ───────────────────────────────────────────────────────────

/// 명세 PM 영역 글과 라운드 파일을 티켓 하나에 깐다(board 에 커밋해 돌려받기 동기와 섞이지 않게).
fn install_review(home: &DelegateHome, ticket: &str, pm_area: &str, rounds: &[pm_core::round_rules::Round]) {
    let spec = home.flow.board.join(format!("tickets/open/{ticket}-t.md"));
    let mut text = std::fs::read_to_string(&spec).unwrap();
    text.push('\n');
    text.push_str(pm_area);
    std::fs::write(&spec, text).unwrap();
    let folder = home.flow.rounds_dir(ticket);
    std::fs::create_dir_all(&folder).unwrap();
    for item in rounds {
        std::fs::write(folder.join(&item.file_name), &item.text).unwrap();
    }
    home.flow.git(&home.flow.board, &["add", "-A"]);
    home.flow.git(&home.flow.board, &["commit", "-qm", "review fixture"]);
}

fn confirmation(id: &str, status: &str, round: u64) -> String {
    pm_core::review_contract::render_pm_review_confirmation_section(&[(
        round,
        pm_core::review::MachineConfirmation { id: id.into(), status: status.into(), command: "git --version".into(), observed: "rc=0\ngit version".into(), round },
    )])
}

/// `test_review_accepted_cli_dispatch_renders_success_and_prescribes_pending`, `test_review_accepted_cli_ignores_a_pending_seed_round`,
/// `test_review_accepted_cli_blocks_on_round_gap` — 수락한 지적 렌더, 빈 양식 라운드는 판정에서 빠지고, 순번 빈틈은 `unsealed`.
#[test]
fn review_accepted_renders_and_blocks_on_gaps() {
    let home = DelegateHome::new("dsub-accepted");
    let (spec, mut rounds) = review_fixture::accepted_ticket("git --version", "git version");
    let seed = pm_core::round_form::render_round_form("code-reviewer", &spec, "2026-12-10", Some((2, "developer")), &rounds, None).expect("code-reviewer 빈 양식");
    rounds.push(review_fixture::round(3, "code-reviewer", seed.text));
    install_review(&home, "T-0001", &spec, &rounds);
    let run = home.pm(&["review", "accepted", "--ticket", "T-0001"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.starts_with("## PM 이 수락한 리뷰 지적 — T-0001\n"), "{}", run.out);
    assert!(run.out.contains("F-001"), "{}", run.out);
    std::fs::rename(home.flow.rounds_dir("T-0001").join("02-developer.md"), home.flow.rounds_dir("T-0001").join("04-developer.md")).unwrap();
    let gap = home.pm(&["review", "accepted", "--ticket", "T-0001"]);
    assert_eq!(gap.code, 1);
    assert!(gap.err.starts_with("오류: review accepted 거부[unsealed]: [round-gap] 순번 빈틈(삭제 의심): "), "{}", gap.err);
    assert!(gap.err.contains("\n  · "), "{}", gap.err);
    let closed = home.pm(&["review", "accepted", "--ticket", "T-0003"]);
    assert_eq!((closed.code, closed.err.as_str()), (1, "오류: review accepted 실패: review accepted는 open/claimed 티켓만 허용: T-0003 in blocked/\n"));
    let missing = home.pm(&["review", "verify-template", "--ticket", "T-0099"]);
    assert_eq!((missing.code, missing.err.as_str()), (1, "오류: review verify-template 실패: ticket not found: T-0099\n"));
}

/// `test_verify_template_cli_rc0_on_full_coverage_and_rc1_on_missing`, `test_shape1_all_resolved_renders_one_block_for_every_accepted_id`,
/// `test_shape4_missing_row_is_rc1_but_the_resolved_skeleton_is_still_rendered`,
/// `test_unfilled_placeholder_row_is_treated_as_negligence_not_as_a_declaration`, `test_review_verify_template_cli_ignores_a_pending_seed_round`.
#[test]
fn verify_template_full_coverage_and_missing() {
    let home = DelegateHome::new("dsub-verify");
    let (spec, rounds) = review_fixture::accepted_ticket("git --version", "git version");
    install_review(&home, "T-0001", &spec, &rounds);
    let full = home.pm(&["review", "verify-template", "--ticket", "T-0001"]);
    assert_eq!((full.code, full.err.as_str()), (0, ""), "{}", full.err);
    assert_eq!(full.out.matches("```pm-review-confirmation-v1").count(), 1, "{}", full.out);
    let reviewer = review_fixture::round(1, "code-reviewer", review_fixture::reviewer_round_text(&[review_fixture::finding("F-001"), review_fixture::finding("F-002")]));
    let spec = review_fixture::disposition_block(1, vec![review_fixture::decision("F-001", "accepted", None), review_fixture::decision("F-002", "accepted", None)]);
    let developer = review_fixture::round(2, "developer", review_fixture::developer_round_text(vec![review_fixture::verify_row("F-001", "git --version", "git version", true, "")]));
    install_review(&home, "T-0002", &spec, &[reviewer, developer]);
    let missing = home.pm(&["review", "verify-template", "--ticket", "T-0002"]);
    assert_eq!(missing.code, 1);
    assert!(missing.out.contains("\"F-001\""), "{}", missing.out);
    assert!(missing.err.starts_with("오류: verify 행이 없는 accepted finding(자리표시자 그대로 포함): F-002 — "), "{}", missing.err);
}

/// `test_shape2_gap_report_does_not_block_the_resolved_finding`, `test_shape3_all_gap_reports_render_nothing_and_still_succeed`,
/// `test_shape8_gap_row_carries_forward_when_the_next_round_is_silent`, `test_unfilled_seed_row_in_a_later_round_buries_the_earlier_gap_row`
/// — 빈틈 보고는 안내 줄과 종료 0, 렌더할 것이 없으면 표준 출력이 비어 있다.
#[test]
fn verify_template_gap_reports() {
    let home = DelegateHome::new("dsub-gap");
    let reviewer = review_fixture::round(1, "code-reviewer", review_fixture::reviewer_round_text(&[review_fixture::finding("F-001")]));
    let spec = review_fixture::disposition_block(1, vec![review_fixture::decision("F-001", "accepted", None)]);
    let developer = review_fixture::round(2, "developer", review_fixture::developer_round_text(vec![review_fixture::verify_row("F-001", "", "수정 방법이 모자람", false, "prescription-gap")]));
    install_review(&home, "T-0001", &spec, &[reviewer, developer]);
    let run = home.pm(&["review", "verify-template", "--ticket", "T-0001"]);
    assert_eq!((run.code, run.out.as_str()), (0, ""), "{}", run.err);
    assert_eq!(
        run.err,
        "안내: F-001 는 빈틈 보고(reason=prescription-gap) 상태입니다 — 선언 round=2 · 요지: 수정 방법이 모자람 · 수정 방법을 보강한 뒤 다음 fix 라운드로 보내세요(이번 라운드 무활동은 정상 산출입니다)\n"
    );
}

/// `test_shape9_row_past_the_confirmation_cursor_is_stale_and_rc1`, `test_shape6_confirmed_ids_leave_both_the_render_and_the_seed_alone`,
/// `test_shape5_split_rounds_render_one_block_per_source_round_ascending`, `test_verify_template_cli_honors_explicit_round` — 확인 커서를
/// 지난 선언은 stale 종료 1, `--round` 는 그 developer 라운드만, 없는 라운드는 malformed.
#[test]
fn verify_template_stale_and_explicit_round() {
    let home = DelegateHome::new("dsub-stale");
    let (spec, rounds) = review_fixture::accepted_ticket("git --version", "git version");
    install_review(&home, "T-0001", &format!("{spec}\n{}", confirmation("F-001", "unresolved", 2)), &rounds);
    let stale = home.pm(&["review", "verify-template", "--ticket", "T-0001"]);
    assert_eq!((stale.code, stale.out.as_str()), (1, ""));
    assert!(stale.err.starts_with("오류: 확인 창을 지난 verify 행: F-001(선언 round=2 ≤ 확인 커서=2) — "), "{}", stale.err);
    let (spec, rounds) = review_fixture::accepted_ticket("git --version", "git version");
    install_review(&home, "T-0002", &spec, &rounds);
    let explicit = home.pm(&["review", "verify-template", "--ticket", "T-0002", "--round", "2"]);
    assert_eq!(explicit.code, 0, "{}", explicit.err);
    let absent = home.pm(&["review", "verify-template", "--ticket", "T-0002", "--round", "5"]);
    assert_eq!(absent.code, 1);
    assert!(absent.err.starts_with("오류: review verify-template 거부[malformed]: developer ordinal=5 라운드가 없습니다\n  · "), "{}", absent.err);
}

/// `test_review_accepted_over_a_cluster_concatenates_per_ticket_output` — 묶음이면 멤버마다 `# <티켓>` 과 렌더, 종료 코드는 최댓값.
/// 멤버 없는 묶음은 A50 글.
#[test]
fn review_over_a_cluster_concatenates_members() {
    let home = DelegateHome::new("dsub-rcluster");
    open_cluster(&home);
    for ticket in ["T-0001", "T-0002"] {
        let (spec, rounds) = review_fixture::accepted_ticket("git --version", "git version");
        install_review(&home, ticket, &spec, &rounds);
    }
    let run = home.pm(&["review", "accepted", "--cluster", "C-two"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.starts_with("# T-0001\n## PM 이 수락한 리뷰 지적 — T-0001\n"), "{}", run.out);
    assert!(run.out.contains("# T-0002\n## PM 이 수락한 리뷰 지적 — T-0002\n"), "{}", run.out);
    let disposition = home.pm(&["review", "disposition-template", "--cluster", "C-two"]);
    assert_eq!(disposition.out.matches("# T-000").count(), 2, "{}", disposition.out);
    let none = home.pm(&["review", "accepted", "--cluster", "C-none"]);
    assert_eq!(
        (none.code, none.err.as_str()),
        (1, "오류: 클러스터 멤버가 없습니다: C-none — `board.py cluster show C-none` 로 묶음 기록을 확인하세요\n")
    );
}

/// D7 — 묶음 review 에서 라운드 파일을 읽지 못하면 엔진 오류로 멈춘다(Python 은 그 멤버 실패 줄 뒤 다음 멤버).
#[cfg(unix)]
#[test]
fn unreadable_round_file_is_an_engine_error() {
    use std::os::unix::fs::PermissionsExt;
    let home = DelegateHome::new("dsub-unread");
    open_cluster(&home);
    let (spec, rounds) = review_fixture::accepted_ticket("git --version", "git version");
    install_review(&home, "T-0001", &spec, &rounds);
    let file = home.flow.rounds_dir("T-0001").join("02-developer.md");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&file).is_ok() {
        return; // 권한을 무시하는 사용자(root)에서는 재현할 수 없다.
    }
    let run = home.pm(&["review", "accepted", "--cluster", "C-two"]);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[엔진 오류] PermissionError: "), "{}", run.err);
    assert!(!run.out.contains("# T-0002"), "{}", run.out);
}

// ── rounds resolve ──────────────────────────────────────────────────────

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

/// `test_resolve_cluster_completes_without_internal_record`, `test_resolve_identity_accepts_task_and_repo_slot_execution`,
/// `test_resolve_cluster_skips_a_member_whose_review_passed_clean`, `test_resolve_cluster_is_scoped_to_the_machine_evidence_disposition`
/// — 멤버마다 확인 명령을 돌려 기입하고 완료 판정을 다시 본다. 깨끗한 멤버는 무대상. `--task` 만과 `--task --repo --slot` 둘 다 받는다.
#[test]
fn resolve_writes_confirmations_and_rechecks_completion() {
    for identity in [&["--task", "t1"][..], &["--task", "t1", "--repo", "code", "--slot", "1"]] {
        let home = DelegateHome::new("dsub-resolve");
        bound_cluster(&home);
        let (spec, rounds) = review_fixture::accepted_ticket("git --version", "git version");
        install_review(&home, "T-0001", &spec, &rounds);
        install_review(&home, "T-0002", "", &[review_fixture::round(1, "code-reviewer", review_fixture::reviewer_round_text(&[]))]);
        let mut args = vec!["rounds", "resolve", "--cluster", "C-two", "--pm-verified"];
        args.extend_from_slice(identity);
        let run = home.pm(&args);
        assert_eq!(run.code, 0, "{identity:?}: {}{}", run.out, run.err);
        let tree = tree(&home);
        assert!(run.out.contains(&format!("T-0001: 기계 확인 1건 기입 (미해소 0) · 실행 트리={tree}\n")), "{}", run.out);
        assert!(run.out.contains("T-0002: 처분할 남은 리뷰 지적 없음(must-fix 0건) — 무대상\n"), "{}", run.out);
        assert!(home.flow.board_log().contains(&"pm-review confirmation T-0001".to_string()), "{:?}", home.flow.board_log());
        assert!(!home.flow.home.join(".project_manager").join(".local").join("internal_review_rounds.json").exists());
    }
}

/// `test_resolve_retry_merges_pm_owned_row_into_partial_same_round_and_completes`,
/// `test_resolve_cluster_closes_strict_pm_owned_findings_without_reviewer_or_command` — PM 소유 행만 남은 재실행은 명령 없이 같은 round
/// 블록에 합쳐 닫는다.
#[test]
fn resolve_retry_merges_the_pm_owned_row() {
    let home = DelegateHome::new("dsub-pmowned");
    bound_cluster(&home);
    let (spec, rounds) = review_fixture::partially_confirmed_pm_owned_ticket();
    install_review(&home, "T-0001", &spec, &rounds);
    install_review(&home, "T-0002", "", &[review_fixture::round(1, "code-reviewer", review_fixture::reviewer_round_text(&[]))]);
    let run = home.pm(&["rounds", "resolve", "--cluster", "C-two", "--pm-verified", "--task", "t1"]);
    assert_eq!(run.code, 0, "{}{}", run.out, run.err);
    assert!(run.out.contains("T-0001: 기계 확인 0건 + PM-owned terminal 확인 1건 기입 (미해소 0)"), "{}", run.out);
    let text = std::fs::read_to_string(home.flow.board.join("tickets").join("open").join("T-0001-t.md")).unwrap();
    assert_eq!(text.matches("```pm-review-confirmation-v1").count(), 1, "{text}");
}

/// `test_t0930_confirmation_unbound`, `test_t0929_finish_confirmation_explicit_wrong_branch_refused`,
/// `test_confirmation_tree_must_be_the_cluster_branch` — 묶음이 브랜치에 묶이지 않았거나 트리가 묶음 브랜치가 아니면 기입 전에 거절,
/// 정체성이 없으면 트리를 정하지 못한다.
#[test]
fn resolve_refuses_trees_off_the_cluster_branch() {
    let home = DelegateHome::new("dsub-tree");
    open_cluster(&home);
    let (spec, rounds) = review_fixture::accepted_ticket("git --version", "git version");
    install_review(&home, "T-0001", &spec, &rounds);
    let unbound = home.pm(&["rounds", "resolve", "--cluster", "C-two", "--pm-verified", "--task", "t1"]);
    assert_eq!(unbound.code, 1);
    assert!(unbound.err.starts_with("오류: C-two는 제품 브랜치에 연결되지 않은 묶음 기록이다."), "{}", unbound.err);
    let anonymous = home.pm(&["rounds", "resolve", "--cluster", "C-two", "--pm-verified"]);
    assert_eq!(anonymous.code, 1);
    assert!(anonymous.err.starts_with("오류: 확인 커맨드를 돌릴 코드 트리를 해소하지 못했습니다: C-two — "), "{}", anonymous.err);
    bound_cluster(&home);
    home.flow.git(&home.flow.tree, &["checkout", "-q", "-b", "other"]);
    let wrong = home.pm(&["rounds", "resolve", "--cluster", "C-two", "--pm-verified", "--task", "t1", "--repo", "code", "--slot", "1"]);
    assert_eq!(wrong.code, 1, "{}", wrong.err);
    assert!(wrong.err.starts_with("오류: "), "{}", wrong.err);
    let spec_text = std::fs::read_to_string(home.flow.board.join("tickets").join("open").join("T-0001-t.md")).unwrap();
    assert!(!spec_text.contains("PM 기계 확인"), "{spec_text}");
    let none = home.pm(&["rounds", "resolve", "--cluster", "C-none", "--pm-verified"]);
    assert_eq!((none.code, none.err.as_str()), (1, "오류: 클러스터 멤버가 없습니다: C-none — `board.py cluster show C-none` 로 묶음 기록을 확인하세요\n"));
}

// ── changelog material ─────────────────────────────────────────────────

fn done_ticket(home: &DelegateHome, id: &str, completed: &str) {
    std::fs::write(
        home.flow.board.join(format!("tickets/done/{id}-t.md")),
        format!("---\nid: {id}\ntitle: 제목 {id}\nstatus: done\ncompleted_at: '{completed}'\n---\n# {id}\n\n## 목표\n새 명령 신설.\n\n## 결정\n- 기본값\n\n## 완료 조건 (Definition of Done)\n- [ ] 출하\n"),
    )
    .unwrap();
}

/// `test_material_refuses_a_missing_code_checkout_coordinate`, `test_material_refuses_a_code_checkout_that_is_not_a_local_directory`,
/// `test_material_refuses_an_unresolvable_rev`, `test_material_leaves_the_board_untouched`.
#[test]
fn changelog_material_refusals_and_output() {
    let home = DelegateHome::new("dsub-changelog");
    let conf = home.flow.home.join(".project_manager").join("local.conf");
    let run = home.pm(&["changelog", "material", "--since", "HEAD"]);
    assert_eq!(run.code, 1);
    assert_eq!(
        run.err,
        format!("오류: changelog material 실패: 코드 체크아웃을 해소하지 못했습니다 — {}/.project_manager/local.conf 의 `upstream.path=` 가 비어 있습니다\n", home.flow.home.display())
    );
    home.add_conf("upstream.path=nope");
    let run = home.pm(&["changelog", "material", "--since", "HEAD"]);
    assert!(run.err.starts_with("오류: changelog material 실패: 코드 체크아웃이 로컬 디렉터리가 아닙니다: nope — "), "{}", run.err);
    std::fs::write(&conf, format!("upstream.path={}\n", home.flow.tmp.join("src").display())).unwrap();
    let run = home.pm(&["changelog", "material", "--since", "no-such-rev"]);
    assert!(run.err.starts_with("오류: changelog material 실패: rev 를 해소하지 못했습니다: no-such-rev (체크아웃 "), "{}", run.err);
    done_ticket(&home, "T-0007", "2099-01-01T00:00:00+00:00");
    done_ticket(&home, "T-0008", "2000-01-01T00:00:00+00:00");
    let before = state(&home);
    let run = home.pm(&["changelog", "material", "--since", "HEAD"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(run.out.starts_with("## T-0007 — 제목 T-0007\n- 완료: 2099-01-01T00:00:00+00:00\n"), "{}", run.out);
    assert!(!run.out.contains("T-0008"), "{}", run.out);
    assert_eq!(state(&home), before);
}

/// D12 — 코드 체크아웃이 `.git` 없는 대여 슬롯이면 git 앞에서 엔진 오류(Python 은 PM 홈 저장소의 시각을 쓴다).
#[test]
fn changelog_slot_without_git_is_refused() {
    let home = DelegateHome::new("dsub-clslot");
    home.add_conf(&format!("upstream.path={}", home.flow.tree.display()));
    std::fs::remove_file(home.flow.tree.join(".git")).unwrap();
    let run = home.pm(&["changelog", "material", "--since", "HEAD"]);
    assert_eq!(run.code, 1);
    assert!(run.err.starts_with("[엔진 오류] "), "{}", run.err);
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
    assert!(run.out.ends_with(&format!("ticket prepare: C-two 리뷰 라운드 2건 · run-dir={run_dir} · 프롬프트={prompt}\n  돌려받기: pm_delegate.py ticket collect --copy {run_dir} --cwd {tree}\n")), "{}", run.out);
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

/// D6 — 확인 명령이 도는 중 Ctrl+C 한 번이면 트리를 끊고 종료 130, 기입하지 않는다(Python 은 traceback 과 −2).
#[cfg(unix)]
#[test]
fn interrupted_resolve_exits_130() {
    use std::os::unix::fs::PermissionsExt;
    let home = DelegateHome::new("dsub-sigint");
    bound_cluster(&home);
    let script = home.flow.tmp.join("slow-confirm.sh");
    let started = home.flow.tmp.join("slow-started");
    std::fs::write(&script, format!("#!/bin/sh\nsleep 30 &\necho $! > '{}'\nwait\n", started.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (spec, rounds) = review_fixture::accepted_ticket(&script.display().to_string(), "never");
    install_review(&home, "T-0001", &spec, &rounds);
    let child = home.command(&["rounds", "resolve", "--cluster", "C-two", "--pm-verified", "--task", "t1"], &[]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let begun = std::time::Instant::now();
    while !started.exists() {
        assert!(begun.elapsed() < std::time::Duration::from_secs(20), "확인 명령이 시작되지 않았다");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(130), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(begun.elapsed() < std::time::Duration::from_secs(20));
    let grandchild = std::fs::read_to_string(&started).unwrap().trim().to_string();
    let gone = || {
        let stat = std::fs::read_to_string(format!("/proc/{grandchild}/stat")).unwrap_or_default();
        stat.is_empty() || stat.rsplit_once(") ").is_some_and(|(_, rest)| rest.starts_with('Z'))
    };
    let waited = std::time::Instant::now();
    while !gone() {
        assert!(waited.elapsed() < std::time::Duration::from_secs(10), "손자 {grandchild} 가 남았다");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let spec_text = std::fs::read_to_string(home.flow.board.join("tickets").join("open").join("T-0001-t.md")).unwrap();
    assert!(!spec_text.contains("PM 기계 확인"), "{spec_text}");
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

/// `test_all_three_entry_points_report_the_identical_rejection_reason`(R4-09 이 넘김) — 설계 근거 없는 developer 준비를 세 진입점
/// (`ticket prepare`, 평면 실행의 자동 준비, `board section-add`)이 같은 사유 글로 거절한다(판정이 한 함수에만 있다).
#[test]
fn three_entry_points_report_the_same_design_refusal() {
    let home = DelegateHome::new("dsub-entry");
    home.conf(OPENCODE_CONF);
    for ticket in ["T-0001", "T-0002"] {
        let spec = home.flow.board.join(format!("tickets/open/{ticket}-t.md"));
        std::fs::write(&spec, delegate_support::copy_flow::spec_text(ticket, "open").replace("design: done\n", "")).unwrap();
    }
    // 진입점 3 은 묶음 기록이 없는 티켓의 길이다(두 길의 정의역이 겹치지 않아 대상 티켓이 다르다).
    std::fs::write(
        home.flow.board.join("tickets").join("open").join("T-0007-t.md"),
        delegate_support::copy_flow::spec_text("T-0007", "open").replace("design: done\n", "").replace("cluster: C-gen\n", ""),
    )
    .unwrap();
    home.flow.git(&home.flow.board, &["add", "-A"]);
    home.flow.git(&home.flow.board, &["commit", "-qm", "no design"]);
    for ticket in ["T-0001", "T-0002"] {
        assert_eq!(prepare(&home, ticket, "architect", &[MARK_OPENCODE]).code, 0);
    }
    let first = prepare(&home, "T-0001", "developer", &[MARK_OPENCODE]);
    assert_eq!(first.code, 1, "{}", first.err);
    let message = first.err.strip_prefix("오류: ticket prepare 실패: ").unwrap().trim_end().to_string();
    assert!(message.starts_with("developer 라운드 준비 거부 — "), "{message}");
    let tree = tree(&home);
    let prompt = home.prompt.display().to_string();
    let flat = home.pm_with(&["--role", "developer", "--ticket", "T-0002", "--cwd", &tree, "--prompt-file", &prompt], &[MARK_OPENCODE]);
    assert_eq!(flat.code, 1, "{}", flat.err);
    assert!(flat.err.contains(&message), "{}", flat.err);
    assert_eq!(home.calls(), 0);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_pm"))
        .env_clear()
        .envs(home.env())
        .current_dir(&home.flow.home)
        .arg("--home")
        .arg(&home.flow.home)
        .args(["board", "section-add", "T-0007", "--role", "developer"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&output.stderr).trim_end(), format!("cannot section-add: {message}"));
}
