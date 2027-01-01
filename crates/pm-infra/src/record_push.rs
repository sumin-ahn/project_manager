//! 기록을 원격까지 쓰는 함수 하나. `pm` 명령은 원격이 받아들였거나, 부르기 전과 같다.
//!
//! 차례는 이렇다. 임시 index 로 커밋을 만들고(작업 폴더, index, HEAD 는 그대로) 그 번호를 바로 올린다. 받아들여진 뒤에만 이 PC 의
//! 파일, index, 브랜치를 맞춘다. 거절되면 만든 커밋을 버리므로 되돌리는 코드가 없다. 올리기 직전에 커밋 번호를 표식 파일에 적고, 도중에
//! 끊기면 다음에 쓰는 명령이 표식과 원격을 보고 이어 맞추거나 표식을 버린다.
//!
//! 이 PC 의 파일은 git 이 아니라 여기서 하나씩 바꿔 끼운다. git 의 쓰기(`reset --keep`, `merge --ff-only`)는 끊겼을 때 쓰다 만 파일과
//! `index.lock` 을 남긴다. 고치던 글은 바탕, 이 PC, 원격의 세 판을 합쳐 남긴다.
//!
//! 잠금의 차례는 board 저장소, 홈 저장소, board, log 다. 부르는 쪽은 board 잠금이나 log 잠금을 쥔 채 부르지 않는다.

use crate::areas_store::require_home_git_top;
use crate::board_git::{self, rebase_in_progress, BoardGitConfig, Net, Upstream};
use crate::ctx::Ctx;
use crate::fs::{atomic_replace, board_lock, exclusive_file_lock_interruptible, file_identity_nofollow, force_rmtree, hold_now, is_absent, when_free, FsError, DEFAULT_LOCK_MODE};
use crate::git::{called_process_error, GitError, GitOutput, GitRunner, BOARD_GIT_TIMEOUT};
use crate::git_scope::{ignored, scope_relpath};
use crate::log_store::log_write_lock;
use crate::pool_store::with_lease_lock;
use crate::process::os_interrupt_raised;
use crate::rename::{self, Here};
use crate::paths::{areas_file, display, log_file, record_lock_file, record_marker_file, record_tmp_dir, tickets_dir};
use crate::ticket_store::dominant_newline;
use crate::verification::home_row_names;
use pm_core::areas_rules::parse_areas_text;
use pm_core::board_git_rules::{
    has_conflict_mark, own_overlap_text, pairs, parse_porcelain_z, receive_stopped_text, refusal_lines, ticket_status_in_tree, Overlap,
    OverlapWhy, MARK_BASE, MARK_OURS, MARK_THEIRS,
};
use pm_core::exit::{EngineError, Exit, PmError};
use pm_core::shell_render::shlex_quote;
use pm_pycompat::pyjson::JValue;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 원격이 앞서 다시 하는 수, 맞추는 사이에 파일이 바뀌어 다시 견주는 수.
const TRIES: usize = 5;
/// 다른 git 이 쥔 잠금 파일을 기다리는 수와 간격(3초).
const LOCK_WAITS: usize = 30;
const LOCK_WAIT: Duration = Duration::from_millis(100);
/// 한 번에 넘기는 경로 글의 길이(Windows 명령 줄은 32,767자까지다).
const PATHS_LIMIT: usize = 24_000;
const POINTER_MODE: &str = "160000";
/// 모든 호출 앞에 붙는 설정. 경로 260자, 줄 끝 경고, 경로의 따옴표 표기가 PC 마다 갈리지 않게 한다.
pub(crate) const GIT_SETTINGS: [&str; 6] = ["-c", "core.longpaths=true", "-c", "core.safecrlf=false", "-c", "core.quotePath=false"];
/// 표식의 조건: 원격이 그 커밋을 받았을 때, board 에 그 커밋이 있을 때(뒤에 번호가 붙는다). 빈 글이면 언제나다.
const NEEDS_REMOTE: &str = "remote";
const NEEDS_BOARD: &str = "board:";
/// 명령의 커밋 앞에 따로 둔 쓰던 글의 커밋 제목.
const DRAFTS_MESSAGE: &str = "쓰던 글";

/// 기록을 두는 저장소. board 를 따로 떼지 않은 홈은 둘 다 PM 홈 저장소다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Board,
    Home,
}

fn stopped(text: impl std::fmt::Display) -> PmError {
    PmError::Reject(format!("멈춤: {text}"))
}

/// 오류의 까닭 한 줄(알림에 싣는다).
pub(crate) fn reason(error: &PmError) -> String {
    match error {
        PmError::Reject(text) => text.strip_prefix("멈춤: ").unwrap_or(text).to_string(),
        PmError::Engine(error) => std::iter::once(&error.detail).chain(&error.causes).cloned().collect::<Vec<_>>().join(" / "),
    }
}

fn io_error(error: std::io::Error, path: &Path) -> PmError {
    EngineError::from(FsError::io(error, path)).into()
}

fn fs_error(error: FsError) -> PmError {
    EngineError::from(error).into()
}

/// git 에 넘기는 경로 글. Windows 는 `\\?\` 를 떼고 `/` 로 쓴다.
pub(crate) fn git_path(path: &Path) -> String {
    let text = display(path);
    if cfg!(windows) { text.strip_prefix(r"\\?\").unwrap_or(&text).replace('\\', "/") } else { text }
}

/// 링크를 따라가지 않는 있음 확인.
fn lexists(path: &Path) -> Result<bool, PmError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(io_error(error, path)),
    }
}

/// 시험이 자리마다 끼어들거나 끊는 곳.
#[cfg(test)]
pub(crate) use tests::at;
#[cfg(not(test))]
pub(crate) fn at(_root: &Path, _point: &str) {}

/// 이름 바꾸기의 몫. `said` 는 이은 뒤에 알릴 글이다. 두 저장소에 걸치면 `here` 는 board 의 표식에만 있다.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Renaming {
    pub said: String,
    pub here: Option<Here>,
}

/// 앞 명령의 이름 바꾸기를 이어 끝낸 쓰는 명령의 거절 글. 제 일까지 하면, 끊긴 맞바꾸기를 다시 부른 명령이 번호를 원래대로 돌려놓는다.
pub fn renamed_first(said: &str) -> PmError {
    stopped(format!("앞의 이름 바꾸기를 이어서 끝냈다: {said}\n이 명령은 돌지 않았다. 지금 이름으로 다시 부른다"))
}

// ── 저장소 하나의 git ──────────────────────────────────────────────────────

#[derive(Clone, Copy)]
pub(crate) struct Git<'a> {
    pub(crate) runner: &'a dyn GitRunner,
    pub(crate) root: &'a Path,
}

impl Git<'_> {
    /// 종료 코드를 부르는 쪽이 판정하는 호출.
    pub(crate) fn run(&self, index: Option<&Path>, args: &[&str]) -> Result<GitOutput, PmError> {
        let argv: Vec<&str> = GIT_SETTINGS.iter().chain(args).copied().collect();
        let index = index.map(git_path);
        let mut env = vec![("GIT_OPTIONAL_LOCKS", "0"), ("GIT_LITERAL_PATHSPECS", "1"), ("GIT_TERMINAL_PROMPT", "0")];
        env.extend(index.as_deref().map(|index| ("GIT_INDEX_FILE", index)));
        self.runner.run_fresh(self.root, &argv, &env, None).map_err(|error| EngineError::from(error).into())
    }

    fn accept(&self, index: Option<&Path>, args: &[&str], codes: &[i32]) -> Result<GitOutput, PmError> {
        let output = self.run(index, args)?;
        if codes.contains(&output.code) {
            return Ok(output);
        }
        Err(called_process_error(self.root, args, &output).into())
    }

    /// 종료 코드 0 의 표준 출력(끝 공백을 뗀 글).
    pub(crate) fn text(&self, index: Option<&Path>, args: &[&str]) -> Result<String, PmError> {
        Ok(self.accept(index, args, &[0])?.stdout.trim().to_string())
    }

    /// 경로를 나눠 부르고 표준 출력을 잇는다. 경로가 없으면 부르지 않는다.
    fn over_paths<'p>(&self, index: Option<&Path>, args: &[&str], paths: impl IntoIterator<Item = &'p String>) -> Result<String, PmError> {
        let mut out = String::new();
        for chunk in chunks(paths) {
            let argv: Vec<&str> = args.iter().copied().chain(["--"]).chain(chunk).collect();
            out.push_str(&self.accept(index, &argv, &[0])?.stdout);
        }
        Ok(out)
    }

    /// 원격을 오가는 호출. 사용자의 훅이 도므로 경로 해석을 바꾸는 환경을 물려주지 않는다.
    pub(crate) fn net(&self, args: &[&str], limit: impl Into<Option<Duration>>) -> Result<Net, PmError> {
        let argv: Vec<&str> = GIT_SETTINGS.iter().chain(args).copied().collect();
        match self.runner.run_fresh(self.root, &argv, &[("GIT_TERMINAL_PROMPT", "0")], limit.into()) {
            Ok(output) => Ok(Net::Done(output)),
            Err(error @ GitError::Timeout { .. }) => Ok(Net::TimedOut(error)),
            Err(error) => Err(EngineError::from(error).into()),
        }
    }

    pub(crate) fn rev(&self, name: &str) -> Result<Option<String>, PmError> {
        let output = self.accept(None, &["rev-parse", "-q", "--verify", name], &[0, 1])?;
        Ok((output.code == 0).then(|| output.stdout.trim().to_string()))
    }

    /// `older` 가 `newer` 에 들어 있는가. 둘 가운데 하나가 없으면 거짓.
    pub(crate) fn contains(&self, newer: &str, older: &str) -> Result<bool, PmError> {
        if newer == older {
            return Ok(true);
        }
        let args = ["merge-base", "--is-ancestor", older, newer];
        let output = self.run(None, &args)?;
        match output.code {
            0 => Ok(true),
            1 => Ok(false),
            _ if self.rev(&format!("{newer}^{{commit}}"))?.is_none() || !self.has(older)? => Ok(false),
            _ => Err(called_process_error(self.root, &args, &output).into()),
        }
    }

    fn has(&self, commit: &str) -> Result<bool, PmError> {
        Ok(self.run(None, &["cat-file", "-e", &format!("{commit}^{{commit}}")])?.code == 0)
    }

    fn read_tree(&self, index: &Path, tree: Option<&str>) -> Result<(), PmError> {
        self.accept(Some(index), &["read-tree", tree.unwrap_or("--empty")], &[0]).map(|_| ())
    }

    /// index 에 든 경로의 객체 번호.
    fn ids<'p>(&self, index: Option<&Path>, paths: impl IntoIterator<Item = &'p String>) -> Result<BTreeMap<String, String>, PmError> {
        let want: BTreeSet<&String> = paths.into_iter().collect();
        let out = self.over_paths(index, &["ls-files", "-s", "-z"], want.iter().copied())?;
        Ok(out
            .split('\0')
            .filter_map(|entry| {
                let (meta, path) = entry.split_once('\t')?;
                Some((path.to_string(), meta.split(' ').nth(1)?.to_string()))
            })
            .filter(|(path, _)| want.contains(path))
            .collect())
    }
}

fn chunks<'p>(paths: impl IntoIterator<Item = &'p String>) -> Vec<Vec<&'p str>> {
    let mut out: Vec<Vec<&str>> = Vec::new();
    let mut size = 0;
    for path in paths {
        if out.is_empty() || size + path.len() > PATHS_LIMIT {
            out.push(Vec::new());
            size = 0;
        }
        out.last_mut().expect("방금 넣었다").push(path);
        size += path.len() + 3;
    }
    out
}

fn ignored_in(git: &dyn GitRunner, root: &Path, rels: &[String]) -> Result<Vec<String>, PmError> {
    let mut found = Vec::new();
    for chunk in chunks(rels) {
        let chunk: Vec<String> = chunk.into_iter().map(str::to_string).collect();
        found.extend(ignored(git, root, &chunk).map_err(crate::git_scope::StepError::into_engine)?);
    }
    Ok(found)
}

// ── 편집 ────────────────────────────────────────────────────────────────────

#[derive(Default)]
struct Edit {
    before: Option<Vec<u8>>,
    /// None 이면 읽기만 했다. `Some(None)` 은 지움.
    after: Option<Option<Vec<u8>>>,
}

/// plan 이 모으는 편집. 절대 경로를 받아 저장소 기준 `/` 경로로 적는다.
pub struct Edits {
    root: PathBuf,
    files: BTreeMap<String, Edit>,
    include: BTreeSet<String>,
    mark: bool,
    apart: bool,
    renaming: Option<Renaming>,
    /// 함께 올리는 board 의 새 커밋. PM 홈의 board 번호가 이것을 가리킨다.
    board_tip: Option<String>,
}

impl Edits {
    pub fn in_repo(root: &Path) -> Edits {
        Edits { root: root.to_path_buf(), files: BTreeMap::new(), include: BTreeSet::new(), mark: false, apart: false, renaming: None, board_tip: None }
    }

    /// 그 자리의 저장소의 편집. 올리지 않는 미리보기가 쓴다.
    pub fn in_place(ctx: &Ctx, place: Place) -> Result<Edits, PmError> {
        let split = place == Place::Board && board_git::enabled(&ctx.home, ctx.env)?;
        Ok(Edits::in_repo(if split { &ctx.home.board_root } else { &ctx.home.root }))
    }

