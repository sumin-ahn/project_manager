//! 부트스트랩 출력 해석과 세션·슬롯 진입의 순수 판정 (Python `domain/bootstrap_rules.py`).
//!
//! board·lint·git 출력은 Python `str.splitlines()` 로 줄을 가른다(`py_splitlines`). 정규식 `\s`·`\w`·`\b` 는 regex crate 의 글자 종류다(D16).

use crate::exit::EngineError;
use crate::handoff_text::TASK_TAG_PREFIX;
use crate::ticket_rules::{py_decimal_u64, STATUS_DIRS, TICKET_ID_PATTERN};
use crate::worktree_records::GitCompareResult;
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use pm_pycompat::pyjson::py_str_value;
use regex::Regex;
use std::sync::OnceLock;

/// `_CARD_TOOL_INVOKE` — 안내 명령의 엔진 도구 호출 앞부분.
pub const CARD_TOOL_INVOKE: &str = "python3 .project_manager/tools";
/// `_FIX_BRANCH_PREFIX` — 브랜치 이름 후보의 접두.
pub const FIX_BRANCH_PREFIX: &str = "task/";
/// `_FIX_BRANCH_SUFFIX_LIMIT` — 접두 후보에 붙이는 번호의 상한.
pub const FIX_BRANCH_SUFFIX_LIMIT: u32 = 20;
/// lint 경고에 보이는 대표 줄 수, 경고 전체·한 줄의 UTF-8 바이트 상한, 오류 발췌 줄 수.
pub const LINT_REPRESENTATIVE_LIMIT: usize = 3;
pub const LINT_WARNING_BYTE_LIMIT: usize = 2048;
pub const LINT_WARNING_LINE_BYTE_LIMIT: usize = 384;
pub const LINT_ERROR_EXCERPT_LIMIT: usize = 3;

/// `…`(UTF-8 3바이트).
const ELLIPSIS: &str = "…";

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("상수 정규식"))
}

fn board_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"^\s+\[(\w+)\s*\]")
}

fn open_ticket_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, &format!(r"^\s+\[open\s*\]\s+({TICKET_ID_PATTERN})\b"))
}

fn claimed_ticket_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, &format!(r"^\s+\[claimed\s*\]\s+({TICKET_ID_PATTERN})\b"))
}

fn lint_header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"^\s*⚠️\s+(?P<total>\d+)\s+lint issue\(s\)\s+\((?P<blocking>\d+)\s+blocking 차단\):\s*$")
}

fn lint_issue_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"^(?:\s*✗\s*\[[^\]]+\]|\s+\[[^\]]+\])")
}

fn lint_blocking_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"^\s*✗\s*\[[^\]]+\]")
}

fn lint_clean_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"^\s*✓\s*no lint issues\s*$")
}

/// `_LOG_HANDOFF_HEADER_RE` — 슬롯 태그 갈래는 뺐다(그 머리는 태그 없음으로 읽혀 소유 판정이 같다, 설계 8장).
fn log_handoff_header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(&format!(
            r"(?m)^(?P<line>## \[\d{{4}}-\d{{2}}-\d{{2}}\]\s+handoff\s*\|\s*PM\s+(?P<num>\d+)차(?:\s*\((?P<session>{}[^)]+)\))?.*)$",
            regex::escape(TASK_TAG_PREFIX)
        ))
        .expect("상수 정규식")
    })
}

