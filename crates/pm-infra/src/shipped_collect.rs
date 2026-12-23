//! 출하 파일 모으기·확인·표 만들기 — 빌드 스크립트(`build.rs`, `#[path]` 로 넣음)와 이 crate 의 시험이 같은 파일을 쓴다.
//!
//! git 추적 목록(`git ls-files -s -z`, 한 번)으로 판 폴더 넷의 템플릿 파일과 판 manifest 가 뿌리에서 읽는 원본을 모으고
//! (`pm_core::shipped_rules`), 작업 트리 바이트를 읽어 sha256 을 단다. 뿌리 원본은 하나이고 판 폴더에 사본을 두지 않는다: 판마다의
//! 그 자리(`templates/<판>/<경로>`)는 뿌리 원본을 판 그리기(`pm_core::render_rules::template_copy_bytes`)로 만들어 표에 넣는다.
//! 표 3.1(설계)의 조건 하나라도 맞으면 첫 실패의 글로 끝난다.
//! 차례는 키 바이트 차례와 sha256 글 차례로만 정한다(폴더 나열 차례·OS·체크아웃 자리에 기대지 않는다). git 은 물려받은 환경에서
//! `GIT_` 로 시작하는 변수를 지우고 부른다. 이 파일은 `std` 와 `pm_core` 만 쓴다.

use pm_core::install_rules::HARNESS_TEMPLATE_DIRS;
use pm_core::manifest_rules::{manifest_owner_index, parse_manifest_text, remap_to_dest, source_root_rel, ManifestEntry};
use pm_core::render_rules::template_copy_bytes;
use pm_core::sha256::sha256_hex;
use pm_core::shipped_rules::{
    is_engine_copy, is_template_file, is_under, root_sources, shipped_sources, template_dirs, template_key, template_rel,
    template_skill_name, uncovered_adapter_files, unknown_placeholders, TEMPLATES_DIR, TEMPLATE_MANIFEST_REL,
};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

const GIT: &str = "git";
const GIT_ENV_PREFIX: &str = "GIT_";
const REGULAR_MODE: &str = "100644";
const EXECUTABLE_MODE: &str = "100755";
const SYMLINK_MODE: &str = "120000";
const GITLINK_MODE: &str = "160000";
const MERGED_STAGE: &str = "0";
/// git 열거 실패(B10) 글의 머리.
const ENUMERATE_FAILED: &str = "git 으로 출하 파일을 열거하지 못했다: ";
/// git 을 찾지 못하거나 저장소가 아닐 때 B10 글 끝에 붙이는 안내.
const CHECKOUT_HINT: &str = " — 출하 파일은 git 추적 목록으로 모으므로 git 을 PATH 에 두고 git checkout 의 저장소 맨 위에서 빌드하라";
/// 내용 파일을 두는 `OUT_DIR` 아래 폴더와 표 파일 이름.
pub(crate) const CONTENT_DIR: &str = "shipped";
pub(crate) const TABLE_FILE: &str = "shipped.rs";

/// 모으기 실패 — 글은 빌드 실패 줄(`출하 파일 넣기 실패: <글>`)의 `<글>` 이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CollectError(pub(crate) String);

impl fmt::Display for CollectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn fail<T>(message: impl Into<String>) -> Result<T, CollectError> {
    Err(CollectError(message.into()))
}

/// 모은 결과 — 키 → (sha256, 실행 권한), sha256 → 바이트, cargo 가 다시 빌드할 조건 경로.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Collected {
    pub(crate) files: BTreeMap<String, (String, bool)>,
    pub(crate) contents: BTreeMap<String, Vec<u8>>,
    pub(crate) rerun: Vec<PathBuf>,
}

/// git 추적 항목 하나(stage 0).
struct TrackedEntry {
    mode: String,
    key: String,
}

/// 물려받은 환경(이름, 값).
type Inherited = [(OsString, OsString)];

/// git 실행·저장소 확인 실패(B10) — 까닭 뒤에 git checkout 에서 빌드하라는 안내를 붙인다.
fn checkout_failure<T>(reason: impl fmt::Display) -> Result<T, CollectError> {
    fail(format!("{ENUMERATE_FAILED}{reason}{CHECKOUT_HINT}"))
}

/// 끝난 git 의 종료 상태 글(종료 코드는 수, 신호로 끝나 코드가 없으면 그 사실).
fn exit_text(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("종료 코드 {code}"),
        None => "신호로 끝남(종료 코드 없음)".to_string(),
    }
}

