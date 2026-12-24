//! 맞춘 판 기록 읽기·쓰기와 기록 상태 (R6-07 설계 7.1절, T-1181 S3·S4절).
//!
//! 기록(`.project_manager/engine.pin`)은 이 프로젝트 파일을 마지막으로 맞춘 pm 의 판·커밋과 받는 곳이다. 상태는 이 실행 파일 정체와
//! 견줘 다섯이다: 같음, 옛 판(기록 판이 낮거나 판이 같고 커밋이 다름), 새 판(기록 판이 높음), 없음, 깨짐. 쓰기는 링크를 따라가지 않는
//! 원자 교체(`write_dest_atomic`)이고 같은 내용이면 쓰지 않는다.

use crate::fs::{is_absent, when_free, FsError};
use crate::install_files::{shown_path, write_dest_atomic, DestRoot};
use crate::paths::display;
use pm_core::engine_pin::{parse_pin, release_state, render_pin, EngineIdentity, EnginePin, ReleaseState, ENGINE_PIN_RELPATH};
use pm_core::engine_place_rules::RecordView;
use pm_core::exit::{EngineError, PmError};
use std::path::Path;

/// 사람 명령의 거절 머리.
const REFUSAL_HEAD: &str = "[중단] ";
/// 훅 진입의 경고 머리.
const WARNING_HEAD: &str = "[경고] ";
/// UTF-8 이 아닌 기록의 까닭 글.
const NOT_UTF8: &str = "UTF-8 글이 아니다";

/// 기록 파일의 표시 경로.
pub fn pin_path_shown(root: &Path) -> String {
    shown_path(root, ENGINE_PIN_RELPATH)
}

/// 기록과 이 실행 파일 정체를 견준 상태.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordCheck {
    Same(EnginePin),
    Behind(EnginePin),
    Ahead(EnginePin),
    Missing,
    /// 꼴 틀림 — 까닭 글.
    Malformed(String),
}

impl RecordCheck {
    /// 갈래 표(`record_action`)가 보는 상태.
    pub fn view(&self) -> RecordView {
        match self {
            RecordCheck::Same(_) => RecordView::Same,
            RecordCheck::Behind(_) => RecordView::Behind,
            RecordCheck::Ahead(_) => RecordView::Ahead,
            RecordCheck::Missing | RecordCheck::Malformed(_) => RecordView::Unreadable,
        }
    }
}

/// 기록을 읽어 이 실행 파일 정체와 견준다. 기록 읽기의 OS 오류만 Err(엔진 오류)다.
pub fn record_check(root: &Path, running: &EngineIdentity) -> Result<RecordCheck, PmError> {
    let Some(bytes) = read_pin_bytes(root)? else { return Ok(RecordCheck::Missing) };
    let Ok(text) = String::from_utf8(bytes) else { return Ok(RecordCheck::Malformed(NOT_UTF8.to_string())) };
    Ok(match parse_pin(&text) {
        Err(reason) => RecordCheck::Malformed(reason.to_string()),
        Ok(pin) => match release_state(&pin.identity(), running) {
            ReleaseState::Same => RecordCheck::Same(pin),
            ReleaseState::Newer => RecordCheck::Behind(pin),
            ReleaseState::Older => RecordCheck::Ahead(pin),
        },
    })
}

/// 기록 없음의 글 몸통.
fn missing_body(root: &Path) -> String {
    format!("맞춘 판 기록이 없다: {}. 이 홈은 v2 pm 으로 설치·갱신되지 않았다 (v1 홈은 pm update 로 다리를 건넌다)", pin_path_shown(root))
}

/// 기록 꼴 틀림의 글 몸통.
fn malformed_body(root: &Path, reason: &str) -> String {
    format!("맞춘 판 기록의 꼴이 틀렸다: {} ({reason})", pin_path_shown(root))
}

/// 기록이 없을 때의 거절 글.
pub fn record_missing_line(root: &Path) -> String {
    format!("{REFUSAL_HEAD}{}", missing_body(root))
}

/// 기록 꼴이 틀렸을 때의 거절 글.
pub fn record_malformed_line(root: &Path, reason: &str) -> String {
    format!("{REFUSAL_HEAD}{}", malformed_body(root, reason))
}

/// 기록이 이 pm 보다 새 판일 때의 거절 글.
pub fn record_ahead_line(recorded: &EngineIdentity, running: &EngineIdentity) -> String {
    format!("{REFUSAL_HEAD}이 프로젝트는 pm {} 으로 맞춰져 있다. 이 PC 의 pm 은 {} 이다. pm update 로 올린다", recorded.version, running.version)
}

/// 기록이 없는 코드 작업 폴더의 거절 글 — 소유 PM 홈으로 안내한다(F-004).
pub fn slot_record_missing_line(root: &Path, owner: &Path) -> String {
    let owner = display(owner);
    format!(
        "{REFUSAL_HEAD}맞춘 판 기록이 없다: {}. 이 폴더는 PM 홈 {owner} 의 코드 작업 폴더다. PM 홈에서 실행한다: cd {owner}",
        pin_path_shown(root)
    )
}