/// `parse_board_counts` — board list 출력의 상태별 행 수(`STATUS_DIRS` 순서, 행이 없으면 0). board 가 모르는 상태는 버린다.
pub fn parse_board_counts(board_output: &str) -> Vec<(&'static str, u64)> {
    let mut counts: Vec<(&'static str, u64)> = STATUS_DIRS.iter().map(|status| (*status, 0)).collect();
    for line in py_splitlines(board_output, false) {
        let Some(caps) = board_line_re().captures(line) else { continue };
        if let Some((_, count)) = counts.iter_mut().find(|(status, _)| *status == &caps[1]) {
            *count += 1;
        }
    }
    counts
}

/// `parse_open_tickets` — board list 출력의 open 티켓 ID(접두 ID 와 숫자 ID).
pub fn parse_open_tickets(board_output: &str) -> Vec<&str> {
    py_splitlines(board_output, false)
        .into_iter()
        .filter_map(|line| open_ticket_re().captures(line).map(|caps| caps.get(1).expect("ID 묶음").as_str()))
        .collect()
}

/// 다른 창 글의 claim 중인 티켓 — board list 출력의 `[claimed]` 행 ID(처음 나온 차례, 겹친 ID 는 한 번). Python
/// `_handover_claimed_tickets` 는 출력 전체에서 ID 꼴을 주워 머리 줄의 경로 속 `T-<숫자>` 도 섞는다(R5-04 D10).
pub fn parse_claimed_tickets(board_output: &str) -> Vec<&str> {
    let mut seen: Vec<&str> = Vec::new();
    for line in py_splitlines(board_output, false) {
        if let Some(caps) = claimed_ticket_re().captures(line) {
            let id = caps.get(1).expect("ID 묶음").as_str();
            if !seen.contains(&id) {
                seen.push(id);
            }
        }
    }
    seen
}

/// `_lint_issue_lines` — `board lint --blocking` 상세의 issue 줄.
pub fn lint_issue_lines(lint_output: &str) -> Vec<&str> {
    py_splitlines(lint_output, false).into_iter().filter(|line| lint_issue_re().is_match(line)).collect()
}

/// `_LINT_BLOCKING_LINE.match` — 차단 issue 줄인가.
pub fn is_blocking_lint_line(line: &str) -> bool {
    lint_blocking_re().is_match(line)
}

fn lint_number(digits: &str) -> Result<u64, EngineError> {
    py_decimal_u64(digits)
        .ok_or_else(|| EngineError::new("OverflowError", format!("lint 수가 u64 범위를 넘는다: {}", py_repr_str(digits))))
}

/// `parse_lint_counts` — 머리 `⚠️ N lint issue(s) (M blocking 차단):` 의 (N, M), 머리가 없으면 issue 줄 수와 그 가운데 차단 줄 수,
/// `✓ no lint issues` 줄이면 (0, 0), 아무 신호도 없으면 None. 수가 u64 를 넘으면 `OverflowError`(Rust 판만, D2).
pub fn parse_lint_counts(lint_output: &str) -> Result<Option<(u64, u64)>, EngineError> {
    let lines = py_splitlines(lint_output, false);
    if let Some(caps) = lines.iter().find_map(|line| lint_header_re().captures(line)) {
        return Ok(Some((lint_number(&caps["total"])?, lint_number(&caps["blocking"])?)));
    }
    let issues = lint_issue_lines(lint_output);
    if !issues.is_empty() {
        let blocking = issues.iter().filter(|line| is_blocking_lint_line(line)).count();
        return Ok(Some((issues.len() as u64, blocking as u64)));
    }
    Ok(lines.iter().any(|line| lint_clean_re().is_match(line)).then_some((0, 0)))
}

/// `byte_limit` 이하 바이트의 가장 긴 글자 경계 앞부분.
fn utf8_prefix(text: &str, byte_limit: usize) -> &str {
    let mut end = byte_limit.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `_clip_utf8` — UTF-8 바이트 상한 안이면 그대로, 아니면 `…` 를 붙일 자리를 남기고 글자 경계에서 자른다(상한이 3바이트 미만이면 `…` 없이).
pub fn clip_utf8(text: &str, byte_limit: usize) -> String {
    if text.len() <= byte_limit {
        return text.to_string();
    }
    if byte_limit < ELLIPSIS.len() {
        return utf8_prefix(text, byte_limit).to_string();
    }
    format!("{}{ELLIPSIS}", utf8_prefix(text, byte_limit - ELLIPSIS.len()))
}

/// `_bounded_warning_with_details` — 후보 줄을 한 줄 상한으로 자른 뒤, `build_lines` 가 만든 경고 전체가 바이트 상한 안에 드는 동안만
/// 순서대로 채운다. 고정 줄 예산이 상한 안이라는 것은 부르는 쪽 계약이다(4줄 × 384 + 구분 3 < 2048).
pub fn bounded_warning_with_details(candidates: &[&str], build_lines: impl Fn(&[String]) -> Vec<String>) -> String {
    let bounded = |selected: &[String]| -> String {
        build_lines(selected).iter().map(|line| clip_utf8(line, LINT_WARNING_LINE_BYTE_LIMIT)).collect::<Vec<_>>().join("\n")
    };
    let mut selected: Vec<String> = Vec::new();
    for line in candidates.iter().map(|line| clip_utf8(line, LINT_WARNING_LINE_BYTE_LIMIT)) {
        selected.push(line);
        if bounded(&selected).len() > LINT_WARNING_BYTE_LIMIT {
            selected.pop();
            break;
        }
    }
    bounded(&selected)
}

/// `parse_git_log` — `git log --oneline` 의 (sha, 제목). 줄 앞뒤 공백을 떼고 빈 줄은 버리고 첫 스페이스에서 한 번 가른다.
pub fn parse_git_log(output: &str) -> Vec<(&str, &str)> {
    py_splitlines(output, false)
        .into_iter()
        .map(py_strip)
        .filter(|line| !line.is_empty())
        .map(|line| line.split_once(' ').unwrap_or((line, "")))
        .collect()
}

/// `parse_git_branch` — 앞뒤 공백을 뗀 브랜치 이름.
pub fn parse_git_branch(output: &str) -> &str {
    py_strip(output)
}

/// `parse_git_status` — 공백뿐인 줄을 뺀 줄 수로 `clean` 또는 `N files modified`.
pub fn parse_git_status(output: &str) -> String {
    match py_splitlines(output, false).into_iter().filter(|line| !py_strip(line).is_empty()).count() {
        0 => "clean".into(),
        count => format!("{count} files modified"),
    }
}

/// `_LOG_HANDOFF_HEADER_RE` 한 맞음 — 줄 전체, 차수 글, task 태그(`task:<이름>`, 없으면 None).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandoffHeader<'a> {
    pub line: &'a str,
    pub num: &'a str,
    pub tag: Option<&'a str>,
}

/// `_LOG_HANDOFF_HEADER_RE.finditer` — log 의 handoff 머리(`.search` 는 첫 항목).
pub fn handoff_headers(text: &str) -> Vec<HandoffHeader<'_>> {
    log_handoff_header_re()
        .captures_iter(text)
        .map(|caps| HandoffHeader {
            line: caps.name("line").expect("줄 묶음").as_str(),
            num: caps.name("num").expect("차수 묶음").as_str(),
            tag: caps.name("session").map(|tag| tag.as_str()),
        })
        .collect()
}

