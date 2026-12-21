//! 묶음 리뷰 입력과 프롬프트 조립 (Python `app/delegate_cluster_review.py`).
//!
//! 리뷰 단위는 묶음이다. 리뷰 입력은 `merge-base(<통합 브랜치>, <묶음 브랜치>)..<묶음 브랜치>` 의 변경이고, 리뷰어는 슬롯을 그대로 읽으므로
//! 준비는 슬롯이 묶음 브랜치이고 커밋하지 않은 변경이 0 일 때만 받는다. 거절은 모두 예약 앞이다(board·기록·run-dir 그대로). 프롬프트는
//! 추가 리뷰어 채널과 같은 조립기(R4-07 `build_prompt`)를 쓴다. 같은 하네스(R4-10 `ticket prepare`)와 다른 하네스(이 티켓의 평면 실행)가
//! 같은 준비·같은 조립을 쓴다.

use crate::ctx::Ctx;
use crate::cluster_store::cluster_live_members;
use crate::delegate_copy_git::{cluster_git, slot_pending_changes};
use crate::delegate_copy_store::{CopyCwd, CopyError};
use crate::delegate_prepare::{prepare_cluster_copy, PrepareRequest};
use crate::delegate_prompt::{role_preamble, round_copy_preamble};
use crate::fs::{read_text, read_text_keep_newlines};
use crate::git::cluster_current_branch;
use crate::paths::{display, resolve_lenient};
use crate::reviewer_prompt::{build_prompt, PromptInput};
use crate::ticket_store::{find_ticket_exact, load_cluster};
use pm_core::delegate_rounds::ClusterCopyPlan;
use pm_core::exit::EngineError;
use pm_core::platform::Os;
use pm_core::review::INTERNAL_REVIEW_ROLE;
use pm_pycompat::pyfmt::{py_str, py_strip};
use pm_pycompat::pyyaml::Value;
use std::path::Path;

/// merge-base 를 머리에 보일 때의 글자 수.
const SHORT_REV_CHARS: usize = 12;
const RECORD_SEPARATOR: char = '\0';

/// 묶음 리뷰 한 번의 브랜치 좌표와 변경 파일.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClusterReviewInput {
    pub cluster: String,
    pub members: Vec<String>,
    pub base_branch: String,
    pub branch: String,
    pub merge_base: String,
    pub paths: Vec<String>,
}

/// 리뷰 프롬프트의 읽기 전용 입력 — 브랜치 diff 좌표, 멤버 명세(멤버 차례), 검토 중점.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClusterReviewSources {
    pub review: ClusterReviewInput,
    pub specs: Vec<(String, String)>,
    pub focus: Option<String>,
}

fn refusal(message: impl Into<String>) -> CopyError {
    CopyError::Delegate(pm_core::delegate_errors::DelegateError::new(message))
}

/// 머리말 글 칸(`str(fm.get(key) or "").strip()`).
fn fm_text(fm: &Value, key: &str) -> String {
    py_strip(&fm.get(key).filter(|value| value.truthy()).map(py_str).unwrap_or_default()).to_string()
}

fn short(rev: &str) -> String {
    rev.chars().take(SHORT_REV_CHARS).collect()
}

