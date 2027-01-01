//! 릴리즈의 git — 통합 슬롯 고르기, 릴리즈 커밋 만들기와 올리기, 태그, 보호 브랜치, 올려도 되는 근거, 사용자의 확인 기록 (ADR-0117).
//!
//! 진행을 적는 파일은 없다. 어디까지 됐는지는 부를 때마다 git, 원격, 기록에서 읽는다. 원격에 하는 일은 fetch, ls-remote, push 셋이다. 원격의 태그와 보호
//! 브랜치를 바꾸는 함수(`push_tag`, `push_branch`)는 사용자의 확인을 본 뒤에만 부른다.

use crate::areas_store::{repo_base, repo_ci, repo_protected, registered_repo_names};
use crate::ci_watch::ci_state;
use crate::ctx::Ctx;
use crate::cluster_store::CodeTrees;
use crate::finish_git::git_in_progress;
use crate::fs::{force_rmtree, is_absent, is_dir, is_file, read_bytes, read_text, write_atomic_shared, FsError};
use crate::git::CLONE_GIT_TIMEOUT;
use crate::board_git::Net;
use crate::paths::{bare_repo_path, display, release_copy_dir, slot_path};
use crate::pool_store::Records;
use crate::record_push::{git_path, Git};
use crate::regression::{commit_subject, judged, subject, NoSubject};
use crate::release::{live_state, qa_round_of};
use crate::session_board::{records_of, TicketFacts};
use crate::session_commit::{slot_changes, Content};
use crate::test_copy::prepare_at;
use crate::ticket_store::all_clusters_strict;
use pm_core::board_git_rules::refusal_lines;
use pm_core::exit::{EngineError, PmError};
use pm_core::git_policy::GRANT_DIR_NAME;
use pm_core::home::Home;
use pm_core::markdown_text::section_text;
use pm_core::regression_rules::short;
use pm_core::release_flow_rules::{
    protected_targets, release_title, titled_commit, version_problem, CiState, Confirmation, Evidence, ReleaseTicket, Stop, RELEASE_TITLE_HEAD,
};
use pm_core::review_state::{review_engine_error, review_residual};
use pm_core::session_rules::SessionRole;
use pm_core::sha256::sha256_hex;
use pm_core::worktree_records::{slot_number_key, Lease, LEASE_STATE_LEASED};
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

const REMOTE: &str = "origin";
const TRACKING: &str = "refs/remotes/origin/";
/// 폴더를 정하지 못한 명령의 자리표시.
const ANY_FOLDER: &str = "<작업 폴더>";
/// 한 줄에 보이는 파일 이름의 수.
const SHOWN_FILES: usize = 5;
const UNCHECKED_HEADING: &str = "## 확인하지 못한 것";
/// 사본의 git 폴더에 두는 임시 index.
const INDEX_NAME: &str = "pm-release-index";

/// 릴리즈하는 자리. `slot` 이 빈 글이면 작업 폴더 없이 공용 저장소의 커밋을 본다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub repo: String,
    pub task: String,
    pub slot: String,
    pub tree: PathBuf,
    /// 통합 브랜치.
    pub branch: String,
    /// 올릴 보호 브랜치.
    pub targets: Vec<String>,
}

impl Site {
    fn git<'a>(&'a self, ctx: &Ctx<'a>) -> Git<'a> {
        Git { runner: ctx.git, root: &self.tree }
    }

    /// 그 브랜치가 원격에서 이 커밋을 담고 있는가.
    pub fn holds(&self, ctx: &Ctx, branch: &str, commit: &str) -> Result<bool, PmError> {
        self.git(ctx).contains(&tracking(branch), commit)
    }

    /// 적은 글(번호의 앞부분)이 가리키는 커밋.
    pub fn commit(&self, ctx: &Ctx, given: &str) -> Result<Option<String>, PmError> {
        self.git(ctx).rev(&format!("{given}^{{commit}}"))
    }

    pub fn head(&self, ctx: &Ctx) -> Result<String, PmError> {
        self.git(ctx).text(None, &["rev-parse", "HEAD"])
    }
}

fn tracking(branch: &str) -> String {
    format!("{TRACKING}{branch}")
}

fn listed(names: &[String]) -> String {
    let more = names.len().saturating_sub(SHOWN_FILES);
    let shown = names[..names.len() - more].join(", ");
    if more == 0 { shown } else { format!("{shown} 외 {more}개") }
}

// ── 저장소와 자리 ─────────────────────────────────────────────────────────

/// 릴리즈할 수 있는 등록 저장소. 공용 저장소가 있는 것이다.
pub fn release_repos(home: &Home) -> Result<Vec<String>, PmError> {
    let mut found = Vec::new();
    for repo in registered_repo_names(home)? {
        if is_dir(&bare_repo_path(home, &repo)).map_err(EngineError::from)? {
            found.push(repo);
        }
    }
    Ok(found)
}

