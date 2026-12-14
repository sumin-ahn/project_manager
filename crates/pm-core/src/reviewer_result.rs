//! 추가 리뷰어 산출 해석과 설정 값 (Python `domain/reviewer_result.py` 의 R4-02 몫): 판정 해석, must-fix 항목, 오염 판정, 노브 값,
//! 정수 기본값.
//!
//! 대상(harness·model·reasoning) 해소 상수와 local.conf 차이 경고는 R4-07 이 옮긴다. raw 파일 이름의 옛 접두
//! `external_review` 는 읽지 않는다(다른 동작 D1).

use crate::conf_schema;
use crate::exit::EngineError;
use crate::review_verdict::{verdict_kind, verdict_words, VerdictKind, REJECT_TOKENS};
use pm_pycompat::pyfmt::{py_repr_str, py_splitlines, py_strip};
use regex::Regex;
use std::sync::OnceLock;

/// 진단 표시 상한 — 같은 종류 인용을 이 수까지만 적는다.
const CONTAMINATION_DISPLAY_LIMIT: usize = 5;
/// must-fix 항목 줄의 목록 표지.
const LIST_ITEM_MARKERS: [&str; 2] = ["- ", "* "];
/// 목록 항목 앞에서 떼는 글자(Python `lstrip("-* ")`).
const LIST_ITEM_LEAD: [char; 3] = ['-', '*', ' '];
/// 기본값이 없는 키를 정수로 읽을 때의 Python 예외 글(`int(None)`).
const INT_OF_NONE_MESSAGE: &str = "int() argument must be a string, a bytes-like object or a real number, not 'NoneType'";

macro_rules! cached_regex {
    ($name:ident, $pattern:expr) => {
        fn $name() -> &'static Regex {
            static RE: OnceLock<Regex> = OnceLock::new();
            RE.get_or_init(|| Regex::new($pattern).unwrap())
        }
    };
}

// `_MUST_FIX_SECTION_RE` — 대소문자 무시와 `\s` 는 regex crate 표를 쓴다(다른 동작 D4·D5).
cached_regex!(must_fix_section_re, r"(?i)\*{0,2}must[- ]fix\*{0,2}(?:\s*\([^)]*\))?\s*:");
// `_NONE_ITEM_RE`(앞 고정 대조).
cached_regex!(none_item_re, r"(?i)^(?:없음|n/?a|none)\s*$");
// `_RAW_ARTIFACT_RE` 에서 옛 접두 `external_review` 갈래를 뺀 글(D1). `\b`·`\d` 는 regex crate 표(D6·D7).
cached_regex!(raw_artifact_re, r"\b(?:additional_reviewer|pm_delegate)_[A-Za-z0-9._-]+_\d{4,}[A-Za-z0-9_.-]*\.txt\b");
// `_SESSION_TRANSCRIPT_RE` — `\w` 는 regex crate 표(D6).
cached_regex!(session_transcript_re, r"[\w~.:/\\-]*(?:\.claude[/\\]projects|\.codex[/\\]sessions)[/\\][\w.:@/\\-]*");

// ── 대상 해소 상수 (R4-07) ────────────────────────────────────────────

pub const ADDITIONAL_REVIEWER_PREFIX: &str = "additional_reviewer";
pub const ADDITIONAL_REVIEWER_HARNESS_KEY: &str = "additional_reviewer.harness";
pub const ADDITIONAL_REVIEWER_MODEL_KEY: &str = "additional_reviewer.model";
pub const ADDITIONAL_REVIEWER_REASONING_KEY: &str = "additional_reviewer.reasoning";
/// 대상 tuple 키 셋(이 차례로 읽는다).
pub const ADDITIONAL_REVIEWER_KEYS: [&str; 3] = [ADDITIONAL_REVIEWER_HARNESS_KEY, ADDITIONAL_REVIEWER_MODEL_KEY, ADDITIONAL_REVIEWER_REASONING_KEY];
/// 대상 출처 — 구조화 tuple 하나뿐이다.
pub const REVIEWER_SOURCE_STRUCTURED: &str = "structured";
/// 엔진이 "모델 미고정" 을 뜻하는 낱말(거절 글에는 이 정렬 순서로 적는다).
pub const RESERVED_MODEL_VALUES: [&str; 2] = ["default", "unpinned-model"];
/// 추가 리뷰어 실행 역할(설정으로 바꾸지 못한다).
pub const REVIEWER_ROLE: &str = "code-reviewer";
/// 명령 글에서 opencode 프롬프트 파일 자리를 대신하는 글.
pub const REVIEWER_PROMPT_FILE_PLACEHOLDER: &str = "<prompt-file>";

