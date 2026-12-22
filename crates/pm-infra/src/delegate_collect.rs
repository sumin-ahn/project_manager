//! 위임 라운드 사본 돌려받기 (Python `app/delegate_collect.py`).
//!
//! 판정(빈 양식, architect 계약, 리뷰 산출, developer 확인 명령과 `## 회귀` 기록)은 모두 board 교체 앞이다. 거절이면 board·기록·
//! run-dir 이 그대로다. 쓰기 차례는 board 잠금 안에서 돌려받음 행 덧붙이기 → 원자 교체 → board 동기 → developer 슬롯 커밋 → 티켓
//! 자리 지우기다(D5). 돌려받았지만 티켓 자리가 남은 행을 다시 부르면 남은 정리를 끝내고, 티켓 자리까지 없으면 거절한다(D7).
//!
//! 사용자 지시(2026-12-11)로 옮기지 않은 판정: "architect 시험의 `changed` 대상이 변경 집합에 있어야 한다", "fix 계약의 시험
//! 대상 또는 location 파일이 변경 집합에 있어야 한다", 마지막 fix 돌려받기 실패의 끝 단계 거부(`TerminalFixCollectError`).

use crate::ctx::Ctx;
use crate::delegate_copy_git::{assert_developer_commit_tree, assert_review_tree_unchanged, commit_developer_round_output};
use crate::delegate_copy_store::{
    append_record, assert_slot_run_dir_chain_is_plain, cluster_run_rows, delegate_round_record, expected_slot_round_path, lexists,
    pm_home_root, prune_empty_run_dir, read_slot_round_text, required_ordinal, row_text, same_lexical_path, set_key, CopyCwd, CopyError,
};
use crate::delegate_prepare::{board_path_under, locked, name_mismatch};
use crate::delegate_records::row_ticket_relative_dir;
use crate::fs::{force_rmtree, is_absent, read_text_keep_newlines, FsError};
use crate::paths::{display, resolve_lenient, tickets_dir};
use crate::review_command::{ConfirmationError, ConfirmationRuns};
use crate::review_evidence::{architect_tests_from_rounds, contract_error, delegate_verification};
use crate::round_maintenance::rounds_mutation_sync_paths;
use crate::round_store::replace_round;
use crate::stores::{load_rounds, RoundsLoadError};
use crate::ticket_store::find_ticket_exact;
use pm_core::delegate_errors::DelegateError;
use pm_core::delegate_rounds::{parse_developer_regression_record, TicketCollectResult};
use pm_core::exit::EngineError;
use pm_core::markdown_text::normalized_newlines;
use pm_core::review::{ReviewError, INTERNAL_REVIEW_ROLE, PM_REVIEW_CONFIRMATION_RESOLVED, PM_REVIEW_VERIFY_BLOCK, PM_REVIEW_VERIFY_GAP_REASON, REVIEW_ROLES};
use pm_core::review_contract::{contract_test_requirement, parse_architect_tests, review_collect_problem, ContractTarget, ContractTestRequirement};
use pm_core::review_state::{parse_pm_review_accepted, pm_owned_contract_ids, review_engine_error, verify_round_declarations};
use pm_core::round_form::dev_round_form_verify_rows;
use pm_core::round_rules::Round;
use pm_pycompat::pyfmt::py_repr_str;
use pm_pycompat::pyjson::JValue;
use std::path::{Path, PathBuf};

const ARCHITECT_ROLE: &str = "architect";
const DEVELOPER_ROLE: &str = "developer";
const DRAFT_STATUS: &str = "draft";
/// 기록 행 `collected_at` 이 마지막 행에 이미 있을 때(Rust 만, D5·D7).
const COLLECTED_KEY: &str = "collected_at";

/// 묶음 돌려받기 한 건의 결과 — 티켓별로 독립이다. `result` 의 `Err` 는 그 티켓만의 거절이다.
#[derive(Debug)]
pub struct ClusterCollectOutcome {
    pub ticket: String,
    pub copy: PathBuf,
    pub result: Result<TicketCollectResult, DelegateError>,
}

/// 판정 입력(명세와 라운드)을 읽지 못한 실패를 거절 글로(깊이 초과는 엔진 오류).
fn unreadable_input(ticket: &str, detail: &str) -> String {
    format!("돌려받기 판정 입력을 읽지 못했습니다: {ticket}: {detail}")
}

