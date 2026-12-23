//! 접두·ID 고쳐 쓰기 경로 — `reid`, `prefix rename`·`strip`·`merge` 가 함께 쓴다 (Python `cli/board_prefix.py` 의 `_prefix_relabel`,
//! `rewrite_refs`, `collect_rewrite_targets`, `_plan_file_renames`, `_plan_rounds_dir_renames`).
//!
//! board plan 이 쓰기 전 확인 → 맵 다시 만들기 → 이름 바꾸기 계획 → 대상 자리 확인을 하고 티켓과 라운드를 새 이름으로 쓴다. 그 맵으로 홈
//! plan 이 PM 홈의 문서를 고친다. 두 저장소가 함께 올라가고, 어느 파일이든 쓰지 못하면 모두 처음과 같다. 계획과 대상은 이름 순이다
//! (Python 은 디렉터리 읽기 순서, 다른 동작 12).

use crate::ctx::Ctx;
use crate::fs::{file_identity_nofollow, is_absent, read_text_keep_newlines, write_atomic, FsError};
use crate::paths::{display, tickets_dir};
use crate::record_push::{hold_lines, push_board_and_home, say_lines, Edits, Lines, Planned};
use crate::stores::rounds_dir_for_ticket;
use crate::ticket_store::{canonical_ticket_id, sorted_glob};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::home::Home;
use pm_core::prefix_rules::{map_get, rewrite_ids, scale_line, IdMap};
use pm_core::ticket_rules::{ticket_id_from_filename, STATUS_DIRS};
use std::path::{Path, PathBuf};

/// 고쳐 쓰기 대상 확장자.
const REWRITE_SUFFIX: &str = ".md";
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

/// 그 이름에 무엇이든(끊긴 링크 포함) 있는가 — 링크를 따라가지 않는다. 없음은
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

/// 새 글과 그것을 둘 자리.
pub type Rewritten = Vec<(PathBuf, Vec<u8>)>;

/// `rewrite_refs(root, id_map, …)` — 대상마다 고친 글을 모으고 규모를 센다. 쓰지는 않는다. 읽지 못한 파일은 경고 뒤 건너뛴다.
pub fn rewrite_refs(ctx: &Ctx, edits: &mut Edits, targets: &[PathBuf], id_map: &IdMap) -> Result<(RewriteScale, Rewritten), PmError> {
    let mut referenced: Vec<String> = Vec::new();
    let mut scale = RewriteScale::default();
    let mut rewritten = Vec::new();
    for path in targets {
        let text = match read_rewritable(path) {
            Ok(text) => text,
            Err(kind) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                ctx.out.err_line(&format!("  ⚠ rewrite skip {name} — 읽기 실패({kind}): 참조가 남을 수 있으니 수동 확인."));
                continue;
            }
        };
        if rewrite_ids(&text, id_map).1.is_empty() {
            continue;
        }
        // 고칠 글은 편집이 기억하는 바탕에서 만든다.
        let base = edits.read(path)?.unwrap_or_default();
        let (new_text, counts) = rewrite_ids(&String::from_utf8_lossy(&base), id_map);
        for (old, n) in &counts {
            if !referenced.contains(old) {
                referenced.push(old.clone());
            }
            scale.refs += n;
        }
        scale.files += 1;
        rewritten.push((path.clone(), new_text.into_bytes()));
    }
    scale.ids = referenced.len();
    Ok((scale, rewritten))
}

/// `_plan_file_renames` — 상태 폴더의 티켓 가운데 맵에 든 것의 새 파일 이름(이름 순). 본문을 읽지 못하는 티켓은 경고 뒤
/// 이름을 둔다(본문 고쳐 쓰기도 건너뛰므로).
fn plan_file_renames(ctx: &Ctx, id_map: &IdMap) -> Result<Vec<Rename>, EngineError> {
    let home = &ctx.home;
    let mut renames = Vec::new();
    let dirs = STATUS_DIRS.iter().map(|status| tickets_dir(home).join(status));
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

fn walk_files(dir: &Path, found: &mut Vec<PathBuf>) -> Result<(), EngineError> {
    let failed = |error| EngineError::from(FsError::io(error, dir));
    for entry in std::fs::read_dir(dir).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        if entry.file_type().map_err(failed)?.is_dir() {
            walk_files(&entry.path(), found)?;
        } else {
            found.push(entry.path());
        }
    }
    Ok(())
}

