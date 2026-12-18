//! 등록된 Claude native 에이전트 카드의 안전한 판독 (Python `infra/native_agent_card.py` 의 R4-10 몫).
//!
//! 카드 표 다섯 칸과 스위치 꺼짐 해결 방법 글, 카드 한 장의 `model` 값 읽기다. 읽기는 경로를 한 번만 찾는다: Unix 는 홈 뿌리부터
//! 성분마다 링크를 따라가지 않는 폴더 기술자로 내려가고(`O_NOFOLLOW`) 잎을 그 기술자로 열어 연 파일로 종류·링크 수를 본 뒤 그 파일로
//! 읽는다. Windows 는 부모 폴더마다 재분석 지점을 따라가지 않는 핸들을 지우기 공유 없이 쥔 채 잎을 같은 방식으로 열어 연 핸들의
//! 속성과 링크 수를 본다. 링크·재분석 지점·폴더·FIFO 등 일반 파일이 아닌 것·하드 링크의 내용은 읽지 않는다.
//!
//! 옮기지 않은 것(설계 2.3절): 읽기 전후 정체성 재확인(`_file_identity`·`_root_directory_identity`, C4)과 실행 중 능력 판정
//! (`_secure_dir_fd_supported`, C2). 판정과 읽기가 같은 기술자·핸들이라 교체가 끼어들 틈이 판정에 닿지 않는다. 그래서 파일 번호가 없는
//! 볼륨(FAT·exFAT)의 카드도 읽는다(D8).

use crate::fs::{is_absent, utf8_error_message, FsError};
use crate::install_files::metadata_is_linklike;
use pm_core::delegate_channel_rules::{frontmatter_model_scalar, frontmatter_model_value};
use pm_core::exit::EngineError;
use pm_pycompat::pyfmt::py_splitlines;
use std::io::Read;
use std::path::Path;

/// (역할, 등급, 홈 기준 경로) — Python `CLAUDE_NATIVE_AGENT_CARDS` 표 그대로(경로는 `/` 표기).
pub const CLAUDE_NATIVE_AGENT_CARDS: [(&str, &str, &str); 5] = [
    ("developer", "normal", ".claude/agents/developer.md"),
    ("code-reviewer", "normal", ".claude/agents/code-reviewer.md"),
    ("researcher", "normal", ".claude/agents/researcher.md"),
    ("architect", "normal", ".claude/agents/architect.md"),
    ("developer", "hard", HARD_CARD),
];
const HARD_CARD: &str = ".claude/agents/developer-hard.md";

/// 마스터 스위치가 꺼졌을 때의 해결 방법(Python `_ENABLED_REMEDIATION`). 매핑을 고치라고 하지 않는다.
pub const ENABLED_REMEDIATION: &str = "local.conf 에 `delegate.enabled=true` 를 두거나 그 줄을 지우세요(기본 허용).";

const FRONTMATTER_FENCE: &str = "---";
const VALUE_ERROR: &str = "ValueError";
const FILE_NOT_FOUND_ERROR: &str = "FileNotFoundError";
const UNICODE_DECODE_ERROR: &str = "UnicodeDecodeError";
const ROOT_REFUSED: &str = "agent card engine root symlink/reparse/비-directory 거부";

fn value_error(message: impl Into<String>) -> EngineError {
    EngineError::new(VALUE_ERROR, message)
}

fn path_refused(card: &str) -> EngineError {
    value_error(format!("agent card 경로 symlink/reparse/비-directory 거부: {card}"))
}

fn leaf_refused(card: &str) -> EngineError {
    value_error(format!("agent card symlink/reparse/hardlink/비-regular 거부: {card}"))
}

fn os_error(error: std::io::Error, path: &Path) -> EngineError {
    FsError::io(error, path).into()
}

