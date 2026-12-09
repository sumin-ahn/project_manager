//! 정체성 인자 해소와 task 이름 판정 (Python `domain/identity_args.py` 1~172행).
//!
//! 슬롯·작업 폴더 해석(173~542행)은 R2-06 이 `lease_store` 와 함께 옮긴다. clap `--repo`·`--slot` 정의는 R2-09.

use crate::platform::Os;
use pm_pycompat::pyfmt::{py_isspace, py_repr_str, py_strip};
use std::fmt;

/// `Identity.kind` — 위치 인자가 무엇을 지목하는가.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityKind {
    /// `--repo X --slot N` 둘 다.
    Slot,
    /// `--repo X` 만.
    Repo,
    /// 위치 인자 없음.
    None,
}

/// `parse_identity` 의 결과. 정체성은 `task` 하나이고 위치 인자는 정체성을 만들지 않는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub kind: IdentityKind,
    pub repo: Option<String>,
    pub slot: Option<i64>,
    pub task: Option<String>,
}

/// `parse_identity` 의 `ValueError`. 표시는 Python 문구 그대로다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityError(&'static str);

const SLOT_WITHOUT_REPO: &str = "--slot 은 --repo 필수 — --repo <name> --slot <N>";
const SLOT_BELOW_ONE: &str = "--slot 은 1 이상의 슬롯 번호여야 한다 (work/<repo>_<N>).";
const FIRST_SLOT_NUMBER: i64 = 1;

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// `parse_identity(args)` — 인자 값을 직접 받는다.
pub fn parse_identity(repo: Option<&str>, slot: Option<i64>, task: Option<&str>) -> Result<Identity, IdentityError> {
    if slot.is_some() && repo.is_none() {
        return Err(IdentityError(SLOT_WITHOUT_REPO));
    }
    if slot.is_some_and(|n| n < FIRST_SLOT_NUMBER) {
        return Err(IdentityError(SLOT_BELOW_ONE));
    }
    let kind = match (repo, slot) {
        (Some(_), Some(_)) => IdentityKind::Slot,
        (Some(_), None) => IdentityKind::Repo,
        _ => IdentityKind::None,
    };
    Ok(Identity { kind, repo: repo.map(str::to_string), slot, task: task.map(str::to_string) })
}

/// `is_reserved_task_name` — 등록 repo `R` 마다 `^R_\d+$`(Python `re.match`, `$` 는 끝 줄바꿈 앞도 받는다).
pub fn is_reserved_task_name(name: &str, registered_repos: &[String]) -> bool {
    registered_repos.iter().any(|repo| {
        let pattern = regex::Regex::new(&format!(r"^{}_\d+$", regex::escape(repo))).expect("예약 패턴");
        pattern.is_match(name) || name.strip_suffix('\n').is_some_and(|stripped| pattern.is_match(stripped))
    })
}

/// `InvalidTaskName` — 표시는 `부적합 task 명 <repr> — <reason>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidTaskName {
    pub name: String,
    pub reason: &'static str,
}

impl fmt::Display for InvalidTaskName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "부적합 task 명 {} — {}", py_repr_str(&self.name), self.reason)
    }
}

