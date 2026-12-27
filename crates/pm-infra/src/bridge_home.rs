//! 1.x 이전에서 홈의 파일을 옮기는 일: 이제 깔지 않는 파일 지우기, 새 글로 바꿀 파일의 백업, 보호 영역, 프로젝트가 적던 문서 둘, 옮긴 것을 올릴 목록. v2.1.0 에서
//! 다리와 함께 지운다.
//!
//! 평소의 `pm update` 는 사람이 고친 파일을 남기거나 git 에 있으면 백업 없이 덮는다. 이전에서만 여기서 먼저 백업하고 지우거나 바꾸므로, 뒤에 도는 맞추기에는
//! 남은 일이 없다. 파일마다 옛 꼴이 있을 때만 하므로 끊긴 뒤 다시 부르면 남은 것부터 한다.

use crate::bridge::CloneReport;
use crate::bridge_leftovers::{once_committed, sweep, Fate, Swept};
use crate::bridge_records::{engine, exists, Run};
use crate::clock::today_local;
use crate::conf_store::load;
use crate::ctx::Ctx;
use crate::fs::{is_absent, read_bytes, FsError};
use crate::install_files::{metadata_is_linklike, read_dest_text_keeping_newlines, write_dest_atomic};
use crate::install_receipt::{load_install_receipt, INSTALL_RECEIPT_RELPATH};
use crate::manifest_store::is_board_separated;
use crate::paths::{areas_file, display, wiki_dir};
use crate::process::InterruptGuard;
use crate::record_push::{changed_paths, committed_text, Place};
use crate::shipped::{entry_shipping, merge_template_manifests, EntryShipping};
use crate::update_apply::write_planned;
use crate::update_plan::{plan_update, PlanStop};
use pm_core::adapter_judgment::content_sha256;
use pm_core::areas_rules::{areas_set_cell_text, parse_areas_text, registered_repos, row_for_repo, row_get, with_canonical_header};
use pm_core::bridge_rules::{carry_local_doc, is_entry_stub, protected_items, rewrite_text, v111_table, with_asked, ENTRY_STUB_SCRIPTS, V1_ENGINE_INIT_REL, V1_TOOLS_REL};
use pm_core::exit::{EngineError, PmError};
use pm_core::install_rules::{BACKUP_DIR_NAME, HARNESS_TEMPLATE_DIRS};
use pm_core::manifest_rules::dest_relpath_for;
use pm_core::shipped_record::ShippedEntry;
use pm_core::update_rules::{is_agent_card, FileAction, KIND_NEW};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const ASK_COLUMN: &str = "ask";
const ROLE_LOCAL: &str = "pm_role.local.md";
/// 옛 이름이 남으면 되새김이 멎거나 없는 문서를 가리키는, 프로젝트가 적은 문서.
const LOCAL_DOCS: [&str; 2] = ["pm_playbook.local.md", "pm_principles.local.md"];
/// 1.11 의 갱신이 더 옛 판의 홈에서 지우는 파일(엔진 사본 말고). 같은 실행으로 1.11 을 거쳐 온 홈에는 그 지움이 커밋되지 않은 채 있다.
const RETIRED_BY_V111: [&str; 17] = [
    ".agents/skills/pm-wave-claim/SKILL.md",
    ".agents/skills/pm-wave-claim/references/operational-details.md",
    ".agents/skills/pm-wave-finish/SKILL.md",
    ".agents/skills/pm-wave-finish/references/operational-details.md",
    ".claude/precompact_capture_hook.sh",
    ".claude/skills/pm-wave-claim/SKILL.md",
    ".claude/skills/pm-wave-claim/references/operational-details.md",
    ".claude/skills/pm-wave-finish/SKILL.md",
    ".claude/skills/pm-wave-finish/references/operational-details.md",
    ".opencode/command/pm-wave-claim.md",
    ".opencode/command/pm-wave-finish.md",
    ".opencode/lib/git-anchor-core.cjs",
    ".opencode/lib/safe-write-core.cjs",
    ".opencode/lib/stall-watchdog-core.cjs",
    ".opencode/plugins/git-anchor.js",
    ".opencode/plugins/safe-write.js",
    ".opencode/plugins/stall-watchdog.js",
];

