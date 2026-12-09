//! Rust 판 대여 기록 읽기 결과를 글로 찍는다 (Python 쪽은 `tools/twoway/lease_read.py`, 형식이 같다).
//!
//! 사용: lease_read <홈 뿌리>
//!
//! 찍는 것: 대여 기록 경로, 행 수(없으면 `없음`), leased_sessions, session_name, user_name, identity_tag, 행마다 slot 이 글이면
//! `<slot>/x` 의 normalize_repo_path 결과(값과 repo, 또는 오류 이름과 글). 한 줄 안의 역슬래시·줄바꿈·탭은 `\\`·`\n`·`\t` 로 적는다.

use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::lease_store::{identity_tag, leased_sessions, load_lease_rows, session_name, user_name};
use pm_infra::paths::{display, home_at, leases_file};
use pm_infra::repo_coordinates::{normalize_repo_path, RepoCoordError, RepoPath};
use pm_pycompat::pyfmt::py_repr_str;
use pm_pycompat::pyjson::JValue;
use std::path::PathBuf;

fn shown(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\n', "\\n").replace('\t', "\\t")
}

/// Python `repr(str | None)`.
fn optional(value: Option<String>) -> String {
    value.map_or("None".to_string(), |value| py_repr_str(&value))
}

/// 한 줄 — 성공이면 값의 repr, 실패면 `오류 <이름>: <글>`.
fn line(label: &str, result: Result<String, (String, String)>) {
    match result {
        Ok(text) => println!("  {label}: {}", shown(&text)),
        Err((kind, detail)) => println!("  {label}: 오류 {kind}: {}", shown(&detail)),
    }
}

fn main() {
    let root = PathBuf::from(std::env::args().nth(1).expect("홈 뿌리"));
    let env = Env::capture();
    let git = RealGit::new(&env).expect("git 실행기");
    let home = home_at(&root, None, None).expect("홈");
    let path = leases_file(&home);
    println!("대여 기록: {}", shown(&display(&path)));
    let rows = match load_lease_rows(&path) {
        Ok(rows) => {
            println!("  행 수: {}", rows.as_ref().map_or("없음".to_string(), |rows| rows.len().to_string()));
            rows.unwrap_or_default()
        }
        Err(error) => {
            println!("  행 수: 오류 {}: {}", error.type_name(), shown(&error.to_string()));
            Vec::new()
        }
    };
    line(
        "leased_sessions",
        leased_sessions(&path)
            .map(|sessions| format!("[{}]", sessions.iter().map(|s| py_repr_str(s)).collect::<Vec<_>>().join(", ")))
            .map_err(|error| (error.type_name().to_string(), error.to_string())),
    );
    line("session_name", session_name(&home, &env, None).map(optional).map_err(|e| (e.kind, e.detail)));
    line("user_name", user_name(&home, &git, None).map(optional).map_err(|e| (e.kind, e.detail)));
    line("identity_tag", identity_tag(&home, &env, &git, None, None).map(optional).map_err(|e| (e.kind, e.detail)));
    for row in rows {
        let Some(JValue::Str(slot)) = row.get("slot") else { continue };
        let result = match normalize_repo_path(&format!("{slot}/x"), &home.root) {
            Ok(RepoPath::Slot { relative, repo, .. }) => Ok(format!("({}, {})", py_repr_str(&relative), py_repr_str(&repo))),
            Ok(RepoPath::Plain(text)) => Ok(format!("({}, None)", py_repr_str(&text))),
            Err(RepoCoordError::Coordinate(text)) => Err(("RepoCoordinateError".to_string(), text)),
            Err(RepoCoordError::Engine(error)) => Err((error.kind, error.detail)),
        };
        line(&format!("좌표 {}/x", shown(slot)), result);
    }
}
