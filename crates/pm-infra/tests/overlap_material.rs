//! 발행 겹침 재료 — Python `test_board_promote_overlap_material.py` 의 함수 시험(이름 그대로). 명령 시험은 `pm-cli/tests/board_new.rs`.
//!
//! 대여 기록은 Rust 에서 명령 처음에 한 번 엄격히 읽어 넘기므로(설계 다른 동작 4), 함수에는 읽은 행을 넘긴다. 손상 기록 갈래는
//! 명령 시험(`new_with_corrupt_lease_fails_before_write`)이 본다.

use pm_infra::cluster_binding::publish_overlap_material;
use pm_infra::lease_store::{read_lease_rows_once, LeaseRows};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::home_at;
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const HEADER: &str = "=== ⚠ 발행 touches 겹침 (다른 활성/draft 티켓) ===";
const TOTAL_LINE_BUDGET: usize = 9;
const PATH_LIMIT: usize = 8;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    root: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.root.parent().unwrap());
    }
}

impl Fixture {
    fn new() -> Fixture {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("overlap-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("proj");
        std::fs::create_dir_all(root.join(".project_manager/board/tickets/open")).unwrap();
        std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
        Fixture { root }
    }

    fn tickets(&self) -> PathBuf {
        self.root.join(".project_manager/board/tickets")
    }

    fn seed(&self, status: &str, tid: &str, touches: Value) {
        let dir = self.tickets().join(status);
        std::fs::create_dir_all(&dir).unwrap();
        let fm = Value::Map(vec![
            (s("id"), s(tid)),
            (s("title"), s("x")),
            (s("status"), s(status)),
            (s("touches"), touches),
            (s("depends_on"), Value::Seq(vec![])),
        ]);
        pm_infra::ticket_store::dump_ticket(&dir.join(format!("{tid}-x.md")), &fm, "# x\n\n## 목표\nx\n").unwrap();
    }

    fn records(&self, rows: &[(&str, &str, &str)]) {
        let rows: Vec<String> =
            rows.iter().map(|(slot, repo, state)| format!("{{\"slot\": \"{slot}\", \"repo\": \"{repo}\", \"session\": \"s\", \"state\": \"{state}\"}}")).collect();
        std::fs::write(self.root.join(".project_manager/.local/worktree-leases.json"), format!("{{\"leases\": [{}]}}", rows.join(", "))).unwrap();
    }

    fn register_slot(&self, slot: &str, repo: &str) {
        self.records(&[(slot, repo, "leased")]);
        std::fs::create_dir_all(self.root.join(slot)).unwrap();
        // 슬롯은 git 작업 폴더다(`.git` 이 없으면 좌표 정규화가 엔진 오류).
        std::fs::write(self.root.join(slot).join(".git"), "gitdir: x\n").unwrap();
    }

    fn material(&self, touches: Value) -> Vec<String> {
        let home = home_at(&self.root, None, None).unwrap();
        let leases: LeaseRows = read_lease_rows_once(&home).unwrap();
        publish_overlap_material(&home, &null_out(), &leases, "T-0001", Some(&touches), Some("demo")).unwrap()
    }
}

fn s(text: &str) -> Value {
    Value::Str(text.into())
}

fn list(items: &[&str]) -> Value {
    Value::Seq(items.iter().map(|item| s(item)).collect())
}

fn null_out() -> Out {
    let sink = || Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 };
    Out::new(sink(), sink())
}

/// `none` 은 고칠 파일이 없다는 값이다. 둘이 적어도 겹침이 아니다.
#[test]
fn tickets_without_files_do_not_overlap() {
    let fixture = Fixture::new();
    let touches = |items: &[&str]| Value::Seq(items.iter().map(|item| s(item)).collect());
    fixture.seed("open", "T-0002", touches(&["none"]));
    assert_eq!(fixture.material(touches(&["none"])), Vec::<String>::new());
    fixture.seed("open", "T-0003", touches(&["none", "src/a.py"]));
    let lines = fixture.material(touches(&["none", "src/a.py"]));
    assert!(lines.iter().any(|line| line.contains("src/a.py")) && !lines.iter().any(|line| line.contains("none")), "{lines:?}");
}

