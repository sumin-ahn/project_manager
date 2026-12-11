//! Rust 판 `py_glob::rglob` 의 결과를 한 줄에 하나씩 찍는다 (두 판 대조 `rglob` 순서 사례, Python 쪽은 `Path.rglob`).
//!
//! 사용: rglob_order <폴더> <접미(예: .md)>
//!
//! 줄마다 폴더 기준 상대 경로(구분자 `/`)를 찍는다. 엔진 오류는 `[엔진 오류]` 줄과 종료 코드 1 이다.

use pm_core::platform::Os;
use pm_infra::py_glob::rglob;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, suffix] = args.as_slice() else {
        eprintln!("사용: rglob_order <폴더> <접미>");
        return ExitCode::from(2);
    };
    let dir = PathBuf::from(dir);
    match rglob(&dir, suffix, Os::CURRENT) {
        Ok(hits) => {
            let mut out = std::io::stdout().lock();
            for hit in hits {
                let rel = hit.path.strip_prefix(&dir).expect("찾은 경로는 폴더 아래다");
                writeln!(out, "{}", rel.to_string_lossy().replace('\\', "/")).expect("표준 출력 쓰기");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("[엔진 오류] {}: {}", error.kind, error.detail);
            ExitCode::FAILURE
        }
    }
}
