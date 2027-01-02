//! 전체 시험의 대상, 판정, 돌리기.
//!
//! 전체 시험을 돌리는 자리(제출, 리뷰 앞, 종결, push 훅, `pm board regression`)는 모두 여기의 `judged` 와 `full_tests` 로 본다. 시험한 내용의
//! 열쇠와 명령이 같은 통과 기록이 있으면 다시 돌리지 않는다. 실패와 까닭은 묶음 기록으로 다른 PC 와 나눈다.

use crate::clock::now_local;
use crate::ctx::Ctx;
use crate::finish_git::current_branch;
use crate::git::git_head_at;
use crate::paths::{display, normalize_absolute};
use crate::pool_store::read_records;
use crate::record_push::{push_record, Place, Planned};
use crate::regression_store::{add_row, read_rows};
use crate::session_commit::{commit_and_tree, git_ok, slot_changes, SlotChange, UNTRACKED};
use crate::shell_run::{run_logged_until, run_tee};
use crate::stores::{areas_rows, local_config_file};
use crate::ticket_store::{all_clusters_strict, cluster_record_path, load_cluster, read_ticket, record_id, write_ticket};
use crate::verification::{home_row_names, resolve, run, tree_target, VerifyTarget, VerifyTargetError};
use crate::worktree_pool::{slot_worktree_at, SlotOpError, SlotRefusal};
use pm_core::conf_schema::platform_test_commands;
use pm_core::exit::{EngineError, PmError};
use pm_core::regression_rules::{judge, last_seconds, platform_cell_verdict, short, verdict_text, TestRow, Verdict};
use pm_core::sha256::sha256_hex;
use pm_core::verify_rules::{set_commands, Resolved, VerifyNotationError, VerifyValue};
use pm_pycompat::pyjson::py_str_value;
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// 플랫폼 칸에 넘기는 환경 이름.
const PLATFORM_ENV: &str = "PM_QA_PLATFORM";
const EXPECTED_HEAD_ENV: &str = "PM_QA_EXPECTED_HEAD";
/// 한 저장소 홈의 내용에서 빼는 기록 폴더. 기록만 바뀐 커밋은 시험할 내용이 같다.
const RECORDS_FOLDER: &str = ".project_manager";
/// 묶음 기록에서 실패와 까닭의 줄을 적는 칸.
const CLUSTER_TESTS_KEY: &str = "tests";
const CLOSED: &str = "closed";

/// `os.path.abspath(base / given)` — `given` 이 상대면 `base` 기준, 글자만 정리한다(링크를 따르지 않는다).
pub fn absolute_text(base: &Path, given: &str) -> PathBuf {
    normalize_absolute(&base.join(given))
}

/// 대상 트리의 검증 판정 — `target` None 은 검증 대상 아님(PM 홈이 담은 등록 저장소 없음).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeVerification {
    pub target: Option<VerifyTarget>,
    pub resolved: Option<Resolved>,
}

/// `tree_verification` 의 실패 — 대상 트리가 아님, 저장된 값의 표기 오류(둘 다 부르는 쪽이 `[중단] <글>` 로 낸다), 엔진 오류.
#[derive(Debug)]
pub enum TreeVerificationError {
    Target(VerifyTargetError),
    Notation(VerifyNotationError),
    Pm(PmError),
}

impl From<SlotOpError> for TreeVerificationError {
    fn from(error: SlotOpError) -> Self {
        match error {
            SlotOpError::Refused(SlotRefusal::VerifyNotation(error)) => TreeVerificationError::Notation(error),
            SlotOpError::Refused(refusal) => TreeVerificationError::Pm(EngineError::new(refusal.type_name(), refusal.to_string()).into()),
            SlotOpError::Pm(error) => TreeVerificationError::Pm(error),
        }
    }
}

