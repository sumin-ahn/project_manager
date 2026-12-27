//! 전체 시험과 실제 환경 시험의 기록 한 줄, 그 판정, 플랫폼 결과 줄의 판정. 파일과 프로세스를 건드리지 않는다.

use pm_pycompat::pyfmt::{py_repr_str_list, py_splitlines};
use pm_pycompat::pyjson::{dumps, loads, loads_rejecting_duplicates_with, py_repr_value, JValue, JsonErrorKind, JsonLayout};
use std::collections::BTreeSet;

/// 플랫폼 칸 표준 출력의 결과 줄 머리.
pub const PM_QA_RESULT_PREFIX: &str = "PM_QA_RESULT_V1=";
/// git 이 설정 없이 줄여 보여 주는 커밋 ID 의 가장 짧은 길이. 이보다 짧은 `--rev` 는 같은 커밋으로 보지 않는다.
pub const MIN_SHORT_REV: usize = 7;
/// 결과 줄 JSON 의 키.
const MARKER_KEYS: [&str; 4] = ["platform", "head", "status", "collected"];
/// 기록 값 앞자리 표시 길이(`[:8]`).
const SHORT_HEAD_CHARS: usize = 8;
/// JSONDecodeError 글의 위치 꼬리(`: line N column M (char K)`) 머리.
const DECODE_POSITION_MARK: &str = ": line ";

/// JSON 객체 항목(차례 그대로).
pub type Fields = [(String, JValue)];

fn field<'a>(data: &'a Fields, key: &str) -> Option<&'a JValue> {
    data.iter().find(|(name, _)| name == key).map(|(_, value)| value)
}

fn is_text(value: Option<&JValue>, text: &str) -> bool {
    matches!(value, Some(JValue::Str(found)) if found == text)
}

fn keys(data: &Fields) -> BTreeSet<&str> {
    data.iter().map(|(name, _)| name.as_str()).collect()
}

/// `str(value)[:8]` — 글자 단위 앞 8자.
pub fn short(text: &str) -> String {
    text.chars().take(SHORT_HEAD_CHARS).collect()
}

/// 참거짓이 아닌 양의 정수인가(큰 정수 포함).
fn is_positive_int(value: Option<&JValue>) -> bool {
    match value {
        Some(JValue::Int(number)) => *number > 0,
        Some(JValue::BigInt(digits)) => !digits.starts_with('-'),
        _ => false,
    }
}

// ── 기록 한 줄과 판정 ─────────────────────────────────────────────────────

/// 기록 파일에 남기는 줄 수.
pub const KEPT_ROWS: usize = 200;
const PASS: &str = "pass";
const FAIL: &str = "fail";
const APPROVED: &str = "approved";
/// 화면에 보이는 커밋 번호의 글자 수.
const SHOWN_COMMIT_CHARS: usize = 7;

/// 끝까지 돈 시험 한 줄. `approved` 가 있으면 실제 환경 시험이고, 안쪽은 사용자가 허락한 시각이다(사용자의 터미널이면 None).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestRow {
    /// 시험한 내용의 열쇠.
    pub tree: String,
    /// 시험한 커밋. 커밋하기 전에 제출이 돌린 시험이면 빈 글이다.
    pub head: String,
    pub command: String,
    pub passed: bool,
    pub rc: i64,
    pub seconds: u64,
    /// PM 홈에서의 폴더(`/` 구분). PM 홈 자신이면 `.` 이다.
    pub place: String,
    /// 실패한 내용을 다시 돌린 까닭.
    pub after_failure: Option<String>,
    pub at: String,
    pub approved: Option<Option<String>>,
}