    fn at(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// 마지막 이름은 풀지 않는다(링크 자신을 가리킨다).
    fn rel(&self, path: &Path) -> Result<String, PmError> {
        let outside = || EngineError::new("경로 오류", format!("{} 는 {} 의 파일이 아니다", display(path), display(&self.root)));
        let (parent, name) = path.parent().zip(path.file_name()).ok_or_else(outside)?;
        let folder = scope_relpath(&self.root, parent)?.ok_or_else(outside)?;
        // Windows 는 있는 폴더를 디스크의 표기로 풀어 준다. 대소문자만 바꾸는 이름이 옛 이름과 같은 경로가 되지 않게 받은 표기를 쓴다.
        let given = parent.strip_prefix(&self.root).ok().map(git_path).filter(|given| given.to_lowercase() == folder.to_lowercase());
        let folder = given.unwrap_or(folder);
        let name = name.to_string_lossy();
        Ok(if folder == "." { name.into_owned() } else { format!("{folder}/{name}") })
    }

    fn entry(&mut self, path: &Path) -> Result<&mut Edit, PmError> {
        let rel = self.rel(path)?;
        if !self.files.contains_key(&rel) {
            let before = match raw(&self.at(&rel))? {
                Raw::Absent => None,
                Raw::File(bytes) => Some(bytes),
                Raw::Link(_) => return Err(stopped(format!("엔진이 고치는 파일이 링크다: {rel}. 링크를 파일로 바꾼 뒤 다시 부른다"))),
            };
            self.files.insert(rel.clone(), Edit { before, after: None });
        }
        Ok(self.files.get_mut(&rel).expect("방금 넣었다"))
    }

    /// 작업 폴더의 바이트. 한 번 읽어 바탕으로 기억하고, 앞서 `write` 한 경로면 그 글을 준다. 없으면 None. 읽기만 한 파일은 커밋에
    /// 들지 않는다(다른 세션이 쓰던 글이 딸려 가지 않는다).
    pub fn read(&mut self, path: &Path) -> Result<Option<Vec<u8>>, PmError> {
        let edit = self.entry(path)?;
        Ok(edit.after.as_ref().unwrap_or(&edit.before).clone())
    }

    /// `read` 의 UTF-8 글. 줄 끝은 `\n` 으로 읽는다.
    pub fn read_text(&mut self, path: &Path) -> Result<Option<String>, PmError> {
        let Some(bytes) = self.read(path)? else { return Ok(None) };
        let text = String::from_utf8(bytes).map_err(|error| fs_error(FsError::Decode(crate::fs::utf8_error_message(error.as_bytes(), &error.utf8_error()))))?;
        Ok(Some(crate::fs::universal_newlines(text)))
    }

    /// `write` 의 글. `like` 파일의 줄 끝을 따른다(없는 파일이면 `\n`).
    pub fn write_text_like(&mut self, like: &Path, path: &Path, text: &str) -> Result<(), PmError> {
        let old = self.read(like)?.unwrap_or_default();
        let newline = dominant_newline(&String::from_utf8_lossy(&old), "\n");
        self.write(path, if newline == "\n" { text.to_string() } else { text.replace('\n', newline) }.into_bytes())
    }

    pub fn write_text(&mut self, path: &Path, text: &str) -> Result<(), PmError> {
        self.write_text_like(path, path, text)
    }

    /// 새 글. 읽은 적이 없으면 먼저 읽어 바탕으로 둔다.
    pub fn write(&mut self, path: &Path, bytes: Vec<u8>) -> Result<(), PmError> {
        self.entry(path)?.after = Some(Some(bytes));
        Ok(())
    }

    pub fn remove(&mut self, path: &Path) -> Result<(), PmError> {
        self.entry(path)?.after = Some(None);
        Ok(())
    }

    /// 이미 작업 폴더에 있는 변경(고침, 새 파일, 지움)을 그대로 넣는다. 파일이나 board 폴더(포인터)를 받는다.
    pub fn include(&mut self, path: &Path) -> Result<(), PmError> {
        let rel = self.rel(path)?;
        self.include.insert(rel);
        Ok(())
    }

    /// PM 홈이 board 를 번호로 담으면 그 번호를 지금 board 의 끝으로 맞춘다. 홈의 번호가 이 board 에 없는 커밋이면 두어 앞선 것을 되돌리지 않는다.
    pub fn include_board_pointer(&mut self, ctx: &Ctx) -> Result<(), PmError> {
        if !board_git::enabled(&ctx.home, ctx.env)? {
            return Ok(());
        }
        let rel = self.rel(&ctx.home.board_root)?;
        let staged = Git { runner: ctx.git, root: &self.root }.text(None, &["ls-files", "--stage", "--", &rel])?;
        let Some((mode, rest)) = staged.split_once(' ') else { return Ok(()) };
        let recorded = rest.split(' ').next().unwrap_or_default();
        if mode == POINTER_MODE && (Git { runner: ctx.git, root: &ctx.home.board_root }).contains("HEAD", recorded)? {
            self.include.insert(rel);
        }
        Ok(())
    }

    /// `paths` 가운데 git 이 무시하는 새 파일(추적하지 않는 것). 올릴 수 없으므로 부르는 쪽이 가른다.
    pub fn ignored(&self, git: &dyn GitRunner, paths: &[PathBuf]) -> Result<Vec<PathBuf>, PmError> {
        let rels = paths.iter().map(|path| self.rel(path)).collect::<Result<Vec<_>, _>>()?;
        Ok(ignored_in(git, &self.root, &rels)?.iter().map(|rel| self.at(rel)).collect())
    }

    /// 받다가 `include` 한 파일이 겹치면 멈추는 대신 겹친 곳을 표시한다(`pm session submit`).
    pub fn mark_conflicts(&mut self) {
        self.mark = true;
    }

    /// 작업 폴더에서 쓰던 글을 이 명령의 커밋 앞에 따로 커밋한다. 되돌릴 커밋에는 명령이 바꾼 것만 든다.
    pub fn keep_drafts_apart(&mut self) {
        self.apart = true;
    }

    /// 이 커밋이 정해지면 이 PC 의 기록에서도 바꿀 것. 커밋할 것이 없으면 바로 바꾼다.
    pub(crate) fn rename_here(&mut self, said: String, here: Here) {
        self.renaming = Some(Renaming { said, here: Some(here) });
    }

    /// 커밋하지 않고 파일만 쓴다. `pm import` 가 board 를 떼지 않은 홈에서만 쓴다.
    pub fn write_files(self) -> Result<(), PmError> {
        for (rel, edit) in &self.files {
            let path = self.at(rel);
            match &edit.after {
                Some(Some(bytes)) => {
                    let parent = path.parent().expect("저장소 안의 파일이다");
                    std::fs::create_dir_all(parent).map_err(|error| io_error(error, parent))?;
                    crate::fs::write_atomic(&path, bytes).map_err(fs_error)?;
                }
                Some(None) => crate::fs::force_unlink(&path, true).map_err(fs_error)?,
                None => {}
            }
        }
        Ok(())
    }

    /// 고치거나 지우는 파일의 절대 경로.
    pub(crate) fn changed_files(&self) -> Vec<PathBuf> {
        self.changes().map(|(rel, ..)| self.at(rel)).collect()
    }

    fn changes(&self) -> impl Iterator<Item = (&String, &Edit, &Option<Vec<u8>>)> {
        self.files.iter().filter_map(|(rel, edit)| Some((rel, edit, edit.after.as_ref()?)))
    }

    /// 겹친 곳 표시가 남은 파일(링크와 폴더는 보지 않는다).
    fn marked_files(&self) -> Result<Vec<String>, PmError> {
        let mut found: Vec<String> =
            self.changes().filter(|(_, _, after)| after.as_deref().is_some_and(has_conflict_mark)).map(|(rel, ..)| rel.clone()).collect();
        for rel in &self.include {
            let path = self.at(rel);
            let is_file = std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file());
            if !self.files.get(rel).is_some_and(|edit| edit.after.is_some()) && is_file {
                let bytes = when_free(|| std::fs::read(&path)).map_err(|error| io_error(error, &path))?;
                found.extend(has_conflict_mark(&bytes).then(|| rel.clone()));
            }
        }
        Ok(found)
    }
}

/// 지금 자리에 있는 것.
#[derive(Clone, PartialEq)]
enum Raw {
    Absent,
    File(Vec<u8>),
    Link(PathBuf),
}

fn raw(path: &Path) -> Result<Raw, PmError> {
    let read = || -> std::io::Result<Raw> {
        if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
            return Ok(Raw::Link(std::fs::read_link(path)?));
        }
        Ok(Raw::File(when_free(|| std::fs::read(path))?))
    };
    match read() {
        Ok(found) => Ok(found),
        Err(error) if is_absent(&error) => Ok(Raw::Absent),
        Err(error) => Err(io_error(error, path)),
    }
}

// ── 커밋 만들기 ─────────────────────────────────────────────────────────────

/// 만든 커밋. `parent` 는 만들 때의 HEAD 다(쓰던 글의 커밋이 그 사이에 있을 수 있다). `base` 는 작업 폴더에 고치던 글까지 담은 바탕 트리(맞출 때 세 판 합침의 바탕)다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewCommit {
    pub commit: String,
    pub tree: String,
    pub base: String,
    pub parent: Option<String>,
}

/// 글을 임시 폴더에 파일로 적어 index 에 넣는다. 줄 끝 속성은 index 의 `.gitattributes`, 실행 비트는 지금 파일의 것이다.
///
/// 뺄 이름을 파일을 적기 전에 뺀다. 적은 뒤에 index 를 다시 쓰면 index 의 시각이 파일보다 늦어지고, 크기와 초 단위 시각만 견주는 git(Windows)이
/// 앞서 넣은 같은 길이의 글과 다른 것을 알아보지 못한다.
fn lay(git: Git, index: &Path, folder: &Path, files: &[(&String, Option<&Vec<u8>>)]) -> Result<(), PmError> {
    std::fs::create_dir_all(folder).map_err(|error| io_error(error, folder))?;
    let gone = files.iter().filter(|(_, bytes)| bytes.is_none()).map(|(rel, _)| *rel);
    git.over_paths(Some(index), &["update-index", "--force-remove"], gone)?;
    let mut some = false;
    for (rel, bytes) in files.iter().filter_map(|(rel, bytes)| Some((rel, (*bytes)?))) {
        some = true;
        let path = folder.join(rel);
        let parent = path.parent().expect("임시 폴더 안의 파일이다");
        std::fs::create_dir_all(parent).map_err(|error| io_error(error, parent))?;
        std::fs::write(&path, bytes).map_err(|error| io_error(error, &path))?;
        #[cfg(unix)]
        if let Ok(metadata) = std::fs::metadata(git.root.join(rel)) {
            std::fs::set_permissions(&path, metadata.permissions()).map_err(|error| io_error(error, &path))?;
        }
    }
    if some {
        let work = format!("--work-tree={}", git_path(folder));
        git.accept(Some(index), &[&work, "add", "-A", "-f", "--ignore-removal", "--", "."], &[0])?;
    }
    Ok(())
}

/// 커밋 하나만 만든다. 작업 폴더, index, HEAD 는 그대로다. HEAD 와 내용이 같으면 None. `tmp` 는 부르는 쪽이 정한 빈 폴더다.
pub fn make_commit(git: &dyn GitRunner, tmp: &Path, message: &str, edits: &Edits) -> Result<Option<NewCommit>, PmError> {
    let git = Git { runner: git, root: &edits.root };
    let index = tmp.join("index");
    let index = index.as_path();
    let head = git.rev("HEAD")?;
    git.read_tree(index, head.as_deref())?;
    let head_tree = git.text(Some(index), &["write-tree"])?;
    let known = git.ids(Some(index), edits.include.iter().chain(edits.changes().map(|(rel, ..)| rel)))?;
    let mut include = Vec::new();
    for rel in &edits.include {
        if known.contains_key(rel) || lexists(&edits.at(rel))? {
            include.push(rel.clone());
        }
    }
    let written = edits.changes().filter(|(_, _, after)| after.is_some()).map(|(rel, ..)| rel.clone());
    let fresh: Vec<String> = include.iter().cloned().chain(written).filter(|rel| !known.contains_key(rel)).collect();
    let refused = ignored_in(git.runner, git.root, &fresh)?;
    if !refused.is_empty() {
        return Err(stopped(format!("git 이 무시하는 파일은 올리지 않는다: {}", refused.join(", "))));
    }
    let mut files = Vec::new();
    for rel in &include {
        let path = edits.at(rel);
        if std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_dir()) && lexists(&path.join(".git"))? {
            // board 포인터. `ignore = all` 이 걸려 있어 `git add` 의 해석에 기대지 않는다.
            let pointer = match &edits.board_tip {
                Some(tip) => tip.clone(),
                None => git.text(None, &["-C", rel, "rev-parse", "HEAD"])?,
            };
            git.accept(Some(index), &["update-index", "--add", "--cacheinfo", &format!("{POINTER_MODE},{pointer},{rel}")], &[0])?;
        } else {
            files.push(rel);
        }
    }
    git.over_paths(Some(index), &["add", "-A"], files)?;
    let before: Vec<_> = edits.changes().filter(|(_, edit, _)| edit.before.is_some()).map(|(rel, edit, _)| (rel, edit.before.as_ref())).collect();
    lay(git, index, &tmp.join("before"), &before)?;
    let base = git.text(Some(index), &["write-tree"])?;
    let after: Vec<_> = edits.changes().map(|(rel, _, after)| (rel, after.as_ref())).collect();
    lay(git, index, &tmp.join("after"), &after)?;
    let tree = git.text(Some(index), &["write-tree"])?;
    if tree == head_tree || (edits.apart && tree == base) {
        return Ok(None);
    }
    let commit_tree = |tree: &str, parent: Option<&str>, message: &str| {
        let mut args = vec!["commit-tree", tree];
        args.extend(parent.iter().flat_map(|parent| ["-p", parent]));
        args.extend(["-m", message]);
        let output = git.run(None, &args)?;
        if output.code != 0 {
            return Err(stopped(format!("커밋을 만들지 못했다 ({})", refusal_lines(&output.stderr))));
        }
        Ok(output.stdout.trim().to_string())
    };
    let drafts = if edits.apart && base != head_tree { Some(commit_tree(&base, head.as_deref(), DRAFTS_MESSAGE)?) } else { None };
    let commit = commit_tree(&tree, drafts.as_deref().or(head.as_deref()), message)?;
    Ok(Some(NewCommit { commit, tree, base, parent: head }))
}

// ── 저장소 하나 ─────────────────────────────────────────────────────────────

/// HEAD 에서 옮겨 갈 커밋까지 바뀐 것. 값이 None 이면 지워졌다.
struct Changed {
    files: BTreeMap<String, Option<String>>,
    /// 하위 저장소의 포인터(index 만 맞춘다).
    pointers: BTreeMap<String, Option<String>>,
    added: BTreeSet<String>,
}

/// 끊긴 명령이 남긴 표식.
struct Marker {
    commit: String,
    base: String,
    needs: String,
    renaming: Option<Renaming>,
}

