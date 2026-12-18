//! `pm --home <홈> config sync-adapter-config --check` 의 훅 세트 검사(R7-09) — 출하본 홈은 0, 실행 파일 없음·모르는 이름은 1 과
//! `[중단]` 줄, 진입점만 빠짐은 0 과 훅 줄 없음, 깨진 settings.json 은 엔진 오류 1. 검사는 아무 파일도 쓰지 않는다. 홈은 시험 폴더 안의
//! 임시 홈이고 언제나 `--home` 을 준다. 홈 폴더 환경 변수도 그 안으로 돌린다. 하네스를 띄우지 않는다.
//!
//! 옮긴 Python 시험(`tests/test_adapter_hook_set_generation.py`, 바꿔 옮김): `check_reports_hook_set_generation_mismatch`,
//! `check_stays_green_when_hook_set_matches`, `check_sees_hook_sets_even_when_config_channel_is_empty`(판정 대상 0 이면 훅 세트 설정도
//! 없어 그 자리 검사는 닿지 않는다: 대상 0 홈이 0 으로 끝나고 훅 줄이 없음을 본다).

use crate::common;

use common::{git, hermetic, Run, Tmp};
use pm_core::hook_set_rules::hook_binary_rel;
use pm_core::install_rules::Weight;
use pm_core::platform::Os;
use pm_infra::shipped::template_files;
use std::path::{Path, PathBuf};

const OWNED: [(&str, &str, &[&str]); 2] =
    [("claude", "claude_code", &[".claude/settings.json", "CLAUDE.md"]), ("codex", "codex", &[".codex/hooks.json", ".codex/config.toml", "AGENTS.md"])];
const CHECK_HEAD: &str = "[중단] 어댑터 훅 세트 버전 불일치";

struct HookHome {
    tmp: Tmp,
    home: PathBuf,
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

impl HookHome {
    /// claude·codex 의 소유 파일을 출하본 그대로 깐 git 홈과 설치 기록. `binary` 면 이 OS 의 실행 파일 자리에 파일을 둔다.
    fn new(tag: &str, binary: bool) -> HookHome {
        let tmp = Tmp::new(tag);
        let home = tmp.0.join("home");
        std::fs::create_dir_all(home.join(".project_manager/.local")).unwrap();
        for (_, template_dir, owned) in OWNED {
            for (rel, file) in template_files(template_dir, Weight::Full).unwrap() {
                if owned.contains(&rel.as_str()) {
                    write(&home.join(&rel), file.bytes);
                }
            }
        }
        std::fs::create_dir_all(home.join(".agents")).unwrap();
        if binary {
            write(&home.join(hook_binary_rel(Os::CURRENT)), b"binary");
        }
        write(&home.join(".project_manager/install.json"), b"{\"harnesses\": [\"claude\", \"codex\"], \"shipped\": {}}\n");
        // 홈을 읽는 명령은 판 고정을 본다(R6-07).
        common::write_engine_pin(&home);
        write(&home.join(".gitignore"), b"/.project_manager/.local/\n");
        git(&tmp, &home, &["init", "-q"]);
        git(&tmp, &home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        HookHome { tmp, home }
    }

    fn check(&self) -> Run {
        let mut cmd = hermetic(env!("CARGO_BIN_EXE_pm"), &self.tmp);
        let user_home = self.tmp.0.join("user-home");
        cmd.env("HOME", &user_home).env("USERPROFILE", &user_home).env("XDG_CONFIG_HOME", user_home.join(".config"));
        cmd.arg("--home").arg(&self.home).args(["config", "sync-adapter-config", "--check"]).current_dir(&self.home);
        let output = cmd.output().unwrap();
        Run { code: output.status.code().expect("종료 코드"), out: String::from_utf8(output.stdout).unwrap(), err: String::from_utf8(output.stderr).unwrap() }
    }

    fn path(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.home.clone(), |path, part| path.join(part))
    }

    fn settings(&self) -> String {
        std::fs::read_to_string(self.path(".claude/settings.json")).unwrap()
    }

