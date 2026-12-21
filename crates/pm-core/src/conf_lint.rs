//! 클론별 설정 lint 의 순수 판정과 글 (Python `app/conf_lint.py`): 값 재진술 주석, 모르는 키(v1.10 구표기 키 포함), 필수 키 누락,
//! 읽지 못함. local.conf 의 `upstream.rev`·`upstream.seen_rev` 는 읽지 않는다(D15).

use crate::conf_schema::get;
use crate::gitattributes_rules::py_split_whitespace;
use crate::lint_report::LintFinding;
use pm_pycompat::pyfmt::{py_splitlines, py_strip};

pub const KIND_LOCAL_CONF: &str = "local-conf";
pub const KIND_UNKNOWN_KEY: &str = "local-conf-unknown-key";
pub const KIND_UNREADABLE: &str = "local-conf-unreadable";
pub const KIND_SAME_MODEL: &str = "delegate-same-model";

/// 키 목록 안내 명령(Python 글 그대로).
const LOCAL_CONF_KEYS_CMD: &str = "python3 .project_manager/tools/local_conf.py --keys";
const COMMENT_MARK: char = '#';

/// `_restated_conf_comments` — 주석 줄이 적어 둔 (키, 값의 첫 공백 조각).
pub fn restated_conf_comments(text: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for line in py_splitlines(text, false) {
        let line = py_strip(line);
        if !line.starts_with(COMMENT_MARK) {
            continue;
        }
        let body = py_strip(line.trim_start_matches(COMMENT_MARK));
        let Some((key, value)) = body.split_once('=') else { continue };
        let stated = py_split_whitespace(py_strip(value)).first().map(|word| word.to_string()).unwrap_or_default();
        pairs.push((py_strip(key).to_string(), stated));
    }
    pairs
}

/// `lint_local_conf` — 실값과 다른 재진술 주석(`where` 는 local.conf 의 홈 기준 표시).
pub fn local_conf_findings(where_: &str, values: &[(String, String)], text: &str) -> Vec<LintFinding> {
    let mut findings = Vec::new();
    for (key, stated) in restated_conf_comments(text) {
        if let Some(actual) = get(values, &key).filter(|actual| *actual != stated) {
            findings.push(LintFinding::new(
                where_,
                KIND_LOCAL_CONF,
                format!("주석이 실값과 다른 값을 재진술한다: `{key}={stated}` (실값 `{actual}`)"),
            ));
        }
    }
    findings
}

fn backticked<S: AsRef<str>>(keys: &[S]) -> String {
    keys.iter().map(|key| format!("`{}`", key.as_ref())).collect::<Vec<_>>().join(", ")
}

/// `lint_local_conf_keys` — 모르는 키가 있으면 한 줄.
pub fn unknown_key_finding(where_: &str, unknown: &[String]) -> Option<LintFinding> {
    (!unknown.is_empty()).then(|| {
        LintFinding::new(
            where_,
            KIND_UNKNOWN_KEY,
            format!("엔진이 모르는 local.conf 키: {} (오타 또는 폐기 키 — `{LOCAL_CONF_KEYS_CMD}` 로 이름을 대조하라)", backticked(unknown)),
        )
    })
}

/// `lint_local_conf_readable` — UTF-8 이 아닌 local.conf(`shown` 은 절대 경로 표시, `reason` 은 Python 디코드 오류 글).
pub fn unreadable_finding(where_: &str, shown: &str, reason: &str) -> LintFinding {
    LintFinding::new(
        where_,
        KIND_UNREADABLE,
        format!("local.conf 를 읽지 못했다: {shown}: {reason} — 값이 없는 것이 아니라 읽지 못한 것이다(파일 인코딩/권한 확인)"),
    )
}