/// 카드 한 장의 `model` 값(줄이 없으면 None)과 카드의 홈 기준 경로. 카드가 없으면 `FileNotFoundError`, 링크·일반 파일 아님·하드
/// 링크·머리말 오류는 `ValueError`, UTF-8 아님은 `UnicodeDecodeError`, model 값의 YAML 오류는 그 YAML 오류 이름의 엔진 오류다.
pub fn read_claude_native_agent_model(root: &Path, role: &str, tier: &str) -> Result<(Option<String>, &'static str), EngineError> {
    let Some(&(_, _, card)) = CLAUDE_NATIVE_AGENT_CARDS.iter().find(|(r, t, _)| *r == role && *t == tier) else {
        return Err(value_error(format!("명시 agent card 매핑 없음({role}/{tier})")));
    };
    let parts: Vec<&str> = card.split('/').collect();
    let target = parts.iter().fold(root.to_path_buf(), |path, part| path.join(part));
    match std::fs::symlink_metadata(&target) {
        Ok(_) => {}
        Err(error) if is_absent(&error) => {
            return Err(EngineError::new(
                FILE_NOT_FOUND_ERROR,
                format!("에이전트 카드 {card} 가 없다 — pm-config init 으로 이 PC 의 local.conf 값으로 그린다"),
            ))
        }
        Err(error) => return Err(os_error(error, &target)),
    }
    let root_metadata = std::fs::symlink_metadata(root).map_err(|error| os_error(error, root))?;
    if metadata_is_linklike(&root_metadata) || !root_metadata.is_dir() {
        return Err(value_error(ROOT_REFUSED));
    }
    let bytes = read_known_regular_file(root, &parts, card)?;
    let text = std::str::from_utf8(&bytes).map_err(|error| EngineError::new(UNICODE_DECODE_ERROR, utf8_error_message(&bytes, &error)))?;
    Ok((card_model(text)?, card))
}

/// 머리말의 `model` 값. 시작·종료 fence 가 없거나 `model` 줄이 둘 이상이면 `ValueError`.
fn card_model(text: &str) -> Result<Option<String>, EngineError> {
    let lines = py_splitlines(text, false);
    if lines.first().copied() != Some(FRONTMATTER_FENCE) {
        return Err(value_error("frontmatter 시작 fence 없음"));
    }
    let Some(end) = lines.iter().skip(1).position(|line| *line == FRONTMATTER_FENCE) else {
        return Err(value_error("frontmatter 종료 fence 없음"));
    };
    let values: Vec<&str> = lines.iter().skip(1).take(end).filter_map(|line| frontmatter_model_value(line)).collect();
    match values.as_slice() {
        [] => Ok(None),
        [value] => frontmatter_model_scalar(value).map(Some).map_err(|error| EngineError::new(error.type_name(), error.to_string())),
        _ => Err(value_error("frontmatter model 중복")),
    }
}

/// Unix: 홈 뿌리부터 폴더 기술자로 내려가 잎을 연 기술자로만 판정하고 읽는다.
#[cfg(unix)]
fn read_known_regular_file(root: &Path, parts: &[&str], card: &str) -> Result<Vec<u8>, EngineError> {
    use crate::unix_sys::{open_dir_at, open_dir_nofollow, open_file_at, FileAccess, ELOOP, EMLINK, ENOTDIR, ENXIO};
    use std::ffi::OsStr;
    use std::os::unix::fs::MetadataExt;
    let link_like = |error: &std::io::Error| matches!(error.raw_os_error(), Some(code) if code == ELOOP || code == EMLINK || code == ENOTDIR);
    let (leaf, parents) = parts.split_last().ok_or_else(|| value_error(format!("agent card 상대경로 거부: {card}")))?;
    let mut current = match open_dir_nofollow(root) {
        Ok(fd) => fd,
        Err(error) if link_like(&error) => return Err(value_error(ROOT_REFUSED)),
        Err(error) => return Err(os_error(error, root)),
    };
    let mut walked = root.to_path_buf();
    for part in parents {
        walked.push(part);
        current = match open_dir_at(&current, OsStr::new(part)) {
            Ok(fd) => fd,
            Err(error) if link_like(&error) => return Err(path_refused(card)),
            Err(error) => return Err(os_error(error, &walked)),
        };
    }
    walked.push(leaf);
    let mut file = match open_file_at(&current, OsStr::new(leaf), FileAccess::Read) {
        Ok(file) => file,
        Err(error) if link_like(&error) || error.raw_os_error() == Some(ENXIO) => return Err(leaf_refused(card)),
        Err(error) => return Err(os_error(error, &walked)),
    };
    let metadata = file.metadata().map_err(|error| os_error(error, &walked))?;
    if !metadata.file_type().is_file() || metadata.nlink() != 1 {
        return Err(leaf_refused(card));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|error| os_error(error, &walked))?;
    Ok(bytes)
}

