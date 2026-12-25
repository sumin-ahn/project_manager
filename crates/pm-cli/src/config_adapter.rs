//! `pm config sync-adapter-config [--list | --check | --accept <경로> | --accept-all]` (Python `cli/config_adapter.py`).
//!
//! 기록은 설치 기록 한 번 읽기, 판정은 `adapter_config` 다. 원본은 실행 파일 안 출하본이라 `(소스: pm {ENGINE_REV})` 이고 `--from` 은 없다
//! (D1). 받아들이기는 파일마다 백업 → 교체 → (명령이) 기록 쓰기 차례이고 기록은 받아들인 파일만, 세트는 끝에 한 번 쓴다(D11). 훅 세트
//! 판정은 `--check` 에서 본다(R7-09, 수용 순서 검사는 옮기지 않는다). 받는 파일이 추적 설정 파일이면 하네스 설정 반영(R7-05)을 그 파일의
//! 받아들이기 앞에서 계획하고(그 파일은 출하본 바이트로 본다, 거부는 `[중단]` 과 1), 기록과 수용 줄 뒤에 쓴다. Ctrl+C 는 파일 하나의 단계를
//! 마친 뒤 깃발을 보면 기록을 쓰지 않고 멈추며, 깃발이 선 뒤의 종료 코드는 어느 갈래든 130 이다.

use crate::config_cli::{SyncAdapterArgs, FACADE_PROG};
use crate::record::push_files;
use pm_core::adapter_judgment::{list_label, ConfigStatus};
use pm_core::adapter_specs::{adapter_config_mode, reapproval_note, ADAPTER_CONFIG_NO_CHANNEL};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::shipped_record::ReceiptPatch;
use pm_core::ENGINE_REV;
use pm_infra::adapter_config::{
    accept_adapter_config, adapter_config_targets, instance_owned_template_change_lines, judge_adapter_configs, unconverged_managed_adapter_configs,
    AcceptError, Accepted, AdapterJudgment,
};
use pm_core::harness_ctx_rules::HARNESS_CTX_FILES;
use pm_infra::ctx::Ctx;
use pm_infra::harness_ctx::{failure_text, plan_in_process, write_and_print, CtxFailure, HarnessCtxPlan};
use pm_infra::hook_sets::{check_hook_sets, print_check_report};
use pm_infra::stores::local_config_file;
use pm_infra::install_files::DestRoot;
use pm_infra::install_receipt::{installed_harnesses, load_install_receipt, write_install_receipt, InstallReceipt};
use pm_infra::paths::display;
use pm_infra::process::InterruptGuard;
use std::path::PathBuf;

const RACED_HINT: &str = "  → 다시 실행해 새 판정을 받아라(그 사이 파일이 바뀌었다).";
const RECORD_HINT: &str = "  → 기록 파일 경로 권한을 고친 뒤 다시 실행하라(파일 내용은 이미 상류 값이다).";
const SET_RACED: &str = "세트 목록을 낸 뒤 판정이 바뀌어 검증 없이 덮지 않는다.";

/// 판정과 기록 — 한 번 읽어 명령 갈래가 함께 쓴다.
struct Judged {
    receipt: InstallReceipt,
    harnesses: Vec<&'static str>,
    judgments: Vec<AdapterJudgment>,
}

/// 명령 진입 — Ctrl+C 처리기를 걸고 갈래를 돈다. 깃발이 섰으면 갈래의 결과와 무관하게 130(엔진 오류는 그 줄을 낸 뒤).
pub(crate) fn run(ctx: &Ctx, args: &SyncAdapterArgs) -> Result<Exit, PmError> {
    let guard = InterruptGuard::install().map_err(|error| EngineError::new("OS 오류", error.to_string()))?;
    let mut written = Vec::new();
    let mut result = run_with(ctx, args, &|| guard.interrupted(), Some(&guard), &mut written);
    if !written.is_empty() && result.is_ok() && !guard.interrupted() {
        // 일부만 받아들였어도 받아들인 것은 올린다.
        match push_files(ctx, &written, &format!("sync-adapter-config {}", written.join(" "))) {
            Ok(note) => ctx.out.line(&format!("✓ 바뀐 파일을 기록했다{note}")),
            Err(error) => result = Err(error),
        }
    }
    finish(ctx, result, guard.interrupted())
}