/// 물려받은 환경에서 `GIT_` 변수를 지운 `git -C <뿌리> …` 를 돌려 표준 출력을 받는다. 실패는 B10 글이다.
fn git_output(root: &Path, inherited: &Inherited, args: &[&str]) -> Result<Vec<u8>, CollectError> {
    let mut command = Command::new(GIT);
    command.arg("-C").arg(root).args(args).env_clear();
    command.envs(inherited.iter().filter(|(name, _)| !name.to_string_lossy().starts_with(GIT_ENV_PREFIX)).cloned());
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => return checkout_failure(format!("git 을 실행할 수 없다({error})")),
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return checkout_failure(format!(
            "git {} {}: {}",
            args.first().copied().unwrap_or_default(),
            exit_text(output.status),
            stderr.trim()
        ));
    }
    Ok(output.stdout)
}

/// 뿌리가 저장소 맨 위인지 보고 git index 파일 경로를 얻는다(바깥 저장소 안에 풀린 소스를 그 저장소 목록으로 읽지 않는다).
fn index_path(root: &Path, inherited: &Inherited) -> Result<PathBuf, CollectError> {
    let stdout = git_output(root, inherited, &["rev-parse", "--show-cdup", "--git-path", "index"])?;
    let text = String::from_utf8_lossy(&stdout);
    let lines: Vec<&str> = text.lines().collect();
    let [cdup, index] = lines.as_slice() else {
        return checkout_failure(format!("rev-parse 출력 꼴이 다르다({text:?})"));
    };
    if !cdup.is_empty() {
        return checkout_failure(format!("뿌리가 저장소 맨 위가 아니다(show-cdup {cdup})"));
    }
    let index = PathBuf::from(index);
    Ok(if index.is_absolute() { index } else { root.join(index) })
}

/// `ls-files -s -z` 기록(`<mode> <object> <stage>\t<path>\0`)을 나눈다.
fn tracked_entries(stdout: &[u8]) -> Result<Vec<TrackedEntry>, CollectError> {
    let mut entries = Vec::new();
    for record in stdout.split(|byte| *byte == 0).filter(|record| !record.is_empty()) {
        let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
            return fail("git 으로 출하 파일을 열거하지 못했다: ls-files 기록 칸이 다르다");
        };
        let (head, path) = (&record[..tab], &record[tab + 1..]);
        let head = String::from_utf8_lossy(head);
        let fields: Vec<&str> = head.split(' ').collect();
        let [mode, _object, stage] = fields.as_slice() else {
            return fail(format!("git 으로 출하 파일을 열거하지 못했다: ls-files 기록 칸이 다르다({head})"));
        };
        let Ok(key) = String::from_utf8(path.to_vec()) else {
            return fail(format!("UTF-8 이 아닌 경로: {}", path.escape_ascii()));
        };
        if *stage != MERGED_STAGE {
            return fail(format!("git 으로 출하 파일을 열거하지 못했다: 병합 중인 항목(stage {stage}): {key}"));
        }
        entries.push(TrackedEntry { mode: mode.to_string(), key });
    }
    Ok(entries)
}

/// 판 manifest 를 작업 트리에서 읽는다(B4).
fn read_template_manifest(root: &Path, template_dir: &str) -> Result<Vec<ManifestEntry>, CollectError> {
    let rel = template_key(template_dir, TEMPLATE_MANIFEST_REL);
    let bytes = std::fs::read(root.join(&rel)).or_else(|error| fail(format!("{rel}: {error}")))?;
    match String::from_utf8(bytes) {
        Ok(text) => Ok(parse_manifest_text(&text.replace("\r\n", "\n").replace('\r', "\n"))),
        Err(_) => fail(format!("{rel}: UTF-8 이 아니다")),
    }
}

/// 넣을 항목인가 — 판 폴더의 템플릿 파일이거나 뿌리 원본 아래.
fn is_shipped_key(key: &str, dirs: &[&str], roots: &[String]) -> bool {
    dirs.iter().any(|dir| template_rel(key, dir).is_some_and(is_template_file)) || roots.iter().any(|source| is_under(key, source))
}

/// index mode 와 작업 트리 항목을 보고 실행 권한을 낸다(B3).
fn executable_of(root: &Path, entry: &TrackedEntry) -> Result<bool, CollectError> {
    let executable = match entry.mode.as_str() {
        REGULAR_MODE => false,
        EXECUTABLE_MODE => true,
        SYMLINK_MODE => return fail(format!("링크는 넣지 않는다: {}", entry.key)),
        GITLINK_MODE => return fail(format!("gitlink 는 넣지 않는다: {}", entry.key)),
        _ => return fail(format!("일반 파일이 아니다: {}", entry.key)),
    };
    match std::fs::symlink_metadata(root.join(&entry.key)) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(executable),
        Ok(_) => fail(format!("일반 파일이 아니다: {}", entry.key)),
        Err(error) => fail(format!("{}: {error}", entry.key)),
    }
}