impl TestRow {
    /// 모르는 칸은 지나간다(판이 다른 PC 가 함께 쓴다). 칸이 빠졌거나 꼴이 다르면 오류다.
    pub fn from_line(line: &str) -> Result<TestRow, String> {
        let value = loads(line).map_err(|error| error.message)?;
        let JValue::Obj(row) = &value else { return Err("객체가 아니다".into()) };
        let get = |key: &str| field(row, key).ok_or_else(|| format!("{key} 칸이 없다"));
        let wrong = |key: &str| format!("{key} 칸의 꼴이 다르다");
        let text = |key: &str| get(key)?.as_str().map(str::to_string).ok_or_else(|| wrong(key));
        let optional = |key: &str| match get(key)? {
            JValue::Null => Ok(None),
            value => value.as_str().map(|text| Some(text.to_string())).ok_or_else(|| wrong(key)),
        };
        let number = |key: &str| get(key)?.as_int().ok_or_else(|| wrong(key));
        Ok(TestRow {
            tree: text("tree")?,
            head: text("head")?,
            command: text("command")?,
            passed: match text("status")?.as_str() {
                PASS => true,
                FAIL => false,
                _ => return Err(wrong("status")),
            },
            rc: number("rc")?.try_into().map_err(|_| wrong("rc"))?,
            seconds: number("seconds")?.try_into().map_err(|_| wrong("seconds"))?,
            place: text("place")?,
            after_failure: optional("after_failure")?,
            at: text("at")?,
            approved: if field(row, APPROVED).is_some() { Some(optional(APPROVED)?) } else { None },
        })
    }

    pub fn status(&self) -> &'static str {
        if self.passed { PASS } else { FAIL }
    }

    pub fn to_value(&self) -> JValue {
        let text = |value: &str| JValue::Str(value.to_string());
        let optional = |value: &Option<String>| value.as_deref().map_or(JValue::Null, text);
        let mut pairs = vec![
            ("tree".to_string(), text(&self.tree)),
            ("head".to_string(), text(&self.head)),
            ("command".to_string(), text(&self.command)),
            ("status".to_string(), text(self.status())),
            ("rc".to_string(), JValue::Int(self.rc.into())),
            ("seconds".to_string(), JValue::Int(self.seconds.into())),
            ("place".to_string(), text(&self.place)),
            ("after_failure".to_string(), optional(&self.after_failure)),
            ("at".to_string(), text(&self.at)),
        ];
        pairs.extend(self.approved.as_ref().map(|at| (APPROVED.to_string(), optional(at))));
        JValue::Obj(pairs)
    }

    pub fn to_line(&self) -> String {
        dumps(&self.to_value(), JsonLayout::OneLine)
    }

    /// 화면에 보이는 커밋.
    pub fn commit_text(&self) -> String {
        if self.head.is_empty() { "커밋하기 전".into() } else { format!("커밋 {}", self.head.chars().take(SHOWN_COMMIT_CHARS).collect::<String>()) }
    }
}

/// 그 내용과 명령의 판정.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Passed(TestRow),
    Failed(TestRow),
    Missing,
    /// 검증하지 않기로 한 저장소다.
    NoTests,
}

fn verdict_of(row: &TestRow) -> Verdict {
    if row.passed { Verdict::Passed(row.clone()) } else { Verdict::Failed(row.clone()) }
}

/// 트리와 명령이 같은 전체 시험의 줄을 차례로 읽는다. 실패한 뒤에는 까닭을 적은 통과만 통과로 본다. 시각은 보지 않는다.
pub fn judge(rows: &[TestRow], tree: &str, command: &str) -> Verdict {
    let same = rows.iter().filter(|row| row.approved.is_none() && row.tree == tree && row.command == command);
    same.fold(Verdict::Missing, |now, row| match now {
        Verdict::Failed(_) if row.passed && row.after_failure.is_none() => now,
        _ => verdict_of(row),
    })
}

/// 실제 환경 시험의 판정. 그 커밋과 명령의 마지막 줄이다.
pub fn live_verdict(rows: &[TestRow], rev: &str, command: &str) -> Verdict {
    let last = rows.iter().rev().find(|row| row.approved.is_some() && row.command == command && live_test_rev_matches(rev, &row.head));
    last.map_or(Verdict::Missing, verdict_of)
}

/// 이 명령이 지난번에 걸린 초.
pub fn last_seconds(rows: &[TestRow], command: &str) -> Option<u64> {
    rows.iter().rev().find(|row| row.command == command).map(|row| row.seconds)
}

