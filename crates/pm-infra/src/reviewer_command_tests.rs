//! `pm additional-reviewer` 흐름 시험(설계 13.3절) — 시험 홈(PM 홈 git, board git, 대여 슬롯 `work/code_1`, 격리한 실제 git)과 가짜
//! 실행기 공장 대본으로 명령 흐름을 끝까지 돌린다. 실제 하네스는 띄우지 않는다(실행기는 받은 띄우기 값을 적고 대본대로 끝난다).
//!
//! 바꿔 옮긴 Python 시험: `test_additional_reviewer.py`·`_target.py`·`test_review_convergence_check.py`·`test_review_ticket_accounting.py`·
//! `_payload_surface.py`·`_repo_root.py` 의 명령 흐름 몫. 10장 Ctrl+C 확인 자리 다섯과 환불 자리 셋(6.3절)을 여기서 본다.

#[path = "../tests/support/copy_flow.rs"]
#[allow(dead_code)]
pub(crate) mod copy_flow;

use crate::ctx::Ctx;
use crate::env::Env;
use crate::git::{GitError, GitOutput, GitRunner, RealGit};
use crate::harness::delegate_fixture::{FakeClock, FakeLaunchers, Script};
use crate::harness::delegate_run::Runtime;
use crate::out::{Encoding, Out, Sink};
use crate::paths::home_at;
use crate::process::{InterruptGuard, LaunchError, MonotonicClock};
use crate::reviewer_command::{additional_reviewer, AdditionalReviewArgs};
use crate::worktree_git::slot_fixture::FIXED_CLOCK;
use copy_flow::{Flow, Memory};
use pm_core::delegate_run_rules::REQUIRED_CHILD_ENV_KEYS_WINDOWS;
use pm_core::exit::{Exit, PmError};
use pm_pycompat::pyjson::{dumps_str, loads, JValue};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub(crate) const PASS: &str = "판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n";
pub(crate) const REJECT: &str = "판정: 반려\n\n**must-fix** (반드시 수정):\n- 첫 지적\n";
pub(crate) const BASE_CONF: &str = "additional_reviewer.harness=codex\nadditional_reviewer.model=gpt-test\nadditional_reviewer.paths=x.py\n";

/// codex 구조화 회신 wire.
pub(crate) fn codex_reply(text: &str) -> String {
    format!(
        "{{\"type\": \"thread.started\", \"thread_id\": \"t-1\"}}\n{{\"type\": \"item.completed\", \"item\": {{\"type\": \"agent_message\", \"text\": {}}}}}\n",
        dumps_str(text)
    )
}

pub(crate) fn answers(text: &str) -> Script {
    Script::ok(&codex_reply(text))
}

pub(crate) fn not_found() -> Script {
    Script::Launch(|| LaunchError::NotFound { name: "codex".into() })
}

/// 구조화 finding 하나(추가 리뷰어 채널 `X-` 접두).
pub(crate) fn finding(id: &str) -> String {
    format!(
        r#"{{"id": "{id}", "class": "implementation-defect", "severity": "must-fix", "authority": "[[ADR-0001]] §경계", "evidence": "{id} probe rc=1", "recommendation": "{id}만 수정", "fix_contract": {{"location": "src/example.py:1", "failure": "{id} probe rc=1", "design": "{id} 수정", "test": "{id} 회귀", "command": "python3 --version", "expected": "Python"}}, "design_change": false}}"#
    )
}

/// 판정 산문 + `pm-review-v1` 블록 하나.
pub(crate) fn review_block(findings: &[String]) -> String {
    let verdict = if findings.is_empty() { "판정: 통과\n\n## must-fix\n- 없음\n\n" } else { "판정: 반려\n\n## must-fix\n- 구조화 finding 참조\n\n" };
    format!("{verdict}```pm-review-v1\n{{\"version\": 3, \"findings\": [{}], \"confirmations\": []}}\n```\n", findings.join(", "))
}

/// PM 처분 블록.
pub(crate) fn disposition_block(ordinal: u32, rows: &[String], role: &str) -> String {
    format!(
        "```pm-review-disposition-v1\n{{\"version\": 1, \"reviewer_ordinal\": {ordinal}, \"reviewer_role\": \"{role}\", \"dispositions\": [{}]}}\n```\n",
        rows.join(", ")
    )
}

pub(crate) fn decision(id: &str, kind: &str) -> String {
    let scope = if kind == "accepted" { format!("{id} 허용 범위") } else { String::new() };
    format!(r#"{{"id": "{id}", "decision": "{kind}", "reason": "PM {kind} 근거", "scope": "{scope}", "prerequisite": ""}}"#)
}

/// 시험 인자 기본값(`--base HEAD`).
pub(crate) fn base_args() -> AdditionalReviewArgs {
    AdditionalReviewArgs { base: "HEAD".into(), ..AdditionalReviewArgs::default() }
}

pub(crate) fn some(text: &str) -> Option<String> {
    Some(text.to_string())
}

/// 정해진 git 명령 뒤에 깃발을 세우는 실행기(Ctrl+C 자리 재현).
pub(crate) struct FlagGit<'a> {
    pub inner: RealGit<'a>,
    pub trigger: Vec<&'static str>,
    pub flag: Arc<AtomicBool>,
}

impl GitRunner for FlagGit<'_> {
    fn run(&self, cwd: &Path, args: &[&str], env_add: &[(&str, &str)], timeout: Option<Duration>) -> Result<GitOutput, GitError> {
        let output = self.inner.run(cwd, args, env_add, timeout);
        if self.trigger.iter().all(|word| args.contains(word)) {
            self.flag.store(true, Ordering::SeqCst);
        }
        output
    }
}

/// 처음 읽힐 때 깃발을 세우는 감시 시계 — `run_review` 가 처음 읽는 자리는 띄우기 앞이다(감시, 첫 띄우기 앞 Ctrl+C).
struct RaisingClock {
    inner: Arc<FakeClock>,
    flag: Arc<AtomicBool>,
}

impl MonotonicClock for RaisingClock {
    fn now(&self) -> f64 {
        self.flag.store(true, Ordering::SeqCst);
        self.inner.now()
    }
    fn sleep(&self, seconds: f64) {
        self.inner.sleep(seconds);
    }
}

/// 한 번 실행의 결과.
pub(crate) struct Ran {
    pub result: Result<Exit, PmError>,
    pub out: String,
    pub err: String,
    pub launches: usize,
    pub specs: Vec<crate::process::SpawnSpec>,
}

impl Ran {
    pub fn exit(&self) -> Exit {
        match &self.result {
            Ok(exit) => *exit,
            Err(error) => panic!("엔진 오류: {error:?}\n{}", self.err),
        }
    }

    pub fn engine_error(&self) -> String {
        match &self.result {
            Err(PmError::Engine(error)) => error.lines().join("\n"),
            other => panic!("엔진 오류여야 한다: {other:?}\n{}", self.err),
        }
    }
}

/// Ctrl+C 를 세우는 자리.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Raise {
    Never,
    Before,
    AfterGit(&'static [&'static str]),
    AtWatchStart,
    AtLaunch,
}

/// 추가 리뷰 흐름 시험 홈 — `Flow::pool`(PM 홈 `H`, board, 슬롯 `work/code_1`)에 추가 리뷰어 설정과 슬롯 변경 하나.
pub(crate) struct ReviewFlow {
    pub flow: Flow,
    pub env: Env,
    /// git 실행기의 환경(없으면 `env`). 명령 환경과 git 환경을 갈라 자식 환경 준비 실패를 만든다.
    pub git_env: Option<Env>,
}

impl ReviewFlow {
    pub fn new(tag: &str) -> ReviewFlow {
        let flow = Flow::pool(tag);
        std::fs::write(flow.tree.join("x.py"), "x = 2\n").unwrap();
        let home = flow.tmp.join("userhome");
        std::fs::create_dir_all(&home).unwrap();
        let mut pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = flow.env.iter().map(|(k, v)| (k.to_os_string(), v.to_os_string())).collect();
        pairs.push(("HOME".into(), home.into_os_string()));
        // 하네스 자식 환경의 Windows 필수 키(제품 목록 그대로)를 부모 환경에서 넘긴다. 없는 키(POSIX)는 넘기지 않는다.
        for key in REQUIRED_CHILD_ENV_KEYS_WINDOWS {
            if !pairs.iter().any(|(name, _)| name.eq_ignore_ascii_case(key)) {
                if let Some(value) = std::env::var_os(key) {
                    pairs.push((key.into(), value));
                }
            }
        }
        let made = ReviewFlow { env: Env::from_pairs(pairs), flow, git_env: None };
        made.conf(BASE_CONF);
        made
    }

    pub fn home(&self) -> &Path {
        &self.flow.home
    }

    /// 대여 슬롯 `work/code_1` — 마디마다 이어 붙여 제품이 보이는 꼴과 같은 글자로 만든다(Windows 에서 구분자가 섞이지 않게).
    pub fn slot(&self) -> PathBuf {
        self.flow.home.join("work").join("code_1")
    }

    pub fn conf(&self, text: &str) {
        std::fs::write(self.flow.home.join(".project_manager/local.conf"), text).unwrap();
    }

    pub fn add_conf(&self, line: &str) {
        let path = self.flow.home.join(".project_manager/local.conf");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::write(path, format!("{text}{line}\n")).unwrap();
    }

    /// board 티켓 파일(touches 꼴 그대로).
    pub fn ticket(&self, id: &str, status: &str, touches: &str, body: &str) -> PathBuf {
        let path = self.flow.board.join("tickets").join(status).join(format!("{id}-t.md"));
        std::fs::write(&path, format!("---\nid: {id}\ntitle: 제목 {id}\nstatus: {status}\n{touches}---\n# {id}\n\n{body}")).unwrap();
        path
    }