/// 내는 저장소. `given`, 없으면 하나뿐인 것이다. `line` 은 저장소의 이름으로 다시 부를 명령을 만든다.
pub fn release_repo(home: &Home, given: Option<&str>, line: &dyn Fn(&str) -> String) -> Result<Result<String, Stop>, PmError> {
    let repos = release_repos(home)?;
    let next: Vec<String> = repos.iter().map(|repo| format!("`{}`", line(repo))).collect();
    let why = match (given, repos.as_slice()) {
        (Some(given), _) if repos.iter().any(|repo| repo == given) => return Ok(Ok(given.to_string())),
        (None, [only]) => return Ok(Ok(only.clone())),
        (_, []) => return Ok(Err(Stop::new("이 홈에 코드 저장소가 없다", &["`pm config repo add <이름> --git <주소>`"]))),
        (Some(given), _) => format!("등록하지 않은 저장소다: {given}. 있는 저장소는 {}", repos.join(", ")),
        (None, _) => format!("저장소를 정하지 않았다. 있는 저장소는 {}", repos.join(", ")),
    };
    Ok(Err(Stop { why, next }))
}

/// 통합 슬롯을 고르는 기준.
#[derive(Clone, Copy, Debug)]
pub enum Want<'a> {
    /// 그 판의 릴리즈 커밋을 든 통합 슬롯. 든 것이 없으면 `slot` 으로 고른 것이나 하나뿐인 통합 슬롯.
    Release(&'a str),
    /// 그 커밋이 `HEAD` 에 든 통합 슬롯. 여럿이면 `HEAD` 가 그 커밋인 것, 그다음 번호가 작은 것. 슬롯이 없으면 원격이나 공용 저장소의 통합 브랜치에서
    /// 찾고, 그때 `slot` 은 빈 글이다.
    Commit(&'a str),
}

/// 통합 브랜치의 이름들. 저장소의 `base` 칸과 묶음 기록의 `base_branch` 다.
pub(crate) fn integration_branches(ctx: &Ctx, repo: &str) -> Result<Vec<String>, PmError> {
    let mut names: Vec<String> = repo_base(&ctx.home, repo)?.into_iter().collect();
    let clusters = all_clusters_strict(&ctx.home, ctx.out)?.map_err(|problem| PmError::Reject(format!("멈춤: {problem}")))?;
    for base in clusters.iter().filter_map(|record| record.get("base_branch").and_then(Value::as_str)).map(str::trim) {
        if !base.is_empty() && !names.iter().any(|name| name == base) {
            names.push(base.to_string());
        }
    }
    Ok(names)
}

fn site(ctx: &Ctx, repo: &str, task: &str, slot: &str, tree: &Path, branch: &str) -> Result<Site, PmError> {
    let git = Git { runner: ctx.git, root: tree };
    let listed = repo_protected(&ctx.home, repo)?;
    let mut there = Vec::new();
    for name in &listed {
        if git.rev(&tracking(name))?.is_some() {
            there.push(name.as_str());
        }
    }
    let targets = protected_targets(&listed, &|name| there.contains(&name), branch);
    Ok(Site { repo: repo.into(), task: task.into(), slot: slot.into(), tree: tree.to_path_buf(), branch: branch.into(), targets })
}

/// 이 저장소의 통합 슬롯들. `task` 가 None 이면 모든 task 의 것이다. 통합 브랜치를 든 대여 슬롯이다. 하나도 없으면, 통합 브랜치가 곧 보호 브랜치일 때
/// 브랜치 없이 그 끝(이나 그 앞, 그 뒤의 릴리즈 커밋)에 있고 맡긴 일이 없는 슬롯이다. 그 저장소에서는 보호 브랜치를 든 슬롯을 만들지 않는다.
pub(crate) fn integration_sites(ctx: &Ctx, records: &Records, trees: &CodeTrees, task: Option<&str>, repo: &str) -> Result<Vec<Site>, PmError> {
    let branches = integration_branches(ctx, repo)?;
    let mut leases: Vec<(Option<u64>, &Lease)> = Vec::new();
    for lease in records.leases.iter().filter(|lease| lease.repo == repo && lease.state == LEASE_STATE_LEASED && task.is_none_or(|task| lease.session == task)) {
        leases.push((slot_number_key(repo, lease)?, lease));
    }
    leases.sort_by_key(|(number, _)| number.unwrap_or(u64::MAX));
    let (mut holding, mut detached) = (Vec::new(), Vec::new());
    for (_, lease) in leases {
        let tree = slot_path(&ctx.home, &lease.slot);
        if !is_dir(&tree).map_err(EngineError::from)? {
            continue;
        }
        match trees.branch(&tree).map_err(EngineError::from)? {
            Some(branch) if branches.contains(&branch) => holding.push(site(ctx, repo, &lease.session, &lease.slot, &tree, &branch)?),
            None if !records.sessions.iter().flat_map(|row| &row.work).any(|work| work.slot.as_ref() == Some(&lease.slot)) => detached.push((lease, tree)),
            _ => {}
        }
    }
    if !holding.is_empty() {
        return Ok(holding);
    }
    for (lease, tree) in detached {
        for branch in &branches {
            let found = site(ctx, repo, &lease.session, &lease.slot, &tree, branch)?;
            if found.targets.contains(branch) && on_branch_line(ctx, &found)? {
                holding.push(found);
                break;
            }
        }
    }
    Ok(holding)
}

/// 브랜치 없는 슬롯이 그 브랜치의 자리에 있는가.
fn on_branch_line(ctx: &Ctx, site: &Site) -> Result<bool, PmError> {
    let git = site.git(ctx);
    let origin = tracking(&site.branch);
    if git.rev(&origin)?.is_none() {
        return Ok(false);
    }
    if git.contains(&origin, "HEAD")? || git.contains(&format!("refs/heads/{}", site.branch), "HEAD")? {
        return Ok(true);
    }
    let subjects = git.text(None, &["log", "--format=%s", &format!("{origin}..HEAD")])?;
    Ok(subjects.lines().any(|subject| subject.starts_with(RELEASE_TITLE_HEAD)))
}

/// 제목이 꼭 그 판의 것인 가장 새 커밋.
fn release_in(git: &Git, version: &str, tips: &[&str]) -> Result<Option<String>, PmError> {
    let title = release_title(version);
    let grep = format!("--grep={title}");
    let args = [&["log", "--topo-order", "-F", &grep, "--format=%H%x00%s"][..], tips, &["--"]].concat();
    Ok(titled_commit(&git.text(None, &args)?, &title))
}

/// 통합 슬롯이 들었으나 보호 브랜치에는 없는 가장 새 릴리즈의 판. 받아 둔 값만 본다. 올릴 보호 브랜치가 없으면 알 수 없어 None 이다.
pub(crate) fn unfinished_release(ctx: &Ctx, site: &Site) -> Result<Option<String>, PmError> {
    let Some(target) = site.targets.first() else { return Ok(None) };
    let grep = format!("--grep={RELEASE_TITLE_HEAD}");
    let subjects = site.git(ctx).text(None, &["log", "--topo-order", "-F", &grep, "--format=%s", &format!("{}..HEAD", tracking(target)), "--"])?;
    let mut versions = subjects.lines().filter_map(|subject| subject.strip_prefix(RELEASE_TITLE_HEAD)).filter(|version| version_problem(version).is_none());
    Ok(versions.next().map(str::to_string))
}

/// 원격을 받는다. 닿지 못하면 까닭이다. 원격에서 지운 브랜치는 이 PC 의 기록에서도 지운다. 남기면 지운 보호 브랜치를 다시 올린다.
fn fetch(git: &Git) -> Result<Result<(), Stop>, PmError> {
    Ok(match git.net(&["fetch", "-q", "--prune", "--no-recurse-submodules", REMOTE], CLONE_GIT_TIMEOUT)? {
        Net::Done(output) if output.code == 0 => Ok(()),
        Net::Done(output) => Err(Stop::new(format!("원격을 받지 못했다. {}", refusal_lines(&output.stderr)), &[])),
        Net::TimedOut(error) => Err(Stop::new(format!("원격을 받지 못했다. {error}"), &[])),
    })
}

/// 원격을 한 번 받고 자리 하나를 고른다. `task` 가 None(터미널, 등록하지 않은 세션)이면 모든 task 의 슬롯을 본다.
pub fn find_site(ctx: &Ctx, task: Option<&str>, repo: &str, slot: Option<i64>, want: Want<'_>) -> Result<Result<Site, Stop>, PmError> {
    let shared = bare_repo_path(&ctx.home, repo);
    let git = Git { runner: ctx.git, root: &shared };
    if let Err(stop) = fetch(&git)? {
        return Ok(Err(stop));
    }
    ctx.git.forget_remembered();
    let sites = integration_sites(ctx, &records_of(ctx)?, &CodeTrees::new(&ctx.home, ctx.git), task, repo)?;
    match want {
        Want::Release(version) => release_site(ctx, task, repo, slot, version, sites),
        Want::Commit(given) => commit_site(ctx, task, repo, given, &shared, sites),
    }
}

fn release_site(ctx: &Ctx, task: Option<&str>, repo: &str, slot: Option<i64>, version: &str, sites: Vec<Site>) -> Result<Result<Site, Stop>, PmError> {
    let numbered = |number: i64| format!("work/{repo}_{number}");
    let choose = |sites: &[Site]| {
        let number = |site: &Site| site.slot.rsplit('_').next().unwrap_or_default().to_string();
        sites.iter().map(|site| format!("`pm release {version} --repo {repo} --slot {}` ({})", number(site), site.branch)).collect::<Vec<_>>()
    };
    let mut holders = Vec::new();
    for site in &sites {
        let origin = tracking(&site.branch);
        let git = site.git(ctx);
        let tips = if git.rev(&origin)?.is_some() { vec!["HEAD", origin.as_str()] } else { vec!["HEAD"] };
        if release_in(&git, version, &tips)?.is_some() {
            holders.push(site.clone());
        }
    }
    if let Some(chosen) = slot.map(numbered) {
        let Some(site) = sites.iter().find(|site| site.slot == chosen) else {
            return Ok(Err(Stop { why: format!("{chosen} 은 통합 브랜치를 든 슬롯이 아니다"), next: choose(&sites) }));
        };
        if !holders.is_empty() && !holders.contains(site) {
            let why = format!("{version} 의 릴리즈 커밋은 {} 에 있다. {chosen} 이 아니다", holders.iter().map(|site| site.slot.as_str()).collect::<Vec<_>>().join(", "));
            return Ok(Err(Stop::new(why, &[&format!("`pm release {version} --repo {repo}`")])));
        }
        return Ok(Ok(site.clone()));
    }
    let mut left = if holders.is_empty() { sites } else { holders };
    Ok(match left.len() {
        0 => {
            let names = integration_branches(ctx, repo)?;
            let names = if names.is_empty() { "없음".to_string() } else { names.join(", ") };
            let alloc = format!("`pm config alloc {repo} --task {}`", task.unwrap_or("<task>"));
            Err(Stop::new(format!("통합 브랜치를 든 슬롯이 없다. 저장소 {repo} 의 통합 브랜치는 {names}"), &[&alloc, "받은 슬롯에 통합 브랜치를 꺼낸다: `pm worktree switch <슬롯> <통합 브랜치>`. 이 PC 에 처음이면 `pm config task branch <task> <슬롯> <통합 브랜치> --from <부모>`"]))
        }
        1 => Ok(left.remove(0)),
        _ => Err(Stop { why: format!("통합 브랜치를 든 슬롯이 {}개다. 하나를 고른다", left.len()), next: choose(&left) }),
    })
}

fn commit_site(ctx: &Ctx, task: Option<&str>, repo: &str, given: &str, shared: &Path, sites: Vec<Site>) -> Result<Result<Site, Stop>, PmError> {
    let git = Git { runner: ctx.git, root: shared };
    let Some(commit) = git.rev(&format!("{given}^{{commit}}"))? else {
        return Ok(Err(Stop::new(format!("커밋 {given} 을 저장소 {repo} 에서 찾지 못했다"), &[])));
    };
    let mut found: Option<Site> = None;
    for site in sites {
        if site.head(ctx)? == commit {
            return Ok(Ok(site));
        }
        if found.is_none() && site.git(ctx).contains("HEAD", &commit)? {
            found = Some(site);
        }
    }
    if found.is_none() {
        for branch in integration_branches(ctx, repo)? {
            if git.contains(&tracking(&branch), &commit)? || git.contains(&format!("refs/heads/{branch}"), &commit)? {
                found = Some(site(ctx, repo, task.unwrap_or_default(), "", shared, &branch)?);
                break;
            }
        }
    }
    let names = integration_branches(ctx, repo)?.join(", ");
    Ok(found.ok_or_else(|| Stop::new(format!("커밋 {} 은 통합 브랜치에 든 커밋이 아니다 (통합 브랜치: {names})", short(&commit)), &[])))
}

// ── 원격의 태그와 브랜치 ──────────────────────────────────────────────────

/// 원격의 태그가 가리키는 커밋. 주석 태그면 태그가 싼 커밋이다. 이 PC 에 없는 커밋이면 받아 둔다(태그 이름은 만들지 않는다).
pub fn remote_tag(ctx: &Ctx, site: &Site, tag: &str) -> Result<Result<Option<String>, Stop>, PmError> {
    let git = site.git(ctx);
    let name = format!("refs/tags/{tag}");
    let peeled = format!("{name}^{{}}");
    let output = match git.net(&["ls-remote", REMOTE, &name, &peeled], CLONE_GIT_TIMEOUT)? {
        Net::Done(output) if output.code == 0 => output.stdout,
        Net::Done(output) => return Ok(Err(Stop::new(format!("원격의 태그를 읽지 못했다. {}", refusal_lines(&output.stderr)), &[]))),
        Net::TimedOut(error) => return Ok(Err(Stop::new(format!("원격의 태그를 읽지 못했다. {error}"), &[]))),
    };
    let of = |wanted: &str| output.lines().filter_map(|line| line.split_once('\t')).find(|(_, name)| *name == wanted).map(|(id, _)| id.to_string());
    let Some(id) = of(&peeled).or_else(|| of(&name)) else { return Ok(Ok(None)) };
    if git.run(None, &["cat-file", "-e", &id])?.code != 0 {
        match git.net(&["fetch", "-q", "--no-tags", "--no-recurse-submodules", REMOTE, &name], CLONE_GIT_TIMEOUT)? {
            Net::Done(output) if output.code == 0 => {}
            Net::Done(output) => return Ok(Err(Stop::new(format!("원격의 태그 {tag} 를 받지 못했다. {}", refusal_lines(&output.stderr)), &[]))),
            Net::TimedOut(error) => return Ok(Err(Stop::new(format!("원격의 태그 {tag} 를 받지 못했다. {error}"), &[]))),
        }
    }
    Ok(Ok(Some(id)))
}

/// 거절된 push 에서 서버가 낸 글과 거절된 ref 의 줄. 둘 다 없으면 git 의 글이다.
fn push_refusal(stderr: &str, stdout: &str) -> String {
    let remote = stderr.lines().filter_map(|line| line.strip_prefix("remote:")).map(str::trim).filter(|line| !line.is_empty());
    let refs = stdout.lines().filter(|line| line.starts_with('!'));
    let shown: Vec<String> = remote.chain(refs).map(|line| line.replace('\t', " ")).collect();
    if shown.is_empty() { refusal_lines(stderr) } else { shown.join(" / ") }
}

fn push(ctx: &Ctx, site: &Site, verify: &str, refspec: &str, what: &str) -> Result<Result<(), Stop>, PmError> {
    let args = ["push", "--porcelain", verify, "--no-follow-tags", "--recurse-submodules=no", REMOTE, refspec];
    let pushed = site.git(ctx).net(&args, CLONE_GIT_TIMEOUT)?;
    ctx.git.forget_remembered();
    Ok(match pushed {
        Net::Done(output) if output.code == 0 => Ok(()),
        Net::Done(output) => Err(Stop::new(format!("{what} 의 push 가 거절됐다. {}", push_refusal(&output.stderr, &output.stdout)), &[])),
        Net::TimedOut(error) => Err(Stop::new(format!("{what} 의 push 가 끝나지 않았다. {error}"), &[])),
    })
}

/// 주석 태그를 만들어 올린다. 이 PC 에 남은 같은 이름의 태그는 덮어쓴다. 원격에 다른 커밋의 태그가 있으면 원격이 거절한다. 조건은 부르는 쪽이 봤으므로
/// push 훅은 건너뛴다.
pub fn push_tag(ctx: &Ctx, site: &Site, tag: &str, commit: &str) -> Result<Result<(), Stop>, PmError> {
    let made = site.git(ctx).run(None, &["tag", "-f", "-a", "-m", tag, "--", tag, commit])?;
    if made.code != 0 {
        return Ok(Err(Stop::new(format!("태그 {tag} 를 만들지 못했다. {}", refusal_lines(&made.stderr)), &[])));
    }
    push(ctx, site, "--no-verify", &format!("refs/tags/{tag}:refs/tags/{tag}"), &format!("태그 {tag}"))
}

/// 커밋을 원격의 보호 브랜치로 올린다. 앞선 원격은 거절한다.
pub fn push_branch(ctx: &Ctx, site: &Site, name: &str, commit: &str) -> Result<Result<(), Stop>, PmError> {
    push(ctx, site, "--no-verify", &format!("{commit}:refs/heads/{name}"), name)
}

/// 태그로 쓸 수 있는 이름인가.
pub fn is_tag_name(ctx: &Ctx, site: &Site, tag: &str) -> Result<bool, PmError> {
    Ok(!tag.starts_with('-') && site.git(ctx).run(None, &["check-ref-format", &format!("refs/tags/{tag}")])?.code == 0)
}

/// 원격에 그 이름의 브랜치가 있는가. 방금 받은 값을 본다.
pub fn on_remote(ctx: &Ctx, site: &Site, branch: &str) -> Result<bool, PmError> {
    Ok(site.git(ctx).rev(&tracking(branch))?.is_some())
}

/// 원격의 그 브랜치가 커밋의 조상이거나 없는가. 아니면 올릴 수 없다.
pub fn can_advance(ctx: &Ctx, site: &Site, branch: &str, commit: &str) -> Result<bool, PmError> {
    let git = site.git(ctx);
    Ok(git.rev(&tracking(branch))?.is_none() || git.contains(commit, &tracking(branch))?)
}

// ── 근거 ──────────────────────────────────────────────────────────────────

/// 확인 글에만 쓰는 셋.
fn release_ticket(ticket: &TicketFacts) -> Result<ReleaseTicket, PmError> {
    let id = ticket.id.clone();
    let review = match ticket.last_submitted(SessionRole::CodeReviewer.as_str()) {
        None => None,
        Some(_) => Some(match review_residual(&ticket.submitted_rounds()).map_err(review_engine_error)?.and_then(|residual| residual.must_fix) {
            Some(0) => format!("{id}, 남은 지적 없음"),
            Some(count) => format!("{id}, 남은 지적 {count}건"),
            None => format!("{id}, 남은 지적을 읽지 못함"),
        }),
    };
    let promise = ticket.last_submitted(SessionRole::Architect.as_str()).map(|round| format!("{id}/{}", round.file_name));
    let unchecked = ticket.last_submitted(SessionRole::Qa.as_str()).and_then(|round| section_text(&round.text, UNCHECKED_HEADING, true)).map(|text| {
        let lines: Vec<&str> = text.lines().map(|line| line.trim().trim_start_matches("- ")).filter(|line| !line.is_empty() && !line.starts_with("<!--")).collect();
        format!("{} ({id})", lines.join(", "))
    });
    Ok(ReleaseTicket { id, review, promise, unchecked })
}

/// 그 커밋을 올려도 되는지의 근거. `ask_ci` 가 거짓이면 CI 를 묻지 않는다(확인 앞에서 통과를 봤다).
pub fn evidence(ctx: &Ctx, site: &Site, commit: &str, ask_ci: bool, stop: &dyn Fn() -> bool) -> Result<Evidence, PmError> {
    let subject = if site.slot.is_empty() { commit_subject(ctx, &site.repo, &site.tree, commit)? } else { subject(ctx, &site.tree, commit)? };
    let subject = subject.map_err(|problem| match problem {
        NoSubject::Refused(reason) => PmError::Reject(format!("멈춤: {reason}")),
        NoSubject::NotATarget => PmError::Reject(format!("멈춤: {} 은 등록한 저장소의 폴더가 아니다", display(&site.tree))),
    })?;
    let here = !site.slot.is_empty() && site.head(ctx)? == commit;
    let ci = if repo_ci(&ctx.home, &site.repo)?.is_none() {
        CiState::NoCommand
    } else if !ask_ci {
        CiState::Passed
    } else if !site.holds(ctx, &site.branch, commit)? {
        CiState::NotPushed
    } else {
        ci_state(ctx, &site.repo, commit, &site.branch, stop)?
    };
    Ok(Evidence {
        tests: judged(ctx, &subject)?,
        folder: if here { site.slot.clone() } else { ANY_FOLDER.into() },
        live: live_state(ctx, commit)?,
        ci,
        ticket: qa_round_of(ctx, commit)?.map(|(ticket, _)| release_ticket(&ticket)).transpose()?,
    })
}

// ── 확인과 준비 ───────────────────────────────────────────────────────────

/// 첫 단계에서 읽은 것. 아직 아무것도 바꾸지 않았다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    /// 받은 뒤의 통합 브랜치의 끝. 통합 브랜치가 원격에 없으면 슬롯의 `HEAD` 다.
    pub tip: String,
    /// 그 판의 릴리즈 커밋. 원격의 태그가 가리키는 커밋이 먼저다.
    pub release: Option<String>,
    /// 원격의 그 판 태그가 가리키는 커밋.
    pub tag: Option<String>,
    /// 슬롯과 원격의 통합 브랜치가 저마다 앞섰다.
    pub diverged: bool,
    /// 릴리즈 커밋(없으면 `tip`)에 없는 커밋이 든 보호 브랜치.
    pub behind: Vec<String>,
}

