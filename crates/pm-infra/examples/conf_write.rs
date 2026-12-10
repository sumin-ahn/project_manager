//! Rust 판 설정·등록부 쓰기를 홈 사본에 돌리고 결과를 글로 찍는다 (Python 쪽은 `tools/twoway/conf_write.py`, 형식이 같다).
//!
//! 사용: conf_write <홈 사본 뿌리>
//!
//! 차례: (1) local.conf init 병합, (2) 행 더하기(repo·prefix `twoway-w`, owner `twoway`), (3) 그 행 verify 칸 고치기, (4) 그 행
//! protected 칸 고치기(앞뒤 공백 있는 값), (5) 없는 저장소의 칸 고치기, (6) 등록된 저장소마다와 없는 저장소의 보호 목록·base·
//! verify, (7) 쓴 뒤 local.conf·areas.md 의 줄(줄 끝도 글로), (8) `.project_manager` 아래 파일 목록(`.git` 이라는 이름과 그 아래는 뺀다).
//! 오류는 `오류 <이름>: <글>` 한 줄이고 사본 경로는 `{홈}` 으로 바꾼다.

use pm_core::areas_rules::registered_repos;
use pm_core::exit::PmError;
use pm_core::home::Home;
use pm_infra::areas_store::{areas_append, areas_set_cell, repo_base, repo_protected, repo_verify, CellOutcome, NewAreaRow};
use pm_infra::conf_store::write_init_local_conf;
use pm_infra::paths::{areas_file, display, home_at};
use pm_infra::stores::areas_rows;
use pm_pycompat::pyfmt::py_splitlines;
use std::path::Path;

const NEW_REPO: &str = "twoway-w";
const ABSENT_REPO: &str = "twoway-absent";
const HOME_MARK: &str = "{홈}";
/// 파일 목록에서 빼는 이름(폴더든 포인터 파일이든 `.git` 아래는 보지 않는다).
const GIT_NAME: &str = ".git";

fn shown(home: &Home, text: &str) -> String {
    text.replace(&display(&home.root), HOME_MARK)
        .replace('\\', "\\\\")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

fn error_line(home: &Home, label: &str, error: PmError) {
    match error {
        PmError::Engine(error) => println!("{label}: 오류 {}: {}", error.kind, shown(home, &error.detail)),
        PmError::Reject(message) => println!("{label}: 오류 거절: {}", shown(home, &message)),
    }
}

fn unit_step(home: &Home, label: &str, result: Result<(), PmError>) {
    match result {
        Ok(()) => println!("{label}: 완료"),
        Err(error) => error_line(home, label, error),
    }
}

fn cell_step(home: &Home, label: &str, result: Result<CellOutcome, PmError>) {
    match result {
        Ok(Ok((old, new))) => println!("{label}: {}", shown(home, &format!("{old} -> {new}"))),
        Ok(Err(refused)) => println!("{label}: 오류 {}: {}", refused.type_name(), shown(home, &refused.to_string())),
        Err(error) => error_line(home, label, error),
    }
}

fn show_file(home: &Home, label: &str, path: &Path) {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            println!("{label}: (없음)");
            return;
        }
        Err(error) => panic!("{label} 읽기 실패: {error}"),
    };
    println!("{label}:");
    let text = String::from_utf8(bytes).expect("UTF-8 파일");
    for line in py_splitlines(&text, true) {
        println!("  {}", shown(home, line));
    }
}

fn collect_files(dir: &Path, prefix: &str, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type().unwrap();
        if name == GIT_NAME {
            continue;
        }
        if kind.is_dir() {
            collect_files(&entry.path(), &format!("{prefix}{name}/"), out);
        } else if std::fs::metadata(entry.path()).is_ok_and(|metadata| metadata.is_file()) {
            out.push(format!("{prefix}{name}"));
        }
    }
}

fn main() {
    let root = std::env::args().nth(1).expect("홈 사본 뿌리");
    let home = home_at(Path::new(&root), None, None).expect("홈");
    unit_step(&home, "init", write_init_local_conf(&home));
    let row = NewAreaRow { repo: NEW_REPO, prefix: NEW_REPO, git: "", owner: "twoway", base: "", protected: "", area_owner: "" };
    unit_step(&home, "행 더하기", areas_append(&home, &row));
    cell_step(&home, "verify", areas_set_cell(&home, NEW_REPO, "verify", "command: python3 -V"));
    cell_step(&home, "protected", areas_set_cell(&home, NEW_REPO, "protected", " main,release "));
    cell_step(&home, "없는 저장소", areas_set_cell(&home, ABSENT_REPO, "base", "x"));
    let repos: Vec<String> = match areas_rows(&home) {
        Ok(rows) => registered_repos(&rows).into_iter().collect(),
        Err(error) => {
            println!("저장소: 오류 {}: {}", error.kind, shown(&home, &error.detail));
            Vec::new()
        }
    };
    for repo in repos.iter().map(String::as_str).chain([ABSENT_REPO]) {
        let read = (|| Ok::<_, pm_core::exit::EngineError>((repo_protected(&home, repo)?, repo_base(&home, repo)?, repo_verify(&home, repo)?)))();
        match read {
            Ok((protected, base, verify)) => println!(
                "저장소 {}: protected={} base={} verify={}",
                shown(&home, repo),
                shown(&home, &protected.join(",")),
                shown(&home, base.as_deref().unwrap_or("None")),
                shown(&home, verify.as_deref().unwrap_or("None"))
            ),
            Err(error) => println!("저장소 {}: 오류 {}: {}", shown(&home, repo), error.kind, shown(&home, &error.detail)),
        }
    }
    show_file(&home, "local.conf", &home.local_conf);
    show_file(&home, "areas.md", &areas_file(&home).expect("areas 경로"));
    println!("파일:");
    let mut files = Vec::new();
    collect_files(&home.root.join(".project_manager"), "", &mut files);
    files.sort();
    for file in files {
        println!("  {}", shown(&home, &file));
    }
}