    /// board 라운드 파일 하나.
    pub fn round_file(&self, ticket: &str, ordinal: u32, role: &str, body: &str) -> PathBuf {
        let path = self.flow.board.join(format!("tickets/rounds/{ticket}/{ordinal:02}-{role}.md"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("## 라운드 ({role} · 2026-08-01)\n\n{body}")).unwrap();
        path
    }

    /// 처분 선언이 가능한 구성(v1.7.8 꼴): 남은 지적 X-001 하나를 PM 이 rejected 로 처분했다.
    pub fn seed_declarable(&self, ticket: &str) {
        self.ticket(ticket, "open", "", &disposition_block(1, &[decision("X-001", "rejected")], "additional-reviewer"));
        self.round_file(ticket, 1, "additional-reviewer", &review_block(&[finding("X-001")]));
        self.seed_records(&format!(
            r#"{{"{ticket}": {{"count": 1, "sequence": 1, "resolution": null, "records": [{{"id": "a", "sequence": 1, "verdict": true}}], "rounds": [{{"ts": "2026-08-01T01:00:01+00:00", "id": "a", "sequence": 1, "started_at": "s", "target_rev": null, "verdict": 1, "must_fix": 1, "suggestions": null}}]}}}}"#
        ));
    }

    pub fn record_path(&self) -> PathBuf {
        self.flow.home.join(".project_manager").join(".local").join("review_rounds.json")
    }

    pub fn records(&self) -> JValue {
        match std::fs::read_to_string(self.record_path()) {
            Ok(text) => loads(&text).unwrap(),
            Err(_) => JValue::Obj(Vec::new()),
        }
    }

    pub fn seed_records(&self, text: &str) {
        crate::review_rounds::write_records(&self.record_path(), &loads(text).unwrap()).unwrap();
    }

    /// 리뷰 집계 티켓 항목의 칸 하나.
    pub fn entry_field(&self, review_ticket: &str, key: &str) -> Option<JValue> {
        self.records().get(review_ticket).and_then(|entry| entry.get(key)).cloned()
    }

    pub fn count(&self, review_ticket: &str) -> i128 {
        self.entry_field(review_ticket, "count").and_then(|value| value.as_int()).unwrap_or(0)
    }

    pub fn rounds(&self, review_ticket: &str) -> Vec<JValue> {
        match self.entry_field(review_ticket, "rounds") {
            Some(JValue::Arr(rows)) => rows,
            _ => Vec::new(),
        }
    }

    pub fn spent(&self) -> i128 {
        self.records().get("wave").and_then(|wave| wave.get("spent")).and_then(JValue::as_int).unwrap_or(0)
    }

    pub fn raw_rows(&self, dir: Option<&Path>) -> Vec<JValue> {
        let path = dir.map_or_else(|| self.flow.home.join(".project_manager/.local/raw_outputs.json"), |dir| dir.join("raw_outputs.json"));
        match std::fs::read_to_string(path) {
            Ok(text) => match loads(&text).unwrap().get("records") {
                Some(JValue::Arr(rows)) => rows.clone(),
                _ => Vec::new(),
            },
            Err(_) => Vec::new(),
        }
    }

    /// 이 홈을 엔진 저장소로 한 실행 문맥으로 `body` 를 부르고 (결과, 표준 오류) 를 돌려준다.
    pub fn with_ctx<T>(&self, body: impl FnOnce(&Ctx) -> T) -> (T, String) {
        let (out, err) = (Memory::default(), Memory::default());
        let sink = |memory: &Memory| Sink { writer: Box::new(memory.clone()), terminal: false, encoding: Encoding::Utf8 };
        let printer = Out::new(sink(&out), sink(&err));
        let git = RealGit::new(&self.env).unwrap();
        let ctx = Ctx { home: home_at(self.home(), None, None).unwrap(), cwd: self.home(), env: &self.env, git: &git, out: &printer, clock: &FIXED_CLOCK };
        let value = body(&ctx);
        printer.flush();
        (value, err.text())
    }

    pub fn run(&self, args: &AdditionalReviewArgs, scripts: Vec<Script>) -> Ran {
        self.run_with(args, scripts, Raise::Never, &self.flow.home)
    }

    /// 엔진 저장소 `engine` 에서 명령을 돈다.
    pub fn run_with(&self, args: &AdditionalReviewArgs, scripts: Vec<Script>, raise: Raise, engine: &Path) -> Ran {
        let (out, err) = (Memory::default(), Memory::default());
        let sink = |memory: &Memory| Sink { writer: Box::new(memory.clone()), terminal: false, encoding: Encoding::Utf8 };
        let printer = Out::new(sink(&out), sink(&err));
        let flag = Arc::new(AtomicBool::new(raise == Raise::Before));
        let trigger: Vec<&'static str> = match raise {
            Raise::AfterGit(words) => words.to_vec(),
            _ => vec!["\u{0}never"],
        };
        let git = FlagGit { inner: RealGit::new(self.git_env.as_ref().unwrap_or(&self.env)).unwrap(), trigger, flag: Arc::clone(&flag) };
        let ctx = Ctx { home: home_at(engine, None, None).unwrap(), cwd: engine, env: &self.env, git: &git, out: &printer, clock: &FIXED_CLOCK };
        let launchers = FakeLaunchers::new(if scripts.is_empty() { vec![answers(PASS)] } else { scripts });
        if raise == Raise::AtLaunch {
            let raised = Arc::clone(&flag);
            *launchers.on_launch.borrow_mut() = Some(Box::new(move |_| raised.store(true, Ordering::SeqCst)));
        }
        let raising = RaisingClock { inner: Arc::clone(&launchers.clock), flag: Arc::clone(&flag) };
        let clock: &dyn MonotonicClock = if raise == Raise::AtWatchStart { &raising } else { launchers.clock.as_ref() };
        let guard = InterruptGuard::with_flag(Arc::clone(&flag));
        let mut log = |_: &str| {};
        let mut rt = Runtime { launchers: &launchers, clock, interrupt: Some(&guard), log: &mut log };
        let result = additional_reviewer(&ctx, args, &mut rt);
        printer.flush();
        let specs = launchers.specs();
        Ran { result, out: out.text(), err: err.text(), launches: specs.len(), specs }
    }
}

/// 흐름 시험 본체.
#[cfg(test)]
mod tests {
    use super::*;

    fn opt_out() -> AdditionalReviewArgs {
        AdditionalReviewArgs { no_review_ticket: true, ..base_args() }
    }

    fn accounted(review_ticket: &str) -> AdditionalReviewArgs {
        AdditionalReviewArgs { review_ticket: some(review_ticket), ..base_args() }
    }

    /// Python `test_main_nonempty_diff_invokes_reviewer`·`test_pass_round_appends_outcome_with_verdict`·`test_round_outcome_carries_the_reservation_identity` — 통과 회신은 종료 0, 예약 행 마감과
    /// 산출(판정 0) 하나, 세션 예산 1, 요약은 표준 출력.
    #[test]
    fn pass_round_appends_outcome_with_verdict() {
        let home = ReviewFlow::new("ar-pass");
        let ran = home.run(&accounted("R-free"), vec![answers(PASS)]);
        assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
        assert_eq!(ran.launches, 1);
        assert!(ran.out.contains("[codex] 성공 → 통과\n") && ran.out.contains("종합 판정: 통과\n"), "{}", ran.out);
        let rounds = home.rounds("R-free");
        assert_eq!(rounds.len(), 1);
        assert_eq!((rounds[0].get("verdict").and_then(JValue::as_int), rounds[0].get("must_fix").and_then(JValue::as_int)), (Some(0), Some(0)));
        let rows = home.entry_field("R-free", "records").unwrap();
        let row = match &rows { JValue::Arr(rows) => rows[0].clone(), _ => panic!() };
        assert_eq!(row.get("verdict"), Some(&JValue::Bool(true)));
        assert_eq!(row.get("id"), rounds[0].get("id"), "산출은 예약 id 를 싣는다");
        assert_eq!(home.spent(), 1);
        assert!(ran.err.contains("추가 리뷰어 실행 중 (유료 호출): codex -a never -s read-only "), "{}", ran.err);
    }

    /// Python `test_reject_round_records_the_must_fix_count`·`test_reject_without_a_must_fix_section_records_null_count`·
    /// `test_unparsable_outcome_is_null_and_does_not_block_the_review`.
    #[test]
    fn reject_rounds_record_the_must_fix_count_or_null() {
        let home = ReviewFlow::new("ar-reject");
        let ran = home.run(&accounted("R-a"), vec![answers(REJECT)]);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(ran.out.contains("[codex] 성공 → 반려 (must-fix 감지)") && ran.out.contains("종합 판정: 비-통과 (must-fix 감지 — PM 검토 필요)"));
        assert_eq!(home.rounds("R-a")[0].get("must_fix").and_then(JValue::as_int), Some(1));
        let ran = home.run(&accounted("R-b"), vec![answers("판정: 반려\n")]);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert_eq!(home.rounds("R-b")[0].get("must_fix"), Some(&JValue::Null));
        let ran = home.run(&accounted("R-c"), vec![answers("무엇인지 모를 글\n")]);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(ran.out.contains("종합 판정: 판정 불명확 (PM 확인 필요)"));
        assert_eq!(home.rounds("R-c")[0].get("must_fix"), Some(&JValue::Null));
    }

    /// Python `test_contaminated_round_records_no_defect_count` — 오염 회신은 판정이 아니다(행 verdict 거짓, must_fix null).
    #[test]
    fn contaminated_round_records_no_defect_count() {
        let home = ReviewFlow::new("ar-dirty");
        let dirty = "판정: 반려\n\n**must-fix** (반드시 수정):\n- 옛 지적\n\n--- 이전 라운드 원문 ---\n판정: 통과\n";
        let ran = home.run(&accounted("R-d"), vec![answers(dirty)]);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(ran.out.contains("  ⚠ 회신 품질 의심(이번 판정 확정 불가): "), "{}", ran.out);
        assert_eq!(home.rounds("R-d")[0].get("must_fix"), Some(&JValue::Null));
    }

    /// 실패(rc 2) — 요약 사유 줄·`FALLBACK_INTERNAL`, 종료 1, 자식이 있었으니 환불 없음(S1, Python `test_failure_after_popen_still_consumes_the_round`·`test_a_spawned_run_is_never_refunded_by_the_same_failures`
    /// 의 rc 몫·`test_failure_after_the_spawn_attempt_keeps_the_reservation`).
    #[test]
    fn spawned_failure_keeps_the_reservation_and_says_fallback() {
        let home = ReviewFlow::new("ar-fail");
        let ran = home.run(&accounted("R-f"), vec![Script::Exit { rc: 2, stdout: String::new(), stderr: "boom\n".into(), events_at: vec![0.0], exit_at: 0.0 }]);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(ran.out.contains("[codex] 실패\n") && ran.out.contains("종합 판정: codex 실패\nFALLBACK_INTERNAL\n"), "{}", ran.out);
        assert_eq!((home.count("R-f"), home.spent(), home.rounds("R-f").len()), (1, 1, 1));
        assert_eq!(home.rounds("R-f")[0].get("verdict").and_then(JValue::as_int), Some(1));
    }

    /// E3 — 실행 파일 없음(자식 없음)은 마감 잠금 안에서 한 번만 환불하고 말한다(S2, Python `test_spawn_failure_refunds_reservation`·
    /// `test_spawn_failure_refunds_the_session_budget`·`test_spawn_failure_leaves_no_outcome`·`test_spawn_failure_refund_is_announced_not_silent`·
    /// `test_missing_reviewer_binary_refunds_exactly_once_through_finalization`·`test_definite_launch_failure_spends_no_budget_and_a_valid_retry_still_spawns`).
    #[test]
    fn launch_failure_refunds_once_and_says_so() {
        let home = ReviewFlow::new("ar-127");
        let ran = home.run(&accounted("R-n"), vec![not_found()]);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert_eq!((home.count("R-n"), home.spent(), home.rounds("R-n").len()), (0, 0, 0));
        assert_eq!(ran.err.matches("라운드 환불: 리뷰 집계 티켓 R-n — 리뷰어 프로세스가 시작되지 않아").count(), 1, "{}", ran.err);
        assert_eq!(home.entry_field("R-n", "sequence").and_then(|value| value.as_int()), Some(1), "순번은 다시 쓰지 않는다");
        let retry = home.run(&accounted("R-n"), vec![answers(PASS)]);
        assert_eq!(retry.exit(), Exit::Success);
        assert_eq!(home.rounds("R-n")[0].get("sequence").and_then(JValue::as_int), Some(2));
    }

