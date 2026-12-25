//! 가짜 `gh`, `pm`, `curl`. 자기 파일의 이름으로 무엇인지 안다. 시험이 `rustc` 로 한 번 컴파일한다.
//!
//! `FAKE_STATE` 폴더의 `<이름>.calls` 에 인자를 한 줄로 더하고, `<이름>.out` 을 표준 출력으로(`curl` 은 `--output` 의 파일로), `<이름>.err` 를 표준 오류로 낸 뒤
//! `<이름>-<첫 인자>.rc`, 없으면 `<이름>.rc` 의 값으로 끝난다. 없으면 0 이다.

use std::io::Write;
use std::path::PathBuf;

fn main() {
    let state = PathBuf::from(std::env::var_os("FAKE_STATE").unwrap());
    let own = PathBuf::from(std::env::args_os().next().unwrap());
    let name = own.file_stem().unwrap().to_string_lossy().to_lowercase();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut calls = std::fs::OpenOptions::new().create(true).append(true).open(state.join(format!("{name}.calls"))).unwrap();
    calls.write_all(format!("{}\n", args.join(" ")).as_bytes()).unwrap();
    let read = |kind: &str| std::fs::read_to_string(state.join(format!("{name}.{kind}"))).unwrap_or_default();
    let first = std::fs::read_to_string(state.join(format!("{name}-{}.rc", args.first().cloned().unwrap_or_default())));
    let code: i32 = first.unwrap_or_else(|_| read("rc")).trim().parse().unwrap_or(0);
    match args.iter().position(|arg| arg == "--output") {
        Some(at) if code == 0 => std::fs::write(&args[at + 1], read("out")).unwrap(),
        Some(_) => {}
        None => print!("{}", read("out")),
    }
    eprintln!("{}", read("err"));
    std::process::exit(code);
}
