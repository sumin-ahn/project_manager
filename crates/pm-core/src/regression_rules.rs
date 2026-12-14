//! 회귀·라이브 시험 기록과 플랫폼 결과 줄의 순수 판정 (Python `app/regression.py`·`app/completion_check.py` 의 판정 몫).
//!
//! 기록은 JSON 객체 항목(차례 그대로)으로 받는다. 키 모음이 다른 옛 기록은 판정 값으로 바꾸지 않고 부르는 쪽이 엔진 오류로
//! 끝낸다(`core_record_shape_problem`, 다른 동작 D3). 파일·프로세스를 건드리지 않는다.

use crate::reviewer_budget::python_type_name;
use pm_pycompat::pyfmt::{py_repr_str_list, py_splitlines};
use pm_pycompat::pyjson::{loads_rejecting_duplicates_with, py_repr_value, py_str_value, JValue, JsonErrorKind};
use std::collections::BTreeSet;

/// 플랫폼 칸 표준 출력의 결과 줄 머리.
pub const PM_QA_RESULT_PREFIX: &str = "PM_QA_RESULT_V1=";
/// core 기록의 키(작업공간 기록은 `WORKSPACE_RECORD_KEY` 를 더한다).
pub const CORE_RECORD_KEYS: [&str; 6] = ["head", "status", "rc", "conf_anchor", "command", "ts"];
pub const WORKSPACE_RECORD_KEY: &str = "session";
/// 플랫폼 칸 하나의 키.
pub const PLATFORM_CELL_KEYS: [&str; 7] = ["name", "command", "head", "status", "rc", "collected", "ts"];
/// 플랫폼 선언이 있는 라이브 시험 기록에서 `command`·`cwd` 를 뺀 키.
pub const PLATFORM_LIVE_TEST_KEYS: [&str; 6] = ["head", "status", "rc", "conf_anchor", "ts", "platforms"];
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

/// 참거짓이 아닌 정수 0 인가(Python `isinstance(rc, int) and not isinstance(rc, bool) and rc == 0`).
fn is_zero(value: Option<&JValue>) -> bool {
    matches!(value, Some(JValue::Int(0)))
}

/// 비지 않은 글인가.
fn is_nonempty_text(value: Option<&JValue>) -> bool {
    matches!(value, Some(JValue::Str(text)) if !text.is_empty())
}

/// 참거짓이 아닌 양의 정수인가(큰 정수 포함).
fn is_positive_int(value: Option<&JValue>) -> bool {
    match value {
        Some(JValue::Int(number)) => *number > 0,
        Some(JValue::BigInt(digits)) => !digits.starts_with('-'),
        _ => false,
    }
}

/// 기록의 키 모음이 core 기록(작업공간이면 `session` 더함)과 다르면 그 사유(`키가 다르다 (<정렬한 키>)`). 같으면 None.
pub fn core_record_shape_problem(data: &Fields, workspace: bool) -> Option<String> {
    let mut expected: BTreeSet<&str> = CORE_RECORD_KEYS.into_iter().collect();
    if workspace {
        expected.insert(WORKSPACE_RECORD_KEY);
    }
    let found = keys(data);
    (found != expected).then(|| format!("키가 다르다 ({})", py_repr_str_list(&found.into_iter().collect::<Vec<_>>())))
}

/// `_core_record_stale` — 기록이 대상 트리 `tree`(절대 경로 글)·HEAD `head`·명령 `command`(·작업공간 `session`)의 것이 아니면 그
/// 사유. 키 모음은 읽을 때 이미 확인했다(`core_record_shape_problem`).
pub fn core_record_stale(data: &Fields, tree: &str, head: &str, command: &str, session: Option<&str>) -> Option<String> {
    if !is_text(field(data, "conf_anchor"), tree) {
        return Some("다른 트리의 기록".into());
    }
    if !is_text(field(data, "head"), head) {
        return Some(format!("기록 {} ≠ HEAD {}", short(&py_str_value(field(data, "head"))), short(head)));
    }
    if let Some(session) = session {
        if !is_text(field(data, WORKSPACE_RECORD_KEY), session) {
            return Some("다른 작업공간의 기록".into());
        }
    }
    if !is_text(field(data, "command"), command) {
        return Some("검증 명령이 바뀌었다".into());
    }
    if !is_nonempty_text(field(data, "ts")) {
        return Some("기록 시각 없음".into());
    }
    None
}

/// `_core_record_green` — `status == "pass"` 이고 `rc` 가 참거짓이 아닌 정수 0.
pub fn core_record_green(data: &Fields) -> bool {
    is_text(field(data, "status"), "pass") && is_zero(field(data, "rc"))
}

