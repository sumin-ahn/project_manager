//! 접두·ID 고쳐 쓰기 경로 — `reid`, `prefix rename`·`strip`·`merge` 가 함께 쓴다 (Python `cli/board_prefix.py` 의 `_prefix_relabel`,
//! `rewrite_refs`, `collect_rewrite_targets`, `_plan_file_renames`, `_plan_rounds_dir_renames`, `_apply_file_renames`).
//!
//! 적용은 board git 잠금 다음 board 잠금 안에서 한다: 쓰기 전 확인 → 맵 다시 만들기 → 이름 바꾸기 계획 → 계획 밖 파일의 대상 점유
//! 확인(점유면 쓰기 0 거절) → 되돌리는 법 줄 → 본문 고쳐 쓰기 → 두 단계 이름 바꾸기 → 대시보드 → board git 범위 커밋. 도중에
//! 실패하면 되돌리지 않고 엔진 오류로 끝난다(되돌리는 법 줄은 첫 쓰기 전에 이미 나갔다, 다른 동작 13). 계획과 대상은 이름 순이다
//! (Python 은 디렉터리 읽기 순서, 다른 동작 12).

use crate::board_dashboard::refresh_board_locked;
use crate::board_git::{self, board_git_lock, stage_and_commit};
use crate::ctx::Ctx;
use crate::fs::{board_lock, is_absent, read_text_keep_newlines, write_atomic, FsError};
use crate::git::BOARD_GIT_TIMEOUT;
use crate::paths::{display, drafts_dir, rel_to_repo, tickets_dir};
use crate::stores::rounds_dir_for_ticket;
use crate::ticket_store::{canonical_ticket_id, rename_refusing_existing, sorted_glob};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::prefix_rules::{map_get, rewrite_ids, scale_line, IdMap};
use pm_core::ticket_rules::{ticket_id_from_filename, STATUS_DIRS};
use pm_pycompat::pyfmt::{py_splitlines, py_strip};
use std::path::{Path, PathBuf};

/// 고쳐 쓰기 대상 확장자.
const REWRITE_SUFFIX: &str = ".md";
/// 백업 rev 를 줄에 싣는 길이.
const BACKUP_REV_SHOWN: usize = 12;
/// 대상 점유 견본 수.
const OCCUPIED_SAMPLE: usize = 5;

/// 맵 만들기의 결과 — 맵이거나, 글을 이미 내고 그 종료로 끝냄(맵 없음 0, OLD 없음 2).
pub enum MapOutcome {
    Map(IdMap),
    Stop(Exit),
}

/// 고쳐 쓰기 한 번의 이름 — `{op} {label}`, dry-run, dry-run 끝 안내 줄.
pub struct RelabelPlan {
    pub op: String,
    pub label: String,
    pub dry_run: bool,
    pub preview_notice: Option<String>,
}

/// 고쳐 쓰기 규모 — 바뀐 옛 ID 수, 바꾼 참조 수, 고친 파일 수.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RewriteScale {
    pub ids: usize,
    pub refs: usize,
    pub files: usize,
}

/// 이름 바꾸기 계획 하나(원본, 대상).
type Rename = (PathBuf, PathBuf);

fn fs_engine(error: FsError) -> EngineError {
    error.into()
}

/// 그 이름에 무엇이든(끊긴 링크 포함) 있는가 — 링크를 따라가지 않는다(이름 바꾸기 `rename_refusing_existing` 과 같은 기준). 없음은
/// `NotFound`·`NotADirectory` 뿐.
fn occupied(path: &Path) -> Result<bool, EngineError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(FsError::Io { error, path: Some(display(path)), path2: None }.into()),
    }
}

/// 이름이 `*.md` 인가(Windows 는 대소문자를 가리지 않는다, Python glob 과 같다).
fn is_rewrite_name(name: &str) -> bool {
    if cfg!(windows) { name.to_lowercase().ends_with(REWRITE_SUFFIX) } else { name.ends_with(REWRITE_SUFFIX) }
}

/// `rglob("*.md")` — 폴더 링크는 따라가지 않고 이름 순으로 내려간다.
fn walk_markdown(dir: &Path, found: &mut Vec<PathBuf>) -> Result<(), EngineError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if is_absent(&error) => return Ok(()),
        Err(error) => return Err(FsError::Io { error, path: Some(display(dir)), path2: None }.into()),
    };
    let mut children = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| FsError::Io { error, path: Some(display(dir)), path2: None })?;
        let file_type = entry.file_type().map_err(|error| FsError::Io { error, path: Some(display(&entry.path())), path2: None })?;
        children.push((entry.file_name().to_string_lossy().into_owned(), entry.path(), file_type.is_dir()));
    }
    children.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, path, is_dir) in children {
        if is_rewrite_name(&name) {
            found.push(path.clone());
        }
        if is_dir {
            walk_markdown(&path, found)?;
        }
    }
    Ok(())
}

