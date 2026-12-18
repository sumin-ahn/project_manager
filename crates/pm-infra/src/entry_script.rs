//! 홈 뿌리 진입 스크립트 넷(`pm-config.sh`·`pm-config.cmd`·`pm-update.sh`·`pm-update.cmd`)의 본문과 맞추기 (R6-07 설계 9장).
//!
//! 본문은 이 실행 파일 안 틀 둘(sh, cmd)이 유일한 원천이다. 그리기는 틀의 `\r` 을 모두 떼고 `@SUB@` 를 하위 명령으로 바꾼 뒤 sh 는 LF,
//! cmd 는 줄마다 CRLF 로 쓴다(틀이 어떤 줄 끝으로 checkout 되든 결과 바이트가 같다). sh 는 실행 권한(0o755), cmd 는 ASCII 다.
//! 맞추기(판이 바뀐 뒤 첫 완료)는 계획(`plan_refresh`, 막는 조건)과 쓰기(`apply_refresh`)로 나뉜다.

use crate::clock::{today_local, Clock};
use crate::git::GitRunner;
use crate::install_files::{backup_before_inplace_edit, dest_leaf_kind, read_dest_bytes, write_dest_atomic, DestError, DestRoot, LeafKind};
use crate::install_git::git_safe_relpaths;
use pm_core::exit::PmError;
use pm_core::install_rules::BACKUP_DIR_NAME;

const SH_TEMPLATE: &str = include_str!("entry_script/pm-entry.sh");
const CMD_TEMPLATE: &str = include_str!("entry_script/pm-entry.cmd");
/// 틀 안 하위 명령 자리.
const SUBCOMMAND_MARK: &str = "@SUB@";

/// 본문 꼴.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Sh,
    Cmd,
}

/// (홈 뿌리 이름, 하위 명령, 꼴). 경로 차례(설치 계획 줄과 갱신 안내 줄의 차례)다.
pub const ENTRY_SCRIPTS: [(&str, &str, EntryKind); 4] = [
    ("pm-config.cmd", "config", EntryKind::Cmd),
    ("pm-config.sh", "config", EntryKind::Sh),
    ("pm-update.cmd", "update", EntryKind::Cmd),
    ("pm-update.sh", "update", EntryKind::Sh),
];

/// 본문 바이트.
pub fn render(kind: EntryKind, subcommand: &str) -> Vec<u8> {
    let (template, newline) = match kind {
        EntryKind::Sh => (SH_TEMPLATE, "\n"),
        EntryKind::Cmd => (CMD_TEMPLATE, "\r\n"),
    };
    let text = template.replace('\r', "").replace(SUBCOMMAND_MARK, subcommand);
    let body = text.strip_suffix('\n').unwrap_or(&text);
    body.split('\n').map(|line| format!("{line}{newline}")).collect::<String>().into_bytes()
}

/// 출하 항목 넷 — (홈 뿌리 이름, 바이트, 실행 권한).
pub fn shipped_entries() -> Vec<(&'static str, Vec<u8>, bool)> {
    ENTRY_SCRIPTS.iter().map(|(name, subcommand, kind)| (*name, render(*kind, subcommand), *kind == EntryKind::Sh)).collect()
}

/// 설치 복사 계획에 넣는 트리 이름(R6-05 `pm import` 의 복사 계획 항목, 설계 10장).
pub const ENTRY_TREE: &str = "entry_script";

/// 설치 복사 계획의 출하 파일 넷(키 `entry_script/<이름>`). 그린 바이트를 프로세스에 한 번 만들어 둔다.
pub fn shipped_entry_files() -> crate::install_plan::TreeFiles {
    static FILES: std::sync::OnceLock<Vec<(String, crate::shipped::ShippedFile)>> = std::sync::OnceLock::new();
    let files = FILES.get_or_init(|| {
        shipped_entries()
            .into_iter()
            .map(|(name, bytes, executable)| {
                let sha256: &'static str = Box::leak(pm_core::sha256::sha256_hex(&bytes).into_boxed_str());
                let key: &'static str = Box::leak(format!("{ENTRY_TREE}/{name}").into_boxed_str());
                let bytes: &'static [u8] = Box::leak(bytes.into_boxed_slice());
                (name.to_string(), crate::shipped::ShippedFile { key, bytes, sha256, executable })
            })
            .collect()
    });
    (ENTRY_TREE, files.clone())
}

/// 맞추기 계획 항목 — 그 자리 이름, 써야 할 바이트, 실행 권한, 지금 일반 파일인가.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryChange {
    pub name: &'static str,
    pub bytes: Vec<u8>,
    pub executable: bool,
    pub existing: bool,
}

