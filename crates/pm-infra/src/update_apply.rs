//! 갱신 쓰기 단계 (Python `app/update_finish.back_up_newly_owned`, `app/update_render.apply`, `app/update_adapters.sync_adapter_configs`·
//! `_print_adapter_config_finding`, R6-06 설계 8장 차례 12~16).
//!
//! 백업은 모두 먼저 한다(git 이 추적하고 바뀌지 않은 파일은 건너뛴다, R6-02 `backup_before_inplace_edit`). 파일 쓰기는 같은 폴더의 새 임시
//! 파일(성분마다 링크를 거절하고 새로 만들기로만 연다, R6-02 `create_new_nofollow`)에 다 쓴 뒤 이름 바꾸기로 끼운다 — 도중 실패에 반쯤 쓴
//! 파일이 남지 않고, 하네스가 읽는 중인 훅 파일도 옛 내용을 끝까지 읽는다(R7-09 넘김). 쓰기 직전에 자리 종류와 내용 해시를 다시 보아 계획
//! 뒤 바뀌었으면 멈춘다. 지우기는 기록과 내용이 같을 때만 R6-02 `remove_dest_file` 로 한다(K2). 어댑터 설정은 R6-03 판정·받아들이기를 쓰고
//! 기록은 쓰지 않는다(부르는 쪽이 끝에 한 번 쓴다).

use crate::adapter_config::{accept_adapter_config, AcceptError, AdapterJudgment};
use crate::clock::{today_local, Clock};
use crate::fs::{atomic_replace, FsError};
use crate::install_files::{
    backup_before_inplace_edit, create_new_nofollow, dest_leaf_kind, ensure_dest_dir, read_dest_bytes, remove_dest_file, DestError, DestRoot, LeafKind,
};
use crate::install_git::git_safe_relpaths;
use crate::git::GitRunner;
use crate::ticket_store::dominant_newline;
use crate::update_plan::{DroppedFile, NewContent, PlannedFile, UpdatePlan};
use pm_core::adapter_judgment::{adapter_config_drift_summary, content_sha256, ConfigStatus, ADAPTER_BACKUP_HINT, ADAPTER_CONFIG_ACCEPT_HINT, ADAPTER_CONFIG_WINDOWS_HINT};
use pm_core::adapter_specs::{reapproval_note, ADAPTER_CONFIG_MANAGED};
use pm_core::exit::{EngineError, PmError};
use pm_core::install_rules::BACKUP_DIR_NAME;
use pm_core::shipped_record::{entry_kind, EntryKind, ReceiptPatch, ShippedEntry};
use pm_core::update_rules::FileAction;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const LF: &str = "\n";
const CRLF: &str = "\r\n";
/// 갱신 임시 파일 이름의 끝(`.<이름>.<pid>.<차례>.pm-update.tmp`).
const TEMP_TAIL: &str = ".pm-update.tmp";
/// 임시 이름 고르기의 상한(자리를 다른 것이 차지하면 다음 차례).
const TEMP_ATTEMPTS: u32 = 100;
/// 새 파일 권한(umask 적용) — 실행 출하본과 그 밖.
const NEW_EXECUTABLE_MODE: u32 = 0o777;
const NEW_FILE_MODE: u32 = 0o666;
/// 한 프로세스 안 임시 이름 차례.
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const RACED_REASON: &str = "판정 뒤 동시 편집 감지";
/// 어댑터 설정 받아들이기 오류 글의 단계 이름.
const ACCEPT_STEP: &str = "어댑터 config 받아들이기";

fn engine(error: impl Into<EngineError>) -> PmError {
    PmError::Engine(error.into())
}

/// 쓰기 단계의 엔진 오류에 대상의 홈 상대 경로를 붙인다 — OS 오류 글은 임시 파일 이름이나 백업 자리만 말해 어느 파일인지 알 수 없다
/// (`[엔진 오류] PermissionError: 쓰기 실패(.claude/skills/pm-bootstrap/SKILL.md): [Errno 13] …`). 오류 종류는 그대로다.
pub fn about_target(error: impl Into<EngineError>, step: &str, rel: &str) -> PmError {
    let mut error = error.into();
    error.detail = format!("{step} 실패({rel}): {}", error.detail);
    PmError::Engine(error)
}

fn dest_path(root: &Path, rel: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(rel.split('/'));
    path
}

fn changed(rel: &str, what: &str) -> DestError {
    DestError::PlanStateChanged(format!("계획 뒤 대상 상태가 달라져 갱신을 멈춥니다({rel}: {what}) — 계획에 없던 처리를 하지 않기 위해 남은 파일을 쓰지 않고 멈춥니다."))
}

/// 백업 전부(차례 12) — 백업 뒤 덮을 파일(사용자 수정·새로 소유) 가운데 git 이 되돌릴 수 없는 것을 `.pm_import_backups/<오늘>/<경로>`(순번)에
/// 둔다. (원본, 실제 백업 자리)를 돌려준다. 후보가 없으면 git 을 부르지 않는다.
pub fn back_up_files(git: &dyn GitRunner, clock: &dyn Clock, root: &DestRoot, plan: &UpdatePlan) -> Result<Vec<(String, String)>, PmError> {
    let candidates: Vec<String> =
        plan.files.iter().filter(|file| matches!(file.action, FileAction::BackupThenWrite(_))).map(|file| file.rel.clone()).collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let git_safe = git_safe_relpaths(git, root.path()).map_err(PmError::Engine)?;
    let date = today_local(clock).map_err(PmError::Engine)?;
    let backup_root = format!("{BACKUP_DIR_NAME}/{date}");
    let mut written = Vec::new();
    for rel in candidates {
        let done = backup_before_inplace_edit(root, std::slice::from_ref(&rel), Some(&backup_root), &git_safe).map_err(|error| about_target(error, "백업", &rel))?;
        written.extend(done);
    }
    Ok(written)
}

/// LF 글을 그 줄 끝으로.
fn with_newline(text: &str, newline: &str) -> String {
    if newline == LF { text.to_string() } else { text.replace(LF, newline) }
}

/// 덮은 파일의 권한 — 출하 바이트(복사) 파일은 실행 비트를 출하본에 맞추고, 그린 파일은 있던 권한 그대로.
#[cfg(unix)]
fn replaced_permissions(existing: std::fs::Permissions, file: &PlannedFile) -> std::fs::Permissions {
    use std::os::unix::fs::PermissionsExt;
    const READ_BITS: u32 = 0o444;
    const EXECUTE_BITS: u32 = 0o111;
    if !matches!(file.new, NewContent::Bytes(_)) {
        return existing;
    }
    let mode = existing.mode() & 0o7777;
    std::fs::Permissions::from_mode(if file.executable { mode | ((mode & READ_BITS) >> 2) } else { mode & !EXECUTE_BITS })
}

