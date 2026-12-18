//! 판 고정 파일 읽기·쓰기와 판 고정 확인 (R6-07 설계 7.1·7.3절, K1).
//!
//! 판 고정 확인: 홈을 읽거나 쓰는 명령은 판 고정이 있고 꼴이 맞고 판·커밋이 이 실행 파일 정체와 같을 때만 돈다. 아니면 홈 파일을
//! 건드리지 않고 `[중단]` 줄과 1 이다. 훅 진입은 같은 몸통의 `[경고]` 줄을 내고 계속한다(T-1162). 쓰기는 링크를 따라가지 않는 원자
//! 교체(`write_dest_atomic`)이고 같은 내용이면 쓰지 않는다.

use crate::fs::{is_absent, FsError};
use crate::install_files::{shown_path, write_dest_atomic, DestRoot};
use crate::paths::display;
use pm_core::engine_pin::{parse_pin, render_pin, EngineIdentity, EnginePin, ENGINE_PIN_RELPATH};
use pm_core::exit::{EngineError, PmError};
use std::path::Path;

/// 진입 스크립트 안내에 쓰는 이름(홈 뿌리).
const STATUS_ENTRY_SH: &str = "pm-config.sh";
const STATUS_ENTRY_CMD: &str = "pm-config.cmd";

/// 판 고정 파일의 표시 경로.
pub fn pin_path_shown(root: &Path) -> String {
    shown_path(root, ENGINE_PIN_RELPATH)
}

/// 사람 명령의 거절 머리.
const REFUSAL_HEAD: &str = "[중단] ";
/// 훅 진입의 경고 머리.
const WARNING_HEAD: &str = "[경고] ";

/// 판 고정과 실행 파일 정체를 견준 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PinCheck {
    Same(EnginePin),
    Missing,
    /// 꼴 틀림 — 사유 글.
    Malformed(String),
    Different(EnginePin),
}

/// 판 고정을 읽어 실행 파일 정체와 견준다. 판 고정 읽기의 OS 오류만 Err(엔진 오류)다.
pub fn pin_check(root: &Path, running: &EngineIdentity) -> Result<PinCheck, PmError> {
    let Some(bytes) = read_pin_bytes(root)? else { return Ok(PinCheck::Missing) };
    let Ok(text) = String::from_utf8(bytes) else { return Ok(PinCheck::Malformed("UTF-8 글이 아니다".to_string())) };
    Ok(match parse_pin(&text) {
        Err(reason) => PinCheck::Malformed(reason.to_string()),
        Ok(pin) if pin.identity() == *running => PinCheck::Same(pin),
        Ok(pin) => PinCheck::Different(pin),
    })
}

/// 판 고정 없음의 글 몸통.
fn missing_body(root: &Path) -> String {
    format!("판 고정 파일이 없다: {} — 이 홈은 v2 pm 으로 설치·갱신되지 않았다(v1.10.x 홈은 그 홈의 pm-update 로 올린다)", pin_path_shown(root))
}

/// 판 고정 꼴 틀림의 글 몸통.
fn malformed_body(root: &Path, reason: &str) -> String {
    format!("판 고정 파일 꼴이 틀렸다: {} ({reason})", pin_path_shown(root))
}

/// 판 다름의 글 몸통.
fn mismatch_body(root: &Path, pinned: &EngineIdentity, running: &EngineIdentity) -> String {
    let home = display(root);
    format!(
        "이 홈의 고정 판({})과 이 실행 파일({})이 다르다 — 진입 스크립트로 다시 실행하면 고정 판을 받아 맞춘다: {home}/{STATUS_ENTRY_SH} status (Windows: {home}\\{STATUS_ENTRY_CMD} status)",
        pinned.short(),
        running.short()
    )
}

/// 판 고정 파일이 없을 때의 거절 글.
pub fn pin_missing_line(root: &Path) -> String {
    format!("{REFUSAL_HEAD}{}", missing_body(root))
}

/// 판이 다를 때의 거절 글.
pub fn pin_mismatch_line(root: &Path, pinned: &EngineIdentity, running: &EngineIdentity) -> String {
    format!("{REFUSAL_HEAD}{}", mismatch_body(root, pinned, running))
}

/// 판 고정이 없는 코드 작업 폴더의 거절 글 — 앞머리는 `pin_missing_line` 과 같고 소유 PM 홈으로 안내한다(F-004).
pub fn slot_pin_missing_line(root: &Path, owner: &Path) -> String {
    let owner = display(owner);
    format!(
        "{REFUSAL_HEAD}판 고정 파일이 없다: {} — 이 폴더는 PM 홈 {owner} 의 코드 작업 폴더다(여기에 pm 을 깔지 않는다). PM 홈에서 실행한다: cd {owner}",
        pin_path_shown(root)
    )
}