/// 앞 명령의 표식을 이은 결과.
enum Settled {
    /// 이을 것이 없거나, 보통의 쓰기를 잇거나 버렸다.
    Clean,
    /// 이름 바꾸기를 끝냈다. 알릴 글이다.
    Renamed(String),
    /// 원격에 닿지 못해 정해졌는지 모른다. 표식은 그대로다.
    Unknown(String),
}

/// 만든 커밋을 보낼 곳.
#[derive(Clone)]
enum Dest {
    Push(Upstream),
    /// 커밋이 끝인 홈. 출력 끝에 붙일 까닭을 담는다.
    Here(String),
}

/// 올릴 준비가 끝난 커밋.
struct Made {
    /// 새로 만든 커밋이 아니라 전에 올리지 못한 HEAD 다.
    unsent: bool,
    commit: NewCommit,
    dest: Dest,
    own: BTreeSet<String>,
    renaming: Option<Renaming>,
}

enum Prepared<T> {
    Stop(Exit),
    /// 바꿀 것도 올릴 것도 없다. 값은 커밋이 끝인 홈이 아닌가.
    Same(T, bool, Option<Renaming>),
    Made(Made, T),
}

struct Repo<'a> {
    ctx: &'a Ctx<'a>,
    /// 따로 뗀 board 저장소인가.
    board: bool,
    /// board 의 파일이 이 저장소에 있는가.
    has_board: bool,
    root: PathBuf,
    tmp: RefCell<Option<PathBuf>>,
    tmp_count: Cell<usize>,
    changed: Cell<bool>,
}

type MayMark<'m> = &'m dyn Fn(&str) -> bool;

