//! 1.x 이전에서 두 PC 가 같은 번호를 쓴 초안. 1.11 의 초안은 그 PC 에만 있어 번호가 겹칠 수 있다. v2.1.0 에서 다리와 함께 지운다.
//!
//! board 를 합치기 앞에 원격을 보고, 다른 티켓이 번호를 쓰면 이 PC 의 초안을 안 쓴 번호로 바꾼다. 그 초안의 라운드와 묶음 기록, 초안을 가리키는 이 PC 만의 글도
//! 함께 바꾼다. 1.11 이 이미 올린 그 묶음의 기록도 바꾼다. 누구의 번호인지 정할 수 없는 글은 두고 이름을 보인다. 초안의 파일은 마지막에 바꾸므로 끊긴 뒤 다시 부르면 같은 번호로 이어 한다.

use crate::bridge_board::{ready_ticket, refuse_uncollected, V1_DELEGATIONS};
use crate::bridge_records::{engine, old_drafts, Run};
use crate::clock::today_local;
use crate::ctx::Ctx;
use crate::fs::{force_unlink, is_absent, listed_names, read_bytes, FsError};
use crate::install_files::{ensure_dest_dir, write_dest_atomic};
use crate::paths::{display, tasks_dir, tickets_dir};
use crate::record_push::{changed_paths, committed_text, committed_with, git_path, in_base, once_committed, receive, remote_text, remote_view, unsent_paths, Place, RemoteView};
use crate::stores::rounds_dir;
use crate::ticket_store::{canonical_ticket_id, cluster_tickets, clusters_dir, next_number, ticket_document};
use pm_core::cluster_rules::{CLUSTER_ID_PREFIX, CLUSTER_STATUS_OPEN};
use pm_core::exit::PmError;
use pm_core::install_rules::BACKUP_DIR_NAME;
use pm_core::prefix_rules::{format_ticket_id, IdMap};
use pm_core::rename_rules::{Places, Words};
use pm_core::ticket_rules::{parse_ticket_text, ticket_id_number, ticket_ids_in_name, ticket_prefix, STATUS_DIRS};
use pm_pycompat::pyfmt::py_str;
use pm_pycompat::pyjson::{dumps, loads, JsonLayout, JValue};
use pm_pycompat::pyyaml::Value;
use std::path::{Path, PathBuf};

/// 이 PC 의 할 일과 1.x 의 상태 문서.
const TODO_FILE: &str = "todo.json";
const STATE_FILE: &str = "pm_state.md";

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn write(run: &Run, path: &Path, bytes: &[u8]) -> Result<(), PmError> {
    ensure_dest_dir(&run.root, &run.rel(path.parent().expect("폴더 안의 파일이다"))?).map_err(engine)?;
    write_dest_atomic(&run.root, &run.rel(path)?, bytes).map_err(engine)
}

/// 원격의 티켓 (번호, 파일). 제목이 숫자로 끝나 번호가 갈리면 읽히는 것 모두다.
fn remote_tickets(ctx: &Ctx, remote: &RemoteView) -> Vec<(String, PathBuf)> {
    let tickets = tickets_dir(&ctx.home);
    let in_status = |path: &Path| path.parent().is_some_and(|folder| folder.parent() == Some(tickets.as_path()) && STATUS_DIRS.contains(&name_of(folder).as_str()));
    remote.files.iter().filter(|path| in_status(path)).flat_map(|path| ticket_ids_in_name(&name_of(path)).into_iter().map(|id| (id, path.clone()))).collect()
}

/// 번호가 겹친 초안 하나.
struct Clash {
    id: String,
    new: String,
    draft: PathBuf,
    /// 원격에서 그 번호를 쓰는 티켓.
    theirs: PathBuf,
    /// 초안과 원격의 티켓이 저마다 적은 묶음.
    cluster: String,
    their_cluster: String,
}

/// 옛 자리, 새 자리, 새 글.
type Change = (PathBuf, PathBuf, Vec<u8>);

