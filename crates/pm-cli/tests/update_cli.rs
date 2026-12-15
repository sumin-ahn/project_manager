//! 실제 실행 파일 `pm --home <홈> update`·`pm --home <홈> config update` 시험(R6-06 설계 7장·10장·16장): 실행 파일 안 출하본으로 빈 홈을
//! 채우고(git 홈, 설치 기록, 판별 자기 행 하나의 manifest, local.conf) 두 번째 실행은 조용함, 두 자리의 결과가 같음, 없는 인자 일곱은 2,
//! `--changes` 와 `--dry-run` 함께, 막는 조건(링크 자리, 설치 기록 없음, 홈 manifest 없음, 뿌리 manifest 꼴, git 아닌 홈, 그리기 실패)은
//! 홈 트리를 바이트로 그대로 두고 1, R7-03 이 넘긴 카드 모델(local.conf 위임 모델을 바꾼 뒤 갱신하면 카드 model 줄이 그 값). 홈은 시험
//! 폴더 안의 임시 홈이고 언제나 `--home` 을 준다. 홈 폴더 환경 변수도 그 안으로 돌린다. 하네스를 띄우지 않는다.

mod common;

use common::{git, hermetic, Run, Tmp};
use pm_core::adapter_judgment::content_sha256;
use pm_core::install_rules::{Weight, SESSION_REOPEN_NOTICE};
use pm_core::ENGINE_REV;
use pm_infra::shipped::template_files;
use std::path::{Path, PathBuf};

const ROLE: &str = ".project_manager/wiki/pm_role.md";
const RECEIPT: &str = ".project_manager/install.json";
const MANIFEST: &str = ".project_manager/engine.manifest";
const CONF: &str = "project.name=Acme\nproject.tagline=한 줄\nproject.date=2026-12-10\n";
const CARD: &str = ".claude/agents/developer.md";

struct UpdateHome {
    tmp: Tmp,
    home: PathBuf,
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

impl UpdateHome {
    /// 설치가 깐 진입 문서·어댑터 설정(출하본 그대로), 설치 기록, 판별 자기 행 하나의 manifest, local.conf 를 둔 git 홈.
    fn new(tag: &str, conf: &str) -> UpdateHome {
        let tmp = Tmp::new(tag);
        let home = tmp.0.join("home");
        let mut entries = Vec::new();
        for (rel, file) in template_files("claude_code", Weight::Full).unwrap() {
            if ["CLAUDE.md", ".claude/settings.json"].contains(&rel.as_str()) {
                write(&home.join(&rel), file.bytes);
                let digest = content_sha256(file.bytes);
                let sha = if rel == "CLAUDE.md" { String::new() } else { format!("\"sha256\": \"{digest}\", ") };
                entries.push(format!("\"{rel}\": {{{sha}\"template\": \"{}\", \"template_sha256\": \"{digest}\", \"version\": \"{ENGINE_REV}\"}}", file.key));
            }
        }
        let receipt = format!("{{\"harnesses\": [\"claude\"], \"schema\": 3, \"shipped\": {{{}}}}}\n", entries.join(", "));
        write(&home.join(RECEIPT), receipt.as_bytes());
        write(&home.join(MANIFEST), b".project_manager/engine.manifest    @source=templates/claude_code/.project_manager/engine.manifest\n");
        write(&home.join(".project_manager/local.conf"), conf.as_bytes());
        write(&home.join(".gitignore"), b"/.project_manager/.local/\n/.project_manager/install.json\n");
        git(&tmp, &home, &["init", "-q", "-b", "main"]);
        let made = UpdateHome { tmp, home };
        made.commit();
        made
    }

    fn commit(&self) {
        git(&self.tmp, &self.home, &["add", "-A"]);
        git(&self.tmp, &self.home, &["commit", "-q", "--allow-empty", "-m", "x"]);
    }