impl<'a> Repo<'a> {
    fn open(ctx: &'a Ctx<'a>, place: Place) -> Result<Repo<'a>, PmError> {
        let split = board_git::enabled(&ctx.home, ctx.env)?;
        let board = split && place == Place::Board;
        if !board {
            require_home_git_top(ctx.git, &ctx.home)?;
        }
        let root = if board { ctx.home.board_root.clone() } else { ctx.home.root.clone() };
        Ok(Repo { ctx, board, has_board: board || !split, root, tmp: RefCell::default(), tmp_count: Cell::default(), changed: Cell::default() })
    }

    fn git(&self) -> Git<'_> {
        Git { runner: self.ctx.git, root: &self.root }
    }

    fn name(&self) -> &'static str {
        if self.board { "board 저장소" } else { "PM 홈 저장소" }
    }

    /// 사용자가 칠 명령의 앞부분.
    fn git_command(&self) -> String {
        format!("git -C {}", shlex_quote(&display(&self.root)))
    }

    fn at(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    fn point(&self, name: &str) {
        at(&self.root, name);
    }

    fn note(&self, text: impl std::fmt::Display) {
        self.ctx.out.err_line(&text.to_string());
    }

    // ── 잠금과 임시 폴더 ──

    /// 저장소 잠금 안에서 `body` 를 돌리고, 임시 폴더를 치우고, board 의 파일이 바뀌었으면 현황 파일을 다시 쓴다.
    fn session<T>(&self, body: impl FnOnce() -> Result<T, PmError>) -> Result<T, PmError> {
        // 이미 끊긴 명령이 뒷정리로 올리는 기록은 기다린다. 기다리는 동안 온 Ctrl+C 만 멈춘다.
        let already = os_interrupt_raised();
        let interrupted = || !already && os_interrupt_raised();
        let lock = record_lock_file(&self.ctx.home, self.board);
        exclusive_file_lock_interruptible(&lock, DEFAULT_LOCK_MODE, LOCK_WAIT, &interrupted, || self.inside(body))?
            .ok_or_else(|| stopped("앞 명령을 기다리다 끊겼다. 바뀐 것은 없다"))
    }

    /// `session` 과 같되 다른 명령이 돌고 있으면 기다리지 않고 None 이다.
    fn session_now<T>(&self, body: impl FnOnce() -> Result<T, PmError>) -> Result<Option<T>, PmError> {
        let Some(_held) = hold_now(&record_lock_file(&self.ctx.home, self.board), false).map_err(fs_error)? else { return Ok(None) };
        self.inside(body).map(Some)
    }

    fn inside<T>(&self, body: impl FnOnce() -> Result<T, PmError>) -> Result<T, PmError> {
        self.ctx.git.forget_remembered();
        let result = self.check_state().and_then(|()| body());
        if let Some(tmp) = self.tmp.take() {
            self.drop_tmp(&tmp);
        }
        if self.changed.get() && self.has_board {
            // 기록은 이미 정해졌다. 현황 파일은 다음 쓰기가 다시 만든다.
            if let Err(error) = crate::board_dashboard::refresh_board(&self.ctx.home, self.ctx.clock, self.ctx.out) {
                self.note(format!("board 현황 파일을 다시 쓰지 못했다: {}", reason(&error)));
            }
        }
        result
    }

    /// 이 저장소의 파일을 쓰는 명령들의 잠금.
    fn with_files<T>(&self, body: impl FnOnce() -> Result<T, PmError>) -> Result<T, PmError> {
        let log = log_file(&self.ctx.home);
        match (self.board, self.has_board) {
            (true, _) => board_lock(&self.ctx.home, body),
            (false, true) => board_lock(&self.ctx.home, || log_write_lock(&log, body)),
            (false, false) => log_write_lock(&log, body),
        }
    }

    /// 임시 폴더를 지운다. 끊긴 명령이 띄운 git 이 살아남아 계속 쓰고 있으면 지워지지 않는다. 그때는 두고 다음 명령이 다시 지운다. 끊긴
    /// 재배치의 작업 폴더는 git 의 목록에서도 뺀다(`worktree prune` 은 사용자가 잠깐 떼어 둔 작업 폴더까지 뺀다).
    fn drop_tmp(&self, tmp: &Path) {
        for name in crate::fs::listed_names(tmp).unwrap_or_default() {
            let aside = tmp.join(name).join("aside");
            if aside.is_dir() {
                let _left_for_the_next_command = self.git().run(None, &["worktree", "remove", "--force", "--force", &git_path(&aside)]);
            }
        }
        let _left_for_the_next_command = force_rmtree(tmp);
    }

    /// 새 임시 폴더. 실행마다 새 이름이고, 처음 부를 때 앞 실행들이 남긴 것을 치운다.
    fn fresh_tmp(&self) -> Result<PathBuf, PmError> {
        let mut own = self.tmp.borrow_mut();
        if own.is_none() {
            let (top, prefix) = record_tmp_dir(&self.ctx.home, self.board);
            std::fs::create_dir_all(&top).map_err(|error| io_error(error, &top))?;
            for name in crate::fs::listed_names(&top).map_err(fs_error)?.iter().filter(|name| name.starts_with(&prefix)) {
                self.drop_tmp(&top.join(name));
            }
            let mut count = 0;
            *own = Some(loop {
                let dir = top.join(format!("{prefix}{}-{count}", std::process::id()));
                match std::fs::create_dir(&dir) {
                    Ok(()) => break dir,
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => count += 1,
                    Err(error) => return Err(io_error(error, &dir)),
                }
            });
        }
        self.tmp_count.set(self.tmp_count.get() + 1);
        let dir = own.as_ref().expect("방금 만들었다").join(self.tmp_count.get().to_string());
        std::fs::create_dir(&dir).map_err(|error| io_error(error, &dir))?;
        Ok(dir)
    }

    // ── 상태와 보낼 곳 ──

    fn branch(&self) -> Result<Option<String>, PmError> {
        let output = self.git().accept(None, &["symbolic-ref", "-q", "HEAD"], &[0, 1])?;
        Ok((output.code == 0).then(|| output.stdout.trim().to_string()))
    }

    fn config(&self) -> Result<BoardGitConfig, PmError> {
        Ok(BoardGitConfig::read(self.ctx.git, &self.root)?)
    }

    fn upstream(&self) -> Result<Option<Upstream>, PmError> {
        let Some(branch) = self.branch()? else { return Ok(None) };
        Ok(self.config()?.upstream(branch.strip_prefix("refs/heads/").unwrap_or(&branch)))
    }

    /// 끝내지 않은 재배치와 브랜치에서 떨어진 HEAD. `git submodule update` 뒤의 board 는 브랜치로 돌린다.
    fn check_state(&self) -> Result<(), PmError> {
        if rebase_in_progress(self.ctx.git, &self.root)? {
            return Err(stopped(format!("{}에 끝내지 않은 재배치가 있다: {} rebase --abort", self.name(), self.git_command())));
        }
        if self.branch()?.is_some() {
            return Ok(());
        }
        let git = self.git();
        let head = git.rev("HEAD")?.unwrap_or_default();
        let candidates = if self.board { self.config()?.upstreams() } else { Vec::new() };
        let [up] = candidates.as_slice() else { return Err(self.detached()) };
        let branch = format!("refs/heads/{}", up.branch);
        if !git.contains(&branch, &head)? && !git.contains(&up.tracking(), &head)? {
            return Err(self.detached());
        }
        self.with_files(|| {
            match git.rev(&branch)? {
                Some(tip) if !git.contains(&head, &tip)? => {
                    self.require_writable(&self.changed(&tip, None)?.files)?;
                    self.bring(&tip, Some("HEAD"), &|_| false)?;
                }
                _ => git.accept(None, &["update-ref", &branch, &head], &[0]).map(|_| ())?,
            }
            git.accept(None, &["symbolic-ref", "HEAD", &branch], &[0]).map(|_| ())
        })
    }

    fn detached(&self) -> PmError {
        stopped(format!("{}가 브랜치에서 떨어져 있다. 사용자가 터미널에서 기록을 둘 브랜치로 돌린다: {} switch <브랜치>", self.name(), self.git_command()))
    }

    /// 홈 저장소가 등록된 코드 저장소이거나 원격이 없으면 커밋이 끝이다. plan 이 등록부를 고쳤으면 고친 글에서 본다.
    fn dest(&self, edits: Option<&Edits>) -> Result<Dest, PmError> {
        if !self.board {
            let areas = areas_file(&self.ctx.home)?;
            let edited = match edits {
                Some(edits) if self.has_board => edits.files.get(&edits.rel(&areas)?).and_then(|edit| edit.after.clone()).flatten(),
                _ => None,
            };
            let rows = match edited {
                Some(bytes) => parse_areas_text(&String::from_utf8_lossy(&bytes).replace("\r\n", "\n")).1,
                None => crate::stores::areas_rows(&self.ctx.home)?,
            };
            let names = home_row_names(self.ctx, &rows).map_err(crate::bootstrap_collect::slot_op_error)?;
            if let Some(name) = names.first() {
                return Ok(Dest::Here(format!(" (홈이 등록된 저장소 {name} 이라 커밋까지)")));
            }
        }
        if let Some(up) = self.upstream()? {
            return Ok(Dest::Push(up));
        }
        let config = self.config()?;
        let Some(remote) = config.first_remote() else { return Ok(Dest::Here(" (원격이 없어 커밋까지)".to_string())) };
        let branch = self.branch()?.unwrap_or_default();
        let branch = branch.strip_prefix("refs/heads/").unwrap_or(&branch);
        Err(stopped(format!("{}의 브랜치 {branch} 에 올릴 곳이 정해져 있지 않다. 사용자가 터미널에서 한 번 정한다: {} push -u {remote} {branch}", self.name(), self.git_command())))
    }

    // ── 원격 ──

    fn fetch(&self, up: &Upstream) -> Result<Result<(), String>, PmError> {
        fetch_upstream(self.git(), up, false, BOARD_GIT_TIMEOUT, &|text| self.note(text))
    }

    /// git 폴더 안 파일의 자리.
    fn git_file(&self, name: &str) -> Result<PathBuf, PmError> {
        git_file(self.git(), name)
    }

    // ── 이 PC 맞추기 ──

    /// `base` 는 이 커밋을 만들 때의 작업 폴더 글이다. 추적하지 않던 파일을 지우거나 옮긴 것은 HEAD 와의 차이에 없으므로 여기서 더한다.
    fn changed(&self, target: &str, base: Option<&str>) -> Result<Changed, PmError> {
        let git = self.git();
        let head = match git.rev("HEAD")? {
            Some(head) => head,
            None => git.text(None, &["hash-object", "-t", "tree", "--stdin"])?,
        };
        let out = git.accept(None, &["diff-tree", "-r", "-z", "--no-renames", "--ignore-submodules=none", &head, target], &[0])?.stdout;
        let mut changed = Changed { files: BTreeMap::new(), pointers: BTreeMap::new(), added: BTreeSet::new() };
        let mut tokens = out.split('\0');
        while let (Some(meta), Some(rel)) = (tokens.next().filter(|meta| !meta.is_empty()), tokens.next()) {
            let fields: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
            let [old_mode, new_mode, _, new, status] = fields.as_slice() else {
                return Err(EngineError::new("값 오류", format!("diff-tree 출력을 읽지 못했다: {meta}")).into());
            };
            let new = (*status != "D").then(|| new.to_string());
            if [old_mode, new_mode].contains(&&POINTER_MODE) {
                if (*new_mode != POINTER_MODE && *status != "D") || (*old_mode != POINTER_MODE && *status != "A") {
                    return Err(not_writable(rel, "하위 저장소와 파일이 바뀐다"));
                }
                changed.pointers.insert(rel.to_string(), new);
                continue;
            }
            if *status == "A" {
                changed.added.insert(rel.to_string());
            }
            changed.files.insert(rel.to_string(), new);
        }
        if let Some(base) = base {
            let args = ["diff-tree", "-r", "-z", "--name-only", "--no-renames", "--ignore-submodules=all", "--diff-filter=D", base, target];
            for rel in git.accept(None, &args, &[0])?.stdout.split('\0').filter(|rel| !rel.is_empty()) {
                if !changed.pointers.contains_key(rel) {
                    changed.files.entry(rel.to_string()).or_insert(None);
                }
            }
        }
        Ok(changed)
    }

    /// 바꾸기 전에 이 PC 에 쓸 수 있는지 본다. 끊겨도 남는 것이 없다.
    fn require_writable(&self, files: &BTreeMap<String, Option<String>>) -> Result<(), PmError> {
        let tmp = self.fresh_tmp()?;
        let volume = file_identity_nofollow(&tmp).map_err(|error| io_error(error, &tmp))?.0;
        let mut seen = BTreeSet::new();
        for (rel, new) in files {
            let path = self.at(rel);
            if new.is_some() {
                let is_folder = |path: &Path| match std::fs::symlink_metadata(path) {
                    Ok(metadata) => Ok(Some(metadata.is_dir())),
                    Err(error) if is_absent(&error) => Ok(None),
                    Err(error) => Err(io_error(error, path)),
                };
                let mut blocked = is_folder(&path)? == Some(true);
                for up in path.ancestors().skip(1).take_while(|up| *up != self.root) {
                    blocked |= is_folder(up)? == Some(false);
                }
                if blocked {
                    return Err(not_writable(rel, "파일과 폴더가 바뀐다"));
                }
            }
            if let Err(error) = replaceable(&path) {
                return Err(not_writable(rel, &error.to_string()));
            }
            let folder = path.ancestors().skip(1).find(|up| up.is_dir()).expect("저장소 뿌리는 폴더다");
            if !seen.insert(folder.to_path_buf()) {
                continue;
            }
            let shown = folder.strip_prefix(&self.root).map(git_path).unwrap_or_default();
            let shown = if shown.is_empty() { "." } else { &shown };
            folder_writable(folder, || self.point("probe")).map_err(|error| not_writable(shown, &error.to_string()))?;
            if file_identity_nofollow(folder).map_err(|error| io_error(error, folder))?.0 != volume {
                return Err(not_writable(shown, "임시 폴더와 다른 볼륨이다"));
            }
        }
        Ok(())
    }

    /// `target` 으로 파일, index, HEAD 를 차례로 옮긴다. 고치던 글은 남긴다. 겹친 파일이 모두 `may_mark` 면 표시하고 그 목록을 돌려주며,
    /// 아니면 아무것도 바꾸기 전에 멈춘다.
    fn bring(&self, target: &str, base: Option<&str>, may_mark: MayMark) -> Result<Vec<Overlap>, PmError> {
        for _ in 0..TRIES {
            if let Some(marked) = self.bring_once(target, base, may_mark)? {
                return Ok(marked);
            }
        }
        Err(EngineError::new("실행 오류", "이 PC 의 파일이 계속 바뀌고 있다").into())
    }

    /// 한 번. 글을 견준 뒤 파일이 또 바뀌었으면 None.
    fn bring_once(&self, target: &str, base: Option<&str>, may_mark: MayMark) -> Result<Option<Vec<Overlap>>, PmError> {
        let git = self.git();
        let head = git.rev("HEAD")?;
        let changed = self.changed(target, base)?;
        let theirs = &changed.files;
        let gone_paths: Vec<String> = theirs.iter().filter(|(_, new)| new.is_none()).map(|(rel, _)| rel.clone()).collect();
        let mut units: Vec<(String, String)> = pairs(&gone_paths, &changed.added).into_iter().collect();
        let paired: BTreeSet<String> = units.iter().flat_map(|(old, new)| [old.clone(), new.clone()]).collect();
        units.extend(theirs.keys().filter(|rel| !paired.contains(*rel)).map(|rel| (rel.clone(), rel.clone())));
        let mut seen = BTreeMap::new();
        for rel in theirs.keys() {
            seen.insert(rel.clone(), raw(&self.at(rel))?);
        }
        let dirty_args = ["status", "--porcelain", "-z", "-uall", "--ignored", "--no-renames", "--ignore-submodules=all"];
        let dirty: BTreeSet<String> = parse_porcelain_z(&git.over_paths(None, &dirty_args, theirs.keys())?).into_iter().map(|(_, rel)| rel).collect();
        let tmp = self.fresh_tmp()?;
        let place = |kind: &str, rel: &str| tmp.join(kind).join(rel);
        let take_out = |kind: &str, index: &Path, paths: Vec<&String>| {
            let prefix = format!("--prefix={}/", git_path(&tmp.join(kind)));
            git.over_paths(Some(index), &["checkout-index", "-f", "-q", &prefix], paths).map(|_| ())
        };
        let index = tmp.join("theirs.index");
        git.read_tree(&index, Some(target))?;
        take_out("theirs", &index, theirs.iter().filter(|(_, new)| new.is_some()).map(|(rel, _)| rel).collect())?;
        let is_dirty = |(old, new): &(String, String)| dirty.contains(old) || dirty.contains(new);
        let touched: BTreeSet<String> = units.iter().filter(|unit| is_dirty(unit)).flat_map(|(old, new)| [old.clone(), new.clone()]).collect();
        let (mut ours, mut bases, mut now) = Default::default();
        if !touched.is_empty() {
            // 이 PC 의 글도 git 의 정규화(줄 끝, 속성)를 거친 뒤 견준다.
            let (our_index, base_index) = (tmp.join("ours.index"), tmp.join("base.index"));
            git.read_tree(&our_index, None)?;
            git.over_paths(Some(&our_index), &["add", "-f"], touched.iter().filter(|rel| seen[*rel] != Raw::Absent))?;
            git.read_tree(&base_index, base)?;
            ours = git.ids(Some(&our_index), &touched)?;
            bases = git.ids(Some(&base_index), &touched)?;
            now = git.ids(None, &touched)?;
            take_out("ours", &our_index, ours.keys().collect())?;
            take_out("base", &base_index, bases.keys().collect())?;
        }
        let (mut places, mut gone, mut stops, mut marked) = (BTreeMap::new(), Vec::new(), Vec::new(), Vec::new());
        for unit in &units {
            let (old, new) = unit;
            let their = theirs[new].as_ref();
            if !is_dirty(unit) {
                if their.is_some() {
                    places.insert(new.clone(), place("theirs", new));
                }
                if old != new || their.is_none() {
                    gone.push(old.clone());
                }
                continue;
            }
            if their.is_some() && now.get(new) == their && (old == new || !now.contains_key(old)) {
                continue; // index 가 이미 대상의 것이다. 앞에서 맞춘 파일이다.
            }
            // 겹친 파일 하나. 표시해도 되면 참.
            let mut overlap = |asked: &String, shown: &String, why| {
                let may = may_mark(asked);
                let (list, path) = if may { (&mut marked, shown) } else { (&mut stops, asked) };
                list.push(Overlap { path: path.clone(), why });
                may
            };
            let was = bases.get(old);
            let source = if ours.contains_key(new) && ours.get(old).is_none_or(|our| Some(our) == was) { new } else { old };
            let our = ours.get(source);
            if old == new && our.is_some() && our == their && our == was {
                continue; // 작업 폴더의 글이 그대로 올라갔다. 다시 쓰면 줄 끝 표기만 바뀐다.
            }
            let result = if our.is_none() || our == was {
                their.map(|_| place("theirs", new))
            } else if our == their || their == was {
                Some(place("ours", source))
            } else if their.is_none() {
                overlap(source, source, OverlapWhy::RemoteRemoved);
                continue;
            } else if was.is_none() {
                overlap(source, source, OverlapWhy::BothNew);
                continue;
            } else {
                let result = place("ours", source);
                if let Some(why) = self.merge(&result, &place("base", old), &place("theirs", new), new)? {
                    if !overlap(source, new, why) {
                        continue;
                    }
                }
                Some(result)
            };
            if old != new && source == old && ours.get(new).is_some_and(|our| Some(our) != their) {
                // 새 자리에도 따로 고친 글이 있다(대상과 같으면 앞에서 끊기며 놓은 파일이라 없는 것과 같다). 대상 글을 바탕으로 둘을 합친다.
                let (new_place, mine) = (place("ours", new), result.as_deref().expect("짝의 새 자리에는 대상 글이 있다"));
                if !same_file(mine, &new_place)? && self.merge(mine, &place("theirs", new), &new_place, new)?.is_some() {
                    overlap(old, old, OverlapWhy::BothNew);
                    continue;
                }
            }
            if let Some(result) = &result {
                if !ours.contains_key(new) || !same_file(result, &self.at(new))? {
                    places.insert(new.clone(), result.clone());
                }
            }
            if ours.contains_key(old) && (old != new || result.is_none()) {
                gone.push(old.clone());
            }
        }
        if !stops.is_empty() {
            stops.sort();
            return Err(PmError::Reject(receive_stopped_text(&stops)));
        }
        self.wait_for_index()?;
        self.point("bring:before-files");
        for (rel, was) in &seen {
            if raw(&self.at(rel))? != *was {
                return Ok(None);
            }
        }
        self.changed.set(true);
        for (old, new) in units.iter().filter(|(old, new)| old != new && old.to_lowercase() == new.to_lowercase()) {
            self.recase(old, new)?;
            for rel in [old, new] {
                seen.insert(rel.clone(), raw(&self.at(rel))?);
            }
        }
        for (rel, from) in &places {
            let to = self.at(rel);
            let parent = to.parent().expect("저장소 안의 파일이다");
            std::fs::create_dir_all(parent).map_err(|error| io_error(error, parent))?;
            if !matches!(raw(from)?, Raw::Link(_)) {
                std::fs::OpenOptions::new().write(true).open(from).and_then(|file| file.sync_all()).map_err(|error| io_error(error, from))?;
            }
            if raw(&to)? != seen[rel] {
                return Ok(None);
            }
            atomic_replace(from, &to).map_err(fs_error)?;
            self.point("bring:after-one-file");
        }
        for rel in &gone {
            let here = self.at(rel);
            if !lexists(&here)? || self.is_another_name(rel, &units, theirs)? {
                continue;
            }
            if raw(&here)? != seen[rel] {
                return Ok(None);
            }
            // 권한을 풀며 지우는 `force_unlink` 는 쓰지 않는다. 사용자가 막아 둔 폴더다.
            std::fs::remove_file(&here).map_err(|error| io_error(error, &here))?;
            // 비었을 때만 지워진다.
            let _not_empty = std::fs::remove_dir(here.parent().expect("저장소 안의 파일이다"));
        }
        self.point("bring:after-files");
        git.over_paths(None, &["reset", "-q", target], theirs.keys())?;
        for (rel, pointer) in &changed.pointers {
            // `ignore = all` 이면 reset 이 포인터를 건너뛴다.
            match pointer {
                Some(pointer) => git.accept(None, &["update-index", "--add", "--cacheinfo", &format!("{POINTER_MODE},{pointer},{rel}")], &[0])?,
                None => git.accept(None, &["update-index", "--force-remove", "--", rel], &[0])?,
            };
        }
        self.point("bring:after-index");
        self.move_head(target, head.as_deref())?;
        self.point("bring:after-head");
        Ok(Some(marked))
    }

    fn move_head(&self, target: &str, old: Option<&str>) -> Result<(), PmError> {
        let (message, unborn) = (format!("pm: {}", &target[..7]), "0".repeat(target.len()));
        let args = ["update-ref", "-m", &message, "HEAD", target, old.unwrap_or(&unborn)];
        if self.git().run(None, &args)?.code == 0 {
            return Ok(());
        }
        let branch = self.branch()?.unwrap_or_else(|| "HEAD".to_string());
        unlock(self.git(), &["HEAD", &branch], &|text| self.note(text))?;
        self.git().accept(None, &args, &[0]).map(|_| ())
    }

    /// 지울 이름이 방금 놓은 파일의 다른 표기인가(대소문자를 가리지 않는 파일 시스템).
    fn is_another_name(&self, rel: &str, units: &[(String, String)], theirs: &BTreeMap<String, Option<String>>) -> Result<bool, PmError> {
        let Some((_, new)) = units.iter().find(|(_, new)| theirs[new].is_some() && new.to_lowercase() == rel.to_lowercase()) else { return Ok(false) };
        let (here, there) = (self.at(rel), self.at(new));
        Ok(lexists(&there)? && same_entry(&here, &there)?)
    }

    /// 대소문자만 다른 이름을 처음 다른 마디부터 그 자리에서 바꾼다. 새 이름의 것이 따로 있으면 두고 간다.
    fn recase(&self, old: &str, new: &str) -> Result<(), PmError> {
        let (olds, news): (Vec<&str>, Vec<&str>) = (old.split('/').collect(), new.split('/').collect());
        for (at, (was, will)) in olds.iter().zip(&news).enumerate().filter(|(_, (was, will))| was != will) {
            let folder = news[..at].iter().fold(self.root.clone(), |path, part| path.join(part));
            let (from, to) = (folder.join(was), folder.join(will));
            if lexists(&from)? && (!lexists(&to)? || same_entry(&from, &to)?) {
                std::fs::rename(&from, &to).map_err(|error| io_error(error, &from))?;
            }
        }
        Ok(())
    }

    /// 세 판을 `ours` 자리에 합친다. 겹치면 그 까닭. 링크는 합치지 않는다(`merge-file` 은 링크 너머의 파일에 쓴다).
    fn merge(&self, ours: &Path, base: &Path, theirs: &Path, rel: &str) -> Result<Option<OverlapWhy>, PmError> {
        let mut texts = Vec::new();
        for path in [ours, base, theirs] {
            match raw(path)? {
                Raw::File(bytes) => texts.push(bytes),
                _ => return Ok(Some(OverlapWhy::Link)),
            }
        }
        if has_conflict_mark(&texts[0]) {
            return Ok(Some(OverlapWhy::SameLine)); // 앞에서 표시하다 끊겼다. 다시 합치면 표시가 겹겹이 쌓인다.
        }
        let git = self.git();
        let attribute = git.accept(None, &["check-attr", "-z", "merge", "--", rel], &[0])?.stdout;
        let mut args = vec!["merge-file", "-q", "-L", MARK_OURS, "-L", MARK_BASE, "-L", MARK_THEIRS];
        args.extend((attribute.split('\0').nth(2) == Some("union")).then_some("--union"));
        let files = [git_path(ours), git_path(base), git_path(theirs)];
        args.extend(files.iter().map(String::as_str));
        Ok((git.run(None, &args)?.code != 0).then_some(OverlapWhy::SameLine))
    }

    /// 다른 git 이 index 를 쓰는 중이면 기다린다. 편집기를 띄운 커밋은 오래 쥐므로 엔진이 지우지 않는다.
    fn wait_for_index(&self) -> Result<(), PmError> {
        let lock = self.git_file("index.lock")?;
        for _ in 0..LOCK_WAITS {
            if !lexists(&lock)? {
                return Ok(());
            }
            std::thread::sleep(LOCK_WAIT);
        }
        Err(stopped(format!("다른 git 이 도는 중이거나 끊긴 git 이 남긴 파일이다: {}. 도는 git 이 없으면 지운다", display(&lock))))
    }

    // ── 표식 ──

    fn marker(&self) -> PathBuf {
        record_marker_file(&self.ctx.home, self.board)
    }

    fn pending(&self) -> Result<Option<Marker>, PmError> {
        pending(&self.marker())
    }

    fn mark(&self, made: &Made, needs: &str) -> Result<(), PmError> {
        let mut row = vec![("commit", made.commit.commit.as_str()), ("base", &made.commit.base), ("needs", needs)];
        row.extend(made.renaming.iter().map(|renaming| (RENAME_KEY, renaming.said.as_str())));
        let mut row: Vec<_> = row.iter().map(|(key, value)| (key.to_string(), JValue::Str(value.to_string()))).collect();
        row.extend(made.renaming.iter().filter_map(|renaming| Some((HERE_KEY.to_string(), renaming.here.as_ref()?.to_json()))));
        let row = JValue::Obj(row);
        let path = self.marker();
        let new = self.fresh_tmp()?.join("marker");
        let text = pm_pycompat::pyjson::dumps_ascii(&row, pm_pycompat::pyjson::JsonLayout::OneLine);
        std::fs::File::create(&new)
            .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()).and_then(|()| file.sync_all()))
            .map_err(|error| io_error(error, &new))?;
        atomic_replace(&new, &path).map_err(fs_error)?;
        self.point("pending");
        Ok(())
    }

    fn unmark(&self) -> Result<(), PmError> {
        crate::fs::force_unlink(&self.marker(), true).map_err(fs_error)
    }

    /// 정해진 커밋에 저장소를 맞춘 뒤의 일. 이름 바꾸기면 이 PC 의 기록까지 바꾸고 표식을 지운다.
    fn finish(&self, renaming: Option<&Renaming>) -> Result<(), PmError> {
        let Some((renaming, here)) = renaming.and_then(|renaming| Some((renaming, renaming.here.as_ref()?))) else { return self.unmark() };
        for line in rename::apply_here(&self.ctx.home, &self.marker(), &renaming.said, here)? {
            self.note(line);
        }
        Ok(())
    }

    fn settled(&self, renaming: Option<&Renaming>) -> Result<Settled, PmError> {
        self.finish(renaming)?;
        Ok(renaming.map_or(Settled::Clean, |renaming| Settled::Renamed(renaming.said.clone())))
    }

    /// HEAD 나 추적 ref 에 그 커밋이 들어 있는가.
    fn holds(&self, commit: &str) -> Result<bool, PmError> {
        let tracked = match self.upstream()? {
            Some(up) => self.git().contains(&up.tracking(), commit)?,
            None => false,
        };
        Ok(tracked || self.git().contains("HEAD", commit)?)
    }

    /// 원격이 앞 명령의 커밋을 받았는가. 올릴 곳이 없어졌으면 받지 않은 것으로 본다. 안쪽 `Err` 는 원격에 묻지 못한 까닭이다.
    fn remote_took(&self, commit: &str, ask: bool) -> Result<Result<bool, String>, PmError> {
        let Some(up) = self.upstream()? else { return Ok(Ok(false)) };
        if self.git().contains(&up.tracking(), commit)? {
            return Ok(Ok(true));
        }
        if !ask {
            return Ok(Err("원격에 묻지 않았다".to_string()));
        }
        match self.fetch(&up)? {
            Ok(()) => self.git().contains(&up.tracking(), commit).map(Ok),
            Err(why) => Ok(Err(why)),
        }
    }

    /// 앞 명령의 표식을 잇는다. 끝나면 표식이 없다. `board` 는 PM 홈 표식의 조건을 볼 board 저장소다. `ask` 가 거짓이면 원격에 묻지 않는다.
    fn settle(&self, board: Option<&Repo>, ask: bool) -> Result<Settled, PmError> {
        if rename::left(&self.ctx.home)? {
            // 잠금을 쥐는 함수가 남은 파일을 마저 쓰고 알릴 글을 표식에 남긴다.
            with_lease_lock(&self.ctx.home, || Ok(()))?;
        }
        if let Some(said) = rename::take_notice(&self.marker())? {
            return Ok(Settled::Renamed(said));
        }
        let Some(left) = self.pending()? else { return Ok(Settled::Clean) };
        let renaming = left.renaming.as_ref();
        let git = self.git();
        let short = &left.commit[..7];
        if renaming.is_none() && !git.has(&left.commit)? {
            self.note(format!("앞 명령의 커밋이 이 PC 에 없다: {short}. 올라간 것이면 다음에 받을 때 들어온다"));
            return self.settled(None);
        }
        let decided = match (left.needs.strip_prefix(NEEDS_BOARD), board) {
            (Some(commit), Some(board)) => board.holds(commit)?,
            (Some(_), None) => return Err(stopped("다른 pm 명령이 두 저장소를 함께 바꾸다 끊겼다. 같은 명령을 다시 부른다")),
            (None, _) if left.needs == NEEDS_REMOTE => match self.remote_took(&left.commit, ask)? {
                Ok(took) => took,
                Err(why) => return Ok(Settled::Unknown(why)),
            },
            (None, _) => true,
        };
        if !decided {
            return self.settled(None);
        }
        if !git.has(&left.commit)? {
            return Err(stopped(format!("앞의 이름 바꾸기의 커밋 {short} 이 이 PC 에 없어 잇지 못했다: {}. 이 파일을 지우고 같은 이름 바꾸기를 다시 부른다", display(&self.marker()))));
        }
        if git.contains("HEAD", &left.commit)? {
            return self.settled(renaming);
        }
        let untouched = match git.rev("HEAD")? {
            Some(head) => git.contains(&left.commit, &head)?,
            None => git.rev(&format!("{}^", left.commit))?.is_none(),
        };
        let target = if untouched {
            left.commit.clone()
        } else if left.needs == NEEDS_REMOTE {
            // 그 뒤 사람이 커밋했다. 보통의 기록은 받기가 가져온다. 이름 바꾸기는 저장소를 맞춘 뒤에 이 PC 의 기록을 바꾼다.
            if let Some(up) = self.upstream()?.filter(|_| renaming.is_some()) {
                self.report_marked(&self.with_files(|| self.receive(&up, &|_| true))?);
            }
            return self.settled(renaming);
        } else {
            // 원격에 없는 커밋이다. 다시 얹으면 번호가 바뀌어, 그 번호를 적은 PM 홈 표식의 조건이 어긋난다.
            match self.aside("HEAD", &["merge", "-q", "--no-ff", "-m", "앞 명령의 기록과 합침", &left.commit])? {
                Ok(joined) => joined,
                Err(files) => {
                    self.unmark()?;
                    return Err(stopped(format!(
                        "앞 명령의 기록 {short} 이 그 뒤의 커밋과 겹쳐 맞추지 않았다: {}. 필요하면 {} cherry-pick {short}",
                        files.join(", "),
                        self.git_command()
                    )));
                }
            }
        };
        match self.with_files(|| self.bring(&target, Some(&left.base), &|_| true)) {
            Ok(marked) => self.report_marked(&marked),
            Err(error) => return Err(stopped(format!("앞 명령의 기록에 이 PC 를 맞추지 못했다: {}", reason(&error)))),
        }
        if renaming.is_none() {
            let subject = git.text(None, &["log", "-1", "--format=%s", &left.commit])?;
            self.note(format!("앞 명령이 올린 기록에 이 PC 를 맞췄다: {short} {subject}"));
        }
        self.settled(renaming)
    }

    /// 앞 명령을 이은 뒤 제 일을 할 쓰는 명령의 `settle`. 이름 바꾸기를 이었으면 그 글이다.
    fn settle_first(&self, board: Option<&Repo>) -> Result<Option<String>, PmError> {
        match self.settle(board, true)? {
            Settled::Clean => Ok(None),
            Settled::Renamed(said) => Ok(Some(said)),
            Settled::Unknown(why) => Err(stopped(format!("앞 명령의 기록이 올라갔는지 원격에서 확인하지 못했다 ({why})"))),
        }
    }

    /// 표식이 이름 바꾸기의 것일 때만 잇는다.
    fn settle_rename(&self, board: Option<&Repo>, ask: bool) -> Result<Settled, PmError> {
        if is_rename(&self.marker())? { self.settle(board, ask) } else { Ok(Settled::Clean) }
    }

    fn report_marked(&self, marked: &[Overlap]) {
        if !marked.is_empty() {
            self.note(reason(&PmError::Reject(own_overlap_text(marked))));
        }
    }

    // ── 받기 ──

    /// 추적 ref 까지 이 PC 를 맞춘다. 올리지 않은 커밋은 그 위에 다시 얹는다.
    fn receive(&self, up: &Upstream, may_mark: MayMark) -> Result<Vec<Overlap>, PmError> {
        let git = self.git();
        let tracking = up.tracking();
        let Some(mut target) = git.rev(&tracking)? else { return Ok(Vec::new()) };
        let head = git.rev("HEAD")?;
        if let Some(head) = &head {
            if git.contains(head, &target)? {
                return Ok(Vec::new());
            }
            if !git.contains(&target, head)? {
                target = match self.aside("HEAD", &["rebase", "-q", &target])? {
                    Ok(replayed) => replayed,
                    Err(files) => {
                        return Err(stopped(format!(
                            "올리지 않은 커밋이 원격과 겹친다: {}. {} rebase --autostash {} 로 맞춘 뒤 다시 부른다",
                            files.join(", "),
                            self.git_command(),
                            tracking.strip_prefix("refs/remotes/").unwrap_or(&tracking)
                        )))
                    }
                };
            }
        }
        self.require_writable(&self.changed(&target, None)?.files)?;
        self.bring(&target, head.as_deref(), may_mark)
    }

    /// 임시 작업 폴더에서 git 을 돌려 나온 커밋, 또는 겹친 파일들. 이 PC 의 파일, index, 브랜치는 그대로다.
    fn aside(&self, start: &str, work: &[&str]) -> Result<Result<String, Vec<String>>, PmError> {
        let dir = self.fresh_tmp()?.join("aside");
        let no_hooks = format!("core.hooksPath={}.no-hooks", git_path(&dir));
        let quiet = ["-c", no_hooks.as_str(), "-c", "commit.gpgSign=false", "-c", "rebase.updateRefs=false", "-c", "rebase.autoSquash=false"];
        let with = |args: &[&str]| -> Vec<String> { quiet.iter().chain(args).map(|arg| arg.to_string()).collect() };
        let shown = git_path(&dir);
        let git = self.git();
        let add = with(&["worktree", "add", "-q", "-f", "--detach", &shown, start]);
        git.accept(None, &add.iter().map(String::as_str).collect::<Vec<_>>(), &[0])?;
        self.point("rebase");
        let there = Git { runner: git.runner, root: &dir };
        let result = (|| {
            let args = with(work);
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let output = there.run(None, &args)?;
            if output.code == 0 {
                return Ok(Ok(there.text(None, &["rev-parse", "HEAD"])?));
            }
            let files = there.text(None, &["diff", "--name-only", "--diff-filter=U"])?;
            if files.is_empty() {
                return Err(called_process_error(&dir, &args, &output).into());
            }
            Ok(Err(files.lines().map(str::to_string).collect()))
        })();
        git.accept(None, &["worktree", "remove", "--force", "--force", &shown], &[0])?;
        result
    }

    // ── 쓰기 ──

    /// 커밋을 만들고 이 PC 에 쓸 수 있는지까지 본다. 아무것도 바꾸지 않는다.
    fn prepare<T>(&self, plan: &mut dyn FnMut(&mut Edits) -> Result<Planned<T>, PmError>) -> Result<Prepared<T>, PmError> {
        let mut edits = Edits::in_repo(&self.root);
        let (message, done) = match plan(&mut edits)? {
            Planned::Stop(exit) => return Ok(Prepared::Stop(exit)),
            Planned::Go { message, done } => (message, done),
        };
        let marked = edits.marked_files()?;
        if !marked.is_empty() {
            return Err(stopped(format!("겹친 곳 표시가 남아 있다: {}. 고친 뒤 다시 부른다", marked.join(", "))));
        }
        let dest = self.dest(Some(&edits))?;
        let renaming = edits.renaming.take();
        let (unsent, commit) = match make_commit(self.ctx.git, &self.fresh_tmp()?, &message, &edits)? {
            Some(commit) => (false, commit),
            None => match self.unsent_head(&dest)? {
                Some(commit) => (true, commit),
                None => return Ok(Prepared::Same(done, matches!(dest, Dest::Push(_)), renaming)),
            },
        };
        if !unsent {
            self.require_writable(&self.changed(&commit.commit, Some(&commit.base))?.files)?;
        }
        let own = if edits.mark { edits.include } else { BTreeSet::new() };
        Ok(Prepared::Made(Made { unsent, commit, dest, own, renaming }, done))
    }

    /// 새로 올릴 것이 없을 때, 전에 올리지 못한 커밋이 있으면 그 HEAD.
    fn unsent_head(&self, dest: &Dest) -> Result<Option<NewCommit>, PmError> {
        let git = self.git();
        let (Dest::Push(up), Some(head)) = (dest, git.rev("HEAD")?) else { return Ok(None) };
        if git.contains(&up.tracking(), &head)? {
            return Ok(None);
        }
        let tree = git.text(None, &["rev-parse", "HEAD^{tree}"])?;
        Ok(Some(NewCommit { parent: git.rev("HEAD^")?, base: tree.clone(), tree, commit: head }))
    }

    /// 정해진 커밋을 이 PC 에 맞추고 표식을 지운다. 거짓이면 그사이 사람이 커밋해 HEAD 가 이 커밋의 부모가 아니다.
    fn land(&self, made: &Made) -> Result<bool, PmError> {
        let head = self.git().rev("HEAD")?;
        if head.as_ref() != Some(&made.commit.commit) {
            if head != made.commit.parent {
                return Ok(false);
            }
            self.report_marked(&self.bring(&made.commit.commit, Some(&made.commit.base), &|_| true)?);
        }
        self.finish(made.renaming.as_ref())?;
        Ok(true)
    }

    /// 정해진 뒤에는 되돌릴 수 없다. 맞추지 못하면 알리고 표식을 남겨 다음 명령이 잇는다.
    fn or_later(&self, landed: Result<bool, PmError>, decided: &str) -> bool {
        landed.unwrap_or_else(|error| {
            self.note(format!("{decided} 이 PC 를 맞추지 못했다: {}. 다음 pm 명령이 이어서 맞춘다", reason(&error)));
            true
        })
    }

    /// 올리고 이 PC 를 맞춘다. 참이면 끝, 거짓이면 받았으니 다시 짠다. 거절되거나 다시 짜야 하면 `drop_mark` 로 표식을 지운다.
    fn send(&self, made: &Made, drop_mark: &dyn Fn() -> Result<(), PmError>) -> Result<bool, PmError> {
        let Dest::Push(up) = &made.dest else {
            let done = self.or_later(self.with_files(|| self.land(made)), "커밋했지만");
            if !done {
                drop_mark()?;
            }
            return Ok(done);
        };
        let commit = &made.commit.commit;
        self.point("before-push");
        let git = self.git();
        let pushed = push_commit(git, up, commit, Some(BOARD_GIT_TIMEOUT), &|text| self.note(text))?;
        if pushed == Pushed::Accepted {
            return Ok(self.accepted(made, up));
        }
        if pushed == Pushed::Unknown {
            let subject = git.text(None, &["log", "-1", "--format=%s", commit])?;
            return Err(stopped(format!(
                "올라갔는지 모른다: {subject}. 다음에 쓰는 pm 명령이 원격을 보고 이어 간다. 다시 부르기 전에 그 명령의 알림을 본다"
            )));
        }
        drop_mark()?;
        match pushed {
            Pushed::Unreachable(why) => return Err(stopped(format!("{}의 원격에 닿지 못했다. 바뀐 것은 없다 ({why})", self.name()))),
            Pushed::Refused(why) => return Err(stopped(format!("{}의 원격이나 push 훅이 거절했다. 바뀐 것은 없다 ({why})", self.name()))),
            Pushed::Behind | Pushed::Accepted | Pushed::Unknown => {}
        }
        let marked = self.with_files(|| self.receive(up, &|rel| made.own.contains(rel)))?;
        if marked.is_empty() { Ok(false) } else { Err(PmError::Reject(own_overlap_text(&marked))) }
    }

    /// 원격이 받아들였다. 이 PC 를 맞춘다.
    fn accepted(&self, made: &Made, up: &Upstream) -> bool {
        let landed = self.with_files(|| {
            if !self.land(made)? {
                self.report_marked(&self.receive(up, &|_| true)?);
                self.finish(made.renaming.as_ref())?;
            }
            Ok(true)
        });
        self.or_later(landed, "올라갔지만")
    }

    fn needs(&self, made: &Made) -> &'static str {
        if matches!(made.dest, Dest::Push(_)) { NEEDS_REMOTE } else { "" }
    }

    fn record<T>(&self, plan: &mut dyn FnMut(&mut Edits) -> Result<Planned<T>, PmError>) -> Result<Result<Recorded<T>, Exit>, PmError> {
        for _ in 0..TRIES {
            let prepared = self.with_files(|| {
                let prepared = self.prepare(plan)?;
                if let Prepared::Made(made, _) = &prepared {
                    self.mark(made, self.needs(made))?;
                }
                Ok(prepared)
            })?;
            match prepared {
                Prepared::Stop(exit) => return Ok(Err(exit)),
                Prepared::Same(done, pushed, renaming) => {
                    self.finish(renaming.as_ref())?;
                    return Ok(Ok(Recorded { done, commit: None, pushed, note: String::new() }));
                }
                Prepared::Made(made, done) => {
                    if self.send(&made, &|| self.unmark())? {
                        return Ok(Ok(Recorded::new(made, done)));
                    }
                }
            }
        }
        Err(ahead(self.name()))
    }
}

