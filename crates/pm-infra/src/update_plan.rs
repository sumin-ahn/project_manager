//! 갱신 계획 (Python `app/update_plan.plan`·`_resolve_engine_sync_plan`, `infra/update_paths` 의 형, R6-01 이 넘긴 `_render_eq_dst`·
//! `_render_outputs`·`_SKILL_CARD_*`, R6-06 설계 8장 차례 4~8·9장). 쓰기가 없다.
//!
//! 출하 목록(`shipped::entry_shipping`)의 경로마다 쓰기 전 자리 확인(R6-02 `preflight_render_outputs`, 거절은 모두 모은다) → new 만들기(그릴
//! 파일은 여기서 모두 그린다) → dest 내용 해시 → 3방향 판정(pm-core `update_rules::judge_shipped`). 엔진 사본 행은 건너뛴다. 출하 파일
//! 기록에만 있는 경로는 표 9-2 로 판정하되, 홈 manifest 나 계획 manifest 가 소유하지 않는 경로(엔진 사본 자리 포함)와 계획 경로와 대소문자만
//! 다른 경로는 지우지 않는다(기록만 지운다). "같음" 은 내용 해시(`content_sha256`)가 같음이다(K5).

use crate::ctx::Ctx;
use crate::harness::contract::{ListingCtx, ModelListings};
use crate::fs::FsError;
use crate::install_files::{preflight_render_outputs, read_dest_bytes, DestError, DestRoot};
use crate::install_receipt::InstallReceipt;
use crate::manifest_store::is_board_separated;
use crate::paths::display;
use crate::process::{ChildEnv, SystemClock};
use crate::render::RenderCtx;
use crate::shipped::{entry_shipping, render_shipped, EntryShipping, ShippedError, ShippedFile};
use crate::skill_inventory::installed_skill_entry_names;
use crate::ticket_store::dominant_newline;
use crate::update_manifest::{load_plan_manifest, notation_map, notation_template_dirs, PlanManifestError};
use pm_core::adapter_judgment::content_sha256;
use pm_core::exit::{EngineError, PmError};
use pm_core::manifest_rules::{manifest_owner_index, source_root_rel, ManifestEntry, MANIFEST_SELF_REL};
use pm_core::render_rules::{draw_for, render_minimal, Draw, DrawKind, RenderError};
use pm_core::shipped_record::{entry_kind, EntryKind, ShippedEntry};
use pm_core::shipped_rules::is_engine_copy;
use pm_core::update_rules::{
    is_agent_card, judge_dropped, judge_shipped, plan_line, BackupReason, FileAction, PlanManifest, KIND_DELETE, KIND_NEW, KIND_RENDER, KIND_UPDATE,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const LF: &str = "\n";
/// 스킬 카드 경로 `(뿌리)/(이름)/SKILL.md` 의 뿌리(`_SKILL_CARD_ROOTS`)와 파일 이름(`_SKILL_CARD_FILE`).
const SKILL_CARD_ROOTS: [(&str, &str); 2] = [(".claude", "skills"), (".agents", "skills")];
const SKILL_CARD_FILE: &str = "SKILL.md";
const SKILL_CARD_PARTS: usize = 4;

/// 쓸 내용 — 그린 LF 글(새 파일이면 원본 글의 지배 줄 끝, 있던 파일이면 그 파일의 줄 끝으로 쓴다), 또는 출하 바이트 그대로.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewContent {
    Text { text: String, new_file_newline: &'static str },
    Bytes(ShippedFile),
}

impl NewContent {
    fn bytes(&self) -> &[u8] {
        match self {
            NewContent::Text { text, .. } => text.as_bytes(),
            NewContent::Bytes(file) => file.bytes,
        }
    }
}

/// 출하 파일 하나의 계획.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedFile {
    pub rel: String,
    /// 쓸 때의 계획 줄 종류(new·update·render).
    pub kind: &'static str,
    pub new: NewContent,
    pub new_sha256: String,
    pub dest_sha256: Option<String>,
    pub base: Option<String>,
    pub action: FileAction,
    pub per_clone: bool,
    pub executable: bool,
}

/// 출하에서 빠진 경로 하나의 계획.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DroppedFile {
    pub rel: String,
    pub base: String,
    pub dest_sha256: Option<String>,
    pub action: FileAction,
}

/// 계획 — 계획 manifest, 출하 파일(계획 차례), 빠진 경로(경로 차례), 기록에서만 지울 경로(기록에 든 카드), 자리 거절 글, 그리기 실패 글.
#[derive(Clone, Debug)]
pub struct UpdatePlan {
    pub manifest: PlanManifest,
    pub files: Vec<PlannedFile>,
    pub dropped: Vec<DroppedFile>,
    pub record_only: Vec<String>,
    pub refusals: Vec<String>,
    pub render_error: Option<String>,
}