fn refused(name: &str) -> DestError {
    DestError::Unsafe(format!("진입 스크립트 자리가 일반 파일이 아닙니다(링크·폴더 등): {name}"))
}

/// 계획 — 넷 가운데 바이트가 다른 자리. 링크·폴더·일반 파일 아님은 쓰기 전에 거절한다.
pub fn plan_refresh(root: &DestRoot) -> Result<Vec<EntryChange>, DestError> {
    let mut changes = Vec::new();
    for (name, bytes, executable) in shipped_entries() {
        let existing = match dest_leaf_kind(root, name)? {
            None => false,
            Some(LeafKind::Regular) => true,
            Some(_) => return Err(refused(name)),
        };
        crate::install_files::atomic_temp_place(root, name)?;
        if existing && read_dest_bytes(root, name)? == bytes && mode_matches(root, name, executable) {
            continue;
        }
        changes.push(EntryChange { name, bytes, executable, existing });
    }
    Ok(changes)
}

#[cfg(unix)]
fn mode_matches(root: &DestRoot, name: &str, executable: bool) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(root.path().join(name)).is_ok_and(|metadata| (metadata.permissions().mode() & 0o111 != 0) == executable)
}

#[cfg(not(unix))]
fn mode_matches(_root: &DestRoot, _name: &str, _executable: bool) -> bool {
    true
}

/// 쓰기 — 있던 파일은 git 이 되돌릴 수 있을 때만 백업 없이, 아니면 백업 뒤 덮는다. (쓴 이름들, (원본, 백업 자리)들).
pub fn apply_refresh(root: &DestRoot, git: &dyn GitRunner, clock: &dyn Clock, changes: &[EntryChange]) -> Result<(Vec<String>, Vec<(String, String)>), PmError> {
    let engine = |error: DestError| PmError::Engine(error.into());
    let existing: Vec<String> = changes.iter().filter(|change| change.existing).map(|change| change.name.to_string()).collect();
    let mut backups = Vec::new();
    if !existing.is_empty() {
        let git_safe = git_safe_relpaths(git, root.path()).map_err(PmError::Engine)?;
        let backup_root = format!("{BACKUP_DIR_NAME}/{}", today_local(clock).map_err(PmError::Engine)?);
        backups = backup_before_inplace_edit(root, &existing, Some(&backup_root), &git_safe).map_err(engine)?;
    }
    let mut written = Vec::new();
    for change in changes {
        write_dest_atomic(root, change.name, &change.bytes).map_err(engine)?;
        set_mode(root, change)?;
        written.push(change.name.to_string());
    }
    Ok((written, backups))
}

#[cfg(unix)]
fn set_mode(root: &DestRoot, change: &EntryChange) -> Result<(), PmError> {
    use std::os::unix::fs::PermissionsExt;
    /// sh 진입 스크립트와 cmd 진입 스크립트의 권한.
    const SH_MODE: u32 = 0o755;
    const PLAIN_MODE: u32 = 0o644;
    let path = root.path().join(change.name);
    let mode = if change.executable { SH_MODE } else { PLAIN_MODE };
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).map_err(|error| PmError::Engine(crate::fs::FsError::io(error, &path).into()))
}

