//! 클론별 설정 lint 의 순수 판정과 글 (Python `app/conf_lint.py`): 어댑터 계층 어긋남, 구표기 잔존과 값 재진술 주석,
//! 모르는 키, 필수 키 누락, 읽지 못함.

use crate::conf_schema::{get, migration_lines, LegacyKeys};
use crate::gitattributes_rules::py_split_whitespace;
use crate::lint_report::LintFinding;
use pm_pycompat::pyfmt::{py_splitlines, py_strip};

pub const KIND_ADAPTER_DRIFT: &str = "adapter-drift";
pub const KIND_LOCAL_CONF: &str = "local-conf";
pub const KIND_UNKNOWN_KEY: &str = "local-conf-unknown-key";
pub const KIND_MISSING_REQUIRED: &str = "local-conf-missing-required";
pub const KIND_UNREADABLE: &str = "local-conf-unreadable";
pub const KIND_SAME_MODEL: &str = "delegate-same-model";

const ADAPTER_LABEL: &str = "adapter-layer";
const UPSTREAM_PATH_KEY: &str = "upstream.path";
/// 마지막 동기의 기준 리비전.
const DRIFT_BASELINE_KEY: &str = "upstream.rev";
/// 동기 때 함께 적은 관찰 리비전.
const DRIFT_SEEN_KEY: &str = "upstream.seen_rev";
/// 표시용 리비전 앞 글자 수(`[:12]`).
const SHORT_REV_CHARS: usize = 12;
/// 키 목록 안내 명령(Python 글 그대로).
const LOCAL_CONF_KEYS_CMD: &str = "python3 .project_manager/tools/local_conf.py --keys";
const COMMENT_MARK: char = '#';

fn short(rev: &str) -> String {
    rev.chars().take(SHORT_REV_CHARS).collect()
}

fn stripped<'a>(values: &'a [(String, String)], key: &str) -> &'a str {
    py_strip(get(values, key).unwrap_or(""))
}

/// `lint_adapter_drift` 의 판정 — upstream 이 없거나 기준 리비전이 없으면 없음, 관찰 리비전이 없으면 관찰 불가, 둘이 다르면 불일치.
pub fn adapter_drift_finding(values: &[(String, String)]) -> Option<LintFinding> {
    if stripped(values, UPSTREAM_PATH_KEY).is_empty() {
        return None;
    }
    let baseline = stripped(values, DRIFT_BASELINE_KEY);
    let seen = stripped(values, DRIFT_SEEN_KEY);
    if baseline.is_empty() {
        return None;
    }
    if seen.is_empty() {
        return Some(LintFinding::new(
            ADAPTER_LABEL,
            KIND_ADAPTER_DRIFT,
            format!(
                "upstream.seen_rev 미기록 — upstream 관찰값이 없어 baseline({}) 이후 adapter-layer(settings·루트 doc·facade) drift 를 판정할 수 없음(관찰불가). `pm-update`(upstream fetch)로 관찰값을 기록하면 추적된다 (never-block·hooks/driver 는 전파됨)",
                short(baseline)
            ),
        ));
    }
    if baseline == seen {
        return None;
    }
    Some(LintFinding::new(
        ADAPTER_LABEL,
        KIND_ADAPTER_DRIFT,
        format!(
            "upstream baseline({}) 과 관찰({}) 불일치 — adapter-layer(facade·진입문서·settings) 가 낡았을 수 있음. `pm-update` 로 동기 (instance-state·README·lite 는 채택자 소유·제외)",
            short(baseline),
            short(seen)
        ),
    ))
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

/// `lint_local_conf_required` — 필수 키가 빠졌으면 한 줄.
pub fn missing_required_finding(where_: &str, missing: &[&str]) -> Option<LintFinding> {
    (!missing.is_empty()).then(|| {
        LintFinding::new(
            where_,
            KIND_MISSING_REQUIRED,
            format!("local.conf 필수 키 누락: {} (`board.py init` 이 채운다 — 설명·기본값은 `{LOCAL_CONF_KEYS_CMD}`)", backticked(missing)),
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