    fn pm(&self, args: &[&str]) -> Run {
        let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &self.tmp);
        let user_home = self.tmp.0.join("user-home");
        cmd.env("HOME", &user_home).env("USERPROFILE", &user_home).env("XDG_CONFIG_HOME", user_home.join(".config"));
        cmd.arg("--home").arg(&self.home).args(args).current_dir(&self.home);
        let output = cmd.output().unwrap();
        Run { code: output.status.code().expect("종료 코드"), out: String::from_utf8(output.stdout).unwrap(), err: String::from_utf8(output.stderr).unwrap() }
    }

    fn path(&self, rel: &str) -> PathBuf {
        let mut path = self.home.clone();
        path.extend(rel.split('/'));
        path
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.path(rel)).unwrap()
    }

    /// 홈 트리 바이트(`.git`·갱신 잠금 제외, 링크는 표지).
    fn snapshot(&self) -> Vec<(String, Vec<u8>)> {
        fn walk(base: &Path, dir: &Path, found: &mut Vec<(String, Vec<u8>)>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                if rel == ".git" || rel.ends_with("update.lock") {
                    continue;
                }
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.file_type().is_symlink() {
                    found.push((rel, b"<link>".to_vec()));
                } else if meta.is_dir() {
                    found.push((rel, b"<dir>".to_vec()));
                    walk(base, &path, found);
                } else {
                    found.push((rel, std::fs::read(&path).unwrap()));
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.home, &self.home, &mut found);
        found.sort();
        found
    }

    /// 막는 조건 — 1, 표준 출력 없음, 표준 오류가 `head` 로 시작, 홈 트리 바이트 그대로.
    fn refused(&self, args: &[&str], head: &str) {
        let before = self.snapshot();
        let run = self.pm(args);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{args:?} {}", run.err);
        assert!(run.err.starts_with(head), "{args:?}: {}", run.err);
        assert_eq!(self.snapshot(), before, "{args:?}: 막는 조건에서 홈을 바꿨다");
    }
}

fn rel_shown(rel: &str) -> String {
    rel.split('/').collect::<PathBuf>().display().to_string()
}