/// `tree_verification(home, tree)` — 대상 트리를 저장소·슬롯에 맞추고 적용 검증 값을 해소한다.
pub fn tree_verification(ctx: &Ctx, tree: &Path) -> Result<TreeVerification, TreeVerificationError> {
    let target = tree_target(ctx, tree)?.map_err(TreeVerificationError::Target)?;
    let Some((repo, slot)) = target else { return Ok(TreeVerification { target: None, resolved: None }) };
    let resolved = resolve(ctx, &repo, slot.as_deref())?;
    Ok(TreeVerification { target: Some((repo, slot)), resolved: Some(resolved) })
}

/// `applied_command(resolved)` — 적용 값이 명령 실행이면 그 명령.
pub fn applied_command(resolved: Option<&Resolved>) -> Option<&str> {
    match resolved.and_then(|resolved| resolved.value.as_ref()) {
        Some(VerifyValue::Command(command)) => Some(command),
        _ => None,
    }
}

/// 슬롯 확인 실패를 엔진 오류로(거절 갈래는 없다 — `slot_worktree_at` 은 엔진 오류만 낸다).
pub fn slot_check_error(error: SlotOpError) -> EngineError {
    match error {
        SlotOpError::Pm(PmError::Engine(error)) => error,
        SlotOpError::Pm(PmError::Reject(text)) => EngineError::new("실행 오류", text),
        SlotOpError::Refused(refusal) => EngineError::new(refusal.type_name(), refusal.to_string()),
    }
}

// ── 시험할 것 ─────────────────────────────────────────────────────────────

/// 시험할 것 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subject {
    pub folder: PathBuf,
    /// PM 홈에서의 폴더(`/` 구분). PM 홈 자신이면 `.` 이다.
    pub place: String,
    pub repo: String,
    /// 시험할 커밋. 커밋하기 전의 트리로 만들었으면 빈 글이다.
    pub head: String,
    /// 내용의 열쇠.
    pub key: String,
    /// 이 브랜치를 적은 열린 묶음 기록.
    pub cluster: Option<String>,
    /// None 이면 검증하지 않기로 한 저장소다.
    pub command: Option<String>,
    /// 열쇠와 변경에서 기록 폴더를 빼는 홈인가.
    without_records: bool,
}

/// 시험할 것을 만들지 못한 까닭.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoSubject {
    /// PM 홈이 담은 등록 저장소가 없다.
    NotATarget,
    Refused(String),
}

impl Subject {
    fn mine(&self, changes: Vec<SlotChange>) -> Vec<SlotChange> {
        let records = format!("{RECORDS_FOLDER}/");
        changes.into_iter().filter(|change| !(self.without_records && change.path.starts_with(&records))).collect()
    }

    pub fn verdict_text(&self, verdict: &Verdict) -> String {
        match (verdict, &self.command) {
            (Verdict::NoTests, _) | (_, None) => format!("시험 없음: 저장소 {} 은 검증하지 않기로 했다", self.repo),
            (verdict, Some(command)) => verdict_text(verdict, command),
        }
    }
}

/// 커밋이나 트리의 내용의 열쇠.
fn content_key(ctx: &Ctx, folder: &Path, treeish: &str, without_records: bool) -> Result<String, EngineError> {
    if !without_records {
        return Ok(git_ok(ctx.git, folder, &["rev-parse", "--verify", &format!("{treeish}^{{tree}}")])?.trim().to_string());
    }
    let listed = git_ok(ctx.git, folder, &["ls-tree", "-z", "--full-tree", treeish])?;
    let kept: String = listed.split_inclusive('\0').filter(|line| line.trim_end_matches('\0').split_once('\t').is_none_or(|(_, name)| name != RECORDS_FOLDER)).collect();
    Ok(sha256_hex(kept.as_bytes()))
}

/// 이 브랜치를 적은 열린 묶음 기록의 이름. 읽지 못하는 묶음 기록이 있으면 실패가 적혔는지 모르므로 거절이다.
fn open_cluster_of(ctx: &Ctx, folder: &Path) -> Result<Option<String>, PmError> {
    let Some(branch) = current_branch(ctx.git, folder).map_err(EngineError::from)? else { return Ok(None) };
    let clusters = all_clusters_strict(&ctx.home, ctx.out)?.map_err(|problem| PmError::Reject(format!("멈춤: {problem}")))?;
    let text = |record: &Value, key: &str| record.get(key).and_then(Value::as_str).map(|text| text.trim().to_string()).unwrap_or_default();
    Ok(clusters.iter().find(|record| text(record, "branch") == branch && text(record, "status") != CLOSED).map(record_id))
}