pub fn look(ctx: &Ctx, site: &Site, version: &str) -> Result<Result<Seen, Stop>, PmError> {
    let git = site.git(ctx);
    let (head, origin) = (site.head(ctx)?, git.rev(&tracking(&site.branch))?);
    let (tip, diverged) = match &origin {
        Some(origin) if git.contains(origin, &head)? => (origin.clone(), false),
        Some(origin) => (head.clone(), !git.contains(&head, origin)?),
        None => (head.clone(), false),
    };
    let tag = match remote_tag(ctx, site, version)? {
        Ok(tag) => tag,
        Err(stop) => return Ok(Err(stop)),
    };
    let tagged = match &tag {
        Some(commit) if is_release(&git, commit, version)? => Some(commit.clone()),
        _ => None,
    };
    let tips: Vec<&str> = std::iter::once(tip.as_str()).chain(origin.as_deref().filter(|_| diverged)).collect();
    let release = match tagged {
        Some(commit) => Some(commit),
        None => release_in(&git, version, &tips)?,
    };
    let base = release.as_deref().unwrap_or(&tip);
    let mut behind = Vec::new();
    for name in site.targets.iter().filter(|name| **name != site.branch) {
        if !can_advance(ctx, site, name, base)? && !site.holds(ctx, name, base)? {
            behind.push(name.clone());
        }
    }
    Ok(Ok(Seen { tip, release, tag, diverged, behind }))
}