/// `collect_rewrite_targets(root)` — `<root>/board/tickets`, `<root>/wiki`, `<root>/log` 아래 `*.md`(있는 폴더만, 겹치면 처음 것).
pub fn collect_rewrite_targets(pm_dir: &Path) -> Result<Vec<PathBuf>, EngineError> {
    let mut files = Vec::new();
    for sub in [pm_dir.join("board").join("tickets"), pm_dir.join("wiki"), pm_dir.join("log")] {
        if crate::fs::is_dir(&sub).map_err(fs_engine)? {
            walk_markdown(&sub, &mut files)?;
        }
    }
    let mut unique: Vec<PathBuf> = Vec::new();
    for file in files {
        if !unique.contains(&file) {
            unique.push(file);
        }
    }
    Ok(unique)
}

/// 고쳐 쓰기 읽기(줄바꿈 번역 없이, UTF-8 엄격). 실패는 경고에 쓸 예외 이름과 함께.
fn read_rewritable(path: &Path) -> Result<String, &'static str> {
    read_text_keep_newlines(path).map_err(|error| error.type_name())
}

/// `rewrite_refs(root, id_map, dry_run=, changed_paths=)` — 대상마다 고쳐 쓰고 규모를 센다. 읽지 못한 파일은 경고 뒤 건너뛴다.
/// 쓰기는 원자 교체다(Python 은 제자리 쓰기, 다른 동작 8).
pub fn rewrite_refs(
    ctx: &Ctx,
    targets: &[PathBuf],
    id_map: &IdMap,
    dry_run: bool,
    changed: &mut Vec<PathBuf>,
) -> Result<RewriteScale, EngineError> {
    let mut referenced: Vec<String> = Vec::new();
    let mut scale = RewriteScale::default();
    for path in targets {
        let text = match read_rewritable(path) {
            Ok(text) => text,
            Err(kind) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                ctx.out.err_line(&format!("  ⚠ rewrite skip {name} — 읽기 실패({kind}): 참조가 남을 수 있으니 수동 확인."));
                continue;
            }
        };
        let (new_text, counts) = rewrite_ids(&text, id_map);
        if counts.is_empty() {
            continue;
        }
        for (old, n) in &counts {
            if !referenced.contains(old) {
                referenced.push(old.clone());
            }
            scale.refs += n;
        }
        scale.files += 1;
        changed.push(path.clone());
        if !dry_run {
            write_atomic(path, new_text.as_bytes()).map_err(fs_engine)?;
        }
    }
    scale.ids = referenced.len();
    Ok(scale)
}

/// `_plan_file_renames` — 상태 폴더와 `.drafts` 의 티켓 가운데 맵에 든 것의 새 파일 이름(이름 순). 본문을 읽지 못하는 티켓은 경고 뒤
/// 이름을 둔다(본문 고쳐 쓰기도 건너뛰므로).
fn plan_file_renames(ctx: &Ctx, id_map: &IdMap) -> Result<Vec<Rename>, EngineError> {
    let home = &ctx.home;
    let mut renames = Vec::new();
    let dirs = STATUS_DIRS.iter().map(|status| tickets_dir(home).join(status)).chain([drafts_dir(home)]);
    for dir in dirs {
        for path in sorted_glob(&dir, "T-*.md")? {
            let name = path.file_name().expect("glob 이 돌려준 이름").to_string_lossy().into_owned();
            let tid = match canonical_ticket_id(&path)? {
                Some(tid) if name.starts_with(&tid) => Some(tid),
                _ => ticket_id_from_filename(&name),
            };
            let Some(tid) = tid else { continue };
            let Some(new_id) = map_get(id_map, &tid) else { continue };
            if read_rewritable(&path).is_err() {
                ctx.out.err_line(&format!(
                    "  ⚠ rename skip {name} — 본문 rewrite 불가(비-UTF-8/읽기 실패): 파일명↔content id 불일치 방지 위해 파일명 유지. 수동 확인."
                ));
                continue;
            }
            let new_name = format!("{new_id}{}", &name[tid.len()..]);
            renames.push((path.clone(), path.with_file_name(new_name)));
        }
    }
    Ok(renames)
}