/// 종료 코드를 정하는 한 곳 — 깃발이 섰으면 130.
fn finish(ctx: &Ctx, result: Result<Exit, PmError>, interrupted: bool) -> Result<Exit, PmError> {
    if !interrupted {
        return result;
    }
    match result {
        Err(PmError::Reject(text)) => ctx.out.err_line(&text),
        Err(PmError::Engine(error)) => error.lines().iter().for_each(|line| ctx.out.err_line(line)),
        Ok(_) => {}
    }
    Ok(Exit::Interrupted)
}

fn engine(error: impl Into<EngineError>) -> PmError {
    PmError::Engine(error.into())
}

/// 기록을 읽고 판정한다. 기록이 없으면 None(부르는 쪽이 `[중단]`).
fn judge(ctx: &Ctx) -> Result<Option<Judged>, PmError> {
    let root = &ctx.home.root;
    let Some(receipt) = load_install_receipt(root, ctx.out).map_err(engine)? else { return Ok(None) };
    let harnesses = installed_harnesses(root, &receipt, ctx.out).map_err(engine)?;
    let judgments = judge_adapter_configs(root, &receipt, &harnesses).map_err(engine)?;
    Ok(Some(Judged { receipt, harnesses, judgments }))
}

/// 갈래 하나. 바꾼 파일(홈 기준 경로)을 `written` 에 더한다.
fn run_with(ctx: &Ctx, args: &SyncAdapterArgs, interrupted: &dyn Fn() -> bool, guard: Option<&InterruptGuard>, written: &mut Vec<String>) -> Result<Exit, PmError> {
    let Some(judged) = judge(ctx)? else {
        ctx.out.err_line(&format!("[중단] {}", crate::config_status::receipt_missing_text(ctx)));
        return Ok(Exit::Rejected);
    };
    if args.check {
        for line in instance_owned_template_change_lines(&judged.receipt.shipped, &judged.harnesses, &judged.judgments) {
            ctx.out.line(&line);
        }
    }
    if let Some(relpath) = &args.accept {
        return accept_one(ctx, &judged, relpath, interrupted, guard, written);
    }
    if args.accept_all {
        return accept_set(ctx, &judged, interrupted, guard, written);
    }
    if judged.judgments.is_empty() {
        // 훅 세트 검사는 여기서 돌지 않는다: 판정 대상이 0 이면 훅 세트 설정(채널 대상의 부분집합)도 없다(Python 의 이 자리 검사는 닿지 않는 갈래, C4).
        ctx.out.line("어댑터 config 채널 대상 없음 (설치 하네스의 config 가 없거나 소스에 template 부재).");
        return Ok(Exit::Success);
    }
    ctx.out.line(&format!("# 어댑터 config 판정 (소스: pm {ENGINE_REV})"));
    for judgment in &judged.judgments {
        ctx.out.line(&judgment_line(judgment));
    }
    if args.check {
        let hook_set_failed = hook_sets_failed(ctx, &judged)?;
        return Ok(check_result(ctx, &judged.judgments, hook_set_failed));
    }
    ctx.out.line(&format!(
        "  수용(백업 후 상류 값 채택): {FACADE_PROG} sync-adapter-config --accept <경로> · 무편집분 일괄은 --accept-all"
    ));
    Ok(Exit::Success)
}

fn judgment_line(judgment: &AdapterJudgment) -> String {
    let target = &judgment.target;
    format!("  - {} · {} · {} · {}", target.relpath, target.harness, target.mode, list_label(target.mode, judgment.status))
}

/// 훅 세트 검사(R7-09) — 정방향 소견을 표준 오류에 내고 있으면 참. 판정 실패는 엔진 오류다.
fn hook_sets_failed(ctx: &Ctx, judged: &Judged) -> Result<bool, PmError> {
    let report = check_hook_sets(&ctx.home.root, &judged.harnesses).map_err(PmError::Engine)?;
    print_check_report(ctx.out, &report);
    Ok(report.failed())
}

