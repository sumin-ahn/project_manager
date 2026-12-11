//! Rust 판 위임·리뷰·회귀 기록 구동기 (Python 쪽은 `tools/twoway/drecords_write.py`, 하는 일과 출력이 같다).
//!
//! 사용: drecords_write <일> --out <폴더> [--role <역할>]
//!
//! 일 넷(`write`, `observe`, `concurrent`, `rewrite`)과 출력 꼴은 Python 구동기의 머리 설명과 같다. 첫 줄은 `pid <n>`, 단계마다
//! `<이름>: ok` 또는 `<이름>: 오류 <종류>`, 값은 `<이름> = <JSON>`(`json.dumps` 기본 꼴)이다. 시각은 고정 시계 T0·T1 이다.

use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::reviewer_budget::SESSION_BUDGET_SECTION_KEY;
use pm_infra::clock::{Clock, SystemClock, UtcInstant};
use pm_infra::cluster_store::resolve_code_tree;
use pm_infra::env::Env;
use pm_infra::finish_git::{git_blame_short_sha, path_exists_in, split_dirty, status_entries, unborn_baseline, worktree_list, FinishGitError};
use pm_infra::git::{GitRunner, RealGit};
use pm_infra::log_store::append_log;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::home_at;
use pm_infra::raw_output::{
    finish_raw_record, pid_is_alive, raw_records, raw_storage_paths, read_raw_records, reserve_raw_output, scan_orphan_raw_files, start_raw_record,
    with_raw_lock, write_raw_records, write_reserved_raw, RawFinish, RawRecordError, RawStart,
};
use pm_infra::regression_store::{regression_flag_for, resolve_live_test_flag, resolve_regression_flag, sidecar_document, write_regression_flag};
use pm_infra::review_rounds as rr;
use pm_infra::round_store::{reopen_round, replace_round, reserve_round, temporary_round_path};
use pm_pycompat::pyjson::{dumps_ascii, JValue, JsonLayout};
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const T0: UtcInstant = UtcInstant { secs: 1_796_950_923, micros: 0 };
const T1: UtcInstant = UtcInstant { secs: 1_796_950_924, micros: 500_000 };
const WEIRD: &str = "한글 \u{1F600} \x7f \x01 \"q\" \\ é\u{2028}";
const CONCURRENT_RESERVATIONS: usize = 25;
const CONCURRENT_RAW_STARTS: usize = 15;
const CONCURRENT_TICKET: &str = "T-0002";
/// Python 구동기의 `PRUNE_SEED` 와 같은 바이트.
const PRUNE_SEED: &str = concat!(
    r#"{"version": 1, "records": ["#,
    r#"{"id": "old-unfinished", "started_at": "2026-11-11T01:02:02+00:00"}, "#,
    r#"{"id": "boundary-unfinished", "started_at": "2026-11-11T01:02:03+00:00"}, "#,
    r#"{"id": "old-finished", "started_at": "2026-09-12T01:02:02+00:00", "finished_at": "2026-09-12T01:02:03+00:00"}, "#,
    r#"{"id": "zulu-unfinished", "started_at": "2026-12-01T00:00:00Z"}, "#,
    r#"{"id": "recent-finished", "started_at": "2026-12-01T00:00:00.000001+00:00", "finished_at": "2026-12-02T00:00:00+00:00"}"#,
    "]}"
);

/// 바꿔 끼운 고정 시계.
struct FixedClock(Cell<UtcInstant>);

impl Clock for FixedClock {
    fn now(&self) -> UtcInstant {
        self.0.get()
    }

    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(0)
    }
}

/// 엔진이 출력기에 쓴 글을 모은다.
#[derive(Clone, Default)]
struct Buffer(Rc<RefCell<Vec<u8>>>);

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Buffer {
    fn take(&self) -> String {
        String::from_utf8(std::mem::take(&mut *self.0.borrow_mut())).expect("엔진 글은 UTF-8")
    }
}

fn s(text: &str) -> JValue {
    JValue::Str(text.to_string())
}

fn int(value: impl Into<i128>) -> JValue {
    JValue::Int(value.into())
}