pub fn verdict_text(verdict: &Verdict, command: &str) -> String {
    match verdict {
        Verdict::Passed(row) => format!("통과: `{command}` ({}, {}초, {})", row.commit_text(), row.seconds, row.at),
        Verdict::Failed(row) => format!("실패: `{command}` 종료 {} ({}, {}초, {})", row.rc, row.commit_text(), row.seconds, row.at),
        Verdict::Missing => format!("기록 없음: `{command}`"),
        Verdict::NoTests => "시험 없음: 검증하지 않기로 했다".into(),
    }
}

// ── 플랫폼 결과 줄 ────────────────────────────────────────────────────────

/// 결과 줄의 중복 키 글(Python `ValueError(f"duplicate member: {key}")`).
fn marker_duplicate(key: &str) -> String {
    format!("duplicate member: {key}")
}

/// JSONDecodeError 의 `msg`(위치 꼬리를 뗀 글).
fn decode_message(message: &str, kind: JsonErrorKind) -> String {
    match (kind, message.rfind(DECODE_POSITION_MARK)) {
        (JsonErrorKind::Invalid, Some(at)) if message.ends_with(')') => message[..at].to_string(),
        _ => message.to_string(),
    }
}

/// `_platform_marker` — 표준 출력에서 결과 줄을 정확히 하나 읽는다. 없거나 여럿이거나 깨지면 Python 의 사유 글.
pub fn platform_marker(stdout: &str) -> Result<Vec<(String, JValue)>, String> {
    let markers: Vec<&str> = py_splitlines(stdout, false).into_iter().filter(|line| line.starts_with(PM_QA_RESULT_PREFIX)).collect();
    if markers.len() != 1 {
        return Err(format!("marker count={} (exactly 1 required)", markers.len()));
    }
    let payload = loads_rejecting_duplicates_with(&markers[0][PM_QA_RESULT_PREFIX.len()..], marker_duplicate)
        .map_err(|error| format!("marker JSON invalid: {}", decode_message(&error.message, error.kind)))?;
    let JValue::Obj(entries) = payload else { return Err("marker payload is not an object".into()) };
    let found = keys(&entries);
    if found != MARKER_KEYS.into_iter().collect() {
        return Err(format!("marker key set mismatch: {}", py_repr_str_list(&found.into_iter().collect::<Vec<_>>())));
    }
    Ok(entries)
}

/// 플랫폼 칸 하나의 판정 — 기록 칸의 `status`·`rc`·`head`·`collected` 와 출력 줄의 사유.
#[derive(Debug, Clone, PartialEq)]
pub struct CellVerdict {
    pub passed: bool,
    pub status: &'static str,
    pub rc: JValue,
    pub note: String,
    pub head: JValue,
    pub collected: JValue,
}

