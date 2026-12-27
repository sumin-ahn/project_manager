//! 1.x 이전에서 쓰기 전에 멈추는 일(돌려받지 않은 위임)과 board 에서 열린 일을 잇는 일. v2.1.0 에서 다리와 함께 지운다.

use crate::bridge_records::{engine, old_drafts};
use crate::clock::now_local;
use crate::ctx::Ctx;
use crate::fs::{is_absent, read_bytes, read_text, FsError};
use crate::paths::{display, tickets_dir};
use crate::pool_store::read_records;
use crate::record_push::Edits;
use crate::stores::rounds_dir;
use crate::ticket_store::{canonical_ticket_id, cluster_tickets, clusters_dir, sorted_glob, ticket_files};
use pm_core::bridge_round_rules::{edit_frontmatter, v1_ticket_changes, with_v1_submissions, V1Round};
use pm_core::cluster_rules::{CLUSTER_ID_PREFIX, CLUSTER_STATUS_OPEN};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::platform::Os;
use pm_core::round_rules::parse_round_filename;
use pm_core::shell_render::shlex_quote;
use pm_core::ticket_rules::{parse_ticket_text, ACTIVE_STATUS_DIRS};
use pm_pycompat::pyfmt::py_str;
use pm_pycompat::pyjson::{loads, JValue};
use pm_pycompat::pyyaml::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

// ── 돌려받지 않은 위임 ──

/// 1.x 의 위임 기록(`.local` 아래). 한 줄이 JSON 하나이고, 같은 사본의 마지막 줄이 그 위임의 지금 상태다.
pub(crate) const V1_DELEGATIONS: &str = "delegate-rounds.jsonl";
/// 라운드 사본을 두던 폴더(홈이나 작업 폴더 아래).
pub(crate) const V1_COPIES_REL: &str = ".project_manager/.local/delegate-ticket-copies";

/// 돌려받지도 버리지도 않은 위임 하나.
pub(crate) struct Uncollected {
    pub ticket: String,
    pub role: String,
    /// 라운드 파일의 사본.
    pub copy: PathBuf,
}

