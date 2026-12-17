//! 완료 기록 시험 (설계 T-1136 10.6절) — 임시 PM 홈에서 `FinishRecord` 를 같은 프로세스로 부른다. Python 판의 주입 자리(`*_fn`)를 쓰던
//! 시험은 실제 board 완료·실제 git 과, 특정 호출만 실패로 답하는 `Probe` 로 바꿨다. 선검사가 막는 사례마다 홈 전체(파일 바이트와
//! 저장소마다의 상태·index·HEAD)가 실행 전과 같은지 `Fx::state` 로 단언한다.
//!
//! 옮긴 Python 시험: `test_ticket_finish.py`, `test_git_scope_mutation.py`, `test_cluster_close.py` 의 완료 기록 몫(대응표는 구현 라운드).

use crate::common;
use crate::finish_support;

use finish_support::*;
use pm_cli::finish_record::{build_log_skeleton, CodeTree, FinishError};
use pm_core::exit::Exit;
use pm_infra::git::RealGit;
use std::path::Path;

const TOUCHED: &str = "src/a.py";
const OTHERS_WIP: &str = ".project_manager/wiki/roadmap.md";
const OTHERS_UNTRACKED: &str = ".project_manager/wiki/raw/spikes/other-spike.md";
const OTHERS_ADR: &str = ".project_manager/wiki/decisions/0002-other-draft.md";
const OTHERS_DOMAIN: &str = ".project_manager/wiki/domain/other-page.md";

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

/// 막힌 실행 — 종료 1, 표준 오류의 `\n[중단] <글>`, 홈 전체가 그대로. 막는 글을 돌려준다.
fn assert_blocked(fx: &Fx, ticket: &str, dry_run: bool) -> String {
    let before = fx.state();
    let outcome = fx.run(ticket, dry_run);
    assert_eq!(outcome.exit(), Exit::Rejected, "{}\n{}", outcome.out, outcome.err);
    assert_eq!(fx.state(), before, "선검사가 막았는데 홈이 바뀌었다");
    assert!(!outcome.out.contains("[1/4]"), "{}", outcome.out);
    let block = outcome.err.split("\n[중단] ").nth(1).unwrap_or_else(|| panic!("중단 글 없음: {}", outcome.err));
    block.to_string()
}

/// 관측 실패로 끝난 실행 — 홈 전체가 그대로. 글을 돌려준다.
fn assert_observation(fx: &Fx, git: &dyn pm_infra::git::GitRunner, ticket: &str) -> String {
    let before = fx.state();
    let outcome = fx.run_with(git, ticket, false, &|| false);
    let text = outcome.observation();
    assert_eq!(fx.state(), before, "관측 실패인데 홈이 바뀌었다");
    text
}

/// 임베디드 홈에서 T-0001 의 touches 를 바꾸고 실행한다.
fn embedded_with(touches: &str) -> Fx {
    let fx = Fx::embedded();
    fx.ticket("T-0001", "claimed", touches, "", true);
    fx
}

fn root_rel(fx: &Fx, rel: &str) -> std::path::PathBuf {
    rel.split('/').fold(fx.root().to_path_buf(), |path, part| path.join(part))
}

fn dirty_the_tree(fx: &Fx) {
    write(&root_rel(fx, TOUCHED), "x = 2\n");
    write(&root_rel(fx, OTHERS_WIP), "# roadmap — 남이 편집 중\n");
    write(&root_rel(fx, OTHERS_UNTRACKED), "# 남의 spike\n");
    write(&root_rel(fx, OTHERS_ADR), "# 남이 쓰다 만 ADR\n");
    write(&root_rel(fx, OTHERS_DOMAIN), "# 남이 쓰다 만 domain 페이지\n");
}

fn plans(fx: &Fx, ticket: &str) -> Vec<pm_infra::finish_context::RepoStagePlan> {
    let git = RealGit::new(&fx.env).unwrap();
    fx.with_record(&git, &|| false, |record| record.stage_plans(ticket)).0.unwrap()
}

/// 종결의 커밋 단계와 같은 명령(`git commit -m … -- <pathspec>`).
fn commit_pathspec(fx: &Fx, repo: &Path, pathspec: &[String]) -> common::Run {
    let mut args = vec!["commit", "-qm", "finish", "--"];
    args.extend(pathspec.iter().map(String::as_str));
    common::git_run(&fx.home.tmp, repo, &args)
}

fn head_paths(fx: &Fx, repo: &Path) -> Vec<String> {
    fx.git(repo, &["ls-tree", "-r", "--name-only", "-z", "HEAD"]).split('\0').filter(|p| !p.is_empty()).map(str::to_string).collect()
}

// ── 5.1 실제 실행 · 5.4 다시 실행 · dry-run ─────────────────────────────

/// 설계 5.1절 — 분리 구성 실제 실행의 줄, 머리 기록 바이트, board done 과 board 커밋, 두 저장소 index.
#[test]
fn real_run_prints_the_steps_and_records_log_board_and_both_indexes() {
    let fx = Fx::separated();
    write(&fx.code.join("new_dir").join("n.py"), "n = 1\n");
    fx.ticket("T-0002", "claimed", "[x.py, new_dir/]", "", true);
    fx.commit_board("touches");
    let outcome = fx.run("T-0002", false);
    assert_eq!(outcome.exit(), Exit::Success, "{}", outcome.err);
    let root = fx.root().display().to_string();
    let slot = fx.code.display().to_string();
    let want = format!(
        "[ticket_finish] T-0002 완료 기록 시작 (dry_run=False)\n\n[1/4] log/current.md 스켈레톤 append...\n  ✓ log/current.md 스켈레톤 append (T-0002)\n\n[2/4] board.py complete...\n  completed T-0002\n  ✓ board: T-0002 → done\n\n[3/4] git stage (선언 경로 스코프)...\n  [PM 홈 산출물] cwd={root}\n  ✓ [PM 홈 산출물] git add — 선언 경로 1개만 stage (commit 은 아직 안 했다):\n      .project_manager/wiki/log/current.md\n  ✓ [PM 홈 산출물] 스코프 밖 남은 변경 없음 (staged·미스테이지 모두)\n  [slot worktree touches] cwd={slot}\n  ✓ [slot worktree touches] git add — 선언 경로 2개만 stage (commit 은 아직 안 했다):\n      x.py\n      new_dir/n.py\n  ✓ [slot worktree touches] 스코프 밖 남은 변경 없음 (staged·미스테이지 모두)\n\n[4/4] PM 이 손으로 할 남은 일:\n  log/current.md 서술 불릿 채우기 — <!-- PM: 무엇을·왜 서술 --> 를 실제 내용으로 교체\n  status.md 모듈 행(상태 + 비고) — 변경된 모듈 행 판정을 architect/PM 이 직접 갱신 (테스트 수는 기록하지 않음)\n  git commit — 종결 파이프라인이 실행한다(커밋·재배치·머지·board 기록까지 · 손 git 없음)\n\n[domain] 영향받는 domain 페이지 (soft):\n  (영향 domain 페이지 없음)\n\n[완료] T-0002 기록 완료.\n"
    );
    assert_eq!(outcome.out, want);
    assert_eq!(outcome.err, "");
    let skeleton = build_log_skeleton("T-0002", "완료 기록 T-0002", 0, 1, TODAY, Some(TASK));
    assert_eq!(fx.log(), format!("# 로그\n\n{skeleton}"));
    assert!(fx.home.find("T-0002", "done").is_some() && fx.home.find("T-0002", "claimed").is_none());
    assert_eq!(fx.git(&fx.home.board_root, &["log", "-1", "--format=%s"]).trim(), "complete T-0002");
    assert_eq!(fx.staged(fx.root()), s(&[LOG_REL]));
    assert_eq!(fx.staged(&fx.code), s(&["new_dir/n.py"]));
    assert_eq!(fx.git(fx.root(), &["rev-list", "--count", "HEAD"]).trim(), "1", "PM 홈 HEAD 는 그대로");
}

/// 설계 5.4절 — 다시 실행하면 머리 기록을 건너뛰고 board 완료가 done 을 거절한다(들여 쓴 한 덩이, 표준 오류의 중단 글, 종료 1).
#[test]
fn repeated_run_skips_the_skeleton_and_board_refuses_a_done_ticket() {
    let fx = Fx::separated();
    assert_eq!(fx.run("T-0002", false).exit(), Exit::Success);
    let log = fx.log();
    let outcome = fx.run("T-0002", false);
    assert_eq!(outcome.exit(), Exit::Rejected);
    assert!(outcome.out.contains("\n  T-0002 스켈레톤 이미 있음 — append 건너뜀\n"), "{}", outcome.out);
    assert!(outcome.out.contains("\n[2/4] board.py complete...\n  cannot complete T-0002: in done/, must be claimed\n"), "{}", outcome.out);
    assert_eq!(outcome.err, "\n[중단] board.py complete 실패 (rc=1). log/current.md 는 이미 편집됐다.\n");
    assert_eq!(fx.log(), log, "머리 기록을 두 번 붙였다");
}

/// F01 — dry-run 은 머리 기록·board 명령·stage 를 보이기만 하고 홈을 바꾸지 않는다.
#[test]
fn dry_run_previews_every_step_and_changes_nothing() {
    let fx = Fx::separated();
    let before = fx.state();
    let outcome = fx.run("T-0002", true);
    assert_eq!(outcome.exit(), Exit::Success, "{}", outcome.err);
    assert_eq!(fx.state(), before);
    let skeleton = build_log_skeleton("T-0002", "완료 기록 T-0002", 0, 1, TODAY, Some(TASK));
    assert!(outcome.out.contains(&format!("  [dry-run] log/current.md 에 append 할 스켈레톤:\n  {}\n", skeleton.replace('\n', "\n  "))), "{}", outcome.out);
    assert!(outcome.out.contains("\n  [dry-run] board.py complete T-0002 --tests-pass --cluster-close C-gen --task t1\n"), "{}", outcome.out);
    let root = fx.root().display().to_string();
    let slot = fx.code.display().to_string();
    assert!(outcome.out.contains(&format!("  [dry-run] cwd={root} git add -A -- {LOG_REL} (실제 실행 생략)\n")), "{}", outcome.out);
    assert!(outcome.out.contains(&format!("  [dry-run] cwd={slot} git add -A -- x.py (실제 실행 생략)\n")), "{}", outcome.out);
    assert!(outcome.out.ends_with("\n[dry-run] 완료 — 실제 편집·board·git 는 실행하지 않았다.\n"), "{}", outcome.out);
}

