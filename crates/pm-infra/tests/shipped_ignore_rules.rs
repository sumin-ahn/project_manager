//! 출하 ignore 규칙 파일의 등재·실제 git 판정·출하 누락·자기 은닉, 출하 파일의 개인 경로 누출(T-1160 R9-04).
//!
//! Python `tests/test_review_context_gitignored.py`·`tests/test_slot_dashboard.py::test_dashboard_gitignored`·
//! `tests/test_template_ignore_files_tracked.py`·`tests/test_template_scaffold_parity.py::test_templates_no_personal_path_leak` 를 옮겼다.
//! 실행 파일에 넣은 출하 파일(`pm_infra::shipped`, 빌드 때 git 추적 목록으로 모은 것)이 대상이다. 실제 git 판정은 사용자 전역 설정을 읽지
//! 않는 임시 저장소에서 한다.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// 추가 리뷰어가 읽는 인스턴스 덮개 파일(`.project_manager/` 아래, 정확한 이름으로 무시).
const OVERLAY_FILE_NAME: &str = "review_context.local.md";
/// 채택자가 추적 여부를 정하는 문서 — 엔진 ignore 가 무시하면 안 된다.
const ADOPTER_OWNED_LOCAL_DOCS: [&str; 2] = ["wiki/pm_role.local.md", "wiki/pm_playbook.local.md"];
/// 출하 누락을 보는 ignore 규칙 파일 이름.
const IGNORE_FILE_NAMES: [&str; 3] = [".gitignore", ".npmignore", ".dockerignore"];
/// 디스크 훑기에서 빼는 폴더(다시 깔리는 산출물·바이트코드·VCS).
const SCAN_EXCLUDE_DIR_NAMES: [&str; 3] = ["node_modules", "__pycache__", ".git"];
const PROJECT_GITIGNORE: &str = ".project_manager/.gitignore";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// 임시 git 저장소 — 전역 설정·전역 제외 파일·init 견본을 읽지 않는다. 끝나면 지운다.
struct Scratch {
    root: PathBuf,
    git_home: PathBuf,
}

impl Scratch {
    fn new() -> Scratch {
        let base = std::env::temp_dir().join(format!("pm-shipped-ignore-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
        let root = base.join("repo");
        let git_home = base.join("git-home");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&git_home).unwrap();
        std::fs::write(git_home.join("empty-excludes"), "").unwrap();
        let scratch = Scratch { root, git_home };
        assert_eq!(scratch.git(&["init", "-q"]).0, 0);
        std::fs::write(scratch.root.join(".git").join("info").join("exclude"), "").unwrap();
        scratch
    }

    /// git 한 번 — (종료 코드, 표준 출력).
    fn git(&self, args: &[&str]) -> (i32, String) {
        let excludes = format!("core.excludesFile={}", self.git_home.join("empty-excludes").display());
        let mut command = Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
                command.env_remove(key);
            }
        }
        let output = command
            .args(["-c", &excludes])
            .args(args)
            .current_dir(&self.root)
            .env("HOME", &self.git_home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", self.root.parent().unwrap())
            .output()
            .expect("git 을 띄운다");
        (output.status.code().expect("종료 코드"), String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn write(&self, relpath: &str, text: &str) {
        let path = relpath.split('/').fold(self.root.clone(), |path, part| path.join(part));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// `git check-ignore -q` 의 종료 코드(0 무시, 1 추적 대상). 다른 값은 판정 실패라 시험 실패.
    fn check_ignore(&self, extra: &[&str], relpath: &str) -> i32 {
        let mut args = vec!["check-ignore", "-q"];
        args.extend_from_slice(extra);
        args.extend(["--", relpath]);
        let (code, _) = self.git(&args);
        assert!(code == 0 || code == 1, "check-ignore 판정 실패 rc={code}: {relpath}");
        code
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.root.parent().unwrap());
    }
}

/// 출하 `.project_manager/.gitignore` 전부(엔진 원본과 판 셋) — (키, 글).
fn shipped_project_gitignores() -> Vec<(&'static str, String)> {
    let found: Vec<(&'static str, String)> = pm_infra::shipped::files()
        .filter(|file| file.key == PROJECT_GITIGNORE || (file.key.starts_with("templates/") && file.key.ends_with(&format!("/{PROJECT_GITIGNORE}"))))
        .map(|file| (file.key, file.text().unwrap()))
        .collect();
    assert!(found.len() >= 4, "엔진 원본과 판 셋: {:?}", found.iter().map(|(key, _)| *key).collect::<Vec<_>>());
    found
}

fn rules(text: &str) -> Vec<&str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')).collect()
}

/// 엔진 원본과 출하 판의 `.project_manager/.gitignore` 가 덮개 파일을 정확한 이름으로 적는다(Python
/// `test_shipped_gitignore_registers_review_context_overlay`). 엔진 원본은 `wiki/log/dashboard.md` 도 적는다(Python
/// `test_slot_dashboard.py::test_dashboard_gitignored`).
#[test]
fn shipped_gitignore_registers_review_context_overlay() {
    for (key, text) in shipped_project_gitignores() {
        assert!(rules(&text).contains(&OVERLAY_FILE_NAME), "{key}");
    }
    let engine = pm_infra::shipped::file(PROJECT_GITIGNORE).expect("엔진 원본 .project_manager/.gitignore").text().unwrap();
    assert!(rules(&engine).contains(&"wiki/log/dashboard.md"), "{engine}");
}

/// 그 규칙을 둔 임시 저장소에서 실제 덮개 파일은 `git check-ignore` 로 무시되고 status 에 나오지 않는다. 채택자 소유
/// `wiki/*.local.md` 는 계속 추적 대상이다(Python `test_check_ignore_treats_overlay_as_ignored`,
/// `test_check_ignore_leaves_adopter_owned_local_docs_trackable`). 규칙 줄을 빼면 판정이 뒤집히는 것으로 탐침이 살아 있음을 본다.
#[test]
fn check_ignore_treats_overlay_as_ignored_and_leaves_adopter_docs() {
    for (key, text) in shipped_project_gitignores() {
        let scratch = Scratch::new();
        scratch.write(PROJECT_GITIGNORE, &text);
        let overlay = format!(".project_manager/{OVERLAY_FILE_NAME}");
        scratch.write(&overlay, "# 리뷰 컨텍스트 덮개\n");
        assert_eq!(scratch.check_ignore(&[], &overlay), 0, "{key}");
        let (code, status) = scratch.git(&["status", "--porcelain", "--untracked-files=all"]);
        assert_eq!(code, 0);
        assert!(!status.contains(OVERLAY_FILE_NAME), "{key}: {status}");
        for doc in ADOPTER_OWNED_LOCAL_DOCS {
            let relpath = format!(".project_manager/{doc}");
            scratch.write(&relpath, "본문\n");
            assert_eq!(scratch.check_ignore(&[], &relpath), 1, "{key}: {doc}");
        }
        let without: String = text.lines().filter(|line| line.trim() != OVERLAY_FILE_NAME).map(|line| format!("{line}\n")).collect();
        scratch.write(PROJECT_GITIGNORE, &without);
        assert_eq!(scratch.check_ignore(&[], &overlay), 1, "{key}: 규칙 줄을 빼도 무시된다(다른 줄 덕)");
    }
}

fn walk_ignore_files(root: &Path, dir: &Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            if !SCAN_EXCLUDE_DIR_NAMES.contains(&name.as_str()) {
                walk_ignore_files(root, &path, found);
            }
        } else if IGNORE_FILE_NAMES.contains(&name.as_str()) {
            let rel: Vec<String> = path.strip_prefix(root).unwrap().components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            found.push(rel.join("/"));
        }
    }
}

