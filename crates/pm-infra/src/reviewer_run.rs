//! 추가 리뷰어 실행과 결과 수합 (Python `app/reviewer_run.py`): 자식 환경, raw 자리·기록 시작, 전달 준비, 감시 실행, 전달 정리, 회신
//! 읽기, raw 쓰기, 기록 마감(설계 표 6-3).
//!
//! 리뷰어 결과(rc ≠ 0, 시간 초과, 기동 실패)는 raw 에 남는 값이고, 엔진 실패(설정, raw·기록 쓰기)는 오류다. 오류마다 자식이 떴는지
//! (`started`)를 함께 돌려줘 부르는 쪽(R4-11)이 라운드 환불을 정한다. 자식이 뜨기 전에 끝나면 먼저 차지한 raw 자리와 미마감 행을 스폰
//! 전 중단 글로 닫는다. 자식 실행 중 Ctrl+C 는 raw 와 기록을 쓰지 않는다(미마감이 kill 증거). Python 의 `run_fn` 주입과 `on_no_spawn`
//! 은 옮기지 않았다(C4).

use crate::ctx::Ctx;
use crate::harness::contract::{extract_harness_result, with_harness_runtime_role};
use crate::harness::delegate_env::child_env;
use crate::harness::delegate_run::{usage_value, Runtime};
use crate::harness::reviewer_run::{run_reviewer, ReviewerRun, ReviewerRunError, ReviewerSettings};
use crate::raw_output::{finish_raw_record, start_raw_record, RawFinish, RawRecordError, RawStart};
use crate::reviewer_raw::{abort_pre_spawn, finish_transport, prepare_transport, reserve_review_raw, review_raw_storage, write_review_raw, PreSpawnAbort};
use crate::reviewer_target::ReviewerTarget;
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use pm_core::reviewer_result::{detect_output_contamination, parse_verdict, OutputContamination, Verdict, REVIEWER_ROLE};
use pm_pycompat::pyjson::JValue;
use std::path::{Path, PathBuf};

/// 기록 행의 surface 와 attempt.
const RECORD_SURFACE: &str = "additional-reviewer";
const RECORD_ATTEMPT: &str = "primary";
/// 감시 중 Ctrl+C 가 자식 앞에서 왔을 때의 중단 사유(Python `KeyboardInterrupt` 의 `종류: 글`).
const INTERRUPT_REASON: &str = "KeyboardInterrupt: ";

/// 리뷰 한 번의 입력.
pub struct ReviewRequest<'a> {
    pub target: &'a ReviewerTarget,
    pub settings: &'a ReviewerSettings,
    pub prompt: &'a str,
    /// 해소한 diff 뿌리(자식의 작업 폴더).
    pub cwd: &'a Path,
    pub pm_home: &'a Path,
    pub output_dir: Option<&'a Path>,
    pub local_conf_path: Option<&'a Path>,
    pub resolved_profile: Option<&'a str>,
}

/// 리뷰 결과(Python 결과 사전).
#[derive(Clone, Debug)]
pub struct ReviewOutcome {
    pub reviewer: String,
    pub ok: bool,
    /// 표시 글(`combined`) — raw 에 쓴 본문.
    pub output: String,
    /// 판정에 들어간 회신(구조화 회신을 뽑은 글, 실패한 실행이면 stdout 그대로).
    pub answer: String,
    pub log: String,
    pub reply_extraction_failed: bool,
    pub verdict: Verdict,
    pub contamination: OutputContamination,
    pub file: PathBuf,
    pub started: bool,
    /// 정리하지 못한 opencode 전달 파일의 사유(D15). 있으면 R4-11 이 실패로 끝낸다.
    pub transport_residue: Option<String>,
}

impl ReviewOutcome {
    pub fn failed(&self) -> bool {
        !self.ok
    }

    /// 오염된 출력은 반려도 아니다.
    pub fn any_must_fix(&self) -> bool {
        self.ok && self.verdict.has_must_fix && !self.contamination.contaminated()
    }

    pub fn all_pass(&self) -> bool {
        self.ok && self.verdict.has_pass && !self.verdict.has_must_fix && !self.contamination.contaminated()
    }
}

/// 결과 밖 실패.
#[derive(Debug)]
pub enum ReviewRunError {
    /// 자식 없음. raw 자리가 있었으면 스폰 전 중단 글로 마감했다.
    BeforeSpawn(EngineError),
    /// 감시 중 Ctrl+C. 자식이 있었으면 raw·기록을 쓰지 않았다.
    Interrupted { child_existed: bool, raw_path: PathBuf },
    /// 자식 뒤 raw·기록 쓰기 실패.
    AfterSpawn(EngineError),
}

impl ReviewRunError {
    /// 자식이 떴는가(라운드 환불 판정).
    pub fn started(&self) -> bool {
        match self {
            ReviewRunError::BeforeSpawn(_) => false,
            ReviewRunError::Interrupted { child_existed, .. } => *child_existed,
            ReviewRunError::AfterSpawn(_) => true,
        }
    }
}

fn reason(error: &EngineError) -> String {
    format!("{}: {}", error.kind, error.detail)
}