/// `task_stage_plan_dry_run_matches_actual_repo_pathspec` 바꿔 옮김 — dry-run 의 미리 보기는 실제 실행과 같은 계획에서 나온다.
#[test]
fn task_stage_plan_dry_run_matches_actual_repo_pathspec() {
    let fx = Fx::separated();
    write(&fx.code.join("pkg").join("b.py"), "b = 1\n");
    fx.ticket("T-0002", "claimed", "[x.py, pkg/]", "", true);
    fx.commit_board("touches");
    let planned = plans(&fx, "T-0002");
    let dry = fx.run("T-0002", true);
    for plan in &planned {
        let line = format!("  [dry-run] cwd={} git add -A -- {} (실제 실행 생략)\n", plan.cwd.display(), plan.scope.pathspec.join(" "));
        assert!(dry.out.contains(&line), "{line}\n{}", dry.out);
    }
    assert_eq!(fx.run("T-0002", false).exit(), Exit::Success);
    assert_eq!(fx.staged(&fx.code), s(&["pkg/b.py"]));
}

/// `task_stage_plan_separates_pm_outputs_and_worktree_touches` 바꿔 옮김 — 분리 구성은 PM 홈 산출물(log·홈에만 있는 touch)과 슬롯
/// touches 두 계획이다. 계획 이름은 `slot worktree touches` 하나다(C5).
#[test]
fn task_stage_plan_separates_pm_outputs_and_worktree_touches() {
    let fx = Fx::separated();
    let adr = ".project_manager/wiki/decisions/0009-x.md";
    write(&root_rel(&fx, adr), "# ADR\n");
    fx.ticket("T-0002", "claimed", &format!("[x.py, {adr}]"), "", true);
    fx.commit_board("touches");
    let planned = plans(&fx, "T-0002");
    let shape: Vec<(&str, &Path, Vec<String>)> = planned.iter().map(|p| (p.label, p.cwd.as_path(), p.scope.pathspec.clone())).collect();
    assert_eq!(shape, [("PM 홈 산출물", fx.root(), s(&[adr, LOG_REL])), ("slot worktree touches", fx.code.as_path(), s(&["x.py"]))]);
}

/// 묶음이 closing 이 아니면 board 완료가 거절한다 — 머리 기록은 남고(Python 과 같음) 거절 글은 표준 출력의 들여 쓴 한 덩이다.
#[test]
fn board_refusal_is_one_indented_block_and_keeps_the_skeleton() {
    let fx = Fx::separated();
    fx.cluster(&["T-0002", "T-0004"], "open", Some(INTEGRATION), CLUSTER_BRANCH);
    fx.commit_board("open");
    let outcome = fx.run("T-0002", false);
    assert_eq!(outcome.exit(), Exit::Rejected);
    assert!(outcome.out.contains("\n[2/4] board.py complete...\n  cannot complete T-0002: 묶음 멤버의 완료는 종결 파이프라인 안에서만 한다"), "{}", outcome.out);
    assert!(!outcome.out.contains("[3/4]"), "{}", outcome.out);
    assert_eq!(outcome.err, "\n[중단] board.py complete 실패 (rc=1). log/current.md 는 이미 편집됐다.\n");
    assert!(fx.log().contains("| [[T-0002]] — 완료 기록 T-0002 (task:t1)"));
    assert!(fx.home.find("T-0002", "claimed").is_some());
}

/// F-001 — domain 알림 계산은 첫 부작용 앞이지만 그 안내 줄은 `[domain]` 단계에서야 낸다. 그 단계에 닿지 못한 실행(board 완료 거절)은
/// 안내를 내지 않고, 닿은 실행은 한 번 낸다(Python 판과 같은 표준 오류).
#[test]
fn domain_notice_waits_for_the_domain_step() {
    let fx = Fx::separated();
    write(&root_rel(&fx, ".project_manager/wiki/domain/broken.md"), "머리말 없는 글\n");
    fx.cluster(&["T-0002", "T-0004"], "open", Some(INTEGRATION), CLUSTER_BRANCH);
    fx.commit_board("open");
    let refused = fx.run("T-0002", false);
    assert_eq!(refused.exit(), Exit::Rejected);
    assert_eq!(refused.err, "\n[중단] board.py complete 실패 (rc=1). log/current.md 는 이미 편집됐다.\n");
    fx.cluster(&["T-0002", "T-0004"], "closing", Some(INTEGRATION), CLUSTER_BRANCH);
    fx.commit_board("closing");
    let done = fx.run("T-0002", false);
    assert_eq!(done.exit(), Exit::Success, "{}", done.err);
    assert_eq!(done.err, "domain: frontmatter 없는 파일 1개 skip (.: 1)\n");
    assert!(done.out.contains("\n[domain] 영향받는 domain 페이지 (soft):\n  (영향 domain 페이지 없음)\n"), "{}", done.out);
}

/// F-002 — UTF-8 이 아닌 log 는 빈 log 로 읽지 않는다. 실제 실행과 dry-run 모두 머리 기록을 덧붙이지 않고 엔진 오류로 끝나며 board 와
/// log 는 실행 전과 같다.
#[test]
fn corrupt_log_is_an_engine_error_not_an_empty_log() {
    let fx = Fx::separated();
    let log = root_rel(&fx, LOG_REL);
    std::fs::write(&log, b"# \xff\xfe log\n## [2026-12-01] fix | [[T-0002]] \xff\n").unwrap();
    // 실제 실행은 log 잠금 파일(`.local/log.lock`, git 무시)을 만든다. 그 밖의 홈 전체(파일 바이트, 저장소마다 상태·index·브랜치)를 본다.
    let state = || -> Vec<(String, Vec<u8>)> { fx.state().into_iter().filter(|(name, _)| name.replace('\\', "/") != ".project_manager/.local/log.lock").collect() };
    for dry_run in [false, true] {
        let before = state();
        let outcome = fx.run("T-0002", dry_run);
        assert_eq!(outcome.engine().kind, "UnicodeDecodeError", "dry_run={dry_run}");
        assert!(!outcome.out.contains("스켈레톤 append (T-0002)") && !outcome.out.contains("이미 있음"), "{}", outcome.out);
        assert!(!outcome.out.contains("[2/4]"), "{}", outcome.out);
        assert!(state() == before, "dry_run={dry_run}: 홈이 바뀌었다");
    }
    assert!(fx.home.find("T-0002", "claimed").is_some());
}

/// F-002 전수 — 묶음 기록이 깨졌으면 기록 없음으로 넘어가 통과하지 않고 통합 브랜치 판정에서 관측 실패로 멈춘다(홈 그대로).
#[test]
fn corrupt_cluster_record_stops_the_judgment() {
    let fx = Fx::separated();
    write(&fx.home.tickets().join("clusters").join(format!("{CLUSTER}.md")), "---\nid: C-gen\ntickets: [T-0002\n---\n");
    fx.commit_board("broken cluster");
    let git = RealGit::new(&fx.env).unwrap();
    let text = assert_observation(&fx, &git, "T-0002");
    assert!(text.starts_with("T-0002 묶음 기록이 통합 브랜치(base_branch)를 선언하지 않았다 — "), "{text}");
}

/// F-002 전수 — 같은 묶음 멤버의 claimed 티켓이 깨졌으면 그 멤버 선언을 빈 것으로 읽지 않고 엔진 오류다(홈 그대로).
#[test]
fn corrupt_member_ticket_is_an_engine_error() {
    let fx = Fx::separated();
    write(&fx.home.tickets().join("claimed").join("T-0004-x.md"), "---\nid: T-0004\nstatus: claimed\ntouches: [y.py\n---\n");
    fx.commit_board("broken member");
    let before = fx.state();
    let outcome = fx.run("T-0002", false);
    assert!(!outcome.engine().kind.is_empty());
    assert!(!outcome.out.contains("[1/4]"), "{}", outcome.out);
    assert!(fx.state() == before, "홈이 바뀌었다");
}

/// F-002 전수 — 대여 기록이 깨졌으면 대여 없음으로 읽지 않고 코드 트리 확인이 엔진 오류다(git 0회 앞).
#[test]
fn corrupt_lease_record_is_an_engine_error() {
    let fx = Fx::separated();
    std::fs::write(fx.home.leases_file(), "{broken").unwrap();
    let before = fx.state();
    let pm_core::exit::PmError::Engine(error) = CodeTree::checked(fx.code.clone()).unwrap_err() else { panic!("엔진 오류여야 한다") };
    assert!(!error.kind.is_empty(), "{error:?}");
    assert_eq!(fx.state(), before);
}

/// F-003 — 틀의 임시 뿌리는 시스템 임시 폴더 아래이고, 코드 트리의 위 폴더 가운데 부모 이름이 `work` 인 것(코드 트리 확인이 대여 기록을
/// 찾는 자리)은 모두 임시 뿌리 안이다(실제 PM 홈의 대여 기록을 읽지 않는다).
#[test]
fn fixture_code_tree_check_never_leaves_the_test_root() {
    let system_temp = common::plain_path(std::env::temp_dir().canonicalize().unwrap());
    for fx in [Fx::embedded(), Fx::embedded_board(), Fx::unborn(), Fx::separated()] {
        let root = &fx.home.tmp.0;
        assert!(root.starts_with(&system_temp), "{} 가 {} 아래가 아니다", root.display(), system_temp.display());
        for ancestor in fx.code.ancestors() {
            if ancestor.parent().and_then(Path::file_name).is_some_and(|name| name == "work") {
                assert!(ancestor.starts_with(root), "{} 가 시험 뿌리 {} 밖이다", ancestor.display(), root.display());
            }
        }
        assert!(CodeTree::checked(fx.code.clone()).is_ok());
    }
}