/// 라운드 폴더의 이름 바꾸기를 파일마다의 이름 바꾸기로 편다.
fn per_file(rounds: &[Rename]) -> Result<Vec<Rename>, EngineError> {
    let mut renames = Vec::new();
    for (src, dst) in rounds {
        let mut files = Vec::new();
        walk_files(src, &mut files)?;
        renames.extend(files.into_iter().map(|file| {
            let moved = dst.join(file.strip_prefix(src).expect("그 폴더 아래의 파일이다"));
            (file, moved)
        }));
    }
    Ok(renames)
}

/// 계획 밖의 무엇이 새 이름의 자리를 차지하면 거절 글. 대소문자만 바꾼 이름은 옛 파일 자신이라 걸리지 않는다.
fn occupied_rejection(renames: &[Rename]) -> Result<Option<String>, EngineError> {
    let mut taken = Vec::new();
    for (src, dst) in renames {
        if !occupied(dst)? || renames.iter().any(|(planned, _)| planned == dst) {
            continue;
        }
        let identity = |path: &Path| file_identity_nofollow(path).map_err(|error| EngineError::from(FsError::io(error, path)));
        if identity(src)? != identity(dst)? {
            taken.push(dst.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default());
        }
    }
    let sample = taken.iter().take(OCCUPIED_SAMPLE).cloned().collect::<Vec<_>>().join(", ");
    Ok((!taken.is_empty()).then(|| {
        format!("[중단] rename 대상 경로가 이미 존재({sample}) — 덮어쓰기 방지 위해 적용 전 abort(쓰기 0). 보드 상태 재확인 후 재시도.")
    }))
}

/// board 몫의 결과. 홈 몫이 이 맵으로 문서를 고친다.
struct BoardPart {
    id_map: IdMap,
    scale: RewriteScale,
    renames: usize,
}

/// 티켓 폴더 아래의 글과 이름을 새 ID 로.
fn board_part(ctx: &Ctx, edits: &mut Edits, targets: &[PathBuf], id_map: IdMap) -> Result<Result<BoardPart, String>, PmError> {
    let mut renames = plan_file_renames(ctx, &id_map)?;
    renames.sort();
    let rounds = plan_rounds_dir_renames(&ctx.home, &renames)?;
    if let Some(text) = occupied_rejection(&[renames.clone(), rounds.clone()].concat())? {
        return Ok(Err(text));
    }
    let moves = [renames.clone(), per_file(&rounds)?].concat();
    let (scale, mut rewritten) = rewrite_refs(ctx, edits, targets, &id_map)?;
    for (src, _) in &moves {
        if !rewritten.iter().any(|(path, _)| path == src) {
            rewritten.push((src.clone(), edits.read(src)?.unwrap_or_default()));
        }
    }
    // 번호를 맞바꾸면 한 파일의 새 자리가 다른 파일의 옛 자리다. 모두 읽은 뒤에 지우고, 지운 뒤에 쓴다.
    for (src, _) in &moves {
        edits.remove(src)?;
    }
    for (path, bytes) in rewritten {
        let to = moves.iter().find(|(src, _)| *src == path).map_or(path, |(_, dst)| dst.clone());
        edits.write(&to, bytes)?;
    }
    Ok(Ok(BoardPart { id_map, scale, renames: renames.len() }))
}