/// 돌려받지 않았고, 사본이 남아 있고, 티켓이 끝나지 않은 위임. 1.11 의 초안은 board 의 상태 폴더가 아니라 따로 둔 폴더에 있다. 읽을 수 없는 줄은 지나간다.
pub(crate) fn uncollected(home: &Home) -> Result<Vec<Uncollected>, PmError> {
    let path = home.local_dir.join(V1_DELEGATIONS);
    let bytes = match read_bytes(&path) {
        Ok(bytes) => bytes,
        Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(Vec::new()),
        Err(error) => return Err(engine(error)),
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut last: BTreeMap<String, JValue> = BTreeMap::new();
    for row in text.lines().filter_map(|line| loads(line).ok()) {
        if let Some(copy) = row.get("copy").and_then(JValue::as_str).map(str::to_string) {
            last.insert(copy, row);
        }
    }
    let mut drafts = BTreeSet::new();
    for draft in old_drafts(home)? {
        drafts.extend(canonical_ticket_id(&draft).map_err(engine)?);
    }
    let mut left = Vec::new();
    for (copy, row) in last {
        let closed = ["collected_at", "abandoned_at"].iter().any(|key| row.get(key).is_some_and(|at| *at != JValue::Null));
        let field = |key: &str| row.get(key).and_then(JValue::as_str).map(str::to_string);
        let (Some(ticket), Some(role)) = (field("ticket"), field("role")) else { continue };
        let copy = PathBuf::from(copy);
        if closed || !crate::bridge_records::exists(&copy)? {
            continue;
        }
        if drafts.contains(&ticket) || ticket_files(home, &ticket).map_err(engine)?.iter().any(|(status, _)| ACTIVE_STATUS_DIRS.contains(&status.as_str())) {
            left.push(Uncollected { ticket, role, copy });
        }
    }
    Ok(left)
}

/// 첫 쓰기 전의 거절. 2.x 에는 돌려받는 명령이 없으므로 1.11 의 명령이 아직 있을 때 끝내게 한다.
pub(crate) fn refuse_uncollected(ctx: &Ctx) -> Result<(), PmError> {
    let left = uncollected(&ctx.home)?;
    if left.is_empty() {
        return Ok(());
    }
    let mut lines = vec![format!("[중단] 돌려받지 않은 위임이 {}건 있다. 2.x 에는 돌려받는 명령이 없다. 원격을 받은 것 말고는 바뀐 것이 없다. 건마다 돌려받거나 버린 뒤 다시 돌린다.", left.len())];
    for item in &left {
        let copy = shell_word(&display(&item.copy));
        let run = format!("{} .project_manager/tools/pm_delegate.py ticket", if Os::CURRENT == Os::Windows { "py" } else { "python3" });
        let folder = shell_word(&display(&work_folder(&item.copy)));
        // 1.11 은 글이 든 사본을 까닭 없이 버리지 않는다.
        let reason = if same_as_board(&ctx.home, item)? { "" } else { " --discard-reason '<까닭>'" };
        lines.push(format!("  - {} {}: {}", item.ticket, item.role, display(&item.copy)));
        lines.push(format!("    돌려받기: {run} collect --copy {copy} --cwd {folder}"));
        lines.push(format!("    버리기: {run} abandon --copy {copy} --cwd {folder} --assume-dead{reason}"));
    }
    lines.push("두 명령이 모두 거절하면 그 사본의 폴더를 다른 곳으로 옮긴다. 옮긴 글은 넘어온 뒤 `pm session assign` 으로 이을 때 쓴다.".to_string());
    Err(PmError::Reject(lines.join("\n")))
}

fn shell_word(text: &str) -> String {
    match Os::CURRENT {
        Os::Windows if text.contains(' ') => format!("\"{text}\""),
        Os::Windows => text.to_string(),
        Os::Other => shlex_quote(text),
    }
}

/// 사본을 둔 작업 폴더. 사본 폴더의 앞부분이다.
fn work_folder(copy: &Path) -> PathBuf {
    copy.ancestors().find(|folder| folder.ends_with(V1_COPIES_REL)).and_then(|folder| folder.ancestors().nth(3)).unwrap_or(copy).to_path_buf()
}

/// 사본이 board 의 라운드와 같은 글인가. 줄 끝과 엔진 줄은 보지 않는다.
pub(crate) fn same_as_board(home: &Home, item: &Uncollected) -> Result<bool, PmError> {
    let Some(name) = item.copy.file_name() else { return Ok(false) };
    same_round(&item.copy, &rounds_dir(&tickets_dir(home)).join(&item.ticket).join(name))
}

pub(crate) fn same_round(copy: &Path, board: &Path) -> Result<bool, PmError> {
    let read = |path: &Path| match read_text(path) {
        Ok(text) => Ok(Some(pm_core::session_rules::without_engine_lines(&text).trim_end().to_string())),
        Err(FsError::Decode(_)) => Ok(None),
        Err(FsError::Io { error, .. }) if is_absent(&error) => Ok(None),
        Err(error) => Err(engine(error)),
    };
    let copied = read(copy)?;
    Ok(copied.is_some() && copied == read(board)?)
}

// ── 열린 일 잇기 ──

/// 고칠 범위.
#[derive(Clone, Copy)]
pub(crate) enum Scope<'a> {
    /// 이 홈이 처음 넘어온다. 열린 티켓과 열린 묶음을 모두 본다.
    All,
    /// 다른 PC 가 이미 넘겼다. 이 PC 가 이번에 올리는 파일만 본다.
    Only(&'a BTreeSet<PathBuf>),
}

impl Scope<'_> {
    fn covers(&self, path: &Path) -> bool {
        matches!(self, Scope::All) || matches!(self, Scope::Only(paths) if paths.contains(path))
    }
}

/// 고친 수와 고치지 못한 파일의 줄.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Carried {
    pub headers: usize,
    pub rounds: usize,
    pub notices: Vec<String>,
}

impl Carried {
    pub(crate) fn changed(&self) -> bool {
        self.headers + self.rounds > 0
    }
}