/// 훅 진입의 경고 — 판이 같으면 None, 다르거나 없거나 꼴이 틀리면 사람 명령의 거절과 같은 몸통에 `[경고]` 머리와 계속한다는 끝 문장을
/// 붙인 한 줄. 판 고정 읽기의 OS 오류는 Err 다.
pub fn hook_pin_warning(root: &Path, running: &EngineIdentity) -> Result<Option<String>, PmError> {
    let body = match pin_check(root, running)? {
        PinCheck::Same(_) => return Ok(None),
        PinCheck::Missing => missing_body(root),
        PinCheck::Malformed(reason) => malformed_body(root, &reason),
        PinCheck::Different(pin) => mismatch_body(root, &pin.identity(), running),
    };
    let short = running.short();
    Ok(Some(format!(
        "{WARNING_HEAD}{body} (훅은 멈추지 않고 이 실행 파일 {short} 로 판정을 계속한다. 맞추기 전까지 이 실행 파일이 홈 기록을 쓴다)"
    )))
}

/// 판 고정 파일의 바이트(없으면 None). 읽기 오류는 엔진 오류다.
pub fn read_pin_bytes(root: &Path) -> Result<Option<Vec<u8>>, PmError> {
    let path = pin_file(root);
    match std::fs::read(&path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if is_absent(&error) => Ok(None),
        Err(error) => Err(PmError::Engine(FsError::io(error, &path).into())),
    }
}

fn pin_file(root: &Path) -> std::path::PathBuf {
    let mut path = root.to_path_buf();
    path.extend(ENGINE_PIN_RELPATH.split('/'));
    path
}

/// 판 고정 읽기(엄격). 없음·꼴 틀림은 `[중단]` 거절, 읽기 오류는 엔진 오류.
pub fn read_pin(root: &Path) -> Result<EnginePin, PmError> {
    let Some(bytes) = read_pin_bytes(root)? else {
        return Err(PmError::Reject(pin_missing_line(root)));
    };
    let text = String::from_utf8(bytes).map_err(|_| PmError::Reject(format!("{REFUSAL_HEAD}{}", malformed_body(root, "UTF-8 글이 아니다"))))?;
    parse_pin(&text).map_err(|reason| PmError::Reject(format!("{REFUSAL_HEAD}{}", malformed_body(root, &reason.to_string()))))
}

/// 판 고정 쓰기 — 같은 내용이면 쓰지 않는다. 링크를 따라가지 않는 원자 교체.
pub fn write_pin(root: &DestRoot, pin: &EnginePin) -> Result<(), PmError> {
    let text = render_pin(pin);
    if read_pin_bytes(root.path())?.as_deref() == Some(text.as_bytes()) {
        return Ok(());
    }
    write_pin_bytes(root, text.as_bytes())
}

/// 판 고정 파일을 이 바이트로 바꾼다(교체 실패 뒤 앞 바이트로 되돌리기에도 쓴다).
pub fn write_pin_bytes(root: &DestRoot, bytes: &[u8]) -> Result<(), PmError> {
    write_dest_atomic(root, ENGINE_PIN_RELPATH, bytes)
        .map_err(|error| PmError::Engine(EngineError::from(error).caused_by(format!("판 고정 쓰기 실패({ENGINE_PIN_RELPATH})"))))
}