/// 지금 까는 파일의 홈 경로.
pub(crate) fn shipped_paths(root: &Path, harnesses: &[&'static str]) -> Result<BTreeSet<String>, PmError> {
    let dirs: Vec<&str> =
        harnesses.iter().flat_map(|harness| HARNESS_TEMPLATE_DIRS.iter().filter(move |(name, _)| name == harness).flat_map(|(_, dirs)| dirs.iter().copied())).collect();
    let merged = merge_template_manifests(&dirs).map_err(|error| engine(EngineError::new("실행 오류", error.to_string())))?;
    let mut paths = BTreeSet::new();
    for shipping in entry_shipping(&merged.entries, is_board_separated(root).map_err(engine)?) {
        if let EntryShipping::Files(files) = shipping {
            paths.extend(files.into_iter().map(|(dest, _)| dest));
        }
    }
    Ok(paths)
}

/// 1.11 이 깔았고 지금은 깔지 않는 파일(홈 경로, 1.11 이 깐 글의 해시).
pub(crate) fn dropped_files(root: &Path, harnesses: &[&'static str]) -> Result<Vec<(String, &'static str)>, PmError> {
    let shipped = shipped_paths(root, harnesses)?;
    let separated = is_board_separated(root).map_err(engine)?;
    let old = v111_table().engine_bases(harnesses).into_iter().map(|(path, sha256)| (dest_relpath_for(path, separated), sha256));
    Ok(old.filter(|(rel, _)| !shipped.contains(rel)).collect())
}

/// M4. 이제 깔지 않는 파일을 지운다. 남기면 하네스가 없어진 스킬과 명령을 계속 보여 준다. 고친 파일은 백업한다. 끊기면 거짓이다.
pub(crate) fn remove_dropped_files(run: &Run, harnesses: &[&'static str], interrupt: &InterruptGuard) -> Result<bool, PmError> {
    let root = run.ctx.home.root.clone();
    let (mut swept, mut report) = (Swept::default(), CloneReport::default());
    for (rel, sha256) in dropped_files(&root, harnesses)? {
        if interrupt.interrupted() {
            return Ok(false);
        }
        let as_shipped = |path: &Path| Ok(if content_sha256(&read_bytes(path).map_err(engine)?) == sha256 { Fate::Drop } else { Fate::Backup });
        let path = at(&root, &rel);
        sweep(run, &path, &as_shipped, &mut swept, &mut report)?;
        remove_empty_parents(&root, &path)?;
    }
    // 1.11 의 갱신은 파일만 지우고 빈 폴더를 남긴다.
    for rel in RETIRED_BY_V111 {
        remove_empty_parents(&root, &at(&root, rel))?;
    }
    if swept.removed() > 0 {
        run.ctx.out.line(&format!("  [지움] 1.x 의 스킬, 명령, 훅, 문서 {}개", swept.removed()));
    }
    for (rel, backup) in &swept.backed {
        run.ctx.out.line(&format!("  [지움] {rel} (고친 파일이라 백업: {backup})"));
    }
    report.notices.iter().for_each(|line| run.ctx.out.line(line));
    Ok(true)
}

/// Python 이 만드는 캐시의 꼬리.
const BYTECODE: &str = ".pyc";
/// 1.11 의 갱신기가 엔진의 사본을 바꾸는 동안 두던 폴더와 잠금.
const ENGINE_TRANSFER_HEAD: &str = ".project_manager/tools/.pm-engine-";

/// 지우거나 비울 엔진의 자리(`tools/`, 진입 스크립트, `hooks/README.md`)에 1.11 이 깐 글과 다른 것이 있으면 백업하고, 알릴 줄을 돌려준다. 이전이 비워 둔
/// 스크립트와 Python 의 캐시는 사람의 것이 아니다. 링크는 따라가지 않고 가리키던 곳을 적는다.
pub(crate) fn keep_own_text(ctx: &Ctx, path: &Path) -> Result<Option<String>, PmError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(engine(FsError::io(error, path))),
    };
    let rel = path.strip_prefix(&ctx.home.root).map(slashed).map_err(|_| engine(EngineError::new("실행 오류", format!("홈 밖의 경로다: {}", display(path)))))?;
    if metadata_is_linklike(&metadata) {
        let target = std::fs::read_link(path).map_err(|error| engine(FsError::io(error, path)))?;
        return Ok(Some(format!("  [지움] {rel} (링크였다. 가리키던 곳은 그대로다: {})", display(&target))));
    }
    if rel.ends_with(BYTECODE) || rel.starts_with(ENGINE_TRANSFER_HEAD) {
        return Ok(None);
    }
    let bytes = read_bytes(path).map_err(engine)?;
    let shipped = v111_table().engine_sha256(&rel);
    if shipped == Some(content_sha256(&bytes).as_str()) || is_entry_stub(&bytes) {
        return Ok(None);
    }
    let backup_root = format!("{BACKUP_DIR_NAME}/{}", today_local(ctx.clock)?);
    let backup = Run::open(ctx, &backup_root)?.backup(path)?;
    let why = if shipped.is_some() { "고친 파일이라" } else { "1.11 이 깔지 않은 파일이라" };
    Ok(Some(format!("  [지움] {rel} ({why} 백업: {backup})")))
}

/// `path` 가 있던 폴더부터 빈 폴더를 지운다. 링크를 만나거나 홈 바로 아래의 폴더면 멈춘다.
fn remove_empty_parents(root: &Path, path: &Path) -> Result<(), PmError> {
    for folder in path.ancestors().skip(1).take_while(|folder| *folder != root && folder.parent() != Some(root)) {
        match std::fs::symlink_metadata(folder) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Ok(()),
            Err(error) if is_absent(&error) => continue,
            Err(error) => return Err(engine(FsError::io(error, folder))),
        }
        if std::fs::read_dir(folder).map_err(|error| engine(FsError::io(error, folder)))?.next().is_some() {
            return Ok(());
        }
        std::fs::remove_dir(folder).map_err(|error| engine(FsError::io(error, folder)))?;
    }
    Ok(())
}

