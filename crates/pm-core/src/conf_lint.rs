//! 클론별 설정 lint 의 순수 판정과 글 (Python `app/conf_lint.py`): 어댑터 계층 어긋남, 구표기 잔존과 값 재진술 주석,
//! 모르는 키, 필수 키 누락, 읽지 못함.
//!
//! 어댑터 계층 어긋남은 판 고정의 `commit` 과 `shipped`(출하 파일을 맞춘 커밋)를 맞댄다(R6-07 설계 13장, D14). local.conf 의
//! `upstream.rev`·`upstream.seen_rev` 는 읽지 않는다(D15).

use crate::conf_schema::{get, migration_lines, LegacyKeys};
use crate::engine_pin::{short_commit, EnginePin};
use crate::gitattributes_rules::py_split_whitespace;
use crate::lint_report::LintFinding;
use pm_pycompat::pyfmt::{py_splitlines, py_strip};

pub const KIND_ADAPTER_DRIFT: &str = "adapter-drift";
pub const KIND_LOCAL_CONF: &str = "local-conf";
pub const KIND_UNKNOWN_KEY: &str = "local-conf-unknown-key";
pub const KIND_UNREADABLE: &str = "local-conf-unreadable";
pub const KIND_SAME_MODEL: &str = "delegate-same-model";

const ADAPTER_LABEL: &str = "adapter-layer";
/// 어긋남 글의 끝(낡았을 수 있는 자리와 맞추는 명령).
const DRIFT_TAIL: &str = "adapter-layer(facade·진입문서·settings) 가 낡았을 수 있음. `pm-update --finish` 로 맞춘다";
/// 키 목록 안내 명령(Python 글 그대로).
const LOCAL_CONF_KEYS_CMD: &str = "python3 .project_manager/tools/local_conf.py --keys";
const COMMENT_MARK: char = '#';

/// `adapter-drift` 의 판정 — `shipped` 가 비면 맞추기 기록 없음, `commit` 과 다르면 다른 커밋으로 맞춘 출하 파일, 같으면 없음.
pub fn adapter_drift_finding(pin: &EnginePin) -> Option<LintFinding> {
    let detail = if pin.shipped.is_empty() {
        format!("판 고정 {} 의 출하 파일 맞추기 기록(shipped)이 없다 — {DRIFT_TAIL}", pin.identity().short())
    } else if pin.shipped != pin.commit {
        format!("출하 파일이 판 고정 커밋({})이 아니라 {} 로 맞춰져 있다 — {DRIFT_TAIL}", short_commit(&pin.commit), short_commit(&pin.shipped))
    } else {
        return None;
    };
    Some(LintFinding::new(ADAPTER_LABEL, KIND_ADAPTER_DRIFT, detail))
}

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

/// `lint_local_conf` — 구표기 키 안내 줄과 실값과 다른 재진술 주석(`where` 는 local.conf 의 홈 기준 표시).
pub fn local_conf_findings(where_: &str, values: &[(String, String)], legacy: &LegacyKeys, text: &str) -> Vec<LintFinding> {
    let mut findings: Vec<LintFinding> =
        migration_lines(legacy).iter().map(|line| LintFinding::new(where_, KIND_LOCAL_CONF, py_strip(line))).collect();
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

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER: &str = "fedcba9876543210fedcba9876543210fedcba98";

    fn pin(shipped: &str) -> EnginePin {
        EnginePin { version: "v2.0.0".into(), commit: COMMIT.into(), release: String::new(), shipped: shipped.into() }
    }

    /// R6-07 설계 13장 세 경우 — 같으면 없음, 비면 맞추기 기록 없음, 다르면 그 두 커밋(12자). 종류·이름은 그대로다.
    #[test]
    fn adapter_drift_compares_the_pin_commit_and_shipped() {
        assert_eq!(adapter_drift_finding(&pin(COMMIT)), None);
        let missing = adapter_drift_finding(&pin("")).unwrap();
        assert_eq!((missing.label.as_str(), missing.kind.as_str()), ("adapter-layer", KIND_ADAPTER_DRIFT));
        assert_eq!(
            missing.detail,
            "판 고정 v2.0.0 (0123456789ab) 의 출하 파일 맞추기 기록(shipped)이 없다 — adapter-layer(facade·진입문서·settings) 가 낡았을 수 있음. `pm-update --finish` 로 맞춘다"
        );
        assert_eq!(
            adapter_drift_finding(&pin(OTHER)).unwrap().detail,
            "출하 파일이 판 고정 커밋(0123456789ab)이 아니라 fedcba987654 로 맞춰져 있다 — adapter-layer(facade·진입문서·settings) 가 낡았을 수 있음. `pm-update --finish` 로 맞춘다"
        );
    }
}