/// `cluster_review_input(home, cluster, repo=)` — 묶음 기록의 브랜치 좌표와 merge-base 이후 변경. 입력을 푼 자리에서 트리 조건을 함께
/// 확인한다.
fn cluster_review_input(ctx: &Ctx, cluster: &str, repo: &Path) -> Result<ClusterReviewInput, CopyError> {
    let Some(fm) = load_cluster(&ctx.home, cluster, ctx.out)? else {
        return Err(refusal(format!(
            "묶음 기록이 없습니다: {cluster} — 리뷰 단위는 선언된 묶음입니다(`pm board cluster new <ticket-group> --tickets <T-...> --task <task>`(task 의 폴더가 2개 이상이면 `--repo <repo> --slot <N>` 추가) 으로 먼저 선언하세요 — 코드 트리는 명시가 필수입니다)"
        )));
    };
    let branch = fm_text(&fm, "branch");
    let base_branch = fm_text(&fm, "base_branch");
    if branch.is_empty() || base_branch.is_empty() {
        let shown = |value: &str| if value.is_empty() { "—".to_string() } else { value.to_string() };
        return Err(refusal(format!(
            "묶음 기록에 통합 브랜치 좌표가 없습니다: {cluster} (branch={} · base_branch={})",
            shown(&branch),
            shown(&base_branch)
        )));
    }
    let members = cluster_live_members(&ctx.home, cluster, ctx.out)?;
    if members.is_empty() {
        return Err(refusal(format!("클러스터 멤버가 없습니다: {cluster}")));
    }
    let merge_base = py_strip(&cluster_git(ctx.git, repo, &["merge-base", &base_branch, &branch])?).to_string();
    if merge_base.is_empty() {
        return Err(refusal(format!("merge-base 를 해소하지 못했습니다: {base_branch}..{branch}")));
    }
    let span = format!("{merge_base}..{branch}");
    let names = cluster_git(ctx.git, repo, &["diff", "--name-only", "-z", &span])?;
    let paths: Vec<String> = names.split(RECORD_SEPARATOR).filter(|path| !path.is_empty()).map(str::to_string).collect();
    if paths.is_empty() {
        return Err(refusal(format!(
            "리뷰할 diff 가 없습니다: {span} — 묶음 브랜치에 이 주기의 변경이 없습니다(dev 라운드 산출이 묶음 브랜치에 올라와 있는지 확인하세요)"
        )));
    }
    let review = ClusterReviewInput { cluster: cluster.to_string(), members, base_branch, branch, merge_base, paths };
    assert_cluster_review_tree(ctx, &review, repo)?;
    Ok(review)
}

/// `assert_cluster_review_tree(review, repo=)` — 리뷰 대상 트리가 묶음 브랜치이고 커밋하지 않은 변경이 0 인가(준비 트리 조건).
fn assert_cluster_review_tree(ctx: &Ctx, review: &ClusterReviewInput, repo: &Path) -> Result<(), CopyError> {
    let current = cluster_current_branch(ctx.git, repo)?;
    if current.as_deref() != Some(review.branch.as_str()) {
        return Err(refusal(format!(
            "리뷰 대상 트리가 묶음 브랜치가 아닙니다: {} (현재 {} · 필요 {}) — 다른 브랜치의 파일을 리뷰 입력으로 넘기지 않습니다",
            display(repo),
            current.as_deref().unwrap_or("미상"),
            review.branch
        )));
    }
    let pending = slot_pending_changes(ctx.git, repo)?;
    if !pending.is_empty() {
        let lines: Vec<&str> = pending.iter().map(|line| py_strip(line)).collect();
        return Err(refusal(format!(
            "리뷰 대상 트리에 커밋되지 않은 변경이 있습니다: {} — {} — 구현 라운드를 돌려받았는지 확인하고(돌려받기가 커밋한다) 그 밖 변경은 커밋하거나 되돌린 뒤 다시 준비하세요",
            display(repo),
            lines.join(" · ")
        )));
    }
    Ok(())
}

/// `_cluster_review_focus(path)` — PM 검토 중점 파일(상대 경로는 호출 폴더 `base` 기준). 파일이 아니면(없음·폴더) 거절, 읽기 실패도
/// 거절, 상태 확인의 그 밖 실패는 엔진 오류다. 글의 경로는 받은 표기 그대로다.
fn cluster_review_focus(path: &Path, base: &Path) -> Result<String, CopyError> {
    let absolute = base.join(path);
    if !crate::fs::is_file(&absolute)? {
        return Err(refusal(format!("--focus 파일이 없습니다: {}", display(path))));
    }
    read_text(&resolve_lenient(&absolute)?).map_err(|error| refusal(format!("--focus 파일 읽기 실패: {}: {error}", display(path))))
}

/// `_cluster_member_specs(home, members)` — 멤버 티켓 본문(줄 끝 그대로, 멤버 차례).
fn cluster_member_specs(ctx: &Ctx, members: &[String]) -> Result<Vec<(String, String)>, CopyError> {
    let mut specs = Vec::new();
    for ticket in members {
        let Some((_, path)) = find_ticket_exact(&ctx.home, ticket)? else {
            return Err(refusal(format!("ticket not found: {ticket}")));
        };
        let text = read_text_keep_newlines(&path).map_err(|error| refusal(format!("PM 홈 티켓 읽기 실패: {}: {error}", display(&path))))?;
        specs.push((ticket.clone(), text));
    }
    Ok(specs)
}