    /// 홈 파일 바이트(`.git` 제외).
    fn snapshot(&self) -> Vec<(String, Vec<u8>)> {
        fn walk(base: &Path, dir: &Path, found: &mut Vec<(String, Vec<u8>)>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                if rel == ".git" {
                    continue;
                }
                if path.is_dir() {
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
}

fn hook_lines(err: &str) -> Vec<&str> {
    err.lines().filter(|line| line.starts_with(CHECK_HEAD) || line.starts_with("    → pm config sync-adapter-config")).collect()
}

#[test]
fn check_blocks_on_hook_set_findings_only() {
    // ── 출하본 홈 + 실행 파일: 0, 훅 줄 없음 ──
    let healthy = HookHome::new("hookset-ok", true);
    let run = healthy.check();
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{}", run.out);
    assert!(run.out.ends_with("✓ managed 어댑터 config 일치 확인 (template 내용 + 기록의 dest hash).\n"), "{}", run.out);

    // ── 실행 파일 없음: 1, 하네스마다 `[중단]` 한 줄, `✓` 줄 없음, 아무것도 쓰지 않는다 ──
    let bare = HookHome::new("hookset-bare", false);
    let before = bare.snapshot();
    let run = bare.check();
    let binary = hook_binary_rel(Os::CURRENT);
    assert_eq!(run.code, 1, "{}", run.err);
    assert_eq!(
        run.err,
        format!(
            "{CHECK_HEAD}(claude) — .claude/settings.json 이 실행하는 훅 실행 파일이 설치돼 있지 않다 ({binary}) — 이 훅은 실행될 때마다 실패한다.\n\
             {CHECK_HEAD}(codex) — .codex/hooks.json 이 실행하는 훅 실행 파일이 설치돼 있지 않다 ({binary}) — 이 훅은 실행될 때마다 실패한다.\n"
        )
    );
    assert!(!run.out.contains('✓'), "{}", run.out);
    assert_eq!(bare.snapshot(), before, "--check 는 쓰지 않는다");

    // ── 모르는 이름: 1 과 받아들이기 줄 ──
    let unknown = HookHome::new("hookset-unknown", true);
    write(&unknown.path(".claude/settings.json"), unknown.settings().replacen("hook claude git-check\"", "hook claude git-checks\"", 1).as_bytes());
    let run = unknown.check();
    assert_eq!(run.code, 1, "{}", run.err);
    assert_eq!(
        hook_lines(&run.err),
        [
            "[중단] 어댑터 훅 세트 버전 불일치(claude) — .claude/settings.json 이 부르는 훅 이름 `git-checks` 을 이 판의 pm 이 모른다 — 그 훅은 실행될 때마다 실패한다(Claude 가드 항목과 Codex PreToolUse 는 그 도구 호출을 막는다).",
            "    → pm config sync-adapter-config --accept .claude/settings.json (백업 후 이 판의 config 로 되돌린다)",
        ]
    );

    // ── 진입점만 빠짐(Agent 묶음 지움): 0 과 훅 줄 없음(알림은 pm update 몫) ──
    let narrowed = HookHome::new("hookset-entry", true);
    write(&narrowed.path(".claude/settings.json"), narrowed.settings().replacen("\"matcher\": \"Agent\"", "\"matcher\": \"AgentX\"", 1).as_bytes());
    let run = narrowed.check();
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(hook_lines(&run.err).is_empty() && run.err.is_empty(), "{}", run.err);

    // ── 채택자 자신의 훅만 더한 설정: 판정 밖 ──
    let own = HookHome::new("hookset-own", true);
    write(&own.path(".claude/settings.json"), own.settings().replacen("\"PreToolUse\": [", "\"PreToolUse\": [{\"matcher\": \"Bash\", \"hooks\": [{\"type\": \"command\", \"command\": \"./my-hook.sh hook claude nope\"}]}, ", 1).as_bytes());
    let run = own.check();
    assert_eq!((run.code, run.err.as_str()), (0, ""));

    // ── 판정 대상 0(설정이 없음): 0 과 훅 줄 없음 ──
    let empty = HookHome::new("hookset-empty", false);
    for rel in [".claude/settings.json", ".codex/hooks.json", ".codex/config.toml"] {
        std::fs::remove_file(empty.path(rel)).unwrap();
    }
    let run = empty.check();
    assert_eq!((run.code, run.err.as_str()), (0, ""), "{}", run.out);
    assert!(run.out.contains("어댑터 config 채널 대상 없음"), "{}", run.out);

    // ── 깨진 settings.json: 엔진 오류 1(조용히 건너뛰지 않는다, D6) ──
    let broken = HookHome::new("hookset-broken", true);
    write(&broken.path(".claude/settings.json"), b"{\"hooks\": ");
    let run = broken.check();
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(run.err.contains("AdapterConfigChannelUnavailable") && run.err.contains(".claude/settings.json"), "{}", run.err);
    assert!(hook_lines(&run.err).is_empty(), "{}", run.err);
}