/// 끝 대 끝(설계 16장 `update_cli`).
#[test]
fn update_fills_refuses_and_follows_conf() {
    let home = UpdateHome::new("update-cli", CONF);
    // 없는 인자 일곱은 두 자리 모두 2, 아무것도 쓰지 않는다.
    for bad in [&["--from", "x"][..], &["--target", "x"], &["--into", "x"], &["--all-targets"], &["--paths", "x"], &["--count-only"], &["--log"]] {
        for prefix in [&["update"][..], &["config", "update"]] {
            let run = home.pm(&[prefix, bad].concat());
            assert_eq!((run.code, run.out.as_str()), (2, ""), "{prefix:?} {bad:?}");
        }
    }
    // `--changes` 는 `--dry-run` 과 함께여도 차이만 낸다.
    let changes = home.pm(&["update", "--changes", "--dry-run"]);
    assert_eq!(changes.code, 0, "{}", changes.err);
    let count = changes.out.lines().filter(|line| line.starts_with("  [")).count();
    assert!(count > 0 && changes.out.starts_with(&format!("출하본 차이(홈 ↔ 이 실행 파일의 출하본): {count}개\n  [")), "{}", changes.out);
    assert!(changes.out.contains(&format!("  [update] {MANIFEST}\n")), "{}", changes.out);

    // 첫 실행은 채우고, 두 번째는 조용하다.
    let first = home.pm(&["update"]);
    assert_eq!((first.code, first.err.as_str()), (0, ""), "{}", first.out);
    assert!(first.out.ends_with(&format!("✓ {count} 파일 동기화\n{SESSION_REOPEN_NOTICE}\n")), "{}", first.out);
    assert!(first.out.contains(&format!("  [render] {}\n", rel_shown(CARD))) && first.out.contains(&format!("  [new] {}\n", rel_shown(ROLE))), "{}", first.out);
    home.commit();
    let second = home.pm(&["config", "update"]);
    assert_eq!((second.code, second.out.as_str(), second.err.as_str()), (0, "최신 — 변경 없음.\n", ""));

    // 두 자리가 같은 결과: 같은 준비의 두 홈.
    let other = UpdateHome::new("update-cli-config", CONF);
    other.pm(&["config", "update"]);
    other.commit();
    for target in [&home, &other] {
        write(&target.path(ROLE), b"edit\n");
    }
    let root_run = home.pm(&["update"]);
    let config_run = other.pm(&["config", "update"]);
    assert_eq!((root_run.code, root_run.out.clone(), root_run.err.clone()), (config_run.code, config_run.out, config_run.err));
    assert!(root_run.out.contains(&format!("  백업: {ROLE} → .pm_import_backups/")), "{}", root_run.out);
    assert_eq!(home.snapshot(), other.snapshot());
    home.commit();

    // R7-03 넘김: local.conf 의 위임 모델을 바꾸면 다음 갱신이 카드를 그 값으로 다시 그린다(두 번 갱신, 각각 그 값).
    for model in ["opus", "sonnet"] {
        write(&home.path(".project_manager/local.conf"), format!("{CONF}delegate.developer.harness=claude\ndelegate.developer.model={model}\n").as_bytes());
        let run = home.pm(&["update"]);
        assert_eq!(run.code, 0, "{}", run.err);
        assert!(run.out.contains(&format!("  [render] {}\n", rel_shown(CARD))), "{}", run.out);
        assert!(home.read(CARD).lines().any(|line| line == format!("model: \"{model}\"")), "{model}: {}", home.read(CARD));
    }
    home.commit();

    // 막는 조건 — 모두 쓰기 전이고 홈 트리 바이트가 그대로다.
    #[cfg(unix)]
    {
        let outside = home.tmp.0.join("outside.md");
        std::fs::write(&outside, "밖\n").unwrap();
        std::fs::remove_file(home.path(ROLE)).unwrap();
        std::os::unix::fs::symlink(&outside, home.path(ROLE)).unwrap();
        home.refused(&["update"], "[중단] 출하 파일 자리가 안전하지 않아 아무것도 쓰지 않았다:\n    dst 위치가 symlink 입니다: ");
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "밖\n");
        std::fs::remove_file(home.path(ROLE)).unwrap();
        git(&home.tmp, &home.home, &["checkout", "--", ROLE]);
    }
    let conf = home.read(".project_manager/local.conf");
    write(&home.path(".project_manager/local.conf"), format!("{CONF}delegate.developer.model=\n").as_bytes());
    home.refused(&["update"], "[중단] 갱신을 마치지 못했습니다: ");
    write(&home.path(".project_manager/local.conf"), conf.as_bytes());
    let manifest = home.read(MANIFEST);
    write(&home.path(MANIFEST), b".project_manager/engine.manifest\n.claude/agents    @render\n");
    home.refused(&["update"], "[중단] 홈 engine.manifest 의 자기 행이 하네스별 판을 가리키지 않아 이 실행 파일의 출하본으로 맞출 수 없다: ");
    std::fs::remove_file(home.path(MANIFEST)).unwrap();
    home.refused(&["update"], "[중단] 홈에 .project_manager/engine.manifest 가 없어 설치된 하네스별 판을 알 수 없다: ");
    write(&home.path(MANIFEST), manifest.as_bytes());
    let receipt = home.read(RECEIPT);
    std::fs::remove_file(home.path(RECEIPT)).unwrap();
    home.refused(&["update"], "[중단] 홈에 .project_manager/install.json 이 없어 설치된 하네스를 알 수 없다: ");
    home.refused(&["update", "--dry-run"], "[중단] 홈에 .project_manager/install.json 이 없어 ");
    write(&home.path(RECEIPT), receipt.as_bytes());
    let dot_git = home.home.join(".git");
    std::fs::rename(&dot_git, home.tmp.0.join("moved.git")).unwrap();
    home.refused(&["update"], "[중단] PM 홈이 git 저장소가 아닙니다: ");
    std::fs::rename(home.tmp.0.join("moved.git"), &dot_git).unwrap();
    let healed = home.pm(&["update"]);
    assert_eq!((healed.code, healed.out.as_str()), (0, "최신 — 변경 없음.\n"), "{}", healed.err);
}