fn is_release(git: &Git, commit: &str, version: &str) -> Result<bool, PmError> {
    let shown = git.run(None, &["log", "-1", "--format=%s", commit, "--"])?;
    Ok(shown.code == 0 && shown.stdout.trim_end_matches(['\r', '\n']) == release_title(version))
}

/// 태그를 지우는 줄들.
pub fn delete_tag_lines(repo: &str, version: &str) -> Vec<String> {
    vec![
        format!("`pm release run --repo {repo} -- git push {REMOTE} :refs/tags/{version}`"),
        format!("초안을 만드는 워크플로면 초안도 지운다. GitHub 는 `pm release run --repo {repo} -- gh release delete {version} --cleanup-tag --yes` 하나로 둘을 지운다"),
    ]
}

/// 첫 쓰기 앞에서 보는 까닭 전부. `line` 은 이 판을 부르는 줄, `published` 는 이미 공개한 판인가다.
pub fn stops(ctx: &Ctx, site: &Site, version: &str, line: &str, seen: &Seen, again: bool, published: bool) -> Result<Vec<Stop>, PmError> {
    let git = site.git(ctx);
    let mut found = Vec::new();
    let running = git_in_progress(ctx.git, &site.tree).map_err(EngineError::from)?;
    if !running.is_empty() {
        found.push(Stop::new(format!("{} 에 git 이 도중에 멈춘 작업이 있다 ({})", site.slot, running.join(", ")), &["마치거나 되돌린다"]));
    }
    let changed: Vec<String> = slot_changes(ctx.git, &site.tree)?.into_iter().map(|change| change.path).collect();
    if !changed.is_empty() {
        found.push(Stop::new(format!("{} 에 커밋하지 않은 변경이 있다: {}", site.slot, listed(&changed)), &["고친 세션이 `pm session submit` 으로 내거나 되돌린다"]));
    }
    if let Some(tag) = &seen.tag {
        let ours = is_release(&git, tag, version)?;
        let delete = delete_tag_lines(&site.repo, version);
        if again && published {
            found.push(Stop::new(format!("{version} 은 이미 공개했다"), &["고친 것은 새 판 이름으로 낸다"]));
        } else if again {
            found.push(Stop { why: format!("원격에 태그 {version} 이 있다 (커밋 {}). 다시 준비하려면 태그를 먼저 지운다", short(tag)), next: delete });
        } else if !ours {
            let next = std::iter::once("판 이름이 맞는지 먼저 본다. 잘못 올린 태그면 지운다".to_string()).chain(delete).collect();
            found.push(Stop { why: format!("원격의 태그 {version} 이 릴리즈 커밋이 아닌 커밋 {} 을 가리킨다", short(tag)), next });
        }
    }
    let merge = format!("원격을 합치고 다시 준비한다: `{line} --again`");
    let tagged = seen.tag.is_some() && seen.tag == seen.release;
    if seen.diverged && !again && !tagged {
        found.push(Stop::new(format!("{} 의 {} 가 원격과 갈라졌다", site.slot, site.branch), &[&merge]));
    }
    if seen.tag.is_none() && !again && !seen.behind.is_empty() {
        found.push(Stop::new(format!("보호 브랜치 {} 에 이 릴리즈에 없는 커밋이 있다", seen.behind.join(", ")), &[&merge]));
    }
    if again && seen.release.as_ref() == Some(&seen.tip) && !seen.diverged && seen.behind.is_empty() {
        found.push(Stop::new(format!("릴리즈 커밋 {} 뒤에 들어온 것이 없다", short(&seen.tip)), &[&format!("`{line}`")]));
    }
    Ok(found)
}

