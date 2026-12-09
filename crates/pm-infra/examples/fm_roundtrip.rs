//! 머리말 왕복 확인 — `<board 폴더>` 의 `.md` 를 모두 읽어 머리말이 있는 파일을 `<출력 폴더>` 의 같은 자리에
//! 복사한 뒤 `dump_ticket` 으로 다시 쓰고, 원본 바이트와 같은지 센다. 원본은 건드리지 않는다.
//!
//! 사용: cargo run --example fm_roundtrip -- <board 폴더> <출력 폴더>

use pm_pycompat::pyyaml::Value;
use pm_infra::ticket_store::{dump_ticket, load_ticket};
use std::path::{Path, PathBuf};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if e.file_name() == ".git" {
            continue;
        }
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().is_some_and(|x| x == "md") {
            out.push(p);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // 원자 쓰기는 절대 경로만 받는다 — 손으로 상대 경로를 줘도 돌게 출력 폴더를 절대 경로로 바꾼다.
    let (src, dst) = (PathBuf::from(&args[0]), std::path::absolute(&args[1]).expect("출력 폴더의 절대 경로"));
    let mut files = Vec::new();
    walk(&src, &mut files);
    files.sort();
    let (mut with_fm, mut same, mut skipped) = (0, 0, 0);
    let mut diffs = Vec::new();
    for path in &files {
        let rel = path.strip_prefix(&src).unwrap();
        let Ok((fm, body)) = load_ticket(path) else {
            skipped += 1;
            continue;
        };
        if !matches!(fm, Value::Map(_)) {
            skipped += 1;
            continue;
        }
        with_fm += 1;
        let target = dst.join(rel);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::copy(path, &target).unwrap();
        dump_ticket(&target, &fm, &body).unwrap();
        if std::fs::read(&target).unwrap() == std::fs::read(path).unwrap() {
            same += 1;
        } else {
            diffs.push(rel.to_string_lossy().into_owned());
        }
    }
    println!("md {} 머리말없음·읽기실패 {skipped} 머리말 {with_fm} 원본과같음 {same} 다름 {}", files.len(), diffs.len());
    for d in diffs {
        println!("DIFF {d}");
    }
}