fn opt_int(value: Option<i128>) -> JValue {
    value.map_or(JValue::Null, JValue::Int)
}

fn opt_str(value: Option<String>) -> JValue {
    value.map_or(JValue::Null, JValue::Str)
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn strings(items: &[String]) -> JValue {
    JValue::Arr(items.iter().map(|item| s(item)).collect())
}

fn show(name: &str, value: &JValue) {
    println!("{name} = {}", dumps_ascii(value, JsonLayout::OneLine));
}

/// 단계 줄 — 값 또는 오류 종류 이름.
fn step<T>(name: &str, result: Result<T, String>) -> Option<T> {
    match result {
        Ok(value) => {
            println!("{name}: ok");
            Some(value)
        }
        Err(kind) => {
            println!("{name}: 오류 {kind}");
            None
        }
    }
}

fn pm_kind(error: PmError) -> String {
    match error {
        PmError::Engine(error) => error.kind,
        PmError::Reject(_) => "SystemExit".to_string(),
    }
}

fn raw_kind(error: RawRecordError) -> String {
    error.type_name().to_string()
}

/// 라운드 함수 결과 — 규약 위반은 `RoundsError`, 그 밖은 엔진 오류 이름.
fn rounds_kind<T>(result: Result<Result<T, pm_core::round_rules::RoundsError>, PmError>) -> Result<T, String> {
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(_)) => Err("RoundsError".to_string()),
        Err(error) => Err(pm_kind(error)),
    }
}

fn fatal<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
    result.unwrap_or_else(|error| {
        eprintln!("구동기 오류: {error:?}");
        std::process::exit(1)
    })
}

/// `json.dumps(bool)` 등을 위한 참거짓 값.
fn boolean(value: bool) -> JValue {
    JValue::Bool(value)
}

struct Driver {
    root: PathBuf,
    clock: FixedClock,
}

impl Driver {
    fn rel(&self, path: &Path) -> String {
        let resolved = std::fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
        for base in [&self.root, &resolved] {
            if let Ok(relative) = path.strip_prefix(base) {
                return relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
            }
        }
        path.to_string_lossy().replace('\\', "/")
    }

    fn home(&self, root: &Path) -> Home {
        fatal(home_at(root, None, None))
    }

    // ── 묶음 1 ──────────────────────────────────────────────────────────

    fn write(&self) {
        fatal(std::fs::create_dir_all(self.root.join(".project_manager")));
        let home = self.home(&self.root);
        self.write_raw(&home);
        self.write_review_rounds(&home);
        self.write_round_files(&home);
        self.write_regression(&home);
        let log = self.root.join(".project_manager").join("wiki").join("log").join("current.md");
        step("log 덧붙이기 1", append_log(&log, "가\n").map_err(pm_kind));
        step("log 덧붙이기 2", append_log(&log, "둘 \x01\r\n").map_err(pm_kind));
    }

