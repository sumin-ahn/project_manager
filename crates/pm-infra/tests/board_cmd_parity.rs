//! 파이썬 대조: `tools/twoway/gen_board_cmd_cases.py` 가 Python 판 board 명령의 순수 규칙을 입력마다 돌려 적은 결과와 Rust 결과가
//! 같은가.
//!
//! 자료 한 줄은 `묶음<TAB>입력 JSON hex<TAB>결과 JSON hex` 다. 묶음 다섯(`dashboard`, `dashboard_noid`, `dod`, `imports`,
//! `cluster_record`)의 모든 줄을 대조하고, 묶음마다 1줄 이상 있는지 단언한다. 대시보드는 같은 티켓 파일을 시험 폴더에 써서 실제
//! 훑기·그리기·쓰기(`refresh_board_locked`)로 만든다. 결과가 `{"raise": 종류, "text": 글}` 이면 Python 이 예외로 끝난 자리라
//! Rust 는 같은 종류·글의 엔진 오류여야 한다(글이 `'<' not supported between instances of` 로 시작하면 종류만 본다, 다른 동작 10).

use pm_core::cluster_rules::new_cluster_fm;
use pm_core::completion_rules::{dod_heading_mismatch, dod_open_items};
use pm_core::exit::EngineError;
use pm_core::py_imports::scan_imports;
use pm_infra::board_dashboard::refresh_board_locked;
use pm_infra::clock::{Clock, UtcInstant};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::paths::{home_at, wiki_dir};
use pm_infra::ticket_store::dump_cluster;
use pm_pycompat::pyjson::{loads, JValue};
use pm_pycompat::pyyaml::Value;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

const FIXTURE: &str = include_str!("fixtures/board_cmd_cases.hex");
/// 생성기가 홈 절대 경로를 바꿔 적은 자리 글.
const HOME_MARK: &str = "{home}";
const GROUPS: [&str; 5] = ["dashboard", "dashboard_noid", "dod", "imports", "cluster_record"];
/// 생성기의 고정 시각 `2026-12-10T00:00:00+00:00` 의 1970 부터 초.
const FIXED_SECONDS: i64 = 1_796_860_800;
/// 비교할 수 없는 형의 정렬 오류 — 종류만 비교한다.
const UNORDERABLE_PREFIX: &str = "'<' not supported between instances of";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> UtcInstant {
        UtcInstant { secs: FIXED_SECONDS, micros: 0 }
    }
    fn local_offset(&self, _at: UtcInstant) -> Result<i32, EngineError> {
        Ok(0)
    }
}

#[derive(Clone, Default)]
struct Memory(Rc<RefCell<Vec<u8>>>);