/// 리뷰어 산출 판정 — 반려(must-fix 있음)와 통과 선언.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    pub has_must_fix: bool,
    pub has_pass: bool,
}

/// `_MUST_FIX_SECTION_RE.search(text)` 가 있는가.
pub(crate) fn has_must_fix_section(text: &str) -> bool {
    must_fix_section_re().is_match(text)
}

/// `_extract_must_fix_items(output)` — must-fix 머리 뒤 항목 줄(머리 줄에 붙은 글 포함). 굵은 절 머리에서 끝난다.
pub fn extract_must_fix_items(output: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut in_section = false;
    for line in py_splitlines(output, false) {
        if !in_section {
            if must_fix_section_re().is_match(line) {
                in_section = true;
                let after_header = must_fix_section_re().replacen(line, 1, "");
                let after_header = py_strip(&after_header);
                if !after_header.is_empty() {
                    items.push(after_header.to_string());
                }
            }
            continue;
        }
        let stripped = py_strip(line);
        if stripped.starts_with("**") && (stripped.ends_with(':') || stripped.contains("**:")) {
            break;
        }
        if LIST_ITEM_MARKERS.iter().any(|marker| stripped.starts_with(marker)) {
            items.push(py_strip(stripped.trim_start_matches(LIST_ITEM_LEAD)).to_string());
        } else if !stripped.is_empty() && !stripped.starts_with('#') {
            items.push(stripped.to_string());
        }
    }
    items
}

/// `_is_none_items(items)` — 비었거나 빈 글을 뺀 항목이 모두 "없음/N/A/none" 이다.
pub fn is_none_items<S: AsRef<str>>(items: &[S]) -> bool {
    items.iter().map(AsRef::as_ref).filter(|item| !item.is_empty()).all(|item| none_item_re().is_match(item))
}

/// `parse_verdict(output)` — 판정 줄(첫 선언)과 must-fix 절로 정한다. 판정 줄이 없으면 통과가 아니다.
pub fn parse_verdict(output: &str) -> Verdict {
    let items = extract_must_fix_items(output);
    let section_found = has_must_fix_section(output);
    let mut has_must_fix = if section_found && is_none_items(&items) {
        false
    } else if section_found && !items.is_empty() {
        true
    } else {
        REJECT_TOKENS.iter().any(|token| output.contains(token))
    };
    let kind = verdict_words(output).first().map_or(VerdictKind::Unknown, |word| verdict_kind(word));
    let has_pass = kind == VerdictKind::Pass;
    if has_pass {
        if items.is_empty() || is_none_items(&items) {
            has_must_fix = false;
        }
    } else if kind == VerdictKind::Reject {
        has_must_fix = true;
    }
    Verdict { has_must_fix, has_pass }
}

/// `OutputContamination` — 리뷰어 출력에 남은 저장소 밖 탐색 흔적.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputContamination {
    pub verdicts: Vec<String>,
    pub raw_artifacts: Vec<String>,
    pub transcripts: Vec<String>,
}