#[cfg(windows)]
fn replaced_permissions(existing: std::fs::Permissions, _file: &PlannedFile) -> std::fs::Permissions {
    existing
}

/// 같은 폴더에 새 임시 파일을 성분마다 링크를 거절하며 새로 만든다(자리를 무엇이 차지했으면 다음 차례 이름). (홈 상대 경로, 파일).
fn create_temp(root: &DestRoot, rel: &str, mode: u32) -> Result<(String, std::fs::File), DestError> {
    let (parent, name) = rel.rsplit_once('/').map_or(("", rel), |(parent, name)| (parent, name));
    for _ in 0..TEMP_ATTEMPTS {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp_name = format!(".{name}.{}.{sequence}{TEMP_TAIL}", std::process::id());
        let temp_rel = if parent.is_empty() { temp_name } else { format!("{parent}/{temp_name}") };
        root.check_unchanged()?;
        if let Some(file) = create_new_nofollow(root.path(), Path::new(&temp_rel), mode, false)? {
            return Ok((temp_rel, file));
        }
    }
    Err(DestError::Fs(FsError::Io { error: std::io::Error::other(format!("임시 파일 이름 {TEMP_ATTEMPTS}회 충돌: {rel}")), path: None, path2: None }))
}

/// 임시 파일에 다 쓰고 권한을 맞춘 뒤 이름 바꾸기로 끼운다. 실패하면 임시 파일을 지운다(지우기도 실패하면 `TempLeft`).
fn replace_with(root: &DestRoot, rel: &str, payload: &[u8], mode: u32, permissions: Option<std::fs::Permissions>) -> Result<(), DestError> {
    let (temp_rel, mut file) = create_temp(root, rel, mode)?;
    let temp = dest_path(root.path(), &temp_rel);
    let target = dest_path(root.path(), rel);
    let written = file
        .write_all(payload)
        .map_err(|error| FsError::io(error, &temp))
        .and_then(|()| match permissions {
            Some(permissions) => file.set_permissions(permissions).map_err(|error| FsError::io(error, &temp)),
            None => Ok(()),
        });
    drop(file);
    match written.and_then(|()| atomic_replace(&temp, &target)) {
        Ok(()) => Ok(()),
        Err(error) => match std::fs::remove_file(&temp) {
            Ok(()) => Err(DestError::Fs(error)),
            Err(cleanup) => Err(DestError::Fs(FsError::TempLeft { error: Box::new(error), temp: crate::paths::display(&temp), cleanup: Box::new(FsError::io(cleanup, &temp)) })),
        },
    }
}

/// 출하 파일 하나를 쓴다(차례 14). 쓰기 직전에 자리 종류(링크를 따라가지 않음)와 내용 해시가 계획 때와 같은지 본다. 있던 파일은 그 줄 끝을
/// 지키고(그린 글), 새 파일은 원본 글의 줄 끝이다. 출하 바이트는 그대로 쓴다.
pub fn write_planned(root: &DestRoot, file: &PlannedFile) -> Result<(), DestError> {
    let rel = file.rel.as_str();
    let current = match (dest_leaf_kind(root, rel)?, &file.dest_sha256) {
        (Some(LeafKind::Regular), Some(planned)) => {
            let bytes = read_dest_bytes(root, rel)?;
            if content_sha256(&bytes) != *planned {
                return Err(changed(rel, "계획 뒤 내용이 바뀌었습니다"));
            }
            Some(bytes)
        }
        (None, None) => None,
        (None, Some(_)) => return Err(changed(rel, "계획 뒤 사라졌습니다")),
        (Some(LeafKind::Regular), None) => return Err(changed(rel, "계획 때 없던 파일이 생겼습니다")),
        (Some(_), _) => return Err(changed(rel, "일반 파일이 아닌 것으로 바뀌었습니다")),
    };
    let payload: Vec<u8> = match (&file.new, &current) {
        (NewContent::Bytes(shipped), _) => shipped.bytes.to_vec(),
        (NewContent::Text { text, .. }, Some(bytes)) => {
            let newline = std::str::from_utf8(bytes).map_or(LF, |existing| dominant_newline(existing, LF));
            with_newline(text, if newline == CRLF { CRLF } else { LF }).into_bytes()
        }
        (NewContent::Text { text, new_file_newline }, None) => with_newline(text, new_file_newline).into_bytes(),
    };
    let permissions = match current {
        Some(_) => {
            let path = dest_path(root.path(), rel);
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| DestError::Fs(FsError::io(error, &path)))?;
            Some(replaced_permissions(metadata.permissions(), file))
        }
        None => {
            ensure_dest_dir(root, rel.rsplit_once('/').map_or("", |(parent, _)| parent))?;
            None
        }
    };
    let mode = if file.executable { NEW_EXECUTABLE_MODE } else { NEW_FILE_MODE };
    replace_with(root, rel, &payload, mode, permissions)
}

/// 출하에서 빠진 파일 하나를 지운다(차례 14, K2) — 지금 내용이 기록과 같을 때만.
pub fn delete_dropped(root: &DestRoot, file: &DroppedFile) -> Result<(), DestError> {
    let bytes = read_dest_bytes(root, &file.rel)?;
    if content_sha256(&bytes) != file.base {
        return Err(changed(&file.rel, "계획 뒤 내용이 바뀌었습니다"));
    }
    remove_dest_file(root, &file.rel)
}

/// 출력 줄 하나 — 표준 오류인가와 글.
pub type Line = (bool, String);

/// 어댑터 채널 결과 — 낸 줄(차례 그대로)과 받아들인 경로.
pub struct AdapterOutcome {
    pub lines: Vec<Line>,
    pub accepted: Vec<String>,
}