    fn write_raw(&self, home: &Home) {
        let root = &self.root;
        let (base, record) = fatal(raw_storage_paths(root, "delegate", None));
        show("raw 자리", &JValue::Arr(vec![s(&self.rel(&base)), s(&self.rel(&record))]));
        step("raw 자리(홈 아님)", raw_storage_paths(&root.join("none"), "delegate", None).map_err(|error| error.kind));
        let extra = vec![
            ("note".to_string(), s(WEIRD)),
            ("ratio".to_string(), JValue::Float(1.5)),
            ("nested".to_string(), obj(vec![("a", JValue::Arr(vec![int(1), obj(vec![("b", JValue::Null)])])), ("t", boolean(true))])),
            ("pid".to_string(), int(7)),
            ("id".to_string(), s("x")),
            ("started_at".to_string(), s("y")),
            ("big".to_string(), int(12_345_678_901_234_567_890_i128)),
        ];
        self.clock.0.set(T0);
        let raw_a = base.join("pm_delegate_codex_a.txt");
        let start_a = RawStart { surface: "delegate", harness: "codex", model: "m-1", role: "developer", raw_path: &raw_a, attempt: "primary", extra: &extra };
        let first = step("raw 시작 A", start_raw_record(&record, &start_a, &self.clock).map_err(raw_kind)).unwrap_or_default();
        self.clock.0.set(T1);
        let raw_b = base.join("b.txt");
        let start_b = RawStart { surface: "review", harness: "claude", model: "m-2", role: "code-reviewer", raw_path: &raw_b, attempt: "fallback", extra: &[] };
        let second = step("raw 시작 B", start_raw_record(&record, &start_b, &self.clock).map_err(raw_kind)).unwrap_or_default();
        let usage = vec![("usage".to_string(), obj(vec![("in", int(1)), ("out", JValue::Float(2.5))])), ("rc".to_string(), int(9))];
        let finish_a = RawFinish { rc: 0, elapsed_sec: 0.0625, silence_sec: None, finish_note: Some("메모"), extra: &usage };
        step("raw 마감 A", finish_raw_record(&record, &first, &finish_a, &self.clock).map_err(raw_kind));
        let late = vec![("late".to_string(), s("늦음"))];
        let finish_b = RawFinish { rc: -1, elapsed_sec: 1.0005, silence_sec: Some(2.675), finish_note: None, extra: &late };
        step("raw 마감 B", finish_raw_record(&record, &second, &finish_b, &self.clock).map_err(raw_kind));
        let again = RawFinish { rc: 0, elapsed_sec: 1.0, silence_sec: None, finish_note: None, extra: &[] };
        step("raw 마감 A 두 번째", finish_raw_record(&record, &first, &again, &self.clock).map_err(raw_kind));
        step("raw 마감 없는 id", finish_raw_record(&record, &"0".repeat(32), &again, &self.clock).map_err(raw_kind));
        let prune = root.join("prune").join("raw_outputs.json");
        fatal(std::fs::create_dir_all(root.join("prune")));
        fatal(std::fs::write(&prune, PRUNE_SEED));
        self.clock.0.set(T0);
        let raw_c = root.join("prune").join("c.txt");
        let start_c = RawStart { surface: "delegate", harness: "opencode", model: "m-3", role: "architect", raw_path: &raw_c, attempt: "primary", extra: &[] };
        step("raw 시작(정리 입력)", start_raw_record(&prune, &start_c, &self.clock).map_err(raw_kind));
        let ids = |rows: Vec<JValue>| JValue::Arr(rows.iter().map(|row| row.get("id").cloned().unwrap_or(JValue::Null)).collect());
        show("raw 조회", &ids(fatal(raw_records(&record, false, true))));
        show("raw 조회(미마감)", &ids(fatal(raw_records(&prune, true, true))));
        show("raw 조회(잠금 없음)", &ids(fatal(raw_records(&prune, false, false))));
        let dest = fatal(reserve_raw_output(home, "codex", None));
        show("raw 원문 예약", &s(&self.rel(&dest)));
        step("raw 원문 쓰기", write_reserved_raw(&dest, "원문\r\n둘째\n").map_err(|error| error.type_name().to_string()));
        fatal(std::fs::write(base.join("pm_delegate_old.txt"), "오래됨"));
        fatal(std::fs::write(base.join("other.txt"), "x"));
        let summary = fatal(scan_orphan_raw_files(&[base.clone(), base.clone(), root.join("none")], &record));
        let paths = JValue::Arr(summary.paths.iter().map(|path| s(&self.rel(path))).collect());
        show("고아", &JValue::Arr(vec![int(summary.count as i128), int(summary.total_bytes), paths]));
        let values = [int(std::process::id()), int(0), int(-1), boolean(true), s("12"), JValue::Null, JValue::Float(1.5)];
        show("pid", &JValue::Arr(values.iter().map(|value| boolean(fatal(pid_is_alive(Some(value))))).collect()));
    }

