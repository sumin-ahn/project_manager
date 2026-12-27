//! 1.x 이전에서 두 PC 가 같은 번호를 쓴 초안. 1.11 의 초안은 그 PC 에만 있어 번호가 겹칠 수 있다. v2.1.0 에서 다리와 함께 지운다.
//!
//! board 를 합치기 앞에 원격을 보고, 다른 티켓이 번호를 쓰면 이 PC 의 초안을 안 쓴 번호로 바꾼다. 그 초안의 라운드와 묶음 기록, 초안을 가리키는 이 PC 만의 글도
//! 함께 바꾼다. 초안의 파일은 마지막에 바꾸므로 끊긴 뒤 다시 부르면 같은 번호로 이어 한다.

use crate::bridge_board::{ready_ticket, refuse_uncollected, V1_DELEGATIONS};
use crate::bridge_records::{engine, old_drafts, Run};
use crate::clock::today_local;
use crate::ctx::Ctx;
use crate::fs::{force_unlink, is_absent, read_bytes, FsError};
use crate::install_files::{ensure_dest_dir, write_dest_atomic};
use crate::paths::{display, tickets_dir};
use crate::record_push::{changed_paths, committed_text, git_path, remote_text, remote_view, unsent_paths, Place, RemoteView};
use crate::stores::rounds_dir;
use crate::ticket_store::{canonical_ticket_id, clusters_dir, next_id};
use pm_core::cluster_rules::CLUSTER_ID_PREFIX;
use pm_core::exit::PmError;
use pm_core::install_rules::BACKUP_DIR_NAME;
use pm_core::prefix_rules::{format_ticket_id, IdMap};
use pm_core::rename_rules::{Places, Words};
use pm_core::ticket_rules::{ticket_id_from_filename, ticket_id_number, ticket_prefix, STATUS_DIRS};
use pm_pycompat::pyjson::{dumps, loads, JsonLayout, JValue};
use std::path::{Path, PathBuf};

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn write(run: &Run, path: &Path, bytes: &[u8]) -> Result<(), PmError> {
    ensure_dest_dir(&run.root, &run.rel(path.parent().expect("폴더 안의 파일이다"))?).map_err(engine)?;
    write_dest_atomic(&run.root, &run.rel(path)?, bytes).map_err(engine)
}

/// 원격의 티켓 (번호, 파일).
fn remote_tickets(ctx: &Ctx, remote: &RemoteView) -> Vec<(String, PathBuf)> {
    let tickets = tickets_dir(&ctx.home);
    let in_status = |path: &Path| path.parent().is_some_and(|folder| folder.parent() == Some(tickets.as_path()) && STATUS_DIRS.contains(&name_of(folder).as_str()));
    remote.files.iter().filter(|path| in_status(path)).filter_map(|path| Some((ticket_id_from_filename(&name_of(path))?, path.clone()))).collect()
}

/// 번호를 바꿀 초안이면 바꾸고, 한 일의 줄을 돌려준다. `first` 는 이 홈이 아직 1.x 인가이다. 바꿀 수 없으면 까닭과 할 일을 보이고 아무것도 바꾸지 않는다.
pub(crate) fn renumber_drafts(ctx: &Ctx, first: bool) -> Result<Vec<String>, PmError> {
    let drafts = old_drafts(&ctx.home)?;
    if drafts.is_empty() {
        return Ok(Vec::new());
    }
    let Some(remote) = remote_view(ctx, Place::Board)? else { return Ok(Vec::new()) };
    let taken = remote_tickets(ctx, &remote);
    let mut clashes: Vec<(String, PathBuf, PathBuf)> = Vec::new();
    let mut ids: IdMap = Vec::new();
    for draft in &drafts {
        let Some(id) = canonical_ticket_id(draft).map_err(engine)? else { continue };
        let Some((_, theirs)) = taken.iter().find(|(known, _)| *known == id) else { continue };
        // 앞에서 올린 뒤 옛 파일을 지우기 전에 끊긴 자기 초안이다.
        let bytes = read_bytes(draft).map_err(engine)?;
        let sent = remote_text(ctx, Place::Board, &remote, theirs)?;
        if name_of(theirs) == name_of(draft) && sent.is_some_and(|text| text.as_bytes() == bytes || text.as_bytes() == ready_ticket(&bytes)) {
            continue;
        }
        let new = free_id(ctx, &id, &taken, &drafts, &ids)?;
        ids.push((id.clone(), new));
        clashes.push((id, draft.clone(), theirs.clone()));
    }
    if clashes.is_empty() {
        return Ok(Vec::new());
    }
    if first {
        // 1.11 의 돌려받는 명령은 옛 번호를 찾는다.
        refuse_uncollected(ctx)?;
    }
    let stems: Vec<(String, String)> = clashes.iter().map(|(id, draft, _)| (id.clone(), name_of(draft).trim_end_matches(".md").to_string())).collect();
    let words = Words::new(&ids, &stems);
    refuse_committed(ctx, &remote, &words, &clashes)?;
    let changes = own_files(ctx, &words, &drafts, &clashes)?;
    refuse_same_cluster(&remote, &changes)?;

    let backup_root = format!("{BACKUP_DIR_NAME}/{}", today_local(ctx.clock)?);
    let run = Run::open(ctx, &backup_root)?;
    move_delegations(&run, &words)?;
    for (old, new, bytes) in &changes {
        run.backup(old)?;
        write(&run, new, bytes)?;
        if new != old {
            force_unlink(old, true).map_err(engine)?;
        }
    }
    for (id, ..) in &clashes {
        let folder = rounds_dir(&tickets_dir(&ctx.home)).join(id);
        match std::fs::remove_dir(&folder) {
            Ok(()) => {}
            // 다른 PC 의 라운드가 함께 있으면 둔다.
            Err(error) if is_absent(&error) || error.kind() == std::io::ErrorKind::DirectoryNotEmpty => {}
            Err(error) => return Err(engine(FsError::io(error, &folder))),
        }
    }
    let rounds = |id: &str| changes.iter().filter(|(old, ..)| old.parent().is_some_and(|folder| folder == rounds_dir(&tickets_dir(&ctx.home)).join(id))).count();
    Ok(ids
        .iter()
        .zip(&clashes)
        .map(|((old, new), (.., theirs))| {
            format!(
                "  [board] 초안의 번호를 바꿨다: {old} → {new}. 다른 PC 가 {old} 를 쓴다({}). 라운드 {}개와 이 PC 의 글 속 번호도 함께 바꿨다 (백업: {backup_root}/)",
                name_of(theirs),
                rounds(old)
            )
        })
        .collect())
}

