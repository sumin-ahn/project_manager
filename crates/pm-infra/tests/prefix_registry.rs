//! 다음 ID·등록 접두·접두 해소·접두 출처 셋과 새 접두 승인 확인 — Python `test_board_multipm.py`·`test_board_per_repo.py`·
//! `test_user_ack_creation_checks.py`·`test_identity_args.py`·`test_board_root.py` 의 함수 시험(이름 그대로). R2-09 가 넘긴
//! `next_id_*` 11·`next_prefixed_id_*` 3·`registered_prefixes_*` 4 를 포함한다.
//!
//! 홈은 인라인(`.project_manager/wiki/tickets`), 등록부는 `.project_manager/areas.md`. 임시 폴더는 버려질 때 지운다.

use pm_core::exit::PmError;
use pm_infra::areas_store::{id_prefix, registered_prefixes, registered_repo_names, NewAreaRow};
use pm_infra::lease_store::task_prefix;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::home_at;
use pm_infra::prefix_registry::{known_prefixes, moved_prefix, prefix_target_snapshot, require_prefix_user_ack, scan_prefix_tickets, PrefixSourceError};
use pm_infra::ticket_store::next_id;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
const AREAS_HEAD: &str = "# Area Registry\n\n| repo | prefix | git | verify | owner | base | protected | area_owner | ci | ask | release |\n|---|---|---|---|---|---|---|---|---|---|---|\n";

struct Board {
    root: PathBuf,
}

impl Drop for Board {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.root.parent().unwrap());
    }
}

impl Board {
    fn new() -> Board {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("prefixreg-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("proj");
        for status in ["open", "claimed", "blocked", "done"] {
            std::fs::create_dir_all(root.join(".project_manager/wiki/tickets").join(status)).unwrap();
        }
        std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
        Board { root }
    }

    fn seed(&self, tid: &str, status: &str) {
        self.seed_named(&format!("{tid}-slug.md"), tid, status);
    }

    fn seed_text(&self, name: &str, text: &str) {
        std::fs::write(self.root.join(".project_manager/wiki/tickets/open").join(name), text).unwrap();
    }

    fn seed_named(&self, name: &str, id: &str, status: &str) {
        let path = self.root.join(".project_manager/wiki/tickets").join(status).join(name);
        std::fs::write(path, format!("---\nid: {id}\ntitle: seed\nstatus: {status}\n---\n# seed\n")).unwrap();
    }

    fn next(&self, prefix: Option<&str>) -> String {
        next_id(&home_at(&self.root, None, None).unwrap(), &null_out(), prefix).unwrap()
    }

    /// 등록부 행 `(repo, prefix)`.
    fn areas(&self, rows: &[(&str, &str)]) {
        let body: String = rows.iter().map(|(repo, prefix)| format!("| {repo} | {prefix} |  |  | alice |  |  |  |\n")).collect();
        std::fs::write(self.root.join(".project_manager/areas.md"), format!("{AREAS_HEAD}{body}")).unwrap();
    }

    fn areas_text(&self, text: &str) {
        std::fs::write(self.root.join(".project_manager/areas.md"), text).unwrap();
    }

    fn prefix(&self, override_: Option<&str>) -> Option<String> {
        id_prefix(&home_at(&self.root, None, None).unwrap(), override_).unwrap()
    }

    fn registered(&self) -> BTreeSet<String> {
        registered_prefixes(&home_at(&self.root, None, None).unwrap()).unwrap()
    }

    fn home(&self) -> pm_core::home::Home {
        home_at(&self.root, None, None).unwrap()
    }

    /// 접두 출처 셋의 접두 이름(Python `known_prefixes` 의 frozenset).
    fn known(&self) -> BTreeSet<String> {
        match known_prefixes(&self.home(), &null_out()) {
            Ok(inventory) => inventory.into_iter().map(|(prefix, _)| prefix).collect(),
            Err(PrefixSourceError::Unreadable(cause)) => panic!("출처를 믿을 수 없음: {cause}"),
            Err(PrefixSourceError::Engine(error)) => panic!("엔진 오류: {error:?}"),
        }
    }

    /// 대여 기록 `{"leases": [], "tasks": [{"name": "job", "prefix": <prefix>}]}`.
    fn task(&self, prefix: &str) {
        std::fs::write(
            self.root.join(".project_manager/.local/worktree-leases.json"),
            format!("{{\"leases\": [], \"tasks\": [{{\"name\": \"job\", \"prefix\": \"{prefix}\"}}]}}"),
        )
        .unwrap();
    }

    /// 승인 확인의 거절 글(통과하면 실패).
    fn ack_rejection(&self, prefix: &str, user_ack: Option<&str>) -> String {
        match require_prefix_user_ack(&self.home(), &null_out(), prefix, user_ack, "test") {
            Err(PmError::Reject(text)) => text,
            other => panic!("거절이어야 한다: {other:?}"),
        }
    }

    fn lease(&self, session: &str, repo: &str) {
        std::fs::write(
            self.root.join(".project_manager/.local/worktree-leases.json"),
            format!("{{\"leases\": [{{\"slot\": \"work/{session}\", \"repo\": \"{repo}\", \"session\": \"{session}\", \"state\": \"leased\"}}]}}"),
        )
        .unwrap();
    }
}

fn null_out() -> Out {
    let sink = || Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 };
    Out::new(sink(), sink())
}