/// M5. 새 글로 바꿀 자리에 1.11 이 깐 그대로가 아닌 글이 있으면 백업하고 바꾼다. git 에 커밋된 글도 같다. 끊기면 거짓이다.
pub(crate) fn replace_edited_files(run: &Run, harnesses: &[&'static str], interrupt: &InterruptGuard) -> Result<bool, PmError> {
    let ctx = run.ctx;
    let receipt = load_install_receipt(&ctx.home.root, ctx.out).map_err(engine)?.ok_or_else(|| engine(EngineError::new("실행 오류", format!("{INSTALL_RECEIPT_RELPATH} 가 없다"))))?;
    let conf = load(&ctx.home.local_conf).map_err(engine)?.values;
    let plan = match plan_update(&run.root, &receipt, harnesses, &conf) {
        Ok(plan) => plan,
        Err(PlanStop::Refused(lines)) => return Err(PmError::Reject(lines.join("\n"))),
        Err(PlanStop::Error(error)) => return Err(error),
    };
    if !plan.refusals.is_empty() || plan.render_error.is_some() {
        // 뒤에 도는 맞추기가 같은 까닭으로 멈추고 알린다.
        return Ok(true);
    }
    for file in &plan.files {
        // PC 마다 그리는 정의는 1.11 이 그린 글의 기록이 없어 고쳤는지 알 수 없다.
        let card = is_agent_card(&file.rel) && file.action == FileAction::Write && file.kind != KIND_NEW && file.dest_sha256.is_some();
        if !card && !matches!(file.action, FileAction::BackupThenWrite(_)) {
            continue;
        }
        if interrupt.interrupted() {
            return Ok(false);
        }
        let backup = run.backup(&at(&ctx.home.root, &file.rel))?;
        write_planned(&run.root, file).map_err(engine)?;
        let why = if file.base.is_some() { "고친 파일이라 백업" } else { "백업" };
        let place = own_place(&file.rel).map(|place| format!(". 옮겨 적을 곳: {place}")).unwrap_or_default();
        ctx.out.line(&format!("  [바꿈] {} ({why}: {backup}){place}", file.rel));
    }
    Ok(true)
}

/// 다음 갱신이 덮어쓰는 문서 대신 이 프로젝트의 글을 적을 문서.
fn own_place(rel: &str) -> Option<String> {
    const WIKI: &str = ".project_manager/wiki/";
    if rel.ends_with("/pm-qa/SKILL.md") || rel.ends_with("/pm-qa.md") {
        return Some(format!("{WIKI}testing.local.md"));
    }
    let stem = rel.strip_prefix(WIKI)?.strip_suffix(".md")?;
    let own = stem == "testing" || stem.starts_with("pm_") || stem.starts_with("roles/");
    own.then(|| format!("{WIKI}{stem}.local.md"))
}

/// M9 와 `areas.md` 의 머리. 옛 머리와 구분선을 정식의 두 줄로 바꾸고, 1.x 의 보호 영역을 모든 저장소의 `ask` 칸에 더한다. 옮기지 못한 줄은 모두 보인다.
pub(crate) fn carry_areas(run: &Run) -> Result<(), PmError> {
    let ctx = run.ctx;
    let role = match read_bytes(&wiki_dir(&ctx.home).join(ROLE_LOCAL)) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(FsError::Io { error, .. }) if is_absent(&error) => String::new(),
        Err(error) => return Err(engine(error)),
    };
    let protected = protected_items(&role);
    let path = areas_file(&ctx.home)?;
    let rel = run.rel(&path)?;
    let text = match read_dest_text_keeping_newlines(&run.root, &rel) {
        Ok(text) => text,
        Err(error) if error.is_absent() => String::new(),
        Err(error) => return Err(engine(error)),
    };
    let mut new = text.clone();
    let (mut head, mut asked, mut failed) = ("", Vec::new(), Vec::new());
    match with_canonical_header(&text) {
        Ok(wide) => {
            head = if wide.is_some() { " 의 머리" } else { "" };
            new = wide.unwrap_or(new);
            let rows = parse_areas_text(&new).1;
            for repo in registered_repos(&rows).into_iter().filter(|_| !protected.items.is_empty()) {
                let cell = row_for_repo(&rows, &repo).and_then(|row| row_get(row, ASK_COLUMN)).unwrap_or_default();
                match with_asked(cell, &protected.items) {
                    Ok(None) => asked.push(repo),
                    Ok(Some(cell)) => match areas_set_cell_text(&new, &repo, ASK_COLUMN, &cell) {
                        Ok((changed, _)) => {
                            new = changed;
                            asked.push(repo);
                        }
                        Err(error) => failed.push(format!("{repo} ({error})")),
                    },
                    Err(why) => failed.push(format!("{repo} (지금 값 {why})")),
                }
            }
        }
        Err(error) => ctx.out.err_line(&format!("  [알림] {error}")),
    }
    if new != text {
        let backup = run.backup(&path)?;
        write_dest_atomic(&run.root, &rel, new.as_bytes()).map_err(engine)?;
        ctx.out.line(&format!("  [줄 바꿈] {rel}{head} (백업: {backup})"));
    }
    if !protected.items.is_empty() && !asked.is_empty() {
        ctx.out.line(&format!(
            "  [옮김] 보호 영역 {}개를 {} 의 ask 칸에 적었다: {}. 이 파일이 든 변경은 올리기 전에 사용자의 확인을 받는다",
            protected.items.len(),
            asked.join(", "),
            protected.items.join(", ")
        ));
    }
    let moved: Vec<String> = if asked.is_empty() { protected.items.iter().map(|item| item.trim_start_matches("file:").to_string()).collect() } else { Vec::new() };
    let left: Vec<String> = protected.unread.iter().chain(&moved).map(|line| format!("\"{line}\"")).collect();
    if !left.is_empty() {
        ctx.out.line(&format!("⚠️ 옮기지 못한 보호 영역: {}. `pm config verify <저장소> --ask 'file:<경로>'` 로 적는다", left.join(", ")));
    }
    if !failed.is_empty() {
        ctx.out.line(&format!("⚠️ 보호 영역을 적지 못한 저장소: {}. `pm config verify <저장소> --ask '{}'` 로 적는다", failed.join(", "), protected.items.join("; ")));
    }
    if !asked.is_empty() && !protected.partly.is_empty() {
        ctx.out.line("  [알림] 보호 영역의 줄에 경로가 아닌 글도 있다. 빠진 것이 없는지 본다:");
        protected.partly.iter().for_each(|line| ctx.out.line(&format!("    - {line}")));
    }
    Ok(())
}