/// 원격과 이 PC 의 어느 티켓도 쓰지 않는 다음 번호. 라운드 폴더는 보지 않는다. 끊긴 뒤에도 같은 번호가 나와야 한다.
fn free_id(ctx: &Ctx, id: &str, taken: &[(String, PathBuf)], drafts: &[PathBuf], given: &IdMap) -> Result<String, PmError> {
    let prefix = ticket_prefix(id);
    let fold = |id: &str| ticket_prefix(id).map(|prefix| prefix.to_lowercase());
    let mut known: Vec<String> = taken.iter().map(|(id, _)| id.clone()).chain(given.iter().map(|(_, new)| new.clone())).collect();
    for draft in drafts {
        known.extend(canonical_ticket_id(draft).map_err(engine)?);
    }
    let mut number = ticket_id_number(&next_id(&ctx.home, ctx.out, prefix.as_deref()).map_err(engine)?).map_err(engine)?.unwrap_or(1);
    for other in known.iter().filter(|other| fold(other) == fold(id)) {
        number = number.max(ticket_id_number(other).map_err(engine)?.unwrap_or(0) + 1);
    }
    Ok(format_ticket_id(prefix.as_deref(), number))
}

/// 초안의 글이 올리지 않은 커밋에 들었으면 번호를 바꾸어도 그 커밋이 원격과 겹친다.
fn refuse_committed(ctx: &Ctx, remote: &RemoteView, words: &Words, clashes: &[(String, PathBuf, PathBuf)]) -> Result<(), PmError> {
    let rounds = rounds_dir(&tickets_dir(&ctx.home));
    let mut held = Vec::new();
    for path in unsent_paths(ctx, Place::Board)? {
        let of_draft = clashes.iter().any(|(id, ..)| path.starts_with(rounds.join(id)));
        let mut places = Places::default();
        if path.starts_with(tickets_dir(&ctx.home)) {
            words.document(&committed_text(ctx, Place::Board, &path)?.unwrap_or_default(), &mut places);
        }
        if of_draft || places.changed > 0 {
            held.push(display(&path));
        }
    }
    let (Some(base), false) = (&remote.base, held.is_empty()) else { return Ok(()) };
    let ids: Vec<&str> = clashes.iter().map(|(id, ..)| id.as_str()).collect();
    Err(PmError::Reject(format!(
        "[중단] 이 PC 의 초안 {} 와 번호가 같은 티켓을 다른 PC 가 먼저 올렸다. 초안의 글이 올리지 않은 커밋에 있어 번호를 바꾸지 못했다: {}. 그 커밋을 풀고(글은 그대로 남는다) 다시 부르면 번호를 바꿔 잇는다: `git -C {} reset --soft {base}`",
        ids.join(", "),
        held.join(", "),
        git_path(&remote.root)
    )))
}