fn ahead(name: &str) -> PmError {
    stopped(format!("{name}의 원격이 계속 앞서 {TRIES}번 만에 멈췄다. 바뀐 것은 없다. 다시 부른다"))
}

fn not_writable(rel: &str, why: &str) -> PmError {
    stopped(format!("이 PC 에 쓸 수 없다: {rel} ({why})"))
}

fn same_entry(one: &Path, two: &Path) -> Result<bool, PmError> {
    let identity = |path: &Path| file_identity_nofollow(path).map_err(|error| io_error(error, path));
    Ok(identity(one)? == identity(two)?)
}

fn same_file(one: &Path, two: &Path) -> Result<bool, PmError> {
    Ok(raw(one)? == raw(two)?)
}

/// 폴더에 파일을 만들고 지울 수 있는가. Unix 는 권한만 묻는다.
#[cfg(unix)]
fn folder_writable(folder: &Path, during: impl Fn()) -> std::io::Result<()> {
    during();
    crate::unix_sys::access_write_dir(folder)
}

/// Windows 는 닫히면 지워지는 빈 파일을 만들어 본다. 도중에 끊겨도 남지 않는다.
#[cfg(windows)]
fn folder_writable(folder: &Path, during: impl Fn()) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const DELETE: u32 = 0x0001_0000;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    let probe = folder.join(format!(".pm-record-{}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).access_mode(GENERIC_WRITE | DELETE).custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    let held = options.open(probe)?;
    during();
    drop(held);
    Ok(())
}

/// 있는 파일을 바꿔 끼울 수 있는가. Unix 는 폴더의 권한이 정한다.
#[cfg(unix)]
fn replaceable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Windows 는 다른 프로그램이 공유하지 않고 연 파일을 바꾸지 못한다. 지우기 권한으로 열어 본다.
#[cfg(windows)]
fn replaceable(path: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE: u32 = 0x0001_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    if !std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return Ok(());
    }
    std::fs::OpenOptions::new().access_mode(DELETE).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path).map(|_| ())
}