    fn write_review_rounds(&self, home: &Home) {
        let reserved = [SESSION_BUDGET_SECTION_KEY];
        let path = rr::round_record_path(home);
        show("리뷰 라운드 기록 자리", &JValue::Arr(vec![s(&self.rel(&path)), s(&self.rel(&rr::round_record_lock_path(home)))]));
        self.clock.0.set(T0);
        let build = || -> Result<JValue, PmError> {
            let mut records = rr::read_records(&path)?;
            {
                let entry = rr::normalize_review_ticket_entry(&mut records, "T-1", &reserved)?;
                show("예약 1", &rr::reserve_round(entry, "r1", Some(600), Some("abc"), &self.clock)?);
                show("예약 2", &rr::reserve_round(entry, "r2", None, None, &self.clock)?);
                let refunds = [rr::refund_round(entry, "r2")?, rr::refund_round(entry, "r9")?];
                show("환불", &JValue::Arr(refunds.into_iter().map(boolean).collect()));
                rr::append_round_outcome(entry, obj(vec![("sequence", int(1)), ("must_fix", int(2)), ("verdict", int(1)), ("note", s(WEIRD))]))?;
                rr::append_round_outcome(entry, obj(vec![("must_fix", int(0)), ("verdict", int(0))]))?;
            }
            let tier_two = obj(vec![
                ("count", int(1)),
                ("sequence", int(2)),
                ("resolution", obj(vec![("kind", s("pm-verified")), ("round_sequence", int(3)), ("rounds", int(1)), ("ts", s(" 2026-12-01 "))])),
                ("extra", int(1)),
                (
                    "records",
                    JValue::Arr(vec![
                        obj(vec![
                            ("id", s("z")),
                            ("number", int(3)),
                            ("sequence", int(3)),
                            ("started_at", s("2026-12-01T00:00:00+00:00")),
                            ("target_rev", JValue::Null),
                            ("deadline", JValue::Null),
                        ]),
                        s("버림"),
                    ]),
                ),
                ("rounds", JValue::Arr(vec![obj(vec![("sequence", int(3)), ("must_fix", int(1)), ("verdict", int(1))])])),
            ]);
            put(&mut records, "T-2", tier_two);
            rr::normalize_review_ticket_entry(&mut records, "T-2", &reserved)?;
            let tier_three = obj(vec![
                ("count", int(2)),
                (
                    "records",
                    JValue::Arr(vec![
                        obj(vec![("id", s("q")), ("sequence", int(1)), ("started_at", s("2026-12-11T00:00:00+00:00"))]),
                        obj(vec![("id", s("p")), ("sequence", int(2)), ("started_at", s("2026-12-11T01:02:03+00:00")), ("deadline", s("2026-12-11T01:02:04+00:00"))]),
                    ]),
                ),
                ("rounds", JValue::Arr(vec![obj(vec![("sequence", int(1)), ("verdict", int(1))])])),
            ]);
            put(&mut records, "T-3", tier_three);
            rr::normalize_review_ticket_entry(&mut records, "T-3", &reserved)?;
            rr::write_records(&path, &records).map_err(EngineError::from)?;
            Ok(records)
        };
        let records = step("리뷰 라운드 기록 쓰기", rr::round_record_lock(home, build).map_err(pm_kind)).unwrap_or(JValue::Obj(Vec::new()));
        let mut empty = JValue::Obj(Vec::new());
        step("예약 키 정규화", rr::normalize_review_ticket_entry(&mut empty, reserved[0], &reserved).map(drop).map_err(|error| error.kind));
        self.clock.0.set(T1);
        let deadlines = [fatal(rr::reservation_deadline(Some(600), &self.clock)), fatal(rr::reservation_deadline(Some(0), &self.clock)), fatal(rr::reservation_deadline(None, &self.clock))];
        let mut times = vec![s(&rr::utc_now_iso(&self.clock))];
        times.extend(deadlines.into_iter().map(opt_str));
        show("시각", &JValue::Arr(times));
        show("처분 표기", &s(rr::describe_pm_verified_resolution()));
        for ticket in ["T-1", "T-2", "T-3"] {
            let entry = records.get(ticket).cloned().unwrap_or(JValue::Null);
            self.show_judgments(ticket, &entry);
        }
        let diverging = obj(vec![
            ("rounds", JValue::Arr(vec![obj(vec![("sequence", int(1)), ("must_fix", int(1))]), obj(vec![("sequence", int(2)), ("must_fix", int(3))])])),
            ("records", JValue::Arr(Vec::new())),
        ]);
        show("발산", &refusal(fatal(rr::convergence_refusal(&diverging, 10, None, &self.clock))));
        let broken = [JValue::Arr(Vec::new()), obj(vec![("rounds", s("x"))]), obj(vec![("rounds", JValue::Arr(vec![int(1)]))]), obj(vec![("resolution", int(3))]), obj(vec![("rounds", JValue::Null)])];
        show("손상 판정", &JValue::Arr(broken.iter().map(|value| opt_str(rr::review_ticket_entry_corruption(value))).collect()));
    }