/// 작업 폴더가 없을 때, 공용 저장소 `folder` 에 든 커밋 하나의 시험할 것. 기록을 볼 때만 쓴다.
pub fn commit_subject(ctx: &Ctx, repo: &str, folder: &Path, commit: &str) -> Result<Result<Subject, NoSubject>, PmError> {
    let refusal = |error: SlotOpError| match error {
        SlotOpError::Pm(error) => Err(error),
        SlotOpError::Refused(refusal) => Ok(refusal.to_string()),
    };
    let command = match resolve(ctx, repo, None) {
        Ok(Resolved { value: Some(VerifyValue::Command(command)), .. }) => Some(command),
        Ok(Resolved { value: Some(VerifyValue::None), .. }) => None,
        Ok(Resolved { value: None, .. }) => return Ok(Err(NoSubject::Refused(format!("저장소 {repo} 의 검증 방법을 정하지 않았다. {}", set_commands(repo))))),
        Err(error) => return Ok(Err(NoSubject::Refused(refusal(error)?))),
    };
    let own = match home_row_names(ctx, &areas_rows(&ctx.home)?) {
        Ok(own) => own,
        Err(error) => return Ok(Err(NoSubject::Refused(refusal(error)?))),
    };
    let without_records = own.iter().any(|name| name == repo);
    let key = content_key(ctx, folder, commit, without_records)?;
    Ok(Ok(Subject { folder: folder.to_path_buf(), place: display(folder), repo: repo.into(), head: commit.into(), key, cluster: None, command, without_records }))
}

/// 폴더 `folder` 에서 커밋 `commit`(`HEAD` 나 번호)을 시험하는 것. 검증 방법을 정하지 않은 저장소는 거절이다.
pub fn subject(ctx: &Ctx, folder: &Path, commit: &str) -> Result<Result<Subject, NoSubject>, PmError> {
    subject_with(ctx, folder, |without_records| {
        if let Some((head, tree)) = commit_and_tree(ctx.git, folder, commit)? {
            return Ok((head, if without_records { content_key(ctx, folder, commit, true)? } else { tree }));
        }
        // 하나씩 다시 물어 까닭을 낸다.
        git_ok(ctx.git, folder, &["cat-file", "-t", commit])?;
        let head = git_ok(ctx.git, folder, &["rev-parse", "--verify", &format!("{commit}^{{commit}}")])?.trim().to_string();
        Ok((head, content_key(ctx, folder, commit, without_records)?))
    })
}

/// 커밋하기 전의 내용(트리의 번호)을 시험하는 것. 커밋의 번호는 빈 글이다.
pub fn tree_subject(ctx: &Ctx, folder: &Path, tree: &str) -> Result<Result<Subject, NoSubject>, PmError> {
    subject_with(ctx, folder, |without_records| Ok((String::new(), if without_records { content_key(ctx, folder, tree, true)? } else { tree.to_string() })))
}