/// `cluster_review_sources(home, cluster, repo=, focus_path=)` — 리뷰 프롬프트 입력을 읽는다(부작용 없음). 입력 풀이 안에서 트리 조건을
/// 함께 확인한다.
pub fn cluster_review_sources(ctx: &Ctx, cluster: &str, repo: &CopyCwd, focus: Option<&Path>) -> Result<ClusterReviewSources, CopyError> {
    let review = cluster_review_input(ctx, cluster, repo.repo_root())?;
    let specs = cluster_member_specs(ctx, &review.members)?;
    let focus = focus.map(|path| cluster_review_focus(path, ctx.cwd)).transpose()?;
    Ok(ClusterReviewSources { review, specs, focus })
}

/// `prepare_cluster_review(home, cluster=, cwd=, focus_path=, owner_pid=, reopen_ordinal=)` — 두 전송이 함께 쓰는 리뷰 준비. 입력·트리
/// 조건·명세·중점을 모두 읽은 뒤 멤버마다 code-reviewer 라운드를 예약한다(거절은 모두 예약 앞).
pub fn prepare_cluster_review(
    ctx: &Ctx,
    cluster: &str,
    cwd: &CopyCwd,
    focus: Option<&Path>,
    owner_pid: Option<u32>,
    reopen_ordinal: Option<u64>,
) -> Result<(ClusterReviewSources, ClusterCopyPlan), CopyError> {
    let sources = cluster_review_sources(ctx, cluster, cwd, focus)?;
    let request = PrepareRequest { role: INTERNAL_REVIEW_ROLE, cwd, owner_pid, reopen_ordinal };
    let plan = prepare_cluster_copy(ctx, cluster, None, &request)?;
    Ok((sources, plan))
}

/// `build_cluster_review_prompt(home, review, specs, tree=, focus=)` — 묶음 리뷰 프롬프트 본문. 구조화 블록 요구는 라운드 빈 양식이 가지므로
/// 싣지 않는다.
pub fn build_cluster_review_prompt(ctx: &Ctx, sources: &ClusterReviewSources, tree: &Path) -> Result<String, EngineError> {
    let review = &sources.review;
    let header = format!(
        "## 리뷰 단위: {} (티켓 {})\n\n- 준비 뒤 이 트리의 HEAD 나 작업 트리를 바꾸면 돌려받기가 거부된다(라운드 파일만 쓴다 · 임시 수정은 종료 전에 되돌린다)\n- 리뷰 입력: {} 와 {} 의 merge-base ({}) 이후 {} 변경 전부\n\n",
        review.cluster,
        review.members.len(),
        review.base_branch,
        review.branch,
        short(&review.merge_base),
        review.branch
    );
    let tree_shown = display(&resolve_lenient(tree)?);
    let read_commands = vec![vec![
        "git".to_string(),
        "-C".to_string(),
        tree_shown,
        "--no-pager".to_string(),
        "diff".to_string(),
        "--no-ext-diff".to_string(),
        "--no-color".to_string(),
        format!("{}..{}", review.merge_base, review.branch),
        "--".to_string(),
    ]];
    let bodies: Vec<(Option<String>, String)> = review
        .members
        .iter()
        .map(|ticket| {
            let body = sources.specs.iter().find(|(name, _)| name == ticket).map(|(_, text)| text.clone()).unwrap_or_default();
            (Some(ticket.clone()), body)
        })
        .collect();
    let target = format!("브랜치 {}", review.branch);
    let input = PromptInput {
        ticket_body: None,
        adr_refs: &[],
        review_ticket: None,
        tree,
        base: &review.merge_base,
        target: &target,
        changed_paths: &review.paths,
        read_commands: &read_commands,
        ticket_id: None,
        next_finding_id: None,
        confirmation_ids: None,
        ticket_bodies: &bodies,
        focus: sources.focus.as_deref(),
        versioned_block: false,
    };
    Ok(header + &build_prompt(&ctx.home, &input, Os::CURRENT)?)
}