/// 안쪽 저장소를 바깥 커밋이 가리키는 것으로 맞춘다. 변경이 없는 것을 본 뒤에만 부른다.
fn follow_inner(ctx: &Ctx, site: &Site) -> Result<Result<(), Stop>, PmError> {
    if !is_file(&site.tree.join(".gitmodules")).map_err(EngineError::from)? {
        return Ok(Ok(()));
    }
    let updated = ctx.git.run(&site.tree, &["submodule", "update", "--init", "--recursive"], &[], Some(CLONE_GIT_TIMEOUT)).map_err(EngineError::from)?;
    ctx.git.forget_remembered();
    Ok(if updated.code == 0 { Ok(()) } else { Err(Stop::new(format!("{} 의 안쪽 저장소를 맞추지 못했다. {}", site.slot, refusal_lines(&updated.stderr)), &[])) })
}

/// 원격까지 빨리 감는다. `again` 이면 원격의 통합 브랜치와 올릴 보호 브랜치를 차례로 합친다. 합치지 못하면 처음 상태로 되돌린다. 새 끝을 돌려준다.
/// 부르는 쪽이 슬롯 잠금을 쥔다.
pub fn catch_up(ctx: &Ctx, site: &Site, again: bool) -> Result<Result<String, Stop>, PmError> {
    let git = site.git(ctx);
    // 잠금을 기다리는 동안 다른 일이 고쳤을 수 있다.
    let changed: Vec<String> = slot_changes(ctx.git, &site.tree)?.into_iter().map(|change| change.path).collect();
    if !changed.is_empty() {
        return Ok(Err(Stop::new(format!("{} 에 커밋하지 않은 변경이 있다: {}", site.slot, listed(&changed)), &["고친 세션이 `pm session submit` 으로 내거나 되돌린다"])));
    }
    let before = site.head(ctx)?;
    let others = site.targets.iter().filter(|name| again && **name != site.branch);
    for name in std::iter::once(&site.branch).chain(others) {
        let origin = tracking(name);
        if git.rev(&origin)?.is_none() || git.contains("HEAD", &origin)? {
            continue;
        }
        let forward = git.contains(&origin, "HEAD")?;
        if !forward && !again {
            return Ok(Err(Stop::new(format!("{} 의 {} 가 원격과 갈라졌다. 그 사이 움직였다", site.slot, site.branch), &[])));
        }
        let args: &[&str] = if forward { &["merge", "-q", "--ff-only", &origin] } else { &["merge", "-q", "--no-edit", "--no-verify", &origin] };
        let merged = git.run(None, args)?;
        ctx.git.forget_remembered();
        if merged.code != 0 {
            let conflicts: Vec<String> = git.text(None, &["diff", "--name-only", "--diff-filter=U"])?.lines().map(str::to_string).collect();
            if !git_in_progress(ctx.git, &site.tree).map_err(EngineError::from)?.is_empty() {
                git.text(None, &["merge", "--abort"])?;
            }
            // 앞에서 합친 것도 되돌린다. 변경이 없던 슬롯이라 잃는 것이 없다.
            git.text(None, &["reset", "-q", "--keep", &before])?;
            ctx.git.forget_remembered();
            let short_name = format!("{REMOTE}/{name}");
            let what = if conflicts.is_empty() { refusal_lines(&format!("{}\n{}", merged.stderr, merged.stdout)) } else { format!("충돌한 파일: {}", listed(&conflicts)) };
            let by_hand = format!("사용자가 `git -C {} merge {short_name}` 로 합쳐 푼 뒤 다시 부른다", site.slot);
            return Ok(Err(Stop::new(format!("{} 에 {short_name} 을 합치지 못했다. {what}. 슬롯은 처음 상태로 되돌렸다", site.slot), &[&by_hand])));
        }
    }
    if let Err(stop) = follow_inner(ctx, site)? {
        return Ok(Err(stop));
    }
    Ok(Ok(site.head(ctx)?))
}