/// 작업 트리에서 읽은 추적 출하 파일 — 키 → (바이트, 실행 권한).
type TrackedFiles = BTreeMap<String, (Vec<u8>, bool)>;

/// 행의 원본이 뿌리(판 폴더와 엔진 사본 자리 밖)면 그 경로.
fn root_source(entry: &ManifestEntry) -> Option<String> {
    let source = source_root_rel(entry).replace('\\', "/");
    (!is_engine_copy(&source) && !is_under(&source, TEMPLATES_DIR)).then_some(source)
}

/// 판마다 뿌리 원본 행이 소유한 자리의 키를 뿌리 바이트로 만든다(키, 바이트, 뿌리 키의 실행 권한). 추적 판 파일의 소유 행이 뿌리 원본
/// 행이면(뿌리에 같은 이름이 없어도) 실패한다: 설치 때만 깔리고 갱신에서 빠진다. 스킬 이름표는 추적 키와 만든 키의
/// 합에서 뽑는다(실행 때 이름표와 같은 규칙).
fn derived_template_files(manifests: &[(&str, Vec<ManifestEntry>)], tracked: &TrackedFiles) -> Result<Vec<(String, Vec<u8>, bool)>, CollectError> {
    let mut planned = Vec::new();
    for (dir, entries) in manifests {
        let roots: Vec<Option<String>> = entries.iter().map(root_source).collect();
        for key in tracked.keys() {
            let owner = template_rel(key, dir).and_then(|rel| manifest_owner_index(entries, rel, false));
            if owner.is_some_and(|index| roots[index].is_some()) {
                return fail(format!("뿌리 원본의 판 사본이 남아 있다(원본은 뿌리 하나): {key}"));
            }
        }
        for (index, (entry, source)) in entries.iter().zip(&roots).enumerate() {
            let Some(source) = source else { continue };
            for (source_key, (bytes, executable)) in tracked.iter().filter(|(key, _)| is_under(key, source)) {
                let dest = remap_to_dest(source_key, source, &entry.path);
                if manifest_owner_index(entries, &dest, false) != Some(index) || !is_template_file(&dest) {
                    continue;
                }
                planned.push((template_key(dir, &dest), dest, *dir, entry, source_key, bytes, *executable));
            }
        }
    }
    let keys = tracked.keys().chain(planned.iter().map(|(key, ..)| key));
    let skill_names: Vec<String> = keys.filter_map(|key| template_skill_name(key)).collect::<BTreeSet<_>>().into_iter().map(str::to_string).collect();
    planned
        .iter()
        .map(|(key, dest, dir, entry, source_key, bytes, executable)| {
            match template_copy_bytes(entry, dest, source_key, dir, bytes, &skill_names) {
                Ok(drawn) => Ok((key.clone(), drawn, *executable)),
                Err(error) => fail(format!("{key}: {error}")),
            }
        })
        .collect()
}

/// 이 프로세스 환경으로 출하 파일을 모으고 확인한다.
pub(crate) fn collect(root: &Path) -> Result<Collected, CollectError> {
    collect_with_env(root, &std::env::vars_os().collect::<Vec<_>>())
}

