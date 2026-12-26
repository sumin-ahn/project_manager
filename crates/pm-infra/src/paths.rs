//! PM 홈 경로 해소 (Python `infra/pm_paths.py` 의 2단계 명령이 닿는 부분).
//!
//! 존재 확인은 `fs::is_dir`·`fs::is_file` 로만 한다 — 없음·중간이 폴더 아님만 거짓이고 그 밖의 OS 오류는 엔진 오류다.
//! 경로 해석(`resolve_lenient`)은 Python `Path.resolve(strict=False)` 의 알고리즘을 옮겼다.

use crate::fs::{is_absent, is_dir, is_file, read_text, FsError};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_core::identity_args::path_component_rejection;
use pm_core::worktree_records::SlotResolutionError;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

const PM_DIR_NAME: &str = ".project_manager";
const GIT_DIR_NAME: &str = ".git";
const GIT_SUFFIX: &str = "git";
const BARE_REPOS_DIR_NAME: &str = ".repos";
const REPO_HOOKS_DIR_NAME: &str = "repo-hooks";
const COMMONDIR_NAME: &str = "commondir";
const GITDIR_POINTER_PREFIX: &str = "gitdir:";
const BOARD_DIR_NAME: &str = "board";
const TICKETS_DIR_NAME: &str = "tickets";
/// 슬롯 식별자(`work/<repo>_<N>`)의 마디 구분자.
const SLOT_ID_SEPARATOR: char = '/';
const WIKI_DIR_NAME: &str = "wiki";
/// 빈 경로 글의 Python `Path` 표기.
const CURRENT_DIR_TEXT: &str = ".";

fn engine(error: FsError) -> EngineError {
    error.into()
}

/// `_board_root_at` — `board/tickets` 가 폴더면 `board`, 아니면 `wiki`(board 저장소를 따로 두지 않은 홈의 기본 배치).
pub fn board_root_at(repo: &Path) -> Result<PathBuf, EngineError> {
    let base = repo.join(PM_DIR_NAME);
    let board = base.join(BOARD_DIR_NAME);
    Ok(if is_dir(&board.join(TICKETS_DIR_NAME)).map_err(engine)? { board } else { base.join(WIKI_DIR_NAME) })
}

/// `home_at(root, pm_home, board_root)`.
pub fn home_at(root: &Path, pm_home: Option<&Path>, board_root: Option<&Path>) -> Result<Home, EngineError> {
    let pm_dir = pm_home.unwrap_or(root).join(PM_DIR_NAME);
    let board_root = match board_root {
        Some(board_root) => board_root.to_path_buf(),
        None => board_root_at(root)?,
    };
    Ok(Home { root: root.to_path_buf(), board_root, local_dir: pm_dir.join(".local"), local_conf: pm_dir.join("local.conf") })
}

pub fn tickets_dir(home: &Home) -> PathBuf {
    home.board_root.join(TICKETS_DIR_NAME)
}

/// `template_file` — 티켓 본문 틀.
pub fn template_file(home: &Home) -> PathBuf {
    tickets_dir(home).join("_template.md")
}

/// `home.local_dir.parent.parent` — 기록을 가진 소유 PM 홈 뿌리(위임 원문·리뷰 라운드 기록의 기준). Python `Path.parent` 처럼 뿌리의
/// 부모는 뿌리 자신이다.
pub(crate) fn local_owner_root(home: &Home) -> PathBuf {
    let parent = |path: &Path| path.parent().filter(|p| !p.as_os_str().is_empty()).map_or_else(|| path.to_path_buf(), Path::to_path_buf);
    parent(&parent(&home.local_dir))
}

pub fn leases_file(home: &Home) -> PathBuf {
    home.local_dir.join("worktree-leases.json")
}

/// 기록을 올리는 명령들의 저장소 잠금(`board` 는 따로 뗀 board 저장소).
pub fn record_lock_file(home: &Home, board: bool) -> PathBuf {
    home.local_dir.join(if board { "board-git.lock" } else { "home-git.lock" })
}

/// 올리던 기록의 표식. 원격이 받았는지 모르거나 이 PC 를 맞추지 못한 동안만 있다.
pub fn record_marker_file(home: &Home, board: bool) -> PathBuf {
    home.local_dir.join(if board { "record-board.json" } else { "record-home.json" })
}

/// 기록을 만드는 임시 폴더들의 자리와 이름의 앞부분. 실행마다 새 이름이다.
pub fn record_tmp_dir(home: &Home, board: bool) -> (PathBuf, String) {
    (home.local_dir.join("tmp"), if board { "record-board-" } else { "record-home-" }.to_string())
}

/// 전체 시험과 실제 환경 시험의 기록. 이 PC 의 모든 슬롯과 훅이 함께 쓴다.
pub fn test_records_file(home: &Home) -> PathBuf {
    home.local_dir.join("regression.jsonl")
}

/// `areas_file` — board/ 분리면 board 안, 아니면 board 루트의 부모.
pub fn areas_file(home: &Home) -> Result<PathBuf, EngineError> {
    let root = &home.board_root;
    if root.file_name().is_some_and(|n| n == BOARD_DIR_NAME) && is_dir(&root.join(TICKETS_DIR_NAME)).map_err(engine)? {
        return Ok(root.join("areas.md"));
    }
    Ok(root.parent().unwrap_or(root).join("areas.md"))
}

/// PM 입력을 읽는 `.project_manager` 폴더(`local_dir` 의 부모).
fn pm_dir(home: &Home) -> &Path {
    home.local_dir.parent().expect("home_at 이 local_dir 을 .project_manager 아래에 둔다")
}

/// `wiki_dir` — PM 운영 wiki 뿌리(`local_dir` 과 같은 `.project_manager` 아래).
pub fn wiki_dir(home: &Home) -> PathBuf {
    pm_dir(home).join(WIKI_DIR_NAME)
}

pub fn decisions_dir(home: &Home) -> PathBuf {
    wiki_dir(home).join("decisions")
}

pub fn specs_dir(home: &Home) -> PathBuf {
    wiki_dir(home).join("specs")
}

pub fn ideas_dir(home: &Home) -> PathBuf {
    wiki_dir(home).join("ideas")
}

pub fn status_file(home: &Home) -> PathBuf {
    wiki_dir(home).join("status.md")
}

pub fn architecture_file(home: &Home) -> PathBuf {
    wiki_dir(home).join("architecture.md")
}

pub fn domain_dir(home: &Home) -> PathBuf {
    wiki_dir(home).join("domain")
}

/// `hooks_dir` — 채택자 lint 훅 폴더(wiki 와 같은 PM 홈).
pub fn hooks_dir(home: &Home) -> PathBuf {
    pm_dir(home).join("hooks")
}

/// `slot_path` — 슬롯 식별자(`work/<repo>_<N>`) → 홈 뿌리 기준 경로.
pub fn slot_path(home: &Home, slot: &str) -> PathBuf {
    slot_folder(&home.root, slot)
}

/// 뿌리에 슬롯 식별자를 `/` 마디마다 붙인다. Python `root / slot` 처럼 Windows 에서도 OS 구분자로 표시된다(한 번에 붙이면
/// `root\work/R_1` 이 된다).
pub fn slot_folder(root: &Path, slot: &str) -> PathBuf {
    slot.split(SLOT_ID_SEPARATOR).fold(root.to_path_buf(), |path, segment| path.join(segment))
}

/// `_rel_to_repo` — root 아래면 상대 경로, 아니면 그대로.
pub fn rel_to_repo(home: &Home, path: &Path) -> String {
    match path.strip_prefix(&home.root) {
        Ok(rel) => {
            let s = display(rel);
            if s.is_empty() { ".".into() } else { s }
        }
        Err(_) => display(path),
    }
}

/// 경로 표시 — 파이썬 `str(Path)` 와 같은 구분자(Windows 는 `\`).
pub fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// 사용자가 준 경로 글의 표시 — 파이썬 `str(Path(글))` 처럼 Windows 에서는 `/` 도 `\` 로 적는다(`display` 는 받은 글 그대로라
/// `dir\sub/file` 이 섞인 채 나온다). pathlib 의 그 밖의 정리(겹친 구분자, `.` 마디)는 하지 않는다.
pub fn display_typed(path: &Path) -> String {
    let text = display(path);
    if cfg!(windows) { text.replace('/', "\\") } else { text }
}

// ── 경로 해석 ────────────────────────────────────────────────────────────

/// `Path.resolve(strict=False)`. 절대 경로만 받는다(현재 폴더는 `main` 만 읽는다).
///
/// Unix 는 `posixpath.realpath` 의 `_joinrealpath`(마디마다 링크를 따라가고 `..` 는 이미 푼 경로에서 뗀다), Windows 는
/// `ntpath.realpath` 의 접두 규칙이다. 걸어 올라가거나 이름을 그대로 두는 것은 없음·중간이 폴더 아님일 때뿐이고 그 밖의
/// OS 오류는 엔진 오류다(Python 은 계속한다). 고리 링크는 `RuntimeError: Symlink loop from '경로'` 엔진 오류다.
pub fn resolve_lenient(path: &Path) -> Result<PathBuf, EngineError> {
    assert!(path.is_absolute(), "resolve_lenient 는 절대 경로만 받는다: {}", display(path));
    platform::resolve(path)
}

/// 절대 경로의 글자 정리(Python `os.path.abspath` = `normpath`). 링크를 풀지 않는다. 자식 `PWD` 값에 쓴다.
pub(crate) fn normalize_absolute(path: &Path) -> PathBuf {
    platform::normalize(path)
}

#[cfg(unix)]
mod platform {
    use super::*;
    use pm_pycompat::pyfmt::py_repr_str;
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    /// `ELOOP` — 이 대상 OS 의 값(Linux 40, macOS·BSD 62, `unix_sys` 참조).
    const SYMLINK_LOOP_ERRNO: i32 = crate::unix_sys::ELOOP;
    const SEP: u8 = b'/';

    fn as_path(bytes: &[u8]) -> &Path {
        Path::new(OsStr::from_bytes(bytes))
    }

    /// `posixpath.join(a, b)` — `b` 가 절대면 `b`, 아니면 `/` 로 잇는다(`b` 가 비면 끝에 `/`).
    fn join(a: &[u8], b: &[u8]) -> Vec<u8> {
        if b.first() == Some(&SEP) {
            return b.to_vec();
        }
        let mut out = a.to_vec();
        if !out.is_empty() && out.last() != Some(&SEP) {
            out.push(SEP);
        }
        out.extend_from_slice(b);
        out
    }

    /// `posixpath.split(p)` — (머리, 꼬리). 머리는 끝 `/` 를 떼되 `/` 만으로 된 머리는 그대로 둔다.
    fn split(p: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let index = p.iter().rposition(|b| *b == SEP).map_or(0, |i| i + 1);
        let (head, tail) = p.split_at(index);
        let mut head = head.to_vec();
        if !head.is_empty() && head.iter().any(|b| *b != SEP) {
            while head.last() == Some(&SEP) {
                head.pop();
            }
        }
        (head, tail.to_vec())
    }