#[test]
fn no_candidates_is_silent_even_with_resolved_records() {
    let fixture = Fixture::new();
    fixture.records(&[("work/demo_1", "demo", "idle")]);
    assert!(fixture.material(list(&["tools/x.py"])).is_empty());
}

#[test]
fn overlapping_ticket_is_reported_with_id_and_count() {
    let fixture = Fixture::new();
    fixture.seed("open", "T-0002", list(&["tools/x.py"]));
    let lines = fixture.material(list(&["tools/x.py"]));
    assert_eq!(lines[0], HEADER);
    assert!(lines.iter().any(|line| line.contains("tools/x.py") && line.contains("T-0002") && line.contains("1건")), "{lines:?}");
}

#[test]
fn self_id_is_excluded() {
    let fixture = Fixture::new();
    fixture.seed("open", "T-0001", list(&["tools/x.py"]));
    assert!(fixture.material(list(&["tools/x.py"])).is_empty());
}

#[test]
fn done_status_is_not_a_candidate() {
    let fixture = Fixture::new();
    fixture.seed("done", "T-0002", list(&["tools/x.py"]));
    assert!(fixture.material(list(&["tools/x.py"])).is_empty());
}

#[test]
fn draft_status_is_a_candidate() {
    let fixture = Fixture::new();
    fixture.seed("draft", "T-0002", list(&["tools/x.py"]));
    assert!(fixture.material(list(&["tools/x.py"])).iter().any(|line| line.contains("T-0002")));
}

#[test]
fn corrupted_candidate_frontmatter_is_skipped_fail_soft() {
    let fixture = Fixture::new();
    std::fs::write(fixture.tickets().join("open/T-bad-x.md"), "not: [valid yaml\n---\nbody").unwrap();
    fixture.seed("open", "T-0002", list(&["tools/x.py"]));
    assert!(fixture.material(list(&["tools/x.py"])).iter().any(|line| line.contains("T-0002")));
}

#[test]
fn candidate_with_unclear_touches_format_is_dropped_not_crashed() {
    let fixture = Fixture::new();
    fixture.seed("open", "T-0002", s("tools/x.py"));
    assert!(fixture.material(list(&["tools/x.py"])).is_empty());
}

#[test]
fn candidate_with_empty_touches_is_dropped_not_crashed() {
    let fixture = Fixture::new();
    fixture.seed("open", "T-0002", list(&[]));
    assert!(fixture.material(list(&["tools/x.py"])).is_empty());
}

#[test]
fn own_touches_unclear_format_yields_silence() {
    let fixture = Fixture::new();
    fixture.seed("open", "T-0002", list(&["tools/x.py"]));
    assert!(fixture.material(s("tools/x.py")).is_empty());
}

#[test]
fn own_touches_empty_yields_silence() {
    let fixture = Fixture::new();
    assert!(fixture.material(list(&[])).is_empty());
}

#[test]
fn paths_sorted_ascending_by_overlap_count_and_capped() {
    let fixture = Fixture::new();
    let own: Vec<String> = (0..10).map(|i| format!("tools/f{i}.py")).collect();
    let mut counter = 0;
    for (i, path) in own.iter().enumerate() {
        for _ in 0..=i {
            counter += 1;
            fixture.seed("open", &format!("T-{}", 1000 + counter), list(&[path]));
        }
    }
    let own_refs: Vec<&str> = own.iter().map(String::as_str).collect();
    let lines = fixture.material(list(&own_refs));
    assert_eq!(lines[0], HEADER);
    assert!(lines.len() <= TOTAL_LINE_BUDGET);
    let path_lines: Vec<&String> = lines[1..].iter().filter(|line| line.contains("겹침")).collect();
    assert_eq!(path_lines.len(), PATH_LIMIT - 1);
    assert!(lines[1..].iter().any(|line| line.contains("외 3개 경로")), "{lines:?}");
    assert!(path_lines[0].contains("f0.py: 1건") && path_lines.last().unwrap().contains("f6.py: 7건"), "{path_lines:?}");
}