/// 릴리즈 사본을 그 커밋에 맞춘다. 모든 폴더를 꺼내고 `origin` 은 원격의 주소다.
pub fn copy_at(ctx: &Ctx, site: &Site, commit: &str) -> Result<PathBuf, PmError> {
    let copy = release_copy_dir(&ctx.home, &site.repo);
    let content = Content { commit: commit.into(), tree: String::new(), inner: Vec::new() };
    prepare_at(ctx, &copy, None, &site.tree, &content)?;
    let url = site.git(ctx).text(None, &["remote", "get-url", REMOTE])?;
    Git { runner: ctx.git, root: &copy }.text(None, &["remote", "set-url", REMOTE, &url])?;
    ctx.git.forget_remembered();
    Ok(copy)
}

/// 사본을 지운다.
pub fn remove_copy(home: &Home, repo: &str) -> Result<(), FsError> {
    force_rmtree(&release_copy_dir(home, repo))
}

/// 사본의 내용으로 `tip` 을 부모로 한 릴리즈 커밋을 만든다. 바뀐 것이 없어도 만든다. 브랜치와 슬롯은 옮기지 않는다.
pub fn prepare_commit(ctx: &Ctx, site: &Site, version: &str, tip: &str, copy: &Path) -> Result<String, PmError> {
    let shared = bare_repo_path(&ctx.home, &site.repo);
    let (git_dir, work_tree) = (format!("--git-dir={}", git_path(&shared)), format!("--work-tree={}", git_path(copy)));
    let index = copy.join(".git").join(INDEX_NAME);
    let git = Git { runner: ctx.git, root: copy };
    let shared_git = |args: &[&str]| git.text(Some(&index), &[&[git_dir.as_str(), work_tree.as_str()][..], args].concat());
    shared_git(&["read-tree", tip])?;
    shared_git(&["add", "-A"])?;
    let tree = shared_git(&["write-tree"])?;
    let commit = shared_git(&["commit-tree", "-p", tip, "-m", &release_title(version), &tree])?;
    std::fs::remove_file(&index).map_err(|error| EngineError::from(FsError::io(error, &index)))?;
    Ok(commit)
}

