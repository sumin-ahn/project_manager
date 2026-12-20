//! 출하 Claude Code 설정의 Bash 시간 상한·자동 압축 토글과 엔진의 위임 최악 예산의 관계, 그 값을 말하는 출하 문서(T-1160 R9-04).
//!
//! Python `tests/test_settings_hygiene.py` 의 출하 설정 몫과 `tests/test_idle_progress_watchdog.py::test_pm_env_cards_match_shipped_bash_cap`
//! 을 옮겼다. 저장소의 `templates/` 와 뿌리 `.claude/` 를 읽고, 엔진 예산은 설정이 없는 임시 홈에서 잰다(출하 기본값).

use pm_infra::env::Env;
use pm_infra::harness::delegate_env::{harness_timeout_budget, max_declared_execution_path_budget};
use pm_infra::harness::watchdog::{process_cleanup_budget_per_attempt, HARNESS_CAP_MARGIN_SEC, HARNESS_CAP_MEASURED_AUX_BUDGET_SEC};
use pm_infra::paths::home_at;
use pm_pycompat::pyjson::{loads, JValue};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 설정 없는 임시 홈(끝나면 지운다).
struct EmptyHome(PathBuf);

impl EmptyHome {
    fn new() -> EmptyHome {
        let path = std::env::temp_dir().join(format!("pm-shipped-caps-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(path.join(".project_manager")).unwrap();
        EmptyHome(path)
    }

    fn home(&self) -> pm_core::home::Home {
        home_at(&self.0, None, None).unwrap()
    }
}

impl Drop for EmptyHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 실측된 로컬 GPU 위임 시간(초) — 하네스 상한이 담아야 한다.
const LOCAL_GPU_DELEGATION_SEC: u64 = 3 * 3600;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn read(parts: &[&str]) -> String {
    let path = parts.iter().fold(repo(), |path, part| path.join(part));
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn claude_settings() -> JValue {
    loads(&read(&["templates", "claude_code", ".claude", "settings.json"])).expect("출하 settings.json 은 JSON 이다")
}

/// 출하 설정의 (Bash 기본 시간, Bash 상한) 밀리초.
fn bash_timeouts_ms() -> (u64, u64) {
    let settings = claude_settings();
    let value = |key: &str| -> u64 {
        settings.get("env").and_then(|env| env.get(key)).and_then(JValue::as_str).unwrap_or_else(|| panic!("env.{key} 없음")).parse().unwrap()
    };
    (value("BASH_DEFAULT_TIMEOUT_MS"), value("BASH_MAX_TIMEOUT_MS"))
}

/// opencode PM 지침의 셸 도구 호출 `timeout: <ms>` 값.
fn opencode_cap_ms() -> u64 {
    let text = read(&["templates", "opencode", ".opencode", "pm-instructions.md"]);
    let start = text.find("`timeout: ").expect("opencode PM 지침에 셸 도구 timeout 안내가 없다") + "`timeout: ".len();
    text[start..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()
}

/// 설정 없는 임시 홈에서 잰 위임 최악 예산(초) — 출하 기본 프로필과 기본 노브.
fn worst_budget() -> u64 {
    let empty = EmptyHome::new();
    max_declared_execution_path_budget(&empty.home(), &Env::from_pairs::<&str, &str>([])).unwrap()
}

/// 출하 settings.json 이 JSON 으로 읽히고 Bash 시간 노브 둘을 모두 가진다(Python `test_settings_json_valid`, `test_ship_template_has_critical_env`).
#[test]
fn ship_template_is_json_with_both_bash_timeouts() {
    let settings = claude_settings();
    for key in ["BASH_DEFAULT_TIMEOUT_MS", "BASH_MAX_TIMEOUT_MS"] {
        assert!(settings.get("env").and_then(|env| env.get(key)).is_some(), "env.{key} 없음");
    }
}

/// 자동 압축 토글은 맨 위 `autoCompactEnabled: true` 하나이고 env 의 겹친 토글이 없다(Python `test_ship_template_autocompact_canonical_toggle_only`).
#[test]
fn ship_template_autocompact_canonical_toggle_only() {
    let settings = claude_settings();
    assert_eq!(settings.get("autoCompactEnabled"), Some(&JValue::Bool(true)));
    assert!(settings.get("env").and_then(|env| env.get("DISABLE_AUTO_COMPACT")).is_none());
}

/// 위임 최악 예산(primary+fallback) + 여유가 Claude Bash 상한과 opencode 셸 도구 상한 모두 이하다. 최악 경로는 opencode 두 시도
/// (Python `test_declared_wall_backstops_stay_under_harness_bash_cap`).
#[test]
fn declared_wall_backstops_stay_under_harness_bash_cap() {
    let worst = worst_budget();
    assert_eq!(worst, 2 * (14400 + 2 * 90 + 3 * 10));
    let empty = EmptyHome::new();
    let home = empty.home();
    let none = Env::from_pairs::<&str, &str>([]);
    assert_eq!(harness_timeout_budget(&home, &none, "codex", 3600).unwrap() + harness_timeout_budget(&home, &none, "opencode", 14400).unwrap(), 18220);
    let (_, claude_cap) = bash_timeouts_ms();
    for (surface, cap_ms) in [("claude settings", claude_cap), ("opencode instructions", opencode_cap_ms())] {
        assert!((worst + HARNESS_CAP_MARGIN_SEC) * 1000 <= cap_ms, "{surface}: 최악 {worst}s + 여유 {HARNESS_CAP_MARGIN_SEC}s > 상한 {cap_ms}ms");
    }
}

/// Bash 기본 시간은 상한보다 작고 위임 최악 예산을 담지 않는다(Python `test_claude_default_timeout_is_tight_and_not_a_delegation_budget`).
#[test]
fn claude_default_timeout_is_tight_and_not_a_delegation_budget() {
    let (default_ms, max_ms) = bash_timeouts_ms();
    assert!(default_ms < max_ms, "{default_ms} >= {max_ms}");
    assert!(default_ms < worst_budget() * 1000, "기본 {default_ms}ms 가 위임 최악 예산을 담는다");
}

/// 하네스 상한이 실측 3시간 로컬 GPU 위임을 담는다(Python `test_harness_bash_cap_covers_local_gpu_delegation`).
#[test]
fn harness_bash_cap_covers_local_gpu_delegation() {
    assert!(bash_timeouts_ms().1 > LOCAL_GPU_DELEGATION_SEC * 1000);
}

/// 정리 예산은 시도마다 10초이고 여유는 실측 보조 단계를 10초 경계로 올린 10초다. 출하 상한의 실제 남는 공간은 여유의 두 배 이상이다
/// (Python `test_harness_bash_cap_margin_is_positive`).
#[test]
fn harness_bash_cap_margin_is_positive() {
    assert_eq!(process_cleanup_budget_per_attempt(), 10.0);
    assert_eq!(HARNESS_CAP_MARGIN_SEC, HARNESS_CAP_MEASURED_AUX_BUDGET_SEC.div_ceil(10) * 10);
    assert_eq!(HARNESS_CAP_MARGIN_SEC, 10);
    let slack = bash_timeouts_ms().1 / 1000 - worst_budget();
    assert!(slack >= 2 * HARNESS_CAP_MARGIN_SEC, "남는 공간 {slack}s");
}

/// pm-env 카드 사본 넷(뿌리와 출하 셋, 딸린 참고 문서 포함)이 출하 settings 의 Bash 상한 값과 같은 글을 말한다(Python
/// `test_idle_progress_watchdog.py::test_pm_env_cards_match_shipped_bash_cap`).
#[test]
fn pm_env_cards_match_shipped_bash_cap() {
    let (_, cap_ms) = bash_timeouts_ms();
    let cards: [&[&str]; 4] = [
        &[".claude", "skills", "pm-env"],
        &["templates", "claude_code", ".claude", "skills", "pm-env"],
        &["templates", "codex", ".agents", "skills", "pm-env"],
        &["templates", "opencode", ".claude", "skills", "pm-env"],
    ];
    for card in cards {
        let mut text = read(&[card, &["SKILL.md"]].concat());
        let details = card.iter().fold(repo(), |path, part| path.join(part)).join("references").join("operational-details.md");
        if details.is_file() {
            text.push('\n');
            text.push_str(&std::fs::read_to_string(&details).unwrap());
        }
        assert!(text.contains(&format!("출하 기본 {cap_ms}=")), "{card:?}");
        assert!(text.contains(&format!("`timeout: {cap_ms}`")) && !text.contains("OPENCODE_EXPERIMENTAL"), "{card:?}");
    }
}