/// 디스크의 `templates/` 아래 ignore 규칙 파일은 모두 출하된다(git 추적 목록으로 모은 출하 표에 있다, Python
/// `test_template_ignore_files_are_all_tracked`).
#[test]
fn template_ignore_files_are_all_tracked() {
    let root = repo();
    let mut on_disk = Vec::new();
    walk_ignore_files(&root, &root.join("templates"), &mut on_disk);
    assert!(!on_disk.is_empty());
    let missing: Vec<&String> = on_disk.iter().filter(|rel| pm_infra::shipped::file(rel).is_none()).collect();
    assert!(missing.is_empty(), "출하 표에 없는(추적되지 않은) ignore 파일: {missing:?}");
}

/// 어떤 출하 `.gitignore` 도 자기 자신을 무시하지 않는다(`git check-ignore --no-index`, Python
/// `test_template_ignore_files_do_not_self_hide`). opencode 가 써넣던 자기 무시 본문은 잡힌다(탐침 확인).
#[test]
fn template_ignore_files_do_not_self_hide() {
    let self_hides = |text: &str| {
        let scratch = Scratch::new();
        scratch.write(".gitignore", text);
        scratch.check_ignore(&["--no-index"], ".gitignore") == 0
    };
    assert!(self_hides("node_modules\npackage.json\npackage-lock.json\nbun.lock\n.gitignore"));
    let offenders: Vec<&str> = pm_infra::shipped::files()
        .filter(|file| file.key.starts_with("templates/") && file.key.ends_with("/.gitignore"))
        .filter(|file| self_hides(&file.text().unwrap()))
        .map(|file| file.key)
        .collect();
    assert!(offenders.is_empty(), "자기 자신을 무시하는 출하 ignore 파일: {offenders:?}");
}

/// 출하 판 파일에 개인 머신 절대 경로(`/home/<이름>`, `/Users/<이름>`)가 없다(Python `test_templates_no_personal_path_leak`).
#[test]
fn templates_no_personal_path_leak() {
    let personal = |line: &str| {
        ["/home/", "/Users/"].iter().any(|prefix| {
            line.match_indices(prefix).any(|(at, _)| {
                let rest = &line[at + prefix.len()..];
                rest.chars().next().is_some_and(|c| !c.is_whitespace() && c != '/' && c != '"' && c != '\'')
            })
        })
    };
    assert!(personal("x /home/someone/p") && !personal("/path/to/x"));
    let mut offenders = Vec::new();
    for file in pm_infra::shipped::files().filter(|file| file.key.starts_with("templates/") && !file.key.contains("/node_modules/")) {
        let Ok(text) = std::str::from_utf8(file.bytes) else { continue };
        for (number, line) in text.lines().enumerate() {
            if personal(line) {
                offenders.push(format!("{}:{}", file.key, number + 1));
            }
        }
    }
    assert!(offenders.is_empty(), "개인 절대 경로: {offenders:?}");
}
