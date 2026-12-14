//! Rust 판 위임 시도 한 번을 돌려 결과를 JSON 한 줄로 찍는다 (Python 쪽은 `tools/twoway/dexec_drive.py attempt`, 형식이 같다).
//!
//! 사용: dexec_drive <홈 뿌리> <하네스> <모델> <역할> <작업 폴더> <시간 상한 초> <재개 세션 id 또는 -> <티켓 또는 ->
//!
//! 환경은 이 프로세스 환경 그대로다(PATH 의 가짜 하네스, 시간 노브). 제품 실행기(`RealLaunchers`)로 띄운다. 찍는 것: argv,
//! session_id, 결과 칸(침묵 초는 있음 여부만), 분류, raw 경로, 엔진이 표준 출력에 낸 글(`printed`). 시도가 오류로 끝나면 `{"raised": [종류, 글]}` 이다. 경고는 표준 오류로
//! 나간다. 정규화는 대조 쪽(`dexec_drive.py`) 한 곳에서 한다.

use pm_infra::clock::SystemClock as WallClock;
use pm_infra::ctx::Ctx;
use pm_infra::env::Env;
use pm_infra::git::RealGit;
use pm_infra::harness::delegate_run::{classify_infrastructure_failure, run_attempt, AttemptError, AttemptSpec, RealLaunchers, Runtime};
use pm_infra::out::{Encoding, Out, Sink};
use pm_infra::process::SystemClock;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// 엔진이 표준 출력에 낸 글을 모으는 곳(JSON 줄과 섞이지 않게).
#[derive(Clone, Default)]
struct Memory(Rc<RefCell<Vec<u8>>>);

impl std::io::Write for Memory {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn s(text: impl Into<String>) -> JValue {
    JValue::Str(text.into())
}

fn optional(value: Option<&str>) -> Option<&str> {
    value.filter(|text| *text != "-")
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    assert_eq!(args.len(), 9, "사용: dexec_drive <홈 뿌리> <하네스> <모델> <역할> <작업 폴더> <시간 상한 초> <재개 세션 id|-> <티켓|->");
    let root = PathBuf::from(&args[1]);
    let env = Env::capture();
    let git = RealGit::new(&env).expect("git 실행기");
    let sink = |writer: Box<dyn std::io::Write>| Sink { writer, terminal: false, encoding: Encoding::Utf8 };
    let printed = Memory::default();
    let out = Out::new(sink(Box::new(printed.clone())), sink(Box::new(std::io::stderr())));
    let home = pm_infra::paths::home_at(&root, None, None).expect("홈");
    let ctx = Ctx { home, cwd: &root, env: &env, git: &git, out: &out, clock: &WallClock };
    let pathext = std::env::var("PATHEXT").ok();
    let launchers = RealLaunchers { pathext: pathext.as_deref(), base: &root, clock: Arc::new(SystemClock) };
    let mut log = |line: &str| eprintln!("{line}");
    let mut rt = Runtime { launchers: &launchers, clock: &SystemClock, interrupt: None, log: &mut log };
    let local_conf = root.join(".project_manager").join("local.conf");
    let spec = AttemptSpec {
        harness: &args[2],
        model: &args[3],
        reasoning: None,
        role: &args[4],
        cwd: Path::new(&args[5]),
        prompt: "TASK-PROMPT 본문",
        timeout: args[6].parse().expect("시간 상한"),
        output_dir: None,
        attempt: "primary",
        primary_raw: None,
        local_conf_path: Some(&local_conf),
        profile_source: "local-conf",
        resume_session_id: optional(Some(&args[7])),
        ticket: optional(Some(&args[8])),
        fresh_reason: None,
        base_rev: None,
        cluster_run_dir: None,
        run_id: None,
        round_copy_path: None,
    };
    let outcome = run_attempt(&ctx, &spec, &mut rt);
    let mut value = match outcome {
        Ok(attempt) => {
            let result = &attempt.result;
            let fields = vec![
                ("returncode".to_string(), JValue::Int(i128::from(result.returncode))),
                ("stdout".to_string(), s(result.stdout.clone())),
                ("stderr".to_string(), s(result.stderr.clone())),
                ("timed_out".to_string(), JValue::Bool(result.timed_out)),
                ("launch_failed".to_string(), JValue::Bool(result.launch_failed)),
                ("stalled".to_string(), JValue::Bool(result.stalled)),
                ("idle_killed".to_string(), JValue::Bool(result.idle_killed)),
                ("cleanup_failed".to_string(), JValue::Bool(result.cleanup_failed)),
                ("timeout_axis".to_string(), result.timeout_axis.map_or(JValue::Null, |axis| s(axis.as_str()))),
                ("timeout_threshold_sec".to_string(), result.timeout_threshold_sec.map_or(JValue::Null, JValue::Float)),
                ("has_silence_sec".to_string(), JValue::Bool(result.silence_sec.is_some())),
            ];
            JValue::Obj(vec![
                ("argv".into(), JValue::Arr(attempt.argv.iter().cloned().map(s).collect())),
                ("session_id".into(), attempt.session_id.clone().map_or(JValue::Null, s)),
                ("result".into(), JValue::Obj(fields)),
                ("classified".into(), classify_infrastructure_failure(result).map_or(JValue::Null, |class| s(class.text()))),
                ("raw_path".into(), s(attempt.raw_path.to_string_lossy())),
            ])
        }
        Err(error) => {
            let (kind, text) = match error {
                AttemptError::Delegate(error) => ("DelegateError".to_string(), error.message().to_string()),
                AttemptError::Engine(error) => (error.kind.clone(), error.detail.clone()),
                AttemptError::Interrupted { raw_path } => ("KeyboardInterrupt".to_string(), raw_path.to_string_lossy().into_owned()),
            };
            JValue::Obj(vec![("raised".into(), JValue::Arr(vec![s(kind), s(text)]))])
        }
    };
    drop(out);
    if let JValue::Obj(pairs) = &mut value {
        pairs.push(("printed".into(), s(String::from_utf8_lossy(&printed.0.borrow()).into_owned())));
    }
    println!("{}", dumps(&value, JsonLayout::OneLine));
}
