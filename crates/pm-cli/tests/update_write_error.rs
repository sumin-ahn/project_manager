//! 쓰기 실패의 오류 줄에 대상 경로가 든다(R6-06 수정 F-004, Unix 만: 폴더 쓰기 권한으로 실패를 만든다). 기록과 같은 옛 `SKILL.md` 를 둔
//! 홈에서 그 폴더를 읽기·실행만 되게 바꾸면 갱신은 1 로 끝나고 표준 오류에 `.claude/skills/pm-bootstrap/SKILL.md` 가 들며, 기록은 그대로이고
//! 임시 파일이 남지 않는다.
#![cfg(unix)]

use crate::common;

use common::update_home::{write, UpdateHome, CONF, RECEIPT};
use pm_core::adapter_judgment::content_sha256;
use pm_core::shipped_record::{apply_receipt_patch, render_install_receipt, ReceiptPatch, ShippedEntry};
use pm_pycompat::pyjson::loads;
use std::os::unix::fs::PermissionsExt;

const SKILL: &str = ".claude/skills/pm-bootstrap/SKILL.md";
const READ_ONLY_DIR: u32 = 0o555;
const WRITABLE_DIR: u32 = 0o755;
const TEMP_TAIL: &str = ".pm-update.tmp";

#[test]
fn write_failure_names_the_target_path() {
    // 권한을 보지 않는 root 로 돌면 실패를 만들 수 없다.
    if std::process::Command::new("id").arg("-u").output().map(|out| out.stdout == b"0\n").unwrap_or(false) {
        eprintln!("root 로 돌아 권한 실패를 만들 수 없어 건너뜀");
        return;
    }
    let home = UpdateHome::new("update-write-error", CONF);
    assert_eq!(home.pm(&["update", "--finish"]).code, 0);
    home.commit();
    let old = b"old skill\n";
    write(&home.path(SKILL), old);
    let mut document = loads(&home.read(RECEIPT)).unwrap();
    let entry = ShippedEntry::EngineOwned { sha256: content_sha256(old) };
    apply_receipt_patch(&mut document, &ReceiptPatch { harnesses: None, set: vec![(SKILL.to_string(), entry)], remove: Vec::new() }).unwrap();
    write(&home.path(RECEIPT), render_install_receipt(&document).as_bytes());
    let receipt = home.read(RECEIPT);

    let folder = home.path(".claude/skills/pm-bootstrap");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(READ_ONLY_DIR)).unwrap();
    let run = home.pm(&["update", "--finish"]);
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(WRITABLE_DIR)).unwrap();
    assert_eq!(run.code, 1, "{}{}", run.out, run.err);
    assert!(run.err.contains(SKILL), "{}", run.err);
    assert_eq!(home.read(RECEIPT), receipt, "실패 뒤 기록을 썼다");
    assert_eq!(std::fs::read(home.path(SKILL)).unwrap(), old);
    assert!(std::fs::read_dir(&folder).unwrap().flatten().all(|item| !item.file_name().to_string_lossy().ends_with(TEMP_TAIL)));
}
