//! 위임 프롬프트의 역할 안내 글 (Python `domain/delegate_prompt_rules.py` 의 R4-01 몫): fix 범위 제약 문단, 금지 문구, 역할
//! 머리말, developer 검증 문단.
//!
//! 엔진 코드 경로 판정(`_prompt_targets_engine_code` 와 그것만 쓰는 정의)은 옮기지 않는다(PM 확인 1, D10).

use crate::review::{PM_REVIEW_PM_OWNED_SCOPE_PREFIX, PM_REVIEW_VERIFY_BLOCK, PM_REVIEW_VERIFY_GAP_REASON, PM_REVIEW_VERIFY_PM_OWNED_REASON};
use crate::verify_rules::{Resolved, VerifyValue};

/// `PM_REVIEW_FIX_SCOPE_NOTICE` — fix 라운드 수락한 지적 꼬리의 수정 범위 제약 문단(끝 줄바꿈 포함). 기계 선언 값은 review 상수로
/// 채운다.
pub fn pm_review_fix_scope_notice() -> String {
    format!(
        "## 수정 범위 제약 (위 수락한 지적 공통)

- 위에 나열한 finding ID 와 각 `허용 수정 범위` 안에서만 고친다. 그 밖의 코드·테스트·문서는
  더 나은 방법이 보여도 이번 라운드에서 건드리지 않는다.
- 수정 방법이나 명세에 빈틈이 있으면 스스로 메우지 않는다. 수정 방법대로 따르면 다른 결함이 생기는
  상호작용도 빈틈이다. 구현을 멈추고 아래 형식으로 라운드 파일에 적은 뒤 종료한다.
  수정 방법을 보강해야 하면 현재 티켓을 멈추고 사용자에게 보고한다.
- 빈틈 보고로 끝난 라운드는 정상 산출이고 성공 종료다. 빈 손으로 끝내지 않으려고
  수정 방법 밖 구현을 얹지 않는다.
- `허용 수정 범위`가 `{PM_REVIEW_PM_OWNED_SCOPE_PREFIX}`로 시작하는 finding은 PM 소유다.
  developer는 구현하지 않고 해당 verify 행을 machine_verifiable=false ·
  reason={PM_REVIEW_VERIFY_PM_OWNED_REASON} · expected=<PM 완료 기준 실값>으로 채운다. scope 표시와
  verify 선언 중 하나만 있으면 돌려받기가 거부된다.

빈틈 보고 형식:
- 대상: 어느 finding ID 의 어느 수정 방법인가
- 빈틈: 수정 방법이 정하지 않은 지점은 무엇인가
- 충돌: 수정 방법대로 하면 무엇이 깨지는가 (재현 커맨드·파일:라인·관측값)
- 대안: 검토한 선택지와 각각의 영향 (권고까지만 쓰고 적용하지 않는다)
- 기계 선언: 그 ID 의 {PM_REVIEW_VERIFY_BLOCK} 행을 **지우지 말고** machine_verifiable=false ·
  reason={PM_REVIEW_VERIFY_GAP_REASON} 로 채운다(expected 에 빈틈 요지 한 줄). 이 행이 없으면
  엔진은 빈틈 보고와 태만을 구별하지 못해 PM 의 기계 확인이 통째로 막힌다.
"
    )
}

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
        assert_eq!(pm_review_fix_scope_notice().lines().count(), 22);
    }
}