    fn show_judgments(&self, ticket: &str, entry: &JValue) {
        let declared = rr::review_ticket_resolution(entry);
        let binding = rr::review_ticket_round_binding(entry);
        let resolution = declared.as_ref().map_or(JValue::Null, |declared| {
            let mut pairs = vec![("kind", s(&declared.kind)), ("round_sequence", opt_int(declared.round_sequence)), ("rounds", int(declared.rounds))];
            if let Some(ts) = &declared.ts {
                pairs.push(("ts", s(ts)));
            }
            obj(pairs)
        });
        let stale = declared.as_ref().map_or(JValue::Null, |declared| boolean(rr::review_ticket_resolution_is_stale(entry, declared)));
        let rounds: Vec<JValue> = match entry.get("rounds") {
            Some(JValue::Arr(rows)) => rows.clone(),
            _ => Vec::new(),
        };
        let ordered = JValue::Arr(rr::ordered_round_outcomes(&rounds).into_iter().map(|row| row.get("sequence").cloned().unwrap_or(JValue::Null)).collect());
        let (completed, inflight) = fatal(rr::convergence_round_usage(entry, Some(600), &self.clock));
        show(
            &format!("{ticket} 판정"),
            &obj(vec![
                ("residual", opt_int(rr::review_ticket_residual_must_fix(entry))),
                ("has", boolean(rr::review_ticket_has_residual(entry))),
                ("label", s(&rr::review_ticket_residual_label(entry))),
                ("last", rr::review_ticket_last_round(entry).cloned().unwrap_or(JValue::Null)),
                ("binding", obj(vec![("round_sequence", opt_int(binding.round_sequence)), ("rounds", int(binding.rounds as i128))])),
                ("resolution", resolution),
                ("stale", stale),
                ("corruption", opt_str(rr::review_ticket_entry_corruption(entry))),
                ("series", JValue::Arr(rr::recorded_must_fix_series(entry).into_iter().map(opt_int).collect())),
                ("ordered", ordered),
                (
                    "inflight",
                    JValue::Arr(vec![
                        int(fatal(rr::inflight_reservations(entry, Some(600), &self.clock)) as i128),
                        int(fatal(rr::inflight_reservations(entry, None, &self.clock)) as i128),
                    ]),
                ),
                ("usage", JValue::Arr(vec![int(completed as i128), int(inflight as i128)])),
                (
                    "refusal",
                    JValue::Arr(vec![
                        refusal(fatal(rr::convergence_refusal(entry, 2, Some(600), &self.clock))),
                        refusal(fatal(rr::convergence_refusal(entry, 10, None, &self.clock))),
                    ]),
                ),
            ]),
        );
        let none = || Ok(None);
        let missing = || Ok(Some("증거 없음".to_string()));
        let problems = [
            fatal(rr::review_ticket_disposition_problem(ticket, entry, false, None)),
            fatal(rr::review_ticket_disposition_problem(ticket, entry, true, None)),
            fatal(rr::review_ticket_disposition_problem(ticket, entry, true, Some(&none))),
            fatal(rr::review_ticket_disposition_problem(ticket, entry, true, Some(&missing))),
        ];
        show(&format!("{ticket} 처분"), &JValue::Arr(problems.into_iter().map(opt_str).collect()));
    }

