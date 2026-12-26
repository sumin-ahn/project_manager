//! wiki 운영 문서 lint 의 순수 판정 (Python `app/wiki_lint.py`): family wiki scope 값 규칙, 바뀐 파일을 적은 status.md 줄,
//! ADR 수명주기 back-ref 일치와 작성자 표기.

use crate::doc_pages::path_matches_covers;
use crate::lint_report::LintFinding;
use crate::markdown_text::{without_comments, without_fenced_code};
use pm_pycompat::pyfmt::{py_repr_str, py_repr_str_list, py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// `family_scope` 가 없거나 빈 값일 때(`FAMILY_SCOPE_DEFAULT`).
pub const FAMILY_SCOPE_DEFAULT: &str = "shared";

/// `_FAMILY_SCOPE_RE.match(text)`(`^[A-Za-z0-9_-]+$`) — `$` 는 끝 줄바꿈 하나 앞에서도 맞는다.
pub fn valid_family_scope(text: &str) -> bool {
    let text = text.strip_suffix('\n').unwrap_or(text);
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `family_scope(fm)` — 글이 아니면 기본값, 글이면 앞뒤 공백을 뗀 값(비면 기본값).
pub fn family_scope(fm: &Value) -> String {
    match fm.get("family_scope") {
        Some(Value::Str(raw)) => {
            let value = py_strip(raw);
            if value.is_empty() { FAMILY_SCOPE_DEFAULT.to_string() } else { value.to_string() }
        }
        _ => FAMILY_SCOPE_DEFAULT.to_string(),
    }
}

pub const KIND_SCOPE_ADVICE: &str = "scope-advice";
pub const KIND_ADR_LIFECYCLE: &str = "adr-lifecycle";
pub const KIND_ADR_AUTHOR: &str = "adr-author";

/// 상태표에서 글롭으로 볼 글의 길이. 더 긴 글은 경로가 아니다.
const GLOB_MAX_BYTES: usize = 1024;
const ADR_ID_PREFIX: &str = "ADR-";
const MISSING_STATUS: &str = "없음";
/// (동사, 대상이 가져야 할 상태, 대상의 back-ref 필드).
const LIFECYCLE_VERBS: [(&str, &str, &str); 2] = [("amends", "amended", "amended_by"), ("supersedes", "superseded", "superseded_by")];

fn id_separator_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[,\s]+").expect("고정 정규식"))
}

/// 상태표에서 `files`(git 이 내는 `/` 꼴) 가운데 하나를 백틱으로 적은 줄의 이름. 이름은 맞은 칸의 앞 칸이고, 비었으면 맞은 경로다. 나온
/// 차례로 겹치지 않게 낸다.
pub fn status_rows_for(text: &str, files: &[String]) -> Vec<String> {
    let covers = |path: &str| {
        let folder = format!("{}/", path.trim_end_matches('/'));
        files.iter().any(|file| file == path || (folder != "/" && file.starts_with(&folder)))
            || (path.contains('*') && path.len() <= GLOB_MAX_BYTES && files.iter().any(|file| path_matches_covers(file, &[path.to_string()])))
    };
    let mut names: Vec<String> = Vec::new();
    for line in without_comments(&without_fenced_code(text)).lines().filter(|line| line.starts_with('|')) {
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        // 백틱 사이의 글은 홀수 번째 조각이다.
        let hit = cells.iter().enumerate().find_map(|(at, cell)| Some((at, cell.split('`').skip(1).step_by(2).find(|path| covers(path))?)));
        let Some((at, path)) = hit else { continue };
        let name = match cells[at - 1] {
            "" => path,
            before => before,
        };
        if !names.iter().any(|known| known == name) {
            names.push(name.to_string());
        }
    }
    names
}

/// `lint_scopes` 의 문서 하나 — 머리말에 `family_scope` 키가 있을 때의 원본 값 `raw` 판정(`src` 는 홈 기준 표시, `known` 은
/// 등록 prefix).
pub fn scope_finding(src: &str, raw: &Value, known: &BTreeSet<String>) -> Option<LintFinding> {
    let Value::Str(raw) = raw else {
        return Some(LintFinding::new(
            src,
            KIND_SCOPE_ADVICE,
            format!("family_scope 가 비문자열({}) — `shared` 또는 repo prefix 문자열이어야 함", raw.type_name()),
        ));
    };
    let scope = py_strip(raw);
    if scope.is_empty() {
        return None;
    }
    if !valid_family_scope(scope) {
        return Some(LintFinding::new(
            src,
            KIND_SCOPE_ADVICE,
            format!("family_scope={} 형식이 깨짐 — `shared` 또는 repo prefix 여야 함", py_repr_str(scope)),
        ));
    }
    if scope != FAMILY_SCOPE_DEFAULT && !known.is_empty() && !known.contains(scope) {
        let registered: Vec<&String> = known.iter().collect();
        return Some(LintFinding::new(
            src,
            KIND_SCOPE_ADVICE,
            format!(
                "family_scope={} 가 등록된 repo prefix 아님 (areas.md: {}) — 오타 또는 승격 누락 가능 ",
                py_repr_str(scope),
                py_repr_str_list(&registered)
            ),
        ));
    }
    None
}

/// `_as_id_list` — 없음·null 은 빈 목록, 목록은 원소의 글, 그 밖은 글을 쉼표·공백으로 나눈 조각(다듬은 비지 않은 것).
pub fn as_id_list(value: Option<&Value>) -> Vec<String> {
    let items: Vec<String> = match value {
        None | Some(Value::Null) => return Vec::new(),
        Some(Value::Seq(items)) => items.iter().map(py_str).collect(),
        Some(other) => id_separator_re().split(&py_str(other)).map(str::to_string).collect(),
    };
    items.iter().map(|item| py_strip(item)).filter(|item| !item.is_empty()).map(str::to_string).collect()
}

/// `str(value or "").strip()`.
fn truthy_text(value: Option<&Value>) -> String {
    match value {
        Some(value) if value.truthy() => py_strip(&py_str(value)).to_string(),
        _ => String::new(),
    }
}

/// `_parse_adr_author` — 마지막 `/` 로 나눈 (사용자, 슬롯), 둘 다 비지 않을 때만.
pub fn parse_adr_author(value: Option<&Value>) -> Option<(String, String)> {
    let text = truthy_text(value);
    let (user, slot) = text.rsplit_once('/')?;
    let (user, slot) = (py_strip(user), py_strip(slot));
    (!user.is_empty() && !slot.is_empty()).then(|| (user.to_string(), slot.to_string()))
}

/// `_adr_id_from_path` — 파일 이름에서 마지막 확장자를 뗀 이름의 첫 `-` 앞(`ADR-0001`).
pub fn adr_id_from_file_name(name: &str) -> String {
    let stem = match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    };
    format!("{ADR_ID_PREFIX}{}", stem.split('-').next().unwrap_or(""))
}