/// M10 이 고칠 문서의 경로, 바꾼 글, 바꾸지 못한 원칙의 줄 번호. 고칠 것이 없는 문서와 UTF-8 이 아닌 문서는 들지 않는다.
fn local_docs(ctx: &Ctx) -> Result<Vec<(PathBuf, String, Vec<usize>)>, PmError> {
    let mut docs = Vec::new();
    for name in LOCAL_DOCS {
        let path = wiki_dir(&ctx.home).join(name);
        let bytes = match read_bytes(&path) {
            Ok(bytes) => bytes,
            Err(FsError::Io { error, .. }) if is_absent(&error) => continue,
            Err(error) => return Err(engine(error)),
        };
        let Ok(text) = String::from_utf8(bytes) else { continue };
        let (new, left) = carry_local_doc(&text);
        if new != text || !left.is_empty() {
            docs.push((path, new, left));
        }
    }
    Ok(docs)
}

/// M10 이 바꿀 파일의 홈 경로. 고치던 변경이 있거나 링크면 쓰기 전에 멈추게 한다.
pub(crate) fn local_docs_to_change(ctx: &Ctx) -> Result<Vec<String>, PmError> {
    let docs = local_docs(ctx)?;
    Ok(docs.iter().filter_map(|(path, ..)| path.strip_prefix(&ctx.home.root).ok()).map(slashed).collect())
}