    /// E1 — raw 자리 실패(`--output-dir` 이 파일)는 띄우기 앞 실패라 환불 뒤 엔진 오류(Python `test_unusable_output_dir_fails_before_any_spawn_and_refunds`·
    /// `test_pre_spawn_failure_after_the_raw_reservation_refunds_and_closes_the_record`·`test_preparation_failure_before_popen_spends_no_budget`).
    #[test]
    fn unusable_output_dir_refunds_and_fails() {
        let home = ReviewFlow::new("ar-outfile");
        let file = home.flow.tmp.join("not-a-dir");
        std::fs::write(&file, "x").unwrap();
        let ran = home.run(&AdditionalReviewArgs { output_dir: Some(file), ..accounted("R-o") }, vec![answers(PASS)]);
        assert!(ran.engine_error().starts_with("[엔진 오류] "), "{}", ran.engine_error());
        assert_eq!((ran.launches, home.count("R-o"), home.spent()), (0, 0, 0));
        assert!(ran.err.contains("라운드 예약 환불: 리뷰 집계 티켓 R-o — 스폰 전 예외 "), "{}", ran.err);
    }

    /// D11 — 예약 쓰기 실패(기록 임시 자리가 폴더)는 안내 글이 아니라 엔진 오류, 기록 변경 0, 호출 0(Python
    /// `test_lock_failure_before_send_is_translated_and_blocks_the_send`).
    #[test]
    fn reservation_write_failure_is_an_engine_error_before_the_send() {
        let home = ReviewFlow::new("ar-d11");
        let tmp = PathBuf::from(format!("{}.tmp", home.record_path().display()));
        std::fs::create_dir_all(&tmp).unwrap();
        let ran = home.run(&accounted("R-x"), vec![answers(PASS)]);
        assert!(ran.engine_error().starts_with("[엔진 오류] "), "{}", ran.engine_error());
        assert_eq!((ran.launches, home.record_path().exists()), (0, false));
        std::fs::remove_dir(&tmp).unwrap();
    }

    /// Python `test_dry_run_excluded_from_count`·`test_dry_run_and_empty_diff_do_not_spend_the_session_budget`·`test_permitted_run_still_creates_the_requested_output_dir`
    /// 의 반대 몫 — dry-run 은 호출·기록·raw·`--output-dir` 0, 표준 출력 머리 셋.
    #[test]
    fn dry_run_has_no_side_effects() {
        let home = ReviewFlow::new("ar-dry");
        let out_dir = home.flow.tmp.join("out");
        let ran = home.run(&AdditionalReviewArgs { dry_run: true, output_dir: Some(out_dir.clone()), ..accounted("R-dry") }, vec![]);
        assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
        assert_eq!(ran.launches, 0);
        assert!(!home.record_path().exists() && !out_dir.exists());
        assert!(ran.out.starts_with("=== [dry-run] 추가 리뷰어 대상 (호출 없음) ===\nlocal_conf: "), "{}", ran.out);
        assert!(ran.out.contains("\nticket_body: 미조립 — 이번 리뷰어 입력에 검토 대상 티켓 본문이 실리지 않습니다\n=== [dry-run] 프롬프트 미리보기 (호출 없음) ===\n"));
        assert!(ran.out.ends_with("=== [dry-run] 리뷰어 호출 생략 ===\n"));
        let real = home.run(&AdditionalReviewArgs { output_dir: Some(out_dir.clone()), ..accounted("R-dry") }, vec![answers(PASS)]);
        assert_eq!(real.exit(), Exit::Success);
        assert!(out_dir.is_dir() && home.raw_rows(Some(&out_dir)).len() == 1, "실행은 요청한 폴더를 만든다");
    }

    /// Python `test_main_empty_diff_fails_loud_before_reviewer`·`test_main_whitespace_only_diff_fails_loud`·`test_empty_diff_excluded_from_count`.
    #[test]
    fn empty_diff_fails_before_any_effect() {
        let home = ReviewFlow::new("ar-empty");
        std::fs::write(home.flow.tree.join("x.py"), "x = 1\n").unwrap();
        let ran = home.run(&accounted("R-e"), vec![]);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(ran.err.contains("오류: 리뷰할 diff 가 없습니다 (검토 경로에 tracked 변경 없음)."), "{}", ran.err);
        assert!(!home.record_path().exists() && ran.launches == 0);
        std::fs::write(home.flow.tree.join("x.py"), "x = 1\n\n").unwrap();
        let ws = home.run(&accounted("R-e"), vec![]);
        assert_eq!(ws.exit(), Exit::Success, "공백 줄도 diff 본문이 있으면 비지 않는다: {}", ws.err);
    }

    /// D17 — 쉼표 경로 존재 확인: 없는 쉼표 경로는 형식 진단을 덧붙인다.
    #[test]
    fn comma_paths_are_diagnosed_on_empty_diff() {
        let home = ReviewFlow::new("ar-comma");
        std::fs::write(home.flow.tree.join("x.py"), "x = 1\n").unwrap();
        let slot = crate::paths::display(&home.flow.tree);
        let ran = home.run(&AdditionalReviewArgs { paths: Some(vec![format!("{slot}/x.py,y.py")]), ..accounted("R-c") }, vec![]);
        assert_eq!(ran.exit(), Exit::Rejected, "{}", ran.err);
        assert!(ran.err.contains("--paths는 공백 구분 인자입니다. 콤마가 든 미존재 경로를 감지했습니다: 'x.py,y.py'"), "{}", ran.err);
    }

    /// Python `test_no_review_ticket_opts_out_of_the_record_with_a_loud_notice`·`test_paths_only_real_send_requires_review_ticket_or_explicit_opt_out`·`test_paths_only_dry_run_needs_no_review_ticket`·
    /// `test_no_review_ticket_is_not_recorded`·`test_paths_only_with_no_review_ticket_sends_and_keeps_the_unaccounted_notice`·`test_summary_block_states_the_unaccounted_review_ticket`.
    #[test]
    fn accounting_is_required_for_a_real_send() {
        let home = ReviewFlow::new("ar-acct");
        let ran = home.run(&base_args(), vec![]);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(ran.err.contains("오류: 실 호출에는 리뷰 집계 티켓 지정 또는 명시 opt-out 이 필요합니다"));
        assert_eq!(ran.launches, 0);
        assert_eq!(home.run(&AdditionalReviewArgs { dry_run: true, ..base_args() }, vec![]).exit(), Exit::Success);
        let sent = home.run(&opt_out(), vec![answers(PASS)]);
        assert_eq!(sent.exit(), Exit::Success);
        assert!(sent.err.contains("경고: `--no-review-ticket` 명시 opt-out — 이 실행이 리뷰어를 부르면 라운드 기록에 남지 않고"));
        assert!(sent.out.contains("리뷰 집계 티켓: (없음 — 집계 밖·라운드 기록 안 함)\n"));
        assert!(!home.record_path().exists());
    }

    /// 검사 차례(4.2절) — 예약 키 이름, opt-out 충돌, `--pm-verified` 홀로는 어떤 부작용보다 먼저 거절(Python
    /// `test_reserved_review_ticket_name_is_refused_before_any_effect`·`test_reserved_review_ticket_name_is_refused_on_the_report_surface_too`·
    /// `test_early_exit_notice_matrix_has_cell_specific_expectations`·`test_invalid_review_input_has_no_side_effects`·`test_pm_verified_flag_without_resolve_review_is_refused`·
    /// `test_no_review_ticket_with_an_explicit_review_ticket_is_refused_before_sending`·`test_a_reserved_record_key_ticket_is_refused_before_sending`).
    #[test]
    fn early_refusals_have_no_side_effects() {
        let home = ReviewFlow::new("ar-early");
        for (args, head) in [
            (accounted("wave"), "오류: `--review-ticket wave` 는 라운드 기록의 예약 키"),
            (AdditionalReviewArgs { rounds_report: true, ..accounted("wave") }, "오류: `--review-ticket wave` 는 라운드 기록의 예약 키"),
            (AdditionalReviewArgs { no_review_ticket: true, ..accounted("T-1") }, "오류: `--no-review-ticket` 과 `--review-ticket T-1` 는 함께 쓸 수 없습니다"),
            (AdditionalReviewArgs { pm_verified: true, ..base_args() }, "오류: `--pm-verified` 는 `--resolve-review <T-NNNN>` 와 함께 써야 합니다"),
            (AdditionalReviewArgs { ticket: some("wave"), ..base_args() }, "오류: `--ticket wave` 는 라운드 기록의 예약 키"),
        ] {
            let ran = home.run(&args, vec![]);
            assert_eq!(ran.exit(), Exit::Rejected, "{head}");
            assert!(ran.err.starts_with(head), "{}", ran.err);
            assert!(!ran.err.contains("config provenance") && ran.launches == 0);
        }
        assert!(!home.record_path().exists());
    }

    /// 대상 tuple 이 없거나 예약 모델이면 호출 전 거절(Python `test_reserved_sentinel_model_is_refused_before_output_dir_raw_and_spawn`·
    /// `test_resolution_failure_precedes_every_side_effect`·`test_user_config_defaults_cannot_change_argv_or_record`).
    #[test]
    fn reviewer_target_failure_precedes_every_side_effect() {
        let home = ReviewFlow::new("ar-target");
        let out_dir = home.flow.tmp.join("out");
        for conf in ["additional_reviewer.paths=x.py\n", "additional_reviewer.harness=codex\nadditional_reviewer.model=default\nadditional_reviewer.paths=x.py\n"] {
            home.conf(conf);
            let ran = home.run(&AdditionalReviewArgs { output_dir: Some(out_dir.clone()), ..accounted("R-t") }, vec![]);
            assert_eq!(ran.exit(), Exit::Rejected);
            assert!(ran.err.starts_with("오류: 추가 리뷰어 대상 해소 실패 — 호출 전에 중단합니다: "), "{}", ran.err);
            assert!(ran.err.contains("\n  · 설정 파일: "));
            assert!(!out_dir.exists() && !home.record_path().exists() && ran.launches == 0);
        }
    }

    /// R4-07 D4 — 깨진 노브는 기본값이 아니라 엔진 오류(Python `test_knob_keys_drive_the_session_budget_check` 의 실패 몫).
    #[test]
    fn broken_knob_is_an_engine_error() {
        let home = ReviewFlow::new("ar-knob");
        home.add_conf("additional_reviewer.session_budget=many");
        let ran = home.run(&accounted("R-k"), vec![]);
        assert!(ran.engine_error().contains("additional_reviewer.session_budget='many' 은 0 이상의 정수가 아니다"), "{}", ran.engine_error());
        assert_eq!(ran.launches, 0);
    }