/// Windows: 부모 폴더 핸들을 재분석 지점을 따라가지 않고 지우기 공유 없이 연 채 쥐고, 잎을 같은 방식으로 열어 그 핸들의 속성과
/// 링크 수(`GetFileInformationByHandle` 의 `nNumberOfLinks`)를 본 뒤 그 핸들로 읽는다.
#[cfg(windows)]
fn read_known_regular_file(root: &Path, parts: &[&str], card: &str) -> Result<Vec<u8>, EngineError> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000; // winbase.h: 폴더도 연다
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000; // winbase.h: 재분석 지점을 따라가지 않는다
    const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2; // winnt.h: 지우기·이름 바꾸기 공유 없음
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10; // winnt.h
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400; // winnt.h
    let (leaf, parents) = parts.split_last().ok_or_else(|| value_error(format!("agent card 상대경로 거부: {card}")))?;
    let open = |path: &Path, flags: u32| std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ_WRITE).custom_flags(flags).open(path);
    let mut held = Vec::new();
    let mut walked = root.to_path_buf();
    held.push(open(&walked, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).map_err(|error| os_error(error, root))?);
    for part in parents {
        walked.push(part);
        let handle = open(&walked, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).map_err(|error| os_error(error, &walked))?;
        let attributes = handle.metadata().map_err(|error| os_error(error, &walked))?.file_attributes();
        if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || attributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(path_refused(card));
        }
        held.push(handle);
    }
    walked.push(leaf);
    // 폴더와 폴더형 재분석 지점(디렉터리 심볼릭 링크·junction)은 `FILE_FLAG_BACKUP_SEMANTICS` 없이 열면 접근 거부로 끝나므로 먼저
    // 경로로 보아 링크 꼴이거나 폴더면 일반 파일 아님으로 거절한다(Python `_metadata_is_linklike` 와 같은 판정).
    let before = std::fs::symlink_metadata(&walked).map_err(|error| os_error(error, &walked))?;
    if metadata_is_linklike(&before) || before.is_dir() {
        return Err(leaf_refused(card));
    }
    let mut file = open(&walked, FILE_FLAG_OPEN_REPARSE_POINT).map_err(|error| os_error(error, &walked))?;
    let attributes = file.metadata().map_err(|error| os_error(error, &walked))?.file_attributes();
    if attributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0 || win_links::number_of_links(&file).map_err(|error| os_error(error, &walked))? != 1 {
        return Err(leaf_refused(card));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|error| os_error(error, &walked))?;
    drop(held);
    Ok(bytes)
}