/// `_run_platform_cells` 의 칸 판정 — 명령 rc, 결과 줄, 실행 뒤 호스트 HEAD 로 pass·fail 과 사유를 정한다. 사유 차례: 명령 rc →
/// 호스트 HEAD → 결과 줄 → platform → head → status → collected.
pub fn platform_cell_verdict(name: &str, expected_head: &str, rc: i64, stdout: &str, host_head: &str) -> CellVerdict {
    let marker = platform_marker(stdout);
    let payload: Option<&Fields> = marker.as_ref().ok().map(Vec::as_slice);
    let get = |key: &str| payload.and_then(|payload| field(payload, key));
    let collected = get("collected").cloned().unwrap_or(JValue::Null);
    let head = match payload {
        Some(_) => get("head").cloned().unwrap_or(JValue::Null),
        None => JValue::Str(String::new()),
    };
    let passed = rc == 0
        && marker.is_ok()
        && is_text(get("platform"), name)
        && is_text(get("head"), expected_head)
        && is_text(get("status"), "pass")
        && is_positive_int(Some(&collected))
        && host_head == expected_head;
    if passed {
        return CellVerdict { passed, status: "pass", rc: JValue::Int(0), note: String::new(), head, collected };
    }
    let shown = |key: &str| py_repr_value(get(key).unwrap_or(&JValue::Null));
    let (rc_value, note) = if rc != 0 {
        (JValue::Int(i128::from(rc)), format!("command rc={rc}"))
    } else if host_head != expected_head {
        let host = if host_head.is_empty() { "?".to_string() } else { short(host_head) };
        (JValue::Str("head-drift".into()), format!("host HEAD {host} != {}", short(expected_head)))
    } else if let Err(problem) = &marker {
        (JValue::Str("invalid-result".into()), problem.clone())
    } else if !is_text(get("platform"), name) {
        (JValue::Str("platform-mismatch".into()), format!("marker platform={}", shown("platform")))
    } else if !is_text(get("head"), expected_head) {
        (JValue::Str("head-mismatch".into()), format!("marker head={}", shown("head")))
    } else if !is_text(get("status"), "pass") {
        (JValue::Str("status-not-pass".into()), format!("marker status={}", shown("status")))
    } else {
        (JValue::Str("collection-invalid".into()), format!("marker collected={}", py_repr_value(&collected)))
    };
    CellVerdict { passed, status: "fail", rc: rc_value, note, head, collected }
}