/// 표식의 칸. 앞의 둘은 이름 바꾸기의 것이다. 정해진 뒤에는 표식을 통째로 바꾸고, 그 칸은 `rename` 이 정한다.
const RENAME_KEY: &str = "rename";
const HERE_KEY: &str = "here";

/// 표식의 글. 없으면 None.
pub(crate) fn marker_text(marker: &Path) -> Result<Option<String>, PmError> {
    match when_free(|| std::fs::read(marker)) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(error) if is_absent(&error) => Ok(None),
        Err(error) => Err(io_error(error, marker)),
    }
}

/// 이름 바꾸기가 남긴 표식인가. 깨진 표식은 아니라고 본다. 쓰는 명령이 `pending` 에서 그 까닭으로 멈춘다.
fn is_rename(marker: &Path) -> Result<bool, PmError> {
    let row = marker_text(marker)?.and_then(|text| pm_pycompat::pyjson::loads(&text).ok());
    Ok(row.is_some_and(|row| [RENAME_KEY, rename::DONE_KEY].iter().any(|key| row.get(key).is_some())))
}

fn pending(marker: &Path) -> Result<Option<Marker>, PmError> {
    let Some(text) = marker_text(marker)? else { return Ok(None) };
    let broken = || {
        let marker = display(marker);
        stopped(format!("앞 명령이 남긴 기록 표식이 깨졌다: {marker}. 이 파일을 지우고 다시 부른다. 원격이 받은 기록은 다음 받기가 가져온다"))
    };
    let row = pm_pycompat::pyjson::loads(&text).map_err(|_| broken())?;
    if [rename::FILES_KEY, rename::DONE_KEY].iter().any(|key| row.get(key).is_some()) {
        return Ok(None); // 저장소의 몫은 끝났다.
    }
    let text = |key: &str| match row.get(key) {
        Some(JValue::Str(text)) => Ok(text.clone()),
        _ => Err(broken()),
    };
    let renaming = match row.get(RENAME_KEY) {
        None => None,
        Some(_) => Some(Renaming { said: text(RENAME_KEY)?, here: row.get(HERE_KEY).map(|here| Here::from_json(here).ok_or_else(broken)).transpose()? }),
    };
    let left = Marker { commit: text("commit")?, base: text("base")?, needs: text("needs")?, renaming };
    if left.commit.len() < 7 || !left.commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(broken());
    }
    Ok(Some(left))
}

/// 저장소를 열고 앞 명령을 이은 뒤 `body` 를 돌린다. PM 홈 표식이 board 의 커밋을 조건으로 적었으면 board 를 먼저 잇는다. 이름 바꾸기를 이었으면
/// `body` 를 돌리지 않고 멈춘다.
fn locked<T>(ctx: &Ctx, place: Place, body: impl FnOnce(&Repo) -> Result<T, PmError>) -> Result<T, PmError> {
    let repo = Repo::open(ctx, place)?;
    if !repo.has_board && repo.pending()?.is_some_and(|left| left.needs.starts_with(NEEDS_BOARD)) {
        let board = Repo::open(ctx, Place::Board)?;
        return board.session(|| {
            let first = board.settle_first(None)?;
            repo.session(|| {
                let second = repo.settle_first(Some(&board))?;
                first.or(second).map_or(Ok(()), |said| Err(renamed_first(&said)))?;
                body(&repo)
            })
        });
    }
    repo.session(|| {
        let mut said = repo.settle_first(None)?;
        if repo.board && is_rename(&record_marker_file(&ctx.home, false))? {
            // 이름 바꾸기의 PM 홈 몫도 함께 끝낸다. 남기면 board 만 바뀐 채로 제 일을 하거나, 다음 명령이 한 번 더 멈춘다.
            let home = Repo::open(ctx, Place::Home)?;
            said = said.or(home.session(|| home.settle_first(Some(&repo)))?);
        }
        said.map_or(Ok(()), |said| Err(renamed_first(&said)))?;
        body(&repo)
    })
}

/// 끊긴 이름 바꾸기를 이어 끝내고 알릴 글을 준다. 정해졌는지 알 수 없으면 그대로 두고 None 이다. `ask_remote` 가 거짓이면 네트워크를 쓰지
/// 않고, 도는 명령을 기다리지도 않는다.
pub fn resume_rename(ctx: &Ctx, ask_remote: bool) -> Result<Option<String>, PmError> {
    if !is_rename(&record_marker_file(&ctx.home, true))? && !is_rename(&record_marker_file(&ctx.home, false))? {
        return Ok(None);
    }
    let settle = |repo: &Repo, board: Option<&Repo>| {
        let body = || repo.settle_rename(board, ask_remote);
        if ask_remote { repo.session(body).map(Some) } else { repo.session_now(body) }
    };
    let board = Repo::open(ctx, Place::Board)?;
    let first = match settle(&board, None)? {
        // board 를 정하지 못했으면 PM 홈도 둔다. 먼저 보면 조건이 맞지 않는다고 PM 홈의 몫을 버린다.
        None | Some(Settled::Unknown(_)) => return Ok(None),
        Some(Settled::Renamed(said)) => Some(said),
        Some(Settled::Clean) => None,
    };
    if !board.board {
        return Ok(first);
    }
    let second = match settle(&Repo::open(ctx, Place::Home)?, Some(&board))? {
        Some(Settled::Renamed(said)) => Some(said),
        _ => None,
    };
    Ok(first.or(second))
}

// ── 받기와 올리기의 가운데 (코드 저장소도 쓴다) ─────────────────────────────

/// git 폴더 안 파일의 자리.
fn git_file(git: Git<'_>, name: &str) -> Result<PathBuf, PmError> {
    Ok(git.root.join(git.text(None, &["rev-parse", "--git-path", name])?))
}

/// 원격을 받아 추적 ref 를 맞춘다. 안쪽 Err 는 닿지 못한 까닭이다. `prune` 이면 원격에서 지운 브랜치의 추적 ref 도 지운다. 추적 ref 의 잠금에 걸렸으면
/// 풀리기를 기다리거나 끊긴 git 이 남긴 것을 치우고 한 번 더 한다. 잠금은 보러 온 사이에 풀렸을 수도 있으므로 git 의 글로도 가른다.
pub(crate) fn fetch_upstream(git: Git<'_>, up: &Upstream, prune: bool, limit: Duration, note: &dyn Fn(String)) -> Result<Result<(), String>, PmError> {
    let (tracking, locked) = (up.tracking(), Cell::new(false));
    let mut args = vec!["fetch", "-q", "--no-recurse-submodules"];
    args.extend(prune.then_some("--prune"));
    args.push(&up.remote);
    let run = || -> Result<Result<(), String>, PmError> {
        Ok(match git.net(&args, limit)? {
            Net::Done(output) if output.code == 0 => Ok(()),
            Net::Done(output) => {
                locked.set(output.stderr.contains(&format!("{tracking}.lock")));
                Err(refusal_lines(&output.stderr))
            }
            Net::TimedOut(error) => Err(error.to_string()),
        })
    };
    match run()? {
        Ok(()) => Ok(Ok(())),
        Err(_) if unlock(git, &[&tracking], note)? || locked.get() => run(),
        Err(why) => Ok(Err(why)),
    }
}

/// 끊긴 git 이 남긴 ref 잠금을 치운다. git 은 ref 잠금을 몇 ms 만 잡으므로 3초 동안 그대로면 남은 것이다. 잠금이 없었으면 거짓.
fn unlock(git: Git<'_>, refs: &[&str], note: &dyn Fn(String)) -> Result<bool, PmError> {
    let look = |path: &Path| -> Result<Option<(std::time::SystemTime, (u64, u128))>, PmError> {
        let read = || Ok((std::fs::symlink_metadata(path)?.modified()?, file_identity_nofollow(path)?));
        match read() {
            Ok(seen) => Ok(Some(seen)),
            Err(error) if is_absent(&error) => Ok(None),
            Err(error) => Err(io_error(error, path)),
        }
    };
    let mut held = Vec::new();
    for name in refs {
        let path = git_file(git, &format!("{name}.lock"))?;
        if let Some(seen) = look(&path)? {
            held.push((path, seen));
        }
    }
    for _ in 0..LOCK_WAITS {
        let mut same = false;
        for (path, seen) in &held {
            same |= look(path)?.as_ref() == Some(seen);
        }
        if !same {
            break;
        }
        std::thread::sleep(LOCK_WAIT);
    }
    for (path, seen) in &held {
        if look(path)?.as_ref() == Some(seen) {
            crate::fs::force_unlink(path, true).map_err(fs_error)?;
            note(format!("끊긴 git 이 남긴 잠금 파일을 치웠다: {}", display(path)));
        }
    }
    Ok(!held.is_empty())
}