    fn write_round_files(&self, home: &Home) {
        let tickets = self.root.join("board").join("tickets");
        let reserve = |role: &str, content: &str| rounds_kind(reserve_round(home, &tickets, "T-0002", role, content)).map(|path| self.rel(&path));
        let reopen = |role: &str, ordinal: u64| rounds_kind(reopen_round(home, &tickets, "T-0002", role, ordinal)).map(|path| self.rel(&path));
        let reserved = [fatal(reserve("developer", "본문 1\n")), fatal(reserve("architect", "a")), fatal(reserve("code-reviewer", ""))];
        show("라운드 예약", &strings(&reserved));
        let folder = tickets.join("rounds").join("T-0002");
        fatal(std::fs::write(folder.join(".04-developer.md.1.ab.tmp"), "임시"));
        show("라운드 예약(점 접두 뒤)", &s(&fatal(reserve("developer", "넷째\r\n"))));
        step("라운드 예약(역할 아님)", reserve("reader", ""));
        show("다시 열기", &s(&fatal(reopen("developer", 1))));
        step("다시 열기(없는 순번)", reopen("developer", 9));
        step("다시 열기(다른 역할)", reopen("architect", 1));
        fatal(std::fs::write(folder.join("02-developer.md"), "겹침"));
        step("다시 열기(순번 겹침)", reopen("architect", 2));
        step("교체 CRLF", replace_round(&folder.join("01-developer.md"), "가\r\nb").map_err(|error| error.kind));
        step("교체 끝 줄바꿈 없음", replace_round(&folder.join("04-developer.md"), "끝 \u{1F600}").map_err(|error| error.kind));
        let temporary = fatal(temporary_round_path(&folder.join("01-developer.md")));
        show("교체 임시 이름", &s(&temporary.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()));
    }

    fn write_regression(&self, home: &Home) {
        let flag = regression_flag_for(home, None, None, None);
        let record = obj(vec![
            ("head", s("abc")),
            ("status", s("pass")),
            ("rc", int(0)),
            ("cmd", s(WEIRD)),
            ("n", JValue::Float(1.5)),
            ("l", JValue::Arr(vec![int(1), JValue::Null, boolean(true)])),
        ]);
        step("회귀 기록 쓰기", write_regression_flag(&flag, &record).map_err(|error| error.type_name().to_string()));
        let other = self.root.join("other");
        let names = [
            flag.clone(),
            regression_flag_for(home, Some("PM 52/main"), None, None),
            regression_flag_for(home, Some(""), None, None),
            regression_flag_for(home, None, None, Some(" project_manager_20/ ")),
            regression_flag_for(home, Some("s"), Some(&other), None),
            regression_flag_for(home, None, Some(&other), None),
        ];
        show("회귀 이름", &JValue::Arr(names.iter().map(|path| s(&self.rel(path))).collect()));
        let session = regression_flag_for(home, Some("PM 52/main"), None, None);
        step("회귀 기록 쓰기(세션)", write_regression_flag(&session, &obj(vec![("rc", int(1))])).map_err(|error| error.type_name().to_string()));
        let documents = [fatal(sidecar_document(&flag)), fatal(sidecar_document(&self.root.join("none.json")))];
        show("sidecar", &JValue::Arr(documents.into_iter().map(|document| document.unwrap_or(JValue::Null)).collect()));
    }

    // ── 묶음 2 ──────────────────────────────────────────────────────────