#[cfg(windows)]
mod win_links {
    //! 손으로 적은 kernel32 선언 — 연 핸들의 링크 수(`fs.rs` 의 정체성 읽기와 같은 구조체).
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: FileTime,
        last_access_time: FileTime,
        last_write_time: FileTime,
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(file: *mut c_void, info: *mut ByHandleFileInformation) -> i32;
    }

    pub(super) fn number_of_links(file: &std::fs::File) -> io::Result<u32> {
        // SAFETY: 구조체는 정수뿐이라 0 바이트가 빈 값이다. 핸들은 호출 동안 산다.
        let mut info: ByHandleFileInformation = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle() as *mut c_void, &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.number_of_links)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    fn card_text(model_line: Option<&str>) -> String {
        format!("---\nname: x\ndescription: \"d\"\n{}tools: Read\n---\n\n본문\n", model_line.map(|line| format!("{line}\n")).unwrap_or_default())
    }

    fn write_card(root: &Path, name: &str, text: &str) -> std::path::PathBuf {
        let dir = root.join(".claude").join("agents");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn failure(root: &Path, role: &str, tier: &str) -> (String, String) {
        let error = read_claude_native_agent_model(root, role, tier).unwrap_err();
        (error.kind, error.detail)
    }

    /// `test_portable_reader_normal_tracked_cards_are_quiet_match` 를 바꿔 옮김 — 다섯 칸 모두 이 OS 의 읽기 한 갈래로 읽는다.
    #[test]
    fn every_mapped_card_is_read_with_its_relative_path() {
        let home = TempDir::new();
        for (role, tier, card) in CLAUDE_NATIVE_AGENT_CARDS {
            let name = card.rsplit('/').next().unwrap();
            write_card(home.path(), name, &card_text(Some(&format!("model: {role}-{tier}"))));
            assert_eq!(read_claude_native_agent_model(home.path(), role, tier).unwrap(), (Some(format!("{role}-{tier}")), card));
        }
        assert_eq!(failure(home.path(), "researcher", "hard"), ("ValueError".into(), "명시 agent card 매핑 없음(researcher/hard)".into()));
        assert_eq!(failure(home.path(), "../x", "normal").1, "명시 agent card 매핑 없음(../x/normal)");
        assert_eq!(HARD_CARD, format!(".claude/agents/{}.md", pm_core::delegate_channel_rules::HARD_TIER_AGENT_NAME));
    }

    /// 카드 없음은 그 글의 `FileNotFoundError`(B06, 초안 M08 — 기본값으로 대신하지 않음).
    #[test]
    fn missing_card_is_file_not_found() {
        let home = TempDir::new();
        assert_eq!(
            failure(home.path(), "architect", "normal"),
            ("FileNotFoundError".into(), "에이전트 카드 .claude/agents/architect.md 가 없다 — pm-config init 으로 이 PC 의 local.conf 값으로 그린다".into())
        );
        std::fs::write(home.path().join(".claude"), "file").unwrap();
        assert_eq!(failure(home.path(), "architect", "normal").0, "FileNotFoundError");
    }

    /// 머리말 시작·종료·중복·글 아닌 scalar·model 줄 없음(B14·B28·B29·B12), 인코딩, 따옴표·주석 값.
    #[test]
    fn frontmatter_rows_and_encoding() {
        let home = TempDir::new();
        let read = |text: &[u8]| {
            let dir = home.path().join(".claude").join("agents");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("architect.md"), text).unwrap();
            read_claude_native_agent_model(home.path(), "architect", "normal").map(|(model, _)| model).map_err(|error| (error.kind, error.detail))
        };
        assert_eq!(read(b"no frontmatter\n"), Err(("ValueError".into(), "frontmatter 시작 fence 없음".into())));
        assert_eq!(read(b"---\nmodel: x\n"), Err(("ValueError".into(), "frontmatter 종료 fence 없음".into())));
        assert_eq!(read(card_text(Some("model: sonnet\nmodel: opus")).as_bytes()), Err(("ValueError".into(), "frontmatter model 중복".into())));
        assert_eq!(read(card_text(Some("model: 5")).as_bytes()), Err(("ValueError".into(), "model 값이 string scalar가 아님".into())));
        assert_eq!(read(card_text(None).as_bytes()), Ok(None));
        assert_eq!(read(card_text(Some("model: \"a # b\"")).as_bytes()), Ok(Some("a # b".into())));
        assert_eq!(read(card_text(Some("model: sonnet # 주석")).as_bytes()), Ok(Some("sonnet".into())));
        assert_eq!(read(card_text(Some("model: ' sonnet '")).as_bytes()), Ok(Some("sonnet".into())));
        assert_eq!(read(b"---\r\nmodel: x\r\n---\r\n"), Ok(Some("x".into())));
        assert_eq!(read(b"---\nmodel: x\n---\nmodel: y\n"), Ok(Some("x".into())));
        let (kind, detail) = read(b"---\nmodel: \xff\n---\n").unwrap_err();
        assert_eq!((kind.as_str(), detail.as_str()), ("UnicodeDecodeError", "'utf-8' codec can't decode byte 0xff in position 11: invalid start byte"));
        assert_eq!(read(card_text(Some("model: *a")).as_bytes()).unwrap_err().0, "ScannerError");
    }

    /// `test_claude_agent_card_unsafe_leaf_is_rejected_before_content_read`·`…parent_symlink…`·`test_portable_reader_symlink_rejects…`·
    /// `…mapping_cannot_escape_repo` — 링크 잎, 링크 `.claude`, 링크 홈 뿌리, FIFO, 하드 링크, 폴더 잎은 내용을 읽지 않고 거부한다.
    #[cfg(unix)]
    #[test]
    fn links_fifo_hardlink_and_folder_are_refused_without_reading() {
        use std::os::unix::fs::symlink;
        let home = TempDir::new();
        let outside = TempDir::new();
        let secret = outside.path().join("secret.md");
        std::fs::write(&secret, card_text(Some("model: leaked"))).unwrap();
        let leaf = "agent card symlink/reparse/hardlink/비-regular 거부: .claude/agents/architect.md";
        let card = write_card(home.path(), "architect.md", "x");
        std::fs::remove_file(&card).unwrap();
        symlink(&secret, &card).unwrap();
        assert_eq!(failure(home.path(), "architect", "normal"), ("ValueError".into(), leaf.into()));
        std::fs::remove_file(&card).unwrap();
        std::fs::hard_link(&secret, &card).unwrap();
        assert_eq!(failure(home.path(), "architect", "normal").1, leaf);
        std::fs::remove_file(&card).unwrap();
        std::fs::create_dir(&card).unwrap();
        assert_eq!(failure(home.path(), "architect", "normal").1, leaf);
        std::fs::remove_dir(&card).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(&card).status().unwrap().success());
        assert_eq!(failure(home.path(), "architect", "normal").1, leaf);
        std::fs::remove_file(&card).unwrap();
        // 부모 폴더 `.claude` 가 링크.
        let real = home.path().join(".claude-real");
        std::fs::rename(home.path().join(".claude"), &real).unwrap();
        write_card(outside.path(), "architect.md", &card_text(Some("model: leaked")));
        symlink(outside.path().join(".claude"), home.path().join(".claude")).unwrap();
        assert_eq!(failure(home.path(), "architect", "normal"), ("ValueError".into(), "agent card 경로 symlink/reparse/비-directory 거부: .claude/agents/architect.md".into()));
        // 홈 뿌리가 링크.
        let linked_root = outside.path().join("root-link");
        symlink(outside.path(), &linked_root).unwrap();
        assert_eq!(failure(&linked_root, "architect", "normal"), ("ValueError".into(), "agent card engine root symlink/reparse/비-directory 거부".into()));
    }

    /// Windows — 카드 자리의 폴더 junction(폴더형 재분석 지점)은 권한 오류가 아니라 일반 파일 아님 거절이다. junction 은 표준
    /// 라이브러리로 만들 수 없어 `cmd /c mklink /J <링크> <대상>` 으로 만든다(관리자 권한 없이 된다). 출력은 콘솔 코드 페이지라
    /// `from_utf8_lossy` 로 읽는다.
    #[cfg(windows)]
    #[test]
    fn folder_junction_at_the_card_is_refused_as_not_regular() {
        let home = TempDir::new();
        let outside = TempDir::new();
        let target = outside.path().join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("secret.md"), card_text(Some("model: leaked"))).unwrap();
        let card = write_card(home.path(), "architect.md", "x");
        std::fs::remove_file(&card).unwrap();
        let output = std::process::Command::new(crate::windows_system::system_dir().unwrap().join("cmd.exe")).arg("/c").arg("mklink").arg("/J").arg(&card).arg(&target).output().unwrap();
        assert!(output.status.success(), "mklink: {}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(metadata_is_linklike(&std::fs::symlink_metadata(&card).unwrap()));
        assert_eq!(
            failure(home.path(), "architect", "normal"),
            ("ValueError".into(), "agent card symlink/reparse/hardlink/비-regular 거부: .claude/agents/architect.md".into())
        );
        std::fs::remove_dir(&card).unwrap();
    }
}