pub(crate) fn slashed(rel: &Path) -> String {
    rel.components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// M10. 없어진 문서와 위임을 가리키던 이름을 바꾼다.
pub(crate) fn carry_local_docs(run: &Run) -> Result<(), PmError> {
    for (path, new, _) in local_docs(run.ctx)? {
        let rel = run.rel(&path)?;
        if read_bytes(&path).map_err(engine)? != new.as_bytes() {
            let backup = run.backup(&path)?;
            write_dest_atomic(&run.root, &rel, new.as_bytes()).map_err(engine)?;
            run.ctx.out.line(&format!("  [줄 바꿈] {rel} (백업: {backup})"));
        }
    }
    Ok(())
}

/// 손으로 고칠 원칙의 줄. 끝 안내 앞에 보인다.
pub(crate) fn unread_principles(ctx: &Ctx) -> Result<Vec<String>, PmError> {
    let mut lines = Vec::new();
    for (path, _, left) in local_docs(ctx)? {
        let rel = path.strip_prefix(&ctx.home.root).map(slashed).unwrap_or_else(|_| display(&path));
        lines.extend(left.iter().map(|line| format!("⚠️ {rel}:{line} 의 `[delegate: …]` 는 이제 없는 기준이라 되새김에서 빠진다. `[shell: …]` 로 고쳐 적는다")));
    }
    Ok(lines)
}

// ── 옮긴 것 올리기 ──

/// 이전이 바꾸거나 지웠고 아직 커밋되지 않은 파일. 이번 실행이 한 일을 기억하지 않고 규칙으로 고르므로, 앞에서 올리지 못한 것도 든다. 사람이 고친 것은
/// 들지 않는다: 지워야 할 파일은 없어진 것만, 글을 바꾼 문서는 커밋된 글을 옮긴 것과 같을 때만 넣는다.
pub(crate) fn moved_files(ctx: &Ctx) -> Result<Vec<String>, PmError> {
    let root = &ctx.home.root;
    let receipt = load_install_receipt(root, ctx.out).map_err(engine)?.ok_or_else(|| engine(EngineError::new("실행 오류", format!("{INSTALL_RECEIPT_RELPATH} 가 없다"))))?;
    let mut old: Vec<String> = dropped_files(root, &receipt.harnesses)?.into_iter().map(|(rel, _)| rel).collect();
    old.extend(RETIRED_BY_V111.iter().chain(&[V1_TOOLS_REL]).chain(&crate::bridge::REMOVED_RELS).chain(&crate::bridge::ENTRY_SCRIPTS).map(|rel| rel.to_string()));
    old.extend(once_committed());
    let mut places = Vec::new();
    for rel in &old {
        // 링크 아래는 홈의 git 이 보지 않는 자리다.
        let path = at(root, rel);
        if !under_link(root, &path)? {
            places.push(path);
        }
    }
    let mut moved = Vec::new();
    for path in changed_paths(ctx, Place::Home, Some(&places))? {
        if !exists(&path)? || is_stub(&path)? {
            moved.push(path);
        }
    }
    moved.push(areas_file(&ctx.home)?);
    if committed_text(ctx, Place::Home, &at(root, crate::bridge::CURRENT_LOG_REL))?.is_none() {
        moved.extend(crate::bridge::SPLIT_LOG_RELS.iter().map(|rel| at(root, rel)));
    }
    let documents = receipt.shipped.iter().filter(|(_, entry)| matches!(entry, ShippedEntry::EntryDocument { .. })).map(|(rel, _)| (at(root, rel), rewritten as fn(&str) -> String));
    let documents = documents.chain(LOCAL_DOCS.iter().map(|name| (wiki_dir(&ctx.home).join(name), carried as fn(&str) -> String)));
    for (path, change) in documents {
        let now = match read_bytes(&path) {
            Ok(bytes) => bytes,
            Err(FsError::Io { error, .. }) if is_absent(&error) => continue,
            Err(error) => return Err(engine(error)),
        };
        // 줄 끝은 git 이 바꿀 수 있어 견주지 않는다.
        if committed_text(ctx, Place::Home, &path)?.is_some_and(|text| content_sha256(change(&text).as_bytes()) == content_sha256(&now)) {
            moved.push(path);
        }
    }
    let inside = |path: PathBuf| path.strip_prefix(root).map(slashed).map_err(|_| engine(EngineError::new("실행 오류", format!("홈 밖의 경로다: {}", display(&path)))));
    moved.into_iter().map(inside).collect()
}

/// 홈 안의 윗 폴더에 링크가 있는가.
fn under_link(root: &Path, path: &Path) -> Result<bool, PmError> {
    for folder in path.ancestors().skip(1).take_while(|folder| *folder != root) {
        match std::fs::symlink_metadata(folder) {
            Ok(metadata) if metadata_is_linklike(&metadata) => return Ok(true),
            Ok(_) => {}
            Err(error) if is_absent(&error) => {}
            Err(error) => return Err(engine(FsError::io(error, folder))),
        }
    }
    Ok(false)
}

fn rewritten(text: &str) -> String {
    rewrite_text(text).text
}

fn carried(text: &str) -> String {
    carry_local_doc(text).0
}

fn is_stub(path: &Path) -> Result<bool, PmError> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(ENTRY_STUB_SCRIPTS.contains(&name.as_str()) && is_entry_stub(&read_bytes(path).map_err(engine)?))
}

/// 옮긴 홈의 파일을 아직 커밋하지 못했는가. 커밋된 글에 1.11 의 엔진이 있고 작업 폴더에 없으면 그렇다.
pub(crate) fn home_not_committed(ctx: &Ctx) -> Result<bool, PmError> {
    let marker = at(&ctx.home.root, V1_ENGINE_INIT_REL);
    Ok(!exists(&marker)? && committed_text(ctx, Place::Home, &marker)?.is_some())
}

/// 앞에서 올리지 못한 이전의 파일. Windows 에서 비워 둔 진입 스크립트를 지운 것도 든다.
pub(crate) fn unsent_move(ctx: &Ctx) -> Result<Vec<PathBuf>, PmError> {
    if home_not_committed(ctx)? {
        return Ok(moved_files(ctx)?.iter().map(|rel| at(&ctx.home.root, rel)).collect());
    }
    let mut stubs = Vec::new();
    for name in ENTRY_STUB_SCRIPTS {
        let path = ctx.home.root.join(name);
        if !exists(&path)? && committed_text(ctx, Place::Home, &path)?.is_some_and(|text| is_entry_stub(text.as_bytes())) {
            stubs.push(path);
        }
    }
    Ok(stubs)
}

fn at(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |path, part| path.join(part))
}
