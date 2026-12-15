//! Rust 판 추가 리뷰어 바탕(R4-07)을 한 번 돌려 결과를 JSON 한 줄로 찍는다 (Python 쪽은 `tools/twoway/reviewer_drive.py`, 형식이 같다).
//!
//! 사용:
//! - `reviewer_drive diff <저장소> <base> <경로…>` — `extract_diff` 한 번(글은 sha 앞 16자·길이·U+FFFD·CR 유무, 지문, 단계, 대상, 경로, 읽기 명령).
//! - `reviewer_drive scope <PM 홈> <엔진 저장소> <base> <티켓 0|1> <경로…>` — `resolve_diff_root` 와 `normalize_review_paths`.
//! - `reviewer_drive run <PM 홈> <작업 폴더> <하네스> <벽시계> <무진행|-> <before|none>` — `run_review` 한 번. `before` 면 처리기를 건 뒤
//!   자기에게 SIGINT 를 보내 띄우기 앞 Ctrl+C 를 만든다.
//!
//! 환경은 이 프로세스 환경 그대로다(PATH 의 가짜 하네스, 시간 노브). 제품 실행기(`RealLaunchers`)로 띄우고 Ctrl+C 처리기를 건다. 오류는
//! `{"raised": [종류, 글]}`, 거절은 `{"refused": 글}` 이다. 정규화는 대조 쪽(`reviewer_drive.py`) 한 곳에서 한다.

use pm_core::reviewer_budget::target_rev_fingerprint;
use pm_core::sha256::sha256_hex;
use pm_infra::clock::SystemClock as WallClock;
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::harness::delegate_run::{RealLaunchers, Runtime};
use pm_infra::harness::reviewer_run::reviewer_settings;
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::process::{InterruptGuard, SystemClock};
use pm_infra::review_diff::extract_diff;
use pm_infra::reviewer_run::{run_review, ReviewRequest, ReviewRunError};
use pm_infra::reviewer_scope::{normalize_review_paths, resolve_diff_root};
use pm_infra::reviewer_target::{resolve_reviewer_target, resolved_reviewer_profile};
use pm_core::exit::{EngineError, PmError};
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PROMPT: &str = "PROMPT-BODY 리뷰 프롬프트";
/// 띄우기 앞 Ctrl+C 를 만들 때 깃발을 기다리는 상한.
const INTERRUPT_WAIT: Duration = Duration::from_secs(10);

