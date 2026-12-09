//! Rust 판 설정·등록부 읽기 결과를 글로 찍는다 (Python 쪽은 `tools/twoway/conf_read.py`, 형식이 같다).
//!
//! 사용: conf_read <홈 뿌리>

use pm_core::areas_rules::{registered_repos, row_for_prefix, row_get};
use pm_infra::paths::{areas_file, display, home_at};
use pm_infra::stores::{areas_rows, local_config};
use std::path::Path;

const ABSENT_PREFIX: &str = "(없는 prefix)";

fn shown(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\n', "\\n").replace('\t', "\\t")
}

fn row_text(row: &[(String, String)]) -> String {
    row.iter().map(|(k, v)| format!("{}={}", shown(k), shown(v))).collect::<Vec<_>>().join(" | ")
}

fn main() {
    let root = std::env::args().nth(1).expect("홈 뿌리");
    let home = home_at(Path::new(&root), None, None).expect("홈");
    println!("local.conf: {}", shown(&display(&home.local_conf)));
    match local_config(&home) {
        Err(error) => println!("  오류 {}: {}", error.type_name(), shown(&error.to_string())),
        Ok(values) => {
            for (key, value) in values {
                println!("  {}={}", shown(&key), shown(&value));
            }
        }
    }
    println!("areas.md: {}", shown(&display(&areas_file(&home).expect("areas 경로"))));
    match areas_rows(&home) {
        Err(error) => println!("  오류 {}: {}", error.kind, shown(&error.detail)),
        Ok(rows) => {
            for (number, row) in rows.iter().enumerate() {
                println!("  행 {}: {}", number + 1, row_text(row));
            }
            let repos: Vec<String> = registered_repos(&rows).iter().map(|r| shown(r)).collect();
            println!("  등록 저장소: {}", repos.join(", "));
            let mut prefixes: Vec<&str> = Vec::new();
            for row in &rows {
                if let Some(prefix) = row_get(row, "prefix") {
                    if !prefixes.contains(&prefix) {
                        prefixes.push(prefix);
                    }
                }
            }
            prefixes.push(ABSENT_PREFIX);
            for prefix in prefixes {
                match row_for_prefix(&rows, prefix) {
                    None => println!("  prefix {}: 없음", shown(prefix)),
                    Some(row) => println!("  prefix {}: {}", shown(prefix), row_text(row)),
                }
            }
        }
    }
}