/// 판정 입력 — 명세 글과 라운드. 명세가 없거나 읽지 못하면 거절 글(값 계약)이다.
fn judgment_inputs(ctx: &Ctx, ticket: &str) -> Result<Result<(String, Vec<Round>), String>, CopyError> {
    let Some((_, spec_path)) = find_ticket_exact(&ctx.home, ticket)? else {
        return Ok(Err(format!("티켓 명세를 찾지 못해 돌려받기 판정을 낼 수 없습니다: {ticket}")));
    };
    let spec = match read_text_keep_newlines(&spec_path) {
        Ok(spec) => spec,
        Err(error) => return Ok(Err(unreadable_input(ticket, &error.to_string()))),
    };
    match load_rounds(&tickets_dir(&ctx.home), ticket) {
        Ok(rounds) => Ok(Ok((spec, rounds))),
        Err(RoundsLoadError::Rounds(error)) => Ok(Err(unreadable_input(ticket, &error.0))),
        Err(RoundsLoadError::Engine(error)) if error.kind == "깊이 초과" => Err(error.into()),
        Err(RoundsLoadError::Engine(error)) => Ok(Err(unreadable_input(ticket, &error.detail))),
    }
}

/// 리뷰 오류 — 깊이 초과는 엔진 오류, 그 밖은 거절 글.
fn review_refusal(error: ReviewError, prefix: &str) -> Result<String, CopyError> {
    if error.json_too_deep {
        return Err(review_engine_error(error).into());
    }
    Ok(format!("{prefix}[{}]: {}", error.code.as_str(), error.message))
}

/// `collect_ticket_copy(home, copy_path=, cwd=)` — 슬롯 라운드 파일로 board 라운드 파일을 원자 교체하고 그 티켓 자리를 닫는다.
/// 빈 양식 그대로면 board 를 바꾸지 않고 경고만 낸다(자리는 남긴다).
pub fn collect_ticket_copy(ctx: &Ctx, copy: &Path, cwd: &CopyCwd) -> Result<TicketCollectResult, CopyError> {
    let tree = cwd.repo_root();
    let home_root = resolve_lenient(&pm_home_root(&ctx.home))?;
    let row = delegate_round_record(ctx, copy)?;
    if row.get("abandoned_at").is_some() {
        return Err(CopyError::delegate(format!("이미 포기된 준비는 돌려받을 수 없습니다: {}", display(copy))));
    }
    let expected = expected_slot_round_path(tree, &row)?;
    if !copy.is_absolute() || !same_lexical_path(copy, &expected) {
        return Err(CopyError::delegate(format!(
            "위임 라운드 기록이 인가한 라운드 경로와 불일치 — 돌려받지 않습니다: 요청={} · 기록 인가={}",
            display(copy),
            display(&expected)
        )));
    }
    let run_dir = expected.parent().map_or_else(PathBuf::new, Path::to_path_buf);
    let resume = row.get(COLLECTED_KEY) != Some(&JValue::Null);
    if resume && !lexists(&run_dir)? {
        return Err(CopyError::delegate(format!("이미 돌려받은 준비입니다: {}", display(copy))));
    }
    assert_slot_run_dir_chain_is_plain(tree, &row_ticket_relative_dir(&row))?;
    // 돌려받은 행의 다시 실행에서 사본이 없으면(자리 지우기가 사본을 지운 뒤 멈춤 등) 사본 읽기·board 비교·판정·교체를 건너뛰고
    // 동기·슬롯 커밋·자리 지우기만 한다(설계 5.5절 2). 다시 실행이 아니면 사본 읽기 실패는 그대로 거절이다.
    let copy_gone = resume && !lexists(&expected)?;
    let text = if copy_gone { String::new() } else { read_slot_round_text(&expected)? };
    let board_path = board_path_under(&home_root, &row);
    if board_path.file_name() != expected.file_name() {
        return Err(name_mismatch(&board_path, &expected));
    }
    let (ticket, role) = (row_text(&row, "ticket").to_string(), row_text(&row, "role").to_string());
    let ordinal = required_ordinal(&row)?;
    let board_name = board_path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    if copy_gone {
        return finish_collect_with(ctx, tree, copy, &run_dir, &board_path, &ticket, &role, true, None);
    }
    if role == INTERNAL_REVIEW_ROLE {
        assert_review_tree_unchanged(ctx.git, tree, &row, &expected)?;
    }
    let reserved = match read_text_keep_newlines(&board_path) {
        Ok(reserved) => reserved,
        Err(FsError::Io { error, .. }) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(CopyError::delegate(format!("board 라운드 파일이 없습니다(예약 소실): {}", display(&board_path))));
        }
        Err(error) => return Err(CopyError::delegate(format!("board 라운드 파일 읽기 실패: {}: {error}", display(&board_path)))),
    };
    let replaced_already = normalized_newlines(&text) == normalized_newlines(&reserved);
    if replaced_already && !resume {
        ctx.out.err_line(&format!(
            "경고: ticket collect 산출 없음 — 준비가 만든 라운드 빈 양식 그대로입니다: ticket={ticket} {board_name} · run-dir 을 유지합니다: {}",
            display(&run_dir)
        ));
        return Ok(TicketCollectResult { changed: false, sync_ready: true });
    }
    if !replaced_already {
        let preserved = format!(
            "board 라운드 파일과 slot run-dir 은 그대로 보존했습니다 — 사본을 고쳐 같은 경로로 다시 돌려받으세요: round={board_name} · copy={}",
            display(&expected)
        );
        if let Some(problem) = round_problem(ctx, tree, &row, &text, &reserved, ordinal)? {
            return Err(CopyError::delegate(match problem {
                Problem::Architect(problem) => format!("architect 라운드 돌려받기 거부 — {problem}. {preserved}"),
                Problem::Review(problem) => format!("리뷰 라운드 돌려받기 거부 — {problem}. {preserved}"),
                Problem::Developer(problem) => format!("developer 라운드 돌려받기 거부 — {problem}. {preserved}"),
                Problem::Stop(text) => text,
            }));
        }
    }
    let collected = if replaced_already || resume {
        None
    } else {
        let mut collected = row.clone();
        set_key(&mut collected, COLLECTED_KEY, JValue::Str(crate::clock::iso_utc_auto(ctx.clock.now())));
        Some(collected)
    };
    let replacement = if replaced_already { None } else { Some((collected.as_ref(), text.as_str())) };
    finish_collect_with(ctx, tree, copy, &run_dir, &board_path, &ticket, &role, resume, replacement)
}