/// `--check` 끝 — 수렴하지 않은 managed 가 없고 훅 세트 소견도 없으면 `✓` 줄과 0, 훅 세트 소견만 있으면 1, 미수렴이 있으면 표준 오류
/// 처방과 1(끝 수명 줄 없음, D6).
fn check_result(ctx: &Ctx, judgments: &[AdapterJudgment], hook_set_failed: bool) -> Exit {
    let unconverged = unconverged_managed_adapter_configs(judgments);
    if unconverged.is_empty() && hook_set_failed {
        return Exit::Rejected;
    }
    if unconverged.is_empty() {
        ctx.out.line("✓ managed 어댑터 config 일치 확인 (template 내용 + 기록의 dest hash).");
        return Exit::Success;
    }
    ctx.out.err_line("[중단] managed 어댑터 config 불일치:");
    for (judgment, status) in unconverged {
        let relpath = judgment.target.relpath;
        ctx.out.err_line(&format!("  - {relpath}: {status}"));
        if judgment.status == ConfigStatus::Unedited {
            ctx.out.err_line("    → `pm update`를 재실행해 백업·자동 갱신·기록 올림을 완료하라.");
        } else {
            ctx.out.err_line(&format!("    → `{FACADE_PROG} sync-adapter-config --accept {relpath}` (백업 후 상류 값 수용·기록에 올림)."));
        }
    }
    Exit::Rejected
}

/// 받아들이기 한 파일 — 실패 글을 내고 None, 엔진 오류는 그대로 올린다.
fn accept_file(ctx: &Ctx, judgment: &AdapterJudgment) -> Result<Option<Accepted>, PmError> {
    let relpath = judgment.target.relpath;
    let root = DestRoot::pin(&ctx.home.root).map_err(engine)?;
    match accept_adapter_config(&root, judgment, ctx.clock) {
        Ok(accepted) => Ok(Some(accepted)),
        Err(AcceptError::Refused(message)) => {
            ctx.out.err_line(&format!("오류: 어댑터 config 수용 거절 ({relpath}): {message}"));
            Ok(None)
        }
        Err(AcceptError::Raced { detail, backup }) => {
            ctx.out.err_line(&format!("오류: 어댑터 config 수용 실패 ({relpath} · raced): {detail}"));
            ctx.out.err_line(RACED_HINT);
            if let Some(backup) = backup {
                ctx.out.err_line(&format!("  백업: {backup}"));
            }
            Ok(None)
        }
        Err(AcceptError::Replace { detail, backup }) => {
            ctx.out.err_line(&format!("오류: 어댑터 config 를 교체하지 못했습니다 ({relpath}: {detail}) — 원본은 그대로입니다."));
            ctx.out.err_line(&format!("  백업: {backup}"));
            Ok(None)
        }
        Err(AcceptError::Dest(error)) => Err(engine(error)),
        Err(AcceptError::Engine(error)) => Err(PmError::Engine(error)),
    }
}

/// 받아들인 항목을 기록에 한 번 쓴다. 실패하면 글을 내고 거짓.
fn record_accepted(ctx: &Ctx, accepted: &[Accepted]) -> bool {
    let patch = ReceiptPatch { set: accepted.iter().map(|item| (item.relpath.clone(), item.entry.clone())).collect(), ..ReceiptPatch::default() };
    let Err(error) = write_install_receipt(&ctx.home, &patch) else { return true };
    let reason = match error {
        PmError::Reject(text) => text,
        PmError::Engine(error) => format!("{}: {}", error.kind, error.detail),
    };
    let relpaths: Vec<&str> = accepted.iter().map(|item| item.relpath.as_str()).collect();
    ctx.out.err_line(&format!("오류: 어댑터 config 는 출하본으로 바꿨지만 설치 기록을 쓰지 못했다 ({}: {reason}).", relpaths.join(", ")));
    ctx.out.err_line(RECORD_HINT);
    for item in accepted {
        ctx.out.err_line(&format!("  백업: {}", item.backup));
    }
    false
}

fn success_lines(accepted: &Accepted) -> Vec<String> {
    let mut lines = vec![
        format!("✓ 어댑터 config 수용: {} (백업 {})", accepted.relpath, accepted.backup),
        "  어댑터 설정 기록까지 확인했다 — 다음 동기부터 무편집 판정(자동 갱신 궤도)이다.".to_string(),
    ];
    if let Some(note) = reapproval_note(&accepted.relpath) {
        lines.push(format!("  ⚠️ {note}"));
    }
    lines
}