/// `content` 는 기록 폴더를 빼는 홈인지를 받아 (커밋, 내용의 열쇠)를 낸다.
fn subject_with(ctx: &Ctx, folder: &Path, content: impl FnOnce(bool) -> Result<(String, String), EngineError>) -> Result<Result<Subject, NoSubject>, PmError> {
    let refused = |text: String| Ok(Err(NoSubject::Refused(text)));
    let judged = match tree_verification(ctx, folder) {
        Ok(judged) => judged,
        Err(TreeVerificationError::Target(error)) => return refused(error.to_string()),
        Err(TreeVerificationError::Notation(error)) => return refused(error.to_string()),
        Err(TreeVerificationError::Pm(error)) => return Err(error),
    };
    let (Some((repo, slot)), Some(resolved)) = (judged.target, judged.resolved) else { return Ok(Err(NoSubject::NotATarget)) };
    let command = match resolved.value {
        None => return refused(format!("저장소 {repo} 의 검증 방법을 정하지 않았다. {}", set_commands(&repo))),
        Some(VerifyValue::None) => None,
        Some(VerifyValue::Command(command)) => Some(command),
    };
    if slot.is_some() {
        // 작업 트리가 아닌 폴더에서는 git 이 PM 홈의 저장소를 본다.
        slot_worktree_at(folder).map_err(slot_check_error)?;
    }
    let own = home_row_names(ctx, &areas_rows(&ctx.home)?).map_err(|error| match error {
        SlotOpError::Pm(error) => error,
        SlotOpError::Refused(refusal) => PmError::Reject(format!("멈춤: {refusal}")),
    })?;
    let without_records = slot.is_none() || own.contains(&repo);
    let (head, key) = content(without_records)?;
    Ok(Ok(Subject {
        folder: folder.to_path_buf(),
        place: slot.unwrap_or_else(|| ".".into()),
        repo,
        head,
        key,
        cluster: open_cluster_of(ctx, folder)?,
        command,
        without_records,
    }))
}

/// 커밋하지 않은 변경(추적하지 않는 파일 포함). 기록을 빼고 보는 홈이면 기록은 뺀다.
pub fn uncommitted(ctx: &Ctx, subject: &Subject) -> Result<Vec<String>, PmError> {
    Ok(subject.mine(slot_changes(ctx.git, &subject.folder)?).into_iter().map(|change| change.path).collect())
}

// ── 판정 ──────────────────────────────────────────────────────────────────

