//! 티켓 소유 판정과 task 이름 검사 가운데 파일을 읽는 몫 (Python `app/ticket_access.py` 일부, 순수 몫은 `pm_core::ticket_access`).

use crate::env::Env;
use crate::fnmatch::glob_names;
use crate::git::GitRunner;
use crate::lease_store::{session_name, user_name};
use crate::out::Out;
use crate::paths::tickets_dir;
use crate::stores::areas_rows;
use crate::ticket_store::load_ticket_soft;
use pm_core::areas_rules::registered_repos;
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::identity_args::validate_task_name;
use pm_core::platform::Os;
use pm_core::ticket_access::{distinct_area_owners, ticket_users};
use pm_core::ticket_rules::{claimed_by_user, slot_matches, OwnershipVerdict, STATUS_DIRS};
use pm_pycompat::pyfmt::{py_str, py_strip};
use pm_pycompat::pyyaml::Value;

/// `_distinct_ticket_users` — 전 상태 폴더 티켓의 created_by·claimed_by user 수. 디렉터리 읽기 순서(정렬 없음)로 훑는다
/// (경고 순서도 같다). 손상 티켓은 경고 뒤 건너뛴다.
pub fn distinct_ticket_users(home: &Home, out: &Out) -> Result<usize, EngineError> {
    let mut users: Vec<String> = Vec::new();
    for status in STATUS_DIRS {
        let dir = tickets_dir(home).join(status);
        for name in glob_names(&dir, "T-*.md")? {
            let Some((fm, _)) = load_ticket_soft(home, &dir.join(name), out) else { continue };
            users.extend(ticket_users(&fm).map_err(|error| EngineError::new("TypeError", error.0))?);
        }
    }
    users.sort();
    users.dedup();
    Ok(users.len())
}

/// `_validate_actor_task_or_exit` — 안전한 단일 이름이 아니거나 슬롯 예약 패턴이면 `[중단]` 거절. areas 읽기 실패는 엔진 오류.
pub fn validate_actor_task(home: &Home, task: &str) -> Result<(), PmError> {
    let registered: Vec<String> = registered_repos(&areas_rows(home)?).into_iter().collect();
    validate_task_name(task, &registered, Os::CURRENT).map_err(|error| {
        PmError::Reject(format!(
            "[중단] {error} — `--task` 는 안전한 단일 이름이어야 하고 슬롯 예약패턴(`<repo>_<N>`)은 쓸 수 없다."
        ))
    })
}