/// 머리말 YAML 이 깨진 티켓(`load_ticket` 실패).
const BROKEN_TICKET: &str = "---\nid: [unterminated\n---\n";

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

// ── 다음 ID(R2-09 가 넘김) ───────────────────────────────────────────────

#[test]
fn next_id_solo_first_is_four_digit() {
    assert_eq!(Board::new().next(None), "T-0001");
}

#[test]
fn a_new_prefix_starts_with_four_digits() {
    assert_eq!(Board::new().next(Some("PAY")), "T-PAY-0001");
}

#[test]
fn next_id_solo_increments() {
    let board = Board::new();
    board.seed("T-0007", "open");
    assert_eq!(board.next(None), "T-0008");
}

#[test]
fn next_id_prefixed_increments() {
    let board = Board::new();
    board.seed("T-PAY-005", "open");
    assert_eq!(board.next(Some("PAY")), "T-PAY-006");
}

#[test]
fn next_id_counts_across_status_dirs() {
    let board = Board::new();
    board.seed("T-0003", "done");
    board.seed("T-0009", "claimed");
    assert_eq!(board.next(None), "T-0010");
}

#[test]
fn next_id_solo_multi_disjoint() {
    let board = Board::new();
    board.seed("T-0009", "open");
    board.seed("T-PAY-001", "open");
    assert_eq!((board.next(None), board.next(Some("PAY"))), ("T-0010".to_string(), "T-PAY-002".to_string()));
}

#[test]
fn next_id_legacy_regex_ignores_prefixed_files() {
    let board = Board::new();
    board.seed("T-PAY-001", "open");
    board.seed("T-PAY-002", "open");
    assert_eq!(board.next(None), "T-0001");
}

#[test]
fn next_id_distinct_prefixes_disjoint() {
    let board = Board::new();
    for tid in ["T-PAY-001", "T-PAY-002", "T-ACC-001"] {
        board.seed(tid, "open");
    }
    assert_eq!((board.next(Some("PAY")), board.next(Some("ACC"))), ("T-PAY-003".to_string(), "T-ACC-002".to_string()));
}

#[test]
fn next_id_case_fold_continues_existing_series() {
    let board = Board::new();
    board.seed("T-AAA-003", "open");
    assert_eq!((board.next(Some("aaa")), board.next(Some("AAA"))), ("T-AAA-004".to_string(), "T-AAA-004".to_string()));
}

#[test]
fn next_id_lowercase_and_legacy_unaffected() {
    let board = Board::new();
    board.seed("T-pay-005", "open");
    assert_eq!(board.next(Some("pay")), "T-pay-006");
    board.seed("T-0009", "open");
    assert_eq!(board.next(None), "T-0010");
}

#[test]
fn next_id_substring_prefix_boundary() {
    let board = Board::new();
    board.seed("T-ABC-001", "open");
    board.seed("T-ABC-002", "open");
    assert_eq!(board.next(Some("AB")), "T-AB-0001");
    board.seed("T-AB-005", "open");
    assert_eq!((board.next(Some("AB")), board.next(Some("ABC"))), ("T-AB-006".to_string(), "T-ABC-003".to_string()));
}

#[test]
fn next_prefixed_id_follows_frontmatter_not_the_filename_case() {
    let board = Board::new();
    board.seed_named("T-AAA-001-seed.md", "T-aaa-001", "open");
    assert_eq!((board.next(Some("aaa")), board.next(Some("AAA"))), ("T-aaa-002".to_string(), "T-aaa-002".to_string()));
}

