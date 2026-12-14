//! 핸드오프 인계 프롬프트 글 (Python `cli/handoff_prompt.py`).
//!
//! 플레이북의 템플릿 절에서 코드 블록을 꺼내고, 하네스 표기(`/` 또는 `$`)를 하나로 고르고, 트리거 뒤에 ` --task <task>` 를 넣어
//! 머리·꼬리로 감싼다. 표기 접두는 부르는 쪽이 넘긴다(`lease_store::runtime_skill_entry_prefix`). task 이름은 부르는 쪽이 검사를
//! 마친 값이다(Python 의 프롬프트 쪽 재검사는 옮기지 않았다, 설계 2.1절 C4).
//!
//! 트리거 찾기는 Python 정규식 `(?<![A-Za-z0-9_.>/\-])(?P<trigger>(?:[/$])?pm-bootstrap)(?![A-Za-z0-9_.>/\-])` 의 앞뒤 보기를 regex
//! crate 가 못 하므로 손으로 구현한다(설계 13.1절). 정규식 탐색과 같이 글자 경계마다 왼쪽에서 오른쪽으로 보고, 겹치지 않게 잇는다.

use regex::{NoExpand, Regex};
use std::sync::OnceLock;

/// `_HANDOFF_PROMPT_SECTION_MARKER`.
pub const PROMPT_SECTION_MARKER: &str = "## 다음 PM 세션 부트스트랩 프롬프트 (템플릿)";
/// 트리거 낱말(접두 없음).
const TRIGGER_WORD: &str = "pm-bootstrap";
/// 트리거 앞에 올 수 있는 하네스 접두.
const TRIGGER_PREFIXES: [char; 2] = ['/', '$'];

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("상수 정규식"))
}

/// `re.search(r"^## ", …, re.MULTILINE)`.
fn next_header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?m)^## ")
}

/// `_CODE_BLOCK_RE` — `re.compile(r"```\n(.+?)```", re.DOTALL)`.
fn code_block_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?s)```\n(.+?)```")
}

/// `_MULTI_HARNESS_BOOTSTRAP_RE` — 두 하네스 표기를 나란히 적은 꼴.
fn multi_harness_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"`[/$]pm-bootstrap`\([^)]+\) / `[/$]pm-bootstrap`\([^)]+\)")
}

/// 트리거 앞뒤에 오면 트리거가 아니게 되는 글자(`[A-Za-z0-9_.>/\-]`).
fn blocks_trigger(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '>' | '/' | '-')
}

/// 트리거 자리(바이트 범위) — 정규식 탐색 차례. 시작 자리 앞 글자가 막는 글자가 아니어야 하고, 접두 있는 꼴을 먼저 본다. 뒤 글자가
/// 막는 글자면 그 시작 자리는 맞지 않는다(접두 있는 꼴과 없는 꼴은 끝이 같다).
fn trigger_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut previous: Option<char> = None;
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let current = rest.chars().next().expect("글자 경계 안");
        let mut found = None;
        if previous.is_none_or(|ch| !blocks_trigger(ch)) {
            let body_start = if TRIGGER_PREFIXES.contains(&current) && rest[current.len_utf8()..].starts_with(TRIGGER_WORD) {
                Some(at + current.len_utf8())
            } else if rest.starts_with(TRIGGER_WORD) {
                Some(at)
            } else {
                None
            };
            if let Some(body_start) = body_start {
                let end = body_start + TRIGGER_WORD.len();
                if text[end..].chars().next().is_none_or(|ch| !blocks_trigger(ch)) {
                    found = Some(end);
                }
            }
        }
        match found {
            Some(end) => {
                spans.push((at, end));
                previous = text[..end].chars().next_back();
                at = end;
            }
            None => {
                previous = Some(current);
                at += current.len_utf8();
            }
        }
    }
    spans
}

/// 트리거 자리마다 `replace(트리거 글)` 로 바꾼 글.
fn replace_triggers(text: &str, replace: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (start, end) in trigger_spans(text) {
        out.push_str(&text[last..start]);
        out.push_str(&replace(&text[start..end]));
        last = end;
    }
    out.push_str(&text[last..]);
    out
}

/// `extract_handoff_prompt_template` — 표시 글의 첫 자리 뒤, 다음 `^## ` 머리 앞까지에서 첫 "```\n…```" 의 안쪽. 표시 글이나
/// 코드 블록이 없으면 None.
pub fn extract_handoff_prompt_template(playbook: &str) -> Option<&str> {
    let marker = playbook.find(PROMPT_SECTION_MARKER)?;
    let after = &playbook[marker + PROMPT_SECTION_MARKER.len()..];
    let section = match next_header_re().find(after) {
        Some(next) => &after[..next.start()],
        None => after,
    };
    code_block_re().captures(section).map(|caps| caps.get(1).expect("본문 묶음").as_str())
}