    /// 출처 첫 줄과 차례(Python `test_structured_provenance_is_one_string_across_four_surfaces`·`test_derivation_notice_follows_the_provenance_first_line`·
    /// `test_dry_run_and_execution_render_the_same_command_for_opencode_placeholders` 의 codex 몫).
    #[test]
    fn provenance_is_the_first_stderr_line_and_shared_by_dry_run_and_raw() {
        let home = ReviewFlow::new("ar-prov");
        home.ticket("T-0001", "open", "touches:\n  - work/code_1/x.py\n", "본문\n");
        let dry = home.run(&AdditionalReviewArgs { ticket: some("T-0001"), dry_run: true, ..base_args() }, vec![]);
        let first = dry.err.lines().next().unwrap().to_string();
        assert!(first.starts_with("[additional-reviewer] config provenance: local_conf="), "{first}");
        assert!(dry.err.lines().nth(1).unwrap().starts_with("리뷰 집계 티켓 자동 유도: --review-ticket T-0001 (--ticket 값에서 유도 — 미리보기라"));
        let profile = first.split(" · resolved_profile=").nth(1).unwrap().to_string();
        assert!(dry.out.contains(&format!("resolved_profile: {profile}\n")));
        assert!(dry.err.contains("검토 경로: ['x.py']\nbase: HEAD\n"), "{}", dry.err);
        let real = home.run(&AdditionalReviewArgs { ticket: some("T-0001"), ..base_args() }, vec![answers(PASS)]);
        assert!(real.err.starts_with(&format!("{first}\n")), "{}", real.err);
        let raw_path = home.raw_rows(None)[0].get("raw_path").and_then(JValue::as_str).unwrap().to_string();
        let raw = std::fs::read_to_string(raw_path).unwrap();
        assert!(raw.contains(&format!("# resolved_profile: {profile}\n")), "{raw}");
        assert_eq!(home.raw_rows(None)[0].get("surface").and_then(JValue::as_str), Some("additional-reviewer"));
    }

    /// 띄우기 조건 — 작업 폴더는 diff 뿌리(슬롯), HOME 은 부모 값 그대로, argv 는 구조화 codex(Python `test_reviewer_runs_in_the_reviewed_repository`·
    /// `test_reviewer_home_is_the_session_home`·`test_coordinate_prompt_keeps_codex_cwd_permissions_and_shared_env`).
    #[test]
    fn reviewer_runs_in_the_reviewed_repository_with_the_session_home() {
        let home = ReviewFlow::new("ar-cwd");
        let ran = home.run(&opt_out(), vec![answers(PASS)]);
        assert_eq!(ran.exit(), Exit::Success);
        let spec = &ran.specs[0];
        assert_eq!(crate::paths::display(spec.cwd.as_deref().unwrap()), crate::paths::display(&home.slot()));
        let home_value = crate::harness::delegate_fixture::env_value(&spec.env, "HOME").unwrap();
        assert_eq!(home_value, crate::paths::display(&home.flow.tmp.join("userhome")));
        assert_eq!(spec.argv[0], "codex");
        assert!(ran.err.contains(&format!("[additional-reviewer] 리뷰어 실행 조건: cwd={} · env=위임 채널과 같은 공용 함수(pm_delegate.build_env)", crate::paths::display(&home.slot()))), "{}", ran.err);
    }

    /// 마무리 조건(종료 4) — 기본 상한 2 라운드 뒤 셋째는 호출 없이 거절, 기록 그대로(S10 의 흐름 몫, Python `test_default_cap_blocks_the_third_round`·
    /// `test_completed_rounds_below_the_cap_still_run`·`test_rounds_max_knob_can_raise_the_cap`·`test_rounds_max_knob_can_lower_the_cap`·`test_round_limit_refusal_creates_no_output_dir`).
    #[test]
    fn convergence_cap_refuses_with_exit_4() {
        let home = ReviewFlow::new("ar-cap");
        assert_eq!(home.run(&accounted("R-cap"), vec![answers(REJECT)]).exit(), Exit::Rejected);
        assert_eq!(home.run(&accounted("R-cap"), vec![answers(REJECT)]).exit(), Exit::Rejected);
        let before = std::fs::read(home.record_path()).unwrap();
        let out_dir = home.flow.tmp.join("out");
        let ran = home.run(&AdditionalReviewArgs { output_dir: Some(out_dir.clone()), ..accounted("R-cap") }, vec![answers(PASS)]);
        assert_eq!(ran.exit(), Exit::RoundLimitExceeded);
        assert!(ran.err.contains("오류: 리뷰 마무리 통과 조건에서 막힘 — 리뷰 집계 티켓 R-cap · 라운드 상한 도달 · must_fix 미해소"), "{}", ran.err);
        assert_eq!((ran.launches, std::fs::read(home.record_path()).unwrap() == before, out_dir.exists()), (0, true, false));
        home.add_conf("additional_reviewer.rounds_max=3");
        assert_eq!(home.run(&accounted("R-cap"), vec![answers(PASS)]).exit(), Exit::Success, "상한을 올리면 돈다");
        home.add_conf("additional_reviewer.rounds_max=1");
        assert_eq!(home.run(&accounted("R-low"), vec![answers(REJECT)]).exit(), Exit::Rejected);
        assert_eq!(home.run(&accounted("R-low"), vec![]).exit(), Exit::RoundLimitExceeded);
    }

    /// Python `test_increasing_series_is_blocked_early`·`test_converging_series_runs_all_rounds`.
    #[test]
    fn increasing_series_is_blocked_early() {
        let home = ReviewFlow::new("ar-up");
        home.add_conf("additional_reviewer.rounds_max=5");
        assert_eq!(home.run(&accounted("R-up"), vec![answers(REJECT)]).exit(), Exit::Rejected);
        let two = "판정: 반려\n\n**must-fix** (반드시 수정):\n- 하나\n- 둘\n";
        assert_eq!(home.run(&accounted("R-up"), vec![answers(two)]).exit(), Exit::Rejected);
        let ran = home.run(&accounted("R-up"), vec![]);
        assert_eq!(ran.exit(), Exit::RoundLimitExceeded);
        assert!(ran.err.contains("직전 라운드 대비 must_fix 증가(발산) — 상한 전 조기 차단"), "{}", ran.err);
        assert!(ran.err.contains("must_fix 추이 [1 → 2]"));
    }

    /// 미완 상한 — 판정 없는 호출(실패) 둘 뒤 셋째는 종료 4(Python `test_timeout_uses_separate_incomplete_retry_limit`·`test_verdict_rounds_no_longer_refuse_the_next_round`).
    #[test]
    fn incomplete_rounds_have_their_own_limit() {
        let home = ReviewFlow::new("ar-incomplete");
        home.add_conf("additional_reviewer.rounds_max=9");
        let fail = || Script::Exit { rc: 2, stdout: String::new(), stderr: "boom\n".into(), events_at: vec![0.0], exit_at: 0.0 };
        assert_eq!(home.run(&accounted("R-i"), vec![fail()]).exit(), Exit::Rejected);
        assert_eq!(home.run(&accounted("R-i"), vec![fail()]).exit(), Exit::Rejected);
        let ran = home.run(&accounted("R-i"), vec![]);
        assert_eq!(ran.exit(), Exit::RoundLimitExceeded);
        assert!(ran.err.contains("오류: 추가 리뷰어 미완 라운드 상한 도달 — 리뷰 집계 티켓 R-i · count=2(판정 0 · 미완 2)"), "{}", ran.err);
    }

    /// 세션 예산은 리뷰 집계 티켓을 넘어 막히고 리셋이 재개한다. 리셋은 리뷰 집계 티켓 상한을 열지 않고, 거절돼도 승인은 남는다(Python
    /// `test_session_budget_blocks_across_review_tickets_then_reset_resumes`·`test_session_budget_reset_does_not_open_the_review_ticket_round_limit`·
    /// `test_session_budget_reset_survives_a_round_limit_refusal`·`test_session_budget_started_marks_the_first_send_and_accumulates`).
    #[test]
    fn session_budget_blocks_across_review_tickets_then_reset_resumes() {
        let home = ReviewFlow::new("ar-budget");
        home.add_conf("additional_reviewer.session_budget=2");
        assert_eq!(home.run(&accounted("R-1"), vec![answers(PASS)]).exit(), Exit::Success);
        let started = home.records().get("wave").and_then(|wave| wave.get("started")).cloned();
        assert_eq!(home.run(&accounted("R-2"), vec![answers(PASS)]).exit(), Exit::Success);
        assert_eq!(home.records().get("wave").and_then(|wave| wave.get("started")).cloned(), started, "첫 호출 시각이 남는다");
        let ran = home.run(&accounted("R-3"), vec![]);
        assert_eq!(ran.exit(), Exit::RoundLimitExceeded);
        assert!(ran.err.contains("오류: 세션 호출 예산 소진 — `--reset-session-budget` 으로 재개(예산 리셋)\n  리뷰 집계 티켓 R-3 · 세션 호출 예산 spent=2 (예산 2"), "{}", ran.err);
        let resumed = home.run(&AdditionalReviewArgs { reset_session_budget: true, ..accounted("R-3") }, vec![answers(PASS)]);
        assert_eq!(resumed.exit(), Exit::Success, "{}", resumed.err);
        assert!(resumed.err.contains("세션 호출 예산 승인 재개: spent 리셋 (예산 2)."));
        assert_eq!(home.spent(), 1);
        // 리셋은 리뷰 집계 티켓 상한을 열지 않는다(상한에 닿은 R-1 은 그대로 거절, 승인은 기록에 남는다).
        assert_eq!(home.run(&accounted("R-1"), vec![answers(REJECT)]).exit(), Exit::Rejected);
        assert_eq!(home.run(&accounted("R-1"), vec![answers(REJECT)]).exit(), Exit::RoundLimitExceeded, "R-1 은 셋째 라운드");
        let refused = home.run(&AdditionalReviewArgs { reset_session_budget: true, ..accounted("R-1") }, vec![]);
        assert_eq!(refused.exit(), Exit::RoundLimitExceeded);
        assert!(refused.err.contains("세션 호출 예산 승인 기록(이번 실행은 남은 기준이 막아 거부): spent 리셋 (예산 2)."), "{}", refused.err);
        assert_eq!(home.spent(), 0, "거절돼도 승인(리셋)은 저장한다");
    }

    /// 리뷰 집계 티켓 없는 리셋은 경고 뒤 계속(Python `test_session_budget_reset_without_review_ticket_warns_and_proceeds`·
    /// `test_session_budget_reset_without_review_ticket_still_warns_and_proceeds`).
    #[test]
    fn reset_without_review_ticket_warns_and_proceeds() {
        let home = ReviewFlow::new("ar-reset-free");
        let ran = home.run(&AdditionalReviewArgs { reset_session_budget: true, ..opt_out() }, vec![answers(PASS)]);
        assert_eq!(ran.exit(), Exit::Success);
        assert!(ran.err.contains("경고: --reset-session-budget 은 --review-ticket 과 함께 써야 합니다 (리뷰 집계 티켓 단위 기록) — 무시.\n경고: `--no-review-ticket` 명시 opt-out"), "{}", ran.err);
    }