/// 이 OS 의 구분자로 보인 홈 상대 경로(Python 계획 줄의 `str(Path)`).
pub fn os_rel(rel: &str) -> String {
    display(&rel.split('/').collect::<PathBuf>())
}

impl UpdatePlan {
    fn writes(&self) -> impl Iterator<Item = &PlannedFile> {
        self.files.iter().filter(|file| matches!(file.action, FileAction::Write | FileAction::BackupThenWrite(_)))
    }

    fn deletes(&self) -> impl Iterator<Item = &DroppedFile> {
        self.dropped.iter().filter(|file| file.action == FileAction::Delete)
    }

    /// 계획 줄(쓰기 차례, 그 뒤 지우기). 자기 행 manifest 는 manifest 글 표기(`/`), 그 밖은 이 OS 표기다.
    pub fn lines(&self) -> Vec<String> {
        let shown = |rel: &str| if rel == MANIFEST_SELF_REL { rel.to_string() } else { os_rel(rel) };
        self.writes()
            .map(|file| plan_line(file.kind, &shown(&file.rel)))
            .chain(self.deletes().map(|file| plan_line(KIND_DELETE, &shown(&file.rel))))
            .collect()
    }

    /// 계획 줄 수(쓰기와 지우기).
    pub fn change_count(&self) -> usize {
        self.writes().count() + self.deletes().count()
    }

    /// N1 대상(사용자가 고친 엔진 소유 파일).
    pub fn user_modified(&self) -> Vec<String> {
        self.files.iter().filter(|file| file.action == FileAction::BackupThenWrite(BackupReason::UserModified)).map(|file| file.rel.clone()).collect()
    }

    /// N2 대상(출하에서 빠졌고 사용자가 고친 파일).
    pub fn released(&self) -> Vec<String> {
        self.dropped.iter().filter(|file| file.action == FileAction::Release).map(|file| file.rel.clone()).collect()
    }
}

/// `plan_files` 의 입력 — 계획 manifest 와 항목별 출하(같은 차례), 항목 경로 → 표기 판, 출하 파일 기록, 홈 manifest 항목(지우기 범위),
/// board 분리 여부, 그리기 conf.
pub struct PlanInputs<'a> {
    pub manifest: PlanManifest,
    pub shipping: Vec<EntryShipping>,
    pub notation: BTreeMap<String, Vec<String>>,
    pub records: &'a BTreeMap<String, ShippedEntry>,
    pub home_entries: &'a [ManifestEntry],
    pub board_separated: bool,
    pub conf: &'a [(String, String)],
}

fn engine(error: impl Into<EngineError>) -> PmError {
    PmError::Engine(error.into())
}

/// 엔진 소유 기록 항목의 해시(카드·설정·진입 문서 항목은 base 가 아니다).
fn engine_owned_base(records: &BTreeMap<String, ShippedEntry>, rel: &str) -> Option<String> {
    match records.get(rel) {
        Some(ShippedEntry::EngineOwned { sha256 }) if entry_kind(rel) == EntryKind::EngineOwned => Some(sha256.clone()),
        _ => None,
    }
}

/// 쓰기 전 자리 확인 — 거절은 그 글을 모은다(참), 그 밖의 오류는 올린다.
fn preflight(root: &DestRoot, rel: &str, refusals: &mut Vec<String>) -> Result<bool, PmError> {
    match preflight_render_outputs(root, &[rel]) {
        Ok(()) => Ok(false),
        Err(DestError::Refused(refusal)) => {
            refusals.push(refusal.message().to_string());
            Ok(true)
        }
        Err(error) => Err(engine(error)),
    }
}

/// dest 내용 해시(없으면 None).
fn dest_hash(root: &DestRoot, rel: &str) -> Result<Option<String>, PmError> {
    match read_dest_bytes(root, rel) {
        Ok(bytes) => Ok(Some(content_sha256(&bytes))),
        Err(error) if error.is_absent() => Ok(None),
        Err(error) => Err(crate::update_apply::about_target(error, "읽기", rel)),
    }
}

/// 그리기 결과 — 누출(막는 조건)은 글로, 그 밖은 엔진 오류로.
enum Drawn {
    Text(String),
    Leak(String),
}