impl Write for Memory {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn unhex(s: &str) -> String {
    let bytes: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
    String::from_utf8(bytes).unwrap()
}

fn text(value: &JValue) -> &str {
    value.as_str().unwrap_or_else(|| panic!("글이 아니다: {value:?}"))
}

fn strings(value: &JValue) -> Vec<String> {
    match value {
        JValue::Arr(items) => items.iter().map(|item| text(item).to_string()).collect(),
        other => panic!("목록이 아니다: {other:?}"),
    }
}

/// 시험마다 비우는 폴더(끝나면 지운다).
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("board-cmd-parity-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 대시보드 — 티켓 파일을 쓰고 훑기·그리기·쓰기를 돌린 결과(board.md 또는 오류, 경고 줄).
fn dashboard(given: &JValue, want: &JValue, line: usize) {
    let scratch = Scratch::new();
    let tickets = scratch.0.join(".project_manager/wiki/tickets");
    for status in ["open", "claimed", "blocked", "done", "discarded"] {
        std::fs::create_dir_all(tickets.join(status)).unwrap();
    }
    let JValue::Arr(files) = given.get("files").unwrap() else { panic!() };
    for file in files {
        let JValue::Arr(parts) = file else { panic!() };
        std::fs::write(tickets.join(text(&parts[0])).join(text(&parts[1])), text(&parts[2])).unwrap();
    }
    let home = home_at(&scratch.0, None, None).unwrap();
    let errors = Memory::default();
    let out = Out::new(
        Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: Encoding::Utf8 },
        Sink { writer: Box::new(errors.clone()), terminal: false, encoding: Encoding::Utf8 },
    );
    let result = refresh_board_locked(&home, &FixedClock, &out);
    out.flush();
    // 홈 절대 경로는 자료의 `{home}` 자리로 바꾸고, 경로 구분자는 `/` 로 맞춘다(자료는 Linux 에서 만들었다).
    let warnings: Vec<String> = String::from_utf8(errors.0.borrow().clone())
        .unwrap()
        .replace(&*scratch.0.to_string_lossy(), HOME_MARK)
        .replace('\\', "/")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(warnings, strings(want.get("warnings").unwrap()), "줄 {line} 경고");
    match (result, want.get("raise")) {
        (Ok(()), None) => {
            let board = std::fs::read_to_string(wiki_dir(&home).join("board.md")).unwrap();
            assert_eq!(board, text(want.get("board").unwrap()), "줄 {line} board.md");
        }
        (Err(error), Some(kind)) => {
            assert_eq!(error.kind, text(kind), "줄 {line} 오류 종류");
            let expected = text(want.get("text").unwrap());
            if !expected.starts_with(UNORDERABLE_PREFIX) {
                assert_eq!(error.detail, expected, "줄 {line} 오류 글");
            }
        }
        (got, raise) => panic!("줄 {line}: 결과 갈래가 다르다 — Rust {got:?}, Python raise {raise:?}"),
    }
}

fn dod(given: &JValue, want: &JValue, line: usize) {
    let body = text(given.get("body").unwrap());
    assert_eq!(dod_open_items(body), strings(want.get("open").unwrap()), "줄 {line}");
    let heading = match want.get("heading").unwrap() {
        JValue::Null => None,
        other => Some(text(other).to_string()),
    };
    assert_eq!(dod_heading_mismatch(body), heading, "줄 {line} 헤딩");
}

fn imports(given: &JValue, want: &JValue, line: usize) {
    let scan = scan_imports(text(given.get("source").unwrap())).unwrap_or_else(|e| panic!("줄 {line}: {e}"));
    assert_eq!(scan.names.into_iter().collect::<Vec<_>>(), strings(want.get("names").unwrap()), "줄 {line} 이름");
    let JValue::Arr(targets) = want.get("targets").unwrap() else { panic!() };
    let want_targets: Vec<Vec<String>> = targets.iter().map(strings).collect();
    assert_eq!(scan.engine_targets.into_iter().collect::<Vec<_>>(), want_targets, "줄 {line} 대상");
}

fn cluster_record(given: &JValue, want: &JValue, line: usize) {
    let scratch = Scratch::new();
    std::fs::create_dir_all(scratch.0.join(".project_manager/wiki/tickets")).unwrap();
    let home = home_at(&scratch.0, None, None).unwrap();
    let base = match given.get("base_branch").unwrap() {
        JValue::Null => None,
        other => Some(text(other).to_string()),
    };
    let tickets = strings(given.get("tickets").unwrap());
    let mut fm = new_cluster_fm(text(given.get("cluster").unwrap()), &tickets, base.as_deref(), None, None);
    let JValue::Obj(extra) = given.get("extra").unwrap() else { panic!() };
    let Value::Map(entries) = &mut fm else { panic!() };
    for (key, value) in extra {
        entries.push((Value::Str(key.clone()), Value::Str(text(value).to_string())));
    }
    let path = dump_cluster(&home, &fm).unwrap();
    assert_eq!(path.file_name().unwrap().to_string_lossy(), text(want.get("name").unwrap()), "줄 {line} 이름");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text(want.get("bytes").unwrap()), "줄 {line} 바이트");
}

#[test]
fn every_line_of_every_group_matches_python() {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut compared = 0;
    let lines: Vec<&str> = FIXTURE.lines().collect();
    for (index, row) in lines.iter().enumerate() {
        let line = index + 1;
        let mut cells = row.split('\t');
        let (group, given, want) = (cells.next().unwrap(), cells.next().unwrap(), cells.next().unwrap());
        let given = loads(&unhex(given)).unwrap();
        let want = loads(&unhex(want)).unwrap();
        match group {
            "dashboard" | "dashboard_noid" => dashboard(&given, &want, line),
            "dod" => dod(&given, &want, line),
            "imports" => imports(&given, &want, line),
            "cluster_record" => cluster_record(&given, &want, line),
            other => panic!("모르는 묶음: {other}"),
        }
        *counts.entry(GROUPS.iter().find(|g| **g == group).copied().unwrap()).or_default() += 1;
        compared += 1;
    }
    assert_eq!(compared, lines.len(), "자료의 모든 줄을 대조했다");
    for group in GROUPS {
        assert!(counts.get(group).copied().unwrap_or(0) >= 1, "묶음 {group} 이 0줄이다");
    }
}