/// `rev` 가 7글자 이상이고 `head` 가 그것으로 시작하는가.
pub fn live_test_rev_matches(rev: &str, head: &str) -> bool {
    rev.chars().count() >= MIN_SHORT_REV && head.starts_with(rev)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    fn row(passed: bool, after_failure: Option<&str>) -> TestRow {
        TestRow {
            tree: "t1".into(),
            head: HEAD.into(),
            command: "make check".into(),
            passed,
            rc: if passed { 0 } else { 101 },
            seconds: 124,
            place: "work/shop_1".into(),
            after_failure: after_failure.map(str::to_string),
            at: "2026-12-23T12:10:44+09:00".into(),
            approved: None,
        }
    }

    #[test]
    fn a_row_is_read_back_and_unknown_keys_pass() {
        let plain = row(true, None);
        assert_eq!(
            plain.to_line(),
            format!(r#"{{"tree": "t1", "head": "{HEAD}", "command": "make check", "status": "pass", "rc": 0, "seconds": 124, "place": "work/shop_1", "after_failure": null, "at": "2026-12-23T12:10:44+09:00"}}"#)
        );
        let rows = [plain.clone(), row(false, Some("디스크가 찼다")), TestRow { approved: Some(None), ..plain.clone() }, TestRow { approved: Some(Some("2026".into())), ..plain.clone() }];
        for row in rows {
            assert_eq!(TestRow::from_line(&row.to_line()), Ok(row));
        }
        let later = plain.to_line().replace("}", r#", "new": [1]}"#);
        assert_eq!(TestRow::from_line(&later), Ok(plain));
    }

    /// 칸이 빠졌거나 꼴이 다르거나 객체가 아닌 줄은 오류다.
    #[test]
    fn a_broken_row_is_an_error() {
        let line = row(true, None).to_line();
        for key in ["tree", "head", "command", "status", "rc", "seconds", "place", "after_failure", "at"] {
            let missing = line.replace(&format!("\"{key}\""), "\"other\"");
            assert_eq!(TestRow::from_line(&missing), Err(format!("{key} 칸이 없다")));
        }
        for (from, to, want) in [
            ("\"pass\"", "\"green\"", "status 칸의 꼴이 다르다"),
            ("\"rc\": 0", "\"rc\": true", "rc 칸의 꼴이 다르다"),
            ("\"rc\": 0", "\"rc\": 99999999999999999999", "rc 칸의 꼴이 다르다"),
            ("124", "-1", "seconds 칸의 꼴이 다르다"),
            ("\"t1\"", "null", "tree 칸의 꼴이 다르다"),
        ] {
            assert_eq!(TestRow::from_line(&line.replace(from, to)), Err(want.into()), "{to}");
        }
        for broken in ["[1]", "3", "", "{", &"[".repeat(100_000)] {
            assert!(TestRow::from_line(broken).is_err());
        }
    }

    /// 실패한 뒤에는 까닭을 적은 통과만 통과다. 다른 트리와 명령, 실제 환경 시험의 줄은 보지 않는다.
    #[test]
    fn only_a_pass_with_a_reason_lifts_a_failure() {
        let (pass, fail, reasoned) = (row(true, None), row(false, None), row(true, Some("원격이 멎음")));
        let state = |rows: &[&TestRow]| match judge(&rows.iter().map(|row| (*row).clone()).collect::<Vec<_>>(), "t1", "make check") {
            Verdict::Passed(row) => format!("통과 {}", row.after_failure.unwrap_or_default()),
            Verdict::Failed(_) => "실패".into(),
            Verdict::Missing => "없음".into(),
            Verdict::NoTests => unreachable!(),
        };
        let cases: [(&[&TestRow], &str); 7] = [
            (&[], "없음"),
            (&[&pass], "통과 "),
            (&[&pass, &fail], "실패"),
            (&[&fail, &pass], "실패"),
            (&[&fail, &reasoned], "통과 원격이 멎음"),
            (&[&fail, &reasoned, &pass], "통과 "),
            (&[&fail, &reasoned, &fail, &pass], "실패"),
        ];
        for (rows, want) in cases {
            assert_eq!(state(rows), want, "{rows:?}");
        }
        for other in [TestRow { tree: "t2".into(), ..pass.clone() }, TestRow { command: "x".into(), ..pass.clone() }, TestRow { approved: Some(None), ..pass.clone() }] {
            assert_eq!(state(&[&other]), "없음");
            assert_eq!(state(&[&fail, &other]), "실패");
        }
    }

    /// 실제 환경 시험은 그 커밋의 마지막 줄이다. 전체 시험의 줄은 보지 않는다.
    #[test]
    fn a_live_verdict_is_the_last_row_of_the_commit() {
        let live = |passed| TestRow { approved: Some(None), ..row(passed, None) };
        assert_eq!(live_verdict(&[row(true, None)], HEAD, "make check"), Verdict::Missing);
        assert_eq!(live_verdict(&[live(false), live(true)], &HEAD[..7], "make check"), Verdict::Passed(live(true)));
        assert_eq!(live_verdict(&[live(true), live(false)], HEAD, "make check"), Verdict::Failed(live(false)));
        assert_eq!(live_verdict(&[live(true)], HEAD, "other"), Verdict::Missing);
        assert_eq!(live_verdict(&[live(true)], "fedcba9", "make check"), Verdict::Missing);
        assert_eq!(last_seconds(&[row(true, None), TestRow { seconds: 7, ..live(true) }], "make check"), Some(7));
        assert_eq!(last_seconds(&[row(true, None)], "other"), None);
    }

    #[test]
    fn verdict_text_names_the_commit_or_says_it_was_before_one() {
        let shown = |verdict| verdict_text(&verdict, "make check");
        assert_eq!(shown(Verdict::Passed(row(true, None))), "통과: `make check` (커밋 0123456, 124초, 2026-12-23T12:10:44+09:00)");
        let before = TestRow { head: String::new(), ..row(false, None) };
        assert_eq!(shown(Verdict::Failed(before)), "실패: `make check` 종료 101 (커밋하기 전, 124초, 2026-12-23T12:10:44+09:00)");
        assert_eq!(shown(Verdict::Missing), "기록 없음: `make check`");
    }

    /// 결과 줄 0·1·2개, 깨진 JSON(위치 꼬리 뗌), 중복 키, 객체 아님, 키 다름, CRLF.
    #[test]
    fn marker_parsing_covers_every_branch() {
        let good = r#"PM_QA_RESULT_V1={"platform": "linux", "head": "h", "status": "pass", "collected": 3}"#;
        assert_eq!(platform_marker("").unwrap_err(), "marker count=0 (exactly 1 required)");
        assert_eq!(platform_marker(&format!("{good}\n{good}\n")).unwrap_err(), "marker count=2 (exactly 1 required)");
        assert_eq!(platform_marker(&format!("noise\r\n{good}\r\n")).unwrap().len(), 4);
        assert_eq!(platform_marker("PM_QA_RESULT_V1={").unwrap_err(), "marker JSON invalid: Expecting property name enclosed in double quotes");
        assert_eq!(platform_marker("PM_QA_RESULT_V1={} x").unwrap_err(), "marker JSON invalid: Extra data");
        assert_eq!(
            platform_marker(r#"PM_QA_RESULT_V1={"platform": "a", "platform": "b"}"#).unwrap_err(),
            "marker JSON invalid: duplicate member: platform"
        );
        assert_eq!(platform_marker("PM_QA_RESULT_V1=[1]").unwrap_err(), "marker payload is not an object");
        assert_eq!(
            platform_marker(r#"PM_QA_RESULT_V1={"platform": "a", "extra": 1}"#).unwrap_err(),
            "marker key set mismatch: ['extra', 'platform']"
        );
        assert_eq!(platform_marker(&format!(" {good}")).unwrap_err(), "marker count=0 (exactly 1 required)");
    }

    #[test]
    fn cell_verdict_reasons_follow_the_python_order() {
        let line = |platform: &str, head: &str, status: &str, collected: &str| {
            format!(r#"PM_QA_RESULT_V1={{"platform": {platform}, "head": {head}, "status": {status}, "collected": {collected}}}"#)
        };
        let ok = line("\"linux\"", "\"h1\"", "\"pass\"", "2");
        let pass = platform_cell_verdict("linux", "h1", 0, &ok, "h1");
        assert_eq!((pass.passed, pass.status, pass.rc.clone(), pass.head.clone(), pass.collected.clone()), (true, "pass", JValue::Int(0), JValue::Str("h1".into()), JValue::Int(2)));
        let cases: [(i64, String, &str, JValue, &str); 9] = [
            (3, ok.clone(), "h1", JValue::Int(3), "command rc=3"),
            (0, ok.clone(), "h2", JValue::Str("head-drift".into()), "host HEAD h2 != h1"),
            (0, ok.clone(), "", JValue::Str("head-drift".into()), "host HEAD ? != h1"),
            (0, String::new(), "h1", JValue::Str("invalid-result".into()), "marker count=0 (exactly 1 required)"),
            (0, line("\"mac\"", "\"h1\"", "\"pass\"", "2"), "h1", JValue::Str("platform-mismatch".into()), "marker platform='mac'"),
            (0, line("\"linux\"", "null", "\"pass\"", "2"), "h1", JValue::Str("head-mismatch".into()), "marker head=None"),
            (0, line("\"linux\"", "\"h1\"", "\"fail\"", "2"), "h1", JValue::Str("status-not-pass".into()), "marker status='fail'"),
            (0, line("\"linux\"", "\"h1\"", "\"pass\"", "0"), "h1", JValue::Str("collection-invalid".into()), "marker collected=0"),
            (0, line("\"linux\"", "\"h1\"", "\"pass\"", "true"), "h1", JValue::Str("collection-invalid".into()), "marker collected=True"),
        ];
        for (rc, stdout, host, want_rc, note) in cases {
            let verdict = platform_cell_verdict("linux", "h1", rc, &stdout, host);
            assert_eq!((verdict.passed, verdict.status, verdict.rc, verdict.note.as_str()), (false, "fail", want_rc, note), "{stdout}");
        }
        assert_eq!(platform_cell_verdict("linux", "h1", 0, "", "h1").head, JValue::Str(String::new()));
    }

    /// rev 는 7글자 이상 앞자리 일치일 때만 같은 커밋이다(6자는 아니다).
    #[test]
    fn rev_needs_seven_leading_characters() {
        assert!(live_test_rev_matches(HEAD, HEAD));
        assert!(live_test_rev_matches(&HEAD[..7], HEAD));
        assert!(!live_test_rev_matches(&HEAD[..6], HEAD));
        assert!(!live_test_rev_matches("1234567", HEAD));
    }
}