/// 어댑터 채널(차례 15) — managed 무편집은 받아들이고(미리보기는 예정 줄), managed 의 다른 판정은 보존 줄(표준 오류), report 차이는 보고 줄.
/// 판정 뒤 바뀜(raced)은 보존 줄이고, 그 밖의 받아들이기 실패는 엔진 오류다(Python `update-failed` 보존을 옮기지 않음, C3). 기록은 쓰지
/// 않는다. 받아들이기 앞마다 Ctrl+C 깃발을 보고 섰으면 멈춘다(`None`).
pub fn adapter_channel(
    root: &DestRoot,
    judgments: &[AdapterJudgment],
    clock: &dyn Clock,
    dry_run: bool,
    interrupted: &dyn Fn() -> bool,
) -> Result<Option<AdapterOutcome>, PmError> {
    let (mut updated, mut preserved, mut drift, mut accepted) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for judgment in judgments {
        if judgment.status == ConfigStatus::InSync {
            continue;
        }
        let relpath = judgment.target.relpath;
        let summary = adapter_config_drift_summary(&judgment.dest_bytes, judgment.target.template.bytes);
        let managed = judgment.target.mode == ADAPTER_CONFIG_MANAGED;
        if !managed {
            drift.push((false, format!("→ 어댑터 config drift(보고 전용) {relpath} — {summary}")));
            continue;
        }
        if judgment.status != ConfigStatus::Unedited {
            let reason = if judgment.status == ConfigStatus::Edited { "채택자 편집" } else { "기록 없음(옛 버전 설치)" };
            preserved.extend(preserved_lines(relpath, reason, &summary));
            continue;
        }
        let verb = if dry_run { "갱신 예정" } else { "갱신" };
        let mut lines = vec![(false, format!("→ 어댑터 config {verb} — {relpath} (무편집 확인·상류 동작 fix 반영)"))];
        if dry_run {
            lines.push((false, format!("    (원본은 {ADAPTER_BACKUP_HINT} 에 백업 예정·적용 안 함)")));
        } else {
            if interrupted() {
                return Ok(None);
            }
            match accept_adapter_config(root, judgment, clock) {
                Ok(done) => {
                    lines.push((false, format!("    백업: {}", done.backup)));
                    accepted.push(done.relpath);
                }
                Err(AcceptError::Raced { detail, .. }) => {
                    preserved.extend(preserved_lines(relpath, RACED_REASON, &detail));
                    continue;
                }
                Err(AcceptError::Refused(message)) => return Err(about_target(EngineError::new("UnsafeDestPathError", message), ACCEPT_STEP, relpath)),
                Err(AcceptError::Replace { detail, backup }) => {
                    return Err(engine(EngineError::new("OSError", format!("어댑터 config 를 교체하지 못했습니다 ({relpath}: {detail}) — 원본은 그대로입니다. 백업: {backup}"))));
                }
                Err(AcceptError::Dest(error)) => return Err(about_target(error, ACCEPT_STEP, relpath)),
                Err(AcceptError::Engine(error)) => return Err(about_target(error, ACCEPT_STEP, relpath)),
            }
        }
        if let Some(note) = reapproval_note(relpath) {
            lines.push((false, format!("    ⚠️ {note}")));
        }
        updated.extend(lines);
    }
    if !drift.is_empty() {
        drift.push((false, format!("    위 파일은 채택자 소유라 갱신하지 않는다 — 상류 값을 받으려면 `{ADAPTER_CONFIG_ACCEPT_HINT} <경로>` ({ADAPTER_CONFIG_WINDOWS_HINT}).")));
    }
    let lines = updated.into_iter().chain(preserved).chain(drift).collect();
    Ok(Some(AdapterOutcome { lines, accepted }))
}

fn preserved_lines(relpath: &str, reason: &str, summary: &str) -> [Line; 2] {
    [
        (true, format!("⚠️  어댑터 config {relpath} — {reason}이라 보존한다 ({summary}).")),
        (true, format!("    상류 값을 받으려면: {ADAPTER_CONFIG_ACCEPT_HINT} {relpath} (백업 후 교체 · {ADAPTER_CONFIG_WINDOWS_HINT})")),
    ]
}

/// 끝 기록의 고칠 내용(차례 16) — 카드가 아닌 엔진 소유 출하 파일은 new 해시(같으면 빼서 같은 바이트), 빠진 경로와 기록에 든 카드는 지움,
/// 어댑터 설정은 받아들인 뒤 다시 판정한 in-sync 항목(R6-03 `in_sync_config_entries`), 진입 문서는 지금 출하본 좌표(R6-03 `entry_document_entries`).
pub fn receipt_patch(plan: &UpdatePlan, shipped: &BTreeMap<String, ShippedEntry>, adapter_entries: Vec<(String, ShippedEntry)>, document_entries: Vec<(String, ShippedEntry)>) -> ReceiptPatch {
    let mut set: Vec<(String, ShippedEntry)> = plan
        .files
        .iter()
        .filter(|file| !file.per_clone && entry_kind(&file.rel) == EntryKind::EngineOwned)
        .map(|file| (file.rel.clone(), ShippedEntry::EngineOwned { sha256: file.new_sha256.clone() }))
        .collect();
    set.extend(adapter_entries);
    set.extend(document_entries);
    set.retain(|(rel, entry)| shipped.get(rel) != Some(entry));
    let mut remove: Vec<String> = plan.dropped.iter().map(|file| file.rel.clone()).collect();
    remove.extend(plan.record_only.iter().cloned());
    remove.retain(|rel| shipped.contains_key(rel));
    ReceiptPatch { harnesses: None, set, remove }
}

#[cfg(test)]
mod tests {
    //! 쓰기 단계를 갱신 잠금과 `run_update_locked` 끝까지 본다(실행 파일 안 출하본으로 채운 git 홈, 실제 git, 홈 폴더 환경 변수는 시험 폴더 안, 하네스는 띄우지
    //! 않는다).
    use super::*;
    use crate::board_git::testhome::{hermetic_env, sh, Memory};
    use crate::ctx::Ctx;
    use crate::env::Env;
    use crate::git::RealGit;
    use crate::out::{Encoding, Out, Sink};
    use crate::shipped::template_files;
    use crate::tempdir::TempDir;
    use crate::update::{run_update_locked, with_update_lock, UpdateOptions, UPDATE_LOCK_NAME};
    use crate::worktree_git::slot_fixture::FIXED_CLOCK;
    use pm_core::exit::Exit;
    use pm_core::home::Home;
    use pm_core::install_rules::{Weight, INSTANCE_OWNED_ADAPTER_FILES, SESSION_REOPEN_NOTICE};
    use pm_core::ENGINE_REV;
    use pm_core::shipped_record::parse_shipped;
    use pm_pycompat::pyjson::loads;
    use std::cell::Cell;

    const CONF: &str = "project.name=Acme\nproject.tagline=한 줄\nproject.date=2026-12-10\n";
    const ROLE: &str = ".project_manager/wiki/pm_role.md";
    const PLAYBOOK: &str = ".project_manager/wiki/pm_playbook.md";
    const RECEIPT: &str = ".project_manager/install.json";
    const DAY: &str = "2026-12-10";
    /// 다른 프로세스가 잠금을 쥐지 않았을 때 잠금 단계가 깃발을 보는 횟수(되풀이 앞 한 번, 잡은 직후 한 번).
    const LOCK_CHECKS: usize = 2;