/// `_prefix_relabel` — 맵을 적용하는 공통 경로. 반환은 종료. `build_map` 과 `pre_write_check` 는 원격을 받아 다시 짤 때마다 불린다.
/// 받은 출력기에 쓴 줄은 마지막 부름의 것만 나온다.
pub fn prefix_relabel(
    ctx: &Ctx,
    plan: &RelabelPlan,
    build_map: &mut dyn FnMut(&Ctx) -> Result<MapOutcome, PmError>,
    pre_write_check: Option<&dyn Fn(&Ctx) -> Result<(), PmError>>,
) -> Result<Exit, PmError> {
    let title = format!("{} {}", plan.op, plan.label);
    let tickets = tickets_dir(&ctx.home);
    let split_targets = || -> Result<(Vec<PathBuf>, Vec<PathBuf>), EngineError> {
        Ok(collect_rewrite_targets(&ctx.home.root.join(".project_manager"))?.into_iter().partition(|path| path.starts_with(&tickets)))
    };
    if plan.dry_run {
        let id_map = match build_map(ctx)? {
            MapOutcome::Map(id_map) => id_map,
            MapOutcome::Stop(exit) => return Ok(exit),
        };
        let (board, home) = split_targets()?;
        let (one, _) = rewrite_refs(ctx, &mut Edits::in_repo(&ctx.home.root), &[board, home].concat(), &id_map)?;
        let renames = plan_file_renames(ctx, &id_map)?.len();
        ctx.out.line(&format!("[dry-run] {title} — {}", scale_line(id_map.len(), one.refs, one.files, renames)));
        ctx.out.line("[dry-run] 쓰기 0 — 적용하려면 --dry-run 없이 재실행.");
        if let Some(notice) = &plan.preview_notice {
            ctx.out.line(notice);
        }
        return Ok(Exit::Success);
    }
    let mut documents = RewriteScale::default();
    // git 이 무시하는 문서(`pm_state.md` 등)는 올릴 수 없다. 올린 뒤에 이 PC 의 파일을 다시 읽어 고친다.
    let mut unshared: Vec<PathBuf> = Vec::new();
    let (mut board_lines, mut home_lines): (Lines, Lines) = Default::default();
    let recorded = push_board_and_home(
        ctx,
        &mut |edits| hold_lines(ctx, &mut board_lines, |ctx| {
            if let Some(check) = pre_write_check {
                check(ctx)?;
            }
            let id_map = match build_map(ctx)? {
                MapOutcome::Map(id_map) => id_map,
                MapOutcome::Stop(exit) => return Ok(Planned::Stop(exit)),
            };
            Ok(match board_part(ctx, edits, &split_targets()?.0, id_map)? {
                Ok(done) => Planned::Go { message: title.clone(), done },
                Err(text) => {
                    ctx.out.err_line(&text);
                    Planned::Stop(Exit::Rejected)
                }
            })
        }),
        &mut |board: &BoardPart, edits| hold_lines(ctx, &mut home_lines, |ctx| {
            let (scale, rewritten) = rewrite_refs(ctx, edits, &split_targets()?.1, &board.id_map)?;
            let paths: Vec<PathBuf> = rewritten.iter().map(|(path, _)| path.clone()).collect();
            let ignored = edits.ignored(ctx.git, &paths)?;
            (documents, unshared) = (scale, ignored);
            rewritten.into_iter().filter(|(path, _)| !unshared.contains(path)).try_for_each(|(path, bytes)| edits.write(&path, bytes))
        }),
    );
    say_lines(ctx, board_lines);
    say_lines(ctx, home_lines);
    let recorded = match recorded? {
        Ok(recorded) => recorded,
        Err(exit) => return Ok(exit),
    };
    let BoardPart { id_map, scale, renames } = recorded.done;
    for (path, bytes) in rewrite_refs(ctx, &mut Edits::in_repo(&ctx.home.root), &unshared, &id_map)?.1 {
        write_atomic(&path, &bytes).map_err(fs_engine)?;
    }
    let line = scale_line(id_map.len(), scale.refs + documents.refs, scale.files + documents.files, renames);
    ctx.out.line(&format!("{title} — {line} 적용 완료.{}", recorded.note));
    Ok(Exit::Success)
}

#[cfg(test)]
mod tests {
    //! Python `test_board_prefix_cli.py` 의 이름 바꾸기 계획(비공개 함수) 시험(명령으로는 닿지 않는 갈래: 접두 스캔이 못 읽는 티켓을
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
