//! 가짜 릴리즈 명령. 저장소의 릴리즈 명령, CI 명령, 전체 시험과 실제 환경 시험의 명령, `gh` 를 하나로 흉내 낸다. 네트워크와 git 을 쓰지 않는다.
//!
//!   fake_release <상태 폴더> <하는 일> [인자…]
//!
//! 부를 때마다 상태 폴더의 `calls` 에 한 줄(`<하는 일> <인자…>`)을 더한다. `ci` 는 인자 대신 `PM_CI_BRANCH` 를 적는다. 상태 폴더의 `<하는 일>.rc`(인자가
//! `--check` 로 끝나면 `check.rc`, `ci` 는 `ci-<브랜치의 / 를 _ 로 바꾼 것>.rc` 가 먼저)에 적은 값으로 끝난다. 없으면 0 이다. `hang` 이면 그 파일이 바뀔 때까지
//! 기다린다. 30초를 넘기면 9 로 끝난다. `ask` 면 번호를 묻고 표준 입력의 한 줄이 비었으면 7, 아니면 0 으로 끝난다.
//! - `prepare <판>`: 현재 폴더의 `VERSION` 을 판으로 쓴 뒤 끝난다.
//! - `publish <판> --check`: `published` 에 판이 있으면 0, 없으면 1. 공개할 글의 줄을 낸다.
//! - `publish <판>`: `published` 에 판을 더하고, 현재 폴더의 `VERSION` 을 `published-version` 으로 베낀다.

use std::io::Write;
use std::path::Path;
use std::process::exit;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(30);

fn append(path: &Path, line: &str) {
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    file.write_all(format!("{line}\n").as_bytes()).unwrap();
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|text| text.trim().to_string())
}

fn end_code(state: &Path, names: &[String]) -> Option<i32> {
    let path = names.iter().map(|name| state.join(format!("{name}.rc"))).find(|path| path.is_file())?;
    let started = Instant::now();
    while read(&path).as_deref() == Some("hang") {
        if started.elapsed() > LIMIT {
            exit(9);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if read(&path).as_deref() == Some("ask") {
        println!("일회용 번호:");
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer).unwrap();
        return Some(if answer.trim().is_empty() { 7 } else { 0 });
    }
    read(&path).map(|text| text.parse().unwrap())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let state = Path::new(&args[0]);
    let (action, rest) = (args[1].as_str(), &args[2..]);
    let checks = rest.last().map(String::as_str) == Some("--check");
    let branch = std::env::var("PM_CI_BRANCH").unwrap_or_default();
    let shown = if action == "ci" { vec![action.to_string(), branch.clone()] } else { args[1..].to_vec() };
    append(&state.join("calls"), &shown.join(" "));
    if action == "prepare" {
        std::fs::write("VERSION", format!("{}\n", rest[0])).unwrap();
    }
    let names = match action {
        "ci" => vec![format!("ci-{}", branch.replace('/', "_")), "ci".to_string()],
        "publish" if checks => vec!["check".to_string()],
        _ => vec![action.to_string()],
    };
    let code = end_code(state, &names);
    let published = read(&state.join("published")).unwrap_or_default();
    if checks {
        println!("공개할 글 notes.md (12자)");
        exit(code.unwrap_or(i32::from(!published.lines().any(|version| version == rest[0]))));
    }
    if action == "publish" && code.unwrap_or(0) == 0 {
        append(&state.join("published"), &rest[0]);
        std::fs::copy("VERSION", state.join("published-version")).unwrap();
    }
    exit(code.unwrap_or(0));
}