fn drawn(result: Result<String, ShippedError>) -> Result<Drawn, PmError> {
    match result {
        Ok(text) => Ok(Drawn::Text(text)),
        Err(ShippedError::Render(RenderError::Leak(error))) => Ok(Drawn::Leak(error.to_string())),
        Err(ShippedError::Render(RenderError::Engine(error))) => Err(PmError::Engine(error)),
        Err(ShippedError::Render(other)) => Err(engine(EngineError::new(other.type_name().to_string(), other.to_string()))),
        Err(other) => Err(engine(EngineError::new("RuntimeError", other.to_string()))),
    }
}

/// 그린 파일의 계획 줄 종류 — 전면은 render, 최소는 호출 표기가 글을 바꾸면 render, 아니면 있음·없음에 따라 update·new.
fn draw_kind(draw: &Draw, file: &ShippedFile, render: &RenderCtx, exists: bool) -> Result<&'static str, PmError> {
    let plain = if exists { KIND_UPDATE } else { KIND_NEW };
    match draw.kind {
        DrawKind::Full => Ok(KIND_RENDER),
        DrawKind::Copy => Ok(plain),
        DrawKind::Minimal if draw.notation.is_none() => Ok(plain),
        DrawKind::Minimal => {
            let source = file.text().map_err(|error| engine(EngineError::new("RuntimeError", error.to_string())))?;
            let notation_only = Draw { kind: DrawKind::Minimal, notation: draw.notation.clone(), flat_command: None, codex_detail: None };
            let changed = render_minimal(&source, file.key, &notation_only, render.skill_names).map_err(|error| engine(EngineError::new(error.type_name().to_string(), error.to_string())))?;
            Ok(if changed != source { KIND_RENDER } else { plain })
        }
    }
}

/// `_skill_names_after_apply` — 설치된 스킬 이름에 계획이 내는 스킬 카드 이름을 더한다(갱신 뒤의 이름으로 그린다, 정렬·겹침 없음).
pub fn skill_names_after(installed: Vec<String>, shipping: &[EntryShipping]) -> Vec<String> {
    let mut names: BTreeSet<String> = installed.into_iter().collect();
    for shipped in shipping {
        let EntryShipping::Files(files) = shipped else { continue };
        for (dest, _) in files {
            let parts: Vec<&str> = dest.split('/').collect();
            if parts.len() == SKILL_CARD_PARTS && SKILL_CARD_ROOTS.contains(&(parts[0], parts[1])) && parts[3] == SKILL_CARD_FILE {
                names.insert(parts[2].to_string());
            }
        }
    }
    names.into_iter().collect()
}

/// 출하 파일 하나의 new — 자기 행 manifest 는 계획 manifest 글, 그리지 않는 파일은 출하 바이트.
fn new_content(manifest: &PlanManifest, entry: &ManifestEntry, dest: &str, file: &ShippedFile, inputs: &PlanInputs, render: &RenderCtx)
    -> Result<Result<(NewContent, Draw), String>, PmError> {
    if dest == MANIFEST_SELF_REL {
        let draw = Draw { kind: DrawKind::Copy, notation: None, flat_command: None, codex_detail: None };
        return Ok(Ok((NewContent::Text { text: manifest.text.clone(), new_file_newline: LF }, draw)));
    }
    let notation = inputs.notation.get(&entry.path.replace('\\', "/")).map(Vec::as_slice);
    let draw = draw_for(entry, dest, file.is_text(), notation);
    if draw.kind == DrawKind::Copy {
        return Ok(Ok((NewContent::Bytes(*file), draw)));
    }
    Ok(match drawn(render_shipped(render, file, inputs.conf, &draw, Some(dest), true))? {
        Drawn::Text(text) => {
            let new_file_newline = std::str::from_utf8(file.bytes).map_or(LF, |source| dominant_newline(source, LF));
            Ok((NewContent::Text { text, new_file_newline }, draw))
        }
        Drawn::Leak(message) => Err(message),
    })
}

/// 지울 수 있는 자리인가 — 홈 manifest 나 계획 manifest 가 소유하고 그 항목이 엔진 사본 행이 아니다.
fn deletable(rel: &str, inputs: &PlanInputs) -> bool {
    [inputs.home_entries, inputs.manifest.entries.as_slice()].iter().any(|entries| {
        manifest_owner_index(entries, rel, inputs.board_separated).is_some_and(|index| !is_engine_copy(&source_root_rel(&entries[index]).replace('\\', "/")))
    })
}