#[cfg(not(unix))]
fn set_mode(_root: &DestRoot, _change: &EntryChange) -> Result<(), PmError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_core::release_rules::RELEASE_ASSETS;

    /// AT-003: sh 에 CR 0·실행 권한, cmd 줄마다 CRLF·ASCII 만·따옴표 짝, 두 틀이 자산 이름을 담음, CRLF checkout 과 LF checkout 에서 그린
    /// 바이트 같음, 맞추기 계획이 링크·폴더 자리를 쓰기 전에 거절.
    #[test]
    fn bodies_bytes_and_refresh_refusals() {
        let entries = shipped_entries();
        assert_eq!(entries.iter().map(|(name, _, executable)| (*name, *executable)).collect::<Vec<_>>(), [
            ("pm-config.cmd", false),
            ("pm-config.sh", true),
            ("pm-update.cmd", false),
            ("pm-update.sh", true)
        ]);
        for (name, bytes, _) in &entries {
            let text = std::str::from_utf8(bytes).unwrap();
            assert!(!text.contains(SUBCOMMAND_MARK), "{name}");
            if name.ends_with(".sh") {
                assert!(!bytes.contains(&b'\r'), "{name}");
                assert!(text.starts_with("#!/bin/sh\n") && text.ends_with("\n"), "{name}");
                // sh 는 대상 이름(`pm-<대상>`)을 `pm-$target$exe` 로 만든다 — 자산 셋의 대상이 모두 있다.
                for asset in RELEASE_ASSETS {
                    let target = asset.trim_start_matches("pm-").trim_end_matches(".exe");
                    assert!(text.contains(&format!("target={target}")), "{name}: {target}");
                }
                assert!(text.contains("asset=\"pm-$target$exe\""), "{name}");
                // T-1162: macOS 대상 없음, 받는 곳 값은 받기 전에 `case` 로 본다.
                assert!(!text.contains("Darwin") && !text.contains("apple-darwin"), "{name}");
                assert!(text.contains("case $release in\n    https://?*|file://?*) ;;\n    *) fail \"$bad_release\" ;;\nesac\n"), "{name}");
                assert!(text.find("case $release in").unwrap() < text.find("base=\"$release/download/$version\"").unwrap(), "{name}");
            } else {
                assert!(bytes.is_ascii(), "{name}");
                assert!(text.ends_with("\r\n"), "{name}");
                for line in text.split_inclusive('\n') {
                    assert!(line.ends_with("\r\n") && !line[..line.len() - 2].contains('\r'), "{name}: {line:?}");
                    assert_eq!(line.matches('"').count() % 2, 0, "{name} 따옴표 짝: {line:?}");
                }
                assert!(text.contains(RELEASE_ASSETS[1]), "{name}");
                // T-1162: release·version·commit 글자 확인 꼬리표가 있고, 확인이 값을 처음 펼치는 줄보다 앞이며, echo 의 `%base%` 는 따옴표 안이다.
                for label in [":bad_release\r\n", ":bad_pin_value\r\n"] {
                    assert!(text.contains(label), "{name}: {label}");
                }
                assert!(text.find("goto bad_pin_value").unwrap() < text.find("set \"want=pm %version% (%commit%)\"").unwrap(), "{name}");
                assert!(text.find("goto bad_release").unwrap() < text.find("set \"base=%release%/download/%version%\"").unwrap(), "{name}");
                for line in text.lines().filter(|line| line.contains("echo") && line.contains("%base%")) {
                    assert!(line.split('"').step_by(2).all(|outside| !outside.contains("%base%")), "{name}: {line}");
                }
            }
        }
        assert!(std::str::from_utf8(&render(EntryKind::Sh, "update")).unwrap().contains("sub=update\n"));
        assert!(std::str::from_utf8(&render(EntryKind::Cmd, "config")).unwrap().contains("set \"sub=config\"\r\n"));
        // 틀이 CRLF 로 checkout 돼도 같은 바이트.
        let crlf = SH_TEMPLATE.replace('\n', "\r\n").replace('\r', "").replace(SUBCOMMAND_MARK, "config");
        assert_eq!(crlf.into_bytes(), render(EntryKind::Sh, "config"));
        let cmd_lf = CMD_TEMPLATE.replace('\r', "");
        assert_eq!(cmd_lf.replace(SUBCOMMAND_MARK, "update").replace('\n', "\r\n").into_bytes(), render(EntryKind::Cmd, "update"));

        // 맞추기 계획: 없음·다름은 항목, 같음은 빠짐, 링크·폴더는 거절.
        let dir = crate::tempdir::TempDir::new();
        let root = DestRoot::pin(dir.path()).unwrap();
        assert_eq!(plan_refresh(&root).unwrap().len(), 4);
        for (name, bytes, _) in &entries {
            std::fs::write(dir.path().join(name), bytes).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for name in ["pm-config.sh", "pm-update.sh"] {
                std::fs::set_permissions(dir.path().join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        assert_eq!(plan_refresh(&root).unwrap(), []);
        std::fs::write(dir.path().join("pm-update.cmd"), "old\r\n").unwrap();
        assert_eq!(plan_refresh(&root).unwrap().iter().map(|change| (change.name, change.existing)).collect::<Vec<_>>(), [("pm-update.cmd", true)]);
        std::fs::remove_file(dir.path().join("pm-config.cmd")).unwrap();
        std::fs::create_dir(dir.path().join("pm-config.cmd")).unwrap();
        assert!(matches!(plan_refresh(&root), Err(DestError::Unsafe(_))));
        std::fs::remove_dir(dir.path().join("pm-config.cmd")).unwrap();
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside.txt");
            std::fs::write(&outside, "keep").unwrap();
            std::fs::remove_file(dir.path().join("pm-config.sh")).unwrap();
            std::os::unix::fs::symlink(&outside, dir.path().join("pm-config.sh")).unwrap();
            assert!(matches!(plan_refresh(&root), Err(DestError::Unsafe(_))));
            assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        }
    }
}