#[test]
fn next_prefixed_id_falls_back_to_the_filename_for_a_broken_id() {
    let board = Board::new();
    board.seed_named("T-AAA-007-seed.md", "쓰레기값", "open");
    assert_eq!(board.next(Some("AAA")), "T-AAA-008");
}

#[test]
fn next_prefixed_id_is_stable_across_case_split_pollution() {
    let board = Board::new();
    board.seed("T-AAA-001", "open");
    board.seed_named("T-aaa-001-other.md", "T-aaa-001", "open");
    assert_eq!(board.next(Some("aaa")), "T-AAA-002");
    assert_eq!(board.next(Some("AAA")), "T-AAA-002");
}

// ── 등록 접두(R2-09 가 넘김 포함) ────────────────────────────────────────

#[test]
fn registered_prefixes_absent_registry_is_empty() {
    assert!(Board::new().registered().is_empty());
}

#[test]
fn registered_prefixes_parses_rows_excluding_header() {
    let board = Board::new();
    board.areas_text("# Area Registry\n\n| prefix | area | owner |\n|---|---|---|\n| PAY | 결제 | alice |\n| ACC | 정산 | bob |\n");
    assert_eq!(board.registered(), set(&["PAY", "ACC"]));
}

#[test]
fn registered_prefixes_empty_registry_body() {
    let board = Board::new();
    board.areas_text("# Area Registry\n\n| prefix | area | owner |\n|---|---|---|\n");
    assert!(board.registered().is_empty());
}

#[test]
fn registered_prefixes_ignores_empty_prefix_rows() {
    let board = Board::new();
    board.areas(&[("svc", "")]);
    assert!(board.registered().is_empty());
    assert_eq!(registered_repo_names(&home_at(&board.root, None, None).unwrap()).unwrap(), set(&["svc"]));
}

#[test]
fn registered_prefixes_new_schema() {
    let board = Board::new();
    board.areas_text("# Area Registry\n\n| repo | prefix | git | verify | owner |\n|---|---|---|---|---|\n| service-a | PAY | git@example.com:me/a.git | command: pytest -q | alice |\n| service-b | ACC | git@example.com:me/b.git | command: go test ./... | bob |\n");
    assert_eq!(board.registered(), set(&["PAY", "ACC"]));
}

/// 옛 스키마(prefix 칸이 첫 칸)도 머리 이름으로 칸을 찾으므로 그대로 읽힌다(옛 형식 전용 갈래가 없어도 같은 결과).
#[test]
fn registered_prefixes_old_schema_backcompat() {
    let board = Board::new();
    board.areas_text("# Area Registry\n\n| prefix | area | owner |\n|---|---|---|\n| PAY | 결제 | alice |\n| ACC | 정산 | bob |\n");
    assert_eq!(board.registered(), set(&["PAY", "ACC"]));
}

#[test]
fn empty_prefix_areas_next_id_stays_legacy() {
    let board = Board::new();
    board.areas(&[("project_manager", "")]);
    assert_eq!(board.prefix(None), None);
    assert_eq!(board.next(None), "T-0001");
}

// ── 접두 해소 `id_prefix` ───────────────────────────────────────────────

#[test]
fn id_prefix_override_wins() {
    let board = Board::new();
    board.areas(&[("acc", "ACC")]);
    assert_eq!(board.prefix(Some("PAY")).as_deref(), Some("PAY"));
}

#[test]
fn id_prefix_none_when_unset() {
    let board = Board::new();
    assert_eq!(board.prefix(None), None);
}

#[test]
fn id_prefix_single_registered_repo_count_based() {
    let board = Board::new();
    board.areas(&[("pay", "PAY")]);
    assert_eq!(board.prefix(None).as_deref(), Some("PAY"));
}

#[test]
fn id_prefix_multi_repo_ambiguous_returns_none() {
    let board = Board::new();
    board.areas(&[("pay", "PAY"), ("ship", "SHIP")]);
    assert_eq!(board.prefix(None), None);
}

#[test]
fn id_prefix_session_derivation_non_slot_form_skips() {
    let board = Board::new();
    board.areas(&[("pay", "PAY")]);
    board.lease("pm", "pay");
    assert_eq!(board.prefix(None).as_deref(), Some("PAY"));
}

#[test]
fn id_prefix_session_repo_unregistered_falls_through() {
    let board = Board::new();
    board.areas(&[("pay", "PAY")]);
    board.lease("other_1", "other");
    assert_eq!(board.prefix(None).as_deref(), Some("PAY"));
}