/// 잠금 안 돌려받음 행 덧붙이기(첫 실행만)와 board 교체(`replacement` 가 있을 때) → 동기(draft 아님) → developer 슬롯 커밋 → 자리
/// 지우기 → 다시 실행이면 남은 정리 한 줄.
#[allow(clippy::too_many_arguments)]
fn finish_collect_with(
    ctx: &Ctx,
    tree: &Path,
    copy: &Path,
    run_dir: &Path,
    board_path: &Path,
    ticket: &str,
    role: &str,
    resume: bool,
    replacement: Option<(Option<&JValue>, &str)>,
) -> Result<TicketCollectResult, CopyError> {
    let is_draft = locked(&ctx.home, || {
        let Some((status, _)) = find_ticket_exact(&ctx.home, ticket)? else {
            return Err(CopyError::delegate(format!("돌려받을 티켓 명세가 없습니다: {ticket}")));
        };
        if let Some((collected, text)) = replacement {
            if let Some(collected) = collected {
                append_record(&ctx.home, collected)?;
            }
            replace_round(board_path, text)?;
        }
        Ok(status == DRAFT_STATUS)
    })?;
    let sync_ready = if is_draft {
        true
    } else {
        let message = format!("ticket-collect {ticket} {role}");
        rounds_mutation_sync_paths(&ctx.home, ctx.git, ctx.env, ctx.clock, ctx.out, &message, &[board_path.to_path_buf()])?
    };
    if role == DEVELOPER_ROLE {
        if let Some(message) = commit_developer_round_output(ctx, tree, ticket)? {
            ctx.out.line(&format!("슬롯 커밋: {ticket} — {message} ({})", display(tree)));
        }
    }
    force_rmtree(run_dir)?;
    prune_empty_run_dir(run_dir)?;
    if resume {
        ctx.out.err_line(&format!("ticket collect: 앞선 돌려받기의 남은 정리를 마쳤습니다: {}", display(copy)));
    }
    Ok(TicketCollectResult { changed: true, sync_ready })
}

/// 역할별 판정의 거절.
enum Problem {
    Architect(String),
    Review(String),
    Developer(String),
    /// 글 전체가 정해진 멈춤(검증 방법 정하지 않음).
    Stop(String),
}