/// `--accept <경로>` — 대상 확인(채널 밖·진입 문서·없는 파일) → 받아들이기 → 기록.
fn accept_one(ctx: &Ctx, judged: &Judged, relpath: &str, interrupted: &dyn Fn() -> bool, guard: Option<&InterruptGuard>, written: &mut Vec<String>) -> Result<Exit, PmError> {
    let targets: Vec<&str> = adapter_config_targets(&judged.harnesses).iter().map(|target| target.relpath).collect();
    if !targets.contains(&relpath) {
        let mut listed = targets.clone();
        listed.sort_unstable();
        let listed = if listed.is_empty() { "없음".to_string() } else { listed.join(", ") };
        if adapter_config_mode(relpath) == Some(ADAPTER_CONFIG_NO_CHANNEL) {
            ctx.out.err_line(&format!(
                "오류: 어댑터 config 채널 대상이 아니다: {relpath}. 진입 문서는 받는 길이 없다(출하본의 바뀐 부분을 손으로 옮긴다). 대상: {listed}"
            ));
        } else {
            ctx.out.err_line(&format!("오류: 어댑터 config 채널 대상이 아니다: {relpath} (대상: {listed})"));
        }
        return Ok(Exit::Rejected);
    }
    let Some(judgment) = judged.judgments.iter().find(|judgment| judgment.target.relpath == relpath) else {
        let mut path = PathBuf::from(&ctx.home.root);
        path.extend(relpath.split('/'));
        ctx.out.err_line(&format!("오류: 채택자 트리에 그 파일이 없다: {}", display(&path)));
        return Ok(Exit::Rejected);
    };
    let ctx_plan = match plan_for_accept(ctx, judgment, guard)? {
        Ok(planned) => planned,
        Err(exit) => return Ok(exit),
    };
    let Some(accepted) = accept_file(ctx, judgment)? else { return Ok(Exit::Rejected) };
    if interrupted() {
        return Ok(Exit::Interrupted);
    }
    if !record_accepted(ctx, std::slice::from_ref(&accepted)) {
        return Ok(Exit::Rejected);
    }
    written.push(accepted.relpath.clone());
    for line in success_lines(&accepted) {
        ctx.out.line(&line);
    }
    match ctx_plan {
        Some(planned) => write_planned(ctx, &planned, written),
        None => Ok(Exit::Success),
    }
}

/// 받는 파일이 추적 설정 파일이면 하네스 설정 반영 계획(그 파일은 출하본 바이트로 본다) — 거부는 `[중단] {글}` 과 1, Ctrl+C 는 130.
fn plan_for_accept(ctx: &Ctx, judgment: &AdapterJudgment, guard: Option<&InterruptGuard>) -> Result<Result<Option<HarnessCtxPlan>, Exit>, PmError> {
    let relpath = judgment.target.relpath;
    if !HARNESS_CTX_FILES.iter().any(|(_, tracked)| *tracked == relpath) {
        return Ok(Ok(None));
    }
    let values = local_config_file(&ctx.home.local_conf).map_err(engine)?;
    let laid_down = [(relpath.to_string(), judgment.target.template.bytes.to_vec())];
    match plan_in_process(&ctx.home.root, &values, &laid_down, ctx.env, ctx.cwd, guard) {
        Ok(planned) => Ok(Ok(Some(planned))),
        Err(failure) => ctx_stop(ctx, failure).map(Err),
    }
}

/// 계획한 반영을 쓴다(알림, 잠금 안 쓰기, `  ✓ 하네스 설정 반영:` 줄).
fn write_planned(ctx: &Ctx, planned: &HarnessCtxPlan, written: &mut Vec<String>) -> Result<Exit, PmError> {
    let root = DestRoot::pin(&ctx.home.root).map_err(engine)?;
    match write_and_print(&ctx.home, &root, ctx.out, planned, ctx.clock) {
        Ok(changed) => {
            written.extend(changed);
            Ok(Exit::Success)
        }
        Err(failure) => ctx_stop(ctx, failure),
    }
}