    struct UpdateHome {
        _dir: TempDir,
        /// 홈 밖 폴더(링크 시험의 대상, unix 갈래만 쓴다).
        #[cfg(unix)]
        outside: PathBuf,
        home: Home,
        env: Env,
    }

    struct Run {
        exit: Exit,
        out: String,
        err: String,
    }

    /// Windows `canonicalize` 의 `\\?\` 앞붙임을 뗀 경로(UNC 꼴은 그대로). 시험 폴더(`TempDir`)는 그 꼴이고, 그 꼴을 홈 폴더 환경 변수나
    /// 작업 폴더로 받은 Windows git 은 설정 파일을 읽지 못하고 128 로 끝난다(VM 실측 `fatal: unknown error occurred while reading the
    /// configuration files`).
    fn plain(path: &Path) -> PathBuf {
        let text = path.to_string_lossy();
        match text.strip_prefix(r"\\?\") {
            Some(rest) if !rest.starts_with(r"UNC\") => PathBuf::from(rest),
            _ => path.to_path_buf(),
        }
    }

    /// 시험 환경 — git 을 끊은 환경에 홈 폴더 환경 변수를 시험 폴더 안으로.
    fn test_env(dir: &Path) -> Env {
        let base = hermetic_env(dir);
        let user_home = dir.join("user-home");
        std::fs::create_dir_all(&user_home).unwrap();
        let mut pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os()
            .filter(|(name, _)| {
                let upper = name.to_string_lossy().to_ascii_uppercase();
                !upper.starts_with("GIT_")
                    && !["CODEX", "CLAUDE", "OPENCODE"].iter().any(|prefix| upper.starts_with(prefix))
                    && !["HOME", "USERPROFILE", "XDG_CONFIG_HOME", "LC_ALL"].contains(&upper.as_str())
            })
            .collect();
        for name in ["GIT_CONFIG_GLOBAL", "GIT_CONFIG_NOSYSTEM", "GIT_CEILING_DIRECTORIES", "LC_ALL"] {
            if let Some(value) = base.get_os(name) {
                pairs.push((name.into(), value.to_os_string()));
            }
        }
        for name in ["HOME", "USERPROFILE"] {
            pairs.push((name.into(), user_home.clone().into_os_string()));
        }
        // 하네스 설정 반영(R7-05)의 조회가 실제 하네스를 띄우지 않게 PATH 에서 하네스가 든 폴더를 뺀다(반영은 PATH 부재 알림으로 건너뛴다).
        let free = std::env::join_paths(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).filter(|dir| {
            !["claude", "codex", "opencode"].iter().any(|name| ["", ".exe", ".cmd", ".bat", ".ps1"].iter().any(|ext| dir.join(format!("{name}{ext}")).exists()))
        }))
        .unwrap();
        pairs.retain(|(name, _)| !name.eq_ignore_ascii_case("PATH"));
        pairs.push(("PATH".into(), free));
        pairs.push(("XDG_CONFIG_HOME".into(), user_home.join(".config").into_os_string()));
        Env::from_pairs(pairs)
    }

    impl UpdateHome {
        /// git 홈 — 설치 기록(하네스·빈 출하 파일 기록), 판별 자기 행 하나의 manifest, local.conf. 첫 갱신이 출하본으로 채운다.
        fn new(harness: &str, template_dir: &str) -> UpdateHome {
            let dir = TempDir::new();
            let base = plain(dir.path());
            let root = base.join("home");
            std::fs::create_dir_all(dest_path(&root, ".project_manager/.local")).unwrap();
            #[cfg(unix)]
            let outside = base.join("outside");
            #[cfg(unix)]
            std::fs::create_dir_all(&outside).unwrap();
            // 설치가 깐 인스턴스 소유 파일(진입 문서·어댑터 설정)과 그 기록 항목(R6-05 설치 꼴).
            let mut document = pm_core::shipped_record::new_receipt_document();
            let mut set = Vec::new();
            let owned = INSTANCE_OWNED_ADAPTER_FILES.iter().find(|(name, _)| *name == harness).unwrap().1;
            for (rel, shipped) in template_files(template_dir, Weight::Full).unwrap().into_iter().filter(|(rel, _)| owned.contains(&rel.as_str())) {
                let path = dest_path(&root, &rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, shipped.bytes).unwrap();
                let digest = content_sha256(shipped.bytes);
                let entry = match entry_kind(&rel) {
                    EntryKind::AdapterConfig => ShippedEntry::AdapterConfig { sha256: digest.clone(), template: shipped.key.into(), template_sha256: digest, version: ENGINE_REV.into() },
                    _ => ShippedEntry::EntryDocument { template: shipped.key.into(), template_sha256: digest, version: ENGINE_REV.into() },
                };
                set.push((rel, entry));
            }
            let patch = ReceiptPatch { harnesses: Some(vec![if harness == "claude" { "claude" } else { "codex" }]), set, remove: Vec::new() };
            pm_core::shipped_record::apply_receipt_patch(&mut document, &patch).unwrap();
            std::fs::write(dest_path(&root, RECEIPT), pm_core::shipped_record::render_install_receipt(&document)).unwrap();
            std::fs::write(
                dest_path(&root, ".project_manager/engine.manifest"),
                format!(".project_manager/engine.manifest    @source=templates/{template_dir}/.project_manager/engine.manifest\n"),
            )
            .unwrap();
            std::fs::write(dest_path(&root, ".project_manager/local.conf"), CONF).unwrap();
            std::fs::write(root.join(".gitignore"), "/.project_manager/.local/\n/.project_manager/install.json\n").unwrap();
            // 설정이 부르는 홈 실행 파일 자리(R7-09 훅 세트 검사).
            let binary = dest_path(&root, pm_core::hook_set_rules::hook_binary_rel(pm_core::platform::Os::CURRENT));
            std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
            std::fs::write(&binary, "binary").unwrap();
            let env = test_env(&base);
            let home = crate::paths::home_at(&root, None, None).unwrap();
            sh(&env, &root, &["init", "-q"]);
            UpdateHome {
                _dir: dir,
                #[cfg(unix)]
                outside,
                home,
                env,
            }
        }

        fn root(&self) -> &Path {
            &self.home.root
        }

        fn commit(&self) {
            sh(&self.env, self.root(), &["add", "-A"]);
            sh(&self.env, self.root(), &["commit", "-q", "-m", "x", "--allow-empty"]);
        }