/// 역할별 판정(교체 앞). 통과면 None.
fn round_problem(ctx: &Ctx, tree: &Path, row: &JValue, text: &str, reserved: &str, ordinal: u64) -> Result<Option<Problem>, CopyError> {
    let ticket = row_text(row, "ticket");
    let role = row_text(row, "role");
    if role == ARCHITECT_ROLE {
        let checked = parse_architect_tests(text).map_err(contract_error).and_then(|tests| match tests {
            Some(_) => Ok(()),
            None => require_contract_for_command_verification(ctx, tree),
        });
        return match checked {
            Ok(()) => Ok(None),
            Err(CopyError::Delegate(error)) => Ok(Some(Problem::Architect(error.message().to_string()))),
            Err(error) => Err(error),
        };
    }
    if REVIEW_ROLES.contains(&role) {
        return Ok(review_round_problem(ctx, text, ticket, role, ordinal)?.map(Problem::Review));
    }
    if role != DEVELOPER_ROLE {
        return Ok(None);
    }
    assert_developer_commit_tree(ctx, tree)?;
    let verification = delegate_verification(ctx, tree)?;
    if let Some(found) = verification.as_ref().filter(|found| found.unset()) {
        let repo = &found.repo;
        let board_name = row_text(row, "board_rel").rsplit('/').next().unwrap_or_default().to_string();
        let copy = expected_slot_round_path(tree, row)?;
        return Ok(Some(Problem::Stop(format!(
            "developer 라운드 돌려받기 멈춤: 검증 방법이 정해지지 않았습니다(저장소 {repo}). `pm config verify {repo} none` 또는 `pm config verify {repo} \"command: <명령>\"` 로 정한 뒤 같은 경로로 다시 돌려받으세요. board 라운드 파일과 slot run-dir 은 그대로 보존했습니다: round={board_name} · copy={}. `command:` 로 정했다면 사본 끝에 `## 회귀` 절(커맨드 줄은 그 명령, 결과 줄은 그 명령을 돌린 `rc=0` 결과)을 적은 뒤 다시 돌려받으세요.",
            display(&copy)
        ))));
    }
    let regression_command = verification.as_ref().and_then(|found| found.command()).map(str::to_string);
    let runs = ConfirmationRuns::default();
    Ok(developer_round_problem(ctx, &runs, text, reserved, ticket, ordinal, tree, regression_command.as_deref())?.map(Problem::Developer))
}

/// `_require_contract_for_command_verification(home, cwd)` — 계약 없는 architect 산출은 검증이 명령 실행이면 거절.
fn require_contract_for_command_verification(ctx: &Ctx, tree: &Path) -> Result<(), CopyError> {
    match delegate_verification(ctx, tree)? {
        Some(found) if found.command().is_some() => Err(CopyError::delegate(format!(
            "검증 방법이 명령 실행이라(저장소 {}) 설계 계약이 필요합니다. 붙일 시험이 없으면 tests 를 빈 배열로 두고 no_tests_reason 에 사유를 적습니다",
            found.repo
        ))),
        _ => Ok(()),
    }
}

/// `_review_round_collect_problem` — 리뷰 산출 판정의 입력(명세, 자기 순번을 뺀 라운드)을 읽어 R4-02 판정에 넘긴다.
fn review_round_problem(ctx: &Ctx, text: &str, ticket: &str, role: &str, ordinal: u64) -> Result<Option<String>, CopyError> {
    let (spec, rounds) = match judgment_inputs(ctx, ticket)? {
        Ok(inputs) => inputs,
        Err(problem) => return Ok(Some(problem)),
    };
    let corpus: Vec<Round> = rounds.into_iter().filter(|item| !(item.role == role && item.ordinal == ordinal)).collect();
    Ok(review_collect_problem(text, &spec, &corpus, role)?)
}

/// `_target_within_tree` — 트리 안을 가리키는 절대 경로 대상은 트리 상대 경로로 돌린다(그래야 `existing:` 확인을 받는다).
fn target_within_tree(target: ContractTarget, tree: &Path) -> Result<ContractTarget, CopyError> {
    if target.in_tree || !Path::new(&target.path).is_absolute() {
        return Ok(target);
    }
    let resolved = resolve_lenient(Path::new(&target.path))?;
    match resolved.strip_prefix(resolve_lenient(tree)?) {
        Ok(relative) => Ok(ContractTarget { path: crate::delegate_copy_store::as_posix(relative), in_tree: true }),
        Err(_) => Ok(target),
    }
}

/// `_existing_test_problem` — 고치지 않고 다시 돌리는 기존 시험(`existing:`)은 트리 안이면 정규 파일이어야 한다. 없음은
/// `NotFound`·`NotADirectory` 이고(D13) 그 밖의 OS 오류는 엔진 오류다.
fn existing_test_problem(target: &ContractTarget, tree: &Path, label: &str) -> Result<Option<String>, CopyError> {
    if !target.in_tree {
        return Ok(None);
    }
    let path = tree.join(&target.path);
    match std::fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => Ok(None),
        Ok(_) => Ok(Some(format!("{label} 정규 파일이 아닙니다: {}", target.path))),
        Err(error) if is_absent(&error) => Ok(Some(format!("{label} 파일이 없습니다: {}", target.path))),
        Err(error) => Err(FsError::io(error, &path).into()),
    }
}