/// `_plan_rounds_dir_renames` — 이름이 바뀌는 티켓의 라운드 폴더도 새 ID 로.
fn plan_rounds_dir_renames(home: &Home, renames: &[Rename]) -> Result<Vec<Rename>, EngineError> {
    let tickets = tickets_dir(home);
    let rounds_error = |error: pm_core::round_rules::RoundsError| EngineError::new("RoundsError", error.0);
    let mut plans = Vec::new();
    for (src, dst) in renames {
        let id_of = |path: &Path| path.file_name().and_then(|name| ticket_id_from_filename(&name.to_string_lossy()));
        let (Some(old_id), Some(new_id)) = (id_of(src), id_of(dst)) else { continue };
        if old_id == new_id {
            continue;
        }
        let src_dir = rounds_dir_for_ticket(&old_id, &tickets).map_err(rounds_error)?;
        if crate::fs::is_dir(&src_dir).map_err(fs_engine)? {
            plans.push((src_dir, rounds_dir_for_ticket(&new_id, &tickets).map_err(rounds_error)?));
        }
    }
    Ok(plans)
}

/// 첫 단계 임시 이름 — `i` 번째 원본 옆의 `.relabel-{i}.tmp`. 이름 바꾸기와 점유 확인이 함께 쓴다.
fn staged_names(renames: &[Rename]) -> Vec<PathBuf> {
    renames.iter().enumerate().map(|(i, (src, _))| src.with_file_name(format!(".relabel-{i}.tmp"))).collect()
}

/// `_apply_file_renames` — 모두 `.relabel-{i}.tmp` 로 옮긴 뒤 대상으로(번호 맞바꿈에서도 잃지 않는다). 두 단계 모두 대상이 있으면 거절한다.
fn apply_renames(renames: &[Rename]) -> Result<(), EngineError> {
    let mut staged = Vec::with_capacity(renames.len());
    for ((src, dst), tmp) in renames.iter().zip(staged_names(renames)) {
        rename_refusing_existing(src, &tmp).map_err(fs_engine)?;
        staged.push((tmp, dst));
    }
    for (tmp, dst) in staged {
        rename_refusing_existing(&tmp, dst).map_err(fs_engine)?;
    }
    Ok(())
}

/// `_home_git_status_porcelain` — 홈 git 의 미커밋 변경. git 이 없거나 홈이 저장소가 아니거나 실패하면 엔진 오류(다른 동작 10).
fn home_dirty_count(ctx: &Ctx) -> Result<usize, EngineError> {
    let args = ["status", "--porcelain"];
    let output = ctx.git.run(&ctx.home.root, &args, &[], Some(BOARD_GIT_TIMEOUT))?;
    if output.code != 0 {
        return Err(crate::git::called_process_error(&ctx.home.root, &args, &output));
    }
    Ok(py_splitlines(&output.stdout, false).iter().filter(|line| !py_strip(line).is_empty()).count())
}

/// 잠금 안 적용의 결과.
enum Applied {
    Stop(Exit),
    Done { ids: usize, scale: RewriteScale, renames: usize },
}

/// 되돌리는 법 줄 — board git 이면 백업 rev(있을 때만), 아니면 홈 git 안내.
fn revert_line(board_git_on: bool, backup_rev: Option<&str>) -> Option<String> {
    if !board_git_on {
        return Some("  legacy(board-git 미분리) — board 변경은 홈 git 에 함께 있다. 되돌리려면 홈 git 으로 revert.".to_string());
    }
    backup_rev.map(|rev| {
        let shown: String = rev.chars().take(BACKUP_REV_SHOWN).collect();
        format!("  board-git 백업 rev(되돌리려면 `git -C .project_manager/board reset --hard {shown}`)")
    })
}