/// 출하에서 빠진 경로(디스크에 무엇이 열리는 자리)의 이름 상태. 대소문자를 가리지 않는 파일 시스템(Windows, macOS 기본값)에서는 기록의
/// `PM-BOOTSTRAP/SKILL.md` 가 계획의 `pm-bootstrap/SKILL.md` 와 같은 파일로 열리고, 그 파일을 지우면 계획의 파일이 지워진다. 그래서 지우기
/// 판정 전에 계획 때 이름을 확인한다(쓰기 단계 `remove_dest_file` 의 정확한 이름 확인에서 거절이 나지 않게).
enum DroppedName {
    /// 계획한 경로(대소문자만 다름)와 같은 파일 — 이제 계획의 파일이라 기록에서만 뺀다.
    SameAsPlanned,
    /// 정확한 이름의 항목이 없는데 대소문자만 다른 다른 파일이 열린다 — 사용자 파일로 남기고 알린다(N2).
    OtherCase,
    /// 정확한 이름의 자기 파일 — 표 9-2 대로 판정한다.
    Own,
}

fn dropped_name_state(root: &Path, rel: &str, planned: &BTreeSet<String>) -> Result<DroppedName, PmError> {
    let folded = rel.to_lowercase();
    for twin in planned.iter().filter(|planned| planned.to_lowercase() == folded) {
        if same_file(&dest_path(root, rel), &dest_path(root, twin))? {
            return Ok(DroppedName::SameAsPlanned);
        }
    }
    Ok(if exact_name_exists(root, rel)? { DroppedName::Own } else { DroppedName::OtherCase })
}

/// 홈 상대 `/` 경로를 마디마다 이은 경로.
fn dest_path(root: &Path, rel: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(rel.split('/'));
    path
}

/// 홈 아래 경로의 마디마다 부모 폴더 목록에 정확히 같은 이름이 있는가(자리 확인이 링크를 거절한 뒤에 부른다).
fn exact_name_exists(root: &Path, rel: &str) -> Result<bool, PmError> {
    let mut parent = root.to_path_buf();
    for part in rel.split('/') {
        let names = std::fs::read_dir(&parent).map_err(|error| engine(FsError::io(error, &parent)))?;
        let mut found = false;
        for name in names {
            let name = name.map_err(|error| engine(FsError::io(error, &parent)))?;
            found |= name.file_name() == std::ffi::OsStr::new(part);
        }
        if !found {
            return Ok(false);
        }
        parent.push(part);
    }
    Ok(true)
}

/// 두 경로가 같은 파일인가 — 둘 다 열리고 장치·아이노드가 같다(Unix). 하나라도 없으면 다른 파일이다.
#[cfg(unix)]
fn same_file(left: &Path, right: &Path) -> Result<bool, PmError> {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::symlink_metadata(left), std::fs::symlink_metadata(right)) {
        (Ok(left), Ok(right)) => Ok(left.dev() == right.dev() && left.ino() == right.ino()),
        _ => Ok(false),
    }
}

/// 두 경로가 같은 파일인가 — Windows 는 파일 ID 를 안정 API 로 읽지 못해, 실제 이름(대소문자 포함)으로 푼 최종 경로가 같은지 본다
/// (`canonicalize` 는 GetFinalPathNameByHandle 이다). 하나라도 없으면 다른 파일이다.
#[cfg(windows)]
fn same_file(left: &Path, right: &Path) -> Result<bool, PmError> {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => Ok(left == right),
        _ => Ok(false),
    }
}

