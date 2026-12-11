//! Rust 판 문서 검사 함수 넷의 결과를 글로 찍는다 (Python 쪽은 `tools/twoway/doc_freshness.py`, 형식이 같다).
//!
//! 사용: doc_freshness <홈 뿌리> <수 파일>
//!
//! `lint_domain`, `lint_architecture_freshness`, `lint_status_freshness`, `lint_domain_freshness` 를 이 차례로 부르고 함수마다
//! `## <이름>` 머리 줄 아래 finding 마다 JSON 한 줄(`[라벨, 종류, 글]`)을 찍는다. 엔진 오류는 `[엔진 오류]` 줄과 종료 코드 1
//! 이다. git 호출 수와 걸린 시간(초)은 수 파일에 `calls <수>` 와 `seconds <초>` 두 줄로 적는다.

use pm_core::exit::{EngineError, PmError};
use pm_infra::doc_lint::{lint_domain, lint_domain_freshness};
use pm_infra::env::Env;
use pm_core::lint_report::LintFinding;
use pm_infra::freshness_lint::{lint_architecture_freshness, lint_status_freshness, DocCtx};
use pm_infra::git::{GitError, GitOutput, GitRunner, RealGit};
use pm_infra::out::Out;
use pm_infra::paths::home_at;
use pm_pycompat::pyjson::dumps_str;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// 실제 git 을 부르며 수와 시간을 센다.
struct CountingGit<'a> {
    inner: RealGit<'a>,
    calls: Cell<u64>,
    elapsed: Cell<Duration>,
}

impl GitRunner for CountingGit<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        self.calls.set(self.calls.get() + 1);
        let started = Instant::now();
        let result = self.inner.run(cwd, args, env_add, timeout);
        self.elapsed.set(self.elapsed.get() + started.elapsed());
        result
    }
}

type Check = fn(&DocCtx) -> Result<Vec<LintFinding>, EngineError>;

fn run(root: &Path, git: &CountingGit, env: &Env, out: &Out) -> Result<(), PmError> {
    let home = home_at(root, None, None)?;
    let ctx = DocCtx::new(&home, env, out, git);
    let checks: [(&str, Check); 4] = [
        ("lint_domain", lint_domain),
        ("lint_architecture_freshness", lint_architecture_freshness),
        ("lint_status_freshness", lint_status_freshness),
        ("lint_domain_freshness", lint_domain_freshness),
    ];
    for (name, check) in checks {
        out.line(&format!("## {name}"));
        for finding in check(&ctx)? {
            out.line(&format!("[{}, {}, {}]", dumps_str(&finding.label), dumps_str(&finding.kind), dumps_str(&finding.detail)));
        }
    }
    Ok(())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().expect("홈 뿌리"));
    let counts = PathBuf::from(args.next().expect("수 파일"));
    let env = Env::capture();
    let out = Out::console(&env).expect("출력기");
    let git = CountingGit { inner: RealGit::new(&env).expect("git 찾기"), calls: Cell::new(0), elapsed: Cell::new(Duration::ZERO) };
    let code = match run(&root, &git, &env, &out) {
        Ok(()) => 0,
        Err(PmError::Engine(error)) => {
            out.flush();
            for line in error.lines() {
                out.err_line(&line);
            }
            1
        }
        Err(PmError::Reject(message)) => {
            out.err_line(&message);
            1
        }
    };
    std::fs::write(&counts, format!("calls {}\nseconds {:.3}\n", git.calls.get(), git.elapsed.get().as_secs_f64()))
        .expect("수 파일 쓰기");
    out.finish().expect("출력 마무리");
    std::process::exit(code);
}