fn cluster_in(text: &str) -> String {
    let front = parse_ticket_text(text, "").ok().map(|(front, _)| front);
    front.and_then(|front| front.get("cluster").filter(|cluster| cluster.truthy()).map(py_str)).unwrap_or_default()
}

fn record_of(ctx: &Ctx, cluster: &str) -> Option<PathBuf> {
    (!cluster.is_empty()).then(|| clusters_dir(&ctx.home).join(format!("{cluster}.md")))
}

/// 번호를 바꿀 초안이면 바꾸고, 한 일의 줄을 돌려준다. `first` 는 이 홈이 아직 1.x 인가이다. 바꿀 수 없으면 까닭과 할 일을 보이고 아무것도 바꾸지 않는다.
pub(crate) fn renumber_drafts(ctx: &Ctx, first: bool) -> Result<Vec<String>, PmError> {
    let drafts = old_drafts(&ctx.home)?;
    if drafts.is_empty() {
        return Ok(Vec::new());
    }
    let Some(remote) = remote_view(ctx, Place::Board)? else { return Ok(Vec::new()) };
    let taken = remote_tickets(ctx, &remote);
    let unsent = unsent_paths(ctx, Place::Board)?;
    let mut clashes: Vec<Clash> = Vec::new();
    let mut sent: Vec<PathBuf> = Vec::new();
    for draft in &drafts {
        let Some(id) = canonical_ticket_id(draft).map_err(engine)? else { continue };
        let bytes = read_bytes(draft).map_err(engine)?;
        let texts = [bytes.clone(), ready_ticket(&bytes)];
        let theirs = taken.iter().find(|(known, _)| *known == id).map(|(_, path)| path.clone());
        let there = match &theirs {
            Some(path) => remote_text(ctx, Place::Board, &remote, path)?.unwrap_or_default(),
            None => String::new(),
        };
        // 앞에서 올린 뒤 옛 파일을 지우기 전에 끊긴 자기 초안이다. 그대로면 올리는 쪽이 지운다.
        if theirs.as_deref().is_some_and(|path| name_of(path) == name_of(draft)) && texts.iter().any(|text| text == there.as_bytes()) {
            continue;
        }
        // 그 사이에 다른 PC 가 고치거나 옮겼다. 올렸던 글이 커밋에 남아 있다.
        let uploaded = tickets_dir(&ctx.home).join("draft").join(name_of(draft));
        if once_committed(ctx, Place::Board, &remote, &uploaded, &[&texts[0], &texts[1]])? {
            sent.push(draft.clone());
            continue;
        }
        let Some(theirs) = theirs else { continue };
        // 1.11 에서 버린 초안을 다시 열고 그 커밋을 올리지 못했다. 원격의 것은 이 PC 가 지운 자기 티켓이다.
        if unsent.contains(&theirs) && committed_text(ctx, Place::Board, &theirs)?.is_none() {
            continue;
        }
        let new = free_id(ctx, &id, &taken, &drafts, &clashes)?;
        let cluster = cluster_in(&String::from_utf8_lossy(&bytes));
        clashes.push(Clash { id, new, draft: draft.clone(), theirs, cluster, their_cluster: cluster_in(&there) });
    }
    if clashes.is_empty() && sent.is_empty() {
        return Ok(Vec::new());
    }
    let ids: IdMap = clashes.iter().map(|clash| (clash.id.clone(), clash.new.clone())).collect();
    let stems: Vec<(String, String)> = clashes.iter().map(|clash| (clash.id.clone(), name_of(&clash.draft).trim_end_matches(".md").to_string())).collect();
    let words = Words::new(&ids, &stems);
    let (mut texts, mut clusters, mut unknown) = (Vec::new(), Vec::new(), Vec::new());
    if !clashes.is_empty() {
        if first {
            // 1.11 의 돌려받는 명령은 옛 번호를 찾는다.
            refuse_uncollected(ctx)?;
        }
        refuse_committed(ctx, &remote, &clashes)?;
        refuse_shared_cluster(ctx, &words, &clashes)?;
        texts = own_texts(ctx, &words, &drafts, &clashes)?;
        texts.retain(|(old, _, _)| !sent.contains(old));
        let records = own_records(ctx, &words, &clashes)?;
        for (old, new) in texts.iter().map(|(old, new, _)| (old, new)).chain(records.iter().map(|(old, new)| (old, new))) {
            refuse_same_cluster(ctx, &remote, old, new)?;
        }
        unknown = left_texts(ctx, &words, &clashes, &records)?;
        for record in clashes.iter().filter_map(|clash| record_of(ctx, &clash.cluster)) {
            if !clusters.iter().any(|(known, _)| *known == record) {
                let before = committed_text(ctx, Place::Board, &record)?;
                clusters.push((record, before));
            }
        }
    }

    let backup_root = format!("{BACKUP_DIR_NAME}/{}", today_local(ctx.clock)?);
    let run = Run::open(ctx, &backup_root)?;
    let mut lines = Vec::new();
    for draft in &sent {
        let backup = run.backup(draft)?;
        force_unlink(draft, true).map_err(engine)?;
        lines.push(format!("  [board] 전에 올린 초안의 옛 파일을 지웠다: {}. 그 뒤의 글은 board 에 있다 (백업: {backup})", name_of(draft)));
    }
    if clashes.is_empty() {
        return Ok(lines);
    }
    let mut moved: Vec<String> = move_delegations(&run, &words)?.into_iter().collect();
    for change in &texts {
        moved.push(apply(&run, change)?);
    }
    remove_empty_rounds(ctx, &clashes)?;
    let mut unjoined = Vec::new();
    if !clusters.is_empty() {
        // 묶음 기록은 다른 PC 가 고친 것 위에서 바꾼다.
        receive(ctx, Place::Board)?;
        for (record, before) in clusters {
            let news: Vec<&str> = clashes.iter().filter(|clash| record_of(ctx, &clash.cluster).as_ref() == Some(&record)).map(|clash| clash.new.as_str()).collect();
            let place = record_place(&words, &record);
            match joined(&words, &record, &place, before, &news)? {
                Joined::Has => {}
                Joined::Write(old, text) => moved.push(apply(&run, &(old, place, text))?),
                Joined::Restore(text) => {
                    write(&run, &place, &text)?;
                    moved.push(run.rel(&place)?);
                }
                Joined::Cannot => unjoined.push(format!(
                    "  [할 일] 열린 묶음 기록 {} 가 없어 {} 가 어느 묶음에도 들지 않았다. 새로 묶는다: `pm board cluster new <새 이름> --tickets {} --task <task>`",
                    name_of(&place).trim_end_matches(".md"),
                    news.join(", "),
                    news.join(",")
                )),
            }
        }
    }
    // 초안이 옛 번호인 동안에는 다시 불러 이어 할 수 있으므로 마지막에 바꾼다.
    for clash in &clashes {
        let (text, _) = renamed(&words, read_bytes(&clash.draft).map_err(engine)?);
        let name = name_of(&clash.draft);
        let tail = name.strip_prefix(clash.id.as_str()).unwrap_or("-draft.md");
        apply(&run, &(clash.draft.clone(), clash.draft.with_file_name(format!("{}{tail}", clash.new)), text))?;
        lines.push(format!("  [board] 초안의 번호를 바꿨다: {} → {}. 다른 PC 가 {} 를 쓴다({}) (백업: {backup_root}/)", clash.id, clash.new, clash.id, name_of(&clash.theirs)));
    }
    if !moved.is_empty() {
        lines.push(format!("  [board] 그 번호를 함께 바꾼 글: {}", moved.join(", ")));
    }
    lines.extend(unjoined);
    if !unknown.is_empty() {
        let pairs: Vec<String> = ids.iter().map(|(old, new)| format!("{old}(이 PC 의 초안이면 {new})")).collect();
        lines.push(format!("  [알림] 어느 PC 의 번호인지 정할 수 없어 그대로 둔 글이 있다. 보고 고친다. {}: {}", pairs.join(", "), unknown.join(", ")));
    }
    Ok(lines)
}