#[test]
fn id_prefix_override_resolves_registered_canonical_case() {
    let board = Board::new();
    board.areas(&[("AAA", "AAA")]);
    assert_eq!(board.prefix(Some("aaa")).as_deref(), Some("AAA"));
    assert_eq!(board.prefix(Some("AAA")).as_deref(), Some("AAA"));
    assert_eq!(board.prefix(Some("zzz")).as_deref(), Some("zzz"));
}

// ── 접두 출처 셋과 승인 확인(test_user_ack_creation_checks.py) ──────────────

#[test]
fn known_prefixes_areas_source_alone() {
    let board = Board::new();
    board.areas(&[("area", "AREA")]);
    assert_eq!(board.known(), set(&["AREA"]));
}

#[test]
fn known_prefixes_ticket_source_alone() {
    let board = Board::new();
    board.seed("T-TICKET-001", "open");
    assert_eq!(board.known(), set(&["TICKET"]));
}

#[test]
fn known_prefixes_task_source_alone() {
    let board = Board::new();
    board.task("TASK");
    assert_eq!(board.known(), set(&["TASK"]));
}

/// 지난 번호도 센다. 쓰는 티켓이 없으면 표기도 지난 번호의 것이고, 자릿수는 가장 큰 번호의 것이다.
#[test]
fn next_number_counts_former_numbers() {
    let board = Board::new();
    board.seed_text("T-0003-a.md", "---\nid: T-0003\ntitle: a\nstatus: open\nformerly: [T-Pay-0012, T-0009]\n---\n");
    assert_eq!((board.next(Some("pay")), board.next(None)), ("T-pay-0013".to_string(), "T-0010".to_string()));
    board.seed("T-PAY-001", "done");
    assert_eq!(board.next(Some("pay")), "T-PAY-0013");
}

/// 다른 PC 가 프리픽스를 바꾸면 옛것은 이 PC 의 task 행에만 남는다. 새 프리픽스로 본다.
#[test]
fn a_prefix_renamed_on_another_pc_is_not_revived() {
    let board = Board::new();
    board.task("pay");
    board.seed_text("T-mall-001-a.md", "---\nid: T-mall-001\ntitle: a\nstatus: open\nformerly: [T-pay-001]\n---\n");
    assert_eq!(board.known(), set(&["mall"]));
    let text = board.ack_rejection("pay", None);
    assert!(text.contains("새 prefix 'pay' 신설"), "{text}");
    let (tickets, _) = scan_prefix_tickets(&board.home(), &null_out()).unwrap();
    assert_eq!((moved_prefix(&tickets, "PAY"), moved_prefix(&tickets, "mall"), moved_prefix(&tickets, "shop")), (Some(Some("mall".to_string())), None, None));
    // 그 접두의 티켓이 남아 있으면 쓰고 있는 접두다.
    board.seed("T-pay-002", "open");
    assert_eq!(board.known(), set(&["mall", "pay"]));
}

/// 세 출처의 비지 않은 조합 일곱 — 같은 표기(`AAA`)만 있으면 정본 하나로 통과, 둘 이상 출처에 표기가 갈리면(네 조합) 거절.
#[test]
fn three_source_subset_matrix_single_case_passes_and_split_case_fails() {
    const SOURCES: [&str; 3] = ["areas", "tickets", "tasks"];
    let mut single_case_passes = 0;
    let mut split_case_failures = 0;
    for mask in 1..(1 << SOURCES.len()) {
        let selected: Vec<&str> = SOURCES.iter().enumerate().filter(|(index, _)| mask & (1 << index) != 0).map(|(_, s)| *s).collect();
        let board = Board::new();
        let seed = |board: &Board, source: &str, prefix: &str| match source {
            "areas" => board.areas(&[("area", prefix)]),
            "tickets" => board.seed(&format!("T-{prefix}-001"), "open"),
            _ => board.task(prefix),
        };
        for source in &selected {
            seed(&board, source, "AAA");
        }
        assert_eq!(prefix_target_snapshot(&board.home(), &null_out(), "AaA", "matrix").unwrap(), ("AAA".to_string(), false), "{selected:?}");
        single_case_passes += 1;
        if selected.len() < 2 {
            continue;
        }
        let board = Board::new();
        seed(&board, selected[0], "AAA");
        for source in &selected[1..] {
            seed(&board, source, "aaa");
        }
        match prefix_target_snapshot(&board.home(), &null_out(), "AaA", "matrix") {
            Err(PmError::Reject(text)) => assert!(text.contains("case 변형이 2개 이상"), "{selected:?}: {text}"),
            other => panic!("{selected:?}: 거절이어야 한다: {other:?}"),
        }
        split_case_failures += 1;
    }
    assert_eq!((single_case_passes, split_case_failures), (7, 4));
}