/// 판 고정 확인 — 판·커밋이 `running` 과 같으면 판 고정을 돌려준다. 없음·꼴 틀림·다름은 `[중단]` 거절.
pub fn check_running(root: &Path, running: &EngineIdentity) -> Result<EnginePin, PmError> {
    match pin_check(root, running)? {
        PinCheck::Same(pin) => Ok(pin),
        PinCheck::Missing => Err(PmError::Reject(pin_missing_line(root))),
        PinCheck::Malformed(reason) => Err(PmError::Reject(format!("{REFUSAL_HEAD}{}", malformed_body(root, &reason)))),
        PinCheck::Different(pin) => Err(PmError::Reject(pin_mismatch_line(root, &pin.identity(), running))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    fn identity(commit: &str) -> EngineIdentity {
        EngineIdentity { version: "v2.0.0".into(), commit: commit.into() }
    }

    fn reject_text(result: Result<EnginePin, PmError>) -> String {
        match result {
            Err(PmError::Reject(text)) => text,
            other => panic!("거절이 아니다: {other:?}"),
        }
    }

    /// 없음·꼴 틀림·판 다름은 거절 한 줄이고, 같으면 판 고정을 돌려준다. 쓰기는 같은 내용이면 파일을 건드리지 않는다.
    #[test]
    fn check_and_write_pin() {
        let dir = TempDir::new();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".project_manager")).unwrap();
        let shown = pin_path_shown(root);
        assert!(reject_text(check_running(root, &identity(COMMIT))).starts_with(&format!("[중단] 판 고정 파일이 없다: {shown} — ")));

        let pinned = DestRoot::pin(root).unwrap();
        let pin = EnginePin { version: "v2.0.0".into(), commit: COMMIT.into(), release: String::new(), shipped: COMMIT.into() };
        write_pin(&pinned, &pin).unwrap();
        assert_eq!(check_running(root, &identity(COMMIT)).unwrap(), pin);
        let other = "f".repeat(40);
        let text = reject_text(check_running(root, &identity(&other)));
        assert!(text.starts_with("[중단] 이 홈의 고정 판(v2.0.0 (0123456789ab))과 이 실행 파일(v2.0.0 (ffffffffffff))이 다르다 — "), "{text}");
        assert!(text.ends_with(&format!("{}/pm-config.sh status (Windows: {}\\pm-config.cmd status)", display(root), display(root))), "{text}");

        // 같은 내용 쓰기는 파일을 바꾸지 않는다(수정 시각 대신 다른 바이트를 미리 둔 파일로는 판정할 수 없어 inode 로 본다).
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let before = std::fs::metadata(pin_file(root)).unwrap().ino();
            write_pin(&pinned, &pin).unwrap();
            assert_eq!(std::fs::metadata(pin_file(root)).unwrap().ino(), before);
        }

        std::fs::write(pin_file(root), format!("version=v2.0.0\ncommit={COMMIT}\nrelease=\nshipped=\nextra=1\n")).unwrap();
        assert_eq!(reject_text(read_pin(root)), format!("[중단] 판 고정 파일 꼴이 틀렸다: {shown} (모르는 키 'extra')"));
        std::fs::write(pin_file(root), b"\xff\n").unwrap();
        assert_eq!(reject_text(read_pin(root)), format!("[중단] 판 고정 파일 꼴이 틀렸다: {shown} (UTF-8 글이 아니다)"));
    }

    /// T-1162 — 훅 경고는 판이 같으면 None 이고, 없음·꼴 틀림·판 다름 세 경우에 사람 명령의 `[중단]` 거절과 같은 몸통을 쓴다(머리는
    /// `[경고] `, 끝에 계속한다는 문장). 코드 작업 폴더 글은 거절 앞머리가 판 고정 없음 글과 같고 소유 홈을 담는다.
    #[test]
    fn hook_warning_shares_the_refusal_body() {
        let dir = TempDir::new();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".project_manager")).unwrap();
        let running = identity(&"f".repeat(40));
        let tail = " (훅은 멈추지 않고 이 실행 파일 v2.0.0 (ffffffffffff) 로 판정을 계속한다. 맞추기 전까지 이 실행 파일이 홈 기록을 쓴다)";
        let same_body = |refusal: String| {
            let warning = hook_pin_warning(root, &running).unwrap().expect("경고");
            let body = refusal.strip_prefix("[중단] ").expect("거절 머리");
            assert_eq!(warning, format!("[경고] {body}{tail}"));
        };
        assert_eq!(pin_check(root, &running).unwrap(), PinCheck::Missing);
        same_body(reject_text(check_running(root, &running)));
        std::fs::write(pin_file(root), format!("version=v2.0.0\ncommit={COMMIT}\nrelease=\nshipped=\nextra=1\n")).unwrap();
        assert_eq!(pin_check(root, &running).unwrap(), PinCheck::Malformed("모르는 키 'extra'".to_string()));
        same_body(reject_text(check_running(root, &running)));
        let pin = EnginePin { version: "v2.0.0".into(), commit: COMMIT.into(), release: String::new(), shipped: COMMIT.into() };
        write_pin(&DestRoot::pin(root).unwrap(), &pin).unwrap();
        assert_eq!(pin_check(root, &running).unwrap(), PinCheck::Different(pin.clone()));
        same_body(reject_text(check_running(root, &running)));
        assert_eq!(hook_pin_warning(root, &identity(COMMIT)).unwrap(), None);
        assert_eq!(pin_check(root, &identity(COMMIT)).unwrap(), PinCheck::Same(pin));

        let owner = root.join("owner");
        let slot = slot_pin_missing_line(root, &owner);
        let missing_head = pin_missing_line(root);
        let head = &missing_head[..missing_head.find(" — ").unwrap() + " — ".len()];
        assert!(slot.starts_with(head), "{slot}");
        assert!(slot.ends_with(&format!("PM 홈에서 실행한다: cd {}", display(&owner))) && !slot.contains("v1.10.x"), "{slot}");
    }
}
