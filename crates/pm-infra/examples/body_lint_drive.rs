//! Rust 판 본문 검사(승격 통과 조건)를 티켓마다 돌려 글로 찍는다 (Python 쪽은 `tools/twoway/body_lint_drive.py`, 형식이 같다).
//!
//! 사용: body_lint_drive <홈 뿌리>  (표준 입력: 줄마다 `<티켓 ID>\t<티켓 파일 경로>`)
//!
//! 찍는 것: 티켓마다 `body_lint_issues(strict_sections, 머리말의 design·touches, content_facts)` 의 issue 한 줄씩 `<ID>\t<종류>\t<글>`.
//! 티켓을 읽지 못하면 `<ID>\t읽기 오류 <예외 이름>`, 머리말이 매핑이 아니면 `<ID>\t머리말이 매핑이 아님`, 검사가 엔진 오류로 끝나면 `<ID>\t오류 <종류>: <글>`.
//! 대여 기록은 명령처럼 처음 한 번 읽는다.

use pm_infra::body_lint::{body_lint_issues, FactSources, LintOptions};
use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::lease_store::read_lease_rows_once;
use pm_infra::out::Out;
use pm_infra::paths::home_at;
use pm_infra::ticket_store::load_ticket;
use pm_pycompat::pyyaml::Value;
use std::io::Read;
use std::path::{Path, PathBuf};

fn shown(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\n', "\\n").replace('\t', "\\t")
}

fn main() {
    let root = PathBuf::from(std::env::args().nth(1).expect("홈 뿌리"));
    let env = Env::capture();
    let git = RealGit::new(&env).expect("git 실행기");
    let home = home_at(&root, None, None).expect("홈");
    let leases = read_lease_rows_once(&home).expect("대여 기록");
    let out = Out::console(&env).expect("콘솔");
    let sources = FactSources { git: &git, home: &home, leases: &leases, out: &out };
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).expect("표준 입력");
    for raw in input.lines() {
        let (tid, path) = raw.split_once('\t').expect("<ID>\\t<경로>");
        let (fm, body) = match load_ticket(Path::new(path)) {
            Ok(loaded) => loaded,
            Err(error) => {
                println!("{tid}\t읽기 오류 {}", error.type_name());
                continue;
            }
        };
        if !matches!(fm, Value::Map(_)) {
            // 머리말이 매핑이 아닌 티켓은 명령 사례의 이름 붙은 규칙 `머리말이 매핑이 아님` 이 맡는다.
            println!("{tid}\t머리말이 매핑이 아님");
            continue;
        }
        let options = LintOptions { strict_sections: true, design: fm.get("design"), touches: fm.get("touches"), content_facts: true };
        match body_lint_issues(&sources, tid, &body, &options) {
            Ok(issues) => {
                for issue in issues {
                    println!("{}\t{}\t{}", shown(&issue.tid), issue.kind, shown(&issue.detail));
                }
            }
            Err(error) => println!("{tid}\t오류 {}: {}", error.kind, shown(&error.detail)),
        }
    }
}