    fn observe(&self, git: &dyn GitRunner) {
        let repos = self.root.join("repos");
        let (committed, unborn, second, outside) = (repos.join("c"), repos.join("u"), repos.join("w2"), repos.join("outside"));
        let mut entries = fatal(status_entries(git, &committed));
        let mut sorted = entries.clone();
        sorted.sort();
        show("상태 목록", &JValue::Arr(sorted.iter().map(|(code, path)| JValue::Arr(vec![s(code), s(path)])).collect()));
        step("상태 목록(저장소 밖)", status_entries(git, &outside).map_err(finish_kind));
        for scope in [vec!["a.txt"], vec!["raw"], vec![], vec!["new.txt", "a b.md"]] {
            let pathspec: Vec<String> = scope.iter().map(|item| item.to_string()).collect();
            let (staged_out, unstaged) = fatal(split_dirty(&entries, &pathspec));
            show(&format!("남은 변경 {}", python_list(&pathspec)), &JValue::Arr(vec![strings(&staged_out), strings(&unstaged)]));
        }
        entries.clear();
        let blames: Vec<JValue> = [1, 3, 9].iter().map(|line| opt_str(fatal(git_blame_short_sha(git, &committed, "a.txt", *line)))).collect();
        show("blame", &JValue::Arr(blames));
        let unborn_cases = [(&unborn, "main"), (&unborn, "other"), (&committed, "main"), (&outside, "main")];
        show("빈 기준선", &JValue::Arr(unborn_cases.iter().map(|(folder, branch)| boolean(fatal(unborn_baseline(git, folder, branch)))).collect()));
        let trees = fatal(worktree_list(git, &second));
        show("작업 트리 목록", &JValue::Arr(trees.iter().map(|(tree, reference)| JValue::Arr(vec![s(&self.rel(tree)), opt_str(reference.clone())])).collect()));
        step("작업 트리 목록(저장소 밖)", worktree_list(git, &outside).map_err(finish_kind));
        let declared = ["a.txt", " a.txt ", "a*", ":(glob)a", "", "none.txt", "raw"];
        show("선언 경로", &JValue::Arr(declared.iter().map(|item| boolean(fatal(path_exists_in(&committed, item)))).collect()));
        for name in ["wt-nohook", "wt-ok", "wt-empty", "wt-noboard", "wt-none", "wt-rel", "plain"] {
            let folder = self.root.join("live").join(name);
            let home = self.home(&folder);
            let (live, mode) = fatal(resolve_live_test_flag(&home, git, &folder));
            let (regression, regression_mode) = fatal(resolve_regression_flag(&home, git, &folder));
            show(&format!("라이브 시험 자리 {name}"), &JValue::Arr(vec![s(&self.rel(&live)), s(mode.as_str()), s(&self.rel(&regression)), s(regression_mode.as_str())]));
        }
        let homes = self.root.join("homes");
        let stdout = Buffer::default();
        let stderr = Buffer::default();
        let sink = |buffer: &Buffer| Sink { writer: Box::new(buffer.clone()), terminal: false, encoding: Encoding::Utf8 };
        let out = Out::new(sink(&stdout), sink(&stderr));
        for (home_name, clusters) in [("h", vec!["a", "main", "gone", "unlinked", "none", "x"]), ("broken", vec!["a"])] {
            let home = self.home(&homes.join(home_name));
            for cluster in clusters {
                let result = resolve_code_tree(&home, git, cluster, &out);
                out.flush();
                print!("{}", stdout.take());
                eprint!("{}", stderr.take());
                if let Some(found) = step(&format!("코드 트리 {home_name} {cluster}"), result.map_err(finish_kind)) {
                    let pair = match found {
                        Ok(tree) => vec![s(&self.rel(&tree)), JValue::Null],
                        Err(reason) => vec![JValue::Null, s(&reason)],
                    };
                    show(&format!("코드 트리 {home_name} {cluster} 값"), &JValue::Arr(pair));
                }
            }
        }
    }

    // ── 묶음 3·4 ────────────────────────────────────────────────────────

    fn concurrent(&self, role: &str) {
        let home = self.home(&self.root);
        let tickets = self.root.join("board").join("tickets");
        let (_base, record) = fatal(raw_storage_paths(&self.root, "delegate", None));
        for index in 0..CONCURRENT_RESERVATIONS {
            fatal(rounds_kind(reserve_round(&home, &tickets, CONCURRENT_TICKET, "developer", &format!("{role} {index}\n"))));
        }
        let raw_path = self.root.join("r.txt");
        for index in 0..CONCURRENT_RAW_STARTS {
            let model = format!("{role}-{index}");
            let start = RawStart { surface: "delegate", harness: "codex", model: &model, role: "developer", raw_path: &raw_path, attempt: "primary", extra: &[] };
            fatal(start_raw_record(&record, &start, &SystemClock).map_err(raw_kind));
        }
        println!("{role}: ok");
    }

