//! 티켓의 완료 기록 가운데 board 밖의 것. 완료 조건의 확인, PM-direct 재검 경고, log 머리 기록, PM 홈 커밋에 들 경로.
//!
//! 묶음 종결(`cluster_close`)이 부른다. 판정을 얻지 못하면 통과하지 않는다(관측 실패 또는 엔진 오류).

use pm_core::completion_rules::{dod_open_items, DOD_VALUE_FORMS};
use pm_core::exit::{EngineError, PmError};
use pm_core::finish_rules::{has_worktree_touch_prefix, pm_direct_finish_warnings, touch_claims_path, CloseObservationFailure};
use pm_infra::bootstrap_collect::slot_op_error;
use pm_infra::clock::today_local;
use pm_infra::ctx::Ctx;
use pm_infra::finish_context::stage_scope;
use pm_infra::finish_git::path_exists_in;
use pm_infra::finish_store::{count_board_done, ticket_snapshot, ticket_title, ticket_touches, TicketSnapshot};
use pm_infra::fs::{read_text, FsError};
use pm_infra::log_store::{append_log_locked, log_write_lock};
use pm_infra::paths::{display, wiki_dir};
use pm_infra::repo_coordinates::{normalize_repo_path_in, RepoCoordError};
use pm_infra::tier_signals::expand_touch_files;
use pm_infra::worktree_pool::slot_worktree_at;
use pm_pycompat::pyfmt::py_splitlines;
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

/// task 꼬리표 머리(`_TASK_TAG_PREFIX`).
const TASK_TAG_PREFIX: &str = "task:";
/// 머리 기록의 종류 칸(`build_log_skeleton` 의 기본 `entry_type`).
const LOG_ENTRY_TYPE: &str = "<!-- feat/fix/verify/… -->";
/// 머리 기록 헤딩 줄의 머리.
const LOG_HEADING_PREFIX: &str = "## ";
/// PM-direct 재검의 tier 값.
const PM_DIRECT_TIER: &str = "pm-direct";
/// `build_log_skeleton(ticket, title, before, after, date=, task=)` — log 에 덧붙일 머리 기록(헤딩 한 줄과 불릿 둘, 끝 줄바꿈 포함).
/// task 가 비지 않으면 헤딩 끝에 ` (task:<task>)` 를 단다.
pub fn build_log_skeleton(ticket: &str, title: &str, board_before: usize, board_after: usize, date: &str, task: Option<&str>) -> String {
    let task_tag = match task.filter(|task| !task.is_empty()) {
        Some(task) => format!(" ({TASK_TAG_PREFIX}{task})"),
        None => String::new(),
    };
    format!(
        "## [{date}] {LOG_ENTRY_TYPE} | [[{ticket}]] — {title}{task_tag}\n\n- <!-- PM: 무엇을·왜 서술 -->\n- board: done {board_before}→{board_after}.\n"
    )
}

/// 머리 기록의 헤딩에 드는 글 둘. 지금 표기와 손으로 먼저 쓴 옛 raw-ID 표기.
fn entry_markers(ticket: &str) -> [String; 2] {
    [format!("| [[{ticket}]] — "), format!("| {ticket} — ")]
}

/// log 글에 그 티켓의 머리 기록이 있는가 — `## ` 로 시작하는 줄에 `| [[T]] — `(지금 표기) 또는 `| T — `(손으로 먼저 쓴 옛 raw-ID
/// 표기)가 있으면 참.
pub fn log_text_has_entry(text: &str, ticket: &str) -> bool {
    let markers = entry_markers(ticket);
    py_splitlines(text, false)
        .into_iter()
        .any(|line| line.starts_with(LOG_HEADING_PREFIX) && markers.iter().any(|marker| line.contains(marker.as_str())))
}

/// 확인을 거친 코드 트리. 대여 슬롯이면 `.git` 이 있다(R4-04 `slot_worktree_at`, git 0회).
#[derive(Debug, Clone)]
pub struct CodeTree(PathBuf);