/// `_select_runtime_bootstrap_notation` — 다중 하네스 병기와 맨 트리거를 `prefix` 표기 하나로 줄인다.
pub fn select_runtime_bootstrap_notation(template: &str, prefix: &str) -> String {
    let notation = format!("{prefix}{TRIGGER_WORD}");
    let selected = multi_harness_re().replace_all(template, NoExpand(&notation));
    replace_triggers(&selected, |_| notation.clone())
}

/// `_inject_task_into_template` — 트리거마다 뒤에 ` --task <task>` 를 붙인다(트리거 표기는 그대로).
pub fn inject_task_into_template(template: &str, task: &str) -> String {
    replace_triggers(template, |trigger| format!("{trigger} --task {task}"))
}

/// `build_handoff_prompt_output` — 머리 세 줄과 빈 줄, 코드 블록(표기를 고르고 task 를 넣은 템플릿), 꼬리. 템플릿이 없으면 경고 두 줄.
pub fn build_handoff_prompt_output(
    playbook: &str,
    session_num: u64,
    session_summary: &str,
    date: &str,
    task: &str,
    prefix: &str,
) -> String {
    let Some(template) = extract_handoff_prompt_template(playbook) else {
        return format!(
            "[경고] pm_playbook.md 에서 인계 프롬프트 템플릿을 찾지 못했다. 찾는 절 제목: '{PROMPT_SECTION_MARKER}'\n\
pm_playbook.md §'다음 PM 세션 부트스트랩 프롬프트 (템플릿)' 을 직접 복사하라."
        );
    };
    let template = inject_task_into_template(&select_runtime_bootstrap_notation(template, prefix), task);
    format!(
        "=== 인계 프롬프트 (PM {session_num}차 → 다음 PM 세션) ===\n--- 아래를 복사해 다음 PM 세션에 붙여넣기 ---\n\
(인계 본문은 {prefix}{TRIGGER_WORD} 이 log entry 에서 자동 dump — 프롬프트는 트리거만)\n\n```\n{template}```\n--- 복사 끝 ---\n\
[참고] 날짜: {date}, 세션 요약: {session_summary}\n"
    )
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_handoff.py` 의 프롬프트 시험 10함수(설계 18.2절)와 손 구현 트리거 찾기의 앞뒤 글자 경계.
    use super::*;

    const TRIGGER_PLAYBOOK: &str = "# pm_playbook\n\n## 다음 PM 세션 부트스트랩 프롬프트 (템플릿)\n\n설명 문단.\n\n```\n\
당신은 이 프로젝트의 PM 세션입니다.\n지금 /pm-bootstrap 을 실행하세요.\n```\n\n## 다른 절\n";

    /// `test_extract_handoff_prompt_template_extracts_code_block`.
    #[test]
    fn extract_handoff_prompt_template_extracts_code_block() {
        let playbook = format!(
            "# pm_playbook\n\n{PROMPT_SECTION_MARKER}\n\n설명 문단.\n\n```\n프롬프트 본문 줄1\n프롬프트 본문 줄2\n```\n\n## 다른 절\n다른 내용.\n"
        );
        assert_eq!(extract_handoff_prompt_template(&playbook), Some("프롬프트 본문 줄1\n프롬프트 본문 줄2\n"));
    }

    /// `test_extract_handoff_prompt_template_anchor_absent_returns_none`.
    #[test]
    fn extract_handoff_prompt_template_anchor_absent_returns_none() {
        assert_eq!(extract_handoff_prompt_template("# no marker\n```\nx\n```\n"), None);
    }

    /// `test_extract_handoff_prompt_template_no_code_block_returns_none` — 코드 블록이 다음 절에만 있어도 None.
    #[test]
    fn extract_handoff_prompt_template_no_code_block_returns_none() {
        assert_eq!(extract_handoff_prompt_template(&format!("# pm_playbook\n\n{PROMPT_SECTION_MARKER}\n\n코드블록 없는 설명만.\n")), None);
        let next_section = format!("{PROMPT_SECTION_MARKER}\n\n설명.\n\n## 다음 절\n```\n다음 절 블록\n```\n");
        assert_eq!(extract_handoff_prompt_template(&next_section), None);
    }

    /// `test_build_handoff_prompt_output_emits_trigger` — 머리·꼬리 바이트.
    #[test]
    fn build_handoff_prompt_output_emits_trigger() {
        let out = build_handoff_prompt_output(TRIGGER_PLAYBOOK, 42, "요약", "2026-06-28", "mytask", "/");
        assert_eq!(
            out,
            "=== 인계 프롬프트 (PM 42차 → 다음 PM 세션) ===\n--- 아래를 복사해 다음 PM 세션에 붙여넣기 ---\n\
(인계 본문은 /pm-bootstrap 이 log entry 에서 자동 dump — 프롬프트는 트리거만)\n\n```\n당신은 이 프로젝트의 PM 세션입니다.\n\
지금 /pm-bootstrap --task mytask 을 실행하세요.\n```\n--- 복사 끝 ---\n[참고] 날짜: 2026-06-28, 세션 요약: 요약\n"
        );
    }

    /// `test_build_handoff_prompt_output_template_absent_warns` — 경고 두 줄(끝 줄바꿈 없음).
    #[test]
    fn build_handoff_prompt_output_template_absent_warns() {
        assert_eq!(
            build_handoff_prompt_output("# no marker here\n", 42, "요약", "2026-06-28", "mytask", "/"),
            "[경고] pm_playbook.md 에서 인계 프롬프트 템플릿을 찾지 못했다. 찾는 절 제목: '## 다음 PM 세션 부트스트랩 프롬프트 (템플릿)'\n\
pm_playbook.md §'다음 PM 세션 부트스트랩 프롬프트 (템플릿)' 을 직접 복사하라."
        );
    }

    /// `test_build_handoff_prompt_output_task_only_emits_task_trigger` — 맨 트리거가 남지 않고 슬롯을 싣지 않는다.
    #[test]
    fn build_handoff_prompt_output_task_only_emits_task_trigger() {
        let out = build_handoff_prompt_output(TRIGGER_PLAYBOOK, 78, "요약", "2026-07-20", "mytask", "/");
        assert!(out.contains("/pm-bootstrap --task mytask") && !out.contains("--slot"), "{out}");
        let injected = inject_task_into_template(extract_handoff_prompt_template(TRIGGER_PLAYBOOK).unwrap(), "mytask");
        assert!(!injected.contains("/pm-bootstrap\n"));
        assert!(!injected.replace("/pm-bootstrap --task", "").contains("/pm-bootstrap "));
    }

    /// `test_trigger_injection_is_notation_independent` (3).
    #[test]
    fn trigger_injection_is_notation_independent() {
        for prefix in ["/", "$", ""] {
            assert_eq!(inject_task_into_template(&format!("{prefix}pm-bootstrap\n"), "mytask"), format!("{prefix}pm-bootstrap --task mytask\n"));
        }
    }

    /// `test_trigger_consumer_sensitivity_old_literal_matching_breaks_codex_copy` — 옛 글자 그대로 바꾸기는 `$` 표기를 놓친다.
    #[test]
    fn trigger_consumer_sensitivity_old_literal_matching_breaks_codex_copy() {
        let rendered = "$pm-bootstrap\n";
        assert_eq!(rendered.replace("/pm-bootstrap", "/pm-bootstrap --task mytask"), rendered);
        assert_eq!(inject_task_into_template(rendered, "mytask"), "$pm-bootstrap --task mytask\n");
    }

    /// `test_trigger_injection_excludes_extensions_paths_and_identifiers` (4)와 앞뒤 글자 경계(설계 13.1절 예).
    #[test]
    fn trigger_injection_excludes_extensions_paths_and_identifiers() {
        for non_call in ["/pm-bootstrap.md", "/pm-bootstrap/path", "/pm-bootstrap-extra", "prefix-/pm-bootstrap", "x.pm-bootstrap", "/pm-bootstrapx"] {
            assert_eq!(inject_task_into_template(non_call, "mytask"), non_call);
        }
        // `$` 는 막는 글자가 아니라 `a$pm-bootstrap` 은 `$` 뒤 맨 트리거만 맞는다.
        assert_eq!(inject_task_into_template("a$pm-bootstrap", "t"), "a$pm-bootstrap --task t");
        assert_eq!(inject_task_into_template("(/pm-bootstrap) `$pm-bootstrap`", "t"), "(/pm-bootstrap --task t) `$pm-bootstrap --task t`");
        assert_eq!(inject_task_into_template("pm-bootstrap pm-bootstrap", "t"), "pm-bootstrap --task t pm-bootstrap --task t");
        assert_eq!(inject_task_into_template("한/pm-bootstrap", "t"), "한/pm-bootstrap --task t");
    }

    /// `test_multi_harness_shared_prompt_emits_one_runtime_notation` — 병기를 하네스 표기 하나로.
    #[test]
    fn multi_harness_shared_prompt_emits_one_runtime_notation() {
        let playbook = "## 다음 PM 세션 부트스트랩 프롬프트 (템플릿)\n```\n`$pm-bootstrap`(codex) / `/pm-bootstrap`(opencode)\n```\n";
        let codex = build_handoff_prompt_output(playbook, 3, "ok", "2026-08-01", "mytask", "$");
        assert!(codex.contains("$pm-bootstrap --task mytask") && !codex.contains("/pm-bootstrap"), "{codex}");
        let opencode = build_handoff_prompt_output(playbook, 3, "ok", "2026-08-01", "mytask", "/");
        assert!(opencode.contains("/pm-bootstrap --task mytask") && !opencode.contains("$pm-bootstrap"), "{opencode}");
        assert_eq!(select_runtime_bootstrap_notation("/pm-bootstrap 와 $pm-bootstrap", "$"), "$pm-bootstrap 와 $pm-bootstrap");
    }
}