/// 릴리즈 커밋을 올리고 슬롯을 감는다. 통합 브랜치가 보호 브랜치면 올리지 않는다. 원격이 거절하면 슬롯은 그대로다. 올렸으면 참이다. 부르는 쪽이 슬롯
/// 잠금을 쥔다.
pub fn land(ctx: &Ctx, site: &Site, tip: &str, commit: &str) -> Result<Result<bool, Stop>, PmError> {
    let git = site.git(ctx);
    let changed: Vec<String> = slot_changes(ctx.git, &site.tree)?.into_iter().map(|change| change.path).collect();
    if site.head(ctx)? != tip || !changed.is_empty() {
        return Ok(Err(Stop::new(format!("준비하는 동안 {} 이 바뀌었다. 릴리즈 커밋을 넣지 않았다", site.slot), &[])));
    }
    let shares = !site.targets.contains(&site.branch);
    if shares {
        if let Err(stop) = push(ctx, site, "--verify", &format!("{commit}:refs/heads/{}", site.branch), &site.branch)? {
            return Ok(Err(stop));
        }
    }
    let moved = git.run(None, &["merge", "-q", "--ff-only", commit])?;
    ctx.git.forget_remembered();
    if moved.code != 0 {
        return Ok(Err(Stop::new(format!("{} 을 릴리즈 커밋으로 옮기지 못했다. {}", site.slot, refusal_lines(&moved.stderr)), &[])));
    }
    if let Err(stop) = follow_inner(ctx, site)? {
        return Ok(Err(stop));
    }
    Ok(Ok(shares))
}