/// 번호를 고친 글과, 고친 것이 있는가. UTF-8 이 아니면 그대로다.
fn renamed(words: &Words, bytes: Vec<u8>) -> (Vec<u8>, bool) {
    match String::from_utf8(bytes) {
        Ok(text) => {
            let mut places = Places::default();
            let new = words.document(&text, &mut places);
            (new.into_bytes(), places.changed > 0)
        }
        Err(error) => (error.into_bytes(), false),
    }
}

/// 원격을 받은 뒤의 묶음 기록에 새 번호가 있게 하는 방법.
enum Joined {
    Has,
    /// 이 옛 자리의 기록을 이 글로 바꾼다.
    Write(PathBuf, Vec<u8>),
    /// 없어진 기록을 이 글로 되살린다. 백업할 파일이 없다.
    Restore(Vec<u8>),
    /// 열린 기록이 없거나 읽을 수 없다.
    Cannot,
}

/// 새 번호 `news` 가 든 묶음 기록의 글. 다른 PC 가 자기 티켓을 옮기며 옛 번호를 뺐으면 넣고, 파일까지 지웠으면 받기 앞의 글 `before` 로 되살린다. 그때 다른
/// 티켓은 이미 다른 묶음에 들었으므로 새 번호만 넣는다.
fn joined(words: &Words, record: &Path, place: &Path, before: Option<String>, news: &[&str]) -> Result<Joined, PmError> {
    let mut found = None;
    // 커밋된 적 없는 기록은 이미 새 자리로 옮겼다. 옛 자리에 있는 것은 받은 다른 PC 의 것이다.
    let places = if before.is_some() { &[record, place][..] } else { &[place][..] };
    for path in places {
        match read_bytes(path) {
            Ok(bytes) => {
                found = Some((*path, bytes));
                break;
            }
            Err(FsError::Io { error, .. }) if is_absent(&error) => {}
            Err(error) => return Err(engine(error)),
        }
    }
    let gone = found.is_none();
    let Some((old, bytes)) = found.or(before.map(|text| (place, text.into_bytes()))) else { return Ok(Joined::Cannot) };
    let (bytes, changed) = renamed(words, bytes);
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let Ok((Value::Map(mut front), body)) = parse_ticket_text(&text, "") else { return Ok(Joined::Cannot) };
    let field = |front: &[(Value, Value)], key: &str| front.iter().position(|(name, _)| *name == Value::Str(key.to_string()));
    if field(&front, "status").is_none_or(|at| py_str(&front[at].1) != CLUSTER_STATUS_OPEN) {
        return Ok(Joined::Cannot);
    }
    let mut members = if gone { Vec::new() } else { cluster_tickets(&Value::Map(front.clone())) };
    let missing: Vec<String> = news.iter().filter(|new| !members.iter().any(|member| member == *new)).map(|new| new.to_string()).collect();
    if missing.is_empty() {
        return Ok(if changed || old != place { Joined::Write(old.to_path_buf(), bytes) } else { Joined::Has });
    }
    members.extend(missing);
    let members = Value::Seq(members.into_iter().map(Value::Str).collect());
    match field(&front, "tickets") {
        Some(at) => front[at].1 = members,
        None => front.push((Value::Str("tickets".to_string()), members)),
    }
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let text = ticket_document(&Value::Map(front), &body, newline).into_bytes();
    Ok(if gone { Joined::Restore(text) } else { Joined::Write(old.to_path_buf(), text) })
}

