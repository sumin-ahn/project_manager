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
use pm_core::ticket_rules::{claimed_by_user, slot_matches, ticket_prefix, OwnershipVerdict, STATUS_DIRS, TERMINAL_STATUS_DIRS};
use pm_pycompat::pyjson::JValue;
use std::path::Path;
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

// ── task 종료 소진 확인 (R3-04) ──────────────────────────────────────────

/// `scan_task_tickets` 의 결과(Python dict 키 둘). 행은 `{"id", "title", "status"}`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskTicketScan {
    pub claimed: Vec<JValue>,
    pub prefix_open: Vec<JValue>,
}

/// 행에 싣는 칸(`id`·`title`, Python `fm.get(key) or ""`)의 글. 글이면 그 글, 거짓 값은 빈 글, 글이 아닌 참 값은 Python `str` 글이다
/// (Python 은 값 그대로 싣는다. 다른 동작 D18).
fn front_cell(fm: &Value, key: &str) -> String {
    match fm.get(key) {
        None => String::new(),
        Some(Value::Str(text)) => text.clone(),
        Some(other) if !other.truthy() => String::new(),
        Some(other) => py_str(other),
    }
}

/// 판정에 쓰는 칸(`claimed_by`)의 글(Python `fm.get(key) or ""`). 거짓 값은 빈 글, 글이 아닌 참 값은 엔진 오류(Python 은 다음
/// 판정에서 멈춘다).
fn front_text(fm: &Value, key: &str, path: &Path) -> Result<String, EngineError> {
    match fm.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::Str(text)) => Ok(text.clone()),
        Some(other) if !other.truthy() => Ok(String::new()),
        Some(other) => Err(EngineError::new(
            "TypeError",
            format!("티켓 {} 의 {key} 가 글이 아니다: {}", crate::paths::display(path), py_str(other)),
        )),
    }
}