impl OutputContamination {
    /// 판정 줄들이 서로 다른 판정(허용 밖 낱말 포함)을 말한다.
    pub fn verdict_conflict(&self) -> bool {
        let mut kinds: Vec<VerdictKind> = Vec::new();
        for word in &self.verdicts {
            let kind = verdict_kind(word);
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        kinds.len() > 1
    }

    /// PM 이 읽을 오염 진단(비면 오염 없음).
    pub fn markers(&self) -> Vec<String> {
        let mut markers = Vec::new();
        if self.verdict_conflict() {
            markers.push(format!(
                "판정 라인 {}개가 서로 다름 ({}) — 옛 판정 블록 echo 가능",
                self.verdicts.len(),
                self.verdicts.join(", ")
            ));
        }
        if !self.raw_artifacts.is_empty() {
            markers.push(format!("옛 리뷰/위임 raw 파일명 인용: {}", self.raw_artifacts.join(", ")));
        }
        if !self.transcripts.is_empty() {
            markers.push(format!("하네스 세션 전사 경로 인용: {}", self.transcripts.join(", ")));
        }
        markers
    }

    pub fn contaminated(&self) -> bool {
        !self.markers().is_empty()
    }
}

/// `_unique(values)` — 나온 차례 중복 제거, 표시 상한까지.
fn unique<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for value in values {
        if !seen.iter().any(|existing| existing == value) {
            seen.push(value.to_string());
        }
        if seen.len() >= CONTAMINATION_DISPLAY_LIMIT {
            break;
        }
    }
    seen
}

/// `detect_output_contamination(output)` — 판정 줄은 파서와 같은 `verdict_words` 로 센다.
pub fn detect_output_contamination(output: &str) -> OutputContamination {
    OutputContamination {
        verdicts: verdict_words(output),
        raw_artifacts: unique(raw_artifact_re().find_iter(output).map(|found| found.as_str())),
        transcripts: unique(session_transcript_re().find_iter(output).map(|found| found.as_str())),
    }
}

/// `knob_value_key(conf, key)` — 다듬은 값이 비어 있지 않으면 그 키, 아니면 None.
pub fn knob_value_key<'a>(conf: &[(String, String)], key: &'a str) -> Option<&'a str> {
    let value = conf_schema::get(conf, key).unwrap_or_default();
    (!py_strip(value).is_empty()).then_some(key)
}

/// `_knob_raw(conf, key)` — 공급 키의 다듬은 값(공급이 없으면 빈 글).
pub fn knob_raw(conf: &[(String, String)], key: &str) -> String {
    match knob_value_key(conf, key) {
        Some(supplier) => py_strip(conf_schema::get(conf, supplier).unwrap_or_default()).to_string(),
        None => String::new(),
    }
}