        fn run(&self, options: UpdateOptions, interrupted: &dyn Fn() -> bool) -> Run {
            let (stdout, stderr) = (Memory::default(), Memory::default());
            let sink = |writer: Box<dyn std::io::Write>| Sink { writer, terminal: false, encoding: Encoding::Utf8 };
            let out = Out::new(sink(Box::new(stdout.clone())), sink(Box::new(stderr.clone())));
            let git = RealGit::new(&self.env).unwrap();
            let ctx = Ctx { home: self.home.clone(), cwd: self.root(), env: &self.env, git: &git, out: &out, clock: &FIXED_CLOCK };
            let result = if options.changes || options.dry_run {
                run_update_locked(&ctx, options, interrupted, None)
            } else {
                with_update_lock(&ctx, interrupted, || run_update_locked(&ctx, options, interrupted, None)).map(|held| held.unwrap_or(Exit::Interrupted))
            };
            let exit = match result {
                Ok(exit) => exit,
                Err(PmError::Reject(text)) => {
                    out.err_line(&text);
                    Exit::Rejected
                }
                Err(PmError::Engine(error)) => {
                    error.lines().iter().for_each(|line| out.err_line(line));
                    Exit::Rejected
                }
            };
            out.flush();
            Run { exit, out: stdout.text(), err: stderr.text() }
        }

        fn update(&self) -> Run {
            self.run(UpdateOptions::default(), &|| false)
        }

        fn path(&self, rel: &str) -> PathBuf {
            dest_path(self.root(), rel)
        }

        fn read(&self, rel: &str) -> Vec<u8> {
            std::fs::read(self.path(rel)).unwrap()
        }

        fn write(&self, rel: &str, bytes: &[u8]) {
            std::fs::create_dir_all(self.path(rel).parent().unwrap()).unwrap();
            std::fs::write(self.path(rel), bytes).unwrap();
        }

        fn records(&self) -> BTreeMap<String, ShippedEntry> {
            parse_shipped(&loads(&String::from_utf8(self.read(RECEIPT)).unwrap()).unwrap()).unwrap()
        }

        fn set_record(&self, rel: &str, sha: &str) {
            let mut document = loads(&String::from_utf8(self.read(RECEIPT)).unwrap()).unwrap();
            let patch = ReceiptPatch { harnesses: None, set: vec![(rel.to_string(), ShippedEntry::EngineOwned { sha256: sha.to_string() })], remove: Vec::new() };
            pm_core::shipped_record::apply_receipt_patch(&mut document, &patch).unwrap();
            std::fs::write(self.path(RECEIPT), pm_core::shipped_record::render_install_receipt(&document)).unwrap();
        }

        /// 홈 트리(`.git` 제외, 갱신 잠금은 `with_lock` 일 때만) — 경로와 종류·바이트.
        fn tree_with(&self, with_lock: bool) -> Vec<(String, Vec<u8>)> {
            fn walk(base: &Path, dir: &Path, with_lock: bool, found: &mut Vec<(String, Vec<u8>)>) {
                for item in std::fs::read_dir(dir).unwrap().flatten() {
                    let path = item.path();
                    let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                    if rel == ".git" || (!with_lock && rel.ends_with(UPDATE_LOCK_NAME)) {
                        continue;
                    }
                    let meta = std::fs::symlink_metadata(&path).unwrap();
                    if meta.file_type().is_symlink() {
                        found.push((rel, b"<link>".to_vec()));
                    } else if meta.is_dir() {
                        found.push((rel, b"<dir>".to_vec()));
                        walk(base, &path, with_lock, found);
                    } else {
                        found.push((rel, std::fs::read(&path).unwrap_or_default()));
                    }
                }
            }
            let mut found = Vec::new();
            walk(self.root(), self.root(), with_lock, &mut found);
            found.sort();
            found
        }

        fn tree(&self) -> Vec<(String, Vec<u8>)> {
            self.tree_with(false)
        }

        fn temps(&self) -> Vec<String> {
            self.tree().into_iter().map(|(rel, _)| rel).filter(|rel| rel.ends_with(TEMP_TAIL)).collect()
        }

        /// 첫 갱신으로 채우고 커밋한 홈.
        fn filled(harness: &str, template_dir: &str) -> UpdateHome {
            let home = UpdateHome::new(harness, template_dir);
            let first = home.update();
            assert_eq!(first.exit, Exit::Success, "{}{}", first.out, first.err);
            home.commit();
            home
        }
    }

    fn lf(bytes: &[u8]) -> String {
        String::from_utf8(bytes.to_vec()).unwrap().replace("\r\n", "\n")
    }