/// 스폰 전 중단으로 닫고 `BeforeSpawn` 을 돌려준다. 닫기가 실패하면 그 실패가 올라가고 원래 실패는 원인으로 붙는다(Python 은 닫기 예외가
/// 원래 예외를 대신한다).
fn abort_before_spawn(ctx: &Ctx, abort: &PreSpawnAbort, error: EngineError) -> ReviewRunError {
    match abort_pre_spawn(ctx, abort, &reason(&error)) {
        Ok(()) => ReviewRunError::BeforeSpawn(error),
        Err(closing) => ReviewRunError::BeforeSpawn(closing.caused_by(reason(&error))),
    }
}

/// 감시 뒤 실패 — 자식이 있었으면 `AfterSpawn`, 없었으면 스폰 전 중단 마감을 한 번 시도한 뒤 `BeforeSpawn`.
fn after_run_failure(ctx: &Ctx, abort: &PreSpawnAbort, started: bool, error: EngineError) -> ReviewRunError {
    if started { ReviewRunError::AfterSpawn(error) } else { abort_before_spawn(ctx, abort, error) }
}

fn start_extra(req: &ReviewRequest) -> Vec<(String, JValue)> {
    let mut extra = Vec::new();
    if let Some(path) = req.local_conf_path {
        extra.push(("local_conf".to_string(), JValue::Str(crate::paths::display(path))));
    }
    extra.push(("reviewer_source".to_string(), JValue::Str(req.target.source().to_string())));
    extra.push(("reasoning".to_string(), req.target.reasoning.clone().map_or(JValue::Null, JValue::Str)));
    extra.push(("command".to_string(), JValue::Str(req.target.command())));
    extra
}

/// 회신 읽기(설계 6.4절) — (ok, answer, 회신 못 뽑음, 기록 extra).
fn read_reply(target: &ReviewerTarget, run: &ReviewerRun) -> Result<(bool, String, bool, Vec<(String, JValue)>), EngineError> {
    let observed = extract_harness_result(&target.harness, &run.output.answer).map_err(EngineError::from)?;
    let mut extra = Vec::new();
    if let Some(usage) = &observed.usage {
        let value = usage_value(usage);
        if !matches!(&value, JValue::Obj(pairs) if pairs.is_empty()) {
            extra.push(("usage".to_string(), value));
        }
    }
    if !run.ok {
        return Ok((false, run.output.answer.clone(), false, extra));
    }
    Ok(match observed.reply {
        Some(reply) => (true, reply, false, extra),
        None => (false, String::new(), true, extra),
    })
}

