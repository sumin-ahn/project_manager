//! 1.x 이전을 다시 부르거나 이어 할 때 쓰는 것. 1.11 의 갱신이 바꾼 파일의 기록과, 원격에 올라가는 커밋의 수다. v2.1.0 에서 다리와 함께 지운다.

use crate::bridge_home::slashed;
use crate::bridge_records::engine;
use crate::ctx::Ctx;
use crate::fs::{exists, is_absent, read_bytes, read_text, write_atomic, FsError};
use crate::paths::display;
use crate::record_push::{changed_paths, commits_since, fetch_only, remote_tip, Place, RemoteTip};
use pm_core::bridge_rules::V1_UPDATED_NAME;
use pm_core::exit::{EngineError, PmError};
use pm_core::sha256::sha256_hex;
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

// ── 1.11 의 갱신이 바꾼 파일 ──

/// 홈 경로(`/`)와 갱신이 남긴 바이트의 sha256. 지운 파일은 None 이다.
type Updated = BTreeMap<String, Option<String>>;

const FILES_KEY: &str = "files";

fn record_path(ctx: &Ctx) -> PathBuf {
    ctx.home.local_dir.join(V1_UPDATED_NAME)
}

/// 지금 바이트의 sha256. 없으면 None 이다. 링크나 폴더면 바깥 None 이고 갱신의 것으로 보지 않는다.
fn digest(path: &Path) -> Result<Option<Option<String>>, PmError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(Some(sha256_hex(&read_bytes(path).map_err(engine)?)))),
        Ok(_) => Ok(None),
        Err(error) if is_absent(&error) => Ok(Some(None)),
        Err(error) => Err(engine(FsError::io(error, path))),
    }
}

fn at(ctx: &Ctx, rel: &str) -> PathBuf {
    rel.split('/').fold(ctx.home.root.clone(), |path, part| path.join(part))
}

fn load(ctx: &Ctx) -> Result<Updated, PmError> {
    let path = record_path(ctx);
    if !exists(&path).map_err(engine)? {
        return Ok(Updated::new());
    }
    let broken = |why: &str| engine(EngineError::new("값 오류", format!("1.11 의 갱신이 바꾼 파일의 기록을 읽지 못했다: {} ({why}). 이 파일을 지우고 다시 부른다", display(&path))));
    let text = read_text(&path).map_err(engine)?;
    let document = loads(&text).map_err(|error| broken(&error.to_string()))?;
    let Some(JValue::Obj(rows)) = document.get(FILES_KEY) else { return Err(broken("files 가 없다")) };
    rows.iter()
        .map(|(rel, value)| match value {
            JValue::Null => Ok((rel.clone(), None)),
            value => value.as_str().map(|sha256| (rel.clone(), Some(sha256.to_string()))).ok_or_else(|| broken(rel)),
        })
        .collect()
}

/// 커밋하지 않은 변경 가운데 1.11 이 넘긴 사람의 목록에 없는 것을, 갱신이 바꾼 파일로 적어 둔다. 앞에서 적은 것은 바이트가 그대로면 남긴다. 그때의 목록에는
/// 앞의 갱신이 바꾼 파일도 들어 있다.
pub(crate) fn remember_updated(ctx: &Ctx, listed: &[String]) -> Result<(), PmError> {
    let mut updated = Updated::new();
    for (rel, sha256) in load(ctx)? {
        if digest(&at(ctx, &rel))?.as_ref() == Some(&sha256) {
            updated.insert(rel, sha256);
        }
    }
    let theirs = |rel: &str| listed.iter().any(|item| rel == item || (item.ends_with('/') && rel.starts_with(item.as_str())));
    for path in changed_paths(ctx, Place::Home, None)? {
        let rel = path.strip_prefix(&ctx.home.root).map(slashed).unwrap_or_else(|_| display(&path));
        if theirs(&rel) {
            continue;
        }
        if let Some(sha256) = digest(&path)? {
            updated.insert(rel, sha256);
        }
    }
    let path = record_path(ctx);
    if updated.is_empty() && !exists(&path).map_err(engine)? {
        return Ok(());
    }
    let rows = updated.into_iter().map(|(rel, sha256)| (rel, sha256.map_or(JValue::Null, JValue::Str))).collect();
    let text = dumps(&JValue::Obj(vec![(FILES_KEY.to_string(), JValue::Obj(rows))]), JsonLayout::OneLine);
    std::fs::create_dir_all(&ctx.home.local_dir).map_err(|error| engine(FsError::io(error, &ctx.home.local_dir)))?;
    write_atomic(&path, format!("{text}\n").as_bytes()).map_err(engine)
}