#[test]
fn id_list_capped_at_six_and_remainder_folded_by_count() {
    let fixture = Fixture::new();
    for i in 0..9 {
        fixture.seed("open", &format!("T-{}", 2000 + i), list(&["tools/x.py"]));
    }
    let lines = fixture.material(list(&["tools/x.py"]));
    let target = lines.iter().find(|line| line.contains("tools/x.py")).unwrap();
    assert!(target.contains("9건 겹침") && target.matches("T-2").count() == 6 && target.contains("외 3건"), "{target}");
}

#[test]
fn directory_and_file_declarations_meet_on_the_same_path() {
    let fixture = Fixture::new();
    fixture.seed("open", "T-0002", list(&["tests/sub/y.py"]));
    fixture.seed("open", "T-0003", list(&["tools/x.py"]));
    let lines = fixture.material(list(&["tests", "tools/x.py"]));
    let tests_line = lines.iter().find(|line| line.trim_start().starts_with("tests:")).unwrap();
    let file_line = lines.iter().find(|line| line.contains("tools/x.py")).unwrap();
    assert!(tests_line.contains("T-0002") && file_line.contains("T-0003"), "{lines:?}");
}

#[test]
fn prefixed_touch_normalizes_and_overlaps_bare_declaration() {
    let fixture = Fixture::new();
    fixture.register_slot("work/demo_1", "demo");
    fixture.seed("open", "T-0002", list(&["work/demo_1/tests"]));
    assert!(fixture.material(list(&["tests"])).iter().any(|line| line.contains("T-0002")));
}

#[test]
fn prefixed_touch_without_record_row_drops_without_crash() {
    let fixture = Fixture::new();
    fixture.seed("open", "T-0002", list(&["work/unregistered_9/tests"]));
    fixture.seed("open", "T-0003", list(&["tests"]));
    let joined = fixture.material(list(&["tests"])).join("\n");
    assert!(joined.contains("T-0003") && !joined.contains("T-0002"), "{joined}");
}

#[test]
fn idle_slot_count_follows_records_not_hardcoded() {
    let fixture = Fixture::new();
    fixture.seed("open", "T-0002", list(&["tools/x.py"]));
    fixture.records(&[("work/A_1", "demo", "idle"), ("work/A_2", "demo", "idle"), ("work/A_3", "demo", "idle"), ("work/A_4", "demo", "leased")]);
    assert!(fixture.material(list(&["tools/x.py"])).iter().any(|line| line.contains("idle) 슬롯 3개")));
    fixture.records(&[("work/A_1", "demo", "leased")]);
    assert!(fixture.material(list(&["tools/x.py"])).iter().any(|line| line.contains("idle) 슬롯 0개")));
}

#[test]
fn creating_state_is_not_counted_as_idle() {
    let fixture = Fixture::new();
    fixture.seed("open", "T-0002", list(&["tools/x.py"]));
    fixture.records(&[("work/A_1", "demo", "creating")]);
    assert!(fixture.material(list(&["tools/x.py"])).iter().any(|line| line.contains("idle) 슬롯 0개")));
}

#[test]
fn missing_records_omits_slot_line_but_keeps_overlap() {
    let fixture = Fixture::new();
    fixture.seed("open", "T-0002", list(&["tools/x.py"]));
    let lines = fixture.material(list(&["tools/x.py"]));
    assert!(lines.iter().any(|line| line.contains("T-0002")) && !lines.iter().any(|line| line.contains("idle")), "{lines:?}");
}
