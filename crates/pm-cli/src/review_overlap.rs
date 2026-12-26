//! 리뷰가 보는 것과 겹치는 진행 중인 다른 묶음 (T-1203).
//!
//! 같은 저장소를 빌린 다른 작업 폴더가 들고 있는, 닫지 않은 묶음만 본다. 줄에는 코드의 범위만 적는다. 라운드의 자리를 적으면 그 묶음의 리뷰를 맡기 전에
//! 구현자의 설명을 읽게 된다.

use pm_core::bootstrap_report::posix_path_text;
use pm_core::exit::{EngineError, PmError};
use pm_core::module_rules::{holders, ModuleDoc};
use pm_core::shell_render::shlex_quote;
use pm_core::worktree_records::{Lease, LEASE_STATE_LEASED};
use pm_infra::cluster_store::BRANCH_KEY;
use pm_infra::ctx::Ctx;
use pm_infra::doc_page_store::module_docs;
use pm_infra::finish_git::current_branch;
use pm_infra::fs::is_file;
use pm_infra::git::BOARD_GIT_TIMEOUT;
use pm_infra::out::Out;
use pm_infra::paths::slot_path;
use pm_infra::pool_store::Records;
use pm_infra::ticket_store::{all_clusters_strict, record_id};
use pm_pycompat::pyyaml::Value;
use std::path::Path;

/// 한 줄에 이름을 적는 파일의 수와 줄로 적는 묶음의 수.
const SHOWN_FILES: usize = 3;
const SHOWN_CLUSTERS: usize = 5;
const HEAD: &str = "  겹치는 묶음:";

/// 이 리뷰가 보는 파일이나 모듈을 함께 고치는 진행 중인 다른 묶음의 줄들. 없으면 비어 있다. 아무것도 쓰지 않는다. 견주지 못한 묶음은 까닭 한 줄이다.
pub(crate) fn overlap_lines(ctx: &Ctx, records: &Records, cluster: &str, slot: &str, files: &[String]) -> Result<Vec<String>, PmError> {
    let Some(own) = records.lease(slot) else { return Ok(Vec::new()) };
    let others: Vec<&Lease> = records.leases.iter().filter(|lease| lease.slot != own.slot && lease.repo == own.repo && lease.state == LEASE_STATE_LEASED).collect();
    if others.is_empty() {
        return Ok(Vec::new());
    }
    let (quiet, _) = Out::capture();
    let clusters = match all_clusters_strict(&ctx.home, &quiet)? {
        Ok(clusters) => clusters,
        // 뒤의 글은 이름을 바꾸거나 붙이는 명령의 것이다.
        Err(reason) => return Ok(vec![format!("{HEAD} 알 수 없다. {}", reason.split(" — ").next().unwrap_or(&reason))]),
    };
    let field = |record: &Value, key: &str| record.get(key).and_then(Value::as_str).map(str::to_string).filter(|text| !text.is_empty());
    let mut docs: Option<Vec<ModuleDoc>> = None;
    let (mut same_files, mut same_modules, mut unknown) = (Vec::new(), Vec::new(), Vec::new());
    for lease in others {
        let tree = slot_path(&ctx.home, &lease.slot);
        if !is_file(&tree.join(".git")).map_err(EngineError::from)? {
            continue;
        }
        let Some(branch) = current_branch(ctx.git, &tree).map_err(EngineError::from)? else { continue };
        let holds = |record: &&Value| field(record, "status").as_deref() != Some("closed") && field(record, BRANCH_KEY).as_deref() == Some(&branch);
        for record in clusters.iter().filter(holds).filter(|record| record_id(record) != cluster) {
            let who = format!("{HEAD} {} ({})", record_id(record), lease.session);
            let range = field(record, "base_branch").map(|base| format!("{base}...{branch}"));
            let changed = match &range {
                Some(range) => changed_files(ctx, &tree, range)?,
                None => Err("묶음 기록에 base_branch 가 없다".to_string()),
            };
            let changed = match changed {
                Ok(changed) => changed,
                Err(reason) => {
                    unknown.push(format!("{who} 는 견주지 못했다. {reason}"));
                    continue;
                }
            };
            let editing = |file: &str| lease.editing.iter().any(|(path, _)| path == file);
            let command = format!("git -C {} diff {}", shlex_quote(&posix_path_text(&tree)), shlex_quote(&range.unwrap_or_default()));
            let both: Vec<&str> = files.iter().map(String::as_str).filter(|file| changed.iter().any(|other| other == file) || editing(file)).collect();
            if !both.is_empty() {
                let more = if both.len() > SHOWN_FILES { format!(" 외 {}개를", both.len() - SHOWN_FILES) } else { " 를".to_string() };
                let now = if both.iter().any(|file| editing(file)) { " (고치는 중)" } else { "" };
                same_files.push(format!("{who} 도 {}{more} 고친다: {command}{now}", both[..both.len().min(SHOWN_FILES)].join(", ")));
                continue;
            }
            if docs.is_none() {
                docs = Some(module_docs(&ctx.home)?.docs);
            }
            let docs = docs.as_deref().expect("방금 읽었다");
            let mine = modules(docs, &own.repo, files.iter().map(String::as_str));
            let theirs = modules(docs, &own.repo, changed.iter().map(String::as_str).chain(lease.editing.iter().map(|(path, _)| path.as_str())));
            let both: Vec<&str> = mine.into_iter().filter(|name| theirs.contains(name)).collect();
            if !both.is_empty() {
                same_modules.push(format!("{who} 도 {} 모듈을 고친다: {command}", both.join(", ")));
            }
        }
    }
    let mut lines: Vec<String> = [same_files, same_modules, unknown].concat();
    if lines.len() > SHOWN_CLUSTERS {
        let more = lines.len() - SHOWN_CLUSTERS;
        lines.truncate(SHOWN_CLUSTERS);
        lines.push(format!("{HEAD} 외 {more}개"));
    }
    Ok(lines)
}

/// 이 파일들을 담은 모듈의 이름들(QA 의 문서는 뺀다). 이름 차례다.
fn modules<'d, 'f>(docs: &'d [ModuleDoc], repo: &str, files: impl Iterator<Item = &'f str>) -> Vec<&'d str> {
    let mut names: Vec<&str> = files.flat_map(|file| holders(docs, repo, file)).filter(|doc| !doc.qa).map(|doc| doc.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// 그 범위에서 바뀐 파일들. git 이 답하지 못하면 안쪽 `Err` 의 까닭이다.
fn changed_files(ctx: &Ctx, tree: &Path, range: &str) -> Result<Result<Vec<String>, String>, PmError> {
    let found = ctx.git.run(tree, &["diff", "--name-only", "--no-renames", "-z", range], &[], Some(BOARD_GIT_TIMEOUT)).map_err(EngineError::from)?;
    if found.code != 0 {
        return Ok(Err(found.stderr.lines().next().unwrap_or("git 이 까닭을 말하지 않았다").to_string()));
    }
    Ok(Ok(found.stdout.split('\0').filter(|file| !file.is_empty()).map(str::to_string).collect()))
}