// ── 선검사 (설계 표 4-2) ────────────────────────────────────────────────

/// B0 — 선언 경로가 커밋됐고 남은 변경이 없으면 통과.
#[test]
fn default_residual_block_passes_when_nothing_is_dirty() {
    let fx = Fx::separated();
    assert_eq!(fx.preflight("T-0002").0.unwrap(), Vec::<String>::new());
}

/// B6·`declared_change_population_requires_a_member_change` — 선언 경로 변경이 이번 인구에 없으면 막고, 미커밋·커밋 변경이면 통과,
/// touches 가 비면 대상이 아니다. 커밋 인구 조회 실패는 관측 실패다.
#[test]
fn declared_change_population_requires_a_member_change() {
    let fx = Fx::separated();
    fx.git(&fx.code, &["reset", "-q", "--hard", INTEGRATION]);
    let block = assert_blocked(&fx, "T-0002", false);
    let slot = fx.code.display().to_string();
    assert_eq!(
        block,
        format!("완료 기록 거부 — T-0002 가 선언한 코드 경로(x.py)의 변경이 이번 종결이 머지할 변경(통합 브랜치 t1 이후 {slot} 의 커밋·미커밋)에 하나도 없다. 다른 폴더·브랜치에서 고쳤다면 그 변경을 이 작업 트리로 가져오고(커밋했다면 `git cherry-pick`), 고칠 코드가 없는 티켓이면 touches 에서 그 경로를 뺀다.\n")
    );
    write(&fx.code.join("x.py"), "x = 3\n");
    assert_eq!(fx.preflight("T-0002").0.unwrap(), Vec::<String>::new(), "미커밋 변경");
    fx.commit_all(&fx.code.clone(), "x");
    assert_eq!(fx.preflight("T-0002").0.unwrap(), Vec::<String>::new(), "묶음 브랜치 커밋");
    fx.git(&fx.code, &["reset", "-q", "--hard", INTEGRATION]);
    fx.ticket("T-0002", "claimed", "[]", "", true);
    assert_eq!(fx.preflight("T-0002").0.unwrap(), Vec::<String>::new(), "touches 없음");
    fx.ticket("T-0002", "claimed", "[x.py]", "", true);
    let probe = Probe::new(&fx.env, vec![Rule::new(&["diff", "--name-only"], 1)]);
    let text = assert_observation(&fx, &probe, "T-0002");
    assert!(text.starts_with("T-0002 통합 브랜치 tip 으로 커밋된 인구를 읽지 못했다 (t1)"), "{text}");
}

/// B2·B3·B4·`residual_population_blocks_an_undeclared_change_either_way` — 선언 밖 변경은 추적 안 됨·staged·커밋 어느 쪽이든 막는다.
#[test]
fn residual_population_blocks_an_undeclared_change_either_way() {
    let fx = Fx::separated();
    write(&fx.code.join("z.py"), "z = 1\n");
    let block = assert_blocked(&fx, "T-0002", false);
    assert!(block.starts_with("완료 기록 거부 — T-0002 코드 트리에 선언 스코프 밖 변경이 남아 있다 (미스테이지 1건 · 스코프 밖 staged 0건).\n  남은 미스테이지 변경 (이 커밋에 안 실린다):\n    ?? z.py\n  해결 방법:"), "{block}");
    fx.git(&fx.code, &["add", "z.py"]);
    let block = assert_blocked(&fx, "T-0002", false);
    assert!(block.contains("(미스테이지 0건 · 스코프 밖 staged 1건).\n  스코프 밖 staged (내 변경이 아닌데 커밋에 실린다):\n    A  z.py\n"), "{block}");
    fx.git(&fx.code, &["commit", "-qm", "z"]);
    let block = assert_blocked(&fx, "T-0002", false);
    assert!(block.contains("(미스테이지 0건 · 스코프 밖 staged 0건 · 통합 미반영 커밋 1건).\n  통합 미반영 커밋 (커밋됐지만 어느 티켓도 선언하지 않았다):\n    CM z.py\n"), "{block}");
}

/// `residual_population_passes_a_declared_change_either_way` — 선언 경로는 미커밋이든 커밋이든 통과다.
#[test]
fn residual_population_passes_a_declared_change_either_way() {
    let fx = Fx::separated();
    write(&fx.code.join("x.py"), "x = 9\n");
    assert_eq!(fx.preflight("T-0002").0.unwrap(), Vec::<String>::new());
    fx.git(&fx.code, &["add", "x.py"]);
    assert_eq!(fx.preflight("T-0002").0.unwrap(), Vec::<String>::new());
}

/// B5·`residual_population_excludes_a_sibling_member_commit` — 같은 묶음 다른 멤버가 선언한 경로의 커밋은 인구에서 뺀다.
#[test]
fn residual_population_excludes_a_sibling_member_commit() {
    let fx = Fx::separated();
    write(&fx.code.join("y.py"), "y = 1\n");
    fx.commit_all(&fx.code.clone(), "y by T-0004");
    assert_eq!(fx.preflight("T-0002").0.unwrap(), Vec::<String>::new());
}

/// D8 — 다른 멤버 touches 의 좌표 오류는 남은 변경으로 막히지 않고 멤버 ID 와 원인을 담은 엔진 오류다.
#[test]
fn sibling_member_coordinate_error_is_an_engine_error() {
    let fx = Fx::separated();
    fx.ticket("T-0004", "claimed", "[work/code_9/y.py]", "", true);
    fx.commit_board("bad member");
    let before = fx.state();
    let outcome = fx.run("T-0002", false);
    let error = outcome.engine();
    assert_eq!(error.kind, "RepoCoordinateError");
    assert!(error.detail.contains("멤버 T-0004") && error.detail.contains("slot 불일치"), "{}", error.detail);
    assert_eq!(fx.state(), before);
}

/// B4b — 23건은 20줄 뒤 `… 외 3건` 으로 접는다.
#[test]
fn residual_block_folds_after_twenty_entries() {
    let fx = Fx::separated();
    for n in 0..23 {
        write(&fx.code.join(format!("extra_{n:02}.py")), "e\n");
    }
    let block = assert_blocked(&fx, "T-0002", false);
    assert_eq!(block.lines().filter(|line| line.starts_with("    ?? extra_")).count(), 20);
    assert!(block.contains("\n    … 외 3건\n"), "{block}");
}

/// B7·B7b·`residual_population_stops_without_an_integration_tip` — 통합 브랜치 선언이 없거나 묶음 브랜치가 빈 기록이면 관측 실패다.
#[test]
fn residual_population_stops_without_an_integration_tip() {
    let fx = Fx::separated();
    let git = RealGit::new(&fx.env).unwrap();
    for (base, branch) in [(None, CLUSTER_BRANCH), (Some(INTEGRATION), "")] {
        fx.cluster(&["T-0002", "T-0004"], "closing", base, branch);
        fx.commit_board("record");
        let text = assert_observation(&fx, &git, "T-0002");
        assert!(text.starts_with("T-0002 묶음 기록이 통합 브랜치(base_branch)를 선언하지 않았다 — "), "{text}");
    }
}

/// B8·`unresolvable_integration_branch_stops_the_judgment` — 선언한 통합 브랜치가 이 트리에 없으면 관측 실패다.
#[test]
fn unresolvable_integration_branch_stops_the_judgment() {
    let fx = Fx::separated();
    fx.cluster(&["T-0002", "T-0004"], "closing", Some("nosuch"), CLUSTER_BRANCH);
    fx.commit_board("nosuch");
    let git = RealGit::new(&fx.env).unwrap();
    let text = assert_observation(&fx, &git, "T-0002");
    assert_eq!(
        text,
        format!("T-0002 묶음 기록이 선언한 통합 브랜치 nosuch 가 이 코드 트리에 없다 ({}) — 판정 기준을 해소하지 못했다. 묶음 기록의 통합 브랜치 이름과 이 트리의 브랜치를 대조하라.", fx.code.display())
    );
}

/// B9·`task_stage_scope_worktree_slot_mismatch_fails_loud` — 다른 슬롯 좌표 touch 는 스코프를 산출하지 못해 막는다.
#[test]
fn task_stage_scope_worktree_slot_mismatch_fails_loud() {
    let fx = Fx::separated();
    fx.ticket("T-0002", "claimed", "[x.py, work/code_9/y.py]", "", true);
    fx.commit_board("mismatch");
    let block = assert_blocked(&fx, "T-0002", false);
    // 스코프를 못 낸 실행은 이 티켓 선언도 코드 트리 좌표로 옮기지 못해 빈 선언으로 센다 — 커밋된 x.py 도 원인 뒤에 실린다(Python 같음).
    assert!(
        block.starts_with("완료 기록 거부 — T-0002 stage 스코프를 산출하지 못했다 (touches 좌표 정규화 실패 (touches slot 불일치: 선언='work/code_9', 검증 workspace='work/code_1')). 이 실행은 코드 트리에서 아무것도 stage 하지 못하므로 변경 전량이 미머지로 남는다 — 먼저 원인(board 사본·PyYAML 등)을 해소하라.\n  통합 미반영 커밋 (커밋됐지만 어느 티켓도 선언하지 않았다):\n    CM x.py\n"),
        "{block}"
    );
}