/// 반영 실패 → `[중단] {글}` 과 1, Ctrl+C 는 130, 엔진 오류.
fn ctx_stop(ctx: &Ctx, failure: CtxFailure) -> Result<Exit, PmError> {
    match failure {
        CtxFailure::Refused(error) | CtxFailure::WriteStage(error) => {
            ctx.out.err_line(&format!("[중단] {}", failure_text(&error)));
            Ok(Exit::Rejected)
        }
        CtxFailure::Interrupted => Ok(Exit::Interrupted),
        CtxFailure::Engine(error) => Err(PmError::Engine(error)),
    }
}

/// 세트에서 빼는 판정과 그 까닭.
fn excluded_reason(status: ConfigStatus) -> Option<&'static str> {
    match status {
        ConfigStatus::Edited => Some("채택자 편집분"),
        ConfigStatus::Unrecorded => Some("기록이 없어 편집 여부 판정 불가"),
        _ => None,
    }
}

/// `--accept-all` — in-sync 가 아닌 판정 가운데 편집분·기록 없음을 알리고 빼고, 남은 무편집분을 먼저 보인 뒤 파일마다 다시 판정해 받아들인다.
/// 기록은 끝에 한 번 쓴다. 실패나 제외가 있으면 1.
fn accept_set(ctx: &Ctx, judged: &Judged, interrupted: &dyn Fn() -> bool, guard: Option<&InterruptGuard>, written: &mut Vec<String>) -> Result<Exit, PmError> {
    let candidates: Vec<&AdapterJudgment> = judged.judgments.iter().filter(|judgment| judgment.status != ConfigStatus::InSync).collect();
    let (excluded, targets): (Vec<&AdapterJudgment>, Vec<&AdapterJudgment>) =
        candidates.into_iter().partition(|judgment| excluded_reason(judgment.status).is_some());
    for item in &excluded {
        let target = &item.target;
        ctx.out.line(&format!(
            "→ 세트 수용 제외({}): {} · {} · {} — 받으려면 `{FACADE_PROG} sync-adapter-config --accept {}`",
            excluded_reason(item.status).unwrap_or_default(),
            target.relpath,
            target.harness,
            target.mode,
            target.relpath
        ));
    }
    if targets.is_empty() {
        let tail = if excluded.is_empty() { "(전부 상류와 동일)." } else { "(편집분 제외 후 남은 대상 없음)." };
        ctx.out.line(&format!("어댑터 config 세트 수용 대상 없음 {tail}"));
        return Ok(if excluded.is_empty() { Exit::Success } else { Exit::Rejected });
    }
    ctx.out.line(&format!("# 세트 수용 대상 {}건 (소스: pm {ENGINE_REV})", targets.len()));
    for item in &targets {
        ctx.out.line(&judgment_line(item));
    }
    let (mut accepted, mut failed) = (Vec::new(), 0usize);
    for item in &targets {
        if interrupted() {
            return Ok(Exit::Interrupted);
        }
        let relpath = item.target.relpath;
        let current = judge_adapter_configs(&ctx.home.root, &judged.receipt, &judged.harnesses).map_err(engine)?;
        let Some(fresh) = current.iter().find(|judgment| judgment.target.relpath == relpath && excluded_reason(judgment.status).is_none()) else {
            ctx.out.err_line(&format!("오류: 어댑터 config 수용 실패 ({relpath} · raced): {SET_RACED}"));
            ctx.out.err_line(RACED_HINT);
            failed += 1;
            continue;
        };
        let ctx_plan = match plan_for_accept(ctx, fresh, guard)? {
            Ok(planned) => planned,
            Err(Exit::Interrupted) => return Ok(Exit::Interrupted),
            Err(_) => {
                failed += 1;
                continue;
            }
        };
        match accept_file(ctx, fresh)? {
            Some(item) => accepted.push((item, ctx_plan)),
            None => failed += 1,
        }
    }
    if interrupted() {
        return Ok(Exit::Interrupted);
    }
    let items: Vec<Accepted> = accepted.iter().map(|(item, _)| item.clone()).collect();
    if !items.is_empty() && !record_accepted(ctx, &items) {
        return Ok(Exit::Rejected);
    }
    for (item, ctx_plan) in &accepted {
        written.push(item.relpath.clone());
        for line in success_lines(item) {
            ctx.out.line(&line);
        }
        if let Some(planned) = ctx_plan {
            match write_planned(ctx, planned, written)? {
                Exit::Success => {}
                Exit::Interrupted => return Ok(Exit::Interrupted),
                _ => failed += 1,
            }
        }
    }
    let mut result = format!("# 세트 수용 결과: {}/{} 수용", targets.len() - failed, targets.len());
    if failed > 0 {
        result.push_str(&format!(" · {failed} 실패/거부"));
    }
    if !excluded.is_empty() {
        result.push_str(&format!(" · {} 편집분 제외", excluded.len()));
    }
    ctx.out.line(&result);
    Ok(if failed > 0 || !excluded.is_empty() { Exit::Rejected } else { Exit::Success })
}