/// `_ticket_ownership(home, fm, task=, user=)` — 이 실행 정체성이 claim 소유자인가.
/// claimed_by 가 없으면 통과이고 대여 기록·git 을 읽지 않는다. 세션을 풀지 못하면 거절(unresolved).
pub fn ticket_ownership(
    home: &Home,
    env: &Env,
    git: &dyn GitRunner,
    out: &Out,
    fm: &Value,
    task: Option<&str>,
    user: Option<&str>,
) -> Result<OwnershipVerdict, PmError> {
    let claimed_by = match fm.get("claimed_by") {
        Some(value) if value.truthy() => py_strip(&py_str(value)).to_string(),
        _ => String::new(),
    };
    if claimed_by.is_empty() {
        return Ok(OwnershipVerdict { ok: true, owner: None, session: None, unresolved: false });
    }
    let task = task.filter(|task| !task.is_empty());
    if let Some(task) = task {
        validate_actor_task(home, task)?;
    }
    let Some(session) = session_name(home, env, task)? else {
        return Ok(OwnershipVerdict { ok: false, owner: Some(claimed_by), session: None, unresolved: true });
    };
    let ok = match claimed_by_user(&claimed_by) {
        Some(owner_user) => {
            let my_user = user_name(home, git, user)?;
            my_user.as_deref() == Some(owner_user.as_str()) && slot_matches(&claimed_by, &session)
        }
        None => {
            let multi_user = distinct_ticket_users(home, out)? > 1 || distinct_area_owners(&areas_rows(home)?) > 1;
            !multi_user && slot_matches(&claimed_by, &session)
        }
    };
    Ok(OwnershipVerdict { ok, owner: Some(claimed_by), session: Some(session), unresolved: false })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::scripted::{ok, ScriptedGit};
    use crate::out::{Encoding, Sink};
    use crate::paths::{areas_file, home_at, leases_file};
    use crate::tempdir::TempDir;
    use crate::ticket_store::dump_ticket;

    fn quiet() -> Out {
        let memory = |terminal| Sink { writer: Box::new(Vec::new()), terminal, encoding: Encoding::Utf8 };
        Out::new(memory(false), memory(false))
    }

    /// `make_home` — board 분리 홈.
    fn make_home(d: &TempDir) -> Home {
        std::fs::create_dir_all(d.path().join(".project_manager/board/tickets/open")).unwrap();
        std::fs::create_dir_all(d.path().join(".project_manager/.local")).unwrap();
        home_at(d.path(), None, None).unwrap()
    }

    fn claimed(value: &str) -> Value {
        Value::Map(vec![(Value::Str("claimed_by".into()), Value::Str(value.into()))])
    }

    fn no_env() -> Env {
        Env::from_pairs(Vec::<(String, String)>::new())
    }

    fn session(name: &str) -> Env {
        Env::from_pairs([("PM_SESSION_NAME", name)])
    }

    fn seed_ticket(home: &Home, id: &str, created_by: &str) {
        let fm = Value::Map(vec![
            (Value::Str("id".into()), Value::Str(id.into())),
            (Value::Str("created_by".into()), Value::Str(created_by.into())),
        ]);
        dump_ticket(&crate::paths::tickets_dir(home).join("open").join(format!("{id}-x.md")), &fm, "").unwrap();
    }

    fn verdict(v: &OwnershipVerdict) -> (bool, Option<&str>, Option<&str>, bool) {
        (v.ok, v.owner.as_deref(), v.session.as_deref(), v.unresolved)
    }

    // ── test_s4b_ticket_package.py (옮김 2) ──

    #[test]
    fn unowned_ticket_keeps_deferred_task_validation() {
        let d = TempDir::new();
        let home = make_home(&d);
        let v = ticket_ownership(&home, &no_env(), &ScriptedGit::new(), &quiet(), &Value::Map(vec![]), Some("../invalid"), None)
            .unwrap();
        assert!(v.ok && !v.unresolved);
    }

    #[test]
    fn owned_ticket_without_a_task_is_rejected() {
        let d = TempDir::new();
        let home = make_home(&d);
        let v = ticket_ownership(&home, &no_env(), &ScriptedGit::new(), &quiet(), &claimed("alice/job"), None, Some("alice"))
            .unwrap();
        assert!(!v.ok && v.unresolved);
    }

    // ── 소유 갈래 ──

    /// claimed_by 가 없으면 대여 기록을 읽지 않는다 — 깨진 기록에서도 통과다.
    #[test]
    fn unclaimed_ticket_passes_without_reading_the_lease_record() {
        let d = TempDir::new();
        let home = make_home(&d);
        std::fs::write(leases_file(&home), "{broken").unwrap();
        for fm in [Value::Map(vec![]), claimed("  "), Value::Map(vec![(Value::Str("claimed_by".into()), Value::Null)])] {
            let v = ticket_ownership(&home, &no_env(), &ScriptedGit::new(), &quiet(), &fm, None, None).unwrap();
            assert_eq!(verdict(&v), (true, None, None, false));
        }
        // claimed_by 가 있으면 깨진 기록은 엔진 오류다.
        let error = ticket_ownership(&home, &no_env(), &ScriptedGit::new(), &quiet(), &claimed("pm"), None, None).unwrap_err();
        assert!(matches!(error, PmError::Engine(e) if e.kind == "대여 기록"));
    }

    #[test]
    fn user_qualified_owner_needs_user_and_slot() {
        let d = TempDir::new();
        let home = make_home(&d);
        let email = |value: &'static str| ScriptedGit::new().answer(&["config", "user.email"], move || ok(0, value, ""));
        let v = ticket_ownership(&home, &session("job"), &email("alice\n"), &quiet(), &claimed("alice/job"), None, None).unwrap();
        assert_eq!(verdict(&v), (true, Some("alice/job"), Some("job"), false));
        let v = ticket_ownership(&home, &session("job"), &email("bob\n"), &quiet(), &claimed("alice/job"), None, None).unwrap();
        assert!(!v.ok, "다른 user");
        // user 를 풀지 못함(git config user.email 종료 코드 1, local.conf 의 user 없음, user 인자 없음) — 소유가 아니다.
        let no_user = ScriptedGit::new().answer(&["config", "user.email"], || ok(1, "", ""));
        let v = ticket_ownership(&home, &session("job"), &no_user, &quiet(), &claimed("alice/job"), None, None).unwrap();
        assert_eq!(verdict(&v), (false, Some("alice/job"), Some("job"), false), "user 미상");
        assert_eq!(no_user.calls.borrow().len(), 1, "user 를 한 번 물었다");
        let v = ticket_ownership(&home, &session("other"), &ScriptedGit::new(), &quiet(), &claimed("alice/job"), None, Some("alice"))
            .unwrap();
        assert_eq!(verdict(&v), (false, Some("alice/job"), Some("other"), false), "다른 슬롯");
        let v = ticket_ownership(&home, &no_env(), &ScriptedGit::new(), &quiet(), &claimed("alice/job"), Some("job"), Some("alice"))
            .unwrap();
        assert!(v.ok, "--task 가 세션이다");
    }

    #[test]
    fn slot_only_owner_passes_only_on_a_single_user_board() {
        let d = TempDir::new();
        let home = make_home(&d);
        seed_ticket(&home, "T-0001", "alice/job");
        let v = ticket_ownership(&home, &session("job"), &ScriptedGit::new(), &quiet(), &claimed("job"), None, None).unwrap();
        assert!(v.ok, "단일 사용자");
        let v = ticket_ownership(&home, &session("other"), &ScriptedGit::new(), &quiet(), &claimed("job"), None, None).unwrap();
        assert_eq!(verdict(&v), (false, Some("job"), Some("other"), false), "단일 사용자라도 다른 슬롯");
        seed_ticket(&home, "T-0002", "bob/other");
        let v = ticket_ownership(&home, &session("job"), &ScriptedGit::new(), &quiet(), &claimed("job"), None, None).unwrap();
        assert_eq!(verdict(&v), (false, Some("job"), Some("job"), false), "다중 사용자");
        // area_owner 가 둘이어도 다중 사용자다.
        let d = TempDir::new();
        let home = make_home(&d);
        std::fs::write(
            areas_file(&home).unwrap(),
            "| repo | prefix | area_owner |\n|---|---|---|\n| a | A | alice |\n| b | B | bob |\n",
        )
        .unwrap();
        let v = ticket_ownership(&home, &session("job"), &ScriptedGit::new(), &quiet(), &claimed("job"), None, None).unwrap();
        assert!(!v.ok);
    }

    #[test]
    fn invalid_task_is_rejected_with_the_board_text() {
        let d = TempDir::new();
        let home = make_home(&d);
        let error = validate_actor_task(&home, "../x").unwrap_err();
        let PmError::Reject(text) = error else { panic!("거절이어야 한다") };
        assert!(text.starts_with("[중단] "), "{text}");
        assert!(text.ends_with(" — `--task` 는 안전한 단일 이름이어야 하고 슬롯 예약패턴(`<repo>_<N>`)은 쓸 수 없다."), "{text}");
        std::fs::write(areas_file(&home).unwrap(), "| repo | prefix |\n|---|---|\n| code | C |\n").unwrap();
        assert!(validate_actor_task(&home, "code_1").is_err(), "예약 패턴");
        assert!(validate_actor_task(&home, "job").is_ok());
        let v = ticket_ownership(&home, &no_env(), &ScriptedGit::new(), &quiet(), &claimed("job"), Some("code_1"), None);
        assert!(matches!(v, Err(PmError::Reject(_))));
        // 빈 `--task` 는 주지 않은 것과 같다(Python `if task:`) — 검사하지 않고 세션을 풀지 못해 미해소다.
        let v = ticket_ownership(&home, &no_env(), &ScriptedGit::new(), &quiet(), &claimed("job"), Some(""), None).unwrap();
        assert_eq!(verdict(&v), (false, Some("job"), None, true), "빈 task");
    }

    #[test]
    fn distinct_ticket_users_counts_created_and_claimed_users() {
        let d = TempDir::new();
        let home = make_home(&d);
        assert_eq!(distinct_ticket_users(&home, &quiet()).unwrap(), 0);
        seed_ticket(&home, "T-0001", "alice/job");
        seed_ticket(&home, "T-0002", "alice/other");
        seed_ticket(&home, "T-0003", "slot-only");
        assert_eq!(distinct_ticket_users(&home, &quiet()).unwrap(), 2, "`/` 없는 created_by 는 user 다");
        std::fs::write(crate::paths::tickets_dir(&home).join("open/T-0004-broken.md"), "---\ntitle: \"x: \n---\n").unwrap();
        assert_eq!(distinct_ticket_users(&home, &quiet()).unwrap(), 2, "손상 티켓은 건너뛴다");
    }
}