/// `default_residual_block_treats_scope_error_as_a_block` — 스코프 오류는 막음이고 코드 트리의 변경 전량을 원인 뒤에 싣는다.
#[test]
fn default_residual_block_treats_scope_error_as_a_block() {
    let fx = Fx::separated();
    fx.ticket("T-0002", "claimed", "[work/code_9/x.py]", "", true);
    fx.commit_board("mismatch");
    write(&fx.code.join("x.py"), "x = 5\n");
    let block = assert_blocked(&fx, "T-0002", false);
    assert!(block.starts_with("완료 기록 거부 — T-0002 stage 스코프를 산출하지 못했다 (touches 좌표 정규화 실패"), "{block}");
    assert!(block.contains("\n  남은 미스테이지 변경 (이 커밋에 안 실린다):\n     M x.py\n  해결 방법:"), "{block}");
    assert!(!block.contains("CM x.py"), "같은 경로를 두 갈래로 세지 않는다: {block}");
}

/// `measured_touches_slot_mismatch_is_unresolved` 바꿔 옮김 — None 대신 슬롯 계획의 스코프 오류 값이다.
#[test]
fn measured_touches_slot_mismatch_is_unresolved() {
    let fx = Fx::separated();
    fx.ticket("T-0002", "claimed", "[work/code_9/x.py]", "", true);
    let planned = plans(&fx, "T-0002");
    assert_eq!(planned[1].scope.pathspec, Vec::<String>::new());
    assert_eq!(
        planned[1].scope.error.as_deref(),
        Some("touches 좌표 정규화 실패 (touches slot 불일치: 선언='work/code_9', 검증 workspace='work/code_1')")
    );
}

/// `measured_touches_normalizes_pm_home_coordinates`·`task_stage_scope_normalizes_pm_home_touch_and_stages_real_file` — 슬롯 접두
/// touch 는 슬롯 좌표로 옮겨 선검사를 지나고 실제 파일을 stage 한다.
#[test]
fn measured_touches_normalizes_pm_home_coordinates() {
    let fx = Fx::separated();
    fx.ticket("T-0002", "claimed", &format!("[{SLOT}/x.py]"), "", true);
    fx.commit_board("slot touch");
    assert_eq!(plans(&fx, "T-0002")[1].scope.pathspec, s(&["x.py"]));
    assert_eq!(fx.preflight("T-0002").0.unwrap(), Vec::<String>::new());
}

#[test]
fn task_stage_scope_normalizes_pm_home_touch_and_stages_real_file() {
    let fx = Fx::separated();
    fx.ticket("T-0002", "claimed", &format!("[{SLOT}/x.py]"), "", true);
    fx.commit_board("slot touch");
    write(&fx.code.join("x.py"), "x = 7\n");
    assert_eq!(fx.run("T-0002", false).exit(), Exit::Success);
    assert_eq!(fx.staged(&fx.code), s(&["x.py"]));
}

/// `measured_touches_leaves_plain_repo_paths_untouched` — 접두 없는 touch 는 그대로다(대여 기록을 읽지 않아도 된다).
#[test]
fn measured_touches_leaves_plain_repo_paths_untouched() {
    let fx = Fx::separated();
    std::fs::remove_file(fx.home.leases_file()).unwrap();
    assert_eq!(plans(&fx, "T-0002")[1].scope.pathspec, s(&["x.py"]));
}

/// `task_stage_scope_normalizes_coordinate_notation_variants`(2) — `\` 구분자와 앞 `./` 표기도 같은 좌표다.
#[test]
fn task_stage_scope_normalizes_coordinate_notation_variants() {
    for written in ["'work\\code_1\\x.py'", "./work/code_1/x.py"] {
        let fx = Fx::separated();
        fx.ticket("T-0002", "claimed", &format!("[{written}]"), "", true);
        assert_eq!(plans(&fx, "T-0002")[1].scope, pm_infra::finish_context::StageScope { pathspec: s(&["x.py"]), error: None }, "{written}");
    }
}

/// `task_stage_scope_rejects_traversal_fails_loud` — 슬롯 밖으로 나가는 touch 는 스코프 오류로 막는다.
#[test]
fn task_stage_scope_rejects_traversal_fails_loud() {
    let fx = Fx::separated();
    fx.ticket("T-0002", "claimed", &format!("[x.py, {SLOT}/../../outside.py]"), "", true);
    fx.commit_board("traversal");
    let block = assert_blocked(&fx, "T-0002", false);
    assert!(block.contains("touches 좌표 정규화 실패 (worktree touches 경로 traversal은 허용하지 않는다: 'work/code_1/../../outside.py')"), "{block}");
}

/// `residual_preflight_ignores_the_pm_home_plan_in_separated_configuration` — 분리 구성에서 PM 홈의 남의 변경은 판정 인구 밖이다.
#[test]
fn residual_preflight_ignores_the_pm_home_plan_in_separated_configuration() {
    let fx = Fx::separated();
    write(&fx.root().join("notes.md"), "남의 편집\n");
    write(&root_rel(&fx, ".project_manager/wiki/roadmap.md"), "# 남의 wiki\n");
    assert_eq!(fx.preflight("T-0002").0.unwrap(), Vec::<String>::new());
}

/// `home_new_path_query_failure_stops` — 홈에만 있는 새 선언 파일은 코드 몫으로 세고, 그 추적 조회 실패는 관측 실패다.
#[test]
fn home_new_path_query_failure_stops() {
    let fx = Fx::separated();
    write(&fx.root().join("notes").join("new.md"), "note\n");
    fx.ticket("T-0002", "claimed", "[x.py, notes/new.md]", "", true);
    fx.commit_board("home new");
    assert_eq!(fx.preflight("T-0002").0.unwrap(), Vec::<String>::new());
    let probe = Probe::new(&fx.env, vec![Rule::new(&["ls-files", "-z", "--"], 128).at(fx.root()).containing("notes/new.md")]);
    let text = assert_observation(&fx, &probe, "T-0002");
    assert_eq!(text, format!("{} 에서 선언 경로의 추적 여부를 관측하지 못했다 (git ls-files rc=128)", fx.root().display()));
}

/// `declared_change_new_git_queries_fail_loud` — 지운 선언 경로의 추적 조회 실패와 staged 삭제 조회 실패는 통과가 아니다(관측 실패,
/// 스코프 오류). 티켓 판독 실패는 엔진 오류다.
#[test]
fn declared_change_new_git_queries_fail_loud() {
    let fx = Fx::separated();
    fx.ticket("T-0002", "claimed", "[x.py, README.md]", "", true);
    fx.commit_board("readme");
    std::fs::remove_file(fx.code.join("README.md")).unwrap();
    let status = Probe::new(&fx.env, vec![Rule::new(&["status", "--porcelain", "-z", "--untracked-files=no"], 128)]);
    let text = assert_observation(&fx, &status, "T-0002");
    assert!(text.ends_with("에서 선언 경로 README.md 의 추적 여부를 관측하지 못했다 (git status rc=128)"), "{text}");
    let staged = Probe::new(&fx.env, vec![Rule::new(&["diff", "--cached"], 128).at(&fx.code)]);
    let before = fx.state();
    let outcome = fx.run_with(&staged, "T-0002", false, &|| false);
    assert_eq!(outcome.exit(), Exit::Rejected);
    assert!(outcome.err.contains("(선언 경로의 staged 삭제를 관측하지 못했다 (git diff --cached rc=128))"), "{}", outcome.err);
    assert_eq!(fx.state(), before);
    let path = fx.home.find("T-0002", "claimed").unwrap();
    std::fs::write(&path, std::fs::read_to_string(&path).unwrap().replace("touches: [x.py, README.md]", "touches: [unclosed")).unwrap();
    let outcome = fx.run("T-0002", false);
    assert!(!outcome.engine().kind.is_empty());
}

/// `close_stops_when_the_status_query_returns_an_error_code` — 상태 조회의 0 밖 종료 코드는 clean 이 아니라 관측 실패다.
#[test]
fn close_stops_when_the_status_query_returns_an_error_code() {
    let fx = Fx::separated();
    let probe = Probe::new(&fx.env, vec![Rule::new(&["status", "--porcelain", "-z", "--untracked-files=all"], 128).at(&fx.code)]);
    let text = assert_observation(&fx, &probe, "T-0002");
    assert_eq!(text, format!("작업 트리 상태를 관측하지 못했다 ({}) — git status 조회 실패 (rc=128): ", fx.code.display()));
}

/// `status_query_failure_stops_residual_check_and_report` — stage 뒤 보고의 상태 조회 실패도 "남은 변경 없음" 이 아니라 관측 실패다.
#[test]
fn status_query_failure_stops_residual_check_and_report() {
    let fx = Fx::separated();
    let probe = Probe::new(&fx.env, vec![Rule::new(&["status", "--porcelain", "-z", "--untracked-files=all"], 128).after_add()]);
    let outcome = fx.run_with(&probe, "T-0002", false, &|| false);
    assert!(outcome.observation().starts_with("작업 트리 상태를 관측하지 못했다 ("), "{:?}", outcome.result);
    assert!(!outcome.out.contains("스코프 밖 남은 변경 없음"), "{}", outcome.out);
}

/// B12·D1 — touches 에 글이 아닌 값이 있으면 버리지 않고 엔진 오류다(티켓 경로 원인).
#[test]
fn non_text_touches_are_an_engine_error() {
    let fx = Fx::separated();
    let path = fx.ticket("T-0002", "claimed", "[x.py, 3, null]", "", true);
    fx.commit_board("bad touches");
    let before = fx.state();
    let outcome = fx.run("T-0002", false);
    assert_eq!(outcome.engine().kind, "ValueError");
    assert_eq!(outcome.engine().detail, format!("{}: touches 목록에 글이 아닌 값이 있다: int", path.display()));
    assert_eq!(fx.state(), before);
}

