//! `pm --home <홈> update` 의 훅 세트 검사(R7-09) — 진입점이 빠진 settings.json 은 알림 셋과 0, 모르는 훅 이름이면 소견과 막는 문(엔진 파일을
//! 적용한 실행은 문 B, 변경이 없는 실행은 문 A)과 1, `--dry-run` 은 소견·dry-run 표시와 0, 소견이 없으면 훅 줄 0. 조합 설치(claude+opencode)는
//! 갱신 한 번 뒤 소견 0. 홈은 시험 폴더 안의 임시 홈이고 언제나 `--home` 을 준다. 홈 폴더 환경 변수도 그 안으로 돌린다. 하네스를 띄우지 않는다.
//!
//! 옮긴 Python 시험(바꿔 옮김): `test_adapter_hook_set_generation.py` 다섯(`main_post_apply_check_returns_rc1_after_engine_files_land`,
//! `main_sync_run_returns_rc1_on_mixed_generation`, `sync_path_is_silent_when_every_entrypoint_is_present`,
//! `sync_path_reports_missing_entrypoint_without_blocking`, `sync_path_reports_mixed_generation_loudly_and_blocks`), `test_pm_import.py` 둘
//! (`combination_install_manifest_is_selected_tree_union`, `combination_install_then_update_repairs_stale_opencode_in_one_run`: 조합 설치 갱신 뒤
//! 소견 0 과 훅 줄 0), 다른 몫 `test_upgrade_adopter_e2e.py` 둘(`upgrade_adopter_*`: 진입점이 늘어난 판을 받은 홈의 알림).

use crate::common;

use common::{git, hermetic, Run, Tmp};
use pm_core::adapter_judgment::content_sha256;
use pm_core::install_rules::Weight;
use pm_core::ENGINE_REV;
use pm_infra::shipped::template_files;
use std::path::{Path, PathBuf};

const RECEIPT: &str = ".project_manager/install.json";
/// 하네스 실행 파일이 PATH 에 없을 때 하네스 설정 반영이 내는 안내 줄의 머리(R7-05).
const CTX_SKIPPED_NOTICE: &str = "사용 한도를 반영하지 않은 하네스(";
const MANIFEST: &str = ".project_manager/engine.manifest";
const SETTINGS: &str = ".claude/settings.json";
const CONF: &str = "project.name=Acme\nproject.tagline=한 줄\nproject.date=2026-12-10\n";
const UPDATE_HEAD: &str = "⚠️  어댑터 훅 세트 버전 불일치";
const ENTRY_HEAD: &str = "⚠️  어댑터 훅 진입점 누락";
const GATE_A: &str = "[중단] 설치된 훅 세트가 채택자 config 가 요구하는 버전이 아니다 — 위 해결 방법을 적용한 뒤 pm update 를 다시 실행하라(방치하면 훅이 도구 호출을 막는다).";
const DRY_RUN_NOTE: &str = "    (dry-run — 판정만 했다. 위 해결 방법을 적용한 뒤 실 pm update 를 돌려라.)";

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
    fn new(tag: &str, harnesses: &[(&str, &str, &[&str])]) -> UpdateHome {
        let tmp = Tmp::new(tag);
        let home = tmp.0.join("home");
        let mut entries = Vec::new();
        for (_, template_dir, owned) in harnesses {
            for (rel, file) in template_files(template_dir, Weight::Full).unwrap() {
                if owned.contains(&rel.as_str()) {
                    write(&home.join(&rel), file.bytes);
                    let digest = content_sha256(file.bytes);
                    let sha = if rel.ends_with(".md") { String::new() } else { format!("\"sha256\": \"{digest}\", ") };
                    entries.push(format!("\"{rel}\": {{{sha}\"template\": \"{}\", \"template_sha256\": \"{digest}\", \"version\": \"{ENGINE_REV}\"}}", file.key));
                }
            }
        }
        let names: Vec<String> = harnesses.iter().map(|(name, _, _)| format!("\"{name}\"")).collect();
        let receipt = format!("{{\"harnesses\": [{}], \"schema\": 3, \"shipped\": {{{}}}}}\n", names.join(", "), entries.join(", "));
        write(&home.join(RECEIPT), receipt.as_bytes());
        write(&home.join(MANIFEST), format!(".project_manager/engine.manifest    @source=templates/{}/.project_manager/engine.manifest\n", harnesses[0].1).as_bytes());
        write(&home.join(".project_manager/local.conf"), CONF.as_bytes());
        // 홈을 읽는 명령은 판 고정을 본다(R6-07).
        common::write_engine_pin(&home);
        write(&home.join(".gitignore"), b"/.project_manager/.local/\n/.project_manager/install.json\n");
        git(&tmp, &home, &["init", "-q"]);
        git(&tmp, &home, &["symbolic-ref", "HEAD", "refs/heads/main"]);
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
        // 실제 하네스를 띄우지 않는다: 갱신은 하네스 설정 반영(R7-05)의 한도 조회로 PATH 의 하네스를 띄운다. 하네스가 없는 PATH 에서는 그 안내
        // 한 줄(`사용 한도를 반영하지 않은 하네스(…`)이 표준 오류에 나오므로, 훅 세트 줄만 보는 이 시험에서는 그 줄을 뺀다.
        cmd.env("PATH", common::isolated_path(&self.tmp.0));
        cmd.arg("--home").arg(&self.home).args(args).current_dir(&self.home);
        let output = cmd.output().unwrap();
        let err: String = String::from_utf8(output.stderr).unwrap().lines().filter(|line| !line.starts_with(CTX_SKIPPED_NOTICE)).map(|line| format!("{line}\n")).collect();
        Run { code: output.status.code().expect("종료 코드"), out: String::from_utf8(output.stdout).unwrap(), err }
    }

    fn path(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.home.clone(), |path, part| path.join(part))
    }
}