fn s(text: impl Into<String>) -> JValue {
    JValue::Str(text.into())
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

fn strings(items: &[String]) -> JValue {
    JValue::Arr(items.iter().cloned().map(s).collect())
}

fn raised(error: &EngineError) -> JValue {
    obj(vec![("raised", JValue::Arr(vec![s(error.kind.clone()), s(error.detail.clone())]))])
}

fn pm_raised(error: PmError) -> JValue {
    match error {
        PmError::Engine(error) => raised(&error),
        other => obj(vec![("raised", JValue::Arr(vec![s("PmError"), s(format!("{other:?}"))]))]),
    }
}

fn quiet_out() -> Out {
    let sink = |writer: Box<dyn std::io::Write>| Sink { writer, terminal: false, encoding: Encoding::Utf8 };
    Out::new(sink(Box::new(std::io::sink())), sink(Box::new(std::io::stderr())))
}

fn diff(env: &Env, args: &[String]) -> JValue {
    let git = RealGit::new(env).expect("git 실행기");
    match extract_diff(&git, Path::new(&args[0]), &args[1], &args[2..]) {
        Ok(diff) => obj(vec![
            ("text_sha", s(&sha256_hex(diff.text.as_bytes())[..16])),
            ("text_len", JValue::Int(diff.text.chars().count() as i128)),
            ("has_fffd", JValue::Bool(diff.text.contains('\u{fffd}'))),
            ("has_cr", JValue::Bool(diff.text.contains('\r'))),
            ("fingerprint", s(target_rev_fingerprint(&diff.text))),
            ("stage", s(diff.base)),
            ("target", s(diff.target)),
            ("changed", strings(&diff.paths)),
            ("read_commands", JValue::Arr(diff.read_commands.iter().map(|argv| strings(argv)).collect())),
        ]),
        Err(error) => raised(&error),
    }
}

fn scope(env: &Env, args: &[String]) -> JValue {
    let git = RealGit::new(env).expect("git 실행기");
    let out = quiet_out();
    let pm_home = PathBuf::from(&args[0]);
    let home = pm_infra::paths::home_at(&pm_home, None, None).expect("홈");
    let ctx = Ctx { home, cwd: &pm_home, env, git: &git, out: &out, clock: &WallClock };
    let ticket = args[3] == "1";
    let paths = &args[4..];
    let root = match resolve_diff_root(&ctx, &pm_home, Path::new(&args[1]), paths, &args[2], ticket) {
        Ok(Ok(root)) => root,
        Ok(Err(refusal)) => return obj(vec![("refused", s(refusal.0))]),
        Err(error) => return pm_raised(error),
    };
    match normalize_review_paths(&pm_home, paths, &root, ticket) {
        Ok(Ok(normalized)) => obj(vec![("root", s(pm_infra::paths::display(&root))), ("normalized", strings(&normalized))]),
        Ok(Err(refusal)) => obj(vec![("refused", s(refusal.0))]),
        Err(error) => raised(&error),
    }
}

/// 처리기를 건 뒤 자기에게 SIGINT 를 보내고 깃발이 설 때까지 기다린다.
fn interrupt_self(guard: &InterruptGuard) {
    let status = std::process::Command::new("kill").args(["-INT", &std::process::id().to_string()]).status().expect("kill");
    assert!(status.success(), "자기에게 SIGINT 를 보내지 못했다");
    let started = Instant::now();
    while !guard.interrupted() {
        assert!(started.elapsed() < INTERRUPT_WAIT, "Ctrl+C 깃발이 서지 않았다");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn run(env: &Env, args: &[String]) -> JValue {
    let git = RealGit::new(env).expect("git 실행기");
    let out = quiet_out();
    let pm_home = PathBuf::from(&args[0]);
    let cwd = PathBuf::from(&args[1]);
    let home = pm_infra::paths::home_at(&pm_home, None, None).expect("홈");
    let conf = pm_infra::stores::local_config(&home).expect("local.conf");
    let target_conf = vec![
        ("additional_reviewer.harness".to_string(), args[2].clone()),
        ("additional_reviewer.model".to_string(), "gpt-x".to_string()),
    ];
    let target = resolve_reviewer_target(&target_conf).expect("대상");
    let timeout: u64 = args[3].parse().expect("벽시계");
    let idle: Option<f64> = (args[4] != "-").then(|| args[4].parse().expect("무진행"));
    let settings = match reviewer_settings(env, &conf, &target, Some(timeout), idle) {
        Ok(settings) => settings,
        Err(error) => return raised(&error),
    };
    let profile = resolved_reviewer_profile(&target, Some(timeout), idle);
    let local_conf = pm_home.join(".project_manager").join("local.conf");
    let ctx = Ctx { home, cwd: &pm_home, env, git: &git, out: &out, clock: &WallClock };
    let guard = InterruptGuard::install().expect("Ctrl+C 처리기");
    if args[5] == "before" {
        interrupt_self(&guard);
    }
    let pathext = std::env::var("PATHEXT").ok();
    let launchers = RealLaunchers { pathext: pathext.as_deref(), base: &pm_home, clock: Arc::new(SystemClock) };
    let mut log = |line: &str| eprintln!("{line}");
    let mut rt = Runtime { launchers: &launchers, clock: &SystemClock, interrupt: Some(&guard), log: &mut log };
    let req = ReviewRequest {
        target: &target,
        settings: &settings,
        prompt: PROMPT,
        cwd: &cwd,
        pm_home: &pm_home,
        output_dir: None,
        local_conf_path: Some(&local_conf),
        resolved_profile: Some(&profile),
    };
    match run_review(&ctx, &req, &mut rt, &mut || {}) {
        Ok(outcome) => obj(vec![
            ("ok", JValue::Bool(outcome.ok)),
            ("started", JValue::Bool(outcome.started)),
            ("failed", JValue::Bool(outcome.failed())),
            ("reply_extraction_failed", JValue::Bool(outcome.reply_extraction_failed)),
            ("answer", s(outcome.answer.clone())),
            ("output", s(outcome.output.clone())),
            ("log", s(outcome.log.clone())),
            ("all_pass", JValue::Bool(outcome.all_pass())),
            ("any_must_fix", JValue::Bool(outcome.any_must_fix())),
            ("contamination", strings(&outcome.contamination.markers())),
        ]),
        Err(ReviewRunError::Interrupted { .. }) => obj(vec![("raised", JValue::Arr(vec![s("KeyboardInterrupt"), s("")]))]),
        Err(ReviewRunError::BeforeSpawn(error) | ReviewRunError::AfterSpawn(error)) => raised(&error),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    assert!(args.len() >= 3, "사용: reviewer_drive diff|scope|run …");
    let env = Env::capture();
    let value = match args[1].as_str() {
        "diff" => diff(&env, &args[2..]),
        "scope" => scope(&env, &args[2..]),
        "run" => run(&env, &args[2..]),
        other => panic!("모르는 명령: {other}"),
    };
    println!("{}", dumps(&value, JsonLayout::OneLine));
}