/// 물려받은 환경을 받아 출하 파일을 모으고 확인한다(git 은 그 환경에서 `GIT_` 변수를 지우고 부른다).
fn collect_with_env(root: &Path, inherited: &Inherited) -> Result<Collected, CollectError> {
    let dirs = template_dirs();
    let mut manifests: Vec<(&str, Vec<ManifestEntry>)> = Vec::new();
    for (harness, names) in HARNESS_TEMPLATE_DIRS {
        for name in names {
            if !root.join(TEMPLATES_DIR).join(name).is_dir() {
                return fail(format!("등록 하네스 {harness} 의 판 폴더가 없다: {TEMPLATES_DIR}/{name}"));
            }
        }
    }
    for dir in &dirs {
        manifests.push((dir, read_template_manifest(root, dir)?));
    }
    let mut roots: Vec<String> = Vec::new();
    for (_, entries) in &manifests {
        for source in root_sources(entries) {
            if !roots.contains(&source) {
                roots.push(source);
            }
        }
    }
    let index = index_path(root, inherited)?;
    let mut args: Vec<String> = ["ls-files", "-s", "-z", "--"].map(str::to_string).to_vec();
    args.extend(dirs.iter().map(|dir| format!(":(literal){TEMPLATES_DIR}/{dir}")));
    args.extend(roots.iter().map(|source| format!(":(literal){source}")));
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let tracked = tracked_entries(&git_output(root, inherited, &arg_refs)?)?;
    let kept: Vec<&TrackedEntry> = tracked.iter().filter(|entry| is_shipped_key(&entry.key, &dirs, &roots)).collect();
    let mut executables = BTreeMap::new();
    for entry in &kept {
        executables.insert(entry.key.clone(), executable_of(root, entry)?);
    }
    for (dir, entries) in &manifests {
        let rels: Vec<&str> = kept.iter().filter_map(|entry| template_rel(&entry.key, dir)).collect();
        if rels.is_empty() {
            return fail(format!("판 폴더에 출하 파일이 없다: {TEMPLATES_DIR}/{dir}"));
        }
        for (source, target_owned) in shipped_sources(entries) {
            if !target_owned && !kept.iter().any(|entry| is_under(&entry.key, &source)) {
                return fail(format!("추적 파일이 없는 출하 원본 {source} ({TEMPLATES_DIR}/{dir} manifest)"));
            }
        }
        if let Some(rel) = uncovered_adapter_files(dir, &rels, entries).first() {
            return fail(format!("manifest 에 없는 하네스별 판 파일: {}", template_key(dir, rel)));
        }
    }
    let mut sources = TrackedFiles::new();
    for (key, executable) in executables {
        let bytes = std::fs::read(root.join(&key)).or_else(|error| fail(format!("{key}: {error}")))?;
        sources.insert(key, (bytes, executable));
    }
    let derived = derived_template_files(&manifests, &sources)?;
    let mut files = BTreeMap::new();
    let mut contents = BTreeMap::new();
    for (key, bytes, executable) in sources.into_iter().map(|(key, (bytes, executable))| (key, bytes, executable)).chain(derived) {
        if let Ok(text) = std::str::from_utf8(&bytes) {
            let unknown = unknown_placeholders(text);
            if !unknown.is_empty() {
                let shown = unknown.iter().map(|name| format!("{{{{{name}}}}}")).collect::<Vec<_>>().join(", ");
                return fail(format!("알 수 없는 자리 표시 {shown}: {key}"));
            }
        }
        let sha = sha256_hex(&bytes);
        files.insert(key, (sha.clone(), executable));
        contents.insert(sha, bytes);
    }
    let mut rerun = vec![root.join(TEMPLATES_DIR)];
    rerun.extend(roots.iter().map(|source| root.join(source)));
    rerun.push(index);
    Ok(Collected { files, contents, rerun })
}

/// 실행 파일에 넣는 표(`OUT_DIR/shipped.rs`)의 글 — 키는 Rust 글 표기(`{:?}`)라 어떤 글자도 그대로 실린다.
pub(crate) fn table_source(collected: &Collected) -> String {
    let numbers: BTreeMap<&str, usize> = collected.contents.keys().enumerate().map(|(index, sha)| (sha.as_str(), index)).collect();
    let mut out = String::from("// 빌드 스크립트가 만든 출하 파일 표. CONTENTS 는 sha256 글 차례, FILES 는 키 바이트 차례.\n");
    out.push_str(&format!("pub(crate) static CONTENTS: [(&str, &[u8]); {}] = [\n", collected.contents.len()));
    for sha in collected.contents.keys() {
        out.push_str(&format!("    (\"{sha}\", include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{CONTENT_DIR}/{sha}\"))),\n"));
    }
    out.push_str("];\n");
    out.push_str(&format!("pub(crate) static FILES: [(&str, usize, bool); {}] = [\n", collected.files.len()));
    for (key, (sha, executable)) in &collected.files {
        out.push_str(&format!("    ({key:?}, {}, {executable}),\n", numbers[sha.as_str()]));
    }
    out.push_str("];\n");
    out
}