/// 올린 결과.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pushed {
    Accepted,
    /// 원격이 앞섰다. 추적 ref 는 이미 받은 것이다.
    Behind,
    /// 원격이나 push 훅이 거절했다.
    Refused(String),
    /// 올라갔는지 모른다.
    Unknown,
    Unreachable(String),
}

/// 커밋 하나를 `<커밋>:<merge_ref>` 로 올린다. 거절되거나 끊겼으면 다시 받아 가른다. `limit` 이 None 이면 끝날 때까지 기다린다.
pub(crate) fn push_commit(git: Git<'_>, up: &Upstream, commit: &str, limit: Option<Duration>, note: &dyn Fn(String)) -> Result<Pushed, PmError> {
    let refspec = format!("{commit}:{}", up.merge_ref);
    let pushed = git.net(&["push", "--porcelain", "--no-follow-tags", "--recurse-submodules=no", &up.remote, &refspec], limit)?;
    at(git.root, "after-push");
    let refused = match &pushed {
        Net::Done(output) if output.code == 0 => return Ok(Pushed::Accepted),
        // `--porcelain` 은 거절한 ref 의 줄을 표준 출력에 낸다.
        Net::Done(output) => Some(refusal_lines(&format!("{}\n{}", output.stderr, output.stdout))),
        Net::TimedOut(_) => None,
    };
    // 원격과 이야기했으면 표준 출력에 글이 있다(ref 줄이나 `Done`). 처음부터 닿지 못했으면 비어 있다.
    let talked = matches!(&pushed, Net::Done(output) if !output.stdout.trim().is_empty());
    let fetched = fetch_upstream(git, up, false, BOARD_GIT_TIMEOUT, note)?;
    let tracking = up.tracking();
    if fetched.is_ok() && git.contains(&tracking, commit)? {
        return Ok(Pushed::Accepted); // 받아들여진 뒤에 연결이 끊겼다.
    }
    let Some(refused) = refused.filter(|_| fetched.is_ok() || !talked) else { return Ok(Pushed::Unknown) };
    if let Err(why) = fetched {
        return Ok(Pushed::Unreachable(if refused.is_empty() { why } else { refused }));
    }
    let ahead = git.rev(&tracking)?.is_some() && !git.contains(commit, &tracking)?;
    Ok(if ahead { Pushed::Behind } else { Pushed::Refused(refused) })
}

// ── 부르는 함수 ─────────────────────────────────────────────────────────────

pub enum Planned<T> {
    Stop(Exit),
    Go { message: String, done: T },
}

/// `commit` 이 None 이면 바꿀 것이 없었다. `pushed` 가 거짓이면 커밋이 끝인 홈이고 `note` 가 출력 끝에 붙일 까닭이다(올렸으면 빈 글).
#[derive(Debug)]
pub struct Recorded<T> {
    pub done: T,
    pub commit: Option<String>,
    pub pushed: bool,
    pub note: String,
}

impl<T> Recorded<T> {
    fn new(made: Made, done: T) -> Recorded<T> {
        let commit = (!made.unsent).then_some(made.commit.commit);
        match made.dest {
            Dest::Push(_) => Recorded { done, commit, pushed: true, note: String::new() },
            Dest::Here(note) => Recorded { done, commit, pushed: false, note },
        }
    }
}

/// 기록 하나를 올린다. `plan` 은 원격이 앞서면 다시 불린다(작업 폴더에 쓰지 않고, 멈출 때의 글 말고는 출력하지 않는다). 올리지 못하면
/// `Err(PmError::Reject(글))` 이고 이 PC 와 원격이 부르기 전과 같다.
pub fn push_record<T>(ctx: &Ctx, place: Place, plan: &mut dyn FnMut(&mut Edits) -> Result<Planned<T>, PmError>)
    -> Result<Result<Recorded<T>, Exit>, PmError> {
    locked(ctx, place, |repo| repo.record(plan))
}

/// `push_record` 와 같되 `plan` 이 출력까지 하는 명령. 다시 불린 plan 의 출력이 겹치지 않도록 마지막 부름의 줄만 끝난 뒤에 낸다.
pub fn push_record_saying<T>(ctx: &Ctx, place: Place, plan: &mut dyn FnMut(&Ctx, &mut Edits) -> Result<Planned<T>, PmError>)
    -> Result<Result<Recorded<T>, Exit>, PmError> {
    let mut said = Vec::new();
    let result = push_record(ctx, place, &mut |edits| hold_lines(ctx, &mut said, |ctx| plan(ctx, edits)));
    say_lines(ctx, said);
    result
}

/// `push_board_and_home` 과 같되 plan 이 출력까지 한다. 마지막 부름의 줄만 끝난 뒤에 낸다.
pub fn push_board_and_home_saying<T>(ctx: &Ctx, board_plan: &mut dyn FnMut(&Ctx, &mut Edits) -> Result<Planned<T>, PmError>,
    home_plan: &mut dyn FnMut(&Ctx, &T, &mut Edits) -> Result<(), PmError>) -> Result<Result<Recorded<T>, Exit>, PmError> {
    let (mut said, mut home_said) = (Vec::new(), Vec::new());
    let result = push_board_and_home(
        ctx,
        &mut |edits| hold_lines(ctx, &mut said, |ctx| board_plan(ctx, edits)),
        &mut |done, edits| hold_lines(ctx, &mut home_said, |ctx| home_plan(ctx, done, edits)),
    );
    said.extend(home_said);
    say_lines(ctx, said);
    result
}

/// 출력기에 낼 줄. 앞이 참이면 표준 오류다.
pub(crate) type Lines = Vec<(bool, String)>;

/// `body` 가 낸 줄을 `said` 에 모은다. 앞서 모은 줄은 버린다.
pub(crate) fn hold_lines<T>(ctx: &Ctx, said: &mut Lines, body: impl FnOnce(&Ctx) -> T) -> T {
    let (out, captured) = crate::out::Out::capture();
    let done = body(&Ctx { home: ctx.home.clone(), cwd: ctx.cwd, env: ctx.env, git: ctx.git, out: &out, clock: ctx.clock });
    *said = captured.lines();
    done
}

pub(crate) fn say_lines(ctx: &Ctx, said: Lines) {
    for (error, line) in said {
        if error { ctx.out.err_line(&line) } else { ctx.out.line(&line) }
    }
}

/// board 와 PM 홈 문서를 함께 바꾸는 명령. `home` 은 board plan 의 `done` 을 받는다. board 를 떼지 않은 홈은 커밋 하나다. PM 홈 몫을 만들고
/// 쓸 수 있는지까지 본 뒤 board 를 올리므로, 어디서 끊겨도 두 저장소가 함께 새것이거나 함께 옛것이다.
pub fn push_board_and_home<T>(ctx: &Ctx, board_plan: &mut dyn FnMut(&mut Edits) -> Result<Planned<T>, PmError>,
    home_plan: &mut dyn FnMut(&T, &mut Edits) -> Result<(), PmError>) -> Result<Result<Recorded<T>, Exit>, PmError> {
    let board = Repo::open(ctx, Place::Board)?;
    if !board.board {
        return push_record(ctx, Place::Board, &mut |edits| {
            let planned = board_plan(edits)?;
            if let Planned::Go { done, .. } = &planned {
                home_plan(done, edits)?;
            }
            Ok(planned)
        });
    }
    let home = Repo::open(ctx, Place::Home)?;
    board.session(|| {
        let first = board.settle_first(None)?;
        home.session(|| {
            let second = home.settle_first(Some(&board))?;
            first.or(second).map_or(Ok(()), |said| Err(renamed_first(&said)))?;
            if let Dest::Push(up) = home.dest(None)? {
                if home.fetch(&up)?.is_ok() {
                    home.with_files(|| home.receive(&up, &|_| false))?;
                }
            }
            both(&board, &home, board_plan, home_plan)
        })
    })
}

/// PM 홈의 커밋 글에 적는 짝 board 커밋의 줄. 되돌릴 때 찾는다.
pub(crate) fn pair_line(board: &str) -> String {
    format!("{PAIR_HEAD}{board}")
}

pub(crate) const PAIR_HEAD: &str = "board ";

fn both<T>(board: &Repo, home: &Repo, board_plan: &mut dyn FnMut(&mut Edits) -> Result<Planned<T>, PmError>,
    home_plan: &mut dyn FnMut(&T, &mut Edits) -> Result<(), PmError>) -> Result<Result<Recorded<T>, Exit>, PmError> {
    let mut prepare_home = |done: &T, message: &str, tip: &str| {
        home.prepare(&mut |edits| {
            edits.board_tip = Some(tip.to_string());
            home_plan(done, edits)?;
            Ok(Planned::Go { message: format!("{message}\n\n{}", pair_line(tip)), done: () })
        })
    };
    for _ in 0..TRIES {
        let mut message = String::new();
        let prepared = board.with_files(|| {
            let first = board.prepare(&mut |edits| {
                let planned = board_plan(edits)?;
                if let Planned::Go { message: text, .. } = &planned {
                    message.clone_from(text);
                }
                Ok(planned)
            })?;
            let (first, done) = match first {
                Prepared::Stop(exit) => return Ok(Err(Err(exit))),
                Prepared::Same(done, pushed, renaming) => {
                    board.finish(renaming.as_ref())?;
                    return Ok(Err(Ok(Recorded { done, commit: None, pushed, note: String::new() })));
                }
                Prepared::Made(first, done) => (first, done),
            };
            let second = home.with_files(|| {
                let Prepared::Made(mut second, ()) = prepare_home(&done, &message, &first.commit.commit)? else { return Ok(None) };
                second.renaming = first.renaming.as_ref().map(|renaming| Renaming { said: renaming.said.clone(), here: None });
                home.mark(&second, &format!("{NEEDS_BOARD}{}", first.commit.commit))?;
                Ok(Some(second))
            })?;
            home.point("both:home-marked");
            board.mark(&first, board.needs(&first))?;
            Ok(Ok((first, done, second)))
        })?;
        let (first, done, second) = match prepared {
            Ok(made) => made,
            Err(ended) => return Ok(ended),
        };
        if !board.send(&first, &|| board.unmark().and_then(|()| home.unmark()))? {
            continue;
        }
        board.point("both:board-done");
        if let Some(second) = second {
            let left = send_home(home, second, &format!("{NEEDS_BOARD}{}", first.commit.commit), &mut || prepare_home(&done, &message, &first.commit.commit));
            if let Err(error) = left {
                home.note(format!("board 는 올라갔지만 PM 홈의 문서를 맞추지 못했다: {}. 다음에 PM 홈에 쓰는 명령이 잇는다", reason(&error)));
            }
        }
        return Ok(Ok(Recorded::new(first, done)));
    }
    Err(ahead(board.name()))
}

/// board 가 정해진 뒤의 PM 홈 몫. 올리지 못하면 커밋을 이 PC 에 남긴다(다음에 PM 홈에 쓰는 명령이 함께 올린다).
fn send_home(home: &Repo, mut made: Made, needs: &str, again: &mut dyn FnMut() -> Result<Prepared<()>, PmError>) -> Result<(), PmError> {
    for _ in 0..TRIES {
        // 표식은 이 몫을 이 PC 에 맞출 때까지 남긴다. 끊기면 다음 명령이 그 표식을 잇는다.
        match home.send(&made, &|| Ok(())) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(why) => {
                if home.with_files(|| home.land(&made))? {
                    home.note(format!("PM 홈은 이 PC 에 커밋까지 했다: {}. 다음에 PM 홈에 쓰는 명령이 함께 올린다", reason(&why)));
                    return Ok(());
                }
            }
        }
        made = match home.with_files(|| {
            let mut prepared = again()?;
            if let Prepared::Made(next, ()) = &mut prepared {
                next.renaming = made.renaming.take();
                home.mark(next, needs)?;
            }
            Ok(prepared)
        })? {
            Prepared::Made(made, ()) => made,
            _ => return home.unmark(),
        };
    }
    Err(ahead(home.name()))
}

/// fetch 하고 이 PC 를 맞춘다. 커밋이 끝인 홈은 할 일이 없다.
pub fn receive(ctx: &Ctx, place: Place) -> Result<(), PmError> {
    locked(ctx, place, |repo| {
        let Dest::Push(up) = repo.dest(None)? else { return Ok(()) };
        if let Err(why) = repo.fetch(&up)? {
            return Err(stopped(format!("{}의 원격에 닿지 못했다. 바뀐 것은 없다 ({why})", repo.name())));
        }
        repo.with_files(|| repo.receive(&up, &|_| false)).map(|_| ())
    })
}

/// `git status -uall` 에 보이는 파일. `among` 이 있으면 그 경로만.
pub fn changed_paths(ctx: &Ctx, place: Place, among: Option<&[PathBuf]>) -> Result<Vec<PathBuf>, PmError> {
    let repo = Repo::open(ctx, place)?;
    let edits = Edits::in_repo(&repo.root);
    let args = ["status", "--porcelain", "-z", "-uall", "--no-renames"];
    let out = match among {
        None => repo.git().accept(None, &args, &[0])?.stdout,
        Some(paths) => {
            let rels = paths.iter().map(|path| edits.rel(path)).collect::<Result<Vec<_>, _>>()?;
            repo.git().over_paths(None, &args, &rels)?
        }
    };
    Ok(parse_porcelain_z(&out).into_iter().map(|(_, rel)| repo.at(rel.trim_end_matches('/'))).collect())
}

/// HEAD 에 커밋된 그 파일의 글. 없으면(첫 커밋 앞 포함) None.
pub fn committed_text(ctx: &Ctx, place: Place, path: &Path) -> Result<Option<String>, PmError> {
    text_at(ctx, place, "HEAD", path)
}

/// 그 자리의 저장소의 폴더. PM 홈이 git 저장소의 뿌리인지도 본다.
pub(crate) fn git_at(ctx: &Ctx, place: Place) -> Result<PathBuf, PmError> {
    Ok(Repo::open(ctx, place)?.root)
}