/// 막을 파일에서 갱신이 바꾼 그대로인 것을 뺀다. 그 뒤에 사람이 고친 것은 바이트가 달라 남는다. git 이 폴더 하나로 말한 것은 그 아래의 변경이 모두 갱신의 것일
/// 때만 뺀다.
pub(crate) fn without_updated(ctx: &Ctx, blocked: Vec<String>) -> Result<Vec<String>, PmError> {
    if blocked.is_empty() {
        return Ok(blocked);
    }
    let updated = load(ctx)?;
    let same = |rel: &str| -> Result<bool, PmError> {
        let Some(sha256) = updated.get(rel) else { return Ok(false) };
        Ok(digest(&at(ctx, rel))?.as_ref() == Some(sha256))
    };
    let mut left = Vec::new();
    for rel in blocked {
        let files: BTreeSet<String> = match rel.strip_suffix('/') {
            Some(folder) => changed_paths(ctx, Place::Home, Some(&[at(ctx, folder)]))?.iter().filter_map(|path| path.strip_prefix(&ctx.home.root).ok().map(slashed)).collect(),
            None => [rel.clone()].into(),
        };
        let mut ours = !files.is_empty();
        for file in &files {
            ours = ours && same(file)?;
        }
        if !ours {
            left.push(rel);
        }
    }
    Ok(left)
}

// ── 올라가는 커밋 ──

/// 이전이 올리는 자리들. 처음의 원격을 기억해 두었다가 끝에 올린 수를 센다.
pub(crate) struct Uploads(Vec<(&'static str, Place, RemoteTip)>);

impl Uploads {
    /// 처음의 원격. `fetch` 면 먼저 받아 본다. 닿지 못하면 마지막으로 본 원격에서 센다. 올리기가 그 까닭을 말한다.
    pub(crate) fn open(ctx: &Ctx, fetch: bool) -> Result<Uploads, PmError> {
        let mut places = vec![("PM 홈", Place::Home)];
        if crate::board_git::enabled(&ctx.home, ctx.env)? {
            places.push(("board", Place::Board));
        }
        let mut found = Vec::new();
        for (name, place) in places {
            if fetch {
                match fetch_only(ctx, place) {
                    Ok(()) | Err(PmError::Reject(_)) => {}
                    Err(error) => return Err(error),
                }
            }
            if let Some(tip) = remote_tip(ctx, place)? {
                found.push((name, place, tip));
            }
        }
        Ok(Uploads(found))
    }

    /// 사람이 올리지 않은 커밋이 있으면 수와 올릴 곳을 바로 알린다.
    pub(crate) fn tell_unsent(&self, ctx: &Ctx) -> Result<(), PmError> {
        let mut counts = Vec::new();
        for (name, place, tip) in &self.0 {
            let count = commits_since(ctx, *place, tip, "HEAD")?;
            if count > 0 {
                counts.push(format!("{name} {count}개({})", tip.branch));
            }
        }
        if !counts.is_empty() {
            ctx.out.line(&format!("[알림] 올리지 않은 커밋도 함께 올린다: {}", counts.join(", ")));
        }
        ctx.out.flush();
        Ok(())
    }

    /// 끝 안내의 줄들. 커밋이 끝인 홈이면 `note` 가 까닭이고, 커밋한 것이 없으면 줄이 없다.
    pub(crate) fn done_lines(&self, ctx: &Ctx, note: &str) -> Result<Vec<String>, PmError> {
        let (mut home, mut board) = (None, None);
        for (_, place, tip) in &self.0 {
            let count = commits_since(ctx, *place, tip, &tip.tracking)?;
            let (slot, whose) = if *place == Place::Home { (&mut home, "PM 홈의") } else { (&mut board, "board 의") };
            *slot = (count > 0).then(|| format!("{whose} 커밋 {count}개({})", tip.branch));
        }
        Ok(match (home, board) {
            (Some(home), board) => vec![format!("  - 바뀐 파일을 커밋하고 올렸다: {}", std::iter::once(home).chain(board).collect::<Vec<_>>().join(", "))],
            (None, board) => (!note.is_empty()).then(|| format!("  - 바뀐 파일을 커밋했다{note}")).into_iter().chain(board.map(|board| format!("  - 올렸다: {board}"))).collect(),
        })
    }
}