/// 백업하고 새 자리에 쓴다. 새 자리의 이름을 돌려준다.
fn apply(run: &Run, (old, new, bytes): &Change) -> Result<String, PmError> {
    run.backup(old)?;
    write(run, new, bytes)?;
    if new != old {
        force_unlink(old, true).map_err(engine)?;
    }
    run.rel(new)
}

fn remove_empty_rounds(ctx: &Ctx, clashes: &[Clash]) -> Result<(), PmError> {
    for clash in clashes {
        let folder = rounds_dir(&tickets_dir(&ctx.home)).join(&clash.id);
        match std::fs::remove_dir(&folder) {
            Ok(()) => {}
            // 다른 PC 의 라운드가 함께 있으면 둔다.
            Err(error) if is_absent(&error) || error.kind() == std::io::ErrorKind::DirectoryNotEmpty => {}
            Err(error) => return Err(engine(FsError::io(error, &folder))),
        }
    }
    Ok(())
}

/// 원격과 이 PC 의 어느 티켓도 쓰지 않는 다음 번호. 라운드 폴더는 보지 않는다. 끊긴 뒤에도 같은 번호가 나와야 한다.
fn free_id(ctx: &Ctx, id: &str, taken: &[(String, PathBuf)], drafts: &[PathBuf], given: &[Clash]) -> Result<String, PmError> {
    let prefix = ticket_prefix(id);
    let fold = |id: &str| ticket_prefix(id).map(|prefix| prefix.to_lowercase());
    let mut known: Vec<String> = taken.iter().map(|(id, _)| id.clone()).chain(given.iter().map(|clash| clash.new.clone())).collect();
    for draft in drafts {
        known.extend(canonical_ticket_id(draft).map_err(engine)?);
    }
    let next = next_number(&ctx.home, ctx.out, prefix.as_deref()).map_err(engine)?;
    let mut number = next.number;
    for other in known.iter().filter(|other| fold(other) == fold(id)) {
        number = number.max(ticket_id_number(other).map_err(engine)?.unwrap_or(0) + 1);
    }
    Ok(format_ticket_id(prefix.as_deref(), number, next.digits))
}