/// 커밋 하나가 바꾼 파일의 앞뒤 글. 없던 파일의 앞과 지운 파일의 뒤는 None 이다.
pub(crate) struct FileChange {
    pub path: PathBuf,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// 커밋 하나가 바꾼 파일과 그 앞뒤의 블롭. 만들면 앞이, 지우면 뒤가 None 이다. board 포인터는 뺀다.
type ChangedBlobs = (PathBuf, Option<String>, Option<String>);

fn changed_blobs(repo: &Repo, commit: &str) -> Result<Vec<ChangedBlobs>, PmError> {
    let git = repo.git();
    let out = git.accept(None, &["diff-tree", "-r", "-z", "--no-renames", "--no-commit-id", "--ignore-submodules=all", commit], &[0])?.stdout;
    let mut found = Vec::new();
    let mut tokens = out.split('\0');
    while let (Some(meta), Some(rel)) = (tokens.next().filter(|meta| !meta.is_empty()), tokens.next()) {
        let fields: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let [old_mode, new_mode, old, new, status] = fields.as_slice() else {
            return Err(EngineError::new("값 오류", format!("diff-tree 출력을 읽지 못했다: {meta}")).into());
        };
        if [old_mode, new_mode].contains(&&POINTER_MODE) {
            continue;
        }
        let blob = |sha: &str, gone: bool| (!gone).then(|| sha.to_string());
        found.push((repo.at(rel), blob(old, *status == "A"), blob(new, *status == "D")));
    }
    Ok(found)
}

/// 커밋 하나가 바꾼 파일과 앞뒤의 글. git 은 `diff-tree` 한 번과 글마다 `cat-file` 한 번이다.
pub(crate) fn commit_changes(ctx: &Ctx, place: Place, commit: &str) -> Result<Vec<FileChange>, PmError> {
    let repo = Repo::open(ctx, place)?;
    let text = |blob: String| repo.git().accept(None, &["cat-file", "blob", &blob], &[0]).map(|output| output.stdout);
    let read = |(path, before, after): ChangedBlobs| Ok(FileChange { path, before: before.map(text).transpose()?, after: after.map(text).transpose()? });
    changed_blobs(&repo, commit)?.into_iter().map(read).collect()
}

/// 커밋 하나가 지운 파일과 만든 파일. git 은 `diff-tree` 한 번이다.
pub(crate) fn commit_moves(ctx: &Ctx, place: Place, commit: &str) -> Result<(Vec<PathBuf>, Vec<PathBuf>), PmError> {
    let changed = changed_blobs(&Repo::open(ctx, place)?, commit)?;
    let pick = |gone: bool| changed.iter().filter(|(_, before, after)| if gone { after.is_none() } else { before.is_none() }).map(|(path, ..)| path.clone()).collect();
    Ok((pick(true), pick(false)))
}

fn text_at(ctx: &Ctx, place: Place, commit: &str, path: &Path) -> Result<Option<String>, PmError> {
    let repo = Repo::open(ctx, place)?;
    let name = format!("{commit}:{}", Edits::in_repo(&repo.root).rel(path)?);
    let whole = repo.git().run(None, &["cat-file", "blob", &name])?;
    if whole.code == 0 {
        return Ok(Some(whole.stdout));
    }
    Ok(match repo.git().rev(&name)? {
        Some(blob) => Some(repo.git().accept(None, &["cat-file", "blob", &blob], &[0])?.stdout),
        None => None,
    })
}

/// 원격에 없는 커밋이 이 PC 에 있는가. 이 PC 가 마지막으로 받은 원격에서 보므로 오가지 않는다.
pub fn has_unsent(ctx: &Ctx, place: Place) -> Result<bool, PmError> {
    let repo = Repo::open(ctx, place)?;
    Ok(repo.unsent_head(&repo.dest(None)?)?.is_some())
}

/// 방금 받은 원격의 모습. 1.x 이전만 쓴다(v2.1.0 에서 다리와 함께 지운다).
pub(crate) struct RemoteView {
    pub root: PathBuf,
    tip: String,
    /// 원격의 파일.
    pub files: BTreeSet<PathBuf>,
    /// 이 PC 의 커밋과 원격이 갈라진 자리.
    pub base: Option<String>,
}

/// 원격을 받아 보기만 한다. 이 PC 의 파일과 커밋은 그대로다. 원격이 없거나 비었으면 None.
pub(crate) fn remote_view(ctx: &Ctx, place: Place) -> Result<Option<RemoteView>, PmError> {
    locked(ctx, place, |repo| {
        let Dest::Push(up) = repo.dest(None)? else { return Ok(None) };
        if let Err(why) = repo.fetch(&up)? {
            return Err(stopped(format!("{}의 원격에 닿지 못했다. 바뀐 것은 없다 ({why})", repo.name())));
        }
        let git = repo.git();
        let Some(tip) = git.rev(&up.tracking())? else { return Ok(None) };
        let out = git.accept(None, &["ls-tree", "-r", "-z", "--name-only", &tip], &[0])?.stdout;
        let found = git.accept(None, &["merge-base", "HEAD", &tip], &[0, 1, 128])?;
        let base = (found.code == 0).then(|| found.stdout.trim().to_string());
        Ok(Some(RemoteView { root: repo.root.clone(), files: out.split('\0').filter(|rel| !rel.is_empty()).map(|rel| repo.at(rel)).collect(), tip, base }))
    })
}

/// 이 PC 와 원격이 갈라진 자리에 그 파일이 있었는가.
pub(crate) fn in_base(ctx: &Ctx, place: Place, remote: &RemoteView, path: &Path) -> Result<bool, PmError> {
    Ok(match &remote.base {
        Some(base) => text_at(ctx, place, base, path)?.is_some(),
        None => false,
    })
}

/// 이 PC 나 원격의 커밋 가운데 그 파일이 `texts` 의 하나였던 때가 있는가. 줄 끝은 보지 않는다.
pub(crate) fn once_committed(ctx: &Ctx, place: Place, remote: &RemoteView, path: &Path, texts: &[&[u8]]) -> Result<bool, PmError> {
    let repo = Repo::open(ctx, place)?;
    let mut args = vec!["rev-list", "--full-history", &remote.tip];
    args.extend(repo.git().rev("HEAD")?.is_some().then_some("HEAD"));
    let rel = Edits::in_repo(&repo.root).rel(path)?;
    args.extend(["--", &rel]);
    let plain = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    for commit in repo.git().accept(None, &args, &[0])?.stdout.lines() {
        if text_at(ctx, place, commit, path)?.is_some_and(|text| texts.iter().any(|known| plain(known) == plain(text.as_bytes()))) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// HEAD 의 `folder` 아래에서 `words` 의 하나가 든 파일.
pub(crate) fn committed_with(ctx: &Ctx, place: Place, folder: &Path, words: &[String]) -> Result<Vec<PathBuf>, PmError> {
    let repo = Repo::open(ctx, place)?;
    if repo.git().rev("HEAD")?.is_none() {
        return Ok(Vec::new());
    }
    let rel = Edits::in_repo(&repo.root).rel(folder)?;
    let mut args = vec!["grep", "-l", "-z", "-F"];
    args.extend(words.iter().flat_map(|word| ["-e", word.as_str()]));
    args.extend(["HEAD", "--", &rel]);
    let out = repo.git().accept(None, &args, &[0, 1])?.stdout;
    Ok(out.split('\0').filter_map(|name| name.strip_prefix("HEAD:")).map(|rel| repo.at(rel)).collect())
}

/// 원격의 그 파일의 글. 없으면 None.
pub(crate) fn remote_text(ctx: &Ctx, place: Place, remote: &RemoteView, path: &Path) -> Result<Option<String>, PmError> {
    text_at(ctx, place, &remote.tip, path)
}

/// 올릴 원격의 브랜치와 이 PC 가 마지막으로 본 그 끝. 1.x 이전만 쓴다(v2.1.0 에서 다리와 함께 지운다).
pub(crate) struct RemoteTip {
    /// `origin/main` 꼴. 원격의 주소는 담지 않는다.
    pub branch: String,
    pub tracking: String,
    sha: Option<String>,
}

/// 커밋이 끝인 홈이면 None.
pub(crate) fn remote_tip(ctx: &Ctx, place: Place) -> Result<Option<RemoteTip>, PmError> {
    let repo = Repo::open(ctx, place)?;
    let Dest::Push(up) = repo.dest(None)? else { return Ok(None) };
    let tracking = up.tracking();
    let branch = tracking.strip_prefix("refs/remotes/").unwrap_or(&tracking).to_string();
    let sha = repo.git().rev(&tracking)?;
    Ok(Some(RemoteTip { branch, tracking, sha }))
}

/// 원격을 받아 보기만 한다. 이 PC 의 파일과 커밋은 그대로다.
pub(crate) fn fetch_only(ctx: &Ctx, place: Place) -> Result<(), PmError> {
    remote_view(ctx, place).map(|_| ())
}

/// 그 끝 뒤에 `to` 까지 있는 커밋의 수. 원격이 비어 있었으면 모두다.
pub(crate) fn commits_since(ctx: &Ctx, place: Place, tip: &RemoteTip, to: &str) -> Result<usize, PmError> {
    let repo = Repo::open(ctx, place)?;
    if repo.git().rev(to)?.is_none() {
        return Ok(0);
    }
    let mut args = vec!["rev-list", "--count", to];
    let from = tip.sha.as_ref().map(|sha| format!("^{sha}"));
    args.extend(from.as_deref());
    let count = repo.git().text(None, &args)?;
    count.parse().map_err(|_| PmError::Engine(EngineError::new("git 오류", format!("커밋의 수가 아니다: {count}"))))
}

/// 원격에 없는 커밋이 바꾼 파일. 1.x 이전만 쓴다(v2.1.0 에서 다리와 함께 지운다).
pub(crate) fn unsent_paths(ctx: &Ctx, place: Place) -> Result<Vec<PathBuf>, PmError> {
    let repo = Repo::open(ctx, place)?;
    let dest = repo.dest(None)?;
    let (Dest::Push(up), Some(_)) = (&dest, repo.unsent_head(&dest)?) else { return Ok(Vec::new()) };
    let args: &[&str] = match repo.git().rev(&up.tracking())? {
        Some(_) => &["diff", "--name-only", "-z", "--no-renames", &format!("{}...HEAD", up.tracking())],
        None => &["ls-files", "-z"],
    };
    let out = repo.git().accept(None, args, &[0])?.stdout;
    Ok(out.split('\0').filter(|rel| !rel.is_empty()).map(|rel| repo.at(rel)).collect())
}

/// 올라갔는지 모르거나 이 PC 를 못 맞춘 기록이 남았는가. 다음에 쓰는 명령이 잇는다.
pub fn record_pending(ctx: &Ctx, place: Place) -> Result<bool, PmError> {
    Ok(rename::left(&ctx.home)? || Repo::open(ctx, place)?.pending()?.is_some())
}

/// 이 PC 가 마지막으로 받은 원격에 있는 티켓 파일들. 커밋이 끝인 홈이면 HEAD 의 것이다.
pub struct SharedTickets {
    root: PathBuf,
    /// `tickets` 앞의 경로.
    base: String,
    place: &'static str,
    files: Vec<String>,
}

/// 원격을 오가지 않고 읽는다.
pub fn shared_tickets(ctx: &Ctx) -> Result<SharedTickets, PmError> {
    let repo = Repo::open(ctx, Place::Board)?;
    let (tip, place) = match repo.dest(None)? {
        Dest::Push(up) => (up.tracking(), "원격"),
        Dest::Here(_) => ("HEAD".to_string(), "커밋"),
    };
    let folder = scope_relpath(&repo.root, &tickets_dir(&ctx.home))?.unwrap_or_default();
    let mut files = Vec::new();
    if repo.git().rev(&tip)?.is_some() {
        let out = repo.git().accept(None, &["ls-tree", "-r", "-z", "--name-only", &tip, "--", &format!("{folder}/")], &[0])?.stdout;
        files = out.split('\0').map(str::to_string).collect();
    }
    Ok(SharedTickets { base: folder.strip_suffix("tickets").unwrap_or_default().to_string(), root: repo.root.to_path_buf(), place, files })
}

impl SharedTickets {
    /// 티켓이 거기에 한 번 있는가. 안쪽 `Err` 는 거절 글이다.
    pub fn require(&self, ctx: &Ctx, id: &str) -> Result<Result<(), String>, PmError> {
        let of_ticket = |rel: &&String| rel.strip_prefix(&self.base).is_some_and(|rel| ticket_status_in_tree(rel, id).is_some());
        let shared: Vec<PathBuf> = self.files.iter().filter(of_ticket).map(|rel| self.root.join(rel)).collect();
        let here = crate::ticket_store::ticket_files(&ctx.home, id)?.into_iter().map(|(_, path)| path).collect::<Vec<_>>();
        if let Some(twice) = [&shared, &here].into_iter().find(|paths| paths.len() > 1) {
            let listed = twice.iter().map(|path| crate::paths::rel_to_repo(&ctx.home, path)).collect::<Vec<_>>();
            return Ok(Err(format!("멈춤: {id} 의 파일이 둘 이상이다: {}", listed.join(", "))));
        }
        if shared.is_empty() {
            return Ok(Err(format!(
                "멈춤: {id} 은 {}에 없다. `pm board new` 로 만든 티켓이 아니다.\n내용을 옮겨 새로 만든다: `pm board new '<제목>' --task main`",
                self.place
            )));
        }
        Ok(Ok(()))
    }
}

/// 지금 올리는 커밋이 `pm` 이 만든 PM 홈 기록인가. PM 홈의 push 훅은 이 커밋을 바로 통과시킨다(훅의 lint 는 작업 폴더를 보는데 올리는
/// 글은 아직 거기에 없고, 다른 세션이 쓰던 문서 하나가 모든 기록을 막는다).
pub fn is_own_push(home: &pm_core::home::Home, commit: &str) -> Result<bool, PmError> {
    Ok(pending(&record_marker_file(home, false))?.is_some_and(|left| left.commit == commit))
}

#[cfg(test)]
#[path = "record_push_tests.rs"]
mod tests;