/// `cluster_review_prompt(home, sources, tree=, plan=)` — 리뷰 프롬프트 전문: code-reviewer 머리말 + 자리 안내(실행만) + 빈 줄 둘 + 본문.
/// 계획이 없으면(미리보기) 자리 안내가 빠진다.
pub fn cluster_review_prompt(ctx: &Ctx, sources: &ClusterReviewSources, tree: &Path, plan: Option<&ClusterCopyPlan>) -> Result<String, CopyError> {
    let mut preamble = role_preamble(INTERNAL_REVIEW_ROLE)?;
    if let Some(note) = round_copy_preamble(None, plan) {
        preamble.push('\n');
        preamble.push_str(&note);
    }
    Ok(format!("{preamble}\n\n{}", build_cluster_review_prompt(ctx, sources, tree)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::delegate_fixture::Fixture;
    use crate::git::RealGit;

    fn sources(focus: Option<&str>) -> ClusterReviewSources {
        ClusterReviewSources {
            review: ClusterReviewInput {
                cluster: "C-gen".into(),
                members: vec!["T-0001".into(), "T-0002".into()],
                base_branch: "main".into(),
                branch: "task/gen".into(),
                merge_base: "0123456789abcdef0123456789abcdef01234567".into(),
                paths: vec!["x.py".into(), "dir/y.py".into()],
            },
            specs: vec![("T-0001".into(), "명세 하나\r\n".into()), ("T-0002".into(), "명세 둘".into())],
            focus: focus.map(str::to_string),
        }
    }

    /// `test_prompt_carries_every_ticket_body_changed_files_focus_and_diff`·`test_prompt_leaves_the_block_requirement_to_the_round_seed`·
    /// `test_cluster_prompt_size_is_independent_of_patch_and_queries_names_only`(프롬프트에는 이름과 읽기 명령만, diff 본문 없음).
    #[test]
    fn prompt_carries_every_ticket_body_changed_files_focus_and_diff() {
        let fixture = Fixture::new();
        let git = RealGit::new(&fixture.env).unwrap();
        let ctx = fixture.ctx(&git);
        let tree = fixture.root().to_path_buf();
        let prompt = build_cluster_review_prompt(&ctx, &sources(Some("검토 중점 문단")), &tree).unwrap();
        assert!(prompt.starts_with("## 리뷰 단위: C-gen (티켓 2)\n\n"));
        assert!(prompt.contains("- 리뷰 입력: main 와 task/gen 의 merge-base (0123456789ab) 이후 task/gen 변경 전부\n\n"));
        assert!(prompt.contains("### 검토 대상 티켓 본문 (T-0001)\n명세 하나\r\n\n"));
        assert!(prompt.contains("### 검토 대상 티켓 본문 (T-0002)\n명세 둘\n\n"));
        assert!(prompt.contains("### PM 검토 중점\n검토 중점 문단\n\n"));
        assert!(prompt.contains(&format!("- 리뷰 대상 트리: {} (브랜치 task/gen)\n", display(&resolve_lenient(&tree).unwrap()))));
        assert!(prompt.contains("- 변경 파일 2건: [\"x.py\", \"dir/y.py\"]\n"));
        assert!(prompt.contains("--no-pager diff --no-ext-diff --no-color 0123456789abcdef0123456789abcdef01234567..task/gen --"));
        assert!(!prompt.contains("pm-review-v1"), "구조화 블록 요구는 라운드 빈 양식 몫이다");
        // 전문: 머리말 + 빈 줄 둘 + 본문(계획이 없으면 자리 안내 없음).
        let whole = cluster_review_prompt(&ctx, &sources(None), &tree, None).unwrap();
        assert!(whole.starts_with(&format!("{}\n\n## 리뷰 단위: C-gen", role_preamble(INTERNAL_REVIEW_ROLE).unwrap())));
    }

    /// `test_focus_file_is_read_as_prompt_source_and_missing_paths_fail_loud` — 중점 파일은 그대로 실리고 없는 경로·폴더는 거절이다.
    #[test]
    fn focus_file_is_read_and_missing_paths_fail_loud() {
        let fixture = Fixture::new();
        let focus = fixture.root().join("focus.md");
        std::fs::write(&focus, "중점\r\n둘째 줄\n").unwrap();
        assert_eq!(cluster_review_focus(&focus, fixture.root()).unwrap(), "중점\n둘째 줄\n");
        let missing = fixture.root().join("nothere.md");
        assert_eq!(cluster_review_focus(&missing, fixture.root()).unwrap_err().to_string(), format!("--focus 파일이 없습니다: {}", display(&missing)));
        assert_eq!(cluster_review_focus(fixture.root(), fixture.root()).unwrap_err().to_string(), format!("--focus 파일이 없습니다: {}", display(fixture.root())));
        assert_eq!(cluster_review_focus(Path::new("focus.md"), fixture.root()).unwrap(), "중점\n둘째 줄\n");
        std::fs::write(&focus, [0xff, 0xfe]).unwrap();
        assert!(cluster_review_focus(&focus, fixture.root()).unwrap_err().to_string().starts_with(&format!("--focus 파일 읽기 실패: {}: ", display(&focus))));
    }
}