/// `_handoff_entry_owned` — 태그(앞뒤 공백을 뗌)가 비지 않고 `bound_session` 과 같을 때만 소유다. 무태그 머리는 늘 거짓이다(설계 8장).
pub fn handoff_entry_owned(tag: Option<&str>, bound_session: &str) -> bool {
    tag.map(py_strip).is_some_and(|tag| !tag.is_empty() && tag == bound_session)
}

/// `_phase0_diverge_reason` — 0단계 FAIL-LOUD 의 사유 한 줄. branch 표기는 Python `str()`(없음은 `None`).
pub fn phase0_diverge_reason(result: &GitCompareResult) -> String {
    if !result.branch_match {
        return format!(
            "기록 branch `{}` ≠ live branch `{}` — 브랜치가 바뀜(세션 중 checkout 또는 외부 개입)",
            py_str_value(Some(&result.recorded_branch)),
            py_str_value(Some(&result.live_branch))
        );
    }
    "같은 브랜치인데 live HEAD 가 기록 커밋의 후손이 아님 — reset·force·rebase 등 되감기/divergent(내 커밋 위 진행이 아님)".into()
}


#[cfg(test)]
mod tests {
    //! Python `test_pm_bootstrap_parsers.py` 15개와 `test_pm_state_per_slot.py` 1개, 소유 판정·0단계 사유.
    use super::*;
    use crate::worktree_records::HeadRelation;
    use pm_pycompat::pyjson::JValue;

    const BOARD_OUTPUT: &str = "보드 목록 (T-NNNN)\n\n  [done   ] T-0001  엔진 초기화                    pm    engine\n  [done   ] T-0002  보드 lint                       pm    engine\n  [open   ] T-0010  lite 어댑터                     -     adapter\n  [open   ] T-0026  엔진 코어 테스트 확충 — pm_log  -     test,engine\n  [claimed] T-0030  진행 중 작업                    pm    wip\n  [blocked] T-0040  의존 대기                       -     blocked\n";