    /// 쓰기 단계 전부(설계 16장 `update_apply`): 미리보기·`--changes` 는 파일·폴더(잠금 포함)를 하나도 만들지 않음, 첫 갱신이 출하본으로 채우고
    /// 기록을 한 번 쓰며 두 번째는 쓰기 0·기록 바이트 그대로, 사용자 수정 백업 뒤 덮기(N1)와 git 이 되돌릴 수 있으면 백업 생략, 백업 실패면
    /// 덮지 않음, 카드는 기록 밖이고 백업 없이 다시 그림(K4), 빠진 파일 지우기·남기기(K2), CRLF 홈 파일은 줄 끝을 지킴(K5), 쓰기·기록 도중
    /// 실패 뒤 기록 옛 값·임시 파일 없음·다시 돌리면 맞춰짐, Ctrl+C(쓰기 전·쓰기 중) 130 과 기록 안 씀, 임시·백업·잠금 자리의 링크·폴더는
    /// 따라가지 않음, managed 어댑터 설정 받아들이기와 편집 보존·미수렴 1(Python `test_apply_*`·`test_self_update_*`·`test_pm_update_adapter_*`·
    /// `test_adapter_config_*`·`test_update_that_redraws_cards_*`·`test_domain_template_planned_as_managed` 등 옮김·바꿔 옮김).
    #[test]
    fn apply_backups_records_failures_and_interrupts() {
        // 미리보기·`--changes` 는 아무것도 쓰지 않는다(잠금 파일·폴더 포함, D10).
        let fresh = UpdateHome::new("claude", "claude_code");
        let before = fresh.tree_with(true);
        let preview = fresh.run(UpdateOptions { dry_run: true, changes: false }, &|| false);
        assert_eq!(preview.exit, Exit::Success, "{}", preview.err);
        assert!(preview.out.lines().any(|line| line.starts_with("[dry-run] ") && line.ends_with(" 파일 변경 예정 (적용 안 함).")), "{}", preview.out);
        let changes = fresh.run(UpdateOptions { dry_run: true, changes: true }, &|| false);
        let count = preview.out.lines().filter(|line| line.starts_with("  [")).count();
        assert_eq!(changes.out.lines().next().unwrap(), format!("출하본 차이(홈 ↔ 이 실행 파일의 출하본): {count}개"));
        assert_eq!(fresh.tree_with(true), before, "미리보기가 홈에 썼다");

        // 첫 갱신은 출하본으로 채우고 기록을 쓴다. 카드는 기록 밖, 엔진 소유 파일은 기록 = 내용 해시.
        let first = fresh.update();
        assert_eq!(first.exit, Exit::Success, "{}", first.err);
        assert!(first.out.contains(&format!("✓ {count} 파일 동기화\n{SESSION_REOPEN_NOTICE}\n")), "{}", first.out);
        let records = fresh.records();
        assert!(records.keys().all(|rel| !pm_core::update_rules::is_agent_card(rel)));
        assert_eq!(records[ROLE], ShippedEntry::EngineOwned { sha256: content_sha256(&fresh.read(ROLE)) });
        assert!(fresh.path(".claude/agents/developer.md").is_file() && !records.contains_key(".claude/agents/developer.md"));
        assert!(fresh.temps().is_empty());
        fresh.commit();
        let receipt = fresh.read(RECEIPT);
        let tree = fresh.tree();
        let again = fresh.update();
        // 시험 PATH 에 하네스가 없어 하네스 설정 반영(R7-05)은 알림 한 줄로 건너뛴다.
        let skipped = "사용 한도를 반영하지 않은 하네스(이 PC 의 PATH 에 실행 파일 없음): claude. 실행 파일을 설치한 뒤 `pm config apply` 를 다시 실행하십시오.\n";
        assert_eq!((again.exit, again.out.as_str(), again.err.as_str()), (Exit::Success, "최신 — 변경 없음.\n", skipped));
        assert_eq!((fresh.read(RECEIPT), fresh.tree()), (receipt.clone(), tree));
        let home = fresh;

        // 사용자 수정(커밋 안 함)은 N1 과 백업 뒤 덮고, 커밋한 수정은 git 이 되돌릴 수 있어 백업하지 않는다. CRLF 만 다른 파일은 그대로(K5).
        let new_role = home.read(ROLE);
        let new_playbook = home.read(PLAYBOOK);
        home.write(PLAYBOOK, b"committed edit\n");
        home.commit();
        home.write(ROLE, b"my edit\n");
        let principles = ".project_manager/wiki/pm_principles.md";
        let crlf = home.read(principles).iter().fold(Vec::new(), |mut acc, byte| {
            if *byte == b'\n' {
                acc.push(b'\r');
            }
            acc.push(*byte);
            acc
        });
        home.write(principles, &crlf);
        let run = home.update();
        assert_eq!(run.exit, Exit::Success, "{}", run.err);
        assert!(run.out.contains(&format!(
            "→ 사용자가 고친 엔진 소유 파일 2개는 백업한 뒤 출하본으로 덮는다(git 이 추적하고 바뀌지 않은 파일은 git 으로 되돌릴 수 있어 백업하지 않는다):\n    - {ROLE}\n    - {PLAYBOOK}\n"
        )), "{}", run.out);
        assert!(run.out.contains(&format!("  백업: {ROLE} → .pm_import_backups/{DAY}/{ROLE}\n")), "{}", run.out);
        assert!(!run.out.contains(&format!("백업: {PLAYBOOK}")) && !run.out.contains(principles));
        assert_eq!(home.read(&format!(".pm_import_backups/{DAY}/{ROLE}")), b"my edit\n");
        assert_eq!((home.read(ROLE), home.read(PLAYBOOK), home.read(principles)), (new_role.clone(), new_playbook.clone(), crlf.clone()));
        assert_eq!(home.read(RECEIPT), receipt, "같은 내용이면 같은 기록 바이트");
        home.commit();

        // 기록과 같은 CRLF 파일을 덮을 때 줄 끝을 지킨다(그린 글).
        home.write(ROLE, &[crlf_of(b"old line\n").as_slice()].concat());
        home.set_record(ROLE, &content_sha256(b"old line\n"));
        let run = home.update();
        assert_eq!(run.exit, Exit::Success, "{}", run.err);
        assert!(!run.out.contains("사용자가 고친"), "{}", run.out);
        let role = home.read(ROLE);
        assert_eq!(lf(&role), String::from_utf8(new_role.clone()).unwrap());
        assert_eq!(role.windows(2).filter(|pair| pair == b"\r\n").count(), role.iter().filter(|byte| **byte == b'\n').count());
        home.write(ROLE, &new_role);
        home.commit();

        // 백업 실패면 아무것도 덮지 않는다.
        home.write(ROLE, b"edit again\n");
        std::fs::remove_dir_all(home.path(".pm_import_backups")).unwrap();
        home.write(".pm_import_backups", b"not a folder\n");
        let record_before = home.read(RECEIPT);
        let run = home.update();
        assert_eq!(run.exit, Exit::Rejected, "{}", run.out);
        assert!(run.err.starts_with("[엔진 오류] "), "{}", run.err);
        assert_eq!((home.read(ROLE), home.read(RECEIPT)), (b"edit again\n".to_vec(), record_before));
        std::fs::remove_file(home.path(".pm_import_backups")).unwrap();
        // 백업 자리에 홈 밖 파일 링크가 있으면 따라가지 않고 순번 자리에 둔다.
        #[cfg(unix)]
        {
            std::fs::write(home.outside.join("victim.md"), "밖\n").unwrap();
            std::fs::create_dir_all(home.path(&format!(".pm_import_backups/{DAY}/.project_manager/wiki"))).unwrap();
            std::os::unix::fs::symlink(home.outside.join("victim.md"), home.path(&format!(".pm_import_backups/{DAY}/{ROLE}"))).unwrap();
        }
        let run = home.update();
        assert_eq!(run.exit, Exit::Success, "{}", run.err);
        #[cfg(unix)]
        {
            assert!(run.out.contains(&format!("  백업: {ROLE} → .pm_import_backups/{DAY}/{ROLE}.1\n")), "{}", run.out);
            assert_eq!(std::fs::read_to_string(home.outside.join("victim.md")).unwrap(), "밖\n");
        }
        assert_eq!(home.read(ROLE), new_role);
        home.commit();

        // 카드는 기록 밖이고 고친 카드는 백업 없이 다시 그린다(K4).
        let card = ".claude/agents/developer.md";
        let drawn = home.read(card);
        home.write(card, b"my card\n");
        let run = home.update();
        assert_eq!(run.exit, Exit::Success);
        assert!(run.out.contains(&format!("  [render] {}\n", crate::update_plan::os_rel(card))) && run.out.contains(SESSION_REOPEN_NOTICE), "{}", run.out);
        assert!(!run.out.contains("백업:") && !run.out.contains("사용자가 고친"));
        assert_eq!(home.read(card), drawn);

        // 출하에서 빠진 파일: 기록과 같으면 지우고(빈 폴더는 남김), 다르면 남기고 N2, 기록에서 둘 다 뺀다.
        let retired = ".claude/skills/pm-retired/SKILL.md";
        let kept = ".claude/skills/pm-kept/SKILL.md";
        home.write(retired, b"retired\n");
        home.write(kept, b"user changed\n");
        home.set_record(retired, &content_sha256(b"retired\n"));
        home.set_record(kept, &content_sha256(b"shipped once\n"));
        let run = home.update();
        assert_eq!(run.exit, Exit::Success, "{}", run.err);
        assert!(run.out.contains(&format!("  [delete] {}\n", crate::update_plan::os_rel(retired))), "{}", run.out);
        assert!(run.out.contains(&format!("→ 출하본에서 빠진 파일 1개는 사용자가 고쳐 지우지 않고 관리에서 뺀다:\n    - {kept}\n")), "{}", run.out);
        assert!(!home.path(retired).exists() && home.path(".claude/skills/pm-retired").is_dir());
        assert_eq!(home.read(kept), b"user changed\n");
        let records = home.records();
        assert!(!records.contains_key(retired) && !records.contains_key(kept));
        std::fs::remove_dir_all(home.path(".claude/skills/pm-kept")).unwrap();
        std::fs::remove_dir(home.path(".claude/skills/pm-retired")).unwrap();
        home.commit();

        // Ctrl+C: 쓰기 전이면 아무것도 바꾸지 않고, 쓰기 중이면 지금 파일까지 쓰고 기록을 쓰지 않는다(130).
        home.write(ROLE, b"one\n");
        home.write(PLAYBOOK, b"two\n");
        let tree = home.tree();
        let stopped = home.run(UpdateOptions::default(), &|| true);
        assert_eq!(stopped.exit, Exit::Interrupted);
        assert_eq!(home.tree(), tree);
        let calls = Cell::new(0);
        let record_before = home.read(RECEIPT);
        // 깃발을 보는 차례: 잠금 되풀이 앞·잠금 직후(둘), 쓰기 앞(하나), 파일마다 — 다섯째(둘째 파일 앞)에 선다.
        let stopped = home.run(UpdateOptions::default(), &|| {
            calls.set(calls.get() + 1);
            calls.get() > LOCK_CHECKS + 2
        });
        assert_eq!(stopped.exit, Exit::Interrupted);
        assert_eq!((home.read(ROLE), home.read(PLAYBOOK), home.read(RECEIPT)), (new_role.clone(), b"two\n".to_vec(), record_before.clone()));
        assert_eq!(home.update().exit, Exit::Success);
        assert_eq!(home.read(PLAYBOOK), new_playbook);
        home.commit();

        // 임시 파일 자리를 링크·깨진 링크·폴더가 차지하면 따라가지 않고 다음 이름을 쓴다.
        #[cfg(unix)]
        {
            let next = TEMP_SEQUENCE.load(Ordering::Relaxed);
            let pid = std::process::id();
            let wiki = home.path(".project_manager/wiki");
            std::fs::write(home.outside.join("temp-victim"), "밖\n").unwrap();
            std::os::unix::fs::symlink(home.outside.join("temp-victim"), wiki.join(format!(".pm_role.md.{pid}.{next}{TEMP_TAIL}"))).unwrap();
            std::os::unix::fs::symlink(home.outside.join("none"), wiki.join(format!(".pm_role.md.{pid}.{}{TEMP_TAIL}", next + 1))).unwrap();
            std::fs::create_dir(wiki.join(format!(".pm_role.md.{pid}.{}{TEMP_TAIL}", next + 2))).unwrap();
            home.write(ROLE, &[new_role.as_slice(), b"x\n"].concat());
            home.set_record(ROLE, &content_sha256(&home.read(ROLE)));
            let run = home.update();
            assert_eq!(run.exit, Exit::Success, "{}", run.err);
            assert_eq!(home.read(ROLE), new_role);
            assert_eq!(std::fs::read_to_string(home.outside.join("temp-victim")).unwrap(), "밖\n");
            assert!(!home.outside.join("none").exists());
            for offset in 0..3 {
                std::fs::remove_dir_all(wiki.join(format!(".pm_role.md.{pid}.{}{TEMP_TAIL}", next + offset))).or_else(|_| std::fs::remove_file(wiki.join(format!(".pm_role.md.{pid}.{}{TEMP_TAIL}", next + offset)))).unwrap();
            }
            home.commit();
        }

        // 쓰기 도중 실패(권한): 앞 파일은 새 판, 기록은 옛 값, 임시 파일 없음. 다시 돌리면 남은 파일만 쓰고 기록을 맞춘다. 기록 쓰기 실패도 같다.
        #[cfg(unix)]
        if !running_as_root() {
            use std::os::unix::fs::PermissionsExt;
            const SKILL: &str = ".claude/skills/pm-bootstrap/SKILL.md";
            let skill_dir = home.path(".claude/skills/pm-bootstrap");
            let new_skill = home.read(SKILL);
            home.write(ROLE, b"edit\n");
            home.write(SKILL, b"edit\n");
            home.set_record(ROLE, &content_sha256(b"edit\n"));
            home.set_record(SKILL, &content_sha256(b"edit\n"));
            let record_before = home.read(RECEIPT);
            std::fs::set_permissions(&skill_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            let failed = home.update();
            std::fs::set_permissions(&skill_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(failed.exit, Exit::Rejected);
            assert!(failed.err.starts_with("[엔진 오류] PermissionError: "), "{}", failed.err);
            assert!(!failed.out.contains("파일 동기화"), "{}", failed.out);
            assert_eq!((home.read(ROLE), home.read(SKILL), home.read(RECEIPT)), (new_role.clone(), b"edit\n".to_vec(), record_before));
            assert!(home.temps().is_empty(), "{:?}", home.temps());
            let pm_dir = home.path(".project_manager");
            std::fs::set_permissions(&pm_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            let failed = home.update();
            std::fs::set_permissions(&pm_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(failed.exit, Exit::Rejected, "{}", failed.out);
            assert_eq!(home.read(SKILL), new_skill);
            assert_ne!(home.records()[SKILL], ShippedEntry::EngineOwned { sha256: content_sha256(&new_skill) });
            let healed = home.update();
            assert_eq!((healed.exit, healed.out.as_str()), (Exit::Success, "최신 — 변경 없음.\n"), "{}", healed.err);
            assert_eq!(home.records()[SKILL], ShippedEntry::EngineOwned { sha256: content_sha256(&new_skill) });
            assert!(home.temps().is_empty());
        }

        // 설치 기록의 임시 자리(`install.json.tmp`, R6-03 수정 `write_dest_atomic`)가 홈 밖 링크면 기록 쓰기를 거절한다: 엔진 오류 1(대상
        // 경로), 기록 옛 값, 밖 파일 그대로. 링크를 치우고 다시 돌리면 쓰기 0 으로 기록이 맞춰진다.
        #[cfg(unix)]
        {
            let temp = home.path(&format!("{RECEIPT}.tmp"));
            std::fs::write(home.outside.join("receipt-victim"), "밖\n").unwrap();
            std::os::unix::fs::symlink(home.outside.join("receipt-victim"), &temp).unwrap();
            home.write(ROLE, b"receipt temp\n");
            home.set_record(ROLE, &content_sha256(b"receipt temp\n"));
            let record_before = home.read(RECEIPT);
            let refused = home.update();
            assert_eq!(refused.exit, Exit::Rejected, "{}", refused.out);
            assert!(refused.err.starts_with(&format!("[엔진 오류] InstallReceiptError: 쓰기 실패({RECEIPT}): ")), "{}", refused.err);
            assert_eq!((home.read(RECEIPT), home.read(ROLE)), (record_before, new_role.clone()));
            assert_eq!(std::fs::read_to_string(home.outside.join("receipt-victim")).unwrap(), "밖\n");
            std::fs::remove_file(&temp).unwrap();
            let healed = home.update();
            assert_eq!((healed.exit, healed.out.as_str()), (Exit::Success, "최신 — 변경 없음.\n"), "{}", healed.err);
            assert_eq!(home.records()[ROLE], ShippedEntry::EngineOwned { sha256: content_sha256(&new_role) });
            home.commit();
        }

        // 갱신 잠금 자리가 링크(홈 밖 파일)·폴더이거나 `.local` 이 링크면 거절하고 밖 파일은 그대로다.
        #[cfg(unix)]
        {
            let lock = home.path(&format!(".project_manager/.local/{UPDATE_LOCK_NAME}"));
            std::fs::remove_file(&lock).unwrap();
            std::fs::write(home.outside.join("lock-victim"), "밖\n").unwrap();
            std::os::unix::fs::symlink(home.outside.join("lock-victim"), &lock).unwrap();
            let tree = home.tree();
            let refused = home.update();
            assert_eq!(refused.exit, Exit::Rejected);
            assert!(refused.err.starts_with("[엔진 오류] UnsafeDestPathError: 갱신 잠금 자리가 일반 파일이 아닙니다"), "{}", refused.err);
            assert_eq!((home.tree(), std::fs::read_to_string(home.outside.join("lock-victim")).unwrap()), (tree, "밖\n".to_string()));
            std::fs::remove_file(&lock).unwrap();
            std::fs::create_dir(&lock).unwrap();
            assert_eq!(home.update().exit, Exit::Rejected);
            std::fs::remove_dir(&lock).unwrap();
            let local = home.path(".project_manager/.local");
            std::fs::rename(&local, home.outside.join("local")).unwrap();
            std::os::unix::fs::symlink(home.outside.join("local"), &local).unwrap();
            let refused = home.update();
            assert_eq!(refused.exit, Exit::Rejected);
            assert!(!home.outside.join("local").join(UPDATE_LOCK_NAME).exists());
            std::fs::remove_file(&local).unwrap();
            std::fs::rename(home.outside.join("local"), &local).unwrap();
            assert_eq!(home.update().exit, Exit::Success);
        }

        // managed 어댑터 설정: 무편집은 백업 뒤 받아들이고 기록에 올림, 다시 돌리면 조용함. 편집은 보존 줄과 미수렴 1.
        let codex = UpdateHome::filled("codex", "codex");
        let hooks = ".codex/hooks.json";
        let shipped_hooks = template_files("codex", Weight::Full).unwrap().into_iter().find(|(rel, _)| rel == hooks).unwrap().1;
        codex.write(hooks, b"{}\n");
        let mut document = loads(&String::from_utf8(codex.read(RECEIPT)).unwrap()).unwrap();
        let entry = ShippedEntry::AdapterConfig { sha256: content_sha256(b"{}\n"), template: shipped_hooks.key.into(), template_sha256: "old".into(), version: "v".into() };
        pm_core::shipped_record::apply_receipt_patch(&mut document, &ReceiptPatch { harnesses: None, set: vec![(hooks.into(), entry)], remove: Vec::new() }).unwrap();
        std::fs::write(codex.path(RECEIPT), pm_core::shipped_record::render_install_receipt(&document)).unwrap();
        let preview = codex.run(UpdateOptions { dry_run: true, changes: false }, &|| false);
        assert!(preview.out.contains(&format!("→ 어댑터 config 갱신 예정 — {hooks} (무편집 확인·상류 동작 fix 반영)\n    (원본은 .pm_import_backups/<DATE>/ 에 백업 예정·적용 안 함)\n")), "{}", preview.out);
        let accepted = codex.update();
        assert_eq!(accepted.exit, Exit::Success, "{}", accepted.err);
        assert!(accepted.out.contains(&format!("→ 어댑터 config 갱신 — {hooks} (무편집 확인·상류 동작 fix 반영)\n    백업: .pm_import_backups/{DAY}/{hooks}\n    ⚠️ ")), "{}", accepted.out);
        assert_eq!(codex.read(hooks), shipped_hooks.bytes);
        assert!(matches!(&codex.records()[hooks], ShippedEntry::AdapterConfig { sha256, .. } if *sha256 == content_sha256(shipped_hooks.bytes)));
        assert_eq!(codex.update().out, "최신 — 변경 없음.\n");
        codex.write(hooks, b"{\"mine\": 1}\n");
        let edited = codex.update();
        assert_eq!(edited.exit, Exit::Rejected);
        assert!(edited.err.starts_with(&format!("⚠️  어댑터 config {hooks} — 채택자 편집이라 보존한다 (")), "{}", edited.err);
        assert!(edited.err.ends_with("[중단] 엔진 manifest 변경은 0건이지만 managed 어댑터 config가 아직 일치하지 않는다 — 위 해결 방법을 적용한 뒤 pm-update를 다시 실행하고 `pm-config sync-adapter-config --check`를 통과시켜라.\n"), "{}", edited.err);
        assert_eq!(codex.read(hooks), b"{\"mine\": 1}\n");
    }

    fn crlf_of(bytes: &[u8]) -> Vec<u8> {
        String::from_utf8(bytes.to_vec()).unwrap().replace('\n', "\r\n").into_bytes()
    }

    #[cfg(unix)]
    fn running_as_root() -> bool {
        // SAFETY: 인자 없는 조회다.
        unsafe { libc::geteuid() == 0 }
    }
}