    /// `posixpath.normpath` (절대 경로). 맨 앞 `/` 가 정확히 둘이면 둘로 둔다.
    fn normpath(p: &[u8]) -> Vec<u8> {
        let leading = p.iter().take_while(|b| **b == SEP).count();
        let mut parts: Vec<&[u8]> = Vec::new();
        for part in p.split(|b| *b == SEP) {
            match part {
                b"" | b"." => {}
                b".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        let mut out = if leading == 2 { b"//".to_vec() } else { b"/".to_vec() };
        out.extend_from_slice(&parts.join(&SEP));
        out
    }

    pub(super) fn normalize(path: &Path) -> PathBuf {
        PathBuf::from(OsString::from_vec(normpath(path.as_os_str().as_bytes())))
    }

    fn os_failure(error: std::io::Error, path: &[u8]) -> EngineError {
        FsError::io(error, as_path(path)).into()
    }

    /// 마디가 심볼릭 링크인가. 없음·중간이 폴더 아님은 링크가 아니다(그 이름을 그대로 둔다).
    fn is_link(path: &[u8]) -> Result<bool, EngineError> {
        match std::fs::symlink_metadata(as_path(path)) {
            Ok(metadata) => Ok(metadata.file_type().is_symlink()),
            Err(error) if is_absent(&error) => Ok(false),
            Err(error) => Err(os_failure(error, path)),
        }
    }

    /// `_joinrealpath(path, rest, strict=False, seen)` — (푼 경로, 끝까지 풀었는가).
    fn join_real(
        mut path: Vec<u8>,
        rest: &[u8],
        seen: &mut HashMap<Vec<u8>, Option<Vec<u8>>>,
    ) -> Result<(Vec<u8>, bool), EngineError> {
        let mut rest = rest;
        if rest.first() == Some(&SEP) {
            rest = &rest[1..];
            path = vec![SEP];
        }
        while !rest.is_empty() {
            let (name, tail) = match rest.iter().position(|b| *b == SEP) {
                Some(index) => (&rest[..index], &rest[index + 1..]),
                None => (rest, &rest[rest.len()..]),
            };
            rest = tail;
            if name.is_empty() || name == b"." {
                continue;
            }
            if name == b".." {
                if path.is_empty() {
                    path = b"..".to_vec();
                } else {
                    let (head, last) = split(&path);
                    path = if last == b".." { join(&join(&head, b".."), b"..") } else { head };
                }
                continue;
            }
            let new_path = join(&path, name);
            if !is_link(&new_path)? {
                path = new_path;
                continue;
            }
            if let Some(remembered) = seen.get(&new_path) {
                match remembered {
                    Some(resolved) => {
                        path = resolved.clone();
                        continue;
                    }
                    // 아직 풀지 못한 링크를 다시 만났다 — 고리다. 푼 앞부분과 남은 경로를 그대로 돌려준다.
                    None => return Ok((join(&new_path, rest), false)),
                }
            }
            seen.insert(new_path.clone(), None);
            let target = std::fs::read_link(as_path(&new_path)).map_err(|error| os_failure(error, &new_path))?;
            let (resolved, done) = join_real(path, target.as_os_str().as_bytes(), seen)?;
            if !done {
                return Ok((join(&resolved, rest), false));
            }
            path = resolved;
            seen.insert(new_path, Some(path.clone()));
        }
        Ok((path, true))
    }

    pub(super) fn resolve(path: &Path) -> Result<PathBuf, EngineError> {
        let (resolved, _) = join_real(Vec::new(), path.as_os_str().as_bytes(), &mut HashMap::new())?;
        let resolved = normpath(&resolved);
        // 고리는 끝까지 풀지 못한 경로로 돌아온다. `pathlib` 처럼 마지막에 stat 해 ELOOP 를 고리 오류로 바꾼다.
        match std::fs::metadata(as_path(&resolved)) {
            Ok(_) => {}
            Err(error) if error.raw_os_error() == Some(SYMLINK_LOOP_ERRNO) => {
                return Err(EngineError::new(
                    "실행 오류",
                    format!("Symlink loop from {}", py_repr_str(&display(as_path(&resolved)))),
                ));
            }
            Err(error) if is_absent(&error) => {}
            Err(error) => return Err(os_failure(error, &resolved)),
        }
        Ok(PathBuf::from(OsString::from_vec(resolved)))
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use crate::fs::when_free;
    use std::path::Component;

    const VERBATIM_PREFIX: &str = r"\\?\";
    const VERBATIM_UNC_PREFIX: &str = r"\\?\UNC\";
    const UNC_PREFIX: &str = r"\\";
    /// 바꿔 끼워진 옛 파일을 NTFS 가 잠깐 두는 자리(드라이브 뿌리 아래 두 마디).
    const REPLACED_FILES: [&str; 2] = ["$Extend", "$Deleted"];
    /// Win32 `ERROR_ACCESS_DENIED`.
    const ERROR_ACCESS_DENIED: i32 = 5;

    /// `canonicalize`. 파일을 연 뒤 이름을 묻기 전에 그 파일이 바꿔 끼워지면 Windows 는 치워진 옛 파일의 자리를 답한다. 찾는 경로가 아니므로
    /// 남이 잠깐 잡은 파일과 같이 다시 푼다.
    fn real_path(path: &Path) -> std::io::Result<PathBuf> {
        when_free(|| match std::fs::canonicalize(path) {
            Ok(found) if is_replaced_file(&found) => Err(std::io::Error::from_raw_os_error(ERROR_ACCESS_DENIED)),
            answered => answered,
        })
    }

    fn is_replaced_file(found: &Path) -> bool {
        let names = found.components().filter_map(|part| if let Component::Normal(name) = part { Some(name) } else { None });
        names.take(REPLACED_FILES.len()).eq(REPLACED_FILES)
    }

    pub(super) fn normalize(path: &Path) -> PathBuf {
        normpath(path)
    }

    /// `ntpath.normpath` — 구분자를 모으고 `.` 을 버리고 `..` 을 앞 마디와 지운다(뿌리 위로는 가지 않는다).
    fn normpath(path: &Path) -> PathBuf {
        let mut out = PathBuf::new();
        for component in path.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    if out.file_name().is_some() {
                        out.pop();
                    }
                }
                other => out.push(other.as_os_str()),
            }
        }
        out
    }

    /// `_getfinalpathname_nonstrict` — 있는 가장 긴 앞부분을 canonicalize 하고 나머지를 붙인다. 걸어 올라가는 것은
    /// 없음·중간이 폴더 아님일 때뿐이다.
    fn final_path_nonstrict(path: &Path) -> Result<PathBuf, EngineError> {
        let mut existing = path.to_path_buf();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        loop {
            match real_path(&existing) {
                Ok(mut found) => {
                    for name in tail.iter().rev() {
                        found.push(name);
                    }
                    return Ok(found);
                }
                Err(error) if is_absent(&error) => match existing.file_name() {
                    Some(name) => {
                        tail.push(name.to_os_string());
                        existing.pop();
                    }
                    None => {
                        for name in tail.iter().rev() {
                            existing.push(name);
                        }
                        return Ok(existing);
                    }
                },
                Err(error) => return Err(FsError::io(error, &existing).into()),
            }
        }
    }

    pub(super) fn resolve(path: &Path) -> Result<PathBuf, EngineError> {
        let text = display(path);
        let had_prefix = text.starts_with(VERBATIM_PREFIX);
        // ntpath.realpath 처럼 접두가 있어도 먼저 정리한다. `had_prefix` 는 접두를 뗄지만 정한다.
        let path = normpath(path);
        let (resolved, initial_error) = match real_path(&path) {
            Ok(found) => (found, None),
            Err(error) if is_absent(&error) => (final_path_nonstrict(&path)?, error.raw_os_error()),
            Err(error) => return Err(FsError::io(error, &path).into()),
        };
        let resolved_text = display(&resolved);
        if had_prefix || !resolved_text.starts_with(VERBATIM_PREFIX) {
            return Ok(resolved);
        }
        let stripped = match resolved_text.strip_prefix(VERBATIM_UNC_PREFIX) {
            Some(rest) => format!("{UNC_PREFIX}{rest}"),
            None => resolved_text[VERBATIM_PREFIX.len()..].to_string(),
        };
        let stripped = PathBuf::from(stripped);
        let keep_stripped = match initial_error {
            // 있는 파일은 글로 정한다. Windows 가 뗀 글을 고쳐 읽지 않으면(끝의 점과 공백, 장치 이름) 같은 곳이다. 파일을 다시 보면 그사이
            // 바꿔 끼워진 파일을 없다고 답하기도 한다.
            None => std::path::absolute(&stripped).is_ok_and(|read| read.as_os_str() == stripped.as_os_str()),
            // 없는 파일은 뗀 경로가 같은 곳으로 풀리거나, 처음과 같은 오류로 없을 때만 뗀다(ntpath.realpath).
            Some(code) => match real_path(&stripped) {
                Ok(again) => again.as_os_str() == resolved.as_os_str(),
                Err(error) => error.raw_os_error() == Some(code),
            },
        };
        Ok(if keep_stripped { stripped } else { resolved })
    }
}

// ── 소유 PM 홈 ───────────────────────────────────────────────────────────

/// `PmHomeResolutionError`.
#[derive(Debug, Clone, PartialEq)]
pub struct PmHomeResolutionError(pub String);

/// `TargetRepoResolutionError` — 명시 대상 저장소의 PM 홈을 정하지 못했다.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetRepoResolutionError(pub String);

/// 경로 해소 실패 — Python 이 이름으로 잡는 두 예외와 그 밖의 엔진 오류.
#[derive(Debug)]
pub enum PathError {
    PmHome(PmHomeResolutionError),
    TargetRepo(TargetRepoResolutionError),
    Engine(EngineError),
}

impl PathError {
    /// Python 예외 이름.
    pub fn type_name(&self) -> &str {
        match self {
            PathError::PmHome(_) => "PmHomeResolutionError",
            PathError::TargetRepo(_) => "TargetRepoResolutionError",
            PathError::Engine(error) => &error.kind,
        }
    }
}

impl From<EngineError> for PathError {
    fn from(error: EngineError) -> Self {
        PathError::Engine(error)
    }
}