/// B12b — touches 가 글 하나면 그 글 하나다.
#[test]
fn scalar_touch_is_one_declared_path() {
    let fx = Fx::separated();
    fx.ticket("T-0002", "claimed", "x.py", "", true);
    assert_eq!(plans(&fx, "T-0002")[1].scope.pathspec, s(&["x.py"]));
}

/// D6 — 정확 일치 티켓이 없으면 판정을 끄지 않고 엔진 오류다.
#[test]
fn missing_ticket_is_an_engine_error_before_anything() {
    let fx = Fx::separated();
    let before = fx.state();
    let outcome = fx.run("T-0404", false);
    assert_eq!(outcome.engine().kind, "FileNotFoundError");
    assert_eq!(fx.state(), before);
}

// ── PM-direct ──────────────────────────────────────────────────────────

/// B11·`pm_direct_warning_is_never_block_and_preserves_finish_rc` — 조건 (b) 경고는 표준 오류에만 나고 종료 코드를 바꾸지 않는다.
#[test]
fn pm_direct_warning_is_never_block_and_preserves_finish_rc() {
    let fx = Fx::separated();
    write(&fx.code.join("x.py"), "x = 4\n");
    fx.ticket("T-0002", "claimed", "[x.py]", "tier: pm-direct\n", true);
    fx.commit_board("tier");
    let outcome = fx.run("T-0002", false);
    assert_eq!(outcome.exit(), Exit::Success);
    assert!(outcome.err.starts_with("  ⚠ PM-direct 조건 (b) 재확인: 코드 파일 diff가 있지만 신규/수정 테스트가 보이지 않습니다.\n"), "{}", outcome.err);
}

/// `pm_direct_finish_wires_directory_expansion_into_condition_a` — 폴더 touch 는 소유 파일 수로 펴서 조건 (a) 를 본다.
#[test]
fn pm_direct_finish_wires_directory_expansion_into_condition_a() {
    let fx = Fx::separated();
    for name in ["a.md", "b.md", "c.md"] {
        write(&fx.code.join("docs").join(name), "d\n");
    }
    fx.commit_all(&fx.code.clone(), "docs");
    fx.ticket("T-0002", "claimed", "[x.py, docs/]", "tier: pm-direct\n", true);
    fx.commit_board("tier");
    let (blocks, err) = fx.preflight("T-0002");
    assert_eq!(blocks.unwrap(), Vec::<String>::new());
    let outcome = fx.run("T-0002", true);
    assert_eq!(outcome.exit(), Exit::Success);
    assert!(outcome.err.contains("  ⚠ PM-direct 조건 (a) 위반: touches가 4개 파일입니다(2개 이하 필요).\n"), "{}\n{err}", outcome.err);
}

/// D7·`pm_direct_task_coordinate_failure_is_loud_and_never_uses_raw_touches` 바꿔 옮김 — 재검의 좌표 오류는 건너뜀 경고가 아니라
/// 엔진 오류다(PM 홈 좌표 그대로 판정하지 않는다).
#[test]
fn pm_direct_task_coordinate_failure_is_loud_and_never_uses_raw_touches() {
    let fx = Fx::separated();
    fx.ticket("T-0002", "claimed", "[work/code_9/x.py]", "tier: pm-direct\n", true);
    fx.commit_board("tier");
    let before = fx.state();
    let outcome = fx.run("T-0002", false);
    assert_eq!(outcome.engine().kind, "RepoCoordinateError");
    assert!(outcome.engine().detail.contains("PM-direct 재검") && outcome.engine().detail.contains("slot 불일치"), "{}", outcome.engine().detail);
    assert!(!outcome.err.contains("PM-direct 재검 skip"), "{}", outcome.err);
    assert_eq!(fx.state(), before);
}

// ── DoD 선검사·선검사 차례 ──────────────────────────────────────────────

/// `dod_preflight_blocks_before_the_log_skeleton` — 미마감 DoD 는 log 머리 기록 앞에서 막는다(board 완료와 같은 판정).
#[test]
fn dod_preflight_blocks_before_the_log_skeleton() {
    let fx = Fx::separated();
    fx.ticket("T-0002", "claimed", "[x.py]", "", false);
    fx.commit_board("open dod");
    let block = assert_blocked(&fx, "T-0002", false);
    assert_eq!(
        block,
        "완료 조건(DoD) 미마감 — T-0002 (1건)\n  ✗ DoD 미체크: '구현' — `- [x] <원문>` 또는 `- [>] <원문> (이월: <사유·귀속>)` 로 마감하라\n  · 각 항목을 `- [x] <원문>` 또는 `- [>] <원문> (이월: <사유·귀속>)` 로 마감하라.\n  · board.py complete 의 통과 조건과 **같은 판정**이다 — log/current.md 스켈레톤을 남기기 전에 미리 묻는다.\n"
    );
}

/// `repeated_dod_block_never_duplicates_the_skeleton` — 막힌 실행을 거듭해도 log 는 그대로다.
#[test]
fn repeated_dod_block_never_duplicates_the_skeleton() {
    let fx = Fx::separated();
    fx.ticket("T-0002", "claimed", "[x.py]", "", false);
    let log = fx.log();
    for _ in 0..3 {
        assert_eq!(fx.run("T-0002", false).exit(), Exit::Rejected);
    }
    assert_eq!(fx.log(), log);
}

/// `dry_run_is_also_refused_by_the_dod_preflight`.
#[test]
fn dry_run_is_also_refused_by_the_dod_preflight() {
    let fx = Fx::separated();
    fx.ticket("T-0002", "claimed", "[x.py]", "", false);
    assert!(assert_blocked(&fx, "T-0002", true).starts_with("완료 조건(DoD) 미마감 — T-0002 (1건)"));
}

/// `default_dod_preflight_passes_a_closed_ticket` — 마감된 DoD(체크·이월)는 막지 않는다.
#[test]
fn default_dod_preflight_passes_a_closed_ticket() {
    let fx = Fx::separated();
    let path = fx.ticket("T-0002", "claimed", "[x.py]", "", true);
    std::fs::write(&path, std::fs::read_to_string(&path).unwrap() + "- [>] 문서 (이월: T-9999 에서)\n").unwrap();
    assert_eq!(fx.preflight("T-0002").0.unwrap(), Vec::<String>::new());
}

/// `residual_preflight_blocks_before_the_log_skeleton` — 남은 변경 막음도 첫 부작용 앞이다(dry-run 도 같다).
#[test]
fn residual_preflight_blocks_before_the_log_skeleton() {
    let fx = Fx::separated();
    write(&fx.code.join("z.py"), "z\n");
    assert!(assert_blocked(&fx, "T-0002", false).starts_with("완료 기록 거부 — T-0002 코드 트리에"));
    assert!(assert_blocked(&fx, "T-0002", true).starts_with("완료 기록 거부 — T-0002 코드 트리에"));
}

/// `preflight_override_order_is_private_ref_dod_residual` 바꿔 옮김 — 차례는 DoD → 남은 변경이다(사설 참조 없음, D2). 실행은 첫
/// 막음에서 멈추고, 종결용 `preflight_blocks` 는 둘 다 센다.
#[test]
fn preflight_override_order_is_private_ref_dod_residual() {
    let fx = Fx::separated();
    fx.ticket("T-0002", "claimed", "[x.py]", "", false);
    write(&fx.code.join("z.py"), "z\n");
    let block = assert_blocked(&fx, "T-0002", false);
    assert!(block.starts_with("완료 조건(DoD) 미마감") && !block.contains("완료 기록 거부"), "{block}");
    let blocks = fx.preflight("T-0002").0.unwrap();
    assert_eq!(blocks.len(), 2);
    assert!(blocks[0].starts_with("완료 조건(DoD) 미마감") && blocks[1].starts_with("완료 기록 거부 — T-0002 코드 트리에"), "{blocks:?}");
}

/// `dry_run_reports_existing_entry_skip_without_append_preview` — 머리 기록이 이미 있으면 dry-run 도 건너뜀만 알린다.
#[test]
fn dry_run_reports_existing_entry_skip_without_append_preview() {
    let fx = Fx::separated();
    write(&root_rel(&fx, LOG_REL), "# 로그\n\n## [2026-12-01] fix | T-0002 — 손으로 쓴 옛 표기\n");
    let outcome = fx.run("T-0002", true);
    assert!(outcome.out.contains("\n  [dry-run] T-0002 스켈레톤 이미 있음 — append 건너뜀\n"), "{}", outcome.out);
    assert!(!outcome.out.contains("append 할 스켈레톤"), "{}", outcome.out);
}

// ── Ctrl+C 깃발 (D12) ───────────────────────────────────────────────────

/// 선검사 뒤·덧붙이기 전에 깃발이 서 있으면 아무것도 바꾸지 않고 130.
#[test]
fn interrupt_before_the_skeleton_changes_nothing() {
    let fx = Fx::separated();
    let before = fx.state();
    let git = RealGit::new(&fx.env).unwrap();
    let outcome = fx.run_with(&git, "T-0002", false, &|| true);
    assert_eq!(outcome.exit(), Exit::Interrupted);
    assert!(!outcome.out.contains("[1/4]"), "{}", outcome.out);
    assert!(outcome.err.contains("[중단] Ctrl+C — T-0002 완료 기록을 멈췄다 (아무것도 바꾸지 않았다)."), "{}", outcome.err);
    assert_eq!(fx.state(), before);
}

/// 덧붙이기 뒤·board 완료 전에 깃발이 서면 머리 기록만 남고 board 는 그대로다(다시 실행이 board 완료부터 잇는다).
#[test]
fn interrupt_before_board_complete_keeps_only_the_skeleton() {
    let fx = Fx::separated();
    let git = RealGit::new(&fx.env).unwrap();
    let seen = std::cell::Cell::new(0);
    let flag = || {
        seen.set(seen.get() + 1);
        seen.get() > 1
    };
    let outcome = fx.run_with(&git, "T-0002", false, &flag);
    assert_eq!(outcome.exit(), Exit::Interrupted);
    assert!(outcome.out.contains("[1/4]") && !outcome.out.contains("[2/4]"), "{}", outcome.out);
    assert!(fx.log().contains("| [[T-0002]] —"));
    assert!(fx.home.find("T-0002", "claimed").is_some());
    let again = fx.run("T-0002", false);
    assert_eq!(again.exit(), Exit::Success);
    assert!(again.out.contains("  T-0002 스켈레톤 이미 있음 — append 건너뜀"), "{}", again.out);
}

