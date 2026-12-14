//! 설치 파일 쓰기 묶음의 Rust 쪽 구동기(R6-02, 두 판 대조). Python 쪽은 `tools/twoway/install_drive.py` 이고 같은 출력 규약이다.
//!
//! 사용: install_drive <설치 대상>
//!
//! `pm_import --into` 의 복사 차례를 실행 파일에 넣은 claude full 판 하나로 돈다: git 안전 집합 → 대상 뿌리 고정 →
//! `instance_owned_existing` → `plan_copy`(백업 뿌리 `.pm_import_backups/2026-12-10`) → 계획 줄·`[keep]` 줄·`[lacking] <경로> <판>`
//! 줄 → `apply_copy_plan` → `  copied <수>`. 계획 거절과 뿌리 고정 실패는 `오류: {글}` 과 종료 코드 1, 그 밖의 실패는
//! `[엔진 오류]` 줄과 종료 코드 1 이다. 그대로 두는 경로는 Python `Path` 차례(경로 성분 차례)로 찍는다.

use pm_core::exit::EngineError;
use pm_core::install_rules::{Weight, BACKUP_DIR_NAME};
use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::install_files::{apply_copy_plan, DestError, DestRoot};
use pm_infra::install_git::git_safe_relpaths;
use pm_infra::install_plan::{describe_kept, instance_owned_existing, owned_manifest_paths, plan_copy, tree_files, PlanOptions, SourceOverrides};
use pm_infra::out::{Encoding, Out, Sink};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const BACKUP_DATE: &str = "2026-12-10";
const TEMPLATE_DIR: &str = "claude_code";

enum Stop {
    Refused(String),
    Engine(EngineError),
}

impl From<EngineError> for Stop {
    fn from(error: EngineError) -> Self {
        Stop::Engine(error)
    }
}

impl From<DestError> for Stop {
    fn from(error: DestError) -> Self {
        Stop::Engine(error.into())
    }
}

fn refused_or_engine(error: DestError) -> Stop {
    match error {
        DestError::Refused(refusal) => Stop::Refused(refusal.message().to_string()),
        other => other.into(),
    }
}

fn shipped_error(error: impl std::fmt::Display) -> Stop {
    Stop::Engine(EngineError::new("ShippedError", error.to_string()))
}

/// Python `sorted(Path…)` 차례 — 경로 성분 목록의 차례.
fn path_order<'a>(items: impl IntoIterator<Item = &'a String>) -> Vec<&'a String> {
    let mut sorted: Vec<&String> = items.into_iter().collect();
    sorted.sort_by(|left, right| left.split('/').cmp(right.split('/')));
    sorted
}

fn run(dest: &Path, out: &Out, printed: &mut dyn Write) -> Result<(), Stop> {
    let env = Env::capture();
    let git = RealGit::new(&env)?;
    let git_safe = git_safe_relpaths(&git, dest)?;
    let root = DestRoot::pin(dest).map_err(|error| match error {
        DestError::Unsafe(text) => Stop::Refused(text),
        other => other.into(),
    })?;
    let trees = tree_files(&[TEMPLATE_DIR], Weight::Full).map_err(shipped_error)?;
    let owned = owned_manifest_paths(&[TEMPLATE_DIR]).map_err(shipped_error)?;
    let overrides = SourceOverrides::new();
    // 계획 거절(조상 충돌)은 Python 쪽의 `plan_copy` 거절과 같은 `오류: …` 줄이다(Rust 는 그대로 두는 파일을 볼 때 먼저 거절한다).
    let (kept, lacking) = instance_owned_existing(&root, &trees, &owned, None, &overrides, &BTreeSet::new()).map_err(refused_or_engine)?;
    let backup_root = format!("{BACKUP_DIR_NAME}/{BACKUP_DATE}");
    let options =
        PlanOptions { backup_root_rel: Some(&backup_root), git_safe: &git_safe, skip_existing: &kept, include: None, overrides: &overrides };
    let plan = plan_copy(&root, &trees, &options, out).map_err(refused_or_engine)?;
    let write = |printed: &mut dyn Write, line: String| writeln!(printed, "{line}").expect("표준 출력");
    for action in &plan {
        write(printed, action.describe(dest).map_err(|error| Stop::Engine(error.into()))?);
    }
    for rel in path_order(&kept) {
        write(printed, describe_kept(rel));
    }
    for rel in path_order(lacking.keys()) {
        write(printed, format!("  [lacking] {rel} {}", lacking[rel]));
    }
    printed.flush().expect("표준 출력");
    let copied = apply_copy_plan(&root, &plan)?;
    write(printed, format!("  copied {}", copied.len()));
    Ok(())
}

fn main() -> ExitCode {
    let dest = PathBuf::from(std::env::args_os().nth(1).expect("설치 대상"));
    let sink = |writer: Box<dyn Write>| Sink { writer, terminal: true, encoding: Encoding::Utf8 };
    let out = Out::new(sink(Box::new(std::io::sink())), sink(Box::new(std::io::stderr())));
    let mut stdout = std::io::stdout();
    let result = run(&dest, &out, &mut stdout);
    out.flush();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Stop::Refused(text)) => {
            eprintln!("오류: {text}");
            ExitCode::from(1)
        }
        Err(Stop::Engine(error)) => {
            for line in error.lines() {
                eprintln!("{line}");
            }
            ExitCode::from(1)
        }
    }
}