/// 계약 대상 칸이 `existing:` 면 그 파일 확인. 계약 칸을 읽지 못하면 그 거절 글.
fn existing_requirement_problem(value: &str, field: &str, required: bool, tree: &Path, label: &str) -> Result<Option<String>, CopyError> {
    match contract_test_requirement(value, field, required) {
        Err(error) => Ok(Some(error.message().to_string())),
        Ok(ContractTestRequirement::Existing(target)) => existing_test_problem(&target_within_tree(target, tree)?, tree, label),
        Ok(_) => Ok(None),
    }
}

/// fix 계약의 한 칸.
fn contract_field<'a>(contract: &'a [(String, String)], key: &str) -> &'a str {
    contract.iter().find(|(name, _)| name == key).map_or("", |(_, value)| value)
}

/// `_developer_round_collect_problem` — developer 라운드 돌려받기 판정(교체 앞). 지운 verify 행, architect 계약 명령, fix 계약
/// 명령, `## 회귀` 기록, 이번 라운드가 선언한 기계 확인 행을 본다. 통과면 None.
#[allow(clippy::too_many_arguments)]
fn developer_round_problem(
    ctx: &Ctx,
    runs: &ConfirmationRuns,
    text: &str,
    reserved: &str,
    ticket: &str,
    ordinal: u64,
    tree: &Path,
    regression_command: Option<&str>,
) -> Result<Option<String>, CopyError> {
    let (spec, rounds) = match judgment_inputs(ctx, ticket)? {
        Ok(inputs) => inputs,
        Err(problem) => return Ok(Some(problem)),
    };
    let architect_tests = match architect_tests_from_rounds(&rounds, regression_command.is_some()) {
        Ok(tests) => tests,
        Err(CopyError::Delegate(error)) => return Ok(Some(error.message().to_string())),
        Err(error) => return Err(error),
    };
    let is_fix = rounds.iter().any(|item| item.role == INTERNAL_REVIEW_ROLE && item.ordinal < ordinal && !item.pending);
    let form_rows = dev_round_form_verify_rows(&normalized_newlines(reserved))
        .map_err(|_| EngineError::new("깊이 초과", format!("예약 빈 양식의 {PM_REVIEW_VERIFY_BLOCK} 블록 JSON 겹침 깊이 초과: ordinal={ordinal}")))?;
    let Some(form_rows) = form_rows else {
        return Ok(Some(format!("예약 빈 양식의 {PM_REVIEW_VERIFY_BLOCK} 블록을 읽지 못해 돌려받기 판정을 낼 수 없습니다: ordinal={ordinal}")));
    };
    let mut filled = std::collections::BTreeMap::new();
    if !form_rows.is_empty() {
        let (rows, unfilled) = match verify_round_declarations(ordinal, text) {
            Ok(declarations) => declarations,
            Err(error) => return Ok(Some(review_refusal(error, &format!("{PM_REVIEW_VERIFY_BLOCK} 블록을 읽지 못했습니다"))?)),
        };
        let deleted: Vec<&str> = form_rows
            .iter()
            .map(|(finding_id, _)| finding_id.as_str())
            .filter(|finding_id| !rows.contains_key(*finding_id) && !unfilled.iter().any(|id| id == finding_id))
            .collect();
        if !deleted.is_empty() {
            return Ok(Some(format!(
                "빈 양식에 실린 verify 행을 지웠습니다: {} — 행은 지우지 말고 값만 갱신하세요(이번 라운드에 구현하지 않은 finding 은 machine_verifiable=false · reason={PM_REVIEW_VERIFY_GAP_REASON} 로 선언합니다)",
                deleted.join(", ")
            )));
        }
        filled = rows;
    }
    if !is_fix {
        for case in &architect_tests {
            let field = format!("architect 필수 테스트 {}.target", case.id);
            if let Some(problem) = existing_requirement_problem(&case.target, &field, true, tree, &format!("architect 기존 시험 {}", case.id))? {
                return Ok(Some(problem));
            }
        }
    }
    for case in &architect_tests {
        if let Some(problem) = runs.required_test_problem(ctx, &case.command, &case.expected, tree)? {
            return Ok(Some(format!("architect 필수 테스트 {} {problem}", case.id)));
        }
    }
    let mut accepted = None;
    if is_fix {
        let review = match parse_pm_review_accepted(&spec, &rounds) {
            Ok(review) => review,
            Err(error) => return Ok(Some(review_refusal(error, "fix 입력인 수락한 리뷰 지적을 읽지 못했습니다")?)),
        };
        let pm_owned = match pm_owned_contract_ids(&review, &filled, true) {
            Ok(ids) => ids,
            Err(error) if error.json_too_deep => return Err(review_engine_error(error).into()),
            Err(error) => return Ok(Some(error.message)),
        };
        for (finding, _) in &review.accepted {
            let Some(contract) = &finding.fix_contract else {
                return Ok(Some(format!(
                    "fix 입력 {}에 reviewer 수정·테스트 계약이 없습니다 — 코드 위치·오류 거동·수정 설계·회귀 테스트·명령·기대값이 모두 필요합니다",
                    finding.id
                )));
            };
            if pm_owned.contains(&finding.id) {
                continue;
            }
            let field = format!("reviewer 추가 회귀 {}.test", finding.id);
            let label = format!("reviewer 기존 시험 {}", finding.id);
            if let Some(problem) = existing_requirement_problem(contract_field(contract, "test"), &field, false, tree, &label)? {
                return Ok(Some(problem));
            }
            if let Some(problem) = runs.required_test_problem(ctx, contract_field(contract, "command"), contract_field(contract, "expected"), tree)? {
                return Ok(Some(format!("reviewer 추가 회귀 {} {problem}", finding.id)));
            }
        }
        accepted = Some(review);
    }
    if let Some(regression_command) = regression_command {
        let record = match parse_developer_regression_record(text) {
            Ok(record) => record,
            Err(error) => return Ok(Some(error.message().to_string())),
        };
        if record.command != regression_command {
            return Ok(Some(format!(
                "developer 전체 회귀 커맨드가 적용 검증 명령과 다릅니다: 기록={} · 기대={}",
                py_repr_str(&record.command),
                py_repr_str(regression_command)
            )));
        }
    }
    if form_rows.is_empty() {
        return Ok(None);
    }
    let declared: Vec<_> = filled.values().filter(|row| row.machine_verifiable).collect();
    if declared.is_empty() {
        return Ok(None);
    }
    let accepted = match accepted {
        Some(accepted) => accepted,
        None => match parse_pm_review_accepted(&spec, &rounds) {
            Ok(accepted) => accepted,
            Err(error) if error.json_too_deep => return Err(review_engine_error(error).into()),
            Err(error) => return Ok(Some(unreadable_input(ticket, &error.message))),
        },
    };
    for row in declared {
        if !accepted.accepted.iter().any(|(finding, _)| finding.id == row.id) {
            continue;
        }
        match runs.confirm(ctx, &row.command, tree, &row.expected) {
            Err(ConfirmationError::Refused(text)) => return Ok(Some(format!("verify {} 재현 커맨드를 실행하지 못했습니다: {text}", row.id))),
            Err(ConfirmationError::Engine(error)) => return Err(error.into()),
            Ok(run) if run.status == PM_REVIEW_CONFIRMATION_RESOLVED => {}
            Ok(run) => {
                return Ok(Some(format!(
                    "verify {} 재현 커맨드의 관측이 기대와 다릅니다: `{}` (cwd={}) · expected={} · 관측: {}",
                    row.id,
                    row.command,
                    display(tree),
                    py_repr_str(&row.expected),
                    run.observed
                )))
            }
        }
    }
    Ok(None)
}