/// `lint_adr_lifecycle` 의 판정 — `adrs` 는 (ADR ID, 머리말 매핑) 을 이름 순서로. 같은 ID 는 자리는 처음, 값은 나중 것.
pub fn adr_lifecycle_findings(adrs: &[(String, Value)]) -> Vec<LintFinding> {
    let mut table: Vec<(&str, &Value)> = Vec::new();
    for (id, fm) in adrs {
        match table.iter_mut().find(|(known, _)| known == id) {
            Some(slot) => slot.1 = fm,
            None => table.push((id, fm)),
        }
    }
    let lookup = |id: &str| table.iter().find(|(known, _)| *known == id).map(|(_, fm)| *fm);
    let mut findings = Vec::new();
    for (adr_id, fm) in &table {
        let status = truthy_text(fm.get("status"));
        for (verb, want_status, back_field) in LIFECYCLE_VERBS {
            for target in as_id_list(fm.get(verb)) {
                if !target.starts_with(ADR_ID_PREFIX) {
                    continue;
                }
                let Some(target_fm) = lookup(&target) else {
                    findings.push(LintFinding::new(*adr_id, KIND_ADR_LIFECYCLE, format!("{verb}: {target} 인데 그 ADR 파일이 없음")));
                    continue;
                };
                if !as_id_list(target_fm.get(back_field)).iter().any(|item| item == adr_id) {
                    findings.push(LintFinding::new(
                        &target,
                        KIND_ADR_LIFECYCLE,
                        format!("{adr_id} 이 {verb} 하는데 {back_field} 에 {adr_id} 누락"),
                    ));
                }
                let target_status = truthy_text(target_fm.get("status"));
                let satisfies = target_status == want_status || (verb == "amends" && target_status == "superseded");
                if !satisfies {
                    let shown = if target_status.is_empty() { MISSING_STATUS } else { target_status.as_str() };
                    findings.push(LintFinding::new(
                        &target,
                        KIND_ADR_LIFECYCLE,
                        format!("{adr_id} 이 {verb} 하는데 status={shown} (기대 {want_status})"),
                    ));
                }
            }
        }
        for (want_status, back_field) in [("amended", "amended_by"), ("superseded", "superseded_by")] {
            if status == want_status && as_id_list(fm.get(back_field)).is_empty() {
                findings.push(LintFinding::new(*adr_id, KIND_ADR_LIFECYCLE, format!("status: {want_status} 인데 {back_field} 없음")));
            }
        }
    }
    findings
}