/// 맞추지 않는 상태(새 판·없음·깨짐)의 거절 글. 같음·옛 판은 None.
pub fn record_refusal(root: &Path, check: &RecordCheck, running: &EngineIdentity) -> Option<String> {
    match check {
        RecordCheck::Same(_) | RecordCheck::Behind(_) => None,
        RecordCheck::Ahead(pin) => Some(record_ahead_line(&pin.identity(), running)),
        RecordCheck::Missing => Some(record_missing_line(root)),
        RecordCheck::Malformed(reason) => Some(record_malformed_line(root, reason)),
    }
}

/// 훅 진입의 경고 — 같음·옛 판은 None(훅은 맞추지 않고 이 PC 의 pm 으로 판정한다), 새 판·없음·깨짐은 `[경고]` 한 줄. 기록 읽기의 OS
/// 오류는 Err 다.
pub fn hook_record_warning(root: &Path, running: &EngineIdentity) -> Result<Option<String>, PmError> {
    let body = match record_check(root, running)? {
        RecordCheck::Same(_) | RecordCheck::Behind(_) => return Ok(None),
        RecordCheck::Ahead(pin) => {
            return Ok(Some(format!(
                "{WARNING_HEAD}이 프로젝트는 pm {} 으로 맞춰져 있어 이 PC 의 pm {} 으로 판정한다. 터미널에서 pm update 를 실행한다",
                pin.version, running.version
            )))
        }
        RecordCheck::Missing => missing_body(root),
        RecordCheck::Malformed(reason) => malformed_body(root, &reason),
    };
    Ok(Some(format!("{WARNING_HEAD}{body} (훅은 멈추지 않고 이 PC 의 pm {} 로 판정한다)", running.short())))
}