/// 묶음 기록의 `tests` 칸의 글들.
fn shared_lines(record: Option<&Value>) -> Vec<String> {
    match record.and_then(|record| record.get(CLUSTER_TESTS_KEY)) {
        Some(Value::Seq(lines)) => lines.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

/// 묶음 기록에 적힌 실패와 까닭의 줄들.
pub fn shared_rows(ctx: &Ctx, cluster: &str) -> Result<Vec<TestRow>, PmError> {
    let lines = shared_lines(load_cluster(&ctx.home, cluster, ctx.out)?.as_ref());
    let rows = lines.iter().map(|line| TestRow::from_line(line));
    let broken = |reason| EngineError::new("시험 기록", format!("묶음 기록 {} 의 tests 를 읽지 못했다: {reason}", display(&cluster_record_path(&ctx.home, cluster))));
    Ok(rows.collect::<Result<_, _>>().map_err(broken)?)
}

/// 이 묶음이나 이 PC 의 시험 기록에 실패한 줄이 있는가. 없으면 어느 내용도 실패로 판정되지 않는다.
pub fn any_failed(ctx: &Ctx, cluster: &str) -> Result<bool, PmError> {
    Ok(shared_rows(ctx, cluster)?.iter().any(|row| !row.passed) || read_rows(&ctx.home)?.iter().any(|row| !row.passed))
}

/// 이 내용과 명령의 판정. 묶음 기록의 줄이 먼저이고, 이 PC 의 줄 가운데 거기에 없는 것이 뒤다.
pub fn judged(ctx: &Ctx, subject: &Subject) -> Result<Verdict, PmError> {
    let Some(command) = &subject.command else { return Ok(Verdict::NoTests) };
    let mut rows = subject.cluster.as_deref().map_or(Ok(Vec::new()), |cluster| shared_rows(ctx, cluster))?;
    let own: Vec<TestRow> = read_rows(&ctx.home)?.into_iter().filter(|row| !rows.contains(row)).collect();
    rows.extend(own);
    Ok(judge(&rows, &subject.key, command))
}

/// 빌린 작업 폴더의 전체 시험 상태. 인계와 시작이 함께 쓴다.
pub struct SlotState {
    /// 한 줄. 판정할 수 없으면 `알 수 없음. <까닭>` 이다.
    pub text: String,
    /// 판정할 수 없으면 거절의 글이다.
    pub verdict: Result<Verdict, String>,
}

pub fn slot_state(ctx: &Ctx, folder: &Path) -> Result<SlotState, PmError> {
    let unknown = |reason: &str| format!("알 수 없음. {}", reason.trim_start_matches("멈춤: ").lines().next().unwrap_or_default());
    let found = subject(ctx, folder, "HEAD").and_then(|found| match found {
        Ok(subject) => judged(ctx, &subject).map(|verdict| SlotState { text: subject.verdict_text(&verdict), verdict: Ok(verdict) }),
        Err(NoSubject::NotATarget) => Ok(SlotState { text: unknown("이 폴더를 areas.md 의 저장소로 알 수 없다"), verdict: Ok(Verdict::NoTests) }),
        Err(NoSubject::Refused(reason)) => Err(PmError::Reject(format!("멈춤: {reason}"))),
    });
    match found {
        Err(PmError::Reject(reason)) => Ok(SlotState { text: unknown(&reason), verdict: Err(reason) }),
        found => found,
    }
}

// ── 돌리기 ────────────────────────────────────────────────────────────────

/// 출력을 보낼 곳.
pub enum Shown<'p> {
    Screen,
    Log(&'p Path),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ran {
    /// 기록만 보고 돌리지 않았다.
    Kept(Verdict),
    /// 돌리고 적었다.
    Judged(Verdict),
    /// 도는 동안 바뀐 파일들. 적지 않았다.
    Changed(Vec<String>),
    /// 커밋하지 않은 변경이 있어 적지 않았다. 시험의 종료 값이다.
    Unrecorded(i64),
    /// 끊겼다. 적지 않았다.
    Stopped,
}

/// 지난번에 걸린 시간을 붙인 시작 줄.
pub fn start_line(ctx: &Ctx, command: &str, place: &str) -> Result<String, EngineError> {
    let last = last_seconds(&read_rows(&ctx.home)?, command).map(|seconds| format!(", 지난번 {seconds}초")).unwrap_or_default();
    Ok(format!("시험 시작: `{command}` ({place}{last})"))
}

/// 전체 시험. 통과나 까닭 없는 실패의 기록이 있으면 돌리지 않는다. 슬롯 잠금은 부르는 쪽이 쥔다. `dirty` 는 부르는 쪽이 바로 앞에서 읽은 `uncommitted` 다.
pub fn full_tests(ctx: &Ctx, subject: &Subject, dirty: &[String], after_failure: Option<&str>, shown: Shown, stop: &dyn Fn() -> bool) -> Result<Ran, PmError> {
    let verdict = judged(ctx, subject)?;
    let Some(command) = subject.command.as_deref() else { return Ok(Ran::Kept(verdict)) };
    if matches!(verdict, Verdict::Passed(_)) || (matches!(verdict, Verdict::Failed(_)) && after_failure.is_none()) {
        return Ok(Ran::Kept(verdict));
    }
    let started = Instant::now();
    let rc = match shown {
        Shown::Screen => {
            ctx.out.line(&start_line(ctx, command, &subject.place)?);
            Some(run(ctx, &subject.folder, command)?)
        }
        Shown::Log(log) => run_logged_until(ctx, &subject.folder, command, &[], log, stop)?,
    };
    // 화면의 Ctrl+C 는 자식이 신호로 끝나 실패처럼 보인다.
    let Some(rc) = rc.filter(|_| !stop()) else { return Ok(Ran::Stopped) };
    if !dirty.is_empty() {
        return Ok(Ran::Unrecorded(rc));
    }
    let changed = changed_since(ctx, subject)?;
    if !changed.is_empty() {
        return Ok(Ran::Changed(changed));
    }
    let row = new_row(ctx, subject, command, rc, started.elapsed().as_secs(), after_failure)?;
    add_row(&ctx.home, &row)?;
    if rc != 0 || after_failure.is_some() {
        share_or_say(ctx, subject)?;
    }
    Ok(Ran::Judged(judged(ctx, subject)?))
}

fn new_row(ctx: &Ctx, subject: &Subject, command: &str, rc: i64, seconds: u64, after_failure: Option<&str>) -> Result<TestRow, EngineError> {
    Ok(TestRow {
        tree: subject.key.clone(),
        head: subject.head.clone(),
        command: command.to_string(),
        passed: rc == 0,
        rc,
        seconds,
        place: subject.place.clone(),
        after_failure: after_failure.map(str::to_string),
        at: now_local(ctx.clock)?,
        approved: None,
    })
}

/// 폴더의 `HEAD` 커밋.
pub fn head_of(ctx: &Ctx, folder: &Path) -> Result<String, EngineError> {
    Ok(git_ok(ctx.git, folder, &["rev-parse", "HEAD"])?.trim().to_string())
}

/// 시험하는 동안 바뀐 파일들. 추적하지 않는 파일은 세션이 고치는 중이라고 표시한 것만 본다. 나머지는 시험이 남긴 것이다.
pub fn changed_since(ctx: &Ctx, subject: &Subject) -> Result<Vec<String>, PmError> {
    let records = read_records(&ctx.home).map_err(EngineError::from)?;
    let marked = |path: &str| records.lease(&subject.place).is_some_and(|lease| lease.editing.iter().any(|(key, _)| key == path));
    let changes = slot_changes(ctx.git, &subject.folder)?.into_iter().filter(|change| change.code != UNTRACKED || marked(&change.path)).collect();
    let mut found = subject.mine(changes);
    if content_key(ctx, &subject.folder, "HEAD", subject.without_records)? != subject.key {
        let names = git_ok(ctx.git, &subject.folder, &["diff-tree", "-r", "-z", "--name-only", "--no-renames", &subject.head, "HEAD"])?;
        let committed = names.split('\0').filter(|name| !name.is_empty()).map(|name| SlotChange { code: String::new(), path: name.to_string() }).collect();
        found.extend(subject.mine(committed));
    }
    let mut paths: Vec<String> = found.into_iter().map(|change| change.path).collect();
    paths.sort_unstable();
    paths.dedup();
    Ok(paths)
}

/// 제출이 돌린 전체 시험 한 줄. 적은 뒤의 판정을 돌려준다.
pub fn record_submit_tests(ctx: &Ctx, subject: &Subject, rc: i64, seconds: u64) -> Result<Verdict, PmError> {
    let Some(command) = &subject.command else { return Ok(Verdict::NoTests) };
    add_row(&ctx.home, &new_row(ctx, subject, command, rc, seconds, None)?)?;
    judged(ctx, subject)
}

/// 이 내용과 명령의 이 PC 줄 가운데 실패나 까닭이 있고 묶음 기록에 없는 것을 차례대로 묶음 기록에 올린다.
pub fn share_rows(ctx: &Ctx, subject: &Subject) -> Result<(), PmError> {
    let (Some(cluster), Some(command)) = (&subject.cluster, &subject.command) else { return Ok(()) };
    let own: Vec<String> = read_rows(&ctx.home)?
        .into_iter()
        .filter(|row| row.approved.is_none() && row.tree == subject.key && row.command == *command && (!row.passed || row.after_failure.is_some()))
        .map(|row| row.to_line())
        .collect();
    let known = shared_lines(load_cluster(&ctx.home, cluster, ctx.out)?.as_ref());
    if own.iter().all(|line| known.contains(line)) {
        return Ok(());
    }
    let path = cluster_record_path(&ctx.home, cluster);
    push_record(ctx, Place::Board, &mut |edits| {
        let (mut record, body) = read_ticket(edits, &ctx.home, &path)?;
        let mut lines = shared_lines(Some(&record));
        lines.extend(own.iter().filter(|line| !lines.contains(line)).cloned().collect::<Vec<_>>());
        let lines = Value::Seq(lines.into_iter().map(Value::Str).collect());
        let Value::Map(entries) = &mut record else { unreachable!("매핑인지 읽을 때 보았다") };
        match entries.iter_mut().find(|(key, _)| key.as_str() == Some(CLUSTER_TESTS_KEY)) {
            Some((_, value)) => *value = lines,
            None => entries.push((Value::Str(CLUSTER_TESTS_KEY.into()), lines)),
        }
        write_ticket(edits, &path, &record, &body)?;
        Ok(Planned::Go { message: format!("전체 시험의 실패와 까닭: {cluster}"), done: () })
    })
    .map(drop)
}

/// `share_rows`. 올리지 못한 것은 이 PC 에 남아 다음에 함께 올라가므로 까닭만 알린다.
pub fn share_or_say(ctx: &Ctx, subject: &Subject) -> Result<(), PmError> {
    match share_rows(ctx, subject) {
        Err(PmError::Reject(reason)) => {
            ctx.out.err_line(&format!("알림: 시험의 결과를 묶음 기록에 올리지 못했다. 이 PC 에는 남아 있다. {}", reason.trim_start_matches("멈춤: ")));
            Ok(())
        }
        shared => shared,
    }
}

/// 플랫폼 선언을 읽거나 확인할 수 없음(파일 읽기 실패, 선언 오류). 부르는 쪽이 `platform 설정 오류: <글>` 로 기록한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformConfigError(pub String);

impl std::fmt::Display for PlatformConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// `_platform_test_commands(home, cwd)` — 그 트리 `.project_manager/local.conf` 의 플랫폼 선언(선언 순서의 이름·명령).
pub fn platform_test_commands_at(tree: &Path) -> Result<Vec<(String, String)>, PlatformConfigError> {
    let conf = tree.join(".project_manager").join("local.conf");
    let values = local_config_file(&conf).map_err(|error| PlatformConfigError(error.to_string()))?;
    platform_test_commands(&values).map_err(|error| PlatformConfigError(error.to_string()))
}

/// 돌린 플랫폼 칸 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformRun {
    pub passed: bool,
    pub rc: i64,
    pub seconds: u64,
}

/// 플랫폼 칸 하나를 돌리고(`PM_QA_PLATFORM`, `PM_QA_EXPECTED_HEAD` 를 더한 환경) 결과 줄과 `HEAD` 로 판정한다.
pub fn run_platform_cell(ctx: &Ctx, name: &str, command: &str, cwd: &Path, expected_head: &str) -> Result<PlatformRun, EngineError> {
    ctx.out.line(&format!("live-test 플랫폼 {name}: $ {command}  (cwd={})", display(cwd)));
    let started = Instant::now();
    let output = run_tee(ctx, cwd, command, &[(PLATFORM_ENV, name), (EXPECTED_HEAD_ENV, expected_head)])?;
    let host_head = git_head_at(ctx.git, cwd)?;
    let verdict = platform_cell_verdict(name, expected_head, output.rc, &output.stdout, &host_head);
    let shown = if verdict.passed {
        format!("통과 (collected {}, 커밋 {})", py_str_value(Some(&verdict.collected)), short(expected_head))
    } else {
        format!("실패 ({})", verdict.note)
    };
    ctx.out.line(&format!("live-test 플랫폼 {name}: {shown}"));
    Ok(PlatformRun { passed: verdict.passed, rc: output.rc, seconds: started.elapsed().as_secs() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree_pool::fake::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// 플랫폼 선언 읽기 — 파일이 없으면 빈 목록, 선언 오류는 `PlatformConfigError`.
    #[test]
    fn platform_commands_come_from_the_tree_conf() {
        let home = PoolHome::new();
        let tree = home.root().join("tree");
        assert_eq!(platform_test_commands_at(&tree).unwrap(), Vec::new());
        write(&tree.join(".project_manager/local.conf"), "qa.platforms=linux,win\ntest.linux.cmd=a\ntest.win.cmd=b\n");
        assert_eq!(platform_test_commands_at(&tree).unwrap(), vec![("linux".into(), "a".into()), ("win".into(), "b".into())]);
        write(&tree.join(".project_manager/local.conf"), "qa.platforms=linux\n");
        assert!(platform_test_commands_at(&tree).unwrap_err().0.contains("test.linux.cmd"));
    }
}