/// `_prefix_relabel` — 맵을 적용하는 공통 경로. 반환은 종료.
pub fn prefix_relabel(
    ctx: &Ctx,
    plan: &RelabelPlan,
    build_map: &mut dyn FnMut() -> Result<MapOutcome, PmError>,
    pre_write_check: Option<&dyn Fn() -> Result<(), PmError>>,
) -> Result<Exit, PmError> {
    let pm_dir = ctx.home.root.join(".project_manager");
    let title = format!("{} {}", plan.op, plan.label);
    if plan.dry_run {
        let id_map = match build_map()? {
            MapOutcome::Map(id_map) => id_map,
            MapOutcome::Stop(exit) => return Ok(exit),
        };
        let scale = rewrite_refs(ctx, &collect_rewrite_targets(&pm_dir)?, &id_map, true, &mut Vec::new())?;
        let renames = plan_file_renames(ctx, &id_map)?.len();
        ctx.out.line(&format!("[dry-run] {title} — {}", scale_line(id_map.len(), scale.refs, scale.files, renames)));
        ctx.out.line("[dry-run] 쓰기 0 — 적용하려면 --dry-run 없이 재실행.");
        if let Some(notice) = &plan.preview_notice {
            ctx.out.line(notice);
        }
        return Ok(Exit::Success);
    }
    let dirty = home_dirty_count(ctx)?;
    if dirty > 0 {
        ctx.out.line(&format!(
            "  ⓘ 홈 git 에 무관한 미커밋 변경 {dirty}건 — relabel 이 만진 파일과 뒤섞여 보이니 리뷰 시 유의하라(차단하지 않는다). 이 명령은 자기가 만진 경로만 커밋한다."
        ));
    }
    let board_git_on = board_git::enabled(&ctx.home, ctx.env)?;
    let backup_rev = if board_git_on { board_git::head(ctx.git, &ctx.home)? } else { None };
    let applied = board_git_lock(&ctx.home, ctx.env, || {
        board_lock(&ctx.home, || apply_locked(ctx, &pm_dir, &title, board_git_on, backup_rev.as_deref(), build_map, pre_write_check))
    })?;
    match applied {
        Applied::Stop(exit) => Ok(exit),
        Applied::Done { ids, scale, renames } => {
            ctx.out.line(&format!("{title} — {} 적용 완료.", scale_line(ids, scale.refs, scale.files, renames)));
            Ok(Exit::Success)
        }
    }
}

/// 점유 확인 — 계획 밖의 무엇이 최종 대상이나 첫 단계 임시 이름을 차지하면 거절 글. 최종 대상만 걸리면 Python 과 같은 글(이름 앞 다섯),
/// 임시 이름이 걸리면 걸린 경로를 모두 적고 앞선 실패의 잔여일 수 있다는 안내를 붙인다(Python 은 덮어쓴다, 다른 동작).
fn occupied_rejection(ctx: &Ctx, all: &[Rename]) -> Result<Option<String>, EngineError> {
    let planned: Vec<&PathBuf> = all.iter().map(|(src, _)| src).collect();
    let mut targets = Vec::new();
    for (_, dst) in all {
        if occupied(dst)? && !planned.contains(&dst) {
            targets.push(dst.clone());
        }
    }
    let mut temps = Vec::new();
    for tmp in staged_names(all) {
        if occupied(&tmp)? && !planned.contains(&&tmp) {
            temps.push(tmp);
        }
    }
    if temps.is_empty() {
        if targets.is_empty() {
            return Ok(None);
        }
        let names: Vec<String> = targets.iter().map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
        let sample = names.iter().take(OCCUPIED_SAMPLE).cloned().collect::<Vec<_>>().join(", ");
        return Ok(Some(format!(
            "[중단] rename 대상 경로가 이미 존재({sample}) — 덮어쓰기 방지 위해 적용 전 abort(쓰기 0). 보드 상태 재확인 후 재시도."
        )));
    }
    let shown: Vec<String> = targets.iter().chain(&temps).map(|path| rel_to_repo(&ctx.home, path)).collect();
    Ok(Some(format!(
        "[중단] rename 대상 경로가 이미 존재({}) — 덮어쓰기 방지 위해 적용 전 abort(쓰기 0). 임시 이름(.relabel-N.tmp)은 앞선 실패가 남긴 파일일 수 있다 — 내용을 확인한 뒤 지우고(티켓이면 제 이름으로 되돌리고) 다시 실행하라.",
        shown.join(", ")
    )))
}

/// 잠금 안 적용 — board git 잠금과 board 잠금 보유 전제.
fn apply_locked(
    ctx: &Ctx,
    pm_dir: &Path,
    title: &str,
    board_git_on: bool,
    backup_rev: Option<&str>,
    build_map: &mut dyn FnMut() -> Result<MapOutcome, PmError>,
    pre_write_check: Option<&dyn Fn() -> Result<(), PmError>>,
) -> Result<Applied, PmError> {
    if let Some(check) = pre_write_check {
        check()?;
    }
    let id_map = match build_map()? {
        MapOutcome::Map(id_map) => id_map,
        MapOutcome::Stop(exit) => return Ok(Applied::Stop(exit)),
    };
    let mut renames = plan_file_renames(ctx, &id_map)?;
    renames.sort();
    let rounds = plan_rounds_dir_renames(&ctx.home, &renames)?;
    let all: Vec<Rename> = renames.iter().chain(&rounds).cloned().collect();
    if let Some(text) = occupied_rejection(ctx, &all)? {
        ctx.out.err_line(&text);
        return Ok(Applied::Stop(Exit::Rejected));
    }
    // 되돌리는 법은 첫 쓰기 전에 낸다 — 도중 실패에도 화면에 있다.
    if let Some(line) = revert_line(board_git_on, backup_rev) {
        ctx.out.line(&line);
    }
    let mut touched = Vec::new();
    let scale = rewrite_refs(ctx, &collect_rewrite_targets(pm_dir)?, &id_map, false, &mut touched)?;
    apply_renames(&all)?;
    for (src, dst) in all {
        touched.push(src);
        touched.push(dst);
    }
    refresh_board_locked(&ctx.home, ctx.clock, ctx.out)?;
    if board_git_on {
        stage_and_commit(ctx.git, &ctx.home, ctx.out, title, &touched, &mut Vec::new(), None).map_err(|e| e.into_engine())?;
    }
    Ok(Applied::Done { ids: id_map.len(), scale, renames: renames.len() })
}