/// 깃발이 선 뒤 단계가 실패해도(board 거절) 종료는 130 이고 실패 글은 남는다.
#[test]
fn interrupt_after_a_failed_step_still_ends_130() {
    let fx = Fx::separated();
    fx.cluster(&["T-0002", "T-0004"], "open", Some(INTEGRATION), CLUSTER_BRANCH);
    fx.commit_board("open");
    let git = RealGit::new(&fx.env).unwrap();
    // 깃발 읽기는 덧붙이기 전, board 완료 전, 끝(실패 뒤) 차례다 — 세 번째에만 선다.
    let seen = std::cell::Cell::new(0);
    let flag = || {
        seen.set(seen.get() + 1);
        seen.get() > 2
    };
    let outcome = fx.run_with(&git, "T-0002", false, &flag);
    assert!(outcome.out.contains("cannot complete T-0002"), "{}", outcome.out);
    assert_eq!(outcome.exit(), Exit::Interrupted);
    let observation = Probe::new(&fx.env, vec![Rule::new(&["status", "--porcelain", "-z", "--untracked-files=all"], 128)]);
    let outcome = fx.run_with(&observation, "T-0002", false, &|| true);
    assert_eq!(outcome.exit(), Exit::Interrupted);
    assert!(outcome.err.contains("[중단] 관측 실패 — 작업 트리 상태를 관측하지 못했다"), "{}", outcome.err);
}

// ── D3 · `.git` 없는 대여 슬롯 (D11) ─────────────────────────────────────