/// 열린 티켓과 묶음의 머리말을 2.x 의 값으로 고치고, 돌려받은 라운드에 제출 기록을 더한다. `drafts` 는 이번에 board 로 옮기는 옛 초안이다(머리말은
/// 옮기는 쪽이 `ready_ticket` 으로 고친다). 이미 고친 홈에서는 바꾸는 것이 없다.
pub(crate) fn carry_open_work(ctx: &Ctx, edits: &mut Edits, scope: Scope, drafts: &[PathBuf]) -> Result<Carried, PmError> {
    let home = &ctx.home;
    let mut carried = Carried::default();
    // (티켓, 끝나지 않았는가). 묶음의 끝난 티켓도 종결이 그 라운드를 본다.
    let mut tickets: BTreeMap<String, bool> = BTreeMap::new();
    let mut files = Vec::new();
    for status in ACTIVE_STATUS_DIRS {
        files.extend(sorted_glob(&tickets_dir(home).join(status), "T-*.md").map_err(engine)?);
    }
    for path in &files {
        if scope.covers(path) {
            edit_header(edits, path, &mut carried, v1_ticket_changes)?;
        }
    }
    for path in files.iter().chain(drafts) {
        tickets.extend(canonical_ticket_id(path).map_err(engine)?.map(|id| (id, true)));
    }
    for path in sorted_glob(&clusters_dir(home), &format!("{CLUSTER_ID_PREFIX}*.md")).map_err(engine)? {
        let Some((record, _)) = edits.read(&path)?.and_then(|bytes| String::from_utf8(bytes).ok()).and_then(|text| parse_ticket_text(&text, "").ok()) else { continue };
        if record.get("status").map(py_str).as_deref() != Some(CLUSTER_STATUS_OPEN) {
            continue;
        }
        if scope.covers(&path) {
            edit_header(edits, &path, &mut carried, |record| record.get("budget").map(|_| ("budget", None)).into_iter().collect())?;
        }
        for ticket in cluster_tickets(&record) {
            if tickets.contains_key(&ticket) {
                continue;
            }
            // 먼저 끝난 티켓도 남은 커밋 때문에 되돌릴 수 있다.
            for (_, path) in ticket_files(home, &ticket).map_err(engine)?.iter().filter(|(_, path)| scope.covers(path)) {
                edit_header(edits, path, &mut carried, v1_ticket_changes)?;
            }
            tickets.insert(ticket, false);
        }
    }
    let held: BTreeSet<String> = read_records(home).map_err(EngineError::from)?.sessions.into_iter().flat_map(|row| row.work).filter_map(|work| work.round).collect();
    let at = now_local(ctx.clock)?;
    for (ticket, live) in tickets {
        carry_rounds(home, edits, scope, &held, &ticket, live, &at, &mut carried)?;
    }
    Ok(carried)
}

type HeaderChanges = Vec<(&'static str, Option<&'static str>)>;

/// 머리말을 고친 글. 고칠 것이 없으면 None, 읽거나 고칠 수 없으면 까닭이다.
fn edited_header(bytes: Vec<u8>, changes: impl Fn(&Value) -> HeaderChanges) -> Result<Option<String>, String> {
    let text = String::from_utf8(bytes).map_err(|_| "UTF-8 이 아니다".to_string())?;
    let (frontmatter, _) = parse_ticket_text(&text, "").map_err(|error| error.to_string())?;
    let changes = changes(&frontmatter);
    if changes.is_empty() { Ok(None) } else { edit_frontmatter(&text, &changes).map(Some) }
}

/// 옛 초안을 board 로 옮길 때의 바이트. 머리말을 고칠 수 없으면 그대로다(초안은 `pm board lint` 가 짚는다).
pub(crate) fn ready_ticket(bytes: &[u8]) -> Vec<u8> {
    edited_header(bytes.to_vec(), v1_ticket_changes).ok().flatten().map_or_else(|| bytes.to_vec(), String::into_bytes)
}

fn edit_header(edits: &mut Edits, path: &Path, carried: &mut Carried, changes: impl Fn(&Value) -> HeaderChanges) -> Result<(), PmError> {
    let Some(bytes) = edits.read(path)? else { return Ok(()) };
    match edited_header(bytes, changes) {
        Ok(None) => {}
        Ok(Some(text)) => {
            edits.write(path, text.into_bytes())?;
            carried.headers += 1;
        }
        Err(why) => carried.notices.push(format!("  [알림] 머리말을 읽지 못해 그대로 두었다: {} ({why})", display(path))),
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn carry_rounds(home: &Home, edits: &mut Edits, scope: Scope, held: &BTreeSet<String>, ticket: &str, live: bool, at: &str, carried: &mut Carried) -> Result<(), PmError> {
    let folder = rounds_dir(&tickets_dir(home)).join(ticket);
    let mut rounds: Vec<(u64, String, PathBuf, String)> = Vec::new();
    for path in sorted_glob(&folder, "*.md").map_err(engine)? {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Some((ordinal, role)) = parse_round_filename(&name) else { continue };
        let Some(bytes) = edits.read(&path)? else { continue };
        match String::from_utf8(bytes) {
            Ok(text) => rounds.push((ordinal, role, path, text)),
            Err(_) => carried.notices.push(format!("  [알림] 라운드를 읽지 못해 그대로 두었다: {} (UTF-8 이 아니다)", display(&path))),
        }
    }
    rounds.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let name = |path: &Path| path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let views: Vec<V1Round> = rounds
        .iter()
        .map(|(_, role, path, text)| V1Round { role, text, held: held.contains(&format!("{ticket}/{}", name(path))) })
        .collect();
    let marked = with_v1_submissions(&views, live, at).map_err(|error| engine(EngineError::new("깊이 초과", format!("{error}: {}", display(&folder)))))?;
    for ((_, _, path, _), text) in rounds.iter().zip(marked) {
        if let Some(text) = text.filter(|_| scope.covers(path)) {
            edits.write(path, text.into_bytes())?;
            carried.rounds += 1;
        }
    }
    Ok(())
}