/// `validate_task_name(name, registered_repos)`. `os` 는 `Path(name).name != name` 판정의 경로 규칙이다.
pub fn validate_task_name(name: &str, registered_repos: &[String], os: Os) -> Result<(), InvalidTaskName> {
    let fail = |reason: &'static str| Err(InvalidTaskName { name: name.to_string(), reason });
    if name.is_empty() || py_strip(name).is_empty() {
        return fail("빈 이름(공백 포함)");
    }
    if name.chars().any(py_isspace) {
        return fail("공백·탭 등 whitespace 불가 (CLI/relay `--task <task>` 인자 경계 파손 방지)");
    }
    if name.contains('(') || name.contains(')') {
        return fail("괄호 `(`·`)` 불가 (log 헤더 태그 `(task:<task>)` delimiter 파손 방지)");
    }
    if name.contains('/') || name.contains('\\') {
        return fail("path separator(`/`·`\\`) 불가 — 단일 이름이어야");
    }
    if name.starts_with('.') {
        return fail("선행 `.` 불가(숨김/`.`/`..` 상대경로 traversal 방지)");
    }
    // 구분자·선행 `.` 를 이미 걸렀으므로 `Path(name).name != name` 은 Windows 드라이브 접두(`C:x`)뿐이다.
    if os == Os::Windows && name.chars().nth(1) == Some(':') {
        return fail("단일 path 컴포넌트가 아님");
    }
    if !registered_repos.is_empty() && is_reserved_task_name(name, registered_repos) {
        return fail("슬롯 폴더 이름 패턴(<repo>_<N>)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    //! Python `tests/test_identity_args.py` 의 옮김 15개(설계 라운드 시험 대응표).
    use super::*;

    fn repos(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn parse_identity_repo_and_slot_yields_slot_kind() {
        let identity = parse_identity(Some("myproj"), Some(3), None).unwrap();
        assert_eq!(identity.kind, IdentityKind::Slot);
        assert_eq!((identity.repo.as_deref(), identity.slot, identity.task), (Some("myproj"), Some(3), None));
    }

    #[test]
    fn parse_identity_repo_alone_yields_repo_kind() {
        let identity = parse_identity(Some("myproj"), None, None).unwrap();
        assert_eq!(identity.kind, IdentityKind::Repo);
        assert_eq!((identity.repo.as_deref(), identity.slot, identity.task), (Some("myproj"), None, None));
    }

    #[test]
    fn parse_identity_no_args_yields_none_kind() {
        let identity = parse_identity(None, None, None).unwrap();
        assert_eq!(identity, Identity { kind: IdentityKind::None, repo: None, slot: None, task: None });
    }

    #[test]
    fn parse_identity_slot_without_repo_fails_loud() {
        let error = parse_identity(None, Some(1), None).unwrap_err();
        assert_eq!(error.to_string(), "--slot 은 --repo 필수 — --repo <name> --slot <N>");
    }

    #[test]
    fn parse_identity_slot_below_one_fails_loud() {
        for bad in [0, -1] {
            let error = parse_identity(Some("A"), Some(bad), None).unwrap_err();
            assert_eq!(error.to_string(), "--slot 은 1 이상의 슬롯 번호여야 한다 (work/<repo>_<N>).");
        }
    }

    #[test]
    fn parse_identity_returns_discriminated_value_not_bare_string() {
        let identity = parse_identity(Some("A"), Some(1), None).unwrap();
        assert!(matches!(identity.kind, IdentityKind::Slot));
    }

    #[test]
    fn parse_identity_task_is_orthogonal_to_slot() {
        let task_only = parse_identity(None, None, Some("myjob")).unwrap();
        assert_eq!((task_only.kind, task_only.task.as_deref()), (IdentityKind::None, Some("myjob")));
        assert_eq!((task_only.repo, task_only.slot), (None, None));
        let with_slot = parse_identity(Some("A"), Some(2), Some("myjob")).unwrap();
        assert_eq!(with_slot.kind, IdentityKind::Slot);
        assert_eq!((with_slot.repo.as_deref(), with_slot.slot, with_slot.task.as_deref()), (Some("A"), Some(2), Some("myjob")));
    }

    #[test]
    fn parse_identity_task_absent_is_none() {
        assert_eq!(parse_identity(Some("A"), Some(1), None).unwrap().task, None);
        assert_eq!(parse_identity(None, None, None).unwrap().task, None);
    }

    #[test]
    fn is_reserved_task_name_rejects_registered_repo_slot_pattern() {
        let registered = repos(&["project_manager", "finance"]);
        assert!(is_reserved_task_name("project_manager_1", &registered));
        assert!(is_reserved_task_name("finance_12", &registered));
        assert!(is_reserved_task_name("my_repo_3", &repos(&["my_repo"])));
    }

    #[test]
    fn is_reserved_task_name_allows_free_format() {
        let registered = repos(&["project_manager", "finance"]);
        for ok in ["payments-refactor", "project_manager", "sikdan_2", "hotfix", "job_v2_thing"] {
            assert!(!is_reserved_task_name(ok, &registered), "{ok}");
        }
        assert!(!is_reserved_task_name("finance_prod", &registered));
        assert!(!is_reserved_task_name("finance", &registered));
    }

    #[test]
    fn f6_slot_only_without_repo_rejected_at_parse() {
        let error = parse_identity(None, Some(3), Some("job8")).unwrap_err();
        assert!(error.to_string().contains("--repo"));
    }

    #[test]
    fn validate_task_name_rejects_unsafe() {
        let bad = ["", "   ", "a b", "a\tb", "foo)bar", "(x)", "a/b", "a\\b", ".hidden", "..", ".", "sub/name"];
        for name in bad {
            for os in [Os::Windows, Os::Other] {
                assert!(validate_task_name(name, &[], os).is_err(), "{name:?} {os:?}");
            }
        }
        let error = validate_task_name("a b", &[], Os::Other).unwrap_err();
        assert_eq!(
            error.to_string(),
            "부적합 task 명 'a b' — 공백·탭 등 whitespace 불가 (CLI/relay `--task <task>` 인자 경계 파손 방지)"
        );
    }

    #[test]
    fn validate_task_name_accepts_safe() {
        for ok in ["job1", "payments-refactor", "결제_리팩터", "a_2_3", "T-0355work"] {
            assert_eq!(validate_task_name(ok, &[], Os::Other), Ok(()));
            assert_eq!(validate_task_name(ok, &repos(&["other"]), Os::Windows), Ok(()));
        }
    }

    #[test]
    fn validate_task_name_rejects_reserved_slot_pattern() {
        let error = validate_task_name("project_manager_1", &repos(&["project_manager"]), Os::Other).unwrap_err();
        assert!(error.to_string().contains("폴더 이름 패턴"));
        assert!(!error.to_string().contains("슬롯 세션"));
        assert_eq!(validate_task_name("project_manager_1", &repos(&["finance"]), Os::Other), Ok(()));
    }

    #[test]
    fn t0962_identity_has_no_session_and_slot_helpers_are_gone() {
        let identity = parse_identity(Some("proj"), Some(3), None).unwrap();
        assert_eq!(
            (identity.kind, identity.repo.as_deref(), identity.slot, identity.task),
            (IdentityKind::Slot, Some("proj"), Some(3), None)
        );
    }

    #[test]
    fn windows_drive_prefix_is_not_a_single_component() {
        assert_eq!(validate_task_name("C:x", &[], Os::Windows).unwrap_err().reason, "단일 path 컴포넌트가 아님");
        assert_eq!(validate_task_name("C:x", &[], Os::Other), Ok(()));
    }
}
