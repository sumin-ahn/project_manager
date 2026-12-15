//! `board.md` 다시 쓰기 (Python `app/board_dashboard.refresh_board`·`_refresh_board_locked`).
//!
//! 훑기·그리기·쓰기가 한 board 잠금 구간 안이다(마지막으로 쓰는 쪽이 앞선 모든 쓰기 뒤의 티켓 상태를 훑는다). 그리기는
//! `pm_core::board_dashboard::render_board` 이고, 쓰기는 Python `write_text` 와 같은 일반 쓰기(열어 자르고 한 번에 씀)다.
//!
//! `status_snapshot`(R4-10)은 `pm config status --json --with-board` 의 board 절이다. 상태 폴더 다섯의 티켓 수, open 목록, lint
//! 판정, 회귀·라이브 시험 기록을 묶기만 한다(lint 판정이 있어도 실패하지 않는다). Python 판과 다른 점: 채택자 lint 훅은 돌리지 않고
//! 훅 파일마다 `lint-hook-removed` 한 건(D13), 깨진 기록 파일은 null 이 아니라 엔진 오류(D14).

use crate::clock::{now_utc, Clock};
use crate::ctx::Ctx;
use crate::fnmatch::glob_names;
use crate::fs::FsError;
use crate::out::Out;
use crate::paths::{tickets_dir, wiki_dir};
use crate::ticket_store::{load_ticket_soft, name_order};
use pm_core::board_dashboard::{file_ticket_id, render_board, DashRow};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::ticket_rules::STATUS_DIRS;
use pm_pycompat::pyjson::JValue;
use pm_pycompat::pyyaml::Value;

/// 대시보드 파일 이름(위키 폴더 아래).
pub const BOARD_FILE_NAME: &str = "board.md";
/// 훑는 티켓 파일 이름 꼴.
const TICKET_GLOB: &str = "T-*.md";

/// `refresh_board(home)` — board 잠금을 잡고 다시 쓴다. 잠금을 쥔 채로 부르지 않는다(재진입 금지).
pub fn refresh_board(home: &Home, clock: &dyn Clock, out: &Out) -> Result<(), PmError> {
    crate::fs::board_lock(home, || Ok(refresh_board_locked(home, clock, out)?))
}

/// `_refresh_board_locked(home)` — board 잠금 보유 전제. 손상 티켓은 경고 한 줄 뒤 건너뛴다.
pub fn refresh_board_locked(home: &Home, clock: &dyn Clock, out: &Out) -> Result<(), EngineError> {
    let mut sections: Vec<(&str, Vec<DashRow>)> = Vec::new();
    for status in STATUS_DIRS {
        let dir = tickets_dir(home).join(status);
        let mut names = glob_names(&dir, TICKET_GLOB)?;
        names.sort_by_key(|name| name_order(Os::CURRENT, name));
        let mut rows = Vec::new();
        for name in names {
            let Some((fm, _)) = load_ticket_soft(home, &dir.join(&name), out) else { continue };
            rows.push(DashRow { fm, file_id: file_ticket_id(&name) });
        }
        sections.push((status, rows));
    }
    let text = render_board(&now_utc(clock), &sections).map_err(|error| EngineError::new(error.kind, error.text))?;
    let path = wiki_dir(home).join(BOARD_FILE_NAME);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| FsError::io(error, parent))?;
    }
    std::fs::write(&path, text.as_bytes()).map_err(|error| FsError::io(error, &path))?;
    Ok(())
}

/// 머리말 값을 Python `json.dumps` 가 쓰는 JSON 값으로. 날짜·시각은 `TypeError`(JSON 으로 쓰지 못함)다.
fn json_of(value: &Value) -> Result<JValue, EngineError> {
    let not_serializable = |name: &str| EngineError::new("TypeError", format!("Object of type {name} is not JSON serializable"));
    Ok(match value {
        Value::Null => JValue::Null,
        Value::Bool(flag) => JValue::Bool(*flag),
        Value::Int(number) => JValue::Int(i128::from(*number)),
        Value::Float(number) => JValue::Float(*number),
        Value::Str(text) => JValue::Str(text.clone()),
        Value::Date { .. } => return Err(not_serializable("date")),
        Value::DateTime(_) => return Err(not_serializable("datetime")),
        Value::Seq(items) => JValue::Arr(items.iter().map(json_of).collect::<Result<_, _>>()?),
        Value::Map(pairs) => {
            let mut object = Vec::new();
            for (key, item) in pairs {
                let key = match key {
                    Value::Str(text) => text.clone(),
                    Value::Int(number) => number.to_string(),
                    Value::Bool(flag) => (if *flag { "true" } else { "false" }).to_string(),
                    Value::Null => "null".to_string(),
                    other => return Err(EngineError::new("TypeError", format!("keys must be str, int, float, bool or None, not {}", other.type_name()))),
                };
                object.push((key, json_of(item)?));
            }
            JValue::Obj(object)
        }
    })
}