/// `scan_task_tickets(home, user, task, prefix)` — 진행 중(open·claimed·blocked) 티켓 가운데 `claimed_by` 의 slot 토큰이 `task` 인
/// 것(user 를 주고 claim 에 user 가 있으면 같아야 한다)과, `prefix` 를 주면 그 접두의 open 티켓. 읽지 못하는 티켓은 경고 한 줄 뒤
/// 건너뛴다(R2-06 `load_ticket_soft`, 설계 G19). 상태 폴더마다 이름 순.
pub fn scan_task_tickets(home: &Home, out: &Out, user: Option<&str>, task: &str, prefix: Option<&str>) -> Result<TaskTicketScan, EngineError> {
    let mut scan = TaskTicketScan::default();
    for status in STATUS_DIRS {
        let dir = tickets_dir(home).join(status);
        let mut names = glob_names(&dir, "T-*.md")?;
        names.sort_by_key(|name| crate::ticket_store::name_order(Os::CURRENT, name));
        for name in names {
            let path = dir.join(&name);
            let Some((fm, _)) = load_ticket_soft(home, &path, out) else { continue };
            let stem = name.strip_suffix(".md").unwrap_or(&name).to_string();
            let tid = match front_cell(&fm, "id") {
                id if id.is_empty() => stem,
                id => id,
            };
            let row = JValue::Obj(vec![
                ("id".to_string(), JValue::Str(tid.clone())),
                ("title".to_string(), JValue::Str(front_cell(&fm, "title"))),
                ("status".to_string(), JValue::Str(status.to_string())),
            ]);
            let claimed_by = front_text(&fm, "claimed_by", &path)?;
            if !TERMINAL_STATUS_DIRS.contains(&status) && !claimed_by.is_empty() && slot_matches(&claimed_by, task) {
                let claim_user = claimed_by_user(&claimed_by);
                if user.is_none() || claim_user.is_none() || claim_user.as_deref() == user {
                    scan.claimed.push(row.clone());
                }
            }
            if prefix.is_some_and(|prefix| status == "open" && ticket_prefix(&tid).as_deref() == Some(prefix)) {
                scan.prefix_open.push(row);
            }
        }
    }
    Ok(scan)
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

    // ── scan_task_tickets(Python test_board_mine_view.py 8, test_board_ownership_and_disposition.py 1) ──

    fn put(home: &Home, status: &str, id: &str, title: &str, claimed_by: Option<&str>) {
        let mut pairs = vec![(Value::Str("id".into()), Value::Str(id.into())), (Value::Str("title".into()), Value::Str(title.into()))];
        if let Some(claimed_by) = claimed_by {
            pairs.push((Value::Str("claimed_by".into()), Value::Str(claimed_by.into())));
        }
        dump_ticket(&crate::paths::tickets_dir(home).join(status).join(format!("{id}-x.md")), &Value::Map(pairs), "").unwrap();
    }

    fn ids(rows: &[JValue]) -> Vec<String> {
        rows.iter().map(|row| row.get("id").and_then(JValue::as_str).unwrap().to_string()).collect()
    }

    fn scan_home() -> (TempDir, Home) {
        let d = TempDir::new();
        let home = make_home(&d);
        for status in STATUS_DIRS {
            std::fs::create_dir_all(crate::paths::tickets_dir(&home).join(status)).unwrap();
        }
        (d, home)
    }

    #[test]
    fn scan_task_tickets_claims_by_task_and_user() {
        let (_d, home) = scan_home();
        put(&home, "claimed", "T-0001", "mine", Some("alice@example.com/job"));
        put(&home, "blocked", "T-0002", "blocked mine", Some("alice@example.com/job"));
        put(&home, "claimed", "T-0003", "other user", Some("bob@example.com/job"));
        put(&home, "claimed", "T-0004", "slot only", Some("job"));
        put(&home, "done", "T-0005", "done", Some("alice@example.com/job"));
        put(&home, "discarded", "T-0006", "discarded", Some("alice@example.com/job"));
        put(&home, "claimed", "T-0007", "other task", Some("alice@example.com/else"));
        let scan = scan_task_tickets(&home, &quiet(), Some("alice@example.com"), "job", None).unwrap();
        assert_eq!(ids(&scan.claimed), ["T-0001", "T-0004", "T-0002"]);
        assert!(scan.prefix_open.is_empty());
        assert_eq!(scan.claimed[0].get("status"), Some(&JValue::Str("claimed".into())));
        let any_user = scan_task_tickets(&home, &quiet(), None, "job", None).unwrap();
        assert_eq!(ids(&any_user.claimed), ["T-0001", "T-0003", "T-0004", "T-0002"]);
        assert!(scan_task_tickets(&home, &quiet(), None, "none", None).unwrap().claimed.is_empty());
    }

    /// 리뷰 F-003: `title` 이 YAML 수나 참 값이어도 훑기가 멈추지 않고 Python `str` 글로 싣는다(Python 은 값 그대로, 다른 동작 D18).
    #[test]
    fn scan_task_tickets_non_string_title_is_text() {
        let (_d, home) = scan_home();
        let tickets = crate::paths::tickets_dir(&home);
        std::fs::create_dir_all(tickets.join("claimed")).unwrap();
        std::fs::write(tickets.join("claimed/T-0001-x.md"), "---\nid: T-0001\ntitle: 2026\nclaimed_by: alice/job\n---\n본문\n").unwrap();
        std::fs::write(tickets.join("open/T-0002-x.md"), "---\nid: T-0002\ntitle: true\n---\n본문\n").unwrap();
        let scan = scan_task_tickets(&home, &quiet(), None, "job", None).unwrap();
        assert_eq!(ids(&scan.claimed), ["T-0001"]);
        assert_eq!(scan.claimed[0].get("title"), Some(&JValue::Str("2026".into())));
        let open = scan_task_tickets(&home, &quiet(), None, "job", Some("T")).unwrap();
        assert!(open.prefix_open.is_empty());
    }

    /// prefix 의 open 티켓은 정보 표시뿐(claimed 와 따로), prefix 가 없으면 빈 목록. 읽지 못하는 티켓은 경고 뒤 건너뛴다(G19).
    #[test]
    fn scan_task_tickets_prefix_open_info_only() {
        let (_d, home) = scan_home();
        put(&home, "open", "T-PAY-001", "pay", None);
        put(&home, "claimed", "T-PAY-002", "claimed pay", Some("alice/mytask"));
        put(&home, "open", "T-ACC-001", "other prefix", None);
        std::fs::write(crate::paths::tickets_dir(&home).join("open/T-0010-broken.md"), "---\ntitle: \"x: \n---\n").unwrap();
        let scan = scan_task_tickets(&home, &quiet(), Some("alice"), "mytask", Some("PAY")).unwrap();
        assert_eq!(ids(&scan.prefix_open), ["T-PAY-001"]);
        assert_eq!(ids(&scan.claimed), ["T-PAY-002"]);
        assert!(scan_task_tickets(&home, &quiet(), Some("alice"), "mytask", None).unwrap().prefix_open.is_empty());
        let empty = scan_task_tickets(&home, &quiet(), Some("alice"), "none", None).unwrap();
        assert_eq!(empty, TaskTicketScan::default());
    }
}