    fn counts(pairs: &[(&'static str, u64)]) -> Vec<(&'static str, u64)> {
        STATUS_DIRS.iter().map(|status| (*status, pairs.iter().find(|(s, _)| s == status).map_or(0, |(_, n)| *n))).collect()
    }

    #[test]
    fn parse_board_counts_happy() {
        assert_eq!(parse_board_counts(BOARD_OUTPUT), counts(&[("open", 2), ("claimed", 1), ("blocked", 1), ("done", 2)]));
    }

    #[test]
    fn parse_board_counts_empty() {
        assert_eq!(parse_board_counts(""), counts(&[]));
    }

    #[test]
    fn parse_board_counts_ignores_unknown_status() {
        let out = "  [archived] T-0099  옛날 ticket  pm  old\n  [open   ] T-0100  새 ticket  -  new\n";
        assert_eq!(parse_board_counts(out), counts(&[("open", 1)]));
        // 앞 공백이 있어야 하고, 대문자 상태는 다른 이름이다. U+2028 도 줄 끝이다(Python splitlines).
        assert_eq!(parse_board_counts("[open] T-1\n  [OPEN] T-2\n  [ open ] T-3\n x\u{2028}  [done] T-4"), counts(&[("done", 1)]));
    }

    #[test]
    fn parse_open_tickets_happy() {
        assert_eq!(parse_open_tickets(BOARD_OUTPUT), ["T-0010", "T-0026"]);
    }

    #[test]
    fn parse_open_tickets_none_open() {
        assert!(parse_open_tickets("  [done   ] T-0001  x  pm  t\n  [claimed] T-0002  y  pm  t\n").is_empty());
    }

    #[test]
    fn parse_open_tickets_prefixed_ids() {
        let out = "  [open   ] T-PAY-001       결제 모듈      -  pay\n  [open   ] T-service-a-001 서비스 A       -  svc\n  [open   ] T-P0-001        숫자포함 prefix -  p0\n  [open   ] T-123-001       순수숫자 prefix -  num\n  [open   ] T-0164          legacy 4자리   -  legacy\n  [claimed] T-PAY-002       진행 중        pm  pay\n";
        assert_eq!(parse_open_tickets(out), ["T-PAY-001", "T-service-a-001", "T-P0-001", "T-123-001", "T-0164"]);
        // 붙은 ID 는 받지 않고, `T-1-` 은 `T-1` 이다.
        assert_eq!(parse_open_tickets("  [open] T-0164x t\n  [open] T-1- t\n"), ["T-1"]);
    }

    #[test]
    fn parse_open_tickets_grammar_matches_board() {
        for prefix in ["PAY", "service-a", "P0", "x_y", "123"] {
            let tid = format!("T-{prefix}-001");
            assert_eq!(crate::ticket_rules::ticket_prefix(&tid).as_deref(), Some(prefix));
            assert_eq!(parse_open_tickets(&format!("  [open   ] {tid}  t  -  tag\n")), [tid.as_str()]);
        }
        assert_eq!(crate::ticket_rules::ticket_prefix("T-0164"), None);
        assert_eq!(parse_open_tickets("  [open   ] T-0164  t  -  tag\n"), ["T-0164"]);
    }

    #[test]
    fn parse_git_log_happy() {
        assert_eq!(parse_git_log("abc1234 first commit\ndef5678 두 번째 커밋 — 한글\n"), [("abc1234", "first commit"), ("def5678", "두 번째 커밋 — 한글")]);
        // 탭은 가르지 않는다.
        assert_eq!(parse_git_log("a\tb c\n"), [("a\tb", "c")]);
    }

    #[test]
    fn parse_git_log_sha_only_line() {
        assert_eq!(parse_git_log("deadbee\n"), [("deadbee", "")]);
        assert!(parse_git_log("").is_empty());
    }

    #[test]
    fn parse_git_branch_happy() {
        assert_eq!(parse_git_branch("main\n"), "main");
    }

    #[test]
    fn parse_git_branch_empty() {
        assert_eq!(parse_git_branch("   \n"), "");
    }

    #[test]
    fn parse_git_status_clean() {
        assert_eq!(parse_git_status(""), "clean");
        assert_eq!(parse_git_status("\n  \n"), "clean");
    }

    #[test]
    fn parse_git_status_modified() {
        assert_eq!(parse_git_status(" M tools/board.py\n?? tests/test_new.py\n"), "2 files modified");
    }

    #[test]
    fn lint_count_parser_falls_back_to_issue_lines_for_noncanonical_header() {
        let detail = "custom lint heading\n  ✗ [blocking-kind] T-0001: one\n    [advisory-kind] T-0002: two\n";
        assert_eq!(parse_lint_counts(detail).unwrap(), Some((2, 1)));
        assert_eq!(parse_lint_counts("⚠️ 3 lint issue(s) (1 blocking 차단):\n").unwrap(), Some((3, 1)));
        assert_eq!(parse_lint_counts("⚠️ ٣ lint issue(s) (١ blocking 차단):\n").unwrap(), Some((3, 1)), "아라비아-인도 숫자");
        let huge = parse_lint_counts("⚠️ 99999999999999999999999 lint issue(s) (1 blocking 차단):\n").unwrap_err();
        assert_eq!((huge.kind.as_str(), huge.detail.as_str()), ("OverflowError", "lint 수가 u64 범위를 넘는다: '99999999999999999999999'"));
    }

    #[test]
    fn lint_count_parser_distinguishes_noncanonical_failure_from_zero_issues() {
        assert_eq!(parse_lint_counts("Traceback (most recent call last):\nRuntimeError: hook boom\n").unwrap(), None);
        assert_eq!(parse_lint_counts("✓ no lint issues\n").unwrap(), Some((0, 0)));
    }

    #[test]
    fn handoff_regex_captures_task_tag() {
        for name in ["mytask", "my-task", "한글작업", "job_v2"] {
            let line = format!("## [2026-07-10] handoff | PM 7차 (task:{name}) → 다음 PM 세션");
            let headers = handoff_headers(&line);
            assert_eq!(headers.first().and_then(|header| header.tag), Some(format!("task:{name}").as_str()), "{name}");
        }
    }

    #[test]
    fn handoff_entry_owned_needs_the_same_task_tag() {
        // 무태그·서술 괄호·슬롯 태그 머리는 소유가 아니고, 태그 안 앞뒤 공백은 뗀다(설계 8장 측정).
        let log = "## [2026-07-10] handoff | PM 1차 → 다음 PM 세션\n## [2026-07-10] handoff | PM 2차 (아침 대화) → 다음 PM 세션\n## [2026-07-10] handoff | PM 3차 (my_app_1) → 다음 PM 세션\n## [2026-07-10] handoff | PM 4차 (task:mytask ) → 다음 PM 세션\n";
        let owned: Vec<bool> = handoff_headers(log).iter().map(|header| handoff_entry_owned(header.tag, "task:mytask")).collect();
        assert_eq!(owned, [false, false, false, true]);
        assert_eq!(handoff_headers(log)[2].num, "3");
        assert!(!handoff_entry_owned(Some("  "), "  "));
    }

    #[test]
    fn clip_and_bounded_warning_keep_byte_limits() {
        assert_eq!(clip_utf8("가나다", 9), "가나다");
        assert_eq!(clip_utf8("가나다", 6), "가…");
        assert_eq!(clip_utf8("가나다", 5), "…");
        assert_eq!(clip_utf8("가나다", 2), "");
        assert_eq!(clip_utf8("ab가", 2), "ab");
        let lines: Vec<String> = (0..20).map(|index| format!("{index:02}{}", "x".repeat(300))).collect();
        let candidates: Vec<&str> = lines.iter().map(String::as_str).collect();
        let warning = bounded_warning_with_details(&candidates, |selected| {
            let mut out = vec!["머리".to_string()];
            out.extend(selected.iter().cloned());
            out
        });
        assert!(warning.len() <= LINT_WARNING_BYTE_LIMIT);
        assert_eq!(warning.lines().count(), 7, "머리 1 + 302바이트 줄 6");
    }

    #[test]
    fn phase0_reason() {
        let mut result = GitCompareResult {
            slot: "work/A_1".into(),
            unrecorded: false,
            recorded_branch: JValue::Str("a1".into()),
            live_branch: JValue::Null,
            branch_match: false,
            head_relation: HeadRelation::Diverged,
        };
        assert_eq!(phase0_diverge_reason(&result), "기록 branch `a1` ≠ live branch `None` — 브랜치가 바뀜(세션 중 checkout 또는 외부 개입)");
        result.recorded_branch = JValue::Int(5);
        assert!(phase0_diverge_reason(&result).starts_with("기록 branch `5` ≠"));
        result.branch_match = true;
        assert!(phase0_diverge_reason(&result).starts_with("같은 브랜치인데 live HEAD"));
    }
}