// ── 확인 기록 ─────────────────────────────────────────────────────────────

/// 이 세션에 확인 글로 보인 내용의 파일. 이름은 세션과 확인하는 줄에서 나온다.
fn shown_file(home: &Home, sessions: &[String], line: &[String]) -> PathBuf {
    let key = dumps(&JValue::Arr(vec![text_list(sessions), text_list(line)]), JsonLayout::OneLine);
    home.local_dir.join(GRANT_DIR_NAME).join(format!("shown-{}.json", sha256_hex(key.as_bytes())))
}

fn text_list(items: &[String]) -> JValue {
    JValue::Arr(items.iter().map(|item| JValue::Str(item.clone())).collect())
}

/// 사용자에게 보인 확인 글이 무엇을 하겠다는 것이었는지 적는다.
pub fn write_shown(home: &Home, sessions: &[String], line: &[String], what: &[String]) -> Result<(), EngineError> {
    Ok(write_atomic_shared(&shown_file(home, sessions, line), dumps(&text_list(what), JsonLayout::OneLine).as_bytes())?)
}

/// 마지막에 보인 확인 글이 지금 하려는 일과 같은가. 보인 적이 없으면 아니다.
pub fn was_shown(home: &Home, sessions: &[String], line: &[String], what: &[String]) -> Result<bool, EngineError> {
    match read_bytes(&shown_file(home, sessions, line)) {
        Ok(bytes) => Ok(bytes == dumps(&text_list(what), JsonLayout::OneLine).as_bytes()),
        Err(FsError::Io { error, .. }) if is_absent(&error) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn confirmation_file(home: &Home, repo: &str, version: &str) -> PathBuf {
    home.local_dir.join(GRANT_DIR_NAME).join(format!("release-{repo}-{version}.json"))
}

/// 그 판의 확인 기록. 읽을 수 없는 꼴이면 없는 것이다.
pub fn read_confirmation(home: &Home, repo: &str, version: &str) -> Result<Option<Confirmation>, EngineError> {
    let path = confirmation_file(home, repo, version);
    if !is_file(&path)? {
        return Ok(None);
    }
    match read_text(&path) {
        Ok(text) => Ok(Confirmation::from_text(&text)),
        Err(FsError::Decode(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub fn write_confirmation(home: &Home, confirmation: &Confirmation) -> Result<(), EngineError> {
    Ok(write_atomic_shared(&confirmation_file(home, &confirmation.repo, &confirmation.version), confirmation.to_text().as_bytes())?)
}
