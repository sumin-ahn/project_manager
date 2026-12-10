//! Rust 판 기록 다시 쓰기 (Python 쪽은 `tools/twoway/record_rewrite.py`, 하는 일과 출력이 같다).
//!
//! 사용: record_rewrite <홈 뿌리> [task 이름…]
//!
//! 대여 기록 잠금 안에서 `write_leases(read_leases)` 뒤 `write_tasks(read_tasks)`, 이름마다 할 일 잠금 안에서
//! `write_todo_doc(read_todo_doc)` 을 한다. 한 일마다 `leases: ok` 처럼 한 줄을 찍고, 실패하면 그 줄에 `오류` 를 찍은 뒤 다음 일로 간다.

use pm_core::exit::{EngineError, PmError};
use pm_infra::paths::home_at;
use pm_infra::pool_store::{read_leases, read_tasks, with_lease_lock, write_leases, write_tasks};
use pm_infra::task_store::{read_todo_doc, with_task_todo_lock, write_todo_doc};
use std::path::PathBuf;

/// 한 일의 결과 줄. 오류 여부만 비교한다(오류 글은 두 판이 다르다).
fn step(label: &str, result: Result<(), PmError>) {
    println!("{label}: {}", if result.is_ok() { "ok" } else { "오류" });
}

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().expect("홈 뿌리"));
    let home = home_at(&root, None, None).expect("홈");
    step(
        "leases·tasks",
        with_lease_lock(&home, || {
            write_leases(&home, &read_leases(&home).map_err(EngineError::from)?)?;
            Ok(write_tasks(&home, &read_tasks(&home).map_err(EngineError::from)?)?)
        }),
    );
    for name in args {
        step(
            &format!("todo {name}"),
            with_task_todo_lock(&home, &name, || Ok(write_todo_doc(&home, &name, &read_todo_doc(&home, &name)?)?)),
        );
    }
}