/// `_conf_default_int(key)` — 설정 키 등록부의 정수 기본값. 기본값이 없는 키는 `TypeError`, 정수가 아닌 기본값은 `ValueError`
/// 엔진 오류다(값을 지어내지 않는다).
pub fn conf_default_int(key: &str) -> Result<u64, EngineError> {
    let Some(text) = conf_schema::default_for(key) else {
        return Err(EngineError::new("TypeError", INT_OF_NONE_MESSAGE));
    };
    py_strip(text)
        .parse()
        .map_err(|_| EngineError::new("ValueError", format!("invalid literal for int() with base 10: {}", py_repr_str(text))))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS_CLEAN: Verdict = Verdict { has_must_fix: false, has_pass: true };

    fn contaminated_by(output: &str) -> (Vec<String>, Vec<String>, bool) {
        let found = detect_output_contamination(output);
        let contaminated = found.contaminated();
        (found.raw_artifacts, found.transcripts, contaminated)
    }

    /// `test_detects_old_raw_artifact_citation`.
    #[test]
    fn detects_old_raw_artifact_citation() {
        let output = "판정: 통과\n\n**must-fix**:\n- 없음\n\n참고: .project_manager/.local/review/additional_reviewer_codex_20260806_040406_11_ab.txt 의 지적과 동일하다.\n";
        let found = detect_output_contamination(output);
        assert_eq!(found.raw_artifacts, ["additional_reviewer_codex_20260806_040406_11_ab.txt"]);
        assert!(found.markers().iter().any(|marker| marker.contains("raw 파일명 인용")));
    }

    /// `test_detects_session_transcript_citation`.
    #[test]
    fn detects_session_transcript_citation() {
        let found = detect_output_contamination("판정: 통과\n\n/home/user/.claude/projects/-home-user-repo/9f2.jsonl 를 확인했다.\n");
        assert!(!found.transcripts.is_empty());
        assert!(found.markers().iter().any(|marker| marker.contains("세션 전사")));
    }

    /// `test_detects_conflicting_verdict_blocks` — 앞에 옮겨 온 옛 판정 블록이 있으면 판정 줄이 엇갈린다.
    #[test]
    fn detects_conflicting_verdict_blocks() {
        let output = "이전 라운드 원문:\n판정: 반려\n\n**must-fix**:\n- 옛 지적\n\n---\n이번 리뷰:\n판정: 통과\n\n**must-fix**:\n- 없음\n";
        let found = detect_output_contamination(output);
        assert_eq!(found.verdicts, ["반려", "통과"]);
        assert!(found.verdict_conflict());
    }

    /// `test_repeated_same_verdict_is_not_flagged`.
    #[test]
    fn repeated_same_verdict_is_not_flagged() {
        let found = detect_output_contamination("판정: 통과\n\n**must-fix**:\n- 없음\n\n## 요약\n판정: 통과\n");
        assert_eq!(found.verdicts.len(), 2);
        assert!(!found.verdict_conflict());
        assert!(found.markers().is_empty());
    }

    /// `test_detector_sees_every_verdict_line_the_parser_can_pick` — 파서는 첫 줄, 검출기는 전부를 본다.
    #[test]
    fn detector_sees_every_verdict_line_the_parser_can_pick() {
        let output = "판정: 반려\n\n**must-fix**:\n- 옛 지적\n\n판정: 통과\n";
        let words = verdict_words(output);
        assert_eq!(words, ["반려", "통과"]);
        assert!(parse_verdict(output).has_must_fix);
        let found = detect_output_contamination(output);
        assert_eq!(found.verdicts, words);
        assert!(found.verdict_conflict());
    }

    /// `test_prose_verdict_inside_a_sentence_is_not_a_declaration`.
    #[test]
    fn prose_verdict_inside_a_sentence_is_not_a_declaration() {
        let output = "참고: 이전 라운드에서는 판정: 반려 였다.\n\n판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n";
        assert_eq!(verdict_words(output), ["통과"]);
        assert!(!detect_output_contamination(output).verdict_conflict());
        assert_eq!(parse_verdict(output), PASS_CLEAN);
    }

    /// `test_prose_fallback_stays_off_when_a_declaration_exists`.
    #[test]
    fn prose_fallback_stays_off_when_a_declaration_exists() {
        let output = "덧붙임: 이전 라운드의 판정: 반려 는 해소됐다.\n\n판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n";
        assert_eq!(parse_verdict(output), PASS_CLEAN);
    }

    /// `test_unknown_verdict_line_beside_a_real_one_is_ambiguous`.
    #[test]
    fn unknown_verdict_line_beside_a_real_one_is_ambiguous() {
        let output = "판정: [통과 | 반려]\n\n판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n";
        assert!(detect_output_contamination(output).verdict_conflict());
    }

    /// `test_raw_artifact_regex_accepts_underscored_reviewer_names`.
    #[test]
    fn raw_artifact_regex_accepts_underscored_reviewer_names() {
        let output = "판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n\n**suggestion** (권장):\n- additional_reviewer_my_reviewer_20260806_040406_11_ab.txt 의 지적과 같다.\n";
        assert_eq!(detect_output_contamination(output).raw_artifacts, ["additional_reviewer_my_reviewer_20260806_040406_11_ab.txt"]);
    }

    /// `test_transcript_regex_detects_windows_paths`.
    #[test]
    fn transcript_regex_detects_windows_paths() {
        let output = "판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n\n**suggestion** (권장):\n- C:\\Users\\u\\.claude\\projects\\-repo\\9f2.jsonl 에서 확인했다.\n";
        let found = detect_output_contamination(output);
        assert!(found.transcripts.iter().any(|hit| hit.contains("9f2.jsonl")), "{:?}", found.transcripts);
        assert!(found.markers().iter().any(|marker| marker.contains("세션 전사")));
    }

    /// `test_clean_output_has_no_markers`.
    #[test]
    fn clean_output_has_no_markers() {
        assert!(detect_output_contamination("판정: 통과\n\n**must-fix**:\n- 없음\n\n**suggestion**:\n- 없음\n").markers().is_empty());
    }

    /// `test_parser_alone_reads_the_echoed_pass_as_a_clean_pass` — 파서 혼자서는 앞 판정(통과)을 읽는다.
    #[test]
    fn parser_alone_reads_the_echoed_pass_as_a_clean_pass() {
        let output = "판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n\n**suggestion** (권장):\n- 없음\n\n--- 참고: 이전 라운드 원문 ---\n판정: 반려\n\n**must-fix** (반드시 수정):\n- 옛 지적\n";
        assert_eq!(parse_verdict(output), PASS_CLEAN);
    }

    /// `test_quoted_and_fenced_verdicts_count_for_neither_parser_nor_detector`(두 사례).
    #[test]
    fn quoted_and_fenced_verdicts_count_for_neither_parser_nor_detector() {
        for wrapped in ["```\n판정: 반려\n```\n", "> 판정: 반려\n"] {
            let output = format!("{wrapped}\n판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n");
            assert_eq!(verdict_words(&output), ["통과"], "{wrapped:?}");
            assert_eq!(parse_verdict(&output), PASS_CLEAN, "{wrapped:?}");
            assert!(!detect_output_contamination(&output).verdict_conflict(), "{wrapped:?}");
        }
    }

    /// D1: 옛 접두 `external_review` raw 이름은 읽지 않는다(Python 은 오염으로 잡는다). 새 접두 둘은 그대로 잡는다.
    #[test]
    fn rvrules_raw_artifact_skips_retired_external_review_name() {
        assert_eq!(contaminated_by("external_review_codex_20260807_1.txt\n"), (vec![], vec![], false));
        for name in ["additional_reviewer_codex_20260807_1.txt", "pm_delegate_codex_20260807_1.txt"] {
            assert_eq!(contaminated_by(&format!("{name}\n")), (vec![name.to_string()], vec![], true));
        }
    }

    /// D4: `\s` 는 regex crate 표라 U+001C~U+001F 를 공백으로 보지 않는다(Python 은 본다).
    #[test]
    fn rvrules_space_class_follows_regex_crate() {
        assert!(extract_must_fix_items("must-fix\x1f:\n- a\n").is_empty());
        assert!(!is_none_items(&["none\x1c"]));
        // 판정 줄이 정하므로 parse_verdict 는 두 판이 같다.
        assert_eq!(parse_verdict("판정: 반려\n\nmust-fix\x1f:\n- 없음\n"), Verdict { has_must_fix: true, has_pass: false });
        // 표 안의 공백은 그대로 받는다.
        assert_eq!(extract_must_fix_items("must-fix \t:\n- a\n"), ["a"]);
        assert!(is_none_items(&["none \t"]));
    }

    /// D5: 대소문자 무시는 regex crate 규칙이라 `ı` 를 `i` 로 보지 않는다(Python 은 본다).
    #[test]
    fn rvrules_ignore_case_follows_regex_crate() {
        assert!(!has_must_fix_section("must-fıx:\n- a\n"));
        assert!(extract_must_fix_items("must-fıx:\n- a\n").is_empty());
        assert_eq!(extract_must_fix_items("MUST-FIX:\n- a\n"), ["a"]);
    }

    /// D6: `\w`·`\b` 는 regex crate 표다 — 위 첨자 숫자는 낱말 글자가 아니고 결합 글자는 낱말 글자다.
    #[test]
    fn rvrules_word_class_follows_regex_crate() {
        let (_, transcripts, contaminated) = contaminated_by("/home/u²/.claude/projects/x.jsonl\n");
        assert_eq!((transcripts, contaminated), (vec!["/.claude/projects/x.jsonl".to_string()], true));
        assert_eq!(contaminated_by("\u{301}pm_delegate_a_20260101.txt\n"), (vec![], vec![], false));
        assert_eq!(contaminated_by("²pm_delegate_a_20260101.txt\n"), (vec!["pm_delegate_a_20260101.txt".to_string()], vec![], true));
    }

    /// D7: `\d` 는 regex crate 표라 Unicode 16 숫자(U+10D40)도 숫자다.
    #[test]
    fn rvrules_digit_class_follows_regex_crate() {
        let name = "pm_delegate_a_2026\u{10D40}.txt";
        assert_eq!(contaminated_by(&format!("{name}\n")), (vec![name.to_string()], vec![], true));
    }
}