/// `lint_adr_author` 의 ADR 하나 — 없으면 권고, 형식이 다르면 형식 권고.
pub fn adr_author_finding(adr_id: &str, raw: Option<&Value>) -> Option<LintFinding> {
    if truthy_text(raw).is_empty() {
        return Some(LintFinding::new(adr_id, KIND_ADR_AUTHOR, "author 권고 — `author: <user>/<pm-slot>` (누가 결정했나·provenance)"));
    }
    if parse_adr_author(raw).is_none() {
        let shown = raw.map(py_str).unwrap_or_default();
        return Some(LintFinding::new(adr_id, KIND_ADR_AUTHOR, format!("author 형식 권고 — `{shown}` 이 `<user>/<pm-slot>` 아님")));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_rows_name_only_rows_with_a_changed_file() {
        let files: Vec<String> = ["src/order.py", "src/pay/card.py", "docs/a.md"].map(String::from).to_vec();
        let named = |text: &str| status_rows_for(text, &files);
        let head = "| area | 모듈 | 파일 | 상태 |\n|---|---|---|---|\n";
        for (rows, names) in [
            // 파일, 폴더, 글롭. 한 칸에 여럿이면 하나만 맞아도 그 줄이다.
            ("| A | order | `src/order.py` | ✅ |\n", vec!["order"]),
            ("| A | payment | `src/x.py`, `src/pay/` | ✅ |\n| A | payment | `src/pay` | ✅ |\n", vec!["payment"]),
            ("| A | docs | `docs/*.md` | ✅ |\n| A | order | `src/**` | ✅ |\n", vec!["docs", "order"]),
            // 앞 칸이 비었거나 없으면 맞은 경로다.
            ("| A |  | `src/order.py` | ✅ |\n", vec!["src/order.py"]),
            ("| `docs/a.md` | 글 |\n", vec!["docs/a.md"]),
            // 이름만 비슷한 경로, 백틱이 없는 글, 다른 꼴의 구분자, 빈 백틱.
            ("| A | order | `src/order.pyc` `src/ord` `order.py` | ✅ |\n", vec![]),
            ("| A | order | src/order.py | ✅ |\n| A | b | `src\\\\order.py` `/` `` | ✅ |\n", vec![]),
            // 주석과 코드 울타리 안의 줄, 표가 아닌 줄.
            ("<!--\n| A | order | `src/order.py` | ✅ |\n-->\n", vec![]),
            ("```\n| A | order | `src/order.py` | ✅ |\n```\n", vec![]),
            ("- order `src/order.py`\n", vec![]),
        ] {
            assert_eq!(named(&format!("{head}{rows}")), names, "{rows}");
        }
        assert_eq!(status_rows_for(&format!("{head}| A | order | `src/order.py` | ✅ |\n"), &[]), Vec::<String>::new());
        let long = "*".repeat(200_000);
        assert_eq!(named(&format!("| A | b | `{long}` |\n")), Vec::<String>::new(), "경로가 아닌 긴 글");
    }
}