/// 초안과 다른 PC 의 티켓이 저마다 같은 묶음에 들었다고 적었으면, 커밋된 그 묶음 기록의 번호가 어느 쪽인지 정할 수 없다. 커밋하지 않은
/// 기록은 이 PC 의 것이다.
fn refuse_shared_cluster(ctx: &Ctx, words: &Words, clashes: &[Clash]) -> Result<(), PmError> {
    let mut shared = None;
    for clash in clashes.iter().filter(|clash| clash.cluster == clash.their_cluster) {
        if !own_records(ctx, words, std::slice::from_ref(clash))?.is_empty() {
            shared = Some(clash);
        }
    }
    let Some(clash) = shared else { return Ok(()) };
    let id = &clash.id;
    Err(PmError::Reject(format!(
        "[중단] 이 PC 의 초안 {id} 와 다른 PC 의 {id}({}) 가 모두 묶음 {} 에 들었다고 적혀 있어, 묶음 기록의 {id} 가 어느 쪽인지 정할 수 없다. 바꾼 글은 없다. 이 PC 의 초안 {} 의 `cluster:` 를 `null` 로 고치고 다시 부른다. 초안은 새 번호가 되고, 넘어온 뒤 `pm board cluster new <이름> --tickets <새 번호> --task <task>` 로 묶는다",
        name_of(&clash.theirs),
        clash.cluster,
        display(&clash.draft)
    )))
}