/// `_git_common_dir_from_files` — `.git` 포인터만으로 공용 Git 폴더를 푼다. 포인터 내용 문제(UTF-8 아님, `gitdir:`
/// 없음, 빈 `commondir`, NUL 이 든 경로)는 None 이고, 읽기의 OS 실패는 엔진 오류다.
fn git_common_dir_from_files(repo: &Path) -> Result<Option<PathBuf>, EngineError> {
    let repo = resolve_lenient(repo)?;
    let dot_git = repo.join(GIT_DIR_NAME);
    let git_dir = if is_dir(&dot_git).map_err(engine)? {
        dot_git
    } else if is_file(&dot_git).map_err(engine)? {
        let Some(pointer) = read_pointer(&dot_git)? else { return Ok(None) };
        let Some(target) = pointer.strip_prefix(GITDIR_POINTER_PREFIX) else { return Ok(None) };
        let target = py_strip(target);
        if target.contains('\0') {
            return Ok(None);
        }
        let target = PathBuf::from(target);
        if target.is_absolute() { target } else { repo.join(target) }
    } else {
        return Ok(None);
    };
    let common_pointer = git_dir.join(COMMONDIR_NAME);
    if !is_file(&common_pointer).map_err(engine)? {
        return resolve_lenient(&git_dir).map(Some);
    }
    let Some(raw) = read_pointer(&common_pointer)? else { return Ok(None) };
    if raw.is_empty() || raw.contains('\0') {
        return Ok(None);
    }
    let common = PathBuf::from(raw);
    resolve_lenient(&if common.is_absolute() { common } else { git_dir.join(common) }).map(Some)
}