/// `_slot_state_label` — `<라벨>=<상태>(rc=<rc>)`, rc 가 없거나 null 이면 상태만.
pub fn slot_state_label(label: &str, state: &str, rc: Option<&JValue>) -> String {
    match rc {
        None | Some(JValue::Null) => format!("{label}={state}"),
        Some(value) => format!("{label}={state}(rc={})", py_str_value(Some(value))),
    }
}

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

/// `_platform_record_problem` — 라이브 시험 기록(core 스냅숏 + 플랫폼 칸, `command`·`cwd` 를 뺀 것)이 지금 선언과 정확히 맞는가.
/// `conf_anchor` 는 대상 저장소의 절대 경로 글이다.
pub fn platform_record_problem(data: &Fields, conf_anchor: &str, expected_head: &str, commands: &[(String, String)]) -> Option<String> {
    if keys(data) != PLATFORM_LIVE_TEST_KEYS.into_iter().collect() {
        return Some("aggregate schema mismatch".into());
    }
    if !is_text(field(data, "status"), "pass") {
        return Some("aggregate status mismatch".into());
    }
    if !is_text(field(data, "head"), expected_head) {
        return Some("aggregate head mismatch".into());
    }
    if !is_zero(field(data, "rc")) {
        return Some("aggregate rc mismatch".into());
    }
    if !is_nonempty_text(field(data, "ts")) {
        return Some("aggregate timestamp missing".into());
    }
    if !is_text(field(data, "conf_anchor"), conf_anchor) {
        return Some("conf_anchor mismatch".into());
    }
    let Some(JValue::Arr(cells)) = field(data, "platforms").filter(|cells| matches!(cells, JValue::Arr(items) if items.len() == commands.len()))
    else {
        return Some("platform list missing/count mismatch".into());
    };
    let cell_keys: BTreeSet<&str> = PLATFORM_CELL_KEYS.into_iter().collect();
    for (cell, (name, command)) in cells.iter().zip(commands) {
        let JValue::Obj(cell) = cell else { return Some(format!("platform[{name}] schema mismatch")) };
        if keys(cell) != cell_keys {
            return Some(format!("platform[{name}] schema mismatch"));
        }
        let evidence = is_text(field(cell, "name"), name)
            && is_text(field(cell, "command"), command)
            && is_text(field(cell, "head"), expected_head)
            && is_text(field(cell, "status"), "pass")
            && is_zero(field(cell, "rc"))
            && is_positive_int(field(cell, "collected"))
            && is_nonempty_text(field(cell, "ts"));
        if !evidence {
            return Some(format!("platform[{name}] evidence mismatch/red"));
        }
    }
    None
}

/// `live-test check` 의 rev 비교 — `rev` 가 7글자 이상이고 기록 head 가 글이며 `rev` 로 시작한다.
pub fn live_test_rev_matches(rev: &str, head: Option<&JValue>) -> bool {
    rev.chars().count() >= MIN_SHORT_REV && matches!(head, Some(JValue::Str(head)) if head.starts_with(rev))
}