    fn rewrite(&self) {
        let home = self.home(&self.root);
        let (_base, record) = fatal(raw_storage_paths(&self.root, "delegate", None));
        if record.is_file() {
            let again = with_raw_lock(&record, || Ok(write_raw_records(&record, &read_raw_records(&record)?)?));
            step(&format!("다시 쓰기 {}", self.rel(&record)), again.map_err(raw_kind));
        }
        let path = rr::round_record_path(&home);
        if path.is_file() {
            let again = rr::round_record_lock(&home, || Ok(rr::write_records(&path, &rr::read_records(&path)?).map_err(EngineError::from)?));
            step(&format!("다시 쓰기 {}", self.rel(&path)), again.map_err(pm_kind));
            show("리뷰 라운드 정수 칸", &integer_fields(&fatal(rr::read_records(&path))));
        }
        let local = &home.local_dir;
        let mut flags: Vec<PathBuf> = match std::fs::read_dir(local) {
            Ok(entries) => entries
                .map(|entry| fatal(entry).path())
                .filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("regression") && name.ends_with(".json")))
                .collect(),
            Err(_) => Vec::new(),
        };
        flags.sort();
        if local.join("live-test.json").is_file() {
            flags.push(local.join("live-test.json"));
        }
        for flag in flags {
            let again = sidecar_document(&flag).and_then(|document| Ok(write_regression_flag(&flag, &document.unwrap_or(JValue::Null))?));
            step(&format!("다시 쓰기 {}", self.rel(&flag)), again.map_err(|error| error.kind));
        }
    }
}

/// 객체 칸 넣기(이미 있으면 그 자리 값만 바꾼다, Python dict 대입).
fn put(records: &mut JValue, key: &str, value: JValue) {
    if let JValue::Obj(pairs) = records {
        match pairs.iter_mut().find(|(name, _)| name == key) {
            Some(pair) => pair.1 = value,
            None => pairs.push((key.to_string(), value)),
        }
    }
}

fn refusal(value: Option<pm_core::reviewer_budget::Convergence>) -> JValue {
    value.map_or(JValue::Null, |value| s(value.as_str()))
}

fn finish_kind(error: FinishGitError) -> String {
    EngineError::from(error).kind
}

/// Python `str(list(글 목록))`.
fn python_list(items: &[String]) -> String {
    format!("[{}]", items.iter().map(|item| pm_pycompat::pyfmt::py_repr_str(item)).collect::<Vec<_>>().join(", "))
}

/// 리뷰 라운드 기록의 정수 칸(`count`, `sequence`, 예약 행 `sequence`) 수와 그 가운데 정수가 아닌 수.
fn integer_fields(records: &JValue) -> JValue {
    let (mut total, mut wrong) = (0_i128, 0_i128);
    if let JValue::Obj(pairs) = records {
        for (ticket, entry) in pairs {
            if ticket == SESSION_BUDGET_SECTION_KEY || !matches!(entry, JValue::Obj(_)) {
                continue;
            }
            let mut values = vec![entry.get("count"), entry.get("sequence")];
            if let Some(JValue::Arr(rows)) = entry.get("records") {
                values.extend(rows.iter().filter(|row| matches!(row, JValue::Obj(_))).map(|row| row.get("sequence")));
            }
            for value in values.into_iter().flatten() {
                if matches!(value, JValue::Null) {
                    continue;
                }
                total += 1;
                wrong += i128::from(!matches!(value, JValue::Int(_) | JValue::BigInt(_)));
            }
        }
    }
    JValue::Arr(vec![int(total), int(wrong)])
}

fn main() {
    let mut args = std::env::args().skip(1);
    let job = args.next().expect("일");
    let (mut out, mut role) = (None, "rs".to_string());
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--out" => out = args.next().map(PathBuf::from),
            "--role" => role = args.next().expect("역할"),
            other => panic!("모르는 인자 {other}"),
        }
    }
    let out = out.expect("--out");
    println!("pid {}", std::process::id());
    let driver = Driver { root: fatal(std::path::absolute(&out)), clock: FixedClock(Cell::new(T0)) };
    match job.as_str() {
        "write" => driver.write(),
        "observe" => {
            let env = Env::capture();
            let git = fatal(RealGit::new(&env));
            driver.observe(&git);
        }
        "concurrent" => driver.concurrent(&role),
        "rewrite" => driver.rewrite(),
        other => panic!("모르는 일 {other}"),
    }
}