#[test]
fn known_prefixes_corrupt_task_records_fails_loud() {
    let board = Board::new();
    std::fs::write(board.root.join(".project_manager/.local/worktree-leases.json"), "{\"tasks\": {}}").unwrap();
    let text = board.ack_rejection("fresh", Some("fresh"));
    assert!(text.contains("신뢰할 수 없다") && text.contains("task 기록의 tasks 값이 list가 아님"), "{text}");
}

#[test]
fn known_prefixes_unreadable_ticket_fails_loud() {
    let board = Board::new();
    board.seed_text("T-BROKEN-001-bad.md", BROKEN_TICKET);
    let text = board.ack_rejection("fresh", Some("fresh"));
    assert!(text.contains("읽지 못한 티켓") && text.contains("clobber"), "{text}");
}

/// 등록부 `AAA` 와 티켓 `aaa` — 두 변형을 출처와 함께 모두 보이고 해결 방법을 낸다. 같은 입력이면 글이 같다(Python 은 출처 셋의
/// 순회 순서를 흔들어 본다. Rust 는 목록을 정렬해 쓰므로 반복 호출의 글로 본다).
#[test]
fn case_variant_conflict_is_deterministic_and_lists_every_source() {
    let board = Board::new();
    board.areas(&[("area", "AAA")]);
    board.seed("T-aaa-001", "open");
    let outputs: Vec<String> = (0..3).map(|_| board.ack_rejection("AaA", Some("AaA"))).collect();
    assert!(outputs[0] == outputs[1] && outputs[1] == outputs[2]);
    let text = &outputs[0];
    assert!(text.contains("'AAA' ← areas.md") && text.contains("'aaa' ← 기발행 티켓"), "{text}");
    assert!(text.contains("해결 방법") && text.contains("임의 변형 선택"), "{text}");
}

/// 손상 티켓으로 전체 출처를 못 읽어도, 값싼 두 출처(등록부·task 기록)만으로 확정되는 대소문자 충돌은 그 출처를 보인다.
#[test]
fn cheap_case_conflict_preserves_known_sources_when_ticket_scan_is_broken() {
    let board = Board::new();
    board.areas(&[("area", "AAA")]);
    board.task("aaa");
    board.seed_text("T-BROKEN-001-bad.md", BROKEN_TICKET);
    let text = board.ack_rejection("AaA", Some("AaA"));
    assert!(text.contains("case 변형이 2개 이상"), "{text}");
    assert!(text.contains("'AAA' ← areas.md") && text.contains("'aaa' ← task 기록"), "{text}");
    assert!(!text.contains("소스 미상") && text.contains("읽지 못한 티켓"), "{text}");
}

// ── task 접두(test_identity_args.py) ─────────────────────────────────────

#[test]
fn task_prefix_reads_from_tasks_collection() {
    let board = Board::new();
    let home = board.home();
    assert_eq!(task_prefix(&home, "job1").unwrap(), None, "기록 파일이 없으면 None");
    std::fs::write(
        board.root.join(".project_manager/.local/worktree-leases.json"),
        r#"{"leases": [], "tasks": [{"name": "job1", "prefix": "PAY"}, {"name": "job2", "prefix": null}]}"#,
    )
    .unwrap();
    assert_eq!(task_prefix(&home, "job1").unwrap().as_deref(), Some("PAY"));
    assert_eq!(task_prefix(&home, "job2").unwrap(), None);
    assert_eq!(task_prefix(&home, "absent").unwrap(), None);
}

// ── 등록부 쓰기 자리(test_board_root.py) ───────────────────────────────────

/// board 분리 홈에서 등록부의 새 행은 `board/areas.md` 에 쓰고 옛 자리(`.project_manager/areas.md`)에는 쓰지 않는다.
#[test]
fn areas_append_follows_board_root_when_separated() {
    let board = Board::new();
    std::fs::create_dir_all(board.root.join(".project_manager/board/tickets/open")).unwrap();
    let row = NewAreaRow { repo: "pay", prefix: "PAY", git: "", owner: "alice", base: "", protected: "", area_owner: "" };
    crate::areas_edit::append(&board.home(), &row).unwrap();
    assert!(board.root.join(".project_manager/board/areas.md").exists());
    assert!(!board.root.join(".project_manager/areas.md").exists());
}