/// 기록 최상위가 객체가 아닐 때의 글 조각(`최상위가 <형> 다`).
pub fn top_level_problem(value: &JValue) -> String {
    format!("최상위가 {} 다", python_type_name(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_pycompat::pyjson::loads;

    fn obj(text: &str) -> Vec<(String, JValue)> {
        match loads(text).unwrap() {
            JValue::Obj(entries) => entries,
            other => panic!("{other:?}"),
        }
    }

    const TREE: &str = "/w/code_1";
    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    fn core(extra: &str) -> Vec<(String, JValue)> {
        obj(&format!(
            r#"{{"head": "{HEAD}", "status": "pass", "rc": 0, "conf_anchor": "{TREE}", "command": "make check", "ts": "2026-12-11T00:00:00Z"{extra}}}"#
        ))
    }

    #[test]
    fn shape_problem_names_the_sorted_keys() {
        assert_eq!(core_record_shape_problem(&core(""), false), None);
        assert_eq!(core_record_shape_problem(&core(r#", "session": "t1""#), true), None);
        assert_eq!(
            core_record_shape_problem(&core(r#", "scope": "x""#), false).as_deref(),
            Some("키가 다르다 (['command', 'conf_anchor', 'head', 'rc', 'scope', 'status', 'ts'])")
        );
        assert!(core_record_shape_problem(&core(""), true).is_some());
    }

    /// 사유 차례: 트리 → HEAD → 작업공간 → 명령 → 시각.
    #[test]
    fn stale_reasons_keep_their_order() {
        let record = core("");
        assert_eq!(core_record_stale(&record, TREE, HEAD, "make check", None), None);
        assert_eq!(core_record_stale(&record, "/w/other", "fff", "x", None).as_deref(), Some("다른 트리의 기록"));
        assert_eq!(core_record_stale(&record, TREE, "fedcba9876", "x", None).as_deref(), Some("기록 01234567 ≠ HEAD fedcba98"));
        assert_eq!(core_record_stale(&record, TREE, HEAD, "x", Some("t1")).as_deref(), Some("다른 작업공간의 기록"));
        assert_eq!(core_record_stale(&record, TREE, HEAD, "make test", None).as_deref(), Some("검증 명령이 바뀌었다"));
        let no_ts = obj(&format!(r#"{{"head": "{HEAD}", "status": "pass", "rc": 0, "conf_anchor": "{TREE}", "command": "c", "ts": ""}}"#));
        assert_eq!(core_record_stale(&no_ts, TREE, HEAD, "c", None).as_deref(), Some("기록 시각 없음"));
        let null_head = obj(r#"{"head": null, "conf_anchor": "/w/code_1"}"#);
        assert_eq!(core_record_stale(&null_head, TREE, HEAD, "c", None).as_deref(), Some("기록 None ≠ HEAD 01234567"));
    }

    /// green 은 `pass` 와 참거짓이 아닌 정수 0 뿐이다(`rc: true`·`false`·`0.0`·`"0"` 은 아님).
    #[test]
    fn green_rejects_booleans_and_non_integers() {
        assert!(core_record_green(&core("")));
        for rc in ["true", "false", "0.0", "\"0\"", "null", "3"] {
            let record = obj(&format!(r#"{{"status": "pass", "rc": {rc}}}"#));
            assert!(!core_record_green(&record), "{rc}");
        }
        assert!(!core_record_green(&obj(r#"{"status": "fail", "rc": 0}"#)));
    }

    #[test]
    fn slot_label_shows_rc_when_present() {
        assert_eq!(slot_state_label("t1@work/c_1", "missing", None), "t1@work/c_1=missing");
        assert_eq!(slot_state_label("t1@work/c_1", "red", Some(&JValue::Null)), "t1@work/c_1=red");
        assert_eq!(slot_state_label("t1@work/c_1", "red", Some(&JValue::Int(3))), "t1@work/c_1=red(rc=3)");
        assert_eq!(slot_state_label("a", "stale", Some(&JValue::Str("head-drift".into()))), "a=stale(rc=head-drift)");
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

    fn live(extra: &str, cells: &str) -> Vec<(String, JValue)> {
        obj(&format!(r#"{{"head": "h1", "status": "pass", "rc": 0, "ts": "t", "conf_anchor": "/w/c", "platforms": [{cells}]{extra}}}"#))
    }

    #[test]
    fn evidence_problem_checks_each_field() {
        let cell = r#"{"name": "linux", "command": "c1", "head": "h1", "status": "pass", "rc": 0, "collected": 2, "ts": "t"}"#;
        let commands = vec![("linux".to_string(), "c1".to_string())];
        assert_eq!(platform_record_problem(&live("", cell), "/w/c", "h1", &commands), None);
        let problem = |record: &Fields, head: &str| platform_record_problem(record, "/w/c", head, &commands);
        assert_eq!(problem(&live(r#", "session": "s""#, cell), "h1").as_deref(), Some("aggregate schema mismatch"));
        assert_eq!(problem(&live("", cell), "h2").as_deref(), Some("aggregate head mismatch"));
        assert_eq!(platform_record_problem(&live("", cell), "/w/d", "h1", &commands).as_deref(), Some("conf_anchor mismatch"));
        assert_eq!(problem(&live("", ""), "h1").as_deref(), Some("platform list missing/count mismatch"));
        assert_eq!(problem(&live("", "1"), "h1").as_deref(), Some("platform[linux] schema mismatch"));
        let red = cell.replace("\"collected\": 2", "\"collected\": 0");
        assert_eq!(problem(&live("", &red), "h1").as_deref(), Some("platform[linux] evidence mismatch/red"));
        let rc_true = obj(r#"{"head": "h1", "status": "pass", "rc": true, "ts": "t", "conf_anchor": "/w/c", "platforms": []}"#);
        assert_eq!(problem(&rc_true, "h1").as_deref(), Some("aggregate rc mismatch"));
    }

    /// rev 는 7글자 이상 앞자리 일치일 때만 같은 커밋이다(6자는 아니다).
    #[test]
    fn rev_needs_seven_leading_characters() {
        let head = JValue::Str(HEAD.into());
        assert!(live_test_rev_matches(HEAD, Some(&head)));
        assert!(live_test_rev_matches(&HEAD[..7], Some(&head)));
        assert!(!live_test_rev_matches(&HEAD[..6], Some(&head)));
        assert!(!live_test_rev_matches("1234567", Some(&head)));
        assert!(!live_test_rev_matches(&HEAD[..7], Some(&JValue::Null)));
        assert!(!live_test_rev_matches(&HEAD[..7], None));
    }
}