/// `collect_cluster_copy(home, run_dir=, cwd=)` — run-dir 하나에 깔린 라운드 파일들을 티켓별로 돌려받는다. 행마다의 위임 거절은
/// 그 행의 결과로 담고 다음 행으로 간다. 그 밖의 오류는 전체를 멈춘다.
pub fn collect_cluster_copy(ctx: &Ctx, run_dir: &Path, cwd: &CopyCwd) -> Result<Vec<ClusterCollectOutcome>, CopyError> {
    let mut outcomes = Vec::new();
    for row in cluster_run_rows(ctx, run_dir)? {
        let expected = expected_slot_round_path(cwd.repo_root(), &row)?;
        let result = match collect_ticket_copy(ctx, &expected, cwd) {
            Ok(result) => Ok(result),
            Err(CopyError::Delegate(error)) => Err(error),
            Err(error) => return Err(error),
        };
        outcomes.push(ClusterCollectOutcome { ticket: row_text(&row, "ticket").to_string(), copy: expected, result });
    }
    Ok(outcomes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    fn tree() -> (TempDir, PathBuf) {
        let d = TempDir::new();
        let root = resolve_lenient(d.path()).unwrap();
        std::fs::create_dir_all(root.join("tests")).unwrap();
        std::fs::write(root.join("tests/test_x.py"), "x\n").unwrap();
        std::fs::write(root.join("a.py"), "a\n").unwrap();
        (d, root)
    }

    /// `existing:` 대상 확인 — 없음은 `NotFound` 와 중간이 파일인 `NotADirectory` 둘 다 "파일이 없습니다" 이고(D13), 폴더는 정규
    /// 파일 아님, 트리 밖 대상은 보지 않는다.
    #[test]
    fn existing_target_absence_covers_not_a_directory() {
        let (_d, root) = tree();
        let target = |path: &str, in_tree: bool| ContractTarget { path: path.into(), in_tree };
        assert_eq!(existing_test_problem(&target("tests/test_x.py", true), &root, "architect 기존 시험 AT-001").unwrap(), None);
        assert_eq!(
            existing_test_problem(&target("a.py/inner.py", true), &root, "architect 기존 시험 AT-001").unwrap(),
            Some("architect 기존 시험 AT-001 파일이 없습니다: a.py/inner.py".into())
        );
        assert_eq!(
            existing_test_problem(&target("tests/none.py", true), &root, "L").unwrap(),
            Some("L 파일이 없습니다: tests/none.py".into())
        );
        assert_eq!(existing_test_problem(&target("tests", true), &root, "L").unwrap(), Some("L 정규 파일이 아닙니다: tests".into()));
        assert_eq!(existing_test_problem(&target("/elsewhere/x.py", false), &root, "L").unwrap(), None);
    }

    /// 트리 안을 가리키는 절대 경로 대상은 트리 상대 경로로 돌려 `existing:` 확인을 받는다(Python
    /// `test_fix_collect_skips_change_and_existence_checks_outside_the_tree` 의 확인 몫).
    #[test]
    fn absolute_target_inside_the_tree_is_checked_as_relative() {
        let (_d, verbatim) = tree();
        // 계약 칸에 적는 절대 경로는 보통 꼴이다. Windows 시험 폴더는 `canonicalize` 의 `\\?\` 꼴이고 계약 경로 문법은 `?` 를 경로
        // 글자로 읽지 않으므로 접두를 뗀 꼴로 본다(Unix 는 그대로다).
        let text = crate::paths::display(&verbatim);
        let root = resolve_lenient(Path::new(text.strip_prefix(r"\\?\").unwrap_or(&text))).unwrap();
        let inside = ContractTarget { path: crate::paths::display(&root.join("tests/test_x.py")), in_tree: false };
        assert_eq!(target_within_tree(inside, &root).unwrap(), ContractTarget { path: "tests/test_x.py".into(), in_tree: true });
        let outside = ContractTarget { path: crate::paths::display(&root.parent().unwrap().join("other.py")), in_tree: false };
        assert!(!target_within_tree(outside, &root).unwrap().in_tree);
        let value = format!("existing: {}", crate::paths::display(&root.join("tests/missing.py")));
        assert_eq!(
            existing_requirement_problem(&value, "reviewer 추가 회귀 F-001.test", false, &root, "reviewer 기존 시험 F-001").unwrap(),
            Some("reviewer 기존 시험 F-001 파일이 없습니다: tests/missing.py".into())
        );
        assert_eq!(existing_requirement_problem("산문 대상", "f", false, &root, "L").unwrap(), None);
    }

    /// 리뷰 계약의 기존 시험 표지가 깨졌거나(빈 경로, 공백 없음, 경로 아닌 첫 토큰) 대상이 없거나 폴더면 명령 앞에서 거절이다(트리를
    /// 나가지 않는 `..` 는 풀어서 본다). 설계 계약의 기존 대상도 같은 글이고 트리 밖 대상은 보지 않는다(Python
    /// `test_t0981_malformed_existing_marker_is_not_prose`(5), `test_t0981_existing_test_requires_a_real_file_before_command`,
    /// `test_t0981_existing_test_rejects_directory_before_command`, `test_t1086_existing_architect_target_must_be_a_regular_file`(3).
    /// 명령이 돌지 않았다는 몫은 판정 차례(존재 확인이 명령 앞)가 보증한다).
    #[test]
    fn existing_markers_and_targets_refuse_before_any_command() {
        let (_d, root) = tree();
        std::fs::create_dir_all(root.join("tests/test_directory.py")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        let field = "reviewer 추가 회귀 F-003.test";
        let label = "reviewer 기존 시험 F-003";
        for value in [
            "existing:",
            "existing: src/test_wrong.py",
            "existing: tests/../test_escape.py",
            "existing:tests/test_x.py",
            "existing: tests/test_x.py임의접미사",
            "existing: tests/test_missing.py",
            "existing: tests/test_directory.py",
        ] {
            let problem = existing_requirement_problem(value, field, false, &root, label).unwrap();
            assert!(problem.is_some(), "{value}");
        }
        assert_eq!(existing_requirement_problem("existing: tests/test_missing.py", field, false, &root, label).unwrap().unwrap(), "reviewer 기존 시험 F-003 파일이 없습니다: tests/test_missing.py");
        assert_eq!(
            existing_requirement_problem("existing: tests/test_directory.py", field, false, &root, label).unwrap().unwrap(),
            "reviewer 기존 시험 F-003 정규 파일이 아닙니다: tests/test_directory.py"
        );
        assert_eq!(existing_requirement_problem("existing: tests/test_x.py", field, false, &root, label).unwrap(), None);
        let architect = ("architect 필수 테스트 AT-001.target", "architect 기존 시험 AT-001");
        assert_eq!(
            existing_requirement_problem("existing: tests/test_missing.py", architect.0, true, &root, architect.1).unwrap().unwrap(),
            "architect 기존 시험 AT-001 파일이 없습니다: tests/test_missing.py"
        );
        assert_eq!(
            existing_requirement_problem("existing: tests/test_directory.py", architect.0, true, &root, architect.1).unwrap().unwrap(),
            "architect 기존 시험 AT-001 정규 파일이 아닙니다: tests/test_directory.py"
        );
        assert_eq!(existing_requirement_problem("existing: /opt/hil/run.sh", architect.0, true, &root, architect.1).unwrap(), None);
    }

    /// 기존 시험 대상을 살피다 난 OS 오류(읽을 수 없는 부모 폴더)는 없음이 아니라 엔진 오류다(Python
    /// `test_t0981_existing_target_inspection_error_is_not_absence` 를 바꿔 옮김: `stat` 바꿔 끼우기 대신 실제 권한으로 만든다).
    #[cfg(unix)]
    #[test]
    fn existing_target_inspection_error_is_an_engine_error() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, root) = tree();
        std::fs::create_dir_all(root.join("locked")).unwrap();
        std::fs::write(root.join("locked/test_x.py"), "x\n").unwrap();
        std::fs::set_permissions(root.join("locked"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = existing_requirement_problem("existing: locked/test_x.py", "f", false, &root, "L");
        std::fs::set_permissions(root.join("locked"), std::fs::Permissions::from_mode(0o755)).unwrap();
        match result {
            Err(CopyError::Pm(error)) => assert!(format!("{error:?}").contains("locked/test_x.py"), "{error:?}"),
            other => panic!("엔진 오류가 아니다: {other:?}"),
        }
    }

    /// 라운드 블록 JSON 겹침이 상한을 넘으면 판정 입력 읽기는 거절 글이 아니라 종류 `깊이 초과` 의 엔진 오류로 끝난다. 그 밖의
    /// 라운드 읽기 실패(이름 문법을 벗어난 항목)는 거절 글이다.
    #[test]
    fn judgment_inputs_deep_round_block_is_engine_error() {
        let fixture = crate::harness::delegate_fixture::Fixture::new();
        let git = crate::git::RealGit::new(&fixture.env).unwrap();
        let ctx = fixture.ctx(&git);
        let tickets = tickets_dir(&ctx.home);
        std::fs::create_dir_all(tickets.join("open")).unwrap();
        std::fs::write(tickets.join("open/T-0001-deep.md"), "---\nid: T-0001\ntitle: t\nstatus: open\n---\n\n본문\n").unwrap();
        let rounds = tickets.join("rounds/T-0001");
        std::fs::create_dir_all(&rounds).unwrap();
        std::fs::write(rounds.join("notes.md"), "x\n").unwrap();
        let Ok(Err(refusal)) = judgment_inputs(&ctx, "T-0001") else { panic!("이름 문법 위반은 거절 글이어야 한다") };
        assert!(refusal.starts_with("돌려받기 판정 입력을 읽지 못했습니다: T-0001: "), "{refusal}");
        std::fs::remove_file(rounds.join("notes.md")).unwrap();
        let deep = format!("## 리뷰 (code-reviewer · 2026-01-02)\n\n```pm-review-v1\n{{\"a\":{}{}}}\n```\n", "[".repeat(200), "]".repeat(200));
        std::fs::write(rounds.join("01-code-reviewer.md"), deep).unwrap();
        match judgment_inputs(&ctx, "T-0001") {
            Err(CopyError::Pm(pm_core::exit::PmError::Engine(error))) => assert_eq!(error.kind, "깊이 초과", "{error:?}"),
            other => panic!("깊이 초과 엔진 오류가 아니다: {other:?}"),
        }
    }
}