const CLAUDE: (&str, &str, &[&str]) = ("claude", "claude_code", &["CLAUDE.md", SETTINGS]);
const OPENCODE: (&str, &str, &[&str]) = ("opencode", "opencode", &["AGENTS.md", ".opencode/opencode.jsonc"]);

fn hook_lines(err: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut following = false;
    for line in err.lines() {
        if line.starts_with(UPDATE_HEAD) || line.starts_with(ENTRY_HEAD) {
            following = true;
            out.push(line);
        } else if following && line.starts_with("    ") {
            out.push(line);
        } else {
            following = false;
        }
    }
    out
}

#[test]
fn update_reports_hook_sets_and_blocks_on_forward_findings() {
    // ── 출하본 그대로(홈에 실행 파일 없음): 훅 줄 0 ──
    let healthy = UpdateHome::new("upd-hook-ok", &[CLAUDE]);
    let run = healthy.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(hook_lines(&run.err).is_empty(), "{}", run.err);
    healthy.commit();

    // ── 진입점이 빠진 settings.json(Agent 묶음): 알림 셋과 0 ──
    let settings = std::fs::read_to_string(healthy.path(SETTINGS)).unwrap();
    write(&healthy.path(SETTINGS), settings.replacen("\"matcher\": \"Agent\"", "\"matcher\": \"AgentX\"", 1).as_bytes());
    let run = healthy.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(
        hook_lines(&run.err),
        [
            "⚠️  어댑터 훅 진입점 누락(claude) — .claude/settings.json 에 PreToolUse 진입점(matcher 'Agent' → pm hook claude delegate-channel)이 없다 — 이 진입점의 가드는 실행되지 않는다.",
            "    → pm config sync-adapter-config --accept .claude/settings.json (이 판의 진입점을 담은 config 로 되돌린다)",
            "    → 채택자가 그 이벤트의 훅을 의도적으로 끈 상태면 이 줄은 무시해도 된다(차단 아님)",
        ]
    );
    assert!(!run.err.contains("[중단]"), "{}", run.err);

    // ── 모르는 훅 이름: --dry-run 은 소견·dry-run 표시와 0, 첫 갱신(엔진 파일 적용)은 문 B 와 1, 다음 갱신(변경 0)은 문 A 와 1 ──
    let bare = UpdateHome::new("upd-hook-bare", &[CLAUDE]);
    let shipped_settings = std::fs::read(bare.path(SETTINGS)).unwrap();
    let unknown = String::from_utf8(shipped_settings.clone()).unwrap().replacen("hook claude git-check\"", "hook claude git-checks\"", 1);
    write(&bare.path(SETTINGS), unknown.as_bytes());
    bare.commit();
    let dry = bare.pm(&["update", "--finish", "--dry-run"]);
    assert_eq!(dry.code, 0, "{}", dry.err);
    let lines = hook_lines(&dry.err);
    assert!(lines[0].starts_with(&format!("{UPDATE_HEAD}(claude) — .claude/settings.json 이 부르는 훅 이름 `git-checks` ")), "{}", dry.err);
    assert_eq!(lines.last(), Some(&DRY_RUN_NOTE), "{}", dry.err);
    // 소견 줄 묶음(바뀐 이름이 빠뜨린 진입점 알림 포함, dry-run 표시 제외).
    let finding = lines[..lines.len() - 1].join("\n");
    assert!(!dry.err.contains("[중단]"), "{}", dry.err);
    let first = bare.pm(&["update", "--finish"]);
    assert_eq!(first.code, 1, "{}", first.err);
    let count: usize = first.out.lines().find_map(|line| line.strip_prefix("✓ ").and_then(|rest| rest.strip_suffix(" 파일 동기화"))).expect("동기화 줄").parse().unwrap();
    assert!(count > 0);
    assert_eq!(
        first.err,
        format!(
            "{finding}\n[중단] 엔진 파일 {count}건은 적용됐지만 설치된 훅 세트가 채택자 config 가 요구하는 버전이 아니다 — 위 해결 방법을 적용한 뒤 pm update 를 다시 실행하라(방치하면 훅이 도구 호출을 막는다).\n"
        )
    );
    bare.commit();
    let again = bare.pm(&["update", "--finish"]);
    assert_eq!(again.code, 1, "{}", again.err);
    assert_eq!(again.err, format!("{finding}\n{GATE_A}\n"));
    assert!(!again.out.contains("최신 — 변경 없음."), "막힌 실행은 변경 없음 줄을 내지 않는다: {}", again.out);
    write(&bare.path(SETTINGS), &shipped_settings);
    bare.commit();
    let healed = bare.pm(&["update", "--finish"]);
    assert_eq!((healed.code, healed.out.as_str(), healed.err.as_str()), (0, format!("{}최신 — 변경 없음.\n", common::kept_install_line(&bare.tmp.0)).as_str(), ""));

    // ── 깨진 settings.json: 엔진 오류 1 ──
    write(&bare.path(SETTINGS), b"[");
    let broken = bare.pm(&["update", "--finish", "--dry-run"]);
    assert_eq!(broken.code, 1, "{}", broken.err);
    assert!(broken.err.contains("AdapterConfigChannelUnavailable") && broken.err.contains(SETTINGS), "{}", broken.err);

    // ── 조합 설치(claude+opencode): 갱신 한 번 뒤 소견 0, 훅 줄 0 ──
    let combined = UpdateHome::new("upd-hook-combo", &[CLAUDE, OPENCODE]);
    let run = combined.pm(&["update", "--finish"]);
    assert_eq!(run.code, 0, "{}", run.err);
    assert!(hook_lines(&run.err).is_empty(), "{}", run.err);
    combined.commit();
    let run = combined.pm(&["update", "--finish"]);
    assert_eq!((run.code, run.out.as_str(), run.err.as_str()), (0, format!("{}최신 — 변경 없음.\n", common::kept_install_line(&combined.tmp.0)).as_str(), ""));
}