/// 초안의 라운드나 묶음 기록이 올리지 않은 커밋에 있고 원격도 같은 파일을 만들었으면, 번호를 바꾸어도 그 커밋이 원격과 겹친다.
fn refuse_committed(ctx: &Ctx, remote: &RemoteView, clashes: &[Clash]) -> Result<(), PmError> {
    let rounds = rounds_dir(&tickets_dir(&ctx.home));
    let mut held = Vec::new();
    for path in unsent_paths(ctx, Place::Board)? {
        let of_draft = clashes.iter().any(|clash| path.starts_with(rounds.join(&clash.id)));
        let record = clashes.iter().any(|clash| record_of(ctx, &clash.cluster).as_deref() == Some(path.as_path()));
        if of_draft || (record && remote.files.contains(&path) && !in_base(ctx, Place::Board, remote, &path)?) {
            held.push(display(&path));
        }
    }
    let (Some(base), false) = (&remote.base, held.is_empty()) else { return Ok(()) };
    let ids: Vec<&str> = clashes.iter().map(|clash| clash.id.as_str()).collect();
    Err(PmError::Reject(format!(
        "[중단] 이 PC 의 초안 {} 와 번호가 같은 티켓을 다른 PC 가 먼저 올렸다. 초안의 글이 올리지 않은 커밋에 있어 번호를 바꾸지 못했다: {}. 그 커밋을 풀고(글은 그대로 남는다) 다시 부르면 번호를 바꿔 잇는다: `git -C {} reset --soft {base}`",
        ids.join(", "),
        held.join(", "),
        git_path(&remote.root)
    )))
}

/// 두 PC 가 같은 이름의 묶음도 저마다 만들었으면 어느 티켓이 어느 묶음의 것인지 정할 수 없다.
fn refuse_same_cluster(ctx: &Ctx, remote: &RemoteView, old: &Path, new: &Path) -> Result<(), PmError> {
    let is_record = new.parent() == Some(clusters_dir(&ctx.home).as_path());
    if !is_record || !remote.files.contains(new) || (old == new && in_base(ctx, Place::Board, remote, new)?) {
        return Ok(());
    }
    let name = name_of(old);
    Err(PmError::Reject(format!(
        "[중단] 묶음 {} 를 다른 PC 도 만들었다. 이 PC 의 것을 안 쓴 이름으로 바꾼 뒤 다시 부른다: {} 의 파일 이름과 `id:`, 그 묶음에 든 이 PC 의 초안의 `cluster:`",
        name.trim_end_matches(".md"),
        display(old)
    )))
}

/// 묶음 기록의 새 자리. 초안 하나짜리 묶음(`C-<번호>`)이면 이름도 바뀐다.
fn record_place(words: &Words, path: &Path) -> PathBuf {
    let name = name_of(path);
    match words.id(name.trim_end_matches(".md")).filter(|_| name.starts_with(CLUSTER_ID_PREFIX)) {
        Some(new) => path.with_file_name(format!("{new}.md")),
        None => path.to_path_buf(),
    }
}

/// 번호가 바뀌는 초안이 든 묶음의 기록 가운데 커밋된 글이 옛 번호를 말하는 것 (옛 자리, 새 자리). 1.11 은 묶을 때 기록을 바로 커밋하고 올린다. 다른 PC 의 티켓이
/// 그 묶음에 들지 않은 것은 `refuse_shared_cluster` 가 보았다.
fn own_records(ctx: &Ctx, words: &Words, clashes: &[Clash]) -> Result<Vec<(PathBuf, PathBuf)>, PmError> {
    let mut found: Vec<(PathBuf, PathBuf)> = Vec::new();
    for path in clashes.iter().filter_map(|clash| record_of(ctx, &clash.cluster)) {
        let committed = committed_text(ctx, Place::Board, &path)?.unwrap_or_default();
        if renamed(words, committed.into_bytes()).1 && !found.iter().any(|(known, _)| *known == path) {
            let place = record_place(words, &path);
            found.push((path, place));
        }
    }
    Ok(found)
}