#[cfg(test)]
mod tests {
    //! 인자 해석(Python `test_build_parser_routes_sync_adapter_config`, `test_build_parser_routes_accept_all_and_excludes_other_modes`,
    //! `test_sync_adapter_config_parser_check_is_exclusive`)과 명령 글·종료 코드·Ctrl+C(가짜 깃발)를 임시 홈과 대본 git(호출 0)으로 본다.
    use super::*;
    use crate::cli::{parse, PmCommand};
    use crate::config_cli::ConfigCommand;
    use crate::test_git::{ScriptedGit, TestHome};
    use pm_core::adapter_judgment::content_sha256;
    use pm_core::install_rules::Weight;
    use pm_infra::shipped::template_files;
    use std::ffi::OsString;

    fn parsed(args: &[&str]) -> Result<SyncAdapterArgs, i32> {
        let argv: Vec<OsString> = ["pm", "config", "sync-adapter-config"].iter().chain(args).map(OsString::from).collect();
        match parse(argv) {
            Ok(invocation) => match invocation.command {
                PmCommand::Config(ConfigCommand::SyncAdapterConfig(args)) => Ok(args),
                _ => panic!("sync-adapter-config 가 아니다"),
            },
            Err(error) => Err(error.exit_code()),
        }
    }

    /// 갈래는 하나만(둘 이상은 2), 인자 없음은 `--list`, `--from` 은 모르는 인자(2, D1), `--accept` 는 값이 있어야 한다.
    #[test]
    fn parser_routes_one_mode() {
        let none = parsed(&[]).unwrap();
        assert!(!none.list && !none.check && none.accept.is_none() && !none.accept_all);
        assert!(parsed(&["--accept-all"]).unwrap().accept_all);
        assert_eq!(parsed(&["--accept", ".codex/hooks.json"]).unwrap().accept.as_deref(), Some(".codex/hooks.json"));
        assert!(parsed(&["--check"]).unwrap().check && parsed(&["--list"]).unwrap().list);
        for bad in [&["--list", "--check"][..], &["--check", "--accept", "x"], &["--accept-all", "--list"], &["--accept-all", "--accept", "x"], &["--from", "x"], &["--accept"]] {
            assert_eq!(parsed(bad).err(), Some(2), "{bad:?}");
        }
    }

    /// codex 홈 — 어댑터 모양, 채널 설정과 진입 문서를 출하본 그대로, 설치 기록(하네스와 `shipped` 항목).
    fn codex_home(shipped: &str) -> TestHome {
        let home = TestHome::new();
        for (rel, file) in template_files("codex", Weight::Full).unwrap() {
            if [".codex/hooks.json", ".codex/config.toml", "AGENTS.md"].contains(&rel.as_str()) {
                home.write(&rel, std::str::from_utf8(file.bytes).unwrap());
            }
        }
        std::fs::create_dir_all(home.path(".agents/skills")).unwrap();
        home.write(".project_manager/install.json", &format!("{{\"harnesses\": [\"codex\"], \"schema\": 3, \"shipped\": {shipped}}}\n"));
        home
    }

