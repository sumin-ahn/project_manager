//! 위임 프롬프트의 역할 안내 글 (Python `domain/delegate_prompt_rules.py` 의 R4-01 몫): fix 범위 제약 문단, 금지 문구, 역할
//! 머리말, developer 검증 문단.
//!
//! 엔진 코드 경로 판정(`_prompt_targets_engine_code` 와 그것만 쓰는 정의)은 옮기지 않는다(PM 확인 1, D10).

use crate::verify_rules::{Resolved, VerifyValue};

/// `_prohibition(adapter_directories)` — 금지 문구. 어댑터 폴더는 `/` 로 잇고, 이은 글이 비면 폴더 목록을 붙이지 않는다.
pub fn prohibition<S: AsRef<str>>(adapter_directories: &[S]) -> String {
    let names: Vec<&str> = adapter_directories.iter().map(AsRef::as_ref).collect();
    let scope = names.join("/");
    let definition = if scope.is_empty() { "엔진 등록 통합 루트 전체".to_string() } else { format!("엔진 등록 통합 루트 전체: {scope}") };
    format!(
        "금지: commit/push/force/reset/rm 등 git 비가역 조작·board 조작·어댑터 디렉토리({definition}) 수정을 하지 마라(PM 이 결과를 돌려받은 뒤 담당). 결과는 최종 텍스트로 보고하라."
    )
}

/// `_ROLE_IDENTITIES` — 역할마다 위임 프롬프트 첫 줄.
pub const ROLE_IDENTITIES: [(&str, &str); 4] = [
    ("developer", "너는 이 프로젝트의 developer 서브에이전트다 — 단일 작업을 구현하고 테스트까지 낸다."),
    ("researcher", "너는 이 프로젝트의 researcher 서브에이전트다 — 조사·분석만 하고 코드를 수정하지 않는다."),
    ("architect", "너는 이 프로젝트의 architect 서브에이전트다 — 설계 초안을 낸다(발행은 PM 결정과 사용자 승인)."),
    ("code-reviewer", "너는 이 프로젝트의 code-reviewer 서브에이전트다 — 변경을 검토하고 테스트를 실행해 판정한다(코드를 수정하지 않는다)."),
];

/// `_ROLE_IDENTITIES[role]` — 없는 역할은 None(Python 은 `KeyError`. 부르는 쪽의 역할은 선택지로 닫혀 있다).
pub fn role_identity(role: &str) -> Option<&'static str> {
    ROLE_IDENTITIES.iter().find(|(name, _)| *name == role).map(|(_, text)| *text)
}

/// `developer_verification_note(resolved)` — cross developer 사본 안내의 검증 문단. 검증 대상이 아니거나(None) 방법이 `none`
/// 이면 문단이 없다.
pub fn developer_verification_note(resolved: Option<&Resolved>) -> Option<String> {
    match &resolved?.value {
        None => Some("검증: 이 저장소의 검증 방법이 정해지지 않아 이 라운드는 돌려받기에서 멈춘다. 검증 명령을 짐작해 실행하거나 `## 회귀` 절을 만들지 마라.".to_string()),
        Some(VerifyValue::None) => None,
        Some(VerifyValue::Command(command)) => Some(format!(
            "검증: 이 저장소의 검증 명령은 `{command}` 이다. 구현 중에는 프롬프트가 지정한 대상 시험만 실행하라. developer 단계를 마치기 직전에 이 명령을 작업 트리에서 그대로 정확히 1회 실행하고 라운드 파일 `## 회귀` 의 결과 줄에 `rc=0` 과 결과 요약을 적어라(커맨드 줄은 빈 양식 그대로 둔다). 실패하면 모은 실패를 원인별로 함께 고치고 대상 시험을 확인한 뒤 같은 명령을 1회만 다시 실행하라. 규범은 `.project_manager/wiki/pm_principles.md` §티켓과 위임을 따른다."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install_rules::adapter_directories;
    use crate::verify_rules::Layer;

    #[test]
    fn prohibition_joins_directories_with_slash_and_omits_empty_scope() {
        assert!(prohibition(&adapter_directories()).contains("어댑터 디렉토리(엔진 등록 통합 루트 전체: .claude/.opencode/.codex/.agents/skills/.agents/hooks.json) 수정을"));
        let none: [&str; 0] = [];
        assert!(prohibition(&none).contains("어댑터 디렉토리(엔진 등록 통합 루트 전체) 수정을"));
        assert_eq!(prohibition(&[""]), prohibition(&none));
    }

    #[test]
    fn verification_note_follows_resolved_value() {
        assert_eq!(developer_verification_note(None), None);
        let unset = Resolved { value: None, source: None };
        assert!(developer_verification_note(Some(&unset)).unwrap().starts_with("검증: 이 저장소의 검증 방법이 정해지지 않아"));
        let none = Resolved { value: Some(VerifyValue::None), source: Some(Layer::Repo) };
        assert_eq!(developer_verification_note(Some(&none)), None);
        let command = Resolved { value: Some(VerifyValue::Command("a b".into())), source: Some(Layer::Repo) };
        assert!(developer_verification_note(Some(&command)).unwrap().starts_with("검증: 이 저장소의 검증 명령은 `a b` 이다."));
        assert_eq!(role_identity("researcher"), Some(ROLE_IDENTITIES[1].1));
        assert_eq!(role_identity("additional-reviewer"), None);
    }
}