    /// D4·D5·D6 — 손상된 세션 예산 절과 count 불일치는 예약 앞 엔진 오류, 기록 그대로, 호출 0(S5·S6. Python
    /// `test_session_budget_state_replaces_a_legacy_review_ticket_entry_loudly`·`test_unusable_session_budget_frame_recomputes_from_all_rounds`·
    /// `test_corrupt_session_budget_spend_is_recomputed_loudly`·`test_negative_session_budget_spent_does_not_reopen_the_budget` 를 바꿔 옮김).
    #[test]
    fn damaged_records_stop_before_the_first_write() {
        for (seed, tail) in [
            (r#"{"wave": {"count": 1, "rounds": []}}"#, "wave — 예약 키 `wave` 자리의 옛 리뷰 집계 티켓 항목"),
            (r#"{"wave": "x"}"#, "wave — `wave` 절 형식 오류(str)"),
            (r#"{"wave": {"id": "g", "spent": -3}}"#, "wave — `wave.spent` 음수(-3)"),
            (r#"{"wave": {"id": "g", "spent": "2"}}"#, "wave — `wave.spent` 값 손상('2')"),
            (r#"{"wave": {"spent": 1}}"#, "wave — `wave.id` 없음"),
            (r#"{"R-1": {"count": 5, "records": []}}"#, "R-1 — count=5 이 예약 행 수 0 과 다르다"),
        ] {
            let home = ReviewFlow::new("ar-damaged");
            home.seed_records(seed);
            let before = std::fs::read(home.record_path()).unwrap();
            let ran = home.run(&accounted("R-1"), vec![answers(PASS)]);
            assert!(ran.engine_error().ends_with(tail), "{}", ran.engine_error());
            assert_eq!((ran.launches, std::fs::read(home.record_path()).unwrap() == before), (0, true));
        }
    }

    /// R4-03 D1·D2 — 손상된 기록 파일(JSON 아님)과 정수 아닌 칸은 다른 이력을 지우지 않고 엔진 오류(Python `test_valid_json_with_corrupt_records_still_runs_the_check`).
    #[test]
    fn corrupt_record_file_is_an_engine_error() {
        let home = ReviewFlow::new("ar-corrupt");
        std::fs::create_dir_all(home.record_path().parent().unwrap()).unwrap();
        std::fs::write(home.record_path(), "{").unwrap();
        assert!(home.run(&accounted("R-1"), vec![]).engine_error().contains("JSONDecodeError"));
        home.seed_records(r#"{"R-1": {"count": "1", "records": []}}"#);
        assert!(home.run(&accounted("R-1"), vec![]).engine_error().contains("정수 칸이 정수가 아니다: count='1'"));
    }

    /// 조회면(Python `test_report_review_ticket_and_no_review_ticket_reaches_report_with_ignore_warning_in_subprocess`·`test_render_rounds_report_marks_unknown_fields_and_is_read_only`(읽기 전용 몫)·`test_rounds_report_dumps_review_ticket_rounds_and_session_budget`·`test_rounds_report_filters_by_review_ticket`·`test_rounds_report_on_empty_record_is_rc_zero`·
    /// `test_rounds_report_reflects_the_session_budget_knob`·`test_rounds_report_warns_about_ignored_action_flags`·`test_report_surface_warns_that_no_review_ticket_is_ignored`).
    #[test]
    fn rounds_report_surface() {
        let home = ReviewFlow::new("ar-report");
        let empty = home.run(&AdditionalReviewArgs { rounds_report: true, ..base_args() }, vec![]);
        assert_eq!(empty.exit(), Exit::Success);
        assert!(empty.out.ends_with("기록된 리뷰 집계 티켓 없음\n"), "{}", empty.out);
        assert_eq!(home.run(&accounted("R-a"), vec![answers(REJECT)]).exit(), Exit::Rejected);
        assert_eq!(home.run(&accounted("R-b"), vec![answers(PASS)]).exit(), Exit::Success);
        home.add_conf("additional_reviewer.session_budget=7");
        let before = std::fs::read(home.record_path()).unwrap();
        let ran = home.run(&AdditionalReviewArgs { rounds_report: true, reset_session_budget: true, no_review_ticket: true, dry_run: true, ..accounted("R-a") }, vec![]);
        assert_eq!(std::fs::read(home.record_path()).unwrap(), before, "조회는 기록을 고치지 않는다");
        assert_eq!(ran.exit(), Exit::Success);
        assert_eq!(ran.err, "경고: --rounds-report 는 조회 전용이라 다음 플래그를 무시합니다: --reset-session-budget, --no-review-ticket, --dry-run.\n");
        assert!(ran.out.contains("세션 호출 예산: spent=2 / 예산 7 · 시작 "), "{}", ran.out);
        assert!(ran.out.contains("리뷰 집계 티켓 R-a: count=1 · 산출 1건 · 처분=미처분\n") && !ran.out.contains("R-b"), "{}", ran.out);
        assert_eq!(ran.launches, 0);
    }

    /// 선택자를 준 조회는 기록면과 같은 대상 해소를 지나 소유 PM 홈 기록을 읽는다(Python `test_rounds_report_with_a_selector_reads_the_recording_anchor`).
    #[test]
    fn rounds_report_with_a_selector_reads_the_recording_anchor() {
        let home = ReviewFlow::new("ar-report-sel");
        assert_eq!(home.run(&AdditionalReviewArgs { paths: Some(vec!["x.py".into()]), ..accounted("R-s") }, vec![answers(PASS)]).exit(), Exit::Success);
        let ran = home.run(&AdditionalReviewArgs { rounds_report: true, paths: Some(vec!["x.py".into()]), ..accounted("R-s") }, vec![]);
        assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
        assert!(ran.out.contains("리뷰 집계 티켓 R-s: count=1 · 산출 1건"), "{}", ran.out);
    }

    /// 처분면 거절(Python `test_resolve_review_mode_guidance_lists_only_pm_verified`·`test_removed_fixed_disposition_never_touches_the_round_record`) — 모드 없음,
    /// dry-run, 기록에 없는 이름, 남은 지적 없음.
    #[test]
    fn resolve_review_refusals_change_nothing() {
        let home = ReviewFlow::new("ar-resolve");
        let resolve = |extra: AdditionalReviewArgs| AdditionalReviewArgs { resolve_review: some("R-r"), ..extra };
        let ran = home.run(&resolve(base_args()), vec![]);
        assert!(ran.err.starts_with("오류: `--resolve-review R-r` 에는 `--pm-verified`가 필요합니다"), "{}", ran.err);
        let ran = home.run(&resolve(AdditionalReviewArgs { pm_verified: true, dry_run: true, ..base_args() }), vec![]);
        assert!(ran.err.starts_with("오류: `--resolve-review R-r` 는 `--dry-run` 과 함께 쓸 수 없습니다"));
        let ran = home.run(&resolve(AdditionalReviewArgs { pm_verified: true, ..base_args() }), vec![]);
        assert!(ran.err.starts_with("오류: 리뷰 집계 티켓 R-r 는 라운드 기록이 없습니다"), "{}", ran.err);
        assert_eq!(home.run(&accounted("R-r"), vec![answers(PASS)]).exit(), Exit::Success);
        let before = std::fs::read(home.record_path()).unwrap();
        let ran = home.run(&resolve(AdditionalReviewArgs { pm_verified: true, review_ticket: some("X"), rounds_report: true, ..base_args() }), vec![]);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(ran.err.starts_with("경고: --resolve-review 는 라운드 기록 전용이라 다음 플래그를 무시합니다: --review-ticket, --rounds-report.\n오류: 리뷰 집계 티켓 R-r 에는 처분할 남은 must-fix 가 없습니다 (최종 라운드 must_fix=0건).\n"), "{}", ran.err);
        assert_eq!(std::fs::read(home.record_path()).unwrap(), before);
    }

    // ── Ctrl+C 확인 자리 다섯(10장)과 환불 자리 ────────────────────────────

    /// 자리 1 — 예약 잠금 안 쓰기 직전: 예약 0, spent 그대로, 호출 0, 130(S7). 깃발은 diff 를 읽은 git 뒤에 선다.
    #[test]
    fn interrupt_before_the_reservation_writes_nothing() {
        let home = ReviewFlow::new("ar-int1");
        let ran = home.run_with(&accounted("R-i"), vec![answers(PASS)], Raise::AfterGit(&["diff"]), home.home());
        assert_eq!(ran.exit(), Exit::Interrupted);
        assert!(ran.err.ends_with("[엔진 오류] KeyboardInterrupt: Ctrl+C 로 멈췄다: 라운드 예약 전(리뷰어 호출 0, 기록 변경 0)\n"), "{}", ran.err);
        assert_eq!((ran.launches, home.record_path().exists()), (0, false));
    }

    /// 자리 2 — 처분 잠금 안 쓰기 직전: 선언 0, 130.
    #[test]
    fn interrupt_before_the_declaration_writes_nothing() {
        let home = ReviewFlow::new("ar-int2");
        home.seed_declarable("T-0002");
        let before = std::fs::read(home.record_path()).unwrap();
        let args = AdditionalReviewArgs { resolve_review: some("T-0002"), pm_verified: true, ..base_args() };
        let ran = home.run_with(&args, vec![], Raise::Before, home.home());
        assert_eq!(ran.exit(), Exit::Interrupted);
        assert!(ran.err.contains("[엔진 오류] KeyboardInterrupt: Ctrl+C 로 멈췄다: 처분 선언 전(기록 변경 0)"), "{}", ran.err);
        assert_eq!(std::fs::read(home.record_path()).unwrap(), before);
    }

    /// 자리 3 — 감시 시작, 첫 띄우기 앞(E2): 스폰 전 중단 마감, 환불, 호출 0, 130.
    #[test]
    fn interrupt_before_launch_refunds_and_exits_130() {
        let home = ReviewFlow::new("ar-int3");
        let ran = home.run_with(&accounted("R-w"), vec![answers(PASS)], Raise::AtWatchStart, home.home());
        assert_eq!(ran.exit(), Exit::Interrupted);
        assert!(ran.err.contains("라운드 예약 환불: 리뷰 집계 티켓 R-w — 스폰 전 예외 KeyboardInterrupt(으)로 호출 없이 중단했습니다"), "{}", ran.err);
        assert!(ran.err.ends_with("[엔진 오류] KeyboardInterrupt: Ctrl+C 로 멈췄다: 리뷰어를 띄우기 전(호출 0, 라운드 예약 환불)\n"));
        assert_eq!((ran.launches, home.count("R-w"), home.spent()), (0, 0, 0));
        assert_eq!(home.raw_rows(None)[0].get("rc").and_then(JValue::as_int), Some(1), "스폰 전 중단 마감");
    }

    /// 자리 4 — 자식 실행 중: 트리 끊음, raw 미마감, 예약은 미완으로 남는다(Python `test_killed_main_leaves_machine_counted_unfinished_record`).
    #[test]
    fn interrupt_during_the_child_leaves_an_unfinished_reservation() {
        let home = ReviewFlow::new("ar-int4");
        let ran = home.run_with(&accounted("R-c"), vec![Script::Hang { stdout: String::new(), stderr: String::new(), events_at: vec![] }], Raise::AtLaunch, home.home());
        assert_eq!(ran.exit(), Exit::Interrupted);
        assert!(ran.err.contains("[엔진 오류] KeyboardInterrupt: Ctrl+C 로 멈췄다: 리뷰어 실행 중(raw "), "{}", ran.err);
        assert_eq!((home.count("R-c"), home.spent(), home.rounds("R-c").len()), (1, 1, 0));
        assert_eq!(home.raw_rows(None)[0].get("finished_at"), None);
    }

    /// 자리 5 — 명령 끝: 돌려받기 커밋 뒤 깃발이 서도 할 일을 끝내고 130.
    #[test]
    fn interrupt_at_the_end_keeps_the_work_and_exits_130() {
        let home = ReviewFlow::new("ar-int5");
        home.ticket("T-0001", "open", "touches:\n  - work/code_1/x.py\n", "본문\n");
        let reply = format!("{PASS}\n```pm-review-v1\n{{\"version\": 3, \"findings\": [], \"confirmations\": []}}\n```\n");
        let ran = home.run_with(&AdditionalReviewArgs { ticket: some("T-0001"), ..base_args() }, vec![answers(&reply)], Raise::AfterGit(&["commit"]), home.home());
        assert_eq!(ran.exit(), Exit::Interrupted);
        assert!(ran.err.contains("[additional-reviewer] 라운드 돌려받음: T-0001 additional-reviewer[1] → "), "{}", ran.err);
        assert!(ran.err.ends_with("[엔진 오류] KeyboardInterrupt: Ctrl+C 를 받았다: 명령은 끝까지 돌았다(출력과 기록은 그대로다)\n"), "{}", ran.err);
        assert_eq!(home.rounds("T-0001").len(), 1);
    }

    /// 깃발이 선 뒤 오류로 끝나도 130 이고 오류 줄 뒤에 명령 끝 글이다(10장).
    #[test]
    fn an_error_after_the_flag_still_exits_130() {
        let home = ReviewFlow::new("ar-int6");
        home.seed_records(r#"{"wave": "x"}"#);
        let ran = home.run_with(&accounted("R-e"), vec![], Raise::Before, home.home());
        assert_eq!(ran.exit(), Exit::Interrupted);
        assert!(ran.err.contains("[엔진 오류] ValueError: 리뷰 라운드 기록 형식 오류: "), "{}", ran.err);
        assert!(ran.err.ends_with("[엔진 오류] KeyboardInterrupt: Ctrl+C 를 받았다: 명령은 끝까지 돌았다(출력과 기록은 그대로다)\n"), "{}", ran.err);
    }

    /// D9 — 마감 쓰기 실패(기록 임시 자리가 폴더)는 경고가 아니라 엔진 오류다. 요약은 이미 찍혔고 예약은 미완으로 남는다(Python
    /// `test_lock_failure_at_finish_keeps_the_verdict_exit_code`·`test_a_spawned_run_is_not_refunded_when_the_finalization_save_fails`).
    #[test]
    fn finish_write_failure_is_an_engine_error() {
        let home = ReviewFlow::new("ar-d9");
        let tmp = PathBuf::from(format!("{}.tmp", home.record_path().display()));
        let blocker = tmp.clone();
        // 예약 저장 뒤(띄울 때) 임시 자리를 폴더로 막는다.
        let ran = run_with_hook(&home, &accounted("R-9"), vec![answers(PASS)], Box::new(move |_: &crate::process::SpawnSpec| std::fs::create_dir_all(&blocker).unwrap()));
        assert!(ran.engine_error().starts_with("[엔진 오류] "), "{}", ran.engine_error());
        assert!(ran.out.contains("종합 판정: 통과"), "요약은 찍혔다");
        std::fs::remove_dir(&tmp).unwrap();
        assert_eq!((home.count("R-9"), home.rounds("R-9").len()), (1, 0), "미마감 예약");
    }


    fn harness_conf(harness: &str, model: &str) -> String {
        format!("additional_reviewer.harness={harness}\nadditional_reviewer.model={model}\nadditional_reviewer.paths=x.py\n")
    }

    /// opencode 구조화 회신 wire.
    fn opencode_reply(text: &str) -> Script {
        Script::ok(&format!(
            "{{\"type\": \"step_start\", \"sessionID\": \"ses_1\", \"part\": {{\"type\": \"step-start\"}}}}\n{{\"type\": \"text\", \"sessionID\": \"ses_1\", \"part\": {{\"type\": \"text\", \"text\": {}}}}}\n",
            dumps_str(text)
        ))
    }

    fn reservation_row(home: &ReviewFlow, review_ticket: &str) -> JValue {
        match home.entry_field(review_ticket, "records") {
            Some(JValue::Arr(rows)) => rows[0].clone(),
            other => panic!("예약 행 없음: {other:?}"),
        }
    }

    /// Python `test_internal_patch_size_changes_hash_without_changing_prompt`·`test_reviewer_call_has_no_change_size_cap` — 프롬프트는 diff 좌표만
    /// 싣는다. diff 본문 크기(약 2.6MB)는 대상 지문만 바꾸고 프롬프트는 같으며 크기 상한 없이 부른다.
    #[test]
    fn patch_size_changes_the_fingerprint_not_the_prompt() {
        let home = ReviewFlow::new("ar-size");
        let small = home.run(&accounted("R-z"), vec![answers(PASS)]);
        std::fs::write(home.flow.tree.join("x.py"), format!("x = 2\n# {}\n", "x".repeat(2_682_927))).unwrap();
        let large = home.run(&accounted("R-z"), vec![answers(PASS)]);
        assert_eq!(large.exit(), Exit::Success, "{}", large.err);
        assert_eq!(small.specs[0].stdin, large.specs[0].stdin, "프롬프트는 같다");
        let revs: Vec<String> = match home.entry_field("R-z", "records") {
            Some(JValue::Arr(rows)) => rows.iter().map(|row| row.get("target_rev").and_then(JValue::as_str).unwrap().to_string()).collect(),
            other => panic!("{other:?}"),
        };
        assert!(revs[0].starts_with("sha256:") && revs[0] != revs[1], "{revs:?}");
    }

    /// Python `test_round_records_keep_must_fix_texts_for_audit`·`test_a_real_reservation_records_the_deadline_in_the_record` — 예약 행은 마감 시각을
    /// 싣고, 마감 행은 must-fix 항목 글을 감사용으로 남긴다.
    #[test]
    fn reservation_rows_keep_the_deadline_and_the_must_fix_texts() {
        let home = ReviewFlow::new("ar-audit");
        let two = "판정: 반려\n\n**must-fix** (반드시 수정):\n- 결함 1\n- 결함 2\n";
        assert_eq!(home.run(&accounted("R-a"), vec![answers(two)]).exit(), Exit::Rejected);
        let row = reservation_row(&home, "R-a");
        assert_eq!(home.rounds("R-a")[0].get("must_fix").and_then(JValue::as_int), Some(2));
        assert_eq!(row.get("must_fix_items"), Some(&JValue::Arr(vec![JValue::Str("결함 1".into()), JValue::Str("결함 2".into())])));
        assert_eq!(row.get("deadline").and_then(JValue::as_str), Some("2026-12-10T01:00:00+00:00"), "{row:?}");
    }

    /// 진행 중 예약(Python `test_second_concurrent_reservation_is_refused_before_sending`·`test_timed_out_reservation_does_not_lock_the_convergence_check`·
    /// `test_refunded_reservation_does_not_hold_the_cap`·`test_review_ticket_without_a_record_is_untouched`).
    #[test]
    fn inflight_reservations_hold_the_cap_until_their_deadline() {
        let home = ReviewFlow::new("ar-inflight");
        home.add_conf("additional_reviewer.rounds_max=1");
        let row = |deadline: &str| format!(r#"{{"R-c": {{"count": 1, "sequence": 1, "records": [{{"id": "a", "number": 1, "sequence": 1, "started_at": "2026-12-09T23:59:00+00:00", "target_rev": null, "deadline": "{deadline}"}}], "rounds": []}}, "R-other": {{"count": 0, "records": [], "rounds": []}}}}"#);
        home.seed_records(&row("2026-12-10T01:00:00+00:00"));
        let live = home.run(&accounted("R-c"), vec![answers(PASS)]);
        assert_eq!((live.exit(), live.launches), (Exit::RoundLimitExceeded, 0), "{}", live.err);
        home.seed_records(&row("2026-12-09T01:00:00+00:00"));
        let other_before = home.records().get("R-other").cloned();
        let stale = home.run(&accounted("R-c"), vec![answers(PASS)]);
        assert_eq!(stale.exit(), Exit::Success, "시간이 지난 예약은 상한을 쥐지 않는다: {}", stale.err);
        assert_eq!(home.records().get("R-other").cloned(), other_before, "다른 리뷰 집계 티켓 항목은 그대로");
        let refunded = ReviewFlow::new("ar-inflight-refund");
        refunded.add_conf("additional_reviewer.rounds_max=1");
        assert_eq!(refunded.run(&accounted("R-r"), vec![not_found()]).exit(), Exit::Rejected);
        assert_eq!(refunded.run(&accounted("R-r"), vec![answers(PASS)]).exit(), Exit::Success, "환불된 예약은 상한을 쥐지 않는다");
    }

    /// 환불과 세션 예산 세대(Python `test_refund_keeps_the_session_budget_start_when_earlier_sends_exist`·
    /// `test_refund_skips_a_session_budget_that_was_reset_mid_flight`).
    #[test]
    fn refunds_respect_the_session_budget_generation() {
        let home = ReviewFlow::new("ar-generation");
        assert_eq!(home.run(&accounted("R-1"), vec![answers(PASS)]).exit(), Exit::Success);
        let wave = home.records().get("wave").cloned().unwrap();
        assert_eq!(home.run(&accounted("R-1"), vec![not_found()]).exit(), Exit::Rejected);
        assert_eq!(home.records().get("wave").cloned().unwrap(), wave, "앞 호출의 시작 시각과 spent 가 남는다");
        let path = home.record_path();
        let reset = move |_: &crate::process::SpawnSpec| {
            let text = std::fs::read_to_string(&path).unwrap();
            let mut records = loads(&text).unwrap();
            if let JValue::Obj(pairs) = &mut records {
                for (key, value) in pairs.iter_mut() {
                    if key == "wave" {
                        *value = loads(r#"{"id": "other", "started": null, "spent": 0}"#).unwrap();
                    }
                }
            }
            crate::review_rounds::write_records(&path, &records).unwrap();
        };
        let ran = run_with_hook(&home, &accounted("R-2"), vec![not_found()], Box::new(reset));
        assert_eq!(ran.exit(), Exit::Rejected, "{}", ran.err);
        assert_eq!(home.records().get("wave").and_then(|wave| wave.get("spent")).and_then(JValue::as_int), Some(0), "다른 세대는 환불하지 않는다");
        assert_eq!(home.count("R-2"), 0);
    }

    /// Python `test_a_nul_argv_rejected_before_the_child_refunds_and_the_next_call_still_runs` — 자식 앞 거절(NUL)도 환불이고 다음 호출은 돈다.
    #[test]
    fn nul_argv_refunds_and_the_next_call_runs() {
        let home = ReviewFlow::new("ar-nul");
        let nul = Script::Launch(|| LaunchError::Nul { place: "argv[2]".into() });
        assert_eq!(home.run(&accounted("R-n"), vec![nul]).exit(), Exit::Rejected);
        assert_eq!((home.count("R-n"), home.spent()), (0, 0));
        assert_eq!(home.run(&accounted("R-n"), vec![answers(PASS)]).exit(), Exit::Success);
        assert_eq!(home.count("R-n"), 1);
    }

    /// Python `test_a_second_attempt_launch_failure_still_charges_the_first_spawn` — opencode 첫 사건 감시가 재시도한 뒤의 기동 실패는 앞에서 자식이
    /// 떴으므로 예약을 쓴다.
    #[test]
    fn a_second_attempt_launch_failure_still_charges_the_first_spawn() {
        let home = ReviewFlow::new("ar-retry");
        home.conf(&harness_conf("opencode", "prov/m"));
        let scripts = vec![Script::Hang { stdout: String::new(), stderr: String::new(), events_at: vec![] }, Script::Launch(|| LaunchError::NotFound { name: "opencode".into() })];
        let ran = home.run(&accounted("R-o"), scripts);
        assert_eq!(ran.exit(), Exit::Rejected, "{}", ran.err);
        assert_eq!(ran.launches, 2);
        assert_eq!((home.count("R-o"), home.spent()), (1, 1));
    }

    /// Python `test_opencode_prompt_file_is_0600_and_removed_after_success_and_failure` — opencode 프롬프트 전달 파일은 소유자 전용이고 성공·실패
    /// 뒤 지운다.
    #[test]
    fn opencode_prompt_file_is_private_and_removed() {
        let home = ReviewFlow::new("ar-ocfile");
        home.conf(&harness_conf("opencode", "prov/m"));
        for script in [opencode_reply(PASS), Script::Exit { rc: 2, stdout: String::new(), stderr: "boom\n".into(), events_at: vec![0.0], exit_at: 0.0 }] {
            let seen: std::rc::Rc<std::cell::RefCell<Vec<(PathBuf, u32)>>> = Default::default();
            let record = std::rc::Rc::clone(&seen);
            let hook = move |spec: &crate::process::SpawnSpec| {
                let index = spec.argv.iter().position(|arg| arg == "--file").unwrap();
                let path = PathBuf::from(&spec.argv[index + 1]);
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::metadata(&path).unwrap().permissions().mode() & 0o777
                };
                #[cfg(not(unix))]
                let mode = 0o600;
                record.borrow_mut().push((path, mode));
            };
            let _ = run_with_hook(&home, &opt_out(), vec![script], Box::new(hook));
            let (path, mode) = seen.borrow()[0].clone();
            assert_eq!(mode, 0o600);
            assert!(!path.exists(), "전달 파일은 지운다: {}", path.display());
        }
    }

    /// Python `test_unexpected_failure_preparing_the_reviewer_environment_refunds_too` — 자식 환경 준비 실패(필수 키 PATH 없음)는 띄우기 앞이라
    /// 환불 뒤 엔진 오류다(git 은 따로 둔 환경으로 돈다).
    #[test]
    fn environment_preparation_failure_refunds() {
        let mut home = ReviewFlow::new("ar-env");
        let pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = home.env.iter().filter(|(k, _)| *k != "PATH").map(|(k, v)| (k.to_os_string(), v.to_os_string())).collect();
        home.git_env = Some(std::mem::replace(&mut home.env, Env::from_pairs(pairs)));
        let ran = home.run(&accounted("R-e"), vec![answers(PASS)]);
        assert!(ran.engine_error().starts_with("[엔진 오류] "), "{}", ran.engine_error());
        assert_eq!((ran.launches, home.count("R-e"), home.spent()), (0, 0, 0));
        assert!(ran.err.contains("라운드 예약 환불: 리뷰 집계 티켓 R-e — 스폰 전 예외 "), "{}", ran.err);
    }

    /// Python `test_prompt_file_cleanup_failure_is_loud_and_does_not_mask_the_result` 를 바꿔 옮김 — 전달 파일 폴더를 읽기 전용으로 만들어 지우기가
    /// 실패해도 요약 판정과 raw 는 그대로이고 남은 경로를 말한다. 종료 코드는 R4-07 D15 대로 1 이다(Unix).
    #[cfg(unix)]
    #[test]
    fn opencode_prompt_file_cleanup_failure_does_not_mask_the_result() {
        use std::os::unix::fs::PermissionsExt;
        let home = ReviewFlow::new("ar-occlean");
        home.conf(&harness_conf("opencode", "prov/m"));
        let locked: std::rc::Rc<std::cell::RefCell<Option<PathBuf>>> = Default::default();
        let record = std::rc::Rc::clone(&locked);
        let hook = move |spec: &crate::process::SpawnSpec| {
            let index = spec.argv.iter().position(|arg| arg == "--file").unwrap();
            let dir = PathBuf::from(&spec.argv[index + 1]).parent().unwrap().to_path_buf();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
            *record.borrow_mut() = Some(dir);
        };
        let ran = run_with_hook(&home, &opt_out(), vec![opencode_reply(PASS)], Box::new(hook));
        let dir = locked.borrow().clone().unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(ran.out.contains("종합 판정: 통과\n"), "판정은 그대로: {}", ran.out);
        assert!(ran.err.contains("경고: opencode 합성 프롬프트 삭제 실패 — 잔존 가능 경로: ") && ran.err.contains("오류: opencode 전달 파일 정리 실패 — 잔존 경로: "), "{}", ran.err);
        assert_eq!(ran.exit(), Exit::Rejected, "R4-07 D15: 전달 잔재는 종료 1(Python 은 0)");
        assert_eq!(home.raw_rows(None)[0].get("rc").and_then(JValue::as_int), Some(0));
    }

    /// D9·Python `test_a_proven_no_spawn_refunds_when_the_finalization_save_fails` 를 바꿔 옮김 — 자식 없음의 환불 저장이 실패하면 경고가 아니라
    /// 엔진 오류이고 예약은 미완으로 남는다.
    #[test]
    fn a_failing_refund_save_is_an_engine_error() {
        let home = ReviewFlow::new("ar-refund-save");
        let blocker = PathBuf::from(format!("{}.tmp", home.record_path().display()));
        let hook_blocker = blocker.clone();
        let ran = run_with_hook(&home, &accounted("R-f"), vec![not_found()], Box::new(move |_: &crate::process::SpawnSpec| std::fs::create_dir_all(&hook_blocker).unwrap()));
        assert!(ran.engine_error().starts_with("[엔진 오류] "), "{}", ran.engine_error());
        std::fs::remove_dir(&blocker).unwrap();
        assert_eq!(home.count("R-f"), 1, "환불이 저장되지 않아 미완 예약");
    }

    /// Python `test_a_proven_no_spawn_refunds_and_stays_loud_when_raw_bookkeeping_dies` 를 바꿔 옮김 — 기동 실패 뒤 raw 기록 마감이 실패하면 그
    /// 실패는 띄우기 앞 실패로 환불한 뒤 엔진 오류로 드러난다(자식이 없었다).
    #[test]
    fn raw_bookkeeping_failure_after_a_launch_failure_is_loud() {
        let home = ReviewFlow::new("ar-raw-dies");
        let raw = home.home().join(".project_manager/.local/raw_outputs.json");
        let blocker = PathBuf::from(format!("{}.tmp", raw.display()));
        let hook_blocker = blocker.clone();
        let ran = run_with_hook(&home, &accounted("R-w"), vec![not_found()], Box::new(move |_: &crate::process::SpawnSpec| std::fs::create_dir_all(&hook_blocker).unwrap()));
        std::fs::remove_dir(&blocker).unwrap();
        // 폴더 자리에 파일 쓰기 — Linux 는 `IsADirectoryError`, Windows 는 `PermissionError`(OS 로 가른다).
        let kind = if cfg!(windows) { "PermissionError" } else { "IsADirectoryError" };
        assert!(ran.engine_error().starts_with(&format!("[엔진 오류] {kind}: ")), "{}", ran.engine_error());
        assert!(ran.err.contains(&format!("라운드 예약 환불: 리뷰 집계 티켓 R-w — 스폰 전 예외 {kind}(으)로 호출 없이 중단했습니다")), "{}", ran.err);
        assert_eq!((home.count("R-w"), home.spent()), (0, 0));
    }

    /// 유도한 리뷰 집계 티켓(Python `test_ticket_only_run_is_recorded_under_the_derived_review_ticket`·`test_summary_block_names_the_derived_review_ticket`·
    /// `test_derived_review_ticket_spends_the_session_budget_too`·`test_derived_review_ticket_hits_the_convergence_cap_like_an_explicit_one`·
    /// `test_pre_spawn_notice_is_conditional_not_a_sent_claim`·`test_explicit_review_ticket_wins_over_the_ticket`·`test_explicit_review_ticket_run_is_unchanged`·
    /// `test_dry_run_with_a_derived_review_ticket_records_nothing`·`test_dry_run_notice_does_not_claim_this_run_is_recorded`·
    /// `test_empty_diff_does_not_claim_the_derived_review_ticket_was_recorded`).
    #[test]
    fn derived_review_ticket_accounting() {
        let home = ReviewFlow::new("ar-derived");
        home.add_conf("additional_reviewer.rounds_max=1");
        home.ticket("T-0001", "open", "touches:\n  - work/code_1/x.py\n", "본문\n");
        let ticket = || AdditionalReviewArgs { ticket: some("T-0001"), ..base_args() };
        let dry = home.run(&AdditionalReviewArgs { dry_run: true, ..ticket() }, vec![]);
        assert!(dry.err.contains("리뷰 집계 티켓 자동 유도: --review-ticket T-0001 (--ticket 값에서 유도 — 미리보기라"), "{}", dry.err);
        assert!(!home.record_path().exists(), "미리보기는 기록하지 않는다");
        let ran = home.run(&ticket(), vec![answers(&review_block(&[]))]);
        assert_eq!(ran.exit(), Exit::Success, "{}", ran.err);
        assert!(ran.err.contains("리뷰 집계 티켓 자동 유도: --review-ticket T-0001 (--ticket 값에서 유도 — 이 실행이 리뷰어를 부르면 라운드 집계가"), "조건형 안내: {}", ran.err);
        assert!(ran.out.contains("리뷰 집계 티켓: T-0001\n"));
        assert_eq!((home.count("T-0001"), home.spent()), (1, 1));
        let capped = home.run(&ticket(), vec![answers(PASS)]);
        assert_eq!((capped.exit(), capped.launches), (Exit::RoundLimitExceeded, 0), "유도한 리뷰 집계 티켓도 상한을 탄다");
        let explicit = home.run(&AdditionalReviewArgs { review_ticket: some("R-x"), ..ticket() }, vec![answers(&review_block(&[]))]);
        assert_eq!(explicit.exit(), Exit::Success, "{}", explicit.err);
        assert!(!explicit.err.contains("자동 유도") && explicit.out.contains("리뷰 집계 티켓: R-x\n"));
        assert_eq!((home.count("R-x"), home.count("T-0001")), (1, 1), "명시 값이 이긴다");
        std::fs::write(home.flow.tree.join("x.py"), "x = 1\n").unwrap();
        let before = std::fs::read(home.record_path()).unwrap();
        let empty = home.run(&AdditionalReviewArgs { review_ticket: some("R-e"), ..ticket() }, vec![]);
        assert!(empty.err.contains("오류: 리뷰할 diff 가 없습니다"), "{}", empty.err);
        assert_eq!(std::fs::read(home.record_path()).unwrap(), before, "빈 diff 는 기록하지 않는다");
    }

    /// D12·D18 — 설정 파일 자리가 폴더면(읽기 실패) 조회도 실행도 기본값으로 넘어가지 않고 엔진 오류다.
    #[test]
    fn unreadable_local_conf_is_an_engine_error_on_both_surfaces() {
        let home = ReviewFlow::new("ar-d12");
        let conf = home.home().join(".project_manager/local.conf");
        std::fs::remove_file(&conf).unwrap();
        std::fs::create_dir_all(&conf).unwrap();
        for args in [AdditionalReviewArgs { rounds_report: true, ..base_args() }, accounted("R-c")] {
            let ran = home.run(&args, vec![answers(PASS)]);
            assert!(ran.engine_error().starts_with("[엔진 오류] "), "{}", ran.engine_error());
            assert!(!ran.out.contains("예산 24"), "기본 예산으로 표시하지 않는다");
            assert_eq!(ran.launches, 0);
        }
    }

    /// D7 — diff 대상 저장소 `.local` 의 옛 기록 항목은 읽지 않는다(소유 PM 홈 기록만 센다).
    #[test]
    fn records_in_the_diff_repository_are_not_inherited() {
        let home = ReviewFlow::new("ar-d7");
        let old = home.flow.tree.join(".project_manager/.local/review_rounds.json");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, r#"{"R-1": {"count": 2, "rounds": [{"verdict": 1, "must_fix": 1}, {"verdict": 1, "must_fix": 1}]}}"#).unwrap();
        let ran = home.run(&accounted("R-1"), vec![answers(PASS)]);
        assert_eq!(ran.exit(), Exit::Success, "옛 자리의 두 라운드는 상한에 들지 않는다: {}", ran.err);
        assert_eq!(home.count("R-1"), 1);
        assert!(old.is_file(), "옛 자리 파일은 건드리지 않는다");
    }

    /// D17 — 쉼표 경로 존재 확인에서 `NotFound`·`NotADirectory` 밖의 OS 오류(링크 고리)는 없음으로 보지 않고 엔진 오류다(Unix).
    #[cfg(unix)]
    #[test]
    fn comma_path_os_error_other_than_missing_is_an_engine_error() {
        let home = ReviewFlow::new("ar-d17");
        std::fs::write(home.flow.tree.join("x.py"), "x = 1\n").unwrap();
        let looped = home.flow.tree.join("loop");
        std::os::unix::fs::symlink(&looped, &looped).unwrap();
        let ran = home.run(&AdditionalReviewArgs { paths: Some(vec![format!("{}/x.py,y.py", crate::paths::display(&looped))]), ..accounted("R-l") }, vec![]);
        assert!(ran.engine_error().starts_with("[엔진 오류] RuntimeError: Symlink loop from "), "{}", ran.engine_error());
        assert_eq!(ran.launches, 0);
    }

    /// F-002·T4(Python `test_knob_conf_run_names_no_retired_key`·`test_no_entry_carries_an_optin_prompt_or_force_flag`·
    /// `test_role_rename_keeps_transport_identifiers_and_history` 의 이름 부재 몫을 목록 하나로 합침) — 노브 두 키를 쓴 설정으로 미리보기,
    /// opt-out 통과 실행, 조회를 돌려 표준 출력·오류 어디에도 폐지한 키·플래그 이름이 없다. `--ack-rounds` 는 미완 상한 안내가 폐지 사실을
    /// 알리는 글이라 목록에 넣지 않는다.
    #[test]
    fn reviewer_texts_name_no_retired_flag_or_key() {
        const RETIRED: [&str; 9] = [
            "additional_reviewer_round_limit",
            "additional_reviewer_wave_budget",
            "additional_reviewer_enabled",
            "additional_reviewer.round_limit",
            "additional_reviewer.wave_budget",
            "additional_reviewer.enabled",
            "--confirm-fix",
            "--into",
            "--force",
        ];
        let home = ReviewFlow::new("ar-retired");
        home.add_conf("additional_reviewer.incomplete_rounds_max=3");
        home.add_conf("additional_reviewer.session_budget=5");
        let runs = [
            home.run(&AdditionalReviewArgs { dry_run: true, ..accounted("R-t") }, vec![]),
            home.run(&opt_out(), vec![answers(PASS)]),
            home.run(&accounted("R-t"), vec![answers(PASS)]),
            home.run(&AdditionalReviewArgs { rounds_report: true, ..base_args() }, vec![]),
        ];
        for ran in &runs {
            assert!(matches!(ran.result, Ok(Exit::Success)), "{}", ran.err);
            for name in RETIRED {
                assert!(!ran.out.contains(name) && !ran.err.contains(name), "{name}: {}{}", ran.out, ran.err);
            }
        }
        assert!(runs[3].out.contains("리뷰 집계 티켓 R-t: count=1"), "조회가 실제 기록을 보였다: {}", runs[3].out);
    }

    /// 띄울 때 할 일을 거는 실행(마감 실패 재현).
    fn run_with_hook(home: &ReviewFlow, args: &AdditionalReviewArgs, scripts: Vec<Script>, hook: Box<dyn FnMut(&crate::process::SpawnSpec)>) -> Ran {
        let (out, err) = (Memory::default(), Memory::default());
        let sink = |memory: &Memory| Sink { writer: Box::new(memory.clone()), terminal: false, encoding: Encoding::Utf8 };
        let printer = Out::new(sink(&out), sink(&err));
        let git = RealGit::new(&home.env).unwrap();
        let ctx = Ctx { home: home_at(home.home(), None, None).unwrap(), cwd: home.home(), env: &home.env, git: &git, out: &printer, clock: &FIXED_CLOCK };
        let launchers = FakeLaunchers::new(scripts);
        *launchers.on_launch.borrow_mut() = Some(hook);
        let mut log = |_: &str| {};
        let mut rt = Runtime { launchers: &launchers, clock: launchers.clock.as_ref(), interrupt: None, log: &mut log };
        let result = additional_reviewer(&ctx, args, &mut rt);
        printer.flush();
        let specs = launchers.specs();
        Ran { result, out: out.text(), err: err.text(), launches: specs.len(), specs }
    }

    /// D13 — `.git` 없는 대여 슬롯을 엔진 저장소로 쓰면 git 0회로 엔진 오류(Python M2 `slot_nogit_engine_dry`).
    #[test]
    fn engine_slot_without_git_is_an_engine_error() {
        let home = ReviewFlow::new("ar-d13");
        let broken = home.home().join("work/code_2");
        std::fs::create_dir_all(broken.join(".project_manager")).unwrap();
        let leases = home.home().join(".project_manager/.local/worktree-leases.json");
        std::fs::write(&leases, r#"{"leases": [{"slot": "work/code_1", "state": "leased"}, {"slot": "work/code_2", "state": "leased"}], "tasks": []}"#).unwrap();
        let ran = home.run_with(&AdditionalReviewArgs { dry_run: true, ..opt_out() }, vec![], Raise::Never, &broken);
        assert!(ran.engine_error().contains("슬롯 'work/code_2' 의 폴더 "), "{}", ran.engine_error());
        assert_eq!(ran.launches, 0);
    }

    /// 없는 base 는 git 실패 글 `오류: git diff 실패 (rc=…)` 와 종료 1.
    #[test]
    fn missing_base_is_a_git_failure_refusal() {
        let home = ReviewFlow::new("ar-base");
        let ran = home.run(&AdditionalReviewArgs { base: "no-such-ref".into(), paths: Some(vec![crate::paths::display(&home.flow.tree.join("x.py"))]), ..accounted("R-b") }, vec![]);
        assert_eq!(ran.exit(), Exit::Rejected, "{}", ran.err);
        assert!(ran.err.contains("\n오류: git diff 실패 (rc=128): "), "{}", ran.err);
    }

    /// 무진행 시간 초과·rc 1 의 부분 출력은 자식이 있었으니 예약을 쓴다(Python `test_a_post_spawn_failure_is_never_refunded_whatever_its_type`·
    /// `test_malformed_wire_does_not_send_the_operator_down_the_auth_path`(인증 안내 없이 추출 실패로 말한다)·
    /// `test_a_whitespace_only_reply_takes_the_fail_loud_extraction_path`).
    #[test]
    fn whitespace_reply_and_extraction_failure_are_failures_not_passes() {
        let home = ReviewFlow::new("ar-ws");
        let ran = home.run(&accounted("R-w"), vec![answers("   \n")]);
        assert_eq!(ran.exit(), Exit::Rejected);
        assert!(ran.out.contains("종합 판정: 판정 불명확 (PM 확인 필요)") || ran.out.contains("종합 판정: codex 실패"), "{}", ran.out);
        let garbage = home.run(&accounted("R-g"), vec![Script::ok("this is not json\n")]);
        assert_eq!(garbage.exit(), Exit::Rejected);
        assert!(garbage.out.contains("  ⚠ 회신 추출 실패 — 하네스 wire 에서 최종 회신을 찾지 못했습니다"), "{}", garbage.out);
        assert!(garbage.out.contains("  사유: 하네스 wire 에서 최종 회신 텍스트를 추출하지 못했습니다"));
        assert_eq!((home.count("R-g"), home.spent()), (1, 2), "자식이 있었으니 환불 없음");
    }

    /// 두 리뷰 집계 티켓 예약은 서로의 집계를 건드리지 않는다(Python `test_free_form_review_ticket_names_still_work`·`test_record_written_to_local_scratch`·
    /// `test_refused_run_leaves_no_review_ticket_entry_in_the_record`).
    #[test]
    fn free_form_names_and_the_record_place() {
        let home = ReviewFlow::new("ar-free");
        assert_eq!(home.run(&accounted("임의 이름"), vec![answers(PASS)]).exit(), Exit::Success);
        assert_eq!(home.count("임의 이름"), 1);
        assert!(home.record_path().starts_with(home.home().join(".project_manager/.local")));
        assert!(home.home().join(".project_manager/.local/release-must-fix").is_file());
    }
}