fn field(fm: &Value, key: &str) -> Result<JValue, EngineError> {
    fm.get(key).map_or(Ok(JValue::Null), json_of)
}

/// `status_snapshot(home)` — `status --json --with-board` 의 board 절(counts·open·lint·regression·live_test). 손상 티켓은 경고
/// 한 줄 뒤 건너뛴다.
pub fn status_snapshot(ctx: &Ctx) -> Result<JValue, PmError> {
    let home = &ctx.home;
    let mut counts: Vec<(String, JValue)> = Vec::new();
    let mut open_rows: Vec<(String, JValue)> = Vec::new();
    for status in STATUS_DIRS {
        let dir = tickets_dir(home).join(status);
        let mut names = glob_names(&dir, TICKET_GLOB)?;
        names.sort_by_key(|name| name_order(Os::CURRENT, name));
        let mut count = 0i128;
        for name in names {
            let Some((fm, _)) = load_ticket_soft(home, &dir.join(&name), ctx.out) else { continue };
            count += 1;
            if status == "open" {
                let id = field(&fm, "id")?;
                let key = match &id {
                    JValue::Str(text) => text.clone(),
                    JValue::Null => String::new(),
                    other => pm_pycompat::pyjson::py_str_value(Some(other)),
                };
                let row = JValue::Obj(vec![("id".into(), id), ("title".into(), field(&fm, "title")?), ("claimed_by".into(), field(&fm, "claimed_by")?)]);
                open_rows.push((key, row));
            }
        }
        counts.push((status.to_string(), JValue::Int(count)));
    }
    open_rows.sort_by(|a, b| a.0.cmp(&b.0));
    let lint_ctx = crate::ticket_lint::LintCtx::new(home, ctx.env, ctx.out, ctx.git);
    let mut findings = crate::ticket_lint::lint_tickets(&lint_ctx)?;
    findings.extend(crate::ticket_lint::removed_lint_hook_findings(home)?);
    let lint = findings
        .into_iter()
        .map(|finding| JValue::Obj(vec![("kind".into(), JValue::Str(finding.kind)), ("message".into(), JValue::Str(format!("{}: {}", finding.label, finding.detail)))]))
        .collect();
    let (regression, _) = crate::regression_store::resolve_regression_flag(home, ctx.git, &home.root)?;
    let (live_test, _) = crate::regression_store::resolve_live_test_flag(home, ctx.git, &home.root)?;
    let document = |path: &std::path::Path| -> Result<JValue, EngineError> { Ok(crate::regression_store::sidecar_document(path)?.unwrap_or(JValue::Null)) };
    Ok(JValue::Obj(vec![
        ("counts".into(), JValue::Obj(counts)),
        ("open".into(), JValue::Arr(open_rows.into_iter().map(|(_, row)| row).collect())),
        ("lint".into(), JValue::Arr(lint)),
        ("regression".into(), document(&regression)?),
        ("live_test".into(), document(&live_test)?),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::{captured, hermetic_env};
    use pm_pycompat::pyjson::{dumps, JsonLayout};

    /// 시험 폴더 밖으로 git 이 올라가지 않는 환경(`hermetic_env` 의 천장을 시험 폴더의 부모로 둔다. 슬롯 안 `target/` 의 시험 폴더에서
    /// 저장소를 찾아 올라가면 슬롯 저장소의 설정을 읽는다).
    fn sealed_env(root: &std::path::Path) -> crate::env::Env {
        let ceiling = root.parent().unwrap().as_os_str().to_os_string();
        crate::env::Env::from_pairs(hermetic_env(root).iter().map(|(name, value)| {
            let value = if name == "GIT_CEILING_DIRECTORIES" { ceiling.clone() } else { value.to_os_string() };
            (name.to_os_string(), value)
        }))
    }

    fn snapshot(root: &std::path::Path) -> (Result<JValue, PmError>, String) {
        let env = sealed_env(root);
        let git = crate::git::RealGit::new(&env).unwrap();
        let (out, err) = captured();
        let ctx = Ctx { home: crate::paths::home_at(root, None, None).unwrap(), cwd: root, env: &env, git: &git, out: &out, clock: &crate::clock::SystemClock };
        let result = status_snapshot(&ctx);
        (result, err.text())
    }

    /// 판 고정 — 판에 실은 lint 의 어댑터 어긋남이 판 고정을 읽는다(R6-07). 출하 파일이 판 고정 커밋으로 맞춰진 꼴.
    fn synced_pin(root: &std::path::Path) {
        std::fs::create_dir_all(root.join(".project_manager")).unwrap();
        std::fs::write(root.join(".project_manager/engine.pin"), "version=v2.0.0\ncommit=0123456789abcdef0123456789abcdef01234567\nrelease=\nshipped=0123456789abcdef0123456789abcdef01234567\n").unwrap();
    }

    fn ticket(root: &std::path::Path, status: &str, id: &str, extra: &str) {
        let dir = root.join(".project_manager/board/tickets").join(status);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{id}-t.md")), format!("---\nid: {id}\ntitle: 제목 {id}\nstatus: {status}\n{extra}---\n# {id}\n\n## 목표\nx\n")).unwrap();
    }

    /// `test_status_snapshot_counts_open_rows_and_check_records` — 상태 폴더 다섯만 세고(.drafts 밖), open 행은 id 차례, 기록 파일이
    /// 없으면 null, 있으면 그 객체.
    #[test]
    fn counts_open_rows_and_check_records() {
        let dir = crate::tempdir::TempDir::new();
        let root = crate::paths::resolve_lenient(dir.path()).unwrap();
        synced_pin(&root);
        ticket(&root, "open", "T-0002", "");
        ticket(&root, "open", "T-0001", "claimed_by: null\n");
        ticket(&root, "claimed", "T-0003", "claimed_by: s1\n");
        ticket(&root, "done", "T-0004", "");
        ticket(&root, ".drafts", "T-0005", "");
        std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
        let (document, _) = snapshot(&root);
        let document = document.unwrap();
        assert_eq!(dumps(document.get("counts").unwrap(), JsonLayout::OneLine), r#"{"open": 2, "claimed": 1, "blocked": 0, "done": 1, "discarded": 0}"#);
        assert_eq!(
            dumps(document.get("open").unwrap(), JsonLayout::OneLine),
            r#"[{"id": "T-0001", "title": "제목 T-0001", "claimed_by": null}, {"id": "T-0002", "title": "제목 T-0002", "claimed_by": null}]"#
        );
        assert_eq!((document.get("regression"), document.get("live_test")), (Some(&JValue::Null), Some(&JValue::Null)));
        std::fs::write(root.join(".project_manager/.local/regression.json"), "{\"verdict\": \"pass\"}").unwrap();
        std::fs::write(root.join(".project_manager/.local/live-test.json"), "{\"verdict\": \"pass\"}").unwrap();
        let (document, _) = snapshot(&root);
        let document = document.unwrap();
        assert_eq!(dumps(document.get("live_test").unwrap(), JsonLayout::OneLine), r#"{"verdict": "pass"}"#);
        assert_eq!(dumps(document.get("regression").unwrap(), JsonLayout::OneLine), r#"{"verdict": "pass"}"#);
        std::fs::write(root.join(".project_manager/.local/live-test.json"), "{broken").unwrap();
        let (broken, _) = snapshot(&root);
        assert!(matches!(broken, Err(PmError::Engine(ref error)) if error.kind == "JSONDecodeError"), "D14: {broken:?}");
        let keys: Vec<&str> = match &document { JValue::Obj(pairs) => pairs.iter().map(|(key, _)| key.as_str()).collect(), _ => unreachable!() };
        assert_eq!(keys, ["counts", "open", "lint", "regression", "live_test"]);
    }

    /// `test_status_snapshot_carries_lint_findings_without_failing` — 머리말이 빈 티켓은 `title` null 과 lint 판정을 싣고 실패하지
    /// 않는다. 손상 티켓은 경고 뒤 건너뛴다. 날짜 값은 JSON 으로 쓰지 못해 엔진 오류다.
    #[test]
    fn carries_lint_findings_without_failing() {
        let dir = crate::tempdir::TempDir::new();
        let root = crate::paths::resolve_lenient(dir.path()).unwrap();
        synced_pin(&root);
        ticket(&root, "open", "T-0001", "");
        let open = root.join(".project_manager/board/tickets/open");
        std::fs::write(open.join("T-0099-broken.md"), "---\nid: T-0099\n---\nno title\n").unwrap();
        std::fs::write(open.join("T-0098-bad.md"), "---\nid: [\n---\n").unwrap();
        let (document, err) = snapshot(&root);
        let document = document.unwrap();
        assert!(err.contains("T-0098-bad.md"), "{err}");
        assert_eq!(dumps(&document.get("open").unwrap().clone(), JsonLayout::OneLine).matches("\"title\": null").count(), 1);
        let lint = dumps(document.get("lint").unwrap(), JsonLayout::OneLine);
        assert!(lint.contains(r#"{"kind": "thin", "message": "T-0099: missing standard section: ## 목표"}"#), "{lint}");
        ticket(&root, "open", "T-0097", "");
        std::fs::write(open.join("T-0097-t.md"), "---\nid: T-0097\ntitle: 2026-12-10\n---\n").unwrap();
        let (error, _) = snapshot(&root);
        assert!(matches!(error, Err(PmError::Engine(ref error)) if error.kind == "TypeError"), "{error:?}");
    }
}