#[cfg(test)]
mod tests {
    //! Python `test_board_prefix_cli.py` 의 이름 바꾸기 계획·적용(비공개 함수) 시험 둘(명령으로는 닿지 않는 갈래: 접두 스캔이 못 읽는 티켓을
    //! 먼저 거절한다). 공개 함수(`collect_rewrite_targets`·`rewrite_refs`)의 시험은 `tests/relabel.rs` 에 있다.
    use super::*;
    use crate::board_git::testhome::{captured, hermetic_env};
    use crate::git::RealGit;
    use crate::paths::home_at;
    use crate::tempdir::TempDir;
    use crate::worktree_git::slot_fixture::FIXED_CLOCK;

    struct Fixture {
        _dir: TempDir,
        root: PathBuf,
        env: crate::env::Env,
    }

    impl Fixture {
        fn new() -> Fixture {
            let dir = TempDir::new();
            let root = dir.path().join("proj");
            for status in ["open", "claimed", "blocked", "done"] {
                std::fs::create_dir_all(root.join(".project_manager/wiki/tickets").join(status)).unwrap();
            }
            let env = hermetic_env(dir.path());
            Fixture { _dir: dir, root, env }
        }

        fn open(&self) -> PathBuf {
            self.root.join(".project_manager/wiki/tickets/open")
        }

        fn seed(&self, tid: &str) -> PathBuf {
            let path = self.open().join(format!("{tid}-slug.md"));
            std::fs::write(&path, format!("---\nid: {tid}\ntitle: t\nstatus: open\n---\n# {tid} — t\n")).unwrap();
            path
        }
    }

    fn map(pairs: &[(&str, &str)]) -> IdMap {
        pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut found: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        found.sort();
        found
    }

    #[test]
    fn apply_file_renames_survives_swap() {
        let fixture = Fixture::new();
        let a = fixture.seed("T-foo-001");
        let b = fixture.seed("T-foo-002");
        apply_renames(&[(a.clone(), a.with_file_name("T-foo-002-slug.md")), (b.clone(), b.with_file_name("T-foo-001-slug.md"))]).unwrap();
        assert_eq!(names(&fixture.open()), ["T-foo-001-slug.md", "T-foo-002-slug.md"]);
        assert!(std::fs::read_to_string(fixture.open().join("T-foo-001-slug.md")).unwrap().contains("id: T-foo-002"));
    }

    #[test]
    fn plan_file_renames_excludes_unrewritable_ticket() {
        let fixture = Fixture::new();
        fixture.seed("T-foo-001");
        std::fs::write(fixture.open().join("T-foo-002-slug.md"), b"\xff\xfe id: T-foo-002 \x00\x80").unwrap();
        let git = RealGit::new(&fixture.env).unwrap();
        let (out, err) = captured();
        let ctx = Ctx { home: home_at(&fixture.root, None, None).unwrap(), cwd: &fixture.root, env: &fixture.env, git: &git, out: &out, clock: &FIXED_CLOCK };
        let renames = plan_file_renames(&ctx, &map(&[("T-foo-001", "T-bar-001"), ("T-foo-002", "T-bar-002")])).unwrap();
        let got: Vec<(String, String)> =
            renames.iter().map(|(s, d)| (s.file_name().unwrap().to_string_lossy().into(), d.file_name().unwrap().to_string_lossy().into())).collect();
        assert_eq!(got, [("T-foo-001-slug.md".to_string(), "T-bar-001-slug.md".to_string())]);
        assert!(err.text().contains("rename skip") && err.text().contains("T-foo-002"), "{}", err.text());
    }
}