/// `run_review` — 리뷰어를 한 번 띄우고 raw·기록을 남긴다. `on_spawn_attempt` 는 첫 띄우기 바로 앞에서 한 번 불린다(예약 소유권이 넘어가는
/// 자리).
pub fn run_review(ctx: &Ctx, req: &ReviewRequest, rt: &mut Runtime, on_spawn_attempt: &mut dyn FnMut()) -> Result<ReviewOutcome, ReviewRunError> {
    let target = req.target;
    // 1. 자식 환경(위임과 같은 공용 함수, opencode 는 역할 설정을 싣는다).
    let env = child_env(Os::CURRENT, &target.harness, ctx.env, ctx.cwd)
        .map_err(ReviewRunError::BeforeSpawn)?
        .map_err(|error| ReviewRunError::BeforeSpawn(error.into()))?;
    let env = with_harness_runtime_role(&env, &target.harness, REVIEWER_ROLE).map_err(|error| ReviewRunError::BeforeSpawn(error.into()))?;
    // 2. raw 자리.
    let raw_path = reserve_review_raw(req.pm_home, target.name(), req.output_dir, ctx.clock).map_err(ReviewRunError::BeforeSpawn)?;
    let mut abort = PreSpawnAbort {
        record_path: Path::new(""),
        record_id: None,
        raw_path: &raw_path,
        elapsed: 0.0,
        local_conf_path: req.local_conf_path,
        resolved_profile: req.resolved_profile,
        target,
    };
    // 3. 기록 시작.
    let record_path = match review_raw_storage(req.pm_home, req.output_dir) {
        Ok((_raw_dir, record_path)) => record_path,
        Err(error) => return Err(abort_before_spawn(ctx, &abort, error)),
    };
    abort.record_path = &record_path;
    let extra = start_extra(req);
    let start = RawStart {
        surface: RECORD_SURFACE,
        harness: target.name(),
        model: &target.model,
        role: REVIEWER_ROLE,
        raw_path: &raw_path,
        attempt: RECORD_ATTEMPT,
        extra: &extra,
    };
    let record_id = match start_raw_record(&record_path, &start, ctx.clock) {
        Ok(id) => id,
        Err(error) => return Err(abort_before_spawn(ctx, &abort, error.into())),
    };
    abort.record_id = Some(&record_id);
    let started_at = rt.clock.now();
    // 4. 전달 준비.
    let transport = match prepare_transport(ctx, target, req.prompt, req.cwd) {
        Ok(transport) => transport,
        Err(error) => {
            abort.elapsed = rt.clock.now() - started_at;
            return Err(abort_before_spawn(ctx, &abort, error));
        }
    };
    // 5. 감시 실행 → 6. 전달 정리(어떻게 끝났든).
    let outcome = run_reviewer(&transport.argv, transport.stdin.as_deref(), req.cwd, &env, req.settings, rt, on_spawn_attempt);
    let transport_residue = finish_transport(transport, ctx.out);
    let elapsed = rt.clock.now() - started_at;
    abort.elapsed = elapsed;
    let run = match outcome {
        Ok(run) => run,
        Err(ReviewerRunError::Interrupted { child_existed: true }) => {
            return Err(ReviewRunError::Interrupted { child_existed: true, raw_path: raw_path.clone() });
        }
        Err(ReviewerRunError::Interrupted { child_existed: false }) => {
            return match abort_pre_spawn(ctx, &abort, INTERRUPT_REASON) {
                Ok(()) => Err(ReviewRunError::Interrupted { child_existed: false, raw_path: raw_path.clone() }),
                Err(closing) => Err(ReviewRunError::BeforeSpawn(closing.caused_by(INTERRUPT_REASON.trim_end().to_string()))),
            };
        }
        Err(ReviewerRunError::BeforeSpawn(error)) => return Err(abort_before_spawn(ctx, &abort, error)),
    };
    // 7. 회신 읽기.
    let (ok, answer, reply_extraction_failed, finish_extra) = match read_reply(target, &run) {
        Ok(values) => values,
        Err(error) => return Err(after_run_failure(ctx, &abort, run.started, error)),
    };
    let verdict = parse_verdict(&answer);
    let contamination = detect_output_contamination(&answer);
    // 8. raw 쓰기.
    let output = run.output.combined();
    if let Err(error) = write_review_raw(&raw_path, &output, req.local_conf_path, req.resolved_profile, target) {
        return Err(after_run_failure(ctx, &abort, run.started, error));
    }
    // 9. 기록 마감(수동 마감과의 충돌은 경고 뒤 계속).
    let finish = RawFinish { rc: run.rc, elapsed_sec: elapsed, silence_sec: run.silence, finish_note: None, extra: &finish_extra };
    match finish_raw_record(&record_path, &record_id, &finish, ctx.clock) {
        Ok(()) => {}
        Err(RawRecordError::AlreadyFinished(text)) => {
            ctx.out.err_line(&format!("경고: 기록 마감 충돌 — {text} (수동 마감 보존·회신은 raw 파일 참조)"));
        }
        Err(error) => {
            let error = EngineError::from(error);
            // 자식이 없던 실행의 마감 실패 — 다시 닫아도 같은 기록 파일이라 스폰 전 중단 마감을 한 번만 시도한다.
            return Err(after_run_failure(ctx, &abort, run.started, error));
        }
    }
    Ok(ReviewOutcome {
        reviewer: target.name().to_string(),
        ok,
        output,
        answer,
        log: run.output.log,
        reply_extraction_failed,
        verdict,
        contamination,
        file: raw_path.clone(),
        started: run.started,
        transport_residue,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::scripted::ScriptedGit;
    use crate::harness::delegate_fixture::{env_value, with_runtime, FakeLaunchers, Fixture, Script};
    use crate::harness::reviewer_run::reviewer_settings;
    use crate::process::{InterruptGuard, LaunchError};
    use crate::raw_output::raw_records;
    use crate::reviewer_target::resolve_reviewer_target;
    use pm_core::reviewer_result::{ADDITIONAL_REVIEWER_HARNESS_KEY, ADDITIONAL_REVIEWER_MODEL_KEY};
    use crate::harness::delegate_fixture::compact;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const PASS_REPLY: &str = "판정: 통과\n\n**must-fix**:\n- 없음\n";
    /// 회신이 아닌 wire 이벤트에 심는 미끼(판정에 닿으면 통과가 뒤집힌다).
    const DECOY: &str = "판정: 반려 / must-fix 미끼 — 회신 채널이 아니다";

    fn target(harness: &str) -> ReviewerTarget {
        resolve_reviewer_target(&[(ADDITIONAL_REVIEWER_HARNESS_KEY.to_string(), harness.to_string()), (ADDITIONAL_REVIEWER_MODEL_KEY.to_string(), "m".to_string())]).unwrap()
    }

    fn line(value: JValue) -> String {
        format!("{}\n", compact(&value))
    }

    fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
        JValue::Obj(pairs.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
    }

    fn s(text: &str) -> JValue {
        JValue::Str(text.to_string())
    }

    /// 하네스별 구조화 wire — 미끼 이벤트 + 최종 회신 이벤트(Python 시험 `_wire`).
    fn wire(harness: &str, reply: Option<&str>) -> String {
        let mut events = Vec::new();
        match harness {
            "codex" => {
                events.push(obj(vec![("type", s("thread.started")), ("thread_id", s("t-1"))]));
                events.push(obj(vec![("type", s("item.completed")), ("item", obj(vec![("type", s("reasoning")), ("text", s(DECOY))]))]));
                if let Some(reply) = reply {
                    events.push(obj(vec![("type", s("item.completed")), ("item", obj(vec![("type", s("agent_message")), ("text", s(reply))]))]));
                }
                events.push(obj(vec![("type", s("turn.completed")), ("usage", obj(vec![("input_tokens", JValue::Int(7))]))]));
            }
            "claude" => {
                events.push(obj(vec![("type", s("system")), ("subtype", s("init")), ("session_id", s("s-1"))]));
                events.push(obj(vec![("type", s("assistant")), ("message", obj(vec![("content", JValue::Arr(vec![obj(vec![("type", s("text")), ("text", s(DECOY))])]))]))]));
                if let Some(reply) = reply {
                    events.push(obj(vec![("type", s("result")), ("result", s(reply))]));
                }
            }
            _ => {
                events.push(obj(vec![("type", s("tool")), ("sessionID", s("ses-1")), ("part", obj(vec![("text", s(DECOY))]))]));
                if let Some(reply) = reply {
                    events.push(obj(vec![("type", s("text")), ("sessionID", s("ses-1")), ("part", obj(vec![("type", s("text")), ("text", s(reply))]))]));
                }
            }
        }
        events.into_iter().map(line).collect()
    }

    fn codex_reply(text: &str) -> String {
        line(obj(vec![("type", s("item.completed")), ("item", obj(vec![("type", s("agent_message")), ("text", s(text))]))]))
    }

    fn exit(rc: i32, stdout: &str, stderr: &str) -> Script {
        Script::Exit { rc, stdout: stdout.to_string(), stderr: stderr.to_string(), events_at: vec![0.0], exit_at: 0.0 }
    }

    struct Run {
        fixture: Fixture,
        launchers: FakeLaunchers,
    }

    impl Run {
        fn new(scripts: Vec<Script>) -> Run {
            Run { fixture: Fixture::new(), launchers: FakeLaunchers::new(scripts) }
        }

        fn out_dir(&self) -> PathBuf {
            self.fixture.dir.path().join("raw")
        }

        fn review_with(&self, harness: &str, settings: &ReviewerSettings, local_conf: Option<&Path>, profile: Option<&str>, on_spawn: &mut dyn FnMut())
            -> Result<ReviewOutcome, ReviewRunError> {
            let git = ScriptedGit::new();
            let ctx = self.fixture.ctx(&git);
            let resolved = target(harness);
            let out_dir = self.out_dir();
            let req = ReviewRequest {
                target: &resolved,
                settings,
                prompt: "프롬프트",
                cwd: self.fixture.root(),
                pm_home: self.fixture.root(),
                output_dir: Some(&out_dir),
                local_conf_path: local_conf,
                resolved_profile: profile,
            };
            with_runtime(&self.launchers, |rt| run_review(&ctx, &req, rt, on_spawn))
        }

        fn review(&self, harness: &str) -> Result<ReviewOutcome, ReviewRunError> {
            let settings = reviewer_settings(&self.fixture.env, &[], &target(harness), Some(1700), None).unwrap();
            self.review_with(harness, &settings, None, None, &mut || {})
        }

        fn rows(&self) -> Vec<JValue> {
            raw_records(&self.out_dir().join("raw_outputs.json"), false, true).unwrap()
        }
    }

    fn raw_text(outcome: &ReviewOutcome) -> String {
        std::fs::read_to_string(&outcome.file).unwrap()
    }

    /// 판정 파이프라인 하나(codex 회신 `text`, 진행 로그 `log`).
    fn judged(text: &str, log: &str) -> ReviewOutcome {
        Run::new(vec![exit(0, &codex_reply(text), log)]).review("codex").unwrap()
    }

    /// Python `test_format_noncompliant_prose_verdict_is_never_a_pass`(3) — 줄 머리 판정선이 없으면 통과가 아니다.
    #[test]
    fn format_noncompliant_prose_verdict_is_never_a_pass() {
        for prose in [
            "회귀 통과 확인. 문제 없음.\n\n**must-fix** (반드시 수정):\n- 없음\n",
            "이번 리뷰의 판정: 통과 이다.\n\n**must-fix** (반드시 수정):\n- 없음\n",
            "이번 리뷰의 판정: 반려 이다.\n",
        ] {
            assert!(!judged(prose, "").all_pass(), "{prose}");
        }
    }

    /// Python `test_prompt_template_echo_is_not_a_pass`·`test_negated_verdict_is_not_a_pass`.
    #[test]
    fn template_echo_and_negated_verdict_are_not_a_pass() {
        assert!(!judged("판정: [통과 | 반려]\n\n**must-fix** (반드시 수정):\n- 없음\n\n**suggestion** (권장):\n- 없음\n", "").all_pass());
        assert!(!judged("판정: 비통과\n\n**must-fix** (반드시 수정):\n- 없음\n", "").all_pass());
    }

    /// Python `test_contaminated_reject_is_not_recorded_as_a_reject`·`test_clean_reject_is_still_recorded_as_a_verdict`.
    #[test]
    fn contaminated_reject_is_not_a_reject_but_clean_reject_is() {
        let dirty = judged("판정: 반려\n\n**must-fix** (반드시 수정):\n- 옛 지적\n\n**suggestion** (권장):\n- 없음\n\n--- 이전 라운드 원문 ---\n판정: 통과\n", "");
        assert!(dirty.contamination.contaminated());
        assert!(!dirty.any_must_fix() && !dirty.all_pass());
        let clean = judged("판정: 반려\n\n**must-fix** (반드시 수정):\n- 실제 지적\n", "");
        assert!(!clean.contamination.contaminated() && clean.any_must_fix());
    }

    /// Python `test_run_review_downgrades_conflicting_verdict_to_unclear`.
    #[test]
    fn conflicting_verdict_is_unclear() {
        let echoed = "판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n\n**suggestion** (권장):\n- 없음\n\n--- 참고: 이전 라운드 원문 ---\n판정: 반려\n\n**must-fix** (반드시 수정):\n- 옛 지적\n";
        let outcome = judged(echoed, "");
        assert!(!outcome.all_pass());
        assert!(outcome.contamination.markers().iter().any(|marker| marker.contains("판정 라인")));
    }

    /// Python `test_parser_and_detector_read_the_same_text`·`test_progress_log_prompt_echo_is_not_contamination` — 진행 로그는 판정에도 검출에도
    /// 닿지 않고 표시 글에는 남는다.
    #[test]
    fn progress_log_reaches_neither_verdict_nor_detector() {
        let outcome = judged("판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n", "이전 라운드 원문:\n판정: 반려\n\n**must-fix** (반드시 수정):\n- 옛 지적\n");
        assert_eq!(outcome.verdict, Verdict { has_must_fix: false, has_pass: true });
        assert!(!outcome.contamination.contaminated() && outcome.all_pass());
        let log = "Reading prompt from stdin...\nworkdir: /tmp/pm_review_workspace_x\n판정: [통과 | 반려]\n+    output = \"판정: 반려\\n\"\n+    raw = \"additional_reviewer_codex_20260806_040406_11_ab.txt\"\n";
        let outcome = judged("판정: 통과\n\n**must-fix** (반드시 수정):\n- 없음\n\n**suggestion** (권장):\n- 없음\n", log);
        assert!(!outcome.contamination.contaminated() && outcome.all_pass());
        assert_eq!(outcome.log, log);
        assert!(outcome.output.contains(log));
    }

    /// Python `test_run_review_downgrades_any_contaminated_pass`(2) — 옛 raw·전사를 인용한 통과는 통과가 아니다.
    #[test]
    fn any_contaminated_pass_is_downgraded() {
        for citation in [
            "- additional_reviewer_codex_20260806_040406_11_ab.txt 의 지적과 같다.\n",
            "- /home/user/.claude/projects/-home-user-repo/9f2.jsonl 에서 확인했다.\n",
        ] {
            let outcome = judged(&format!("판정: 통과\n\n**must-fix**:\n- 없음\n\n**suggestion**:\n{citation}"), "");
            assert!(outcome.contamination.contaminated() && !outcome.all_pass(), "{citation}");
        }
    }

    /// Python `test_verdict_sees_only_the_final_reply_while_raw_keeps_the_whole_wire`(3).
    #[test]
    fn verdict_sees_only_the_final_reply_while_raw_keeps_the_whole_wire() {
        for harness in ["codex", "claude", "opencode"] {
            let stream = wire(harness, Some(PASS_REPLY));
            let run = Run::new(vec![exit(0, &stream, &format!("진행 로그: {DECOY}"))]);
            let outcome = run.review(harness).unwrap();
            assert_eq!(outcome.answer, PASS_REPLY, "{harness}");
            assert!(outcome.all_pass() && !outcome.any_must_fix() && !outcome.reply_extraction_failed);
            assert!(outcome.output.contains(&stream) && outcome.output.contains(DECOY));
            let raw = raw_text(&outcome);
            assert!(raw.contains(&stream) && raw.contains(&format!("진행 로그: {DECOY}")));
        }
    }

    /// Python `test_reply_extraction_failure_never_feeds_the_wire_to_the_verdict`(3) — 회신이 없으면 실패이고 wire 는 raw 에만.
    #[test]
    fn reply_extraction_failure_never_feeds_the_wire_to_the_verdict() {
        for harness in ["codex", "claude", "opencode"] {
            let stream = wire(harness, None) + &line(obj(vec![("type", s("noise")), ("text", s("판정: 통과"))]));
            let run = Run::new(vec![exit(0, &stream, "")]);
            let outcome = run.review(harness).unwrap();
            assert!(outcome.reply_extraction_failed && outcome.answer.is_empty(), "{harness}");
            assert!(!outcome.all_pass() && !outcome.any_must_fix() && outcome.failed());
            assert!(raw_text(&outcome).contains(&stream));
            assert_eq!(run.rows()[0].get("rc").and_then(JValue::as_int), Some(0));
        }
    }

    /// Python `test_verdict_and_exit`(바꿔 옮김) — 통과·반려·rc 1 실패(실패한 실행의 답은 stdout 그대로).
    #[test]
    fn verdict_and_exit() {
        assert!(judged("판정: 통과\n\n**must-fix**:\n- 없음\n", "").all_pass());
        assert!(judged("판정: 반려\n\n**must-fix**:\n- foo\n", "").any_must_fix());
        let outcome = Run::new(vec![exit(1, "boom", "")]).review("codex").unwrap();
        assert!(outcome.failed() && outcome.started);
        assert_eq!(outcome.answer, "boom");
    }

    /// Python `test_run_review_surfaces_started`·`test_additional_reviewer_run_review_saves_partial_output`(바꿔 옮김) — 성공과 시간 초과 둘 다
    /// 자식 있었음이고 시간 초과의 부분 출력은 raw 에 남는다.
    #[test]
    fn run_review_surfaces_started_and_saves_partial_output() {
        let ok = Run::new(vec![Script::ok(&codex_reply(PASS_REPLY))]).review("codex").unwrap();
        assert!(ok.started && !ok.failed());
        let run = Run::new(vec![Script::Hang { stdout: "HALF REVIEW".into(), stderr: String::new(), events_at: vec![] }]);
        let settings = ReviewerSettings { idle_timeout: None, wall_timeout: 5, ..reviewer_settings(&run.fixture.env, &[], &target("codex"), None, None).unwrap() };
        let timeout = run.review_with("codex", &settings, None, None, &mut || {}).unwrap();
        assert!(timeout.failed() && timeout.started);
        assert!(raw_text(&timeout).contains("HALF REVIEW") && raw_text(&timeout).contains("[리뷰어 타임아웃 — 벽시계 백스톱 5초 초과"));
        assert_eq!(run.rows()[0].get("rc").and_then(JValue::as_int), Some(1));
    }

    /// Python `test_additional_reviewer_cleanup_failure_saves_partial_output`(바꿔 옮김) — 정리 실패 글이 raw 에 남는다.
    #[test]
    fn cleanup_failure_saves_partial_output() {
        let run = Run::new(vec![Script::KillFails("detached child kept pipe open".into())]);
        let settings = ReviewerSettings { idle_timeout: Some(5.0), ..reviewer_settings(&run.fixture.env, &[], &target("codex"), None, None).unwrap() };
        let outcome = run.review_with("codex", &settings, None, None, &mut || {}).unwrap();
        assert!(outcome.failed() && outcome.started);
        assert!(raw_text(&outcome).contains("[리뷰어 프로세스 정리 실패: detached child kept pipe open"));
    }

    /// Python `test_raw_preserves_actual_reviewer_git_output`(바꿔 옮김) — 하네스 출력이 raw 에 그대로 남는다.
    #[test]
    fn raw_preserves_actual_reviewer_output() {
        let run = Run::new(vec![exit(0, "diff --git a/x.py b/x.py\n+ACTUAL_TOOL_OUTPUT\n", "git read succeeded")]);
        let outcome = run.review("codex").unwrap();
        let raw = raw_text(&outcome);
        assert!(raw.contains("ACTUAL_TOOL_OUTPUT") && raw.contains("\n[stderr]\ngit read succeeded"));
    }

    /// Python `test_additional_reviewer_raw_records_conf_and_profile`(바꿔 옮김) — raw 머리와 기록 행의 설정 출처.
    #[test]
    fn raw_records_conf_and_profile() {
        let run = Run::new(vec![Script::ok(&codex_reply("판정: 통과"))]);
        let conf = run.fixture.dir.path().join("engine/.project_manager/local.conf");
        let settings = reviewer_settings(&run.fixture.env, &[], &target("codex"), Some(23), Some(11.0)).unwrap();
        let profile = "(reviewer_cmd=codex, wall_timeout_sec=23, idle_timeout_sec=11)";
        let outcome = run.review_with("codex", &settings, Some(&conf), Some(profile), &mut || {}).unwrap();
        let raw = raw_text(&outcome);
        assert!(raw.starts_with("# additional_reviewer raw 출력 (감사)\n"));
        assert!(raw.contains(&format!("# local_conf: {}\n", crate::paths::display(&conf))));
        assert!(raw.contains(&format!("# resolved_profile: {profile}\n")));
        let row = &run.rows()[0];
        assert_eq!(row.get("local_conf").and_then(JValue::as_str), Some(crate::paths::display(&conf).as_str()));
        for (key, value) in [("surface", "additional-reviewer"), ("harness", "codex"), ("model", "m"), ("role", "code-reviewer"), ("attempt", "primary"), ("reviewer_source", "structured")] {
            assert_eq!(row.get(key).and_then(JValue::as_str), Some(value), "{key}");
        }
        assert_eq!(row.get("reasoning"), Some(&JValue::Null));
        assert_eq!(row.get("command").and_then(JValue::as_str), Some(target("codex").command().as_str()));
    }

    /// Python `test_review_run_records_usage_for_structured_codex_target_including_nonzero_rc`(바꿔 옮김) — rc 와 무관하게 사용량을 싣는다.
    #[test]
    fn records_usage_including_nonzero_rc() {
        let usage = obj(vec![
            ("input_tokens", JValue::Int(47_200_000)),
            ("cached_input_tokens", JValue::Int(40_000_000)),
            ("cache_write_input_tokens", JValue::Int(0)),
            ("output_tokens", JValue::Int(900_000)),
            ("reasoning_output_tokens", JValue::Int(100_000)),
        ]);
        let stream = codex_reply("판정: 통과\n\n**must-fix**:\n- 없음\n") + &line(obj(vec![("type", s("turn.completed")), ("usage", usage)]));
        let run = Run::new(vec![exit(0, &stream, ""), exit(1, &stream, "")]);
        assert!(run.review("codex").unwrap().ok);
        assert!(run.review("codex").unwrap().failed());
        let rows = run.rows();
        assert_eq!(rows.len(), 2);
        let expected = "{\"input\": 47200000, \"cached_input\": 40000000, \"cache_write_input\": 0, \"output\": 900000, \"reasoning_output\": 100000}";
        for row in &rows {
            assert_eq!(compact(row.get("usage").unwrap()), expected.replace(": ", ":").replace(", ", ","));
        }
        let mut codes: Vec<i128> = rows.iter().map(|row| row.get("rc").and_then(JValue::as_int).unwrap()).collect();
        codes.sort();
        assert_eq!(codes, [0, 1]);
    }

    /// Python `test_structured_opencode_reviewer_receives_shared_runtime_role_config`(바꿔 옮김) — 가짜 실행기가 받은 환경.
    #[test]
    fn opencode_reviewer_receives_shared_runtime_role_config() {
        let run = Run::new(vec![Script::ok(&wire("opencode", Some("판정: 통과\n## must-fix\n- 없음")))]);
        assert!(run.review("opencode").unwrap().all_pass());
        let config = env_value(&run.launchers.specs()[0].env, "OPENCODE_CONFIG_CONTENT").unwrap();
        let parsed = pm_pycompat::pyjson::loads(&config).unwrap();
        let agents = parsed.get("agent").unwrap();
        let JValue::Obj(pairs) = agents else { panic!("{config}") };
        assert_eq!(pairs.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["code-reviewer"]);
        let role = agents.get("code-reviewer").unwrap();
        assert_eq!(role.get("mode").and_then(JValue::as_str), Some("all"));
        assert_eq!(role.get("permission").and_then(|permission| permission.get("edit")).and_then(JValue::as_str), Some("allow"));
    }

    /// Python `test_opencode_prompt_file_is_removed_when_the_run_raises`(바꿔 옮김: 기동 실패) — 전달 파일이 남지 않고 rc 127 로 마감한다.
    #[test]
    fn opencode_prompt_file_is_removed_after_a_launch_failure() {
        let run = Run::new(vec![Script::Launch(|| LaunchError::NotFound { name: "opencode".into() })]);
        let outcome = run.review("opencode").unwrap();
        assert!(!outcome.started && outcome.failed());
        let file = PathBuf::from(&run.launchers.specs()[0].argv.iter().skip_while(|token| *token != "--file").nth(1).unwrap().clone());
        let delegate = run.fixture.root().join(".project_manager/.local/delegate");
        assert!(!file.exists() && (!delegate.exists() || delegate.read_dir().unwrap().next().is_none()));
        assert_eq!(run.rows()[0].get("rc").and_then(JValue::as_int), Some(127));
        assert_eq!(outcome.transport_residue, None);
    }

    /// 단계 2 실패 — `.project_manager` 없는 홈은 raw 자리를 정하지 못해 `BeforeSpawn`, 아무것도 띄우지 않는다.
    #[test]
    fn raw_reservation_failure_is_before_spawn() {
        let run = Run::new(vec![Script::ok("")]);
        let bare = run.fixture.dir.path().join("bare");
        std::fs::create_dir_all(&bare).unwrap();
        let git = ScriptedGit::new();
        let ctx = run.fixture.ctx(&git);
        let resolved = target("codex");
        let settings = reviewer_settings(&run.fixture.env, &[], &resolved, None, None).unwrap();
        let req = ReviewRequest { target: &resolved, settings: &settings, prompt: "p", cwd: &bare, pm_home: &bare, output_dir: None, local_conf_path: None, resolved_profile: None };
        let error = with_runtime(&run.launchers, |rt| run_review(&ctx, &req, rt, &mut || {})).unwrap_err();
        assert!(matches!(&error, ReviewRunError::BeforeSpawn(engine) if engine.kind == "ValueError") && !error.started());
        assert!(run.launchers.specs().is_empty());
    }

    /// 단계 3 실패 — 기록 파일이 깨졌으면 raw 자리를 지우고 `BeforeSpawn`.
    #[test]
    fn record_start_failure_removes_the_raw_slot() {
        let run = Run::new(vec![Script::ok("")]);
        std::fs::create_dir_all(run.out_dir()).unwrap();
        std::fs::write(run.out_dir().join("raw_outputs.json"), "{broken").unwrap();
        let error = run.review("codex").unwrap_err();
        assert!(matches!(error, ReviewRunError::BeforeSpawn(_)));
        let left: Vec<_> = std::fs::read_dir(run.out_dir()).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(left.iter().all(|name| !name.starts_with("additional_reviewer_")), "{left:?}");
        assert!(run.launchers.specs().is_empty());
    }

    /// 단계 4 실패 — 전달 준비가 거절되면 스폰 전 중단 글로 rc 1 마감 뒤 `BeforeSpawn`.
    #[cfg(unix)]
    #[test]
    fn transport_failure_closes_the_record_before_spawn() {
        let run = Run::new(vec![Script::ok("")]);
        let outside = run.fixture.dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let local = run.fixture.root().join(".project_manager/.local");
        std::fs::remove_dir_all(&local).unwrap();
        std::os::unix::fs::symlink(&outside, &local).unwrap();
        let error = run.review("opencode").unwrap_err();
        let ReviewRunError::BeforeSpawn(engine) = &error else { panic!("{error:?}") };
        assert_eq!(engine.kind, "DelegateError");
        let raw_name = run.rows()[0].get("raw_path").and_then(JValue::as_str).unwrap().to_string();
        let raw = std::fs::read_to_string(raw_name).unwrap();
        assert!(raw.contains("[스폰 전 중단 — 자식 프로세스 시작 없음(호출 0·과금 0): DelegateError: opencode 전달 프롬프트가 작업 폴더 sandbox 밖입니다"), "{raw}");
        assert_eq!(run.rows()[0].get("rc").and_then(JValue::as_int), Some(1));
        assert!(run.launchers.specs().is_empty());
    }

    /// Ctrl+C — 띄우기 앞이면 스폰 전 중단 마감과 자식 없음, 실행 중이면 raw 0바이트·미마감과 자식 있었음.
    #[test]
    fn interrupt_before_and_during_spawn() {
        for (raised_before, child) in [(true, false), (false, true)] {
            let run = Run::new(vec![Script::Hang { stdout: String::new(), stderr: String::new(), events_at: vec![0.0] }]);
            let flag = Arc::new(AtomicBool::new(raised_before));
            let guard = InterruptGuard::with_flag(Arc::clone(&flag));
            let raise = Arc::clone(&flag);
            *run.launchers.on_launch.borrow_mut() = Some(Box::new(move |_| raise.store(true, Ordering::SeqCst)));
            let git = ScriptedGit::new();
            let ctx = run.fixture.ctx(&git);
            let resolved = target("codex");
            let settings = reviewer_settings(&run.fixture.env, &[], &resolved, None, None).unwrap();
            let out_dir = run.out_dir();
            let req = ReviewRequest { target: &resolved, settings: &settings, prompt: "p", cwd: run.fixture.root(), pm_home: run.fixture.root(), output_dir: Some(&out_dir), local_conf_path: None, resolved_profile: None };
            let mut log = |_: &str| {};
            let mut rt = Runtime { launchers: &run.launchers, clock: run.launchers.clock.as_ref(), interrupt: Some(&guard), log: &mut log };
            let error = run_review(&ctx, &req, &mut rt, &mut || {}).unwrap_err();
            let ReviewRunError::Interrupted { child_existed, raw_path } = &error else { panic!("{error:?}") };
            assert_eq!((*child_existed, error.started()), (child, child));
            let raw = std::fs::read_to_string(raw_path).unwrap();
            let row = &run.rows()[0];
            if child {
                assert_eq!(raw, "");
                assert_eq!(row.get("finished_at"), None, "미마감");
            } else {
                assert!(raw.ends_with("[스폰 전 중단 — 자식 프로세스 시작 없음(호출 0·과금 0): KeyboardInterrupt: ]"), "{raw}");
                assert_eq!(row.get("rc").and_then(JValue::as_int), Some(1));
            }
        }
    }

    /// 단계 8 실패 — 자식 뒤 raw 쓰기 실패는 `AfterSpawn`(미마감). 콜백은 첫 띄우기 앞 한 번.
    #[cfg(unix)]
    #[test]
    fn raw_write_failure_after_spawn() {
        use std::os::unix::fs::PermissionsExt;
        let run = Run::new(vec![Script::ok(&codex_reply(PASS_REPLY))]);
        let out_dir = run.out_dir();
        let mut calls = 0;
        let settings = reviewer_settings(&run.fixture.env, &[], &target("codex"), None, None).unwrap();
        let error = run
            .review_with("codex", &settings, None, None, &mut || {
                calls += 1;
                for entry in std::fs::read_dir(&out_dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path.file_name().unwrap().to_string_lossy().starts_with("additional_reviewer_") {
                        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
                    }
                }
            })
            .err();
        assert_eq!(calls, 1);
        let Some(error) = error else { return }; // 권한이 쓰기를 막지 못하는 환경(root) — 볼 것이 없다.
        assert!(matches!(error, ReviewRunError::AfterSpawn(_)) && error.started(), "{error:?}");
        assert_eq!(run.rows()[0].get("finished_at"), None);
    }

    /// 단계 9 충돌 — 수동 마감이 먼저 닫았으면 경고 뒤 결과를 그대로 돌려준다.
    #[test]
    fn already_finished_record_warns_and_continues() {
        let run = Run::new(vec![Script::ok(&codex_reply(PASS_REPLY))]);
        let record_path = run.out_dir().join("raw_outputs.json");
        let settings = reviewer_settings(&run.fixture.env, &[], &target("codex"), None, None).unwrap();
        let clock = crate::worktree_git::slot_fixture::FIXED_CLOCK;
        let outcome = run
            .review_with("codex", &settings, None, None, &mut || {
                let rows = raw_records(&record_path, true, true).unwrap();
                let id = rows[0].get("id").and_then(JValue::as_str).unwrap().to_string();
                let finish = RawFinish { rc: 9, elapsed_sec: 0.0, silence_sec: None, finish_note: Some("manual"), extra: &[] };
                finish_raw_record(&record_path, &id, &finish, &clock).unwrap();
            })
            .unwrap();
        assert!(outcome.all_pass());
        assert!(run.fixture.stderr().contains("경고: 기록 마감 충돌 — raw 출력 기록 항목은 이미 마감됨: "), "{}", run.fixture.stderr());
        assert_eq!(run.rows()[0].get("rc").and_then(JValue::as_int), Some(9));
    }
}