/// 표와 내용 파일을 `out_dir` 에 쓴다.
pub(crate) fn write_out(collected: &Collected, out_dir: &Path) -> std::io::Result<()> {
    let content_dir = out_dir.join(CONTENT_DIR);
    std::fs::create_dir_all(&content_dir)?;
    for (sha, bytes) in &collected.contents {
        std::fs::write(content_dir.join(sha), bytes)?;
    }
    std::fs::write(out_dir.join(TABLE_FILE), table_source(collected))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tempdir::TempDir;

    /// 작은 출하 저장소 — 판 넷(manifest, 뿌리 문서)과 뿌리 원본 `.gitattributes`, claude_code 의 `@source` 카드 폴더.
    struct Fixture {
        dir: TempDir,
    }

    const BASE_FILES: [(&str, &str); 11] = [
        (".gitattributes", "* text=auto\n"),
        ("templates/claude_code/.project_manager/engine.manifest", "# 판\n.gitattributes\n.claude/agents @render @source=templates/claude_code/.claude/agents\n.claude/run.sh @source=templates/claude_code/.claude/run.sh\n"),
        ("templates/claude_code/.claude/agents/a.md", "name: {{PROJECT_NAME}}\n"),
        ("templates/claude_code/CLAUDE.md", "claude\n"),
        ("templates/claude_code/.claude/run.sh", "#!/bin/sh\n"),
        ("templates/codex/.project_manager/engine.manifest", ".gitattributes\n"),
        ("templates/codex/AGENTS.md", "codex {{PROTECTED_PATHS}}\n"),
        ("templates/opencode/.project_manager/engine.manifest", ".gitattributes\n"),
        ("templates/opencode/AGENTS.md", "opencode\n"),
        ("templates/agy/.project_manager/engine.manifest", ".gitattributes\n"),
        ("templates/agy/AGENTS.md", "agy\n"),
    ];

    const EXECUTABLE_FIXTURE: &str = "templates/claude_code/.claude/run.sh";

    impl Fixture {
        /// `files` 를 그 차례로 쓰고 모두 추적시킨 저장소(실행 권한은 `run.sh` 하나).
        fn with(files: &[(&str, &str)]) -> Fixture {
            let fixture = Fixture { dir: TempDir::new() };
            fixture.git(&["init", "-q"]);
            fixture.git(&["config", "user.name", "synth"]);
            fixture.git(&["config", "user.email", "synth@example.com"]);
            for (rel, text) in files {
                fixture.write(rel, text.as_bytes());
            }
            fixture.git(&["add", "-A"]);
            if files.iter().any(|(rel, _)| *rel == EXECUTABLE_FIXTURE) {
                fixture.git(&["update-index", "--chmod=+x", EXECUTABLE_FIXTURE]);
            }
            fixture
        }

        fn new() -> Fixture {
            Fixture::with(&BASE_FILES)
        }

        fn root(&self) -> &Path {
            self.dir.path()
        }

        fn write(&self, rel: &str, bytes: &[u8]) {
            let path = self.root().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }

        fn git(&self, args: &[&str]) -> String {
            let mut command = Command::new(GIT);
            command.arg("-C").arg(self.root()).args(args);
            for (name, _) in std::env::vars_os() {
                if name.to_string_lossy().starts_with(GIT_ENV_PREFIX) {
                    command.env_remove(name);
                }
            }
            let output = command.output().unwrap();
            assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
            String::from_utf8(output.stdout).unwrap()
        }

        fn collect(&self) -> Result<Collected, CollectError> {
            collect(self.root())
        }

        fn error(&self) -> String {
            match self.collect() {
                Err(error) => error.0,
                Ok(collected) => panic!("실패해야 한다: {:?}", collected.files.keys().collect::<Vec<_>>()),
            }
        }

        /// 경로를 index 에 mode 로 올린다(작업 트리 파일은 일반 파일 그대로).
        fn index_mode(&self, rel: &str, mode: &str) {
            self.write(rel, b"materialized as a regular file\n");
            let blob = self.git(&["hash-object", "-w", rel]).trim().to_string();
            self.git(&["update-index", "--add", "--cacheinfo", &format!("{mode},{blob},{rel}")]);
        }
    }

    /// `BASE_FILES` 의 뿌리 `.gitattributes` 로 만든 판 키 셋을 더한 표의 키(바이트 차례).
    fn base_keys() -> Vec<String> {
        let derived = ["claude_code", "codex", "opencode", "agy"].map(|dir| format!("templates/{dir}/.gitattributes"));
        BASE_FILES.iter().map(|(rel, _)| rel.to_string()).chain(derived).collect::<BTreeSet<_>>().into_iter().collect()
    }

    /// 같은 내용을 다른 폴더에 다른 만든 차례로 둔 두 저장소의 표 바이트가 같고, 실행 권한은 index mode 를 따른다.
    #[test]
    fn same_tree_in_two_places_gives_same_table() {
        let first = Fixture::new();
        let mut reversed = BASE_FILES;
        reversed.reverse();
        let second = Fixture::with(&reversed);
        let (one, two) = (first.collect().unwrap(), second.collect().unwrap());
        assert_eq!(table_source(&one), table_source(&two));
        assert_eq!(one.contents, two.contents);
        let keys: Vec<&str> = one.files.keys().map(String::as_str).collect();
        assert_eq!(keys, base_keys());
        assert!(one.files["templates/claude_code/.claude/run.sh"].1 && !one.files[".gitattributes"].1);
        assert!(one.rerun.iter().any(|path| path.ends_with("index")));
    }

    /// 추적하지 않는 파일과 git 이 무시하는 파일은 넣지 않는다.
    #[test]
    fn untracked_and_ignored_files_are_not_embedded() {
        let fixture = Fixture::new();
        let before = table_source(&fixture.collect().unwrap());
        fixture.write(".gitignore", b"templates/codex/.project_manager/.local/\n");
        fixture.write("templates/codex/.project_manager/.local/observations.jsonl", b"{}\n");
        fixture.write("templates/codex/notes.txt", b"local\n");
        assert_eq!(table_source(&fixture.collect().unwrap()), before);
    }

    /// 물려받은 `GIT_DIR`·`GIT_INDEX_FILE` 이 다른 저장소를 가리켜도 표가 같다.
    #[test]
    fn git_env_is_ignored() {
        let fixture = Fixture::new();
        let other = Fixture::with(&[("templates/claude_code/other.md", "other\n")]);
        let mut inherited: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        inherited.push((OsString::from("GIT_DIR"), other.root().join(".git").into_os_string()));
        inherited.push((OsString::from("GIT_INDEX_FILE"), other.root().join(".git").join("index").into_os_string()));
        let with_env = collect_with_env(fixture.root(), &inherited).unwrap();
        assert_eq!(table_source(&with_env), table_source(&fixture.collect().unwrap()));
    }

    /// 추적돼 있어도 의존 설치물·낡은 바이트코드·판 맨 위 README 는 넣지 않는다(Python
    /// `test_tracked_source_inventory_still_applies_policy_exclusions`, R6-04 가 넘김).
    #[test]
    fn tracked_policy_exclusions_are_not_embedded() {
        let fixture = Fixture::new();
        for rel in ["node_modules/pkg.js", "__pycache__/stale.pyc", "README.md", "kept.txt", "a/README.md"] {
            fixture.write(&format!("templates/codex/{rel}"), b"tracked\n");
        }
        fixture.git(&["add", "-A"]);
        let keys: Vec<String> = fixture.collect().unwrap().files.into_keys().filter(|key| key.starts_with("templates/codex/")).collect();
        assert_eq!(keys, ["templates/codex/.gitattributes", "templates/codex/.project_manager/engine.manifest", "templates/codex/AGENTS.md", "templates/codex/a/README.md", "templates/codex/kept.txt"]);
    }

    /// 뿌리 원본 행의 판 키는 뿌리 바이트로 만든다: `@render` 행은 그 판의 호출 표기와 평탄 명령으로, 아닌 행은 바이트 그대로. 실행 권한은
    /// 뿌리 키를 따르고, 더 구체적인 행이 가진 자리는 그 행의 것이다.
    #[test]
    fn root_sources_make_the_template_keys() {
        let fixture = Fixture::new();
        fixture.write("templates/codex/.project_manager/engine.manifest", b".gitattributes\n.project_manager/wiki/role.md\n.agents/skills @render @source=.claude/skills\n.agents/skills/pm-y/SKILL.md @source=templates/codex/.agents/skills/pm-y/SKILL.md\n");
        fixture.write("templates/opencode/.project_manager/engine.manifest", b".gitattributes\n.claude/skills @render\n.opencode/command/pm-x.md @render @source=.claude/skills/pm-x/SKILL.md\n");
        let card = "`/pm-x` `/pm-y` {{PROJECT_NAME}} [references/operational-details.md](references/operational-details.md)\n";
        fixture.write(".claude/skills/pm-x/SKILL.md", card.as_bytes());
        fixture.write(".claude/skills/pm-x/run.sh", b"#!/bin/sh\n");
        fixture.write(".claude/skills/pm-y/SKILL.md", b"root\n");
        fixture.write("templates/codex/.agents/skills/pm-y/SKILL.md", b"codex own\n");
        fixture.write(".project_manager/wiki/role.md", b"`/pm-x`\n");
        fixture.git(&["add", "-A"]);
        fixture.git(&["update-index", "--chmod=+x", ".claude/skills/pm-x/run.sh"]);
        let collected = fixture.collect().unwrap();
        let text = |key: &str| String::from_utf8(collected.contents[&collected.files[key].0].clone()).unwrap();
        assert_eq!(text("templates/codex/.agents/skills/pm-x/SKILL.md"), card.replace("/pm-x`", "$pm-x`").replace("/pm-y`", "$pm-y`"));
        assert_eq!(text("templates/codex/.agents/skills/pm-y/SKILL.md"), "codex own\n");
        assert_eq!(text("templates/codex/.project_manager/wiki/role.md"), "`/pm-x`\n");
        assert_eq!(text("templates/opencode/.claude/skills/pm-x/SKILL.md"), card);
        assert!(text("templates/opencode/.opencode/command/pm-x.md").contains("](../../.claude/skills/pm-x/references/operational-details.md)"));
        assert!(collected.files["templates/codex/.agents/skills/pm-x/run.sh"].1 && !collected.files["templates/codex/.agents/skills/pm-x/SKILL.md"].1);
        assert!(!collected.files.contains_key("templates/claude_code/.project_manager/wiki/role.md"));
    }

    /// 만든 판 키 자리에 추적 파일이 남으면 실패한다(출하 원본은 뿌리 하나).
    #[test]
    fn leftover_template_copy_fails() {
        let fixture = Fixture::new();
        fixture.write("templates/codex/.gitattributes", b"* text=auto\n");
        fixture.git(&["add", "-A"]);
        assert_eq!(fixture.error(), "뿌리 원본의 판 사본이 남아 있다(원본은 뿌리 하나): templates/codex/.gitattributes");
        // 뿌리에 짝이 없는 이름도 같다.
        let fixture = Fixture::new();
        fixture.write("templates/codex/.project_manager/engine.manifest", b".gitattributes\n.agents/skills @render @source=.claude/skills\n");
        fixture.write(".claude/skills/pm-x/SKILL.md", b"root\n");
        fixture.write("templates/codex/.agents/skills/pm-y/SKILL.md", b"extra\n");
        fixture.git(&["add", "-A"]);
        assert_eq!(fixture.error(), "뿌리 원본의 판 사본이 남아 있다(원본은 뿌리 하나): templates/codex/.agents/skills/pm-y/SKILL.md");
    }

    /// B1: 추적 파일을 작업 트리에서 읽지 못하면 실패.
    #[test]
    fn deleted_tracked_file_fails() {
        let fixture = Fixture::new();
        std::fs::remove_file(fixture.root().join("templates/codex/AGENTS.md")).unwrap();
        assert!(fixture.error().starts_with("templates/codex/AGENTS.md: "), "{}", fixture.error());
    }

    /// B2: UTF-8 이 아닌 경로.
    #[cfg(unix)]
    #[test]
    fn non_utf8_path_fails() {
        use std::os::unix::ffi::OsStrExt;
        let fixture = Fixture::new();
        let name = std::ffi::OsStr::from_bytes(b"templates/codex/bad\xff.txt");
        std::fs::write(fixture.root().join(name), b"x\n").unwrap();
        fixture.git(&["add", "-A"]);
        assert_eq!(fixture.error(), "UTF-8 이 아닌 경로: templates/codex/bad\\xff.txt");
    }

    /// B3: index mode 120000·160000 항목은 작업 트리가 일반 파일이어도 실패.
    #[test]
    fn special_index_mode_fails() {
        for (mode, message) in [("120000", "링크는 넣지 않는다"), ("160000", "gitlink 는 넣지 않는다")] {
            let fixture = Fixture::new();
            fixture.index_mode("templates/codex/special", mode);
            assert_eq!(fixture.error(), format!("{message}: templates/codex/special"), "{mode}");
        }
    }

    /// B3: index 는 일반 파일인데 작업 트리 항목이 링크면 실패.
    #[cfg(unix)]
    #[test]
    fn symlink_in_worktree_fails() {
        let fixture = Fixture::new();
        let path = fixture.root().join("templates/codex/AGENTS.md");
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("../claude_code/CLAUDE.md", &path).unwrap();
        assert_eq!(fixture.error(), "일반 파일이 아니다: templates/codex/AGENTS.md");
    }

    /// B4: 판 manifest 가 없거나 UTF-8 이 아니면 실패(Python `test_selected_variant_manifest_read_failure_is_loud`).
    #[test]
    fn unreadable_template_manifest_fails() {
        let rel = "templates/codex/.project_manager/engine.manifest";
        let fixture = Fixture::new();
        std::fs::remove_file(fixture.root().join(rel)).unwrap();
        assert!(fixture.error().starts_with(&format!("{rel}: ")), "{}", fixture.error());
        let fixture = Fixture::new();
        fixture.write(rel, b"\xff\n");
        assert_eq!(fixture.error(), format!("{rel}: UTF-8 이 아니다"));
    }

    /// B5: `@target-owned` 아닌 항목의 원본에 추적 파일이 없으면 실패(`@target-owned` 는 넘어간다).
    #[test]
    fn missing_manifest_source_fails() {
        let rel = "templates/claude_code/.project_manager/engine.manifest";
        let fixture = Fixture::new();
        let base = BASE_FILES[1].1;
        fixture.write(rel, format!("{base}.claude/skills/pm-x @render\n").as_bytes());
        assert_eq!(fixture.error(), "추적 파일이 없는 출하 원본 .claude/skills/pm-x (templates/claude_code manifest)");
        fixture.write(rel, format!("{base}.claude/skills/pm-x @render @target-owned\n").as_bytes());
        assert!(fixture.collect().is_ok());
    }

    /// B6: manifest 에도 인스턴스 소유 선언에도 없는 어댑터 파일은 실패(Python
    /// `test_shipped_adapter_files_are_registered_or_declared_instance_owned`).
    #[test]
    fn uncovered_adapter_file_fails() {
        let fixture = Fixture::new();
        fixture.write("templates/claude_code/.claude/extra.txt", b"x\n");
        fixture.git(&["add", "-A"]);
        assert_eq!(fixture.error(), "manifest 에 없는 하네스별 판 파일: templates/claude_code/.claude/extra.txt");
    }

    /// B7: 넣는 글의 모르는 자리 표시는 복사 갈래 파일이어도 실패.
    #[test]
    fn unknown_placeholder_fails() {
        let fixture = Fixture::new();
        fixture.write("templates/codex/tool.sh", b"echo {{FOO}} {{PROJECT_NAME}} {{BAR_X}}\n");
        fixture.git(&["add", "-A"]);
        assert_eq!(fixture.error(), "알 수 없는 자리 표시 {{BAR_X}}, {{FOO}}: templates/codex/tool.sh");
    }

    /// B8: 등록 하네스의 판 폴더가 없으면 실패(Python `test_derive_missing_templates_dir_raises`).
    #[test]
    fn missing_registered_template_dir_fails() {
        let fixture = Fixture::new();
        std::fs::remove_dir_all(fixture.root().join("templates/opencode")).unwrap();
        assert_eq!(fixture.error(), "등록 하네스 opencode 의 판 폴더가 없다: templates/opencode");
    }

    /// B9: 판 폴더에 넣을 추적 파일이 없으면 실패(Python `test_iter_source_files_empty_disk_inventory_fails_…`).
    #[test]
    fn empty_template_dir_fails() {
        let fixture = Fixture::new();
        fixture.git(&["rm", "-q", "-r", "--cached", "templates/opencode"]);
        assert_eq!(fixture.error(), "판 폴더에 출하 파일이 없다: templates/opencode");
    }

    /// B10: 뿌리가 git 저장소가 아니거나 다른 저장소 안이거나 git 을 찾지 못하면 실패(git 목록을 바깥 저장소 것으로 읽지
    /// 않는다). 글은 git checkout 에서 빌드하라는 안내로 끝나고 종료 코드는 수다.
    #[test]
    fn not_a_git_repository_fails() {
        let plain = TempDir::new();
        let fixture = Fixture::new();
        let nested = fixture.root().join("sub");
        for base in [plain.path(), nested.as_path()] {
            for (rel, text) in BASE_FILES {
                let path = base.join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
        }
        // 시험 임시 폴더는 이 저장소 안에 있으므로, 가리키는 곳이 없는 `.git` 파일로 저장소가 아닌 뿌리를 만든다.
        std::fs::write(plain.path().join(".git"), "gitdir: missing-gitdir\n").unwrap();
        let errors = [("저장소 아님", collect(plain.path()).unwrap_err().0), ("바깥 저장소 안", collect(&nested).unwrap_err().0)];
        // Windows 는 자식의 PATH 에 없어도 부모의 PATH 와 시스템 폴더에서 실행 파일을 찾으므로, PATH 로는 "git 없음" 을 만들 수 없다.
        #[cfg(not(windows))]
        {
            let no_git_path = TempDir::new();
            let without_git: Vec<(OsString, OsString)> = std::env::vars_os()
                .filter(|(name, _)| name != "PATH")
                .chain(std::iter::once((OsString::from("PATH"), no_git_path.path().as_os_str().to_os_string())))
                .collect();
            let error = collect_with_env(fixture.root(), &without_git).unwrap_err().0;
            assert!(error.starts_with(ENUMERATE_FAILED) && error.ends_with(CHECKOUT_HINT), "git 없음: {error}");
            assert!(!error.contains("Some(") && !error.contains("None"), "git 없음: {error}");
            assert!(error.contains("git 을 실행할 수 없다("), "{error}");
        }
        for (case, error) in &errors {
            assert!(error.starts_with(ENUMERATE_FAILED), "{case}: {error}");
            assert!(error.ends_with(CHECKOUT_HINT), "{case}: {error}");
            assert!(!error.contains("Some(") && !error.contains("None"), "{case}: {error}");
        }
        assert_eq!(errors[1].1, format!("{ENUMERATE_FAILED}뿌리가 저장소 맨 위가 아니다(show-cdup ../){CHECKOUT_HINT}"));
        assert!(errors[0].1.contains("git rev-parse 종료 코드 128: "), "{}", errors[0].1);
    }
}