/// 기록 파일의 바이트(없으면 None). 읽기 오류는 엔진 오류다.
pub fn read_pin_bytes(root: &Path) -> Result<Option<Vec<u8>>, PmError> {
    let path = pin_file(root);
    match when_free(|| std::fs::read(&path)) {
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

/// 기록 읽기(엄격, 정체 비교 없음). 없음·꼴 틀림은 `[중단]` 거절, 읽기 오류는 엔진 오류.
pub fn read_pin(root: &Path) -> Result<EnginePin, PmError> {
    let Some(bytes) = read_pin_bytes(root)? else {
        return Err(PmError::Reject(record_missing_line(root)));
    };
    let text = String::from_utf8(bytes).map_err(|_| PmError::Reject(record_malformed_line(root, NOT_UTF8)))?;
    parse_pin(&text).map_err(|reason| PmError::Reject(record_malformed_line(root, &reason.to_string())))
}

/// 기록 쓰기 — 같은 내용이면 쓰지 않는다. 링크를 따라가지 않는 원자 교체.
pub fn write_pin(root: &DestRoot, pin: &EnginePin) -> Result<(), PmError> {
    let text = render_pin(pin);
    if read_pin_bytes(root.path())?.as_deref() == Some(text.as_bytes()) {
        return Ok(());
    }
    write_dest_atomic(root, ENGINE_PIN_RELPATH, text.as_bytes())
        .map_err(|error| PmError::Engine(EngineError::from(error).caused_by(format!("맞춘 판 기록 쓰기 실패({ENGINE_PIN_RELPATH})"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    const RUNNING_COMMIT: &str = "ffffffffffffffffffffffffffffffffffffffff";

    fn identity(version: &str, commit: &str) -> EngineIdentity {
        EngineIdentity { version: version.into(), commit: commit.into() }
    }

    fn pin(version: &str, commit: &str) -> EnginePin {
        EnginePin { version: version.into(), commit: commit.into(), release: String::new() }
    }

    fn reject_text(result: Result<EnginePin, PmError>) -> String {
        match result {
            Err(PmError::Reject(text)) => text,
            other => panic!("거절이 아니다: {other:?}"),
        }
    }

    /// AT-003: 다섯 상태(판이 같고 커밋만 다르면 옛 판), 넷 줄 기록은 깨짐, 거절 글 바이트, 같은 내용 쓰기는 파일을 건드리지 않는다.
    #[test]
    fn record_states_and_lines() {
        let dir = TempDir::new();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".project_manager")).unwrap();
        let shown = pin_path_shown(root);
        let running = identity("v2.0.0", RUNNING_COMMIT);
        assert_eq!(record_check(root, &running).unwrap(), RecordCheck::Missing);
        assert_eq!(
            reject_text(read_pin(root)),
            format!("[중단] 맞춘 판 기록이 없다: {shown}. 이 홈은 v2 pm 으로 설치·갱신되지 않았다 (v1 홈은 pm update 로 다리를 건넌다)")
        );

        let pinned = DestRoot::pin(root).unwrap();
        let cases = [
            (pin("v2.0.0", RUNNING_COMMIT), RecordView::Same),
            (pin("v2.0.0", COMMIT), RecordView::Behind),
            (pin("v1.9.0", COMMIT), RecordView::Behind),
            (pin("v2.1.0", COMMIT), RecordView::Ahead),
        ];
        for (recorded, view) in cases {
            write_pin(&pinned, &recorded).unwrap();
            let check = record_check(root, &running).unwrap();
            assert_eq!(check.view(), view, "{recorded:?}");
            assert_eq!(record_refusal(root, &check, &running).is_some(), view == RecordView::Ahead, "{recorded:?}");
        }
        assert_eq!(record_check(root, &running).unwrap(), RecordCheck::Ahead(pin("v2.1.0", COMMIT)));
        assert_eq!(
            record_ahead_line(&identity("v2.1.0", COMMIT), &running),
            "[중단] 이 프로젝트는 pm v2.1.0 으로 맞춰져 있다. 이 PC 의 pm 은 v2.0.0 이다. pm update 로 올린다"
        );

        // 같은 내용 쓰기는 파일을 바꾸지 않는다(inode 로 본다).
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let before = std::fs::metadata(pin_file(root)).unwrap().ino();
            write_pin(&pinned, &pin("v2.1.0", COMMIT)).unwrap();
            assert_eq!(std::fs::metadata(pin_file(root)).unwrap().ino(), before);
        }

        // 넷 줄 옛 기록은 옮기지 않고 깨짐이다.
        std::fs::write(pin_file(root), format!("version=v2.0.0\ncommit={COMMIT}\nrelease=\nshipped={COMMIT}\n")).unwrap();
        let check = record_check(root, &running).unwrap();
        assert_eq!(check, RecordCheck::Malformed("모르는 키 'shipped'".to_string()));
        assert_eq!(check.view(), RecordView::Unreadable);
        assert_eq!(record_refusal(root, &check, &running), Some(format!("[중단] 맞춘 판 기록의 꼴이 틀렸다: {shown} (모르는 키 'shipped')")));
        assert_eq!(reject_text(read_pin(root)), format!("[중단] 맞춘 판 기록의 꼴이 틀렸다: {shown} (모르는 키 'shipped')"));
        std::fs::write(pin_file(root), b"\xff\n").unwrap();
        assert_eq!(record_check(root, &running).unwrap(), RecordCheck::Malformed("UTF-8 글이 아니다".to_string()));
        assert_eq!(reject_text(read_pin(root)), format!("[중단] 맞춘 판 기록의 꼴이 틀렸다: {shown} (UTF-8 글이 아니다)"));

        let owner = root.join("owner");
        assert_eq!(
            slot_record_missing_line(root, &owner),
            format!("[중단] 맞춘 판 기록이 없다: {shown}. 이 폴더는 PM 홈 {0} 의 코드 작업 폴더다. PM 홈에서 실행한다: cd {0}", display(&owner))
        );
    }

    /// AT-003: 훅 경고는 같음·옛 판에 없고 새 판·없음·깨짐에만 있다. 없음·깨짐은 사람 명령 거절과 같은 몸통이다.
    #[test]
    fn hook_warning_only_for_ahead_missing_malformed() {
        let dir = TempDir::new();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".project_manager")).unwrap();
        let running = identity("v2.0.0", RUNNING_COMMIT);
        let tail = " (훅은 멈추지 않고 이 PC 의 pm v2.0.0 (ffffffffffff) 로 판정한다)";
        let warning = || hook_record_warning(root, &running).unwrap();
        let body = |line: String| line.strip_prefix("[중단] ").expect("거절 머리").to_string();
        assert_eq!(warning(), Some(format!("[경고] {}{tail}", body(record_missing_line(root)))));
        std::fs::write(pin_file(root), format!("version=v2.0.0\ncommit={COMMIT}\nrelease=\nextra=1\n")).unwrap();
        assert_eq!(warning(), Some(format!("[경고] {}{tail}", body(record_malformed_line(root, "모르는 키 'extra'")))));
        let pinned = DestRoot::pin(root).unwrap();
        write_pin(&pinned, &pin("v2.0.0", RUNNING_COMMIT)).unwrap();
        assert_eq!(warning(), None, "같음");
        write_pin(&pinned, &pin("v2.0.0", COMMIT)).unwrap();
        assert_eq!(warning(), None, "옛 판(같은 판 다른 커밋)");
        write_pin(&pinned, &pin("v1.0.0", COMMIT)).unwrap();
        assert_eq!(warning(), None, "옛 판");
        write_pin(&pinned, &pin("v3.0.0", COMMIT)).unwrap();
        assert_eq!(
            warning(),
            Some("[경고] 이 프로젝트는 pm v3.0.0 으로 맞춰져 있어 이 PC 의 pm v2.0.0 으로 판정한다. 터미널에서 pm update 를 실행한다".to_string())
        );
    }
}