/// 계획 — 출하 파일마다 자리 확인·new·판정, 그 뒤 출하에서 빠진 경로. 자리 거절과 그리기 실패는 모아 돌려주고(쓰기 전 막는 조건), 원본
/// 없음(`Missing` 이고 `@target-owned` 아님, 빌드가 막는 자리)·읽기 실패는 엔진 오류다.
pub fn plan_files(root: &DestRoot, render: &RenderCtx, inputs: PlanInputs) -> Result<UpdatePlan, PmError> {
    let mut files = Vec::new();
    let mut refusals = Vec::new();
    let mut render_error = None;
    let mut planned: BTreeSet<String> = BTreeSet::new();
    for (index, entry) in inputs.manifest.entries.iter().enumerate() {
        let shipped_files = match inputs.shipping.get(index) {
            Some(EntryShipping::Files(shipped_files)) => shipped_files,
            Some(EntryShipping::EngineCopy | EntryShipping::Missing { target_owned: true }) => continue,
            Some(EntryShipping::Missing { target_owned: false }) | None => {
                return Err(engine(EngineError::new("RuntimeError", format!("출하 원본이 실행 파일에 없다: {}", entry.path))));
            }
        };
        for (dest, file) in shipped_files {
            if !planned.insert(dest.clone()) {
                continue;
            }
            if preflight(root, dest, &mut refusals)? {
                continue;
            }
            let (new, draw) = match new_content(&inputs.manifest, entry, dest, file, &inputs, render)? {
                Ok(made) => made,
                Err(message) => {
                    render_error.get_or_insert(message);
                    continue;
                }
            };
            let dest_sha256 = dest_hash(root, dest)?;
            let new_sha256 = content_sha256(new.bytes());
            let per_clone = is_agent_card(dest);
            let base = if per_clone { None } else { engine_owned_base(inputs.records, dest) };
            let action = judge_shipped(base.as_deref(), dest_sha256.as_deref(), dest_sha256.as_deref() == Some(new_sha256.as_str()), per_clone);
            let kind = if dest == MANIFEST_SELF_REL {
                if dest_sha256.is_some() { KIND_UPDATE } else { KIND_NEW }
            } else {
                draw_kind(&draw, file, render, dest_sha256.is_some())?
            };
            let executable = matches!(new, NewContent::Bytes(_)) && file.executable;
            files.push(PlannedFile { rel: dest.clone(), kind, new, new_sha256, dest_sha256, base, action, per_clone, executable });
        }
    }
    let mut dropped = Vec::new();
    let mut record_only = Vec::new();
    for (rel, entry) in inputs.records {
        let ShippedEntry::EngineOwned { sha256 } = entry else { continue };
        if planned.contains(rel) {
            if is_agent_card(rel) {
                record_only.push(rel.clone());
            }
            continue;
        }
        if !deletable(rel, &inputs) {
            dropped.push(DroppedFile { rel: rel.clone(), base: sha256.clone(), dest_sha256: None, action: FileAction::Forget });
            continue;
        }
        if preflight(root, rel, &mut refusals)? {
            continue;
        }
        let dest_sha256 = dest_hash(root, rel)?;
        let action = match dest_sha256 {
            None => FileAction::Forget,
            Some(_) => match dropped_name_state(root.path(), rel, &planned)? {
                DroppedName::SameAsPlanned => FileAction::Forget,
                DroppedName::OtherCase => FileAction::Release,
                DroppedName::Own => judge_dropped(sha256, dest_sha256.as_deref()),
            },
        };
        dropped.push(DroppedFile { rel: rel.clone(), base: sha256.clone(), dest_sha256, action });
    }
    Ok(UpdatePlan { manifest: inputs.manifest, files, dropped, record_only, refusals, render_error })
}

/// 계획을 멈춘 까닭 — 거절 줄(`[중단] …`, 표준 오류)과 엔진 오류.
#[derive(Debug)]
pub enum PlanStop {
    Refused(Vec<String>),
    Error(PmError),
}

impl From<PmError> for PlanStop {
    fn from(error: PmError) -> Self {
        PlanStop::Error(error)
    }
}