impl CodeTree {
    /// 대여 기록에 있는 슬롯 폴더인데 `.git` 이 없으면 git 을 부르지 않고 엔진 오류다. 대여 기록 손상도 엔진 오류다.
    pub fn checked(path: PathBuf) -> Result<CodeTree, PmError> {
        slot_worktree_at(&path).map_err(slot_op_error)?;
        Ok(CodeTree(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// 완료 기록의 실패. 관측 실패는 종결이 `[중단] 관측 실패 — <글>` 로 알린다.
#[derive(Debug)]
pub enum FinishError {
    Observation(CloseObservationFailure),
    Pm(PmError),
}

impl From<PmError> for FinishError {
    fn from(error: PmError) -> Self {
        FinishError::Pm(error)
    }
}

impl From<EngineError> for FinishError {
    fn from(error: EngineError) -> Self {
        FinishError::Pm(PmError::Engine(error))
    }
}

impl From<CloseObservationFailure> for FinishError {
    fn from(error: CloseObservationFailure) -> Self {
        FinishError::Observation(error)
    }
}

impl From<FsError> for FinishError {
    fn from(error: FsError) -> Self {
        FinishError::Pm(PmError::Engine(error.into()))
    }
}

impl From<pm_infra::git::GitError> for FinishError {
    fn from(error: pm_infra::git::GitError) -> Self {
        FinishError::Pm(PmError::Engine(error.into()))
    }
}

fn observation(text: String) -> FinishError {
    FinishError::Observation(CloseObservationFailure(text))
}

/// 한 묶음 종결 안의 완료 기록. 같은 값으로 멤버마다 부른다.
pub struct FinishRecord<'a> {
    ctx: &'a Ctx<'a>,
    code_tree: CodeTree,
    task: String,
    log_file: PathBuf,
}

impl<'a> FinishRecord<'a> {
    pub fn new(ctx: &'a Ctx<'a>, code_tree: CodeTree, task: &str) -> FinishRecord<'a> {
        FinishRecord { ctx, code_tree, task: task.to_string(), log_file: wiki_dir(&ctx.home).join("log").join("current.md") }
    }

    fn home_root(&self) -> &Path {
        &self.ctx.home.root
    }

    fn snapshot(&self, ticket: &str) -> Result<TicketSnapshot, FinishError> {
        Ok(ticket_snapshot(&self.ctx.home, ticket)?)
    }

    /// touches 를 코드 트리 좌표로(슬롯 접두가 있을 때만 옮긴다). 안쪽 Err 는 좌표 오류 글이다. 대여 기록·폴더 읽기 실패는 엔진 오류다.
    fn measured_touches(&self, touches: &[String]) -> Result<Result<Vec<String>, String>, FinishError> {
        if !touches.iter().any(|touch| has_worktree_touch_prefix(touch)) {
            return Ok(Ok(touches.to_vec()));
        }
        let mut normalized = Vec::with_capacity(touches.len());
        for touch in touches {
            match normalize_repo_path_in(touch, self.home_root(), self.code_tree.path()) {
                Ok(path) => normalized.push(path.as_str().to_string()),
                Err(RepoCoordError::Coordinate(reason)) => return Ok(Err(reason)),
                Err(RepoCoordError::Engine(error)) => return Err(error.into()),
            }
        }
        Ok(Ok(normalized))
    }

    /// 선언한 경로 가운데 코드 트리가 아니라 PM 홈의 것. 어디에도 없는 경로도 든다(홈에서 지운 파일일 수 있다).
    fn home_touches(&self, ticket: &str) -> Result<Vec<String>, FinishError> {
        let touches = ticket_touches(&self.snapshot(ticket)?)?;
        let measured = self.measured_touches(&touches)?.map_err(|reason| observation(unmeasured(ticket, &reason)))?;
        let mut home = Vec::new();
        for (declared, in_code) in touches.iter().zip(&measured) {
            if !path_exists_in(self.code_tree.path(), in_code)? {
                home.push(declared.clone());
            }
        }
        Ok(home)
    }

    /// 이 티켓의 종결이 PM 홈에서 커밋할 경로. 홈에 있는 선언 경로와 엔진이 쓴 파일.
    pub fn home_paths(&self, ticket: &str) -> Result<Vec<String>, FinishError> {
        Ok(stage_scope(self.ctx, ticket, &self.log_file, &self.home_touches(ticket)?)?)
    }

    /// 완료를 막는 까닭. 마감하지 않은 완료 조건, 코드 트리로 옮기지 못하는 touches.
    pub fn preflight_blocks(&self, ticket: &str) -> Result<Vec<String>, FinishError> {
        let snapshot = self.snapshot(ticket)?;
        let mut blocks = Vec::new();
        let problems = dod_open_items(&snapshot.body);
        if !problems.is_empty() {
            let mut lines = vec![format!("완료 조건(DoD) 미마감 — {ticket} ({}건)", problems.len())];
            lines.extend(problems.iter().map(|problem| format!("  ✗ {problem}")));
            lines.push(format!("  · 각 항목을 {DOD_VALUE_FORMS} 로 마감하라."));
            blocks.push(lines.join("\n"));
        }
        blocks.extend(self.measured_touches(&ticket_touches(&snapshot)?)?.err().map(|reason| unmeasured(ticket, &reason)));
        Ok(blocks)
    }

    /// tier `pm-direct` 이면 조건 (a)·(b) 를 다시 보고 경고만 낸다(막지 않는다). `integration` 뒤의 커밋이 바꾼 경로를 본다.
    pub fn warn_pm_direct(&self, ticket: &str, integration: &str) -> Result<(), FinishError> {
        let snapshot = self.snapshot(ticket)?;
        if snapshot.frontmatter.get("tier") != Some(&Value::Str(PM_DIRECT_TIER.to_string())) {
            return Ok(());
        }
        let touches = ticket_touches(&snapshot)?;
        // 옮기지 못하는 touches 는 선검사가 막는다.
        let Ok(measured) = self.measured_touches(&touches)? else { return Ok(()) };
        let tree = self.code_tree.path();
        let expanded = expand_touch_files(self.ctx.git, self.ctx.out, tree, &measured)?;
        let output = self.ctx.git.run(tree, &["diff", "--name-only", "-z", &format!("{integration}...HEAD")], &[], None)?;
        if output.code != 0 {
            return Err(observation(format!("{integration} 뒤의 변경을 관측하지 못했다 ({} · git diff rc={})", display(tree), output.code)));
        }
        let changed: Vec<&str> = output.stdout.split('\0').filter(|path| measured.iter().any(|touch| !path.is_empty() && touch_claims_path(touch, path))).collect();
        for warning in pm_direct_finish_warnings(Some(PM_DIRECT_TIER), &touches, &changed, Some(expanded.paths.len()), &expanded.unresolved_directories) {
            self.ctx.out.err_line(&format!("  ⚠ {warning}"));
        }
        Ok(())
    }

    /// log 머리 기록을 티켓마다 덧붙인다. 이미 있는 것은 두고, 있는지와 덧붙이기를 log 잠금 안에서 함께 한다. dry-run 은 읽기만 한다.
    pub fn append_skeletons(&self, tickets: &[&String], dry_run: bool) -> Result<(), FinishError> {
        let before = count_board_done(&self.ctx.home)?;
        for (index, ticket) in tickets.iter().enumerate() {
            self.append_skeleton(ticket, before + index, dry_run)?;
        }
        Ok(())
    }

    fn append_skeleton(&self, ticket: &str, board_before: usize, dry_run: bool) -> Result<(), FinishError> {
        let out = self.ctx.out;
        let title = match ticket_title(&self.snapshot(ticket)?) {
            title if title.is_empty() => format!("<{ticket} 제목을 읽지 못했습니다>"),
            title => title,
        };
        let skeleton = build_log_skeleton(ticket, &title, board_before, board_before + 1, &today_local(self.ctx.clock)?, Some(&self.task));
        if dry_run {
            if self.log_has_entry(ticket)? {
                out.line(&format!("  [dry-run] {ticket} 스켈레톤 이미 있음 — append 건너뜀"));
            } else {
                out.line("  [dry-run] log/current.md 에 append 할 스켈레톤:");
                out.line(&format!("  {}", skeleton.replace('\n', "\n  ")));
            }
            return Ok(());
        }
        let log_file = self.log_file.clone();
        let existed = log_write_lock(&log_file, || {
            if self.log_has_entry(ticket)? {
                return Ok(true);
            }
            append_log_locked(&log_file, &format!("\n{skeleton}")).map_err(|error| PmError::Engine(error.into()))?;
            Ok(false)
        })?;
        if existed {
            out.line(&format!("  {ticket} 스켈레톤 이미 있음 — append 건너뜀"));
        } else {
            out.line(&format!("  ✓ log/current.md 스켈레톤 append ({ticket})"));
        }
        Ok(())
    }

    /// log 에 그 티켓의 머리 기록이 있는가. 파일 없음은 없음이고, 그 밖의 읽기 실패와 UTF-8 이 아닌 log 는 엔진 오류다.
    fn log_has_entry(&self, ticket: &str) -> Result<bool, PmError> {
        match read_text(&self.log_file) {
            Ok(text) => Ok(log_text_has_entry(&text, ticket)),
            Err(FsError::Io { error, .. }) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(PmError::Engine(error.into())),
        }
    }

    /// 머리 기록이 PM 홈의 커밋에 들었는가. 보관한 log 도 본다.
    pub fn entry_is_committed(&self, ticket: &str) -> Result<bool, FinishError> {
        let [canonical, legacy] = entry_markers(ticket);
        let folder = display(self.log_file.parent().expect("log 폴더 안의 파일이다"));
        let output = self.ctx.git.run(self.home_root(), &["grep", "-q", "-F", "-e", &canonical, "-e", &legacy, "HEAD", "--", &folder], &[], None)?;
        match output.code {
            0 => Ok(true),
            1 => Ok(false),
            code => Err(observation(format!("PM 홈의 커밋에서 {ticket} 의 log 머리 기록을 찾지 못했다 (git grep rc={code}): {}", output.stderr.trim()))),
        }
    }
}

fn unmeasured(ticket: &str, reason: &str) -> String {
    format!("{ticket} 의 touches 를 코드 트리 좌표로 옮기지 못했다: {reason}")
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── 머리 기록 (test_ticket_finish.py) ──

    #[test]
    fn log_skeleton_adds_task_tag_when_task_is_resolved() {
        let skeleton = build_log_skeleton("T-0002", "제목", 0, 1, "2026-12-10", Some("t1"));
        assert_eq!(
            skeleton,
            "## [2026-12-10] <!-- feat/fix/verify/… --> | [[T-0002]] — 제목 (task:t1)\n\n- <!-- PM: 무엇을·왜 서술 -->\n- board: done 0→1.\n"
        );
    }

    #[test]
    fn log_skeleton_without_task_uses_canonical_ticket_wikilink() {
        for task in [None, Some("")] {
            let skeleton = build_log_skeleton("T-0002", "제목", 4, 5, "2026-12-10", task);
            assert_eq!(skeleton.lines().next().unwrap(), "## [2026-12-10] <!-- feat/fix/verify/… --> | [[T-0002]] — 제목");
            assert!(skeleton.ends_with("- board: done 4→5.\n"), "{skeleton}");
        }
    }

    #[test]
    fn log_skeleton_has_no_test_line() {
        let skeleton = build_log_skeleton("T-0002", "제목", 0, 1, "2026-12-10", Some("t"));
        assert!(!skeleton.contains("test") && !skeleton.contains("테스트") && !skeleton.contains("회귀"), "{skeleton}");
        assert_eq!(skeleton.lines().count(), 4);
    }

    /// 지금 표기(`| [[T]] — `)와 손으로 먼저 쓴 옛 raw-ID 표기(`| T — `)를 헤딩 줄에서만 본다. 다른 티켓 ID 의 앞부분은 아니다.
    #[test]
    fn log_entry_detection_accepts_canonical_and_legacy_ticket_markers() {
        let canonical = "# log\n\n## [2026-12-10] fix | [[T-0002]] — 제목\n- x\n";
        let legacy = "# log\n\n## [2026-12-10] fix | T-0002 — 제목\n";
        assert!(log_text_has_entry(canonical, "T-0002") && log_text_has_entry(legacy, "T-0002"));
        assert!(!log_text_has_entry("- 본문 | [[T-0002]] — 제목\n", "T-0002"), "헤딩 아닌 줄의 언급");
        assert!(!log_text_has_entry("## [d] fix | [[T-00021]] — x\n", "T-0002"));
        assert!(!log_text_has_entry("## [d] fix | T-0002-001 — x\n", "T-0002"));
        assert!(log_text_has_entry("x\r\n## [d] fix | [[T-0002]] — y\r\n", "T-0002"));
    }

    /// R5-02 로 넘긴 왕복 시험 가운데 완료 기록 생산자 몫: 이 머리 기록 헤딩은 핸드오프의 세션 항목 수집이 그대로 받는다.
    #[test]
    fn log_skeleton_heading_round_trips_session_collection() {
        let task = "orch-dev-T0549-r3";
        let finish = build_log_skeleton("T-service-a-001", "수집기 실 round-trip", 1, 2, "2026-08-06", Some(task));
        let log_text = format!("## [2026-08-05] handoff | PM 2차 (task:{task}) → 다음 PM 세션\n\n{finish}");
        let (entries, _) = pm_core::handoff_text::collect_session_entries(&log_text, task);
        assert_eq!(entries, [finish.lines().next().unwrap()]);
    }
}