/// 두 PC 가 같은 이름의 묶음도 저마다 만들었으면 어느 티켓이 어느 묶음의 것인지 정할 수 없다.
fn refuse_same_cluster(remote: &RemoteView, changes: &[(PathBuf, PathBuf, Vec<u8>)]) -> Result<(), PmError> {
    let Some((old, ..)) = changes.iter().find(|(_, new, _)| new.parent().is_some_and(|folder| name_of(folder) == "clusters") && remote.files.contains(new)) else { return Ok(()) };
    let name = name_of(old);
    Err(PmError::Reject(format!(
        "[중단] 묶음 {} 를 다른 PC 도 만들었다. 이 PC 의 것을 안 쓴 이름으로 바꾼 뒤 다시 부른다: {} 의 파일 이름과 `id:`, 그 묶음에 든 이 PC 의 초안의 `cluster:`",
        name.trim_end_matches(".md"),
        display(old)
    )))
}

/// 바꿀 이 PC 만의 파일 (옛 자리, 새 자리, 새 글). 번호가 바뀌는 초안은 마지막이다. 커밋된 글이 이미 그 번호를 말하면 다른 PC 의 티켓을 가리키는 것이라 두지 않고 지나간다.
fn own_files(ctx: &Ctx, words: &Words, drafts: &[PathBuf], clashes: &[(String, PathBuf, PathBuf)]) -> Result<Vec<(PathBuf, PathBuf, Vec<u8>)>, PmError> {
    let tickets = tickets_dir(&ctx.home);
    let (rounds, clusters) = (rounds_dir(&tickets), clusters_dir(&ctx.home));
    let new_text = |bytes: Vec<u8>| match String::from_utf8(bytes) {
        Ok(text) => {
            let mut places = Places::default();
            let new = words.document(&text, &mut places);
            (new.into_bytes(), places.changed > 0)
        }
        Err(error) => (error.into_bytes(), false),
    };
    let mut files = Vec::new();
    for path in changed_paths(ctx, Place::Board, Some(std::slice::from_ref(&tickets)))? {
        if drafts.contains(&path) {
            continue;
        }
        let bytes = match read_bytes(&path) {
            Ok(bytes) => bytes,
            Err(FsError::Io { error, .. }) if is_absent(&error) => continue,
            Err(error) => return Err(engine(error)),
        };
        let committed = committed_text(ctx, Place::Board, &path)?;
        let owner = clashes.iter().find(|(id, ..)| path.parent() == Some(rounds.join(id).as_path()));
        if let (Some((id, ..)), None) = (owner, &committed) {
            let new = rounds.join(words.id(id).expect("바꿀 번호다")).join(name_of(&path));
            files.push((path, new, new_text(bytes).0));
            continue;
        }
        let known = committed.is_some_and(|text| new_text(text.into_bytes()).1);
        let (new, changed) = new_text(bytes);
        if !changed || known {
            continue;
        }
        let single = clashes.iter().find(|(id, ..)| path == clusters.join(format!("{CLUSTER_ID_PREFIX}{id}.md")));
        let place = single.map_or_else(|| path.clone(), |(id, ..)| clusters.join(format!("{CLUSTER_ID_PREFIX}{}.md", words.id(id).expect("바꿀 번호다"))));
        files.push((path, place, new));
    }
    let clashing = |draft: &Path| clashes.iter().find(|(_, path, _)| path == draft);
    for draft in drafts.iter().filter(|draft| clashing(draft).is_none()).chain(drafts.iter().filter(|draft| clashing(draft).is_some())) {
        let (new, changed) = new_text(read_bytes(draft).map_err(engine)?);
        let place = match clashing(draft) {
            Some((id, ..)) => {
                let name = name_of(draft);
                let tail = name.strip_prefix(id.as_str()).unwrap_or("-draft.md");
                draft.with_file_name(format!("{}{tail}", words.id(id).expect("바꿀 번호다")))
            }
            None if !changed => continue,
            None => draft.clone(),
        };
        files.push((draft.clone(), place, new));
    }
    Ok(files)
}

/// 옛 위임의 기록이 가리키는 번호. 그대로 두면 다른 PC 의 티켓에 맡긴 것으로 보인다. 읽을 수 없는 줄은 그대로다.
fn move_delegations(run: &Run, words: &Words) -> Result<(), PmError> {
    let path = run.ctx.home.local_dir.join(V1_DELEGATIONS);
    let bytes = match read_bytes(&path) {
        Ok(bytes) => bytes,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(()),
        Err(error) => return Err(engine(error)),
    };
    let Ok(text) = String::from_utf8(bytes) else { return Ok(()) };
    let mut changed = false;
    let moved: String = text
        .split_inclusive('\n')
        .map(|line| match loads(line) {
            Ok(JValue::Obj(mut fields)) => {
                let here = fields.iter_mut().filter(|(key, _)| ["ticket", "board_rel"].contains(&key.as_str())).fold(false, |seen, (_, value)| words.json(value) | seen);
                changed |= here;
                if here { format!("{}\n", dumps(&JValue::Obj(fields), JsonLayout::Compact)) } else { line.to_string() }
            }
            _ => line.to_string(),
        })
        .collect();
    if changed {
        run.backup(&path)?;
        write(run, &path, moved.as_bytes())?;
    }
    Ok(())
}