/// `_resolve_engine_sync_plan` — 홈 manifest 로 계획 manifest 를 고르고(N5·N7 거절), 표기 맥락(설치 기록 하네스), 출하 목록, 갱신 뒤의 스킬
/// 이름으로 그리는 맥락을 만들어 `plan_files` 를 부른다. 쓰기가 없다. `conf` 는 추론 값 정리 판정이 남긴 값이고 모델 목록 조회 기억은
/// 부르는 쪽 것을 함께 쓴다.
pub fn plan_update(
    ctx: &Ctx,
    root: &DestRoot,
    listings: &mut ModelListings,
    child_env: &ChildEnv,
    receipt: &InstallReceipt,
    harnesses: &[&str],
    conf: &[(String, String)],
) -> Result<UpdatePlan, PlanStop> {
    let (manifest, home_entries) = match load_plan_manifest(root.path()) {
        Ok(loaded) => loaded,
        Err(error) => {
            return Err(match error.refusal_line() {
                Some(line) => PlanStop::Refused(vec![line]),
                None => match error {
                    PlanManifestError::Engine(error) => PlanStop::Error(PmError::Engine(error)),
                    _ => unreachable!("거절 줄이 없는 갈래는 엔진 오류다"),
                },
            })
        }
    };
    let board_separated = is_board_separated(root.path()).map_err(engine)?;
    let notation = notation_map(&notation_template_dirs(&manifest, harnesses)).map_err(|error| engine(EngineError::new("RuntimeError", error.to_string())))?;
    let shipping = entry_shipping(&manifest.entries, board_separated);
    let skill_names = skill_names_after(installed_skill_entry_names(&ctx.home).map_err(engine)?, &shipping);
    let listing = ListingCtx { listings: RefCell::new(listings), env: ctx.env, base: &ctx.home.root, clock: Arc::new(SystemClock), interrupt: None };
    let render = RenderCtx { home_root: root.path(), child_env, listing: &listing, skill_names: &skill_names };
    let inputs = PlanInputs { manifest, shipping, notation, records: &receipt.shipped, home_entries: &home_entries, board_separated, conf };
    Ok(plan_files(root, &render, inputs)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::Env;
    use crate::tempdir::TempDir;
    use pm_core::manifest_rules::parse_manifest_line;
    use std::path::Path;
    use std::sync::Arc;

    fn shipped(key: &'static str, text: &'static str) -> ShippedFile {
        ShippedFile { key, bytes: text.as_bytes(), sha256: "-", executable: false }
    }

    fn entry(line: &str) -> ManifestEntry {
        parse_manifest_line(line).unwrap()
    }

    /// 손으로 만든 출하 목록으로 계획한다.
    fn plan_with(root: &Path, entries: Vec<ManifestEntry>, shipping: Vec<EntryShipping>, records: &BTreeMap<String, ShippedEntry>, conf: &[(String, String)]) -> Result<UpdatePlan, PmError> {
        let pinned = DestRoot::pin(root).unwrap();
        let mut listings = ModelListings::new();
        let env = Env::from_pairs(Vec::<(String, String)>::new());
        let listing = ListingCtx { listings: std::cell::RefCell::new(&mut listings), env: &env, base: root, clock: Arc::new(SystemClock), interrupt: None };
        let child_env: ChildEnv = Vec::new();
        let names = vec!["pm-x".to_string()];
        let render = RenderCtx { home_root: root, child_env: &child_env, listing: &listing, skill_names: &names };
        let manifest = PlanManifest { entries, text: "# m\n".into(), variants: vec!["claude_code".into()], added: Vec::new(), conflicts: Vec::new() };
        let home_entries = manifest.entries.clone();
        plan_files(&pinned, &render, PlanInputs { manifest, shipping, notation: BTreeMap::new(), records, home_entries: &home_entries, board_separated: false, conf })
    }

    fn write(root: &Path, rel: &str, bytes: &[u8]) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// 홈 트리 바이트(경로, 종류, 내용).
    fn tree(root: &Path) -> Vec<(String, String)> {
        fn walk(base: &Path, dir: &Path, found: &mut Vec<(String, String)>) {
            for item in std::fs::read_dir(dir).unwrap().flatten() {
                let path = item.path();
                let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.file_type().is_symlink() {
                    found.push((rel, "link".into()));
                } else if meta.is_dir() {
                    found.push((rel.clone(), "dir".into()));
                    walk(base, &path, found);
                } else if meta.is_file() {
                    found.push((rel, format!("{:?}", std::fs::read(&path).unwrap())));
                } else {
                    found.push((rel, "other".into()));
                }
            }
        }
        let mut found = Vec::new();
        walk(root, root, &mut found);
        found.sort();
        found
    }

    fn engine_owned(sha: &str) -> ShippedEntry {
        ShippedEntry::EngineOwned { sha256: sha.to_string() }
    }

    /// 손으로 만든 출하 목록으로: 판정 다섯 갈래와 카드, 줄 끝만 다름은 그대로(K5), UTF-8 아닌 dest, 엔진 사본 행 건너뜀, 출하에서 빠진 경로
    /// 셋 갈래와 지우기 범위(소유 밖·대소문자만 다름), 새 파일의 그리기 실패가 계획 때, 링크 파일·상위 링크·폴더 자리·상위 파일·FIFO 를 모두 모아
    /// 거절하고 홈 트리가 그대로, 원본 없음은 엔진 오류(Python `test_plan_*` 넷, `test_render_comparison_ignores_newline_*`,
    /// `test_plan_with_dest_root_*` 셋 옮김·바꿔 옮김). 실행 파일 안 출하본의 `plan_update` 는 `update_apply::tests` 가 끝까지 본다.
    #[test]
    fn plans_judgments_drops_and_refusals() {
        let d = TempDir::new();
        let root = d.path().join("home");
        std::fs::create_dir_all(&root).unwrap();
        let entries = vec![entry("wiki"), entry(".claude/agents    @render"), entry(".project_manager/tools/board.py"), entry("gone.md")];
        let source = shipped("templates/x/wiki/a.md", "a\nb\n");
        let wiki: Vec<(String, ShippedFile)> = ["same", "crlf", "edited", "unrecorded", "fresh", "binary", "recorded"]
            .iter()
            .map(|name| (format!("wiki/{name}.md"), source))
            .collect();
        let card = shipped("templates/x/.claude/agents/dev.md", "model: x\n");
        let shipping = vec![
            EntryShipping::Files(wiki),
            EntryShipping::Files(vec![(".claude/agents/dev.md".into(), card)]),
            EntryShipping::EngineCopy,
            EntryShipping::Missing { target_owned: true },
        ];
        write(&root, "wiki/same.md", b"a\nb\n");
        write(&root, "wiki/crlf.md", b"a\r\nb\r\n");
        write(&root, "wiki/edited.md", b"mine\n");
        write(&root, "wiki/unrecorded.md", b"old\n");
        write(&root, "wiki/binary.md", b"\xff\xfe");
        write(&root, "wiki/recorded.md", b"old\n");
        write(&root, ".claude/agents/dev.md", b"model: mine\n");
        write(&root, "gone.md", b"g\n");
        write(&root, "wiki/Gone2.md", b"g\n");
        write(&root, "outside-scope.md", b"o\n");
        write(&root, "wiki/kept.md", b"user\n");
        let old = content_sha256(b"old\n");
        let records: BTreeMap<String, ShippedEntry> = [
            ("wiki/edited.md", engine_owned(&content_sha256(b"base\n"))),
            ("wiki/recorded.md", engine_owned(&old)),
            (".claude/agents/dev.md", engine_owned("card")),
            ("gone.md", engine_owned(&content_sha256(b"g\n"))),
            ("wiki/kept.md", engine_owned(&content_sha256(b"base\n"))),
            ("wiki/missing.md", engine_owned("m")),
            ("wiki/SAME.md", engine_owned(&content_sha256(b"a\nb\n"))),
            ("outside-scope.md", engine_owned(&content_sha256(b"o\n"))),
        ]
        .into_iter()
        .map(|(rel, entry)| (rel.to_string(), entry))
        .collect();
        let before = tree(&root);
        let plan = plan_with(&root, entries.clone(), shipping.clone(), &records, &[]).unwrap();
        assert_eq!(tree(&root), before, "계획이 홈을 바꿨다");
        let actions: Vec<(&str, FileAction, &str)> = plan.files.iter().map(|file| (file.rel.as_str(), file.action, file.kind)).collect();
        use BackupReason::*;
        use FileAction::*;
        assert_eq!(
            actions,
            [
                ("wiki/same.md", Keep, KIND_UPDATE),
                ("wiki/crlf.md", Keep, KIND_UPDATE),
                ("wiki/edited.md", BackupThenWrite(UserModified), KIND_UPDATE),
                ("wiki/unrecorded.md", BackupThenWrite(NewlyOwned), KIND_UPDATE),
                ("wiki/fresh.md", Write, KIND_NEW),
                ("wiki/binary.md", BackupThenWrite(NewlyOwned), KIND_UPDATE),
                ("wiki/recorded.md", Write, KIND_UPDATE),
                (".claude/agents/dev.md", Write, KIND_RENDER),
            ]
        );
        assert!(plan.files.iter().find(|file| file.rel == ".claude/agents/dev.md").is_some_and(|file| file.per_clone && file.base.is_none()));
        assert_eq!(plan.record_only, [".claude/agents/dev.md"]);
        let dropped: Vec<(&str, FileAction)> = plan.dropped.iter().map(|file| (file.rel.as_str(), file.action)).collect();
        assert_eq!(
            dropped,
            [("gone.md", Delete), ("outside-scope.md", Forget), ("wiki/SAME.md", Forget), ("wiki/kept.md", Release), ("wiki/missing.md", Forget)]
        );
        assert_eq!(plan.user_modified(), ["wiki/edited.md"]);
        assert_eq!(plan.released(), ["wiki/kept.md"]);
        assert_eq!(plan.change_count(), 7);
        assert_eq!(plan.lines().last().unwrap(), &format!("  [delete] {}", os_rel("gone.md")));
        assert_eq!(plan.lines()[0], format!("  [update] {}", os_rel("wiki/edited.md")));
        assert!(plan.refusals.is_empty() && plan.render_error.is_none());

        // 새 파일의 그리기 실패는 계획 때 난다(쓰기 전, D11) — 빈 프로젝트 이름.
        let leaky = shipped("templates/x/wiki/r.md", "{{PROJECT_NAME}}\n");
        let render_entries = vec![entry("wiki    @render")];
        let leak = plan_with(&root, render_entries, vec![EntryShipping::Files(vec![("wiki/new-render.md".into(), leaky)])], &BTreeMap::new(), &[("project.name".into(), String::new())]).unwrap();
        assert!(leak.render_error.as_deref().is_some_and(|text| text.contains("project.name")), "{:?}", leak.render_error);
        assert!(!root.join("wiki/new-render.md").exists());

        // `@render` 폴더 안: 텍스트는 확장자와 무관하게 그리고(토큰 채움), UTF-8 이 아닌 파일은 출하 바이트 그대로다. 새 파일은 원본 글의
        // 줄 끝(CRLF 원본이면 CRLF)으로 쓴다(Python `test_render_dir_text_files_rendered_binary_copied`·
        // `test_render_write_uses_source_notation_for_new_destination`).
        let toml = shipped("templates/x/.claude/agents/d.toml", "description = \"{{PROJECT_NAME}}\"\r\n");
        let binary = ShippedFile { key: "templates/x/.claude/agents/icon.bin", bytes: b"\xff\xfe\x00binary\x00", sha256: "-", executable: false };
        let files = vec![(".claude/agents/d.toml".to_string(), toml), (".claude/agents/icon.bin".to_string(), binary)];
        let conf = [("project.name".to_string(), "acme".to_string())];
        let drawn = plan_with(&root, vec![entry(".claude/agents    @render")], vec![EntryShipping::Files(files)], &BTreeMap::new(), &conf).unwrap();
        assert!(drawn.render_error.is_none(), "{:?}", drawn.render_error);
        match &drawn.files[0].new {
            NewContent::Text { text, new_file_newline } => assert_eq!((text.as_str(), *new_file_newline), ("description = \"acme\"\n", "\r\n")),
            NewContent::Bytes(_) => panic!("텍스트 렌더 파일을 복사로 계획했다"),
        }
        assert!(matches!(&drawn.files[1].new, NewContent::Bytes(file) if file.bytes == b"\xff\xfe\x00binary\x00"));

        // 원본 없음(`@target-owned` 아님)은 엔진 오류.
        assert!(plan_with(&root, vec![entry("x")], vec![EntryShipping::Missing { target_owned: false }], &BTreeMap::new(), &[]).is_err());

        // 자리 거절 다섯(링크 파일·상위 링크·폴더 자리·상위 파일·FIFO)을 모두 모으고 홈 트리는 그대로다.
        #[cfg(unix)]
        {
            let outside = d.path().join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("o.md"), "밖\n").unwrap();
            let bad = d.path().join("bad");
            std::fs::create_dir_all(bad.join("wiki")).unwrap();
            std::os::unix::fs::symlink(outside.join("o.md"), bad.join("wiki/link.md")).unwrap();
            std::os::unix::fs::symlink(&outside, bad.join("linked")).unwrap();
            std::fs::create_dir_all(bad.join("wiki/folder.md")).unwrap();
            std::fs::write(bad.join("plainfile"), "f\n").unwrap();
            let fifo = std::ffi::CString::new(bad.join("wiki/fifo.md").to_string_lossy().as_bytes()).unwrap();
            // SAFETY: NUL 로 끝나는 경로 글이다.
            assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
            let rels = ["wiki/link.md", "linked/a.md", "wiki/folder.md", "plainfile/a.md", "wiki/fifo.md", "wiki/ok.md"];
            let files: Vec<(String, ShippedFile)> = rels.iter().map(|rel| (rel.to_string(), source)).collect();
            let before = tree(&bad);
            let refused = plan_with(&bad, vec![entry("wiki"), entry("linked"), entry("plainfile")], vec![EntryShipping::Files(files), EntryShipping::Files(Vec::new()), EntryShipping::Files(Vec::new())], &BTreeMap::new(), &[]).unwrap();
            assert_eq!(refused.refusals.len(), 5, "{:?}", refused.refusals);
            assert!(refused.refusals[0].starts_with("dst 위치가 symlink 입니다: "), "{:?}", refused.refusals);
            assert!(refused.refusals[1].starts_with("dst 조상 경로가 symlink 입니다: "));
            assert!(refused.refusals[2].starts_with("dst 위치에 기존 디렉토리가 있어 파일을 쓸 수 없습니다: "));
            assert!(refused.refusals[3].starts_with("dst 조상 경로에 디렉토리가 아닌 파일이 있습니다: "));
            assert!(refused.refusals[4].starts_with("dst 위치가 일반 파일이 아닙니다(FIFO·장치 등): "));
            assert_eq!(refused.files.len(), 1);
            assert_eq!(tree(&bad), before);
            assert_eq!(std::fs::read_to_string(outside.join("o.md")).unwrap(), "밖\n");
        }
    }
}