    fn run_args(home: &TestHome, args: SyncAdapterArgs, interrupted: bool) -> (Exit, String, String) {
        let git = ScriptedGit::new();
        let ctx = home.ctx(&git);
        let exit = finish(&ctx, run_with(&ctx, &args, &|| interrupted, None, &mut Vec::new()), interrupted).unwrap();
        assert!(git.argvs().is_empty(), "git 을 불렀다(D19)");
        let (out, err) = home.take();
        (exit, out, err)
    }

    fn mode(list: bool, check: bool, accept: Option<&str>, accept_all: bool) -> SyncAdapterArgs {
        SyncAdapterArgs { list, check, accept: accept.map(str::to_string), accept_all }
    }

    fn hooks_entry(sha: &str) -> String {
        format!(r#"{{".codex/hooks.json": {{"sha256": "{sha}", "template": "templates/codex/.codex/hooks.json", "template_sha256": "old", "version": "v1.9.0"}}}}"#)
    }

    /// 목록 바이트(소스 표기 D1), 기록 없는 홈 `[중단]`, 검사 — in-sync 인데 기록 없는 managed 는 수렴(D7), report 차이는 막지 않음, 무편집·편집
    /// managed 의 처방. `test_sync_adapter_config_check_exit_and_actionable_fix`(5펼침), `…_in_sync_unrecorded_prescribes_real_pm_update`,
    /// `…_report_only_drift_is_nonblocking`(바꿔 옮김), `test_sync_adapter_config_check_exposes_the_same_change_lines`(바꿔 옮김: 기록 없는
    /// 진입 문서의 한 줄). 버전 요약은 목록 앞이고 끝 수명 줄은 없다(D6).
    #[test]
    fn list_and_check_texts() {
        let home = codex_home("{}");
        let (exit, out, err) = run_args(&home, mode(false, false, None, false), false);
        assert_eq!((exit, err.as_str()), (Exit::Success, ""));
        assert_eq!(
            out,
            format!(
                "# 어댑터 config 판정 (소스: pm {ENGINE_REV})\n  - .codex/config.toml · codex · report · 최신 (template 과 동일)\n  - .codex/hooks.json · codex · managed · 최신 (template 과 동일)\n  수용(백업 후 상류 값 채택): pm config sync-adapter-config --accept <경로> · 무편집분 일괄은 --accept-all\n"
            )
        );
        let (exit, out, err) = run_args(&home, mode(false, true, None, false), false);
        assert_eq!(exit, Exit::Success, "{err}");
        assert!(out.starts_with("⚠️  인스턴스 소유 템플릿 좌표 미기록·수동 확인 — 자동 비교 생략(변경 없음 아님).\n# 어댑터 config 판정"), "{out}");
        assert!(out.ends_with("✓ managed 어댑터 config 일치 확인 (template 내용 + 기록의 dest hash).\n") && err.is_empty(), "{out}");
        home.write(".codex/config.toml", "# 채택자 편집\n");
        assert_eq!(run_args(&home, mode(false, true, None, false), false).0, Exit::Success);
        home.write(".codex/hooks.json", "{}\n");
        home.write(".project_manager/install.json", &format!("{{\"harnesses\": [\"codex\"], \"shipped\": {}}}\n", hooks_entry(&content_sha256(b"{}\n"))));
        let (exit, _, err) = run_args(&home, mode(false, true, None, false), false);
        assert_eq!(exit, Exit::Rejected);
        assert_eq!(err, "[중단] managed 어댑터 config 불일치:\n  - .codex/hooks.json: unedited\n    → `pm update`를 재실행해 백업·자동 갱신·기록 올림을 완료하라.\n");
        home.write(".project_manager/install.json", &format!("{{\"harnesses\": [\"codex\"], \"shipped\": {}}}\n", hooks_entry("other")));
        let (exit, _, err) = run_args(&home, mode(false, true, None, false), false);
        assert_eq!(exit, Exit::Rejected);
        assert_eq!(
            err,
            "[중단] managed 어댑터 config 불일치:\n  - .codex/hooks.json: edited\n    → `pm config sync-adapter-config --accept .codex/hooks.json` (백업 후 상류 값 수용·기록에 올림).\n"
        );
        let (_, out, _) = run_args(&home, mode(false, false, None, false), false);
        assert!(out.contains("  - .codex/hooks.json · codex · managed · 채택자 편집 — 보존(수용은 --accept)\n"), "{out}");
        assert!(out.contains("  - .codex/config.toml · codex · report · 기록 없음 — 보고 전용(수용은 --accept)\n"), "{out}");
        std::fs::remove_file(home.path(".project_manager/install.json")).unwrap();
        let (exit, out, err) = run_args(&home, mode(false, true, None, false), false);
        assert_eq!((exit, out.as_str()), (Exit::Rejected, ""));
        assert_eq!(err, format!("[중단] 홈에 .project_manager/install.json 이 없어 설치된 하네스를 알 수 없다: {}. git 이 추적하는 파일이므로 사용자가 터미널에서 git 으로 되살린 뒤 같은 명령을 다시 실행한다 (예: git checkout HEAD -- .project_manager/install.json). 1.x 에서 올리다 멈춘 홈이면 pm update 를 다시 실행한다\n", pm_infra::paths::display(&home.home.root)));
    }

    /// 받아들이기 — 대상 밖·진입 문서·없는 파일의 글, 성공 글과 기록 항목, Ctrl+C(가짜 깃발)는 교체 뒤 기록을 쓰지 않고 130. 세트는 깃발이 서 있으면
    /// 아무 파일도 바꾸지 않는다.
    #[test]
    fn accept_texts_and_interrupt() {
        let home = codex_home("{}");
        let (exit, _, err) = run_args(&home, mode(false, false, Some(".codex/nope.json"), false), false);
        assert_eq!((exit, err.as_str()), (Exit::Rejected, "오류: 어댑터 config 채널 대상이 아니다: .codex/nope.json (대상: .codex/config.toml, .codex/hooks.json)\n"));
        let (_, _, err) = run_args(&home, mode(false, false, Some("AGENTS.md"), false), false);
        assert_eq!(
            err,
            "오류: 어댑터 config 채널 대상이 아니다: AGENTS.md. 진입 문서는 받는 길이 없다(출하본의 바뀐 부분을 손으로 옮긴다). 대상: .codex/config.toml, .codex/hooks.json\n"
        );
        std::fs::remove_file(home.path(".codex/hooks.json")).unwrap();
        let (_, _, err) = run_args(&home, mode(false, false, Some(".codex/hooks.json"), false), false);
        let mut missing = home.home.root.clone();
        missing.extend([".codex", "hooks.json"]);
        assert_eq!(err, format!("오류: 채택자 트리에 그 파일이 없다: {}\n", pm_infra::paths::display(&missing)));
        home.write(".codex/hooks.json", "{}\n");
        let record_before = home.read(".project_manager/install.json");
        let (exit, out, _) = run_args(&home, mode(false, false, Some(".codex/hooks.json"), false), true);
        assert_eq!((exit, out.as_str()), (Exit::Interrupted, ""));
        assert_eq!(home.read(".project_manager/install.json"), record_before, "Ctrl+C 뒤 기록을 썼다");
        assert_ne!(home.read(".codex/hooks.json"), "{}\n");
        home.write(".codex/hooks.json", "{}\n");
        let (exit, out, err) = run_args(&home, mode(false, false, Some(".codex/hooks.json"), false), false);
        assert_eq!((exit, err.as_str()), (Exit::Success, ""));
        assert_eq!(out.lines().next(), Some("✓ 어댑터 config 수용: .codex/hooks.json (백업 .pm_import_backups/2026-12-10/.codex/hooks.json.1)"));
        assert!(out.contains("  ⚠️ codex 세션에서 `/hooks` 로 훅을 다시 승인해야"), "{out}");
        assert!(home.read(".project_manager/install.json").contains("\"template\": \"templates/codex/.codex/hooks.json\""));
        home.write(".codex/hooks.json", "{}\n");
        home.write(".project_manager/install.json", &format!("{{\"harnesses\": [\"codex\"], \"shipped\": {}}}\n", hooks_entry(&content_sha256(b"{}\n"))));
        let (exit, out, _) = run_args(&home, mode(false, false, None, true), true);
        assert_eq!(exit, Exit::Interrupted);
        assert!(out.starts_with("# 세트 수용 대상 1건"), "{out}");
        assert_eq!(home.read(".codex/hooks.json"), "{}\n");
    }
}