/// D3 — board 완료가 엔진 오류로 끝나면 받아 둔 출력을 낸 뒤 그 오류를 그대로 올린다(done 폴더에 쓸 수 없게 해 이동을 실패시킨다).
#[cfg(unix)]
#[test]
fn board_complete_engine_error_is_raised_after_its_output() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fx::separated();
    let done = fx.home.tickets().join("done");
    std::fs::set_permissions(&done, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(done.join("probe"), "x").is_ok() {
        return; // 권한을 무시하는 실행자(root)에서는 재현되지 않는다.
    }
    let outcome = fx.run("T-0002", false);
    std::fs::set_permissions(&done, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(outcome.out.contains("\n[2/4] board.py complete...\n"), "{}", outcome.out);
    assert!(!outcome.out.contains("✓ board:"), "{}", outcome.out);
    assert!(!outcome.engine().kind.is_empty());
    assert!(!outcome.err.contains("board.py complete 실패"), "{}", outcome.err);
    assert!(fx.log().contains("| [[T-0002]] —"), "머리 기록은 남는다");
}

/// D11·AT-006 — 코드 트리가 `.git` 없는 대여 슬롯이면 git 을 한 번도 부르지 않고 엔진 오류다. 홈·board·log 는 그대로다.
#[test]
fn slot_without_git_code_tree_is_refused_with_no_git_call() {
    let fx = Fx::separated();
    let marker = fx.code.join(".git");
    let saved = fx.root().join("slot-git-moved");
    std::fs::rename(&marker, &saved).unwrap();
    let before = fx.state();
    let error = CodeTree::checked(fx.code.clone()).unwrap_err();
    let pm_core::exit::PmError::Engine(error) = error else { panic!("엔진 오류여야 한다") };
    assert_eq!(error.kind, "RuntimeError");
    assert!(error.detail.contains("`.git` 이 없다") && error.detail.contains("'work/code_1'"), "{}", error.detail);
    assert_eq!(fx.state(), before);
    let inner = fx.code.join("sub");
    std::fs::create_dir_all(&inner).unwrap();
    assert!(CodeTree::checked(inner).is_err(), "슬롯 아래 폴더도 같은 판정");
    std::fs::rename(&saved, &marker).unwrap();
    assert!(CodeTree::checked(fx.code.clone()).is_ok());
}

/// D11 — touches 좌표가 `.git` 없는 다른 대여 슬롯을 가리키면 domain 알림 계산이 그 슬롯에서 git 을 부르기 전에 엔진 오류로 멈춘다
/// (임베디드 구성, 첫 부작용 앞).
#[test]
fn slot_without_git_in_touches_stops_before_any_git_in_that_slot() {
    let fx = Fx::embedded();
    let other = fx.root().join("work").join("code_2");
    write(&other.join("a.py"), "a\n");
    fx.home.add_lease("work/code_2", "code", TASK, Some("leased"), Some("work"));
    fx.ticket("T-0001", "claimed", "[src/a.py]", "", true);
    let git = Probe::new(&fx.env, Vec::new());
    let (result, _out, _err) = fx.with_record(&git, &|| false, |_record| {
        let clock = Fixed;
        let out = common::null_out();
        let ctx = pm_infra::ctx::Ctx { home: fx.home.engine_home(), cwd: fx.root(), env: &fx.env, git: &git, out: &out, clock: &clock };
        let path = fx.home.find("T-0001", "claimed").unwrap();
        std::fs::write(&path, std::fs::read_to_string(&path).unwrap().replace("touches: [src/a.py]", "touches: [work/code_2/a.py]")).unwrap();
        pm_infra::finish_context::affected_domain_titles(&ctx, "T-0001")
    });
    let error = result.unwrap_err();
    assert_eq!(error.kind, "RuntimeError");
    assert!(error.detail.contains("`.git` 이 없다"), "{}", error.detail);
    assert_eq!(git.calls_under(&other), 0, "{:?}", git.calls.borrow());
}

// ── domain 알림 ─────────────────────────────────────────────────────────

fn domain_page(fx: &Fx, name: &str, frontmatter: &str) {
    write(&fx.root().join(".project_manager").join("wiki").join("domain").join(name), &format!("---\n{frontmatter}---\n\n본문\n"));
}

/// `soft_step_prints_affected_pages_and_does_not_block`.
#[test]
fn soft_step_prints_affected_pages_and_does_not_block() {
    let fx = embedded_with("[src/a.py]");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    domain_page(&fx, "core.md", "title: 코어\ntype: concept\ncovers: [src/**]\nupdated: '2099-01-01'\n");
    domain_page(&fx, "other.md", "title: 다른\ntype: concept\ncovers: [docs/**]\n");
    let outcome = fx.run("T-0001", false);
    assert_eq!(outcome.exit(), Exit::Success, "{}", outcome.err);
    assert!(outcome.out.contains("\n[domain] 영향받는 domain 페이지 (soft):\n  📝 이 ticket 이 건드린 영역 domain 페이지: [코어] — 갱신 확인(soft)\n"), "{}", outcome.out);
}

/// `soft_step_no_affected_pages_prints_none_and_completes`.
#[test]
fn soft_step_no_affected_pages_prints_none_and_completes() {
    let fx = embedded_with("[src/a.py]");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    domain_page(&fx, "other.md", "title: 다른\ntype: concept\ncovers: [docs/**]\n");
    let outcome = fx.run("T-0001", false);
    assert_eq!(outcome.exit(), Exit::Success);
    assert!(outcome.out.contains("\n[domain] 영향받는 domain 페이지 (soft):\n  (영향 domain 페이지 없음)\n"), "{}", outcome.out);
}

/// `soft_step_domain_absent_prints_no_affected_pages`.
#[test]
fn soft_step_domain_absent_prints_no_affected_pages() {
    let fx = embedded_with("[src/a.py]");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    assert!(!root_rel(&fx, ".project_manager/wiki/domain").exists());
    let outcome = fx.run("T-0001", false);
    assert!(outcome.out.contains("  (영향 domain 페이지 없음)\n"), "{}", outcome.out);
}

/// `soft_step_marks_stale_affected_page_with_warning` — covers 코드가 `updated` 뒤에 커밋된 페이지는 앞에 `⚠` 를 단다.
#[test]
fn soft_step_marks_stale_affected_page_with_warning() {
    let fx = embedded_with("[src/a.py]");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    domain_page(&fx, "core.md", "title: 코어\ntype: concept\ncovers: [src/**]\nupdated: '2000-01-01'\n");
    domain_page(&fx, "fresh.md", "title: 새것\ntype: concept\ncovers: [src/a.py]\nupdated: '2099-01-01'\n");
    let outcome = fx.run("T-0001", true);
    assert!(outcome.out.contains("  📝 이 ticket 이 건드린 영역 domain 페이지: [⚠ 코어, 새것] — 갱신 확인(soft)\n"), "{}", outcome.out);
}

/// `soft_step_runs_in_dry_run_too`.
#[test]
fn soft_step_runs_in_dry_run_too() {
    let fx = embedded_with("[src/a.py]");
    domain_page(&fx, "core.md", "title: 코어\ntype: concept\ncovers: [src/**]\nupdated: '2099-01-01'\n");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    let outcome = fx.run("T-0001", true);
    assert!(outcome.out.contains("[코어] — 갱신 확인(soft)"), "{}", outcome.out);
}

/// D5·`soft_step_exception_propagates_before_completion` 바꿔 옮김 — 알림 계산 실패는 log·board·stage 앞에서 엔진 오류다.
#[test]
fn soft_step_exception_propagates_before_completion() {
    let fx = embedded_with("[src/a.py]");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    domain_page(&fx, "broken.md", "title: [unclosed\n");
    let before = fx.state();
    let outcome = fx.run("T-0001", false);
    assert!(!outcome.engine().kind.is_empty());
    assert!(!outcome.out.contains("[1/4]"), "{}", outcome.out);
    assert_eq!(fx.state(), before);
}

// ── 임베디드 구성의 stage (test_git_scope_mutation.py) ────────────────────

const DONE_TICKET: &str = ".project_manager/wiki/tickets/done/T-0001-x.md";

#[test]
fn finish_stages_only_declared_paths() {
    let fx = embedded_with("[src/a.py]");
    dirty_the_tree(&fx);
    assert_eq!(fx.run("T-0001", false).exit(), Exit::Success);
    assert_eq!(fx.staged(fx.root()), s(&[LOG_REL, DONE_TICKET, TOUCHED]));
    assert!(fx.status(fx.root()).contains(&format!("?? {OTHERS_UNTRACKED}")));
}

#[test]
fn finish_expands_declared_directory_into_files() {
    let fx = embedded_with("[src]");
    dirty_the_tree(&fx);
    let outcome = fx.run("T-0001", false);
    assert_eq!(outcome.exit(), Exit::Success);
    assert!(fx.staged(fx.root()).contains(&TOUCHED.to_string()) && !fx.staged(fx.root()).contains(&OTHERS_WIP.to_string()));
    assert!(outcome.out.contains(&format!("      {TOUCHED}\n")) && !outcome.out.contains("      src\n"), "{}", outcome.out);
}

#[test]
fn finish_expands_brand_new_untracked_directory_touches() {
    let fx = embedded_with("[newpkg, src/a.py]");
    dirty_the_tree(&fx);
    write(&fx.root().join("newpkg").join("mine.py"), "m = 1\n");
    write(&fx.root().join("newpkg").join("sub").join("deep.py"), "d = 1\n");
    let outcome = fx.run("T-0001", false);
    assert_eq!(outcome.exit(), Exit::Success, "{}", outcome.err);
    let staged = fx.staged(fx.root());
    assert!(staged.contains(&"newpkg/mine.py".to_string()) && staged.contains(&"newpkg/sub/deep.py".to_string()), "{staged:?}");
    for outside in [OTHERS_WIP, OTHERS_ADR, OTHERS_DOMAIN, OTHERS_UNTRACKED] {
        assert!(!staged.contains(&outside.to_string()), "{outside}");
    }
    assert!(outcome.out.contains("      newpkg/mine.py\n") && outcome.out.contains("      newpkg/sub/deep.py\n") && !outcome.out.contains("      newpkg\n"));
}

#[test]
fn finish_lists_every_file_inside_declared_new_directory() {
    let fx = embedded_with("[newpkg]");
    write(&fx.root().join("newpkg").join("mine.py"), "m = 1\n");
    write(&fx.root().join("newpkg").join("남의-미완성.py"), "other = 1\n");
    let outcome = fx.run("T-0001", false);
    assert_eq!(outcome.exit(), Exit::Success, "{}", outcome.err);
    let staged = fx.staged(fx.root());
    assert!(staged.contains(&"newpkg/남의-미완성.py".to_string()) && staged.contains(&"newpkg/mine.py".to_string()), "{staged:?}");
    assert!(outcome.out.contains("      newpkg/mine.py\n") && outcome.out.contains("      newpkg/남의-미완성.py\n"), "{}", outcome.out);
}

#[test]
fn finish_does_not_misreport_own_non_ascii_paths() {
    let korean = "src/한글-모듈.py";
    let spaced = "src/공백 있는 파일.md";
    let fx = embedded_with(&format!("['{korean}', '{spaced}']"));
    write(&root_rel(&fx, korean), "k = 1\n");
    write(&root_rel(&fx, spaced), "s\n");
    let outcome = fx.run("T-0001", false);
    assert_eq!(outcome.exit(), Exit::Success, "{}", outcome.err);
    let staged = fx.staged(fx.root());
    assert!(staged.contains(&korean.to_string()) && staged.contains(&spaced.to_string()));
    assert!(!outcome.out.contains("스코프 밖 staged") && !outcome.out.contains("\\3"), "{}", outcome.out);
    assert!(outcome.out.contains("스코프 밖 남은 변경 없음"), "{}", outcome.out);
}

#[test]
fn finish_reports_preexisting_staged_out_of_scope() {
    let fx = embedded_with("[src/a.py]");
    dirty_the_tree(&fx);
    fx.git(fx.root(), &["add", "--", OTHERS_WIP]);
    let outcome = fx.run("T-0001", false);
    assert_eq!(outcome.exit(), Exit::Success);
    assert!(outcome.out.contains("스코프 밖 staged") && outcome.out.contains("roadmap.md") && outcome.out.contains("git restore --staged"), "{}", outcome.out);
    assert!(!outcome.out.contains("남은 변경 없음"), "{}", outcome.out);
}

#[test]
fn finish_stages_ticket_move_in_legacy_layout() {
    let fx = embedded_with("[src/a.py]");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    assert_eq!(fx.run("T-0001", false).exit(), Exit::Success);
    let old_path = ".project_manager/wiki/tickets/claimed/T-0001-x.md";
    assert!(fx.staged(fx.root()).contains(&DONE_TICKET.to_string()));
    let plan = plans(&fx, "T-0001").remove(0);
    assert!(plan.scope.pathspec.contains(&old_path.to_string()), "{:?}", plan.scope);
    assert_eq!(commit_pathspec(&fx, fx.root(), &plan.scope.pathspec).code, 0);
    assert!(!head_paths(&fx, fx.root()).contains(&old_path.to_string()));
    assert!(!fx.staged(fx.root()).contains(&old_path.to_string()));
}

#[test]
fn finish_skips_submodule_ticket_paths_in_split_layout() {
    let fx = Fx::embedded_board();
    fx.ticket("T-0001", "claimed", "[src/a.py, .project_manager/board/tickets/done/T-0001-x.md]", "", true);
    fx.commit_board("touches");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    let outcome = fx.run("T-0001", false);
    assert_eq!(outcome.exit(), Exit::Success, "{}\n{}", outcome.out, outcome.err);
    let staged = fx.staged(fx.root());
    assert!(staged.contains(&TOUCHED.to_string()) && staged.contains(&LOG_REL.to_string()), "{staged:?}");
    assert!(!staged.iter().any(|path| path.starts_with(".project_manager/board")), "{staged:?}");
}

#[test]
fn finish_survives_touches_absent_from_this_repo() {
    let fx = embedded_with("[src/a.py, tests/, no/such/path.py]");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    assert_eq!(fx.run("T-0001", false).exit(), Exit::Success);
    assert!(fx.staged(fx.root()).contains(&TOUCHED.to_string()));
}

#[test]
fn finish_survives_gitignored_touches() {
    let fx = embedded_with("[src/a.py, .project_manager/local.conf]");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    let outcome = fx.run("T-0001", false);
    assert_eq!(outcome.exit(), Exit::Success, "{}", outcome.err);
    let staged = fx.staged(fx.root());
    assert!(staged.contains(&TOUCHED.to_string()) && !staged.contains(&".project_manager/local.conf".to_string()));
    assert!(outcome.out.contains("[4/4] PM 이 손으로 할 남은 일"));
}

/// `finish_blocks_when_scope_judge_unavailable` 바꿔 옮김 — stage 판정기의 git 이 0·1 밖으로 끝나면 엔진 오류로 멈추고 board·log·
/// index 를 건드리지 않는다.
#[test]
fn finish_blocks_when_scope_judge_unavailable() {
    let fx = embedded_with("[src/a.py]");
    dirty_the_tree(&fx);
    let probe = Probe::new(&fx.env, vec![Rule::new(&["check-ignore"], 2)]);
    let before = fx.state();
    let outcome = fx.run_with(&probe, "T-0001", false, &|| false);
    assert_eq!(outcome.engine().kind, "CalledProcessError");
    assert_eq!(fx.state(), before);
}

#[test]
fn finish_blocks_on_a_single_unstaged_residual() {
    let fx = embedded_with("[src/a.py]");
    write(&fx.root().join("others.py"), "o = 1\n");
    let block = assert_blocked(&fx, "T-0001", false);
    assert!(block.contains("others.py"), "{block}");
}

#[test]
fn finish_blocks_on_a_tracked_unstaged_residual() {
    let fx = embedded_with("[src/a.py]");
    write(&fx.root().join("others.py"), "o = 1\n");
    fx.commit_all(&fx.root().to_path_buf(), "others");
    write(&fx.root().join("others.py"), "o = 2\n");
    assert!(assert_blocked(&fx, "T-0001", false).contains(" M others.py"));
}

#[test]
fn finish_rejects_staged_only_scope_escape() {
    let fx = embedded_with("[src/a.py]");
    write(&fx.root().join("others.py"), "o = 1\n");
    fx.git(fx.root(), &["add", "--", "others.py"]);
    assert!(assert_blocked(&fx, "T-0001", false).contains("A  others.py"));
    assert!(fx.staged(fx.root()).contains(&"others.py".to_string()));
}

#[test]
fn finish_completes_when_residual_is_zero() {
    let fx = embedded_with("[src/a.py]");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    assert_eq!(fx.run("T-0001", false).exit(), Exit::Success);
    assert!(fx.home.find("T-0001", "done").is_some());
    assert!(fx.staged(fx.root()).contains(&TOUCHED.to_string()));
}

#[test]
fn finish_excludes_pm_home_root_dirty_from_the_block() {
    let fx = embedded_with("[src/a.py]");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    write(&root_rel(&fx, OTHERS_WIP), "# roadmap — 남이 편집 중\n");
    let outcome = fx.run("T-0001", false);
    assert_eq!(outcome.exit(), Exit::Success);
    assert!(outcome.out.contains("남은 미스테이지 변경") && outcome.out.contains("roadmap.md"), "{}", outcome.out);
}

#[test]
fn finish_reports_residual_dirty_loud() {
    let fx = embedded_with("[src/a.py]");
    dirty_the_tree(&fx);
    let outcome = fx.run("T-0001", false);
    assert_eq!(outcome.exit(), Exit::Success);
    for name in ["roadmap.md", "other-spike.md", "0002-other-draft.md", "other-page.md"] {
        assert!(outcome.out.contains(name), "{name}\n{}", outcome.out);
    }
    assert!(outcome.out.contains("[완료] T-0001 기록 완료. ⚠ 남은 미스테이지 변경 4건 · 스코프 밖 staged 0건 — 위 [3/4] 목록 확인."), "{}", outcome.out);
}

#[test]
fn finish_reports_clean_when_nothing_left() {
    let fx = embedded_with("[src/a.py]");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    let outcome = fx.run("T-0001", false);
    assert!(outcome.out.contains("  ✓ 스코프 밖 남은 변경 없음 (staged·미스테이지 모두)\n") && !outcome.out.contains("⚠ 남은 미스테이지 변경"), "{}", outcome.out);
}

#[test]
fn finish_dry_run_stages_nothing() {
    let fx = embedded_with("[src/a.py]");
    dirty_the_tree(&fx);
    let before = fx.state();
    let outcome = fx.run("T-0001", true);
    assert_eq!(fx.state(), before);
    assert!(outcome.out.contains("  [dry-run] git add -A -- "), "{}", outcome.out);
}

#[test]
fn finish_stages_deletion_of_declared_directory() {
    let fx = embedded_with("[src/pkg]");
    write(&fx.root().join("src").join("pkg").join("old.py"), "old\n");
    write(&fx.root().join("src").join("pkg").join("old2.py"), "old2\n");
    fx.commit_all(&fx.root().to_path_buf(), "seed pkg");
    std::fs::remove_dir_all(fx.root().join("src").join("pkg")).unwrap();
    write(&root_rel(&fx, OTHERS_WIP), "# 남의 편집\n");
    let outcome = fx.run("T-0001", false);
    assert_eq!(outcome.exit(), Exit::Success, "{}", outcome.err);
    assert!(outcome.out.contains("  선언 삭제 3개 — stage 하지 않고 커밋이 경로로 기록한다:\n      src/pkg/old.py\n      src/pkg/old2.py\n"), "{}", outcome.out);
    let plan = plans(&fx, "T-0001").remove(0);
    for deleted in ["src/pkg/old.py", "src/pkg/old2.py"] {
        assert!(plan.scope.pathspec.contains(&deleted.to_string()), "{:?}", plan.scope);
    }
    assert_eq!(commit_pathspec(&fx, fx.root(), &plan.scope.pathspec).code, 0);
    assert!(!head_paths(&fx, fx.root()).iter().any(|path| path.starts_with("src/pkg/")));
    assert!(fx.status(fx.root()).contains(&format!(" M {OTHERS_WIP}")));
}

#[test]
fn finish_commits_git_rm_staged_deletion_of_declared_paths() {
    let fx = embedded_with("[src/pkg, src/gone.py, src/a.py]");
    write(&fx.root().join("src").join("pkg").join("old.py"), "old\n");
    write(&fx.root().join("src").join("gone.py"), "gone\n");
    fx.commit_all(&fx.root().to_path_buf(), "seed");
    fx.git(fx.root(), &["rm", "-q", "-r", "src/pkg"]);
    fx.git(fx.root(), &["rm", "-q", "src/gone.py"]);
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    let outcome = fx.run("T-0001", false);
    assert_eq!(outcome.exit(), Exit::Success, "{}", outcome.err);
    // 선언 삭제는 git rm 한 둘과 board 완료가 옮긴 티켓의 옛 경로다(Python 시험은 board 완료를 대역으로 두어 둘).
    assert!(!outcome.out.contains("스코프 밖 staged"), "{}", outcome.out);
    assert!(outcome.out.contains("  선언 삭제 3개 — stage 하지 않고 커밋이 경로로 기록한다:\n      .project_manager/wiki/tickets/claimed/T-0001-x.md\n      src/gone.py\n      src/pkg/old.py\n"), "{}", outcome.out);
    let plan = plans(&fx, "T-0001").remove(0);
    assert_eq!(commit_pathspec(&fx, fx.root(), &plan.scope.pathspec).code, 0);
    assert!(!head_paths(&fx, fx.root()).iter().any(|path| path == "src/gone.py" || path == "src/pkg/old.py"));
}

#[test]
fn finish_commits_git_mv_rename_inside_declared_directory() {
    let fx = embedded_with("[src/pkg]");
    write(&fx.root().join("src").join("pkg").join("old.py"), "same = 1\nbody = 2\nmore = 3\n");
    fx.commit_all(&fx.root().to_path_buf(), "seed");
    fx.git(fx.root(), &["mv", "src/pkg/old.py", "src/pkg/new.py"]);
    assert_eq!(fx.run("T-0001", false).exit(), Exit::Success);
    let plan = plans(&fx, "T-0001").remove(0);
    assert!(plan.scope.pathspec.contains(&"src/pkg/old.py".to_string()) && plan.scope.pathspec.contains(&"src/pkg/new.py".to_string()), "{:?}", plan.scope);
    assert_eq!(commit_pathspec(&fx, fx.root(), &plan.scope.pathspec).code, 0);
    let head = head_paths(&fx, fx.root());
    assert!(head.contains(&"src/pkg/new.py".to_string()) && !head.contains(&"src/pkg/old.py".to_string()));
}

// ── 그 밖 ───────────────────────────────────────────────────────────────

/// `run_does_not_touch_status_md`.
#[test]
fn run_does_not_touch_status_md() {
    let fx = embedded_with("[src/a.py]");
    write(&root_rel(&fx, TOUCHED), "x = 2\n");
    let status = root_rel(&fx, ".project_manager/wiki/status.md");
    let before = std::fs::read(&status).unwrap();
    assert_eq!(fx.run("T-0001", false).exit(), Exit::Success);
    assert_eq!(std::fs::read(&status).unwrap(), before);
}

/// `single_ticket_completion_never_deletes_a_branch` — 완료 기록은 어느 저장소의 브랜치도 지우거나 옮기지 않는다.
#[test]
fn single_ticket_completion_never_deletes_a_branch() {
    let fx = Fx::separated();
    let branches = |repo: &Path| fx.git(repo, &["branch", "--list", "-v", "--no-abbrev"]);
    let (slot, home) = (branches(&fx.code), branches(fx.root()));
    assert_eq!(fx.run("T-0002", false).exit(), Exit::Success);
    assert_eq!((branches(&fx.code), branches(fx.root())), (slot, home));
}

/// `completion_has_no_change_size_cap` 바꿔 옮김(동작만) — 큰 변경도 크기 때문에 막지 않는다.
#[test]
fn completion_has_no_change_size_cap() {
    let fx = Fx::separated();
    let body: String = (0..3000).map(|n| format!("line_{n} = {n}\n")).collect();
    write(&fx.code.join("x.py"), &body);
    assert_eq!(fx.run("T-0002", false).exit(), Exit::Success);
}

/// 빈 기준선(F15)·`residual_check_reads_an_unborn_baseline_as_empty` — 커밋 0 트리의 뼈대는 막지 않고 경고 한 줄로 알린다.
#[test]
fn residual_check_reads_an_unborn_baseline_as_empty() {
    let fx = Fx::unborn();
    let (blocks, err) = fx.preflight("T-0001");
    assert_eq!(blocks.unwrap(), Vec::<String>::new());
    assert!(err.contains("  ⚠ T-0001 기준선 없음(커밋 0) — 선언 스코프 밖 ") && err.contains("`git add -A` 로 따로 커밋하라."), "{err}");
}

/// `unborn_baseline_requires_head_on_the_declared_branch` — 커밋 0 이어도 HEAD 가 선언 브랜치가 아니면, 커밋이 있는데 선언 브랜치가
/// 없으면 관측 실패다.
#[test]
fn unborn_baseline_requires_head_on_the_declared_branch() {
    let fx = Fx::unborn();
    fx.cluster(&["T-0001"], "closing", Some("other"), CLUSTER_BRANCH);
    let git = RealGit::new(&fx.env).unwrap();
    assert!(assert_observation(&fx, &git, "T-0001").contains("other 가 이 코드 트리에 없다"));
    let fx = Fx::embedded();
    fx.cluster(&["T-0001"], "closing", Some("task/absent"), CLUSTER_BRANCH);
    let git = RealGit::new(&fx.env).unwrap();
    assert!(assert_observation(&fx, &git, "T-0001").contains("task/absent 가 이 코드 트리에 없다"));
}

/// `declared_new_home_file_without_code_tree_passes` — 임베디드 구성에서 홈에 새로 쓴 선언 파일은 그대로 통과한다.
#[test]
fn declared_new_home_file_without_code_tree_passes() {
    let fx = embedded_with("[notes/new-home-file.md]");
    write(&fx.root().join("notes").join("new-home-file.md"), "note\n");
    assert_eq!(fx.preflight("T-0001").0.unwrap(), Vec::<String>::new());
}

/// 다시 실행에서 남은 변경 건수가 멤버를 지나며 쌓이지 않는다(R4-13 넘김: `run` 이 시작할 때 0 으로 둔다).
#[test]
fn dirty_summary_restarts_for_each_run() {
    let fx = embedded_with("[src/a.py]");
    dirty_the_tree(&fx);
    let git = RealGit::new(&fx.env).unwrap();
    let ((first, second), out, _err) = fx.with_record(&git, &|| false, |record| (record.run("T-0001", false), record.run("T-0001", false)));
    assert!(matches!(first, Ok(Exit::Success)));
    assert!(matches!(second, Ok(Exit::Rejected)));
    assert_eq!(out.matches("⚠ 남은 미스테이지 변경 4건 · 스코프 밖 staged 0건").count(), 1, "{out}");
    assert!(!matches!(second, Err(FinishError::Observation(_))));
}
