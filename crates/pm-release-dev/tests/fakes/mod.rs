//! 임시 PM 홈과 그 안의 저장소 사본, 가짜 프로그램 셋.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

const FILES: [&str; 7] = [
    "CHANGELOG.md",
    "crates/pm-core/src/lib.rs",
    ".project_manager/engine.manifest",
    ".project_manager/wiki/pm_playbook.md",
    "templates/claude_code/.project_manager/engine.manifest",
    "templates/codex/.project_manager/engine.manifest",
    "templates/opencode/.project_manager/engine.manifest",
];

pub struct Lab {
    root: PathBuf,
    pub home: PathBuf,
    pub repo: PathBuf,
    newline: &'static str,
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn tool() -> &'static Path {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    EXE.get_or_init(|| {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("release-tool-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let exe = folder.join(format!("tool{}", std::env::consts::EXE_SUFFIX));
        let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fakes/tool.rs");
        let rustc = Path::new(env!("CARGO")).with_file_name(format!("rustc{}", std::env::consts::EXE_SUFFIX));
        let rustc = if rustc.is_file() { rustc } else { PathBuf::from("rustc") };
        assert!(Command::new(rustc).args(["--edition", "2021", "-o"]).arg(&exe).arg(source).status().unwrap().success());
        exe
    })
}

fn source(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(file)
}

impl Lab {
    /// 1.x 의 PM 홈. 저장소는 이 저장소의 실제 파일이고 `[Unreleased]` 는 비어 있다.
    pub fn new(tag: &str, newline: &'static str) -> Lab {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("release-dev-{tag}-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(&root).unwrap();
        let root = PathBuf::from(root.canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\"));
        let home = root.join("home");
        let lab = Lab { repo: home.join(".project_manager/.local/test-copies/release-x"), home, root, newline };
        std::fs::create_dir_all(lab.root.join("bin")).unwrap();
        std::fs::create_dir_all(lab.root.join("state")).unwrap();
        std::fs::create_dir_all(&lab.repo).unwrap();
        std::fs::write(lab.home.join(".project_manager/install.json"), "{}").unwrap();
        std::fs::write(lab.root.join(".gitconfig"), "[user]\n\tname = t\n\temail = t@example.invalid\n[core]\n\tautocrlf = false\n[maintenance]\n\tauto = false\n").unwrap();
        for name in ["gh", "pm", "curl"] {
            // 베끼면 쓰는 중인 파일이 다른 시험의 자식에게 물려져 띄우지 못할 때가 있다.
            std::fs::hard_link(tool(), lab.root.join("bin").join(format!("{name}{}", std::env::consts::EXE_SUFFIX))).unwrap();
        }
        for file in FILES {
            lab.write(file, &std::fs::read_to_string(source(file)).unwrap());
        }
        lab.empty_unreleased();
        let remote = lab.root.join("origin.git").display().to_string();
        lab.git(&["init", "-q", "--bare", &remote]);
        lab.git(&["init", "-q"]);
        lab.git(&["remote", "add", "origin", &remote]);
        lab.commit();
        lab
    }

    /// 이 PC 에 `pm` 이 맞춘 판 기록이 있는 2.x 홈으로 바꾼다.
    pub fn second_generation(&self) {
        let shown = pm_infra::engine_pin_store::pin_path_shown(&self.home);
        std::fs::write(self.home.join(shown), "{}").unwrap();
    }

    pub fn write(&self, file: &str, text: &str) {
        let path = self.repo.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text.replace("\r\n", "\n").replace('\n', self.newline)).unwrap();
    }

    pub fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.repo.join(file)).unwrap()
    }

    /// `[Unreleased]` 아래의 글을 바꾼다.
    pub fn unreleased(&self, text: &str) {
        self.empty_unreleased();
        let log = self.read("CHANGELOG.md").replace("\r\n", "\n");
        self.write("CHANGELOG.md", &log.replacen("## [Unreleased]\n", &format!("## [Unreleased]\n\n{text}"), 1));
    }

    fn empty_unreleased(&self) {
        let log = self.read("CHANGELOG.md").replace("\r\n", "\n");
        let start = log.find("## [Unreleased]\n").unwrap();
        let end = start + 1 + log[start + 1..].find("\n## [").unwrap();
        self.write("CHANGELOG.md", &format!("{}## [Unreleased]\n{}", &log[..start], &log[end..]));
    }

    pub fn state(&self, name: &str, text: &str) {
        std::fs::write(self.root.join("state").join(name), text).unwrap();
    }

    pub fn calls(&self, name: &str) -> Vec<String> {
        std::fs::read_to_string(self.root.join("state").join(format!("{name}.calls"))).unwrap_or_default().lines().map(str::to_string).collect()
    }

    /// 가짜 프로그램이 앞에 있고 실제 `gh` 와 `pm` 이 든 폴더는 뺀 PATH.
    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        let real = |folder: &PathBuf| ["gh", "pm"].iter().any(|name| ["", ".exe", ".cmd"].iter().any(|end| folder.join(format!("{name}{end}")).exists()));
        let path = std::env::var_os("PATH").unwrap_or_default();
        let rest: Vec<PathBuf> = std::env::split_paths(&path).filter(|folder| !real(folder)).collect();
        command.env("PATH", std::env::join_paths(std::iter::once(self.root.join("bin")).chain(rest)).unwrap());
        for (name, _) in std::env::vars_os().filter(|(name, _)| ["GIT_", "PM_"].iter().any(|head| name.to_string_lossy().starts_with(head))) {
            command.env_remove(name);
        }
        command.env("GIT_CONFIG_NOSYSTEM", "1").env_remove("XDG_CONFIG_HOME").env("HOME", &self.root);
        command.env("GIT_CEILING_DIRECTORIES", &self.home).env("FAKE_STATE", self.root.join("state")).current_dir(&self.repo);
        command
    }

    pub fn git(&self, args: &[&str]) -> String {
        let output = self.command(Path::new("git")).args(args).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    pub fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "x"]);
    }

    pub fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"]).trim().to_string()
    }

    /// 커밋하지 않은 변경.
    pub fn changed(&self) -> Vec<String> {
        self.git(&["status", "--porcelain"]).lines().map(|line| line[3..].to_string()).collect()
    }

    pub fn run(&self, args: &[&str]) -> (i32, String, String) {
        let output = self.command(Path::new(env!("CARGO_BIN_EXE_pm-release-dev"))).args(args).output().unwrap();
        (output.status.code().unwrap(), String::from_utf8_lossy(&output.stdout).into_owned(), String::from_utf8_lossy(&output.stderr).into_owned())
    }
}