/// 바꿀 이 PC 만의 글. 커밋된 글이 이미 그 번호를 말하면 누구의 번호인지 여기서는 정하지 않는다(`own_records`, `left_texts`). 번호가 바뀌는 초안은 들지 않는다.
fn own_texts(ctx: &Ctx, words: &Words, drafts: &[PathBuf], clashes: &[Clash]) -> Result<Vec<Change>, PmError> {
    let tickets = tickets_dir(&ctx.home);
    let rounds = rounds_dir(&tickets);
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
        let owner = clashes.iter().find(|clash| path.parent() == Some(rounds.join(&clash.id).as_path()));
        if let (Some(clash), None) = (owner, &committed) {
            let new = rounds.join(&clash.new).join(name_of(&path));
            files.push((path, new, renamed(words, bytes).0));
            continue;
        }
        let known = committed.is_some_and(|text| renamed(words, text.into_bytes()).1);
        let (new, changed) = renamed(words, bytes);
        if changed && !known {
            let place = if path.parent() == Some(clusters_dir(&ctx.home).as_path()) { record_place(words, &path) } else { path.clone() };
            files.push((path, place, new));
        }
    }
    for draft in drafts.iter().filter(|draft| !clashes.iter().any(|clash| clash.draft == **draft)) {
        let (new, changed) = renamed(words, read_bytes(draft).map_err(engine)?);
        if changed {
            files.push((draft.clone(), draft.clone(), new));
        }
    }
    Ok(files)
}

/// 옛 번호를 말하지만 누구의 번호인지 정할 수 없어 두는 글의 이름. 커밋된 글과 이 PC 의 할 일이다. 다른 PC 의 티켓과 그 묶음, 그 라운드는 뺀다.
fn left_texts(ctx: &Ctx, words: &Words, clashes: &[Clash], records: &[(PathBuf, PathBuf)]) -> Result<Vec<String>, PmError> {
    let tickets = tickets_dir(&ctx.home);
    let shown = |path: &Path| crate::bridge_home::slashed(path.strip_prefix(&ctx.home.root).unwrap_or(path));
    let mut left = Vec::new();
    let ids: Vec<String> = clashes.iter().map(|clash| clash.id.clone()).collect();
    for path in committed_with(ctx, Place::Board, &tickets, &ids)? {
        let mut theirs = records.iter().any(|(old, _)| *old == path);
        for clash in clashes {
            theirs |= path == clash.theirs || record_of(ctx, &clash.their_cluster).as_deref() == Some(path.as_path());
            theirs |= path.starts_with(rounds_dir(&tickets).join(&clash.id)) && committed_text(ctx, Place::Board, &clash.theirs)?.is_some();
        }
        let inside = clashes.iter().any(|clash| path.starts_with(rounds_dir(&tickets).join(&clash.id)));
        let text = committed_text(ctx, Place::Board, &path)?.unwrap_or_default();
        if !theirs && (inside || renamed(words, text.into_bytes()).1) {
            left.push(shown(&path));
        }
    }
    for task in listed_names(&tasks_dir(&ctx.home)).map_err(engine)? {
        for name in [TODO_FILE, STATE_FILE] {
            let path = tasks_dir(&ctx.home).join(&task).join(name);
            match read_bytes(&path) {
                Ok(bytes) => left.extend(renamed(words, bytes).1.then(|| shown(&path))),
                Err(FsError::Io { error, .. }) if is_absent(&error) || error.kind() == std::io::ErrorKind::NotADirectory => {}
                Err(error) => return Err(engine(error)),
            }
        }
    }
    Ok(left)
}

/// 옛 위임의 기록이 가리키는 번호. 그대로 두면 다른 PC 의 티켓에 맡긴 것으로 보인다. 읽을 수 없는 줄은 그대로다.
fn move_delegations(run: &Run, words: &Words) -> Result<Option<String>, PmError> {
    let path = run.ctx.home.local_dir.join(V1_DELEGATIONS);
    let bytes = match read_bytes(&path) {
        Ok(bytes) => bytes,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(None),
        Err(error) => return Err(engine(error)),
    };
    let Ok(text) = String::from_utf8(bytes) else { return Ok(None) };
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
        return run.rel(&path).map(Some);
    }
    Ok(None)
}