/// 포인터 파일 내용(앞뒤 공백을 뗀 글). UTF-8 이 아니면 None, OS 읽기 실패는 엔진 오류.
fn read_pointer(path: &Path) -> Result<Option<String>, EngineError> {
    match read_text(path) {
        Ok(text) => Ok(Some(py_strip(&text).to_string())),
        Err(FsError::Decode(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// `_pm_home_from_common_dir` — `<X>/.git` 이면 X, `<X>/.repos/<repo>.git` 이면 X.
fn pm_home_from_common_dir(common: &Path) -> Option<PathBuf> {
    let name = common.file_name()?;
    if name == GIT_DIR_NAME {
        return common.parent().map(Path::to_path_buf);
    }
    let parent = common.parent()?;
    if common.extension() == Some(OsStr::new(GIT_SUFFIX)) && parent.file_name() == Some(OsStr::new(BARE_REPOS_DIR_NAME)) {
        return parent.parent().map(Path::to_path_buf);
    }
    None
}

/// `_pm_home_declaration` — 대상 저장소 `.git` 선언이 지목하는 소유 PM 홈. `.git` 이 없거나 폴더면 대상 자신, 선언이 PM 홈을
/// 지목하지 않으면 `Err(사유)` 를 안에 담은 `Ok`, 포인터를 읽지 못하면 `PmHomeResolutionError`.
fn declaration(target_repo: &Path) -> Result<Result<PathBuf, String>, PathError> {
    let target = resolve_lenient(target_repo)?;
    if !is_file(&target.join(GIT_DIR_NAME)).map_err(engine)? {
        return Ok(Ok(target));
    }
    let Some(common) = git_common_dir_from_files(&target)? else {
        return Err(PathError::PmHome(PmHomeResolutionError(format!(
            "{}: `.git` 포인터에서 공용 Git 저장소를 읽지 못했습니다.",
            display(&target)
        ))));
    };
    let Some(pm_home) = pm_home_from_common_dir(&common) else {
        return Ok(Err(format!("{}: 공용 Git 저장소 {} 구성에서 소유 PM 홈을 찾지 못했습니다.", display(&target), display(&common))));
    };
    let pm_home = resolve_lenient(&pm_home)?;
    if !is_dir(&pm_home.join(PM_DIR_NAME)).map_err(engine)? {
        return Ok(Err(format!(
            "{}: 공용 Git 저장소 {} 의 소유 PM 홈을 찾지 못했습니다 — {} 에 .project_manager 가 없습니다.",
            display(&target),
            display(&common),
            display(&pm_home)
        )));
    }
    Ok(Ok(pm_home))
}

/// `_pm_home_declaration(target)` 의 PM 홈 — 선언이 PM 홈을 지목하지 않으면 None(대상 자신으로 대신하지 않는다), 포인터를 읽지
/// 못하면 `PmHomeResolutionError`. 도구 호출 가드의 정체 판정이 쓴다.
pub fn pm_home_declaration(target: &Path) -> Result<Option<PathBuf>, PathError> {
    Ok(declaration(target)?.ok())
}

/// `owning_pm_home` — 대상 저장소 `.git` 선언이 지목하는 소유 PM 홈. 지목하지 않으면 그 사유로 실패한다.
pub fn owning_pm_home(target_repo: &Path) -> Result<PathBuf, PathError> {
    declaration(target_repo)?.map_err(|text| PathError::PmHome(PmHomeResolutionError(text)))
}

/// `resolve_pm_home_for_repo` — 명시 대상 저장소의 소유 PM 홈. 정하지 못하면 `TargetRepoResolutionError`(같은 글).
pub fn resolve_pm_home_for_repo(target_repo: &Path) -> Result<PathBuf, PathError> {
    let target = resolve_lenient(target_repo)?;
    owning_pm_home(&target).map_err(|error| match error {
        PathError::PmHome(PmHomeResolutionError(text)) => PathError::TargetRepo(TargetRepoResolutionError(text)),
        other => other,
    })
}

/// `_pm_home_worktree_wrong_repo` — 홈 뿌리가 다른 PM 홈의 작업 폴더면 그 PM 홈, 아니면 None.
pub fn pm_home_worktree_wrong_repo(home: &Home) -> Result<Option<PathBuf>, PathError> {
    let pm_home = owning_pm_home(&home.root)?;
    Ok(if pm_home == resolve_lenient(&home.root)? { None } else { Some(pm_home) })
}

/// `_has_area_registry`.
pub fn has_area_registry(root: &Path) -> Result<bool, EngineError> {
    let areas = areas_file(&home_at(root, None, None)?)?;
    is_file(&areas).map_err(engine)
}

/// `_resolve_read_board` — (board 루트, 다른 소유 홈이면 그 홈).
pub fn resolve_read_board(home: &Home) -> Result<(PathBuf, Option<PathBuf>), PathError> {
    let data_home = owning_pm_home(&home.root)?;
    if data_home == resolve_lenient(&home.root)? {
        return Ok((board_root_at(&home.root)?, None));
    }
    Ok((board_root_at(&data_home)?, Some(data_home)))
}

/// `leases_lock` — 대여 기록 잠금 파일.
pub fn leases_lock(home: &Home) -> PathBuf {
    home.local_dir.join("worktree-leases.lock")
}

/// `tasks_dir` — task 서술 폴더들의 뿌리.
pub fn tasks_dir(home: &Home) -> PathBuf {
    home.local_dir.join("tasks")
}

/// `task_dir(home, name)` — 이름을 검사하지 않고 붙인다(Python 과 같다. 검사는 부르는 쪽).
pub fn task_dir(home: &Home, name: &str) -> PathBuf {
    tasks_dir(home).join(name)
}

/// `task_todo_file` — task 의 열린 할 일 문서.
pub fn task_todo_file(home: &Home, name: &str) -> PathBuf {
    task_dir(home, name).join("todo.json")
}

/// `work_dir` — 슬롯 작업 폴더의 뿌리.
pub fn work_dir(home: &Home) -> PathBuf {
    home.root.join("work")
}

/// `repos_dir` — 공용 bare 저장소 폴더.
pub fn repos_dir(home: &Home) -> PathBuf {
    home.root.join(BARE_REPOS_DIR_NAME)
}

/// `bare_repo_path(home, repo)` — `.repos/<repo>.git`.
pub fn bare_repo_path(home: &Home, repo: &str) -> PathBuf {
    repos_dir(home).join(format!("{repo}.{GIT_SUFFIX}"))
}

/// 보호 훅 폴더의 부모(`repo_hooks_dir`) — `<홈 .local>/repo-hooks`. 저장소마다 `<이름>/` 아래 훅 파일 둘과 우회 기록을 둔다.
pub fn repo_hooks_dir(home: &Home) -> PathBuf {
    home.local_dir.join(REPO_HOOKS_DIR_NAME)
}

/// git 이 준 경로 글을 OS 경로로(Python `Path(글)`). Unix 는 바이트 그대로다(`\` 는 파일 이름 글자). Windows 는 Python 처럼 `/` 를
/// `\` 로 바꾼 뒤 마디로 읽어 다시 잇는다: 겹친 구분자와 끝 구분자를 버리고, `.` 마디는 앞이든 가운데든 버리고(Python 과 같다.
/// `Path::components` 는 맨 앞 `.` 을 남기므로 따로 뺀다), `..` 은 남기고, 드라이브·UNC 앞붙임은 그대로 두며, 빈 결과는 `.` 이다.
pub fn path_from_text(text: &str) -> PathBuf {
    if !cfg!(windows) {
        return PathBuf::from(text);
    }
    let unified = text.replace('/', "\\");
    let path: PathBuf = Path::new(&unified).components().filter(|part| !matches!(part, std::path::Component::CurDir)).collect();
    if path.as_os_str().is_empty() {
        PathBuf::from(CURRENT_DIR_TEXT)
    } else {
        path
    }
}

/// sh 가 읽는 경로 글 — UTF-8 이어야 하고(아니면 엔진 오류) Windows 는 구분자를 `/` 로 쓴다(Git for Windows 의 sh).
pub fn sh_path_text(path: &Path) -> Result<String, EngineError> {
    let Some(text) = path.to_str() else {
        return Err(EngineError::new("UTF-8 오류", format!("훅 파일에 적을 경로가 UTF-8 이 아니다: {}", display(path))));
    };
    Ok(if cfg!(windows) { text.replace('\\', "/") } else { text.to_string() })
}

/// `_slot_from_worktree_path(home, path)` — 작업 폴더 경로 → 슬롯 식별자 `work/<이름>`(`work/` 바로 아래 한 마디만). 두 경로를
/// `resolve_lenient` 로 풀어 맞댄다(없음·중간이 폴더 아님만 걸어 올라가고 그 밖의 OS 오류는 엔진 오류, F11). `work/` 밖이거나
/// 여러 마디면 None(K13). git 이 상대 경로를 내는 일은 없지만, 상대 경로는 현재 폴더를 읽지 않고 슬롯 아님(None)으로 본다.
pub fn slot_from_worktree_path(home: &Home, path: &str) -> Result<Option<String>, EngineError> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Ok(None);
    }
    let resolved = resolve_lenient(path)?;
    let work = resolve_lenient(&work_dir(home))?;
    let Ok(relative) = resolved.strip_prefix(&work) else { return Ok(None) };
    let mut parts = relative.components();
    match (parts.next(), parts.next()) {
        (Some(std::path::Component::Normal(name)), None) => Ok(Some(format!("work/{}", name.to_string_lossy()))),
        _ => Ok(None),
    }
}

/// 검사 훅이 남기는 등록 기록 — `.local/session-claims/<task>@<세션 이름>.json`.
pub fn session_claim_file(home: &Home, task: &str, name: &str) -> PathBuf {
    home.local_dir.join("session-claims").join(format!("{task}@{name}.json"))
}

/// 편지함 — `.local/mail.jsonl`.
pub fn mail_file(home: &Home) -> PathBuf {
    home.local_dir.join("mail.jsonl")
}

/// 세션마다의 파일 폴더 — `.local/sessions`.
pub fn sessions_dir(home: &Home) -> PathBuf {
    home.local_dir.join("sessions")
}

/// 맡기기를 한 번에 하나만 돌리는 잠금 — `.local/sessions/assign.lock`. 대여 기록의 잠금보다 먼저만 잡는다.
pub fn assign_lock_file(home: &Home) -> PathBuf {
    sessions_dir(home).join("assign.lock")
}

/// 등록 번호로 이름 붙인 세션 파일 — `.local/sessions/<등록 번호>.<꼬리>`.
pub fn session_file(home: &Home, id: u64, tail: &str) -> PathBuf {
    sessions_dir(home).join(format!("{id}.{tail}"))
}

/// 하네스 세션의 마지막 움직임 — `.local/sessions/<안전한 세션 번호>.seen`.
pub fn session_seen_file(home: &Home, session: &str) -> PathBuf {
    sessions_dir(home).join(format!("{}.seen", pm_core::ctx_recovery::safe_session_id(session)))
}

/// 상태줄이 적는 대화의 찬 정도 — `.local/sessions/<안전한 세션 번호>.fill`.
pub fn session_fill_file(home: &Home, session: &str) -> PathBuf {
    sessions_dir(home).join(format!("{}.fill", pm_core::ctx_recovery::safe_session_id(session)))
}

/// 담아 둔 글 — `.local/sessions/<안전한 세션 번호>.notes`.
pub fn session_notes_file(home: &Home, session: &str) -> PathBuf {
    sessions_dir(home).join(format!("{}.notes", pm_core::ctx_recovery::safe_session_id(session)))
}

/// `pm` 이 띄우는 agy 에 주는 설정 — `.local/agy-settings.json`. 홈에 하나다.
pub fn agy_settings_file(home: &Home) -> PathBuf {
    home.local_dir.join("agy-settings.json")
}

/// 슬롯의 커밋 잠금 — `.local/slot-locks/<슬롯 끝 이름>.lock`. 쥔 세션의 번호는 옆의 `.by` 에 있다.
pub fn slot_lock_file(home: &Home, slot: &str) -> PathBuf {
    let name = slot.rsplit('/').next().unwrap_or(slot);
    home.local_dir.join("slot-locks").join(format!("{name}.lock"))
}

/// 그 슬롯의 일과 이름 바꾸기의 차례를 정하는 잠금. 슬롯이 없는 일은 `none` 이다.
pub fn names_lock_file(home: &Home, slot: Option<&str>) -> PathBuf {
    slot_lock_file(home, slot.unwrap_or("none")).with_extension("names.lock")
}

/// 이 슬롯에서 리뷰 앞의 전체 시험을 돌리는 떼어 낸 프로세스가 쥐는 잠금.
pub fn tests_lock_file(home: &Home, slot: &str) -> PathBuf {
    slot_lock_file(home, slot).with_extension("tests.lock")
}

/// 그 시험의 출력.
pub fn tests_log_file(home: &Home, slot: &str) -> PathBuf {
    slot_lock_file(home, slot).with_extension("tests.log")
}

/// CI 를 기다리는 명령의 출력. `.local/ci/<저장소>-<커밋 7자>-<브랜치나 태그 이름의 sha256 앞 8자>.log`. 같은 커밋의 브랜치와 태그가 한 파일에 쓰지
/// 않는다.
pub fn ci_log_file(home: &Home, repo: &str, commit: &str, branch: &str) -> PathBuf {
    let short: String = commit.chars().take(7).collect();
    let name = &pm_core::sha256::sha256_hex(branch.as_bytes())[..8];
    home.local_dir.join("ci").join(format!("{repo}-{short}-{name}.log"))
}

/// 그 CI 를 지켜보는 프로세스가 쥐는 잠금.
pub fn ci_lock_file(home: &Home, repo: &str, commit: &str, branch: &str) -> PathBuf {
    ci_log_file(home, repo, commit, branch).with_extension("lock")
}

/// 저장소의 릴리즈 명령을 부르는 사본.
pub fn release_copy_dir(home: &Home, repo: &str) -> PathBuf {
    test_copies_dir(home).join(format!("release-{repo}"))
}

/// 슬롯마다의 시험 사본을 두는 폴더 — `.local/test-copies`.
pub fn test_copies_dir(home: &Home) -> PathBuf {
    home.local_dir.join("test-copies")
}

/// 티켓 하나의 일을 하는 동안 임시 파일을 두는 폴더. 맡길 때 만들고 종결이 지운다.
pub fn ticket_tmp_dir(home: &Home, ticket: &str) -> PathBuf {
    home.local_dir.join("tmp").join(ticket)
}

/// 슬롯에서 커밋을 만드는 동안 쓰는 임시 폴더 — `.local/tmp/commit-<슬롯 끝 이름>`. 슬롯 잠금 안에서만 쓴다.
pub fn commit_scratch_dir(home: &Home, slot: &str) -> PathBuf {
    let name = slot.rsplit('/').next().unwrap_or(slot);
    home.local_dir.join("tmp").join(format!("commit-{name}"))
}

/// `_resolve_log_file` — PM 운영 log(`wiki/log/current.md`). 슬롯 안 엔진 사본의 공유 log 갈래는 옮기지 않았다(설계 C2, D17).
pub fn log_file(home: &Home) -> PathBuf {
    wiki_dir(home).join("log").join("current.md")
}

// ── 슬롯 값 (R3-04, Python `infra/worktree_paths.py` 의 슬롯 값 판정) ──────────

/// `_SLOT_VALUE_ALT_SEPARATOR` — OS 마다 해석이 갈리는 백슬래시 구분자.
const SLOT_VALUE_ALT_SEPARATOR: char = '\\';
/// `_SLOT_HOME_VALUE` — PM 홈 자신을 가리키는 슬롯 값.
pub const SLOT_HOME_VALUE: &str = ".";
/// 슬롯 자리의 첫 마디.
const WORK_SEGMENT: &str = "work";
/// 슬롯 자리의 마디 수(`work/<이름>`).
const SLOT_SEGMENTS: usize = 2;

/// `_is_pool_worktree_slot(home, slot)` — 슬롯 값의 실제 경로가 `work/` 바로 아래 한 마디인가. 경로 해석의 OS 오류는 엔진
/// 오류다(Python 은 거짓, 설계 G26).
pub fn is_pool_worktree_slot(home: &Home, slot: &str) -> Result<bool, EngineError> {
    let resolved = resolve_lenient(&home.root.join(slot))?;
    let work = resolve_lenient(&work_dir(home))?;
    Ok(resolved.strip_prefix(&work).is_ok_and(|relative| relative.components().count() == 1))
}

/// `normalize_slot` 의 실패 — 값 거절(Python `SlotResolutionError`)과 경로 해석의 OS 오류.
#[derive(Debug)]
pub enum SlotValueError {
    Refused(SlotResolutionError),
    Engine(EngineError),
}

impl From<EngineError> for SlotValueError {
    fn from(error: EngineError) -> Self {
        SlotValueError::Engine(error)
    }
}

fn slot_refused(text: String) -> SlotValueError {
    SlotValueError::Refused(SlotResolutionError(text))
}

/// `_normalize_slot(home, slot_arg)` — `--slot` 값을 PM 홈 상대 슬롯 값으로(접두 없는 이름은 `work/` 를 붙인다). 구문(빈 값,
/// 백슬래시, 절대 경로, 마디 안전), 자리(`.` 또는 `work/` 바로 아래 한 마디), 해석(실제 경로가 홈 안)을 확인한다.
pub fn normalize_slot(home: &Home, text: &str) -> Result<String, SlotValueError> {
    let quoted = py_repr_str(text);
    let value = py_strip(text);
    if value.is_empty() {
        return Err(slot_refused(
            "슬롯 값 형식 오류 — 빈값. PM 홈 안의 슬롯 경로(`work/<repo>_<N>` 또는 접두 생략 `<repo>_<N>`)를 지정하라(슬롯 경계 보호)."
                .to_string(),
        ));
    }
    if value.contains(SLOT_VALUE_ALT_SEPARATOR) || value.starts_with(SLOT_ID_SEPARATOR) {
        return Err(slot_refused(format!(
            "슬롯 값 {quoted} 형식 오류 — 절대경로·백슬래시 구분자는 PM 홈 상대 슬롯 경로가 아니다(경로구분자·절대경로 거부·슬롯 경계 보호)."
        )));
    }
    let slot =
        if value.contains(SLOT_ID_SEPARATOR) || value == SLOT_HOME_VALUE { value.to_string() } else { format!("{WORK_SEGMENT}/{value}") };
    let parts: Vec<&str> = slot.split(SLOT_ID_SEPARATOR).filter(|part| !part.is_empty() && *part != SLOT_HOME_VALUE).collect();
    for part in &parts {
        if let Some(reason) = path_component_rejection(part) {
            return Err(slot_refused(format!(
                "슬롯 값 {quoted} 형식 오류 — 마디 {reason}(POSIX·Windows 공통 안전 마디만·슬롯 경계 보호)."
            )));
        }
    }
    let normalized = if parts.is_empty() { SLOT_HOME_VALUE.to_string() } else { parts.join("/") };
    if normalized != SLOT_HOME_VALUE && (parts.len() != SLOT_SEGMENTS || parts[0] != WORK_SEGMENT) {
        return Err(slot_refused(format!(
            "슬롯 값 {quoted} 형식 오류 — 슬롯 자리는 PM 홈 자신(`.`) 또는 `work/` 직계 하위 한 마디다(`work/` 단독·슬롯 하위 경로 거부·슬롯 경계 보호)."
        )));
    }
    let resolved_home = resolve_lenient(&home.root)?;
    let resolved = resolve_lenient(&slot_folder(&home.root, &normalized))?;
    if resolved != resolved_home && !resolved.starts_with(&resolved_home) {
        return Err(slot_refused(format!(
            "슬롯 값 {quoted} 형식 오류 — 해소 경로 {} 가 PM 홈({}) 밖이다(symlink 탈출 거부·슬롯 경계 보호).",
            display(&resolved),
            display(&resolved_home)
        )));
    }
    Ok(normalized)
}

/// `_slot_from_cwd(home)` — `cwd` 가 `work/<이름>[/…]` 안이면 `work/<이름>`, 밖이면 None. 경로 해석의 OS 오류는 엔진 오류다
/// (Python 은 None, 설계 G25).
pub fn slot_from_cwd(home: &Home, cwd: &Path) -> Result<Option<String>, EngineError> {
    let resolved = resolve_lenient(cwd)?;
    let work = resolve_lenient(&work_dir(home))?;
    let Ok(relative) = resolved.strip_prefix(&work) else { return Ok(None) };
    Ok(relative.components().next().map(|first| format!("{WORK_SEGMENT}/{}", first.as_os_str().to_string_lossy())))
}

// ── 저장소 뿌리 (R4-03, Python `pm_paths._path_repo_root`·`repo_root_from_cwd`·`_repo_root_for_cwd`) ────────

/// `git rev-parse --show-toplevel` 이 저장소 밖·`.git` 안에서 끝나는 종료 코드.
const TOPLEVEL_NOT_A_WORK_TREE: i32 = 128;

/// 상대 경로는 현재 폴더 기준으로 붙이고 링크를 푼다(Python `Path.resolve()`).
pub(crate) fn resolve_from_process(path: &Path) -> Result<PathBuf, EngineError> {
    let absolute = std::path::absolute(path).map_err(|error| engine(FsError::io(error, path)))?;
    resolve_lenient(&absolute)
}

/// `_path_repo_root(path)` — 있는 경로(파일이면 부모)에서 가장 가까운 git 작업 트리 뿌리. 저장소 밖·`.git` 안(128)과 빈 출력은
/// None 이다. git 없음과 그 밖의 종료 코드는 엔진 오류다(Python 은 None, D7).
pub fn path_repo_root(runner: &dyn crate::git::GitRunner, path: &Path) -> Result<Option<PathBuf>, EngineError> {
    let start = if is_dir(path)? { path.to_path_buf() } else { path.parent().map_or_else(PathBuf::new, Path::to_path_buf) };
    let args = ["rev-parse", "--show-toplevel"];
    let output = runner.run(&start, &args, &[], None)?;
    match output.code {
        0 => {
            let top = py_strip(&output.stdout);
            if top.is_empty() { Ok(None) } else { Ok(Some(resolve_from_process(Path::new(top))?)) }
        }
        TOPLEVEL_NOT_A_WORK_TREE => Ok(None),
        _ => Err(crate::git::called_process_error(&start, &args, &output)),
    }
}

/// `repo_root_from_cwd(cwd)` — 호출 폴더에서 가장 가까운 제품 저장소 뿌리(`.project_manager` 를 요구하지 않는다). 없으면 None.
pub fn repo_root_from_cwd(runner: &dyn crate::git::GitRunner, cwd: Option<&Path>) -> Result<Option<PathBuf>, EngineError> {
    match cwd {
        None => Ok(None),
        Some(cwd) => path_repo_root(runner, &resolve_from_process(cwd)?),
    }
}

/// `_repo_root_for_cwd(cwd)` — 명시 `--cwd` 를 제품 git 뿌리로(저장소 밖이면 그 폴더 자신). 상대 경로는 `DelegateError` 다.
pub fn repo_root_for_cwd(
    runner: &dyn crate::git::GitRunner,
    cwd: &Path,
) -> Result<Result<PathBuf, pm_core::delegate_errors::DelegateError>, EngineError> {
    if !cwd.is_absolute() {
        return Ok(Err(pm_core::delegate_errors::DelegateError::new("--cwd 는 절대경로여야 합니다")));
    }
    let resolved = resolve_lenient(cwd)?;
    let root = repo_root_from_cwd(runner, Some(&resolved))?.unwrap_or(resolved);
    Ok(Ok(resolve_lenient(&root)?))
}

// ── 실 board 소유 (R4-03 이 넘긴 `pm_paths._owns_real_board`) ────────────────

/// 실 티켓 파일 이름 꼴(`T-*.md`)의 앞과 끝.
const REAL_TICKET_PREFIX: &str = "T-";
const REAL_TICKET_SUFFIX: &str = ".md";

/// `_owns_real_board(pm_dir)` — `.project_manager` 폴더(`pm_dir`)의 `board/tickets`·`wiki/tickets` 상태 폴더 가운데 `T-*.md` 항목이
/// 하나라도 있는가. 빈 뼈대(상태 폴더만, README·`_template` 만)는 거짓이다. `wiki/tickets` 는 board 저장소를 따로 두지 않은 홈의 기본
/// 배치다(R9-03 PM-1). 폴더를 읽지 못한 실패는 엔진 오류다.
pub fn owns_real_board(pm_dir: &Path) -> Result<bool, EngineError> {
    for base in [pm_dir.join(BOARD_DIR_NAME).join(TICKETS_DIR_NAME), pm_dir.join(WIKI_DIR_NAME).join(TICKETS_DIR_NAME)] {
        if !is_dir(&base).map_err(engine)? {
            continue;
        }
        for status in pm_core::ticket_rules::STATUS_DIRS {
            let status_dir = base.join(status);
            if !is_dir(&status_dir).map_err(engine)? {
                continue;
            }
            let names = crate::fs::listed_names(&status_dir).map_err(engine)?;
            if names.iter().any(|name| name.starts_with(REAL_TICKET_PREFIX) && name.ends_with(REAL_TICKET_SUFFIX)) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;
    #[cfg(unix)]
    use pm_pycompat::pyfmt::py_repr_str;
    use std::fs;
    use std::process::Command;

    #[test]
    fn typed_path_shows_os_separators() {
        let expected = if cfg!(windows) { "dir\\sub\\file.md" } else { "dir/sub/file.md" };
        assert_eq!(display_typed(Path::new("dir/sub/file.md")), expected);
    }

    /// 시험 임시 폴더 — Windows `canonicalize` 의 `\\?\` 접두를 뗀 사람 표기(git 은 그 접두를 읽지 못한다).
    fn plain(dir: &TempDir) -> PathBuf {
        let text = display(dir.path());
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
    }

    /// git 이 준 경로 글 → OS 경로(Python `Path(글)`). Unix 는 입력 바이트 그대로(`\` 포함), Windows 는 `/` 가 `\` 가 되고 겹친·끝
    /// 구분자와 `.` 마디가 빠지며 빈 글은 `.` 이다.
    #[test]
    fn path_from_text_follows_python_path() {
        let cases: [(&str, &str); 7] = [
            (".git/hooks", r".git\hooks"),
            ("D:/r/.git//hooks/", r"D:\r\.git\hooks"),
            ("//server/share/x", r"\\server\share\x"),
            ("./a/./b/..", r"a\b\.."),
            ("C:x/y", r"C:x\y"),
            (r"a\b", r"a\b"),
            ("", "."),
        ];
        for (text, windows) in cases {
            let expected = if cfg!(windows) { windows } else { text };
            assert_eq!(display(&path_from_text(text)), expected, "{text:?}");
        }
    }

    /// 격리한 실제 git — 사용자·시스템 설정을 읽지 않고, 시험 폴더 위로 저장소를 찾지 않고, 물려받은 `GIT_` 접두
    /// 변수(`GIT_DIR` 등)를 지운다.
    fn git(cwd: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        let output = command
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(cwd)
            .env("HOME", cwd.join("no-gitconfig"))
            .env_remove("XDG_CONFIG_HOME")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp"))
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    /// 커밋 하나가 있는 저장소. `pm` 이면 `.project_manager` 를 둔다.
    fn repository(path: &Path, pm: bool) -> PathBuf {
        fs::create_dir_all(path).unwrap();
        git(path, &["init", "-q"]);
        git(path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        if pm {
            fs::create_dir_all(path.join(PM_DIR_NAME)).unwrap();
            fs::write(path.join(PM_DIR_NAME).join("install.json"), "{}").unwrap();
        }
        fs::write(path.join("README"), "x").unwrap();
        git(path, &["add", "-A"]);
        git(path, &["commit", "-qm", "init"]);
        path.to_path_buf()
    }

    /// `<home>/.repos/code.git` bare 공용 저장소(main 커밋 하나).
    fn bare_repository(home: &Path, scratch: &Path) -> PathBuf {
        let source = repository(&scratch.join("source"), false);
        let bare = home.join(BARE_REPOS_DIR_NAME).join("code.git");
        fs::create_dir_all(bare.parent().unwrap()).unwrap();
        git(scratch, &["clone", "-q", "--bare", &display(&source), &display(&bare)]);
        bare
    }

    fn rejection(result: Result<PathBuf, PathError>) -> String {
        match result {
            Err(PathError::PmHome(PmHomeResolutionError(text))) => text,
            other => panic!("PmHomeResolutionError 가 아니다: {other:?}"),
        }
    }

    #[cfg(unix)]
    fn engine_error(result: Result<PathBuf, PathError>) -> EngineError {
        match result {
            Err(PathError::Engine(error)) => error,
            other => panic!("엔진 오류가 아니다: {other:?}"),
        }
    }

    // ── test_board_root.py ───────────────────────────────────────────────

    fn make_board_dir(root: &Path) {
        for status in ["open", "claimed", "blocked", "done"] {
            fs::create_dir_all(root.join(".project_manager/board/tickets").join(status)).unwrap();
        }
    }

    #[test]
    fn board_root_legacy_layout_resolves_under_wiki() {
        let d = TempDir::new();
        let home = home_at(d.path(), None, None).unwrap();
        let pm = d.path().join(".project_manager");
        assert_eq!(home.board_root, pm.join("wiki"));
        assert_eq!(tickets_dir(&home), pm.join("wiki").join("tickets"));
        assert_eq!(template_file(&home), pm.join("wiki").join("tickets").join("_template.md"));
        assert_eq!(areas_file(&home).unwrap(), pm.join("areas.md"));
    }

    #[test]
    fn board_root_board_dir_layout_resolves_under_board() {
        let d = TempDir::new();
        make_board_dir(d.path());
        let home = home_at(d.path(), None, None).unwrap();
        let board = d.path().join(".project_manager").join("board");
        assert_eq!(home.board_root, board);
        assert_eq!(tickets_dir(&home), board.join("tickets"));
        assert_eq!(template_file(&home), board.join("tickets").join("_template.md"));
        assert_eq!(areas_file(&home).unwrap(), board.join("areas.md"));
    }

    #[test]
    fn board_root_board_dir_without_tickets_stays_legacy() {
        let d = TempDir::new();
        fs::create_dir_all(d.path().join(".project_manager").join("board")).unwrap();
        let home = home_at(d.path(), None, None).unwrap();
        assert_eq!(home.board_root, d.path().join(".project_manager").join("wiki"));
        assert_eq!(areas_file(&home).unwrap(), d.path().join(".project_manager").join("areas.md"));
    }

    #[test]
    fn board_root_follows_directory_created_between_calls() {
        let d = TempDir::new();
        assert_eq!(home_at(d.path(), None, None).unwrap().board_root.file_name().unwrap(), "wiki");
        make_board_dir(d.path());
        assert_eq!(home_at(d.path(), None, None).unwrap().board_root.file_name().unwrap(), "board");
    }

    /// Python `str(root / "work/R_1")` 은 Windows 에서도 `root\work\R_1` 이다. Linux 에서는 두 글이 같아 통과하고, Windows 에서
    /// 한 번에 붙이면(`root\work/R_1`) 실패한다. 뿌리는 `canonicalize` 하지 않은 꼴이다(Windows 의 `\\?\` 꼴 뿌리는 `join` 이
    /// 구분자를 스스로 고쳐 차이가 보이지 않는다).
    #[test]
    fn slot_path_uses_os_separator_per_segment() {
        let root = PathBuf::from("pm-home");
        let home = Home {
            root: root.clone(),
            board_root: root.join("b"),
            local_dir: root.join(".local"),
            local_conf: root.join("local.conf"),
        };
        assert_eq!(display(&slot_path(&home, "work/R_1")), display(&home.root.join("work").join("R_1")));
        assert_eq!(display(&slot_folder(&root, "work/R_1")), display(&root.join("work").join("R_1")));
    }

    #[test]
    fn wiki_side_paths_follow_pm_home() {
        let d = TempDir::new();
        let root = d.path().join("slot");
        let other = d.path().join("pm-home");
        let home = home_at(&root, Some(&other), None).unwrap();
        let pm = other.join(".project_manager");
        let wiki = pm.join("wiki");
        assert_eq!(wiki_dir(&home), wiki);
        assert_eq!(decisions_dir(&home), wiki.join("decisions"));
        assert_eq!(specs_dir(&home), wiki.join("specs"));
        assert_eq!(ideas_dir(&home), wiki.join("ideas"));
        assert_eq!(status_file(&home), wiki.join("status.md"));
        assert_eq!(architecture_file(&home), wiki.join("architecture.md"));
        assert_eq!(domain_dir(&home), wiki.join("domain"));
        assert_eq!(hooks_dir(&home), pm.join("hooks"));
        assert_eq!(display(&slot_path(&home, "work/code_1")), display(&root.join("work").join("code_1")));
        // board 는 root 쪽에 남는다.
        assert_eq!(home.board_root, root.join(".project_manager").join("wiki"));
    }

    // ── 경로 해석 ────────────────────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn resolve_follows_python_realpath() {
        let d = TempDir::new();
        let w = d.path();
        fs::create_dir_all(w.join("exists/sub")).unwrap();
        fs::write(w.join("exists/file.txt"), "x").unwrap();
        std::os::unix::fs::symlink(w.join("exists"), w.join("link")).unwrap();
        std::os::unix::fs::symlink(w.join("gone"), w.join("dangling")).unwrap();
        // 기대값은 CPython 3.12 `Path(입력).resolve()` (설계 실측 9 의 Linux 사례에서 고리 둘을 뺀 17).
        let cases: [(&str, &str); 15] = [
            ("exists", "exists"),
            ("exists/", "exists"),
            ("exists/nope/x", "exists/nope/x"),
            ("nope/../exists", "exists"),
            ("exists/../exists/sub", "exists/sub"),
            ("exists/sub/../../exists/file.txt", "exists/file.txt"),
            ("exists/nope/../../exists", "exists"),
            ("exists/file.txt/under-a-file", "exists/file.txt/under-a-file"),
            ("exists/./sub", "exists/sub"),
            ("link", "exists"),
            ("link/sub", "exists/sub"),
            ("link/../exists", "exists"),
            ("link/nope/../sub", "exists/sub"),
            ("dangling", "gone"),
            ("dangling/x", "gone/x"),
        ];
        for (input, want) in cases {
            let input = PathBuf::from(format!("{}/{input}", display(w)));
            assert_eq!(resolve_lenient(&input).unwrap(), w.join(want), "{}", display(&input));
        }
        assert_eq!(resolve_lenient(Path::new("/")).unwrap(), PathBuf::from("/"));
        assert_eq!(resolve_lenient(Path::new("//")).unwrap(), PathBuf::from("/"));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_symlink_loop_is_runtime_error() {
        let d = TempDir::new();
        let w = d.path();
        std::os::unix::fs::symlink(w.join("loop2"), w.join("loop1")).unwrap();
        std::os::unix::fs::symlink(w.join("loop1"), w.join("loop2")).unwrap();
        for tail in ["loop1", "loop1/x"] {
            let error = resolve_lenient(&w.join(tail)).unwrap_err();
            assert_eq!(error.kind, "실행 오류");
            assert_eq!(error.detail, format!("Symlink loop from {}", py_repr_str(&display(&w.join(tail)))));
        }
    }

    #[cfg(windows)]
    #[test]
    fn resolve_windows_forms() {
        let d = TempDir::new();
        let w = plain(&d);
        fs::create_dir_all(w.join("exists").join("sub")).unwrap();
        let text = display(&w);
        let (drive, rest) = text.split_at(2);
        let want = |tail: &str| PathBuf::from(format!("{text}\\{tail}"));
        let cases: [(String, PathBuf); 8] = [
            (format!("{}{rest}\\exists", drive.to_lowercase()), want("exists")),
            (format!("{}/exists/sub", text.replace('\\', "/")), want("exists\\sub")),
            (format!("{text}\\exists."), want("exists")),
            (format!("{text}\\exists "), want("exists")),
            (format!("{text}\\exists\\sub."), want("exists\\sub")),
            (format!("{text}\\exists\\nope\\x"), want("exists\\nope\\x")),
            (format!("{text}\\nope\\..\\exists"), want("exists")),
            (format!("{text}\\exists\\sub\\..\\.\\sub"), want("exists\\sub")),
        ];
        for (input, expected) in cases {
            assert_eq!(resolve_lenient(Path::new(&input)).unwrap(), expected, "{input}");
        }
        assert_eq!(resolve_lenient(Path::new(&format!("{drive}\\"))).unwrap(), PathBuf::from(format!("{}\\", drive.to_uppercase())));
    }

    /// 접두를 떼면 Windows 가 다른 이름으로 읽는 파일은 접두를 남긴다(링크로 들어온 경우).
    #[cfg(windows)]
    #[test]
    fn a_name_windows_would_change_keeps_its_prefix() {
        let d = TempDir::new();
        let w = plain(&d);
        let odd = PathBuf::from(format!(r"\\?\{}\odd.", display(&w)));
        fs::create_dir_all(odd.join("inner")).unwrap();
        fs::create_dir_all(w.join("plain")).unwrap();
        std::os::windows::fs::symlink_dir(&odd, w.join("link")).unwrap();
        assert_eq!(resolve_lenient(&w.join("link")).unwrap(), odd);
        assert_eq!(resolve_lenient(&w.join("link").join("inner")).unwrap(), odd.join("inner"));
        assert_eq!(resolve_lenient(&w.join("plain")).unwrap(), w.join("plain"));
        fs::remove_dir_all(&odd).unwrap();
    }

    /// 다른 스레드가 바꿔 끼우는 파일도 언제나 그 이름으로 풀린다.
    #[cfg(windows)]
    #[test]
    fn a_file_being_replaced_resolves_to_its_own_name() {
        let d = TempDir::new();
        let file = plain(&d).join("list.json");
        fs::write(&file, b"0").unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        let answers: Vec<String> = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    crate::fs::write_atomic_shared(&file, b"1").unwrap();
                }
            });
            let answers = (0..2_000).map(|_| resolve_lenient(&file).map_or_else(|error| error.detail, |found| display(&found))).collect();
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            answers
        });
        let own = display(&file);
        let others: Vec<&String> = answers.iter().filter(|answer| **answer != own).collect();
        assert!(others.is_empty(), "{} {:?}", others.len(), others.first());
    }

    #[cfg(windows)]
    #[test]
    fn resolve_keeps_verbatim_prefix_only_when_given() {
        let d = TempDir::new();
        let w = plain(&d);
        fs::create_dir_all(w.join("exists")).unwrap();
        let text = display(&w);
        assert!(!display(&resolve_lenient(&w.join("exists")).unwrap()).starts_with(r"\\?\"));
        assert!(!display(&resolve_lenient(&w.join("nope")).unwrap()).starts_with(r"\\?\"));
        assert_eq!(
            resolve_lenient(Path::new(&format!(r"\\?\{text}\exists"))).unwrap(),
            PathBuf::from(format!(r"\\?\{text}\exists"))
        );
        assert_eq!(
            resolve_lenient(Path::new(&format!(r"\\?\{text}\exists\nope"))).unwrap(),
            PathBuf::from(format!(r"\\?\{text}\exists\nope"))
        );
        // 접두가 있어도 `..` 을 먼저 정리한다(Python 3.12 ntpath.realpath).
        assert_eq!(
            resolve_lenient(Path::new(&format!(r"\\?\{text}\exists\..\exists"))).unwrap(),
            PathBuf::from(format!(r"\\?\{text}\exists"))
        );
        assert_eq!(
            resolve_lenient(Path::new(&format!(r"\\?\{text}\nope\..\exists"))).unwrap(),
            PathBuf::from(format!(r"\\?\{text}\exists"))
        );
    }

    // ── 소유 PM 홈 ───────────────────────────────────────────────────────

    #[test]
    fn owning_home_plain_repository_is_itself() {
        let d = TempDir::new();
        let w = plain(&d);
        let home = repository(&w.join("H"), true);
        assert_eq!(owning_pm_home(&home).unwrap(), home);
        let other = w.join("plain");
        fs::create_dir_all(&other).unwrap();
        assert_eq!(owning_pm_home(&other).unwrap(), other);
        assert_eq!(owning_pm_home(&w.join("missing")).unwrap(), w.join("missing"));
        let (board, data_home) = resolve_read_board(&home_at(&home, None, None).unwrap()).unwrap();
        assert_eq!((board, data_home), (home.join(".project_manager").join("wiki"), None));
    }

    #[test]
    fn owning_home_linked_worktree_is_main_checkout() {
        let d = TempDir::new();
        let w = plain(&d);
        let home = repository(&w.join("H"), true);
        let linked = w.join("W3");
        git(&home, &["worktree", "add", "-q", "--detach", &display(&linked)]);
        assert_eq!(owning_pm_home(&linked).unwrap(), home);
        let (board, data_home) = resolve_read_board(&home_at(&linked, None, None).unwrap()).unwrap();
        assert_eq!((board, data_home), (home.join(".project_manager").join("wiki"), Some(home.clone())));
        // 상대 gitdir, CRLF 포인터.
        let admin = home.join(".git").join("worktrees").join("W3");
        fs::write(linked.join(".git"), "gitdir: ../H/.git/worktrees/W3\n").unwrap();
        assert_eq!(owning_pm_home(&linked).unwrap(), home);
        fs::write(linked.join(".git"), format!("gitdir: {}\r\n", display(&admin))).unwrap();
        assert_eq!(owning_pm_home(&linked).unwrap(), home);
        #[cfg(unix)]
        {
            let entry = w.join("via-link");
            std::os::unix::fs::symlink(&linked, &entry).unwrap();
            assert_eq!(owning_pm_home(&entry).unwrap(), home);
        }
    }

    #[test]
    fn owning_home_repos_slot_is_pm_home() {
        let d = TempDir::new();
        let w = plain(&d);
        let home = w.join("X");
        fs::create_dir_all(home.join(PM_DIR_NAME)).unwrap();
        let bare = bare_repository(&home, &w);
        let slot = home.join("work").join("code_1");
        git(&w, &["-C", &display(&bare), "worktree", "add", "-q", "--detach", &display(&slot), "main"]);
        assert_eq!(owning_pm_home(&slot).unwrap(), home);
        let outside = w.join("outside-slot");
        git(&w, &["-C", &display(&bare), "worktree", "add", "-q", "--detach", &display(&outside), "main"]);
        assert_eq!(owning_pm_home(&outside).unwrap(), home);
    }

    #[test]
    fn owning_home_rejections_keep_python_text() {
        let d = TempDir::new();
        let w = plain(&d);
        // `.repos` 밖 공용 저장소.
        let source = repository(&w.join("src-out"), false);
        let foreign = w.join("other.git");
        git(&w, &["clone", "-q", "--bare", &display(&source), &display(&foreign)]);
        let foreign_slot = w.join("foreign-slot");
        git(&w, &["-C", &display(&foreign), "worktree", "add", "-q", "--detach", &display(&foreign_slot), "main"]);
        assert_eq!(
            rejection(owning_pm_home(&foreign_slot)),
            format!("{}: 공용 Git 저장소 {} 구성에서 소유 PM 홈을 찾지 못했습니다.", display(&foreign_slot), display(&foreign))
        );
        // `.project_manager` 없는 홈.
        let homeless = w.join("Z");
        let bare = bare_repository(&homeless, &w.join("scratch-z"));
        let slot = homeless.join("work").join("code_1");
        git(&w, &["-C", &display(&bare), "worktree", "add", "-q", "--detach", &display(&slot), "main"]);
        assert_eq!(
            rejection(owning_pm_home(&slot)),
            format!(
                "{}: 공용 Git 저장소 {} 의 소유 PM 홈을 찾지 못했습니다 — {} 에 .project_manager 가 없습니다.",
                display(&slot),
                display(&bare),
                display(&homeless)
            )
        );
        // 포인터 내용 문제 — 모두 같은 글.
        let unreadable = |name: &str, bytes: &[u8]| {
            let place = w.join(name);
            fs::create_dir_all(&place).unwrap();
            fs::write(place.join(".git"), bytes).unwrap();
            assert_eq!(
                rejection(owning_pm_home(&place)),
                format!("{}: `.git` 포인터에서 공용 Git 저장소를 읽지 못했습니다.", display(&place)),
                "{name}"
            );
        };
        unreadable("not-pointer", b"not a pointer\n");
        unreadable("not-utf8", b"gitdir: \xff\n");
        unreadable("bom", "\u{feff}gitdir: /x\n".as_bytes());
        let empty_common = w.join("empty-common-admin");
        fs::create_dir_all(&empty_common).unwrap();
        fs::write(empty_common.join(COMMONDIR_NAME), "  \n").unwrap();
        unreadable("empty-common", format!("gitdir: {}\n", display(&empty_common)).as_bytes());
        unreadable("nul-byte", b"gitdir: /a\x00b\n");
    }

    /// `_pm_home_declaration` 의 PM 홈 — 자기 자신(`.git` 폴더·없음), 다른 홈의 슬롯, 지목하지 않는 선언(None), 포인터를 읽지
    /// 못함(오류, None 으로 바꾸지 않는다).
    #[test]
    fn pm_home_declaration_names_the_declared_home_or_none() {
        let d = TempDir::new();
        let w = plain(&d);
        let home = repository(&w.join("H"), true);
        assert_eq!(pm_home_declaration(&home).unwrap(), Some(home.clone()));
        assert_eq!(pm_home_declaration(&w.join("missing")).unwrap(), Some(w.join("missing")));
        let other = w.join("X");
        fs::create_dir_all(other.join(PM_DIR_NAME)).unwrap();
        let bare = bare_repository(&other, &w);
        let slot = other.join("work").join("code_1");
        git(&w, &["-C", &display(&bare), "worktree", "add", "-q", "--detach", &display(&slot), "main"]);
        assert_eq!(pm_home_declaration(&slot).unwrap(), Some(other.clone()));
        let source = repository(&w.join("src-out"), false);
        let foreign = w.join("other.git");
        git(&w, &["clone", "-q", "--bare", &display(&source), &display(&foreign)]);
        let foreign_slot = w.join("foreign-slot");
        git(&w, &["-C", &display(&foreign), "worktree", "add", "-q", "--detach", &display(&foreign_slot), "main"]);
        assert_eq!(pm_home_declaration(&foreign_slot).unwrap(), None);
        let broken = w.join("broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join(".git"), b"not a pointer\n").unwrap();
        let Err(PathError::PmHome(PmHomeResolutionError(text))) = pm_home_declaration(&broken) else { panic!("포인터 오류가 아니다") };
        assert_eq!(text, format!("{}: `.git` 포인터에서 공용 Git 저장소를 읽지 못했습니다.", display(&broken)));
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn owning_home_unreadable_pointer_is_engine_error() {
        let d = TempDir::new();
        let w = plain(&d);
        let home = repository(&w.join("H"), true);
        let linked = w.join("W");
        git(&home, &["worktree", "add", "-q", "--detach", &display(&linked)]);
        let pointer = linked.join(".git");
        set_mode(&pointer, 0o000);
        let error = engine_error(owning_pm_home(&linked));
        set_mode(&pointer, 0o644);
        assert_eq!((error.kind.as_str(), error.detail.clone()), (
            "OS 오류",
            format!("Permission denied (os error 13): {}", py_repr_str(&display(&pointer)))
        ));
        let commondir = home.join(".git").join("worktrees").join("W").join(COMMONDIR_NAME);
        set_mode(&commondir, 0o000);
        let error = engine_error(owning_pm_home(&linked));
        set_mode(&commondir, 0o644);
        assert_eq!(error.kind, "OS 오류");
        assert_eq!(error.detail, format!("Permission denied (os error 13): {}", py_repr_str(&display(&commondir))));
        assert_eq!(owning_pm_home(&linked).unwrap(), home, "권한을 되돌리면 다시 풀린다");
    }

    #[cfg(unix)]
    #[test]
    fn existence_check_fails_on_unreadable_folder() {
        let d = TempDir::new();
        let pm = d.path().join(".project_manager");
        make_board_dir(d.path());
        set_mode(&pm, 0o000);
        let result = board_root_at(d.path());
        let areas = home_at(d.path(), None, Some(&pm.join("board"))).map(|home| areas_file(&home));
        set_mode(&pm, 0o755);
        let error = result.unwrap_err();
        assert_eq!(error.kind, "OS 오류", "wiki 로 내려앉지 않는다");
        assert_eq!(
            error.detail,
            format!("Permission denied (os error 13): {}", py_repr_str(&display(&pm.join("board").join("tickets"))))
        );
        assert_eq!(areas.unwrap().unwrap_err().kind, "OS 오류");
    }

    #[test]
    fn pm_home_worktree_wrong_repo_flags_registered_slot() {
        let d = TempDir::new();
        let w = plain(&d);
        let home = repository(&w.join("H"), true);
        let linked = w.join("W");
        git(&home, &["worktree", "add", "-q", "--detach", &display(&linked)]);
        assert_eq!(pm_home_worktree_wrong_repo(&home_at(&linked, None, None).unwrap()).unwrap(), Some(home.clone()));
        assert_eq!(pm_home_worktree_wrong_repo(&home_at(&home, None, None).unwrap()).unwrap(), None);
        assert!(!has_area_registry(&home).unwrap());
        fs::write(home.join(".project_manager").join("areas.md"), "# areas\n").unwrap();
        assert!(has_area_registry(&home).unwrap());
    }

    #[test]
    fn resolve_pm_home_for_repo_wraps_resolution_error() {
        let d = TempDir::new();
        let w = plain(&d);
        let home = repository(&w.join("H"), true);
        let linked = w.join("W");
        git(&home, &["worktree", "add", "-q", "--detach", &display(&linked)]);
        assert_eq!(resolve_pm_home_for_repo(&linked).unwrap(), home);
        let broken = w.join("broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join(".git"), "not a pointer\n").unwrap();
        let error = resolve_pm_home_for_repo(&broken).unwrap_err();
        assert_eq!(error.type_name(), "TargetRepoResolutionError");
        match error {
            PathError::TargetRepo(TargetRepoResolutionError(text)) => assert_eq!(
                text,
                format!("{}: `.git` 포인터에서 공용 Git 저장소를 읽지 못했습니다.", display(&broken))
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn slot_and_task_record_paths() {
        let home = Home {
            root: PathBuf::from("R"),
            board_root: PathBuf::from("R/b"),
            local_dir: PathBuf::from("P").join(".project_manager").join(".local"),
            local_conf: PathBuf::from("P/.project_manager/local.conf"),
        };
        let local = PathBuf::from("P").join(".project_manager").join(".local");
        assert_eq!(leases_lock(&home), local.join("worktree-leases.lock"));
        assert_eq!(tasks_dir(&home), local.join("tasks"));
        assert_eq!(task_dir(&home, "job"), local.join("tasks").join("job"));
        assert_eq!(task_todo_file(&home, "job"), local.join("tasks").join("job").join("todo.json"));
        assert_eq!(work_dir(&home), PathBuf::from("R").join("work"));
        assert_eq!(repos_dir(&home), PathBuf::from("R").join(".repos"));
        assert_eq!(bare_repo_path(&home, "code"), PathBuf::from("R").join(".repos").join("code.git"));
    }

    /// `_slot_from_worktree_path` — `work/` 바로 아래 한 마디만 슬롯, 없는 경로도 이름으로 맞대고, 걸어 올라가지 못하는 OS 오류는
    /// 엔진 오류(F11).
    #[test]
    fn slot_from_worktree_path_single_component_under_work() {
        let dir = TempDir::new();
        let root = plain(&dir);
        let home = Home {
            root: root.clone(),
            board_root: root.join("b"),
            local_dir: root.join(".project_manager/.local"),
            local_conf: root.join(".project_manager/local.conf"),
        };
        fs::create_dir_all(root.join("work/R_1")).unwrap();
        let slot = |path: &Path| slot_from_worktree_path(&home, &display(path)).unwrap();
        assert_eq!(slot(&root.join("work/R_1")).as_deref(), Some("work/R_1"));
        assert_eq!(slot(&root.join("work/없는 슬롯 2")).as_deref(), Some("work/없는 슬롯 2"));
        assert_eq!(slot(&root.join("work/R_1/sub")), None);
        assert_eq!(slot(&root.join("work")), None);
        assert_eq!(slot(&root.join(".repos/R.git")), None);
        assert_eq!(slot(Path::new("work/R_1")), None);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("work/loop"), root.join("work/loop")).unwrap();
            let error = slot_from_worktree_path(&home, &display(&root.join("work/loop"))).unwrap_err();
            assert_eq!(error.kind, "실행 오류", "{error:?}");
        }
    }

    // ── log·대시보드·세션 기록 자리 (T-1121) ──

    #[test]
    fn log_path_follows_the_home_wiki() {
        // Python `test_resolve_log_file_standalone_uses_repo_anchor` 바꿔 옮김과 저장 측정 `paths`. Windows 경로 글은 `\` 로만 잇는다.
        let d = TempDir::new();
        let repo = d.path().join("myrepo");
        let home = home_at(&repo, None, None).unwrap();
        let pm = repo.join(PM_DIR_NAME);
        assert_eq!(log_file(&home), pm.join("wiki").join("log").join("current.md"));
        assert_eq!(session_claim_file(&home, "job", "pm"), pm.join(".local").join("session-claims").join("job@pm.json"));
        let shown = display(&log_file(&home));
        let tail = if cfg!(windows) { r".project_manager\wiki\log\current.md" } else { ".project_manager/wiki/log/current.md" };
        assert!(shown.ends_with(tail), "{shown}");
        if cfg!(windows) {
            assert!(!shown.contains('/'), "{shown}");
        }
    }

    fn slot_home(dir: &TempDir) -> Home {
        let root = plain(dir);
        fs::create_dir_all(root.join("work")).unwrap();
        home_at(&root, None, None).unwrap()
    }

    /// Python `test_slot_from_cwd_derives_slot_when_inside_worktree` — 슬롯 아래 깊은 폴더도 그 슬롯, 밖이면 None.
    #[test]
    fn slot_from_cwd_derives_slot_when_inside_worktree() {
        let dir = TempDir::new();
        let home = slot_home(&dir);
        let deep = home.root.join("work/A_1/vendor/sub");
        fs::create_dir_all(&deep).unwrap();
        assert_eq!(slot_from_cwd(&home, &deep).unwrap().as_deref(), Some("work/A_1"));
        assert_eq!(slot_from_cwd(&home, &home.root).unwrap(), None);
        assert_eq!(slot_from_cwd(&home, &home.root.join("work")).unwrap(), None);
    }

    /// Python `test_existing_traversal_and_symlink_defenses_stay_green` — 밖으로 나가는 값과 링크 탈출은 거절.
    #[test]
    fn existing_traversal_and_symlink_defenses_stay_green() {
        let dir = TempDir::new();
        let home = slot_home(&dir);
        for value in ["", "../x", "work/../x", "work/x/../y", "/etc", "work\\A_1", "work/", "work/A_1/sub"] {
            assert!(matches!(normalize_slot(&home, value), Err(SlotValueError::Refused(_))), "{value:?}");
        }
        assert_eq!(normalize_slot(&home, " A_1 ").unwrap(), "work/A_1");
        assert_eq!(normalize_slot(&home, "work/./A_1").unwrap(), "work/A_1");
        assert_eq!(normalize_slot(&home, ".").unwrap(), ".");
        let outside = TempDir::new();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), home.root.join("work/escape")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(outside.path(), home.root.join("work/escape")).unwrap();
        let Err(SlotValueError::Refused(refused)) = normalize_slot(&home, "work/escape") else { panic!("링크 탈출을 받았다") };
        assert!(refused.0.contains("symlink 탈출 거부"), "{refused}");
        let Err(SlotValueError::Refused(refused)) = normalize_slot(&home, "work/C:x") else { panic!("드라이브 표기를 받았다") };
        assert_eq!(
            refused.0,
            "슬롯 값 'work/C:x' 형식 오류 — 마디 'C:x' — Windows 금지 문자(:)를 포함한다(드라이브 표기 `C:` 포함)(POSIX·Windows 공통 안전 마디만·슬롯 경계 보호)."
        );
    }

    /// 다른 동작 D13(G25·G26): 경로 해석의 OS 오류(고리 링크)는 None·거짓이 아니라 엔진 오류.
    #[cfg(unix)]
    #[test]
    fn resolution_errors_are_engine_errors() {
        let dir = TempDir::new();
        let home = slot_home(&dir);
        std::os::unix::fs::symlink(home.root.join("work/loop"), home.root.join("work/loop")).unwrap();
        assert_eq!(slot_from_cwd(&home, &home.root.join("work/loop/x")).unwrap_err().kind, "실행 오류");
        assert_eq!(is_pool_worktree_slot(&home, "work/loop").unwrap_err().kind, "실행 오류");
        assert!(matches!(normalize_slot(&home, "work/loop"), Err(SlotValueError::Engine(_))));
        assert!(is_pool_worktree_slot(&home, "work/legacy-dir").unwrap());
        assert!(!is_pool_worktree_slot(&home, ".").unwrap());
        assert!(!is_pool_worktree_slot(&home, "work/A_1/sub").unwrap());
    }

    // ── 저장소 뿌리 (R4-03) ──────────────────────────────────────────────

    /// 격리한 실제 실행기(사용자 git 설정과 물려받은 `GIT_` 변수를 읽지 않는다).
    fn real_env(dir: &Path) -> crate::env::Env {
        let mut pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os()
            .filter(|(name, _)| {
                let upper = name.to_string_lossy().to_ascii_uppercase();
                !upper.starts_with("GIT_") && !["HOME", "XDG_CONFIG_HOME"].contains(&upper.as_str())
            })
            .collect();
        pairs.push(("HOME".into(), dir.join("no-gitconfig").into_os_string()));
        pairs.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        pairs.push(("GIT_CEILING_DIRECTORIES".into(), Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp").into_os_string()));
        crate::env::Env::from_pairs(pairs)
    }

    /// Python `test_repo_root_from_cwd_stops_at_markerless_linked_app_worktree` — `.git` 파일만 있는 연결 작업 트리도 자기 뿌리다.
    /// 저장소 밖·`.git` 안은 None, `--cwd` 가 상대 경로면 `DelegateError`, 저장소 밖 `--cwd` 는 그 폴더 자신이다.
    #[test]
    fn repo_root_from_cwd_stops_at_markerless_linked_app_worktree() {
        let dir = TempDir::new();
        let root = plain(&dir);
        let env = real_env(&root);
        let runner = crate::git::RealGit::new(&env).unwrap();
        let pm_home = root.join("pm-home");
        let bare = bare_repository(&pm_home, &root);
        let slot = pm_home.join("work").join("app_1");
        git(&root, &["-C", &display(&bare), "worktree", "add", "-q", "-b", "task/app", &display(&slot)]);
        let nested = slot.join("src").join("package");
        fs::create_dir_all(&nested).unwrap();
        assert!(slot.join(".git").is_file() && !slot.join(PM_DIR_NAME).exists());
        let expected = resolve_lenient(&slot).unwrap();
        assert_eq!(repo_root_from_cwd(&runner, Some(&nested)).unwrap(), Some(expected.clone()));
        assert_eq!(path_repo_root(&runner, &nested.join("file.txt")).unwrap(), Some(expected.clone()));
        assert_eq!(repo_root_from_cwd(&runner, None).unwrap(), None);
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        assert_eq!(path_repo_root(&runner, &outside).unwrap(), None);
        assert_eq!(path_repo_root(&runner, &resolve_lenient(&slot).unwrap().join("..").join("..").join(".repos").join("code.git")).unwrap(), None, "bare 저장소 안");
        assert_eq!(repo_root_for_cwd(&runner, &nested).unwrap().unwrap(), expected);
        assert_eq!(repo_root_for_cwd(&runner, &outside).unwrap().unwrap(), resolve_lenient(&outside).unwrap());
        assert_eq!(repo_root_for_cwd(&runner, Path::new("rel")).unwrap().unwrap_err().message(), "--cwd 는 절대경로여야 합니다");
    }

    /// D7: `rev-parse --show-toplevel` 의 0·128 밖 종료 코드와 git 없음은 None 이 아니라 엔진 오류다.
    #[test]
    fn repo_root_other_failures_are_engine_errors() {
        use crate::git::scripted::{ok, ScriptedGit};
        use crate::git::GitError;
        let dir = TempDir::new();
        let args: [&str; 2] = ["rev-parse", "--show-toplevel"];
        let code = |code: i32| ScriptedGit::new().answer(&args, move || ok(code, "", "fatal: x\n"));
        assert_eq!(path_repo_root(&code(128), dir.path()).unwrap(), None);
        let error = path_repo_root(&code(129), dir.path()).unwrap_err();
        assert_eq!(error.kind, "명령 실패");
        assert!(error.detail.ends_with("returned non-zero exit status 129."), "{}", error.detail);
        assert_eq!(error.causes, ["fatal: x"]);
        let missing = ScriptedGit::new().answer(&args, || Err(GitError::Missing));
        assert_eq!(path_repo_root(&missing, dir.path()).unwrap_err().kind, "OS 오류");
        let empty = ScriptedGit::new().answer(&args, || ok(0, "  \n", ""));
        assert_eq!(path_repo_root(&empty, dir.path()).unwrap(), None);
        // 파일 경로는 부모 폴더에서 묻는다.
        let file = dir.path().join("f.txt");
        fs::write(&file, "x").unwrap();
        let found = ScriptedGit::new().answer(&args, || ok(0, "/\n", ""));
        assert!(path_repo_root(&found, &file).unwrap().is_some());
        assert_eq!(found.calls.borrow()[0].0, dir.path());
    }

    // ── owns_real_board (R4-03·R4-11 이 넘긴 시험 셋) ──

    fn seed_ticket(pm_dir: &Path, layout: &str, status: &str, name: &str) {
        let folder = pm_dir.join(layout).join("tickets").join(status);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(name), "---\n---\n").unwrap();
    }

    /// Python `test_owns_real_board_true_with_ticket`·`test_owns_real_board_false_empty_scaffold`·
    /// `test_additional_reviewer_owns_real_board_matches_board_for_every_status`·`test_owns_real_board_legacy_wiki_tickets`.
    #[test]
    fn owns_real_board_sees_a_ticket_in_every_status_and_layout() {
        let dir = TempDir::new();
        for (index, status) in pm_core::ticket_rules::STATUS_DIRS.iter().enumerate() {
            let pm_dir = dir.path().join(format!("home{index}/.project_manager"));
            seed_ticket(&pm_dir, "board", status, "T-0001-x.md");
            assert!(owns_real_board(&pm_dir).unwrap(), "{status}");
        }
        let legacy = dir.path().join("legacy/.project_manager");
        seed_ticket(&legacy, "wiki", "claimed", "T-0009-y.md");
        assert!(owns_real_board(&legacy).unwrap());
        // 빈 뼈대: 상태 폴더와 README·_template 만.
        let scaffold = dir.path().join("scaffold/.project_manager");
        seed_ticket(&scaffold, "board", "open", "README.md");
        fs::create_dir_all(scaffold.join("board/tickets/_template")).unwrap();
        fs::write(scaffold.join("board/tickets/_template/T-template.txt"), "x").unwrap();
        assert!(!owns_real_board(&scaffold).unwrap());
        // 상태 폴더가 아닌 자리의 T-*.md 는 보지 않는다.
        seed_ticket(&scaffold, "board", "rounds", "T-0001.md");
        assert!(!owns_real_board(&scaffold).unwrap());
        assert!(!owns_real_board(&dir.path().join("nothing/.project_manager")).unwrap());
    }

    /// 상태 폴더를 읽지 못하면 "티켓 없음" 이 아니라 엔진 오류다.
    #[cfg(unix)]
    #[test]
    fn owns_real_board_unreadable_status_folder_is_an_engine_error() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new();
        let pm_dir = dir.path().join(".project_manager");
        seed_ticket(&pm_dir, "board", "open", "T-0001.md");
        let open = pm_dir.join("board/tickets/open");
        fs::set_permissions(&open, fs::Permissions::from_mode(0o000)).unwrap();
        let outcome = owns_real_board(&pm_dir);
        fs::set_permissions(&open, fs::Permissions::from_mode(0o700)).unwrap();
        let error = outcome.unwrap_err();
        assert_eq!(error.kind, "OS 오류", "{error:?}");
    }
}
