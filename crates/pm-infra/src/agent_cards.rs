//! 에이전트 카드 그리기 (Python `app/agent_cards.py` 의 `_card_sources`, `plan_agent_cards`, `draw_agent_cards`,
//! `refresh_agent_cards`). 카드(`<어댑터>/agents/` 의 PM 카드)는 위임 모델·추론 값을 clone 마다 다른 local.conf 값으로 그린다.
//!
//! 카드 원본은 실행 파일 안 판의 `<어댑터>/agents/` 아래 `.gitignore` 밖 파일이다(사용자 결정 U1 권고안 A 가정. Python 은 엔진
//! 패키지 사본 `agent_cards/<하네스>/`). 그리는 하네스는 설치 기록이 정한다(기록이 없으면 그리지 않는다). 카드 자리의 링크·폴더·
//! 일반 파일 아님과 조상 링크는 쓰기 전에 거절한다(Python 은 링크를 따라 홈 밖에 쓴다, D2·D3). conf 는 `conf_store::load` 값
//! 그대로다(옛 키 이름 바꾸기는 하지 않는다, C1).

use crate::ctx::Ctx;
use crate::harness::contract::{ListingCtx, ModelListings};
use crate::install_files::{preflight_render_outputs, rendered_text_matches_dest, write_render_outputs, DestError, DestRoot, RenderOutput};
use crate::install_receipt::{read_install_receipt, ReceiptError};
use crate::out::Out;
use crate::process::{child_env_of, SystemClock};
use crate::render::RenderCtx;
use crate::shipped::{self, render_shipped, ShippedError, ShippedFile};
use crate::skill_inventory::installed_skill_entry_names;
use crate::ticket_store::dominant_newline;
use pm_core::exit::EngineError;
use pm_core::install_rules::HARNESS_TEMPLATE_DIRS;
use pm_core::render_rules::{Draw, DrawKind, RenderError, RenderLeakError, CARD_HARNESS_BY_ADAPTER_DIR};
use pm_core::shipped_rules::template_key;
use std::fmt;
use std::sync::Arc;

pub use pm_core::install_rules::{session_reopen_notice, SESSION_REOPEN_NOTICE};

/// 카드 폴더 이름과 카드가 아닌 무시 파일 이름(`AGENT_CARD_IGNORE_NAME`).
const CARD_FOLDER: &str = "agents";
const CARD_IGNORE_NAME: &str = ".gitignore";
/// 부트스트랩 알림 줄에 적는 카드 경로 수(`_NOTICE_PATH_LIMIT`). 넘으면 ` …` 로 줄인다.
const NOTICE_PATH_LIMIT: usize = 3;
/// 다시 그리는 명령(Python 글 그대로, 9단계 교체에서 바꾼다).
const REDRAW_COMMAND: &str = "pm-config init";
const LF: &str = "\n";

/// 카드 그리기 실패 — 그리기 오류(`RenderLeakError`, 부르는 쪽이 `[중단]`·알림으로 낸다), 설치 기록, 자리 거절·쓰기, 그 밖.
#[derive(Debug)]
pub enum CardError {
    Render(RenderLeakError),
    Receipt(ReceiptError),
    Dest(DestError),
    Engine(EngineError),
}

impl fmt::Display for CardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CardError::Render(error) => write!(f, "{error}"),
            CardError::Receipt(error) => write!(f, "{error}"),
            CardError::Dest(error) => write!(f, "{error}"),
            CardError::Engine(error) => write!(f, "{}: {}", error.kind, error.detail),
        }
    }
}

impl From<CardError> for EngineError {
    fn from(error: CardError) -> Self {
        match error {
            CardError::Render(error) => EngineError::new(RenderLeakError::TYPE_NAME, error.0),
            CardError::Receipt(error) => error.into(),
            CardError::Dest(error) => error.into(),
            CardError::Engine(error) => error,
        }
    }
}

impl From<ReceiptError> for CardError {
    fn from(error: ReceiptError) -> Self {
        CardError::Receipt(error)
    }
}

impl From<DestError> for CardError {
    fn from(error: DestError) -> Self {
        CardError::Dest(error)
    }
}

impl From<EngineError> for CardError {
    fn from(error: EngineError) -> Self {
        CardError::Engine(error)
    }
}

impl From<ShippedError> for CardError {
    fn from(error: ShippedError) -> Self {
        match error {
            ShippedError::Render(RenderError::Leak(error)) => CardError::Render(error),
            ShippedError::Render(RenderError::Engine(error)) => CardError::Engine(error),
            ShippedError::Render(other) => CardError::Engine(EngineError::new(other.type_name().to_string(), other.to_string())),
            other => CardError::Engine(EngineError::new("RuntimeError", other.to_string())),
        }
    }
}

/// 그릴 카드 하나 — 홈 상대 카드 경로, 하네스, 원본(실행 파일 안 출하 파일).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardTarget {
    pub relpath: String,
    pub harness: &'static str,
    pub source: ShippedFile,
}

/// 하네스의 호출 표기 판(`HARNESS_TEMPLATE_DIRS`).
fn notation_dirs(harness: &str) -> Vec<String> {
    HARNESS_TEMPLATE_DIRS.iter().filter(|(name, _)| *name == harness).flat_map(|(_, dirs)| dirs.iter().map(|dir| dir.to_string())).collect()
}

/// `_card_sources` + 자리 확인 — 설치 기록의 하네스마다(어댑터 표 차례) 판의 카드 원본(이름 차례)을 `<어댑터>/agents/<이름>`
/// 으로 놓고, 쓰기 전에 자리를 확인한다(쓰지 않는다). 기록이 없으면 빈 목록이다.
pub fn card_targets(root: &DestRoot, out: &Out) -> Result<Vec<CardTarget>, CardError> {
    let Some(installed) = read_install_receipt(root.path(), out)? else { return Ok(Vec::new()) };
    let mut targets = Vec::new();
    for (adapter, harness) in CARD_HARNESS_BY_ADAPTER_DIR {
        if !installed.contains(&harness) {
            continue;
        }
        let tree = HARNESS_TEMPLATE_DIRS.iter().find(|(name, _)| *name == harness).map_or("", |(_, dirs)| dirs[0]);
        let prefix = template_key(tree, &format!("{adapter}/{CARD_FOLDER}/"));
        for file in shipped::files() {
            let Some(name) = file.key.strip_prefix(prefix.as_str()) else { continue };
            if name.contains('/') || name == CARD_IGNORE_NAME {
                continue;
            }
            targets.push(CardTarget { relpath: format!("{adapter}/{CARD_FOLDER}/{name}"), harness, source: file });
        }
    }
    let relpaths: Vec<&str> = targets.iter().map(|target| target.relpath.as_str()).collect();
    preflight_render_outputs(root, &relpaths)?;
    Ok(targets)
}

/// `plan_agent_cards` — 없거나 디스크 글과 다른 카드만 그려 돌려준다(쓰지 않는다). 비교는 추론 값 확인 없이 그린 글로 하고,
/// 쓸 카드만 확인을 켜고 다시 그린다. 그리기 오류가 하나라도 나면 그 오류로 끝난다.
pub fn plan_agent_cards(
    render: &RenderCtx,
    root: &DestRoot,
    targets: &[CardTarget],
    conf: &[(String, String)],
) -> Result<Vec<RenderOutput>, CardError> {
    let mut outputs = Vec::new();
    for target in targets {
        let draw = Draw { kind: DrawKind::Full, notation: Some(notation_dirs(target.harness)), flat_command: None, codex_detail: None };
        let draft = render_shipped(render, &target.source, conf, &draw, Some(&target.relpath), false)?;
        if rendered_text_matches_dest(root, &target.relpath, &draft)? {
            continue;
        }
        let text = render_shipped(render, &target.source, conf, &draw, Some(&target.relpath), true)?;
        let new_file_newline = std::str::from_utf8(target.source.bytes).map_or(LF, |source| dominant_newline(source, LF));
        outputs.push(RenderOutput { relpath: target.relpath.clone(), text, new_file_newline });
    }
    Ok(outputs)
}

/// 실행 홈의 그리기 맥락(설치된 스킬 이름, 이 프로세스 환경, 모델 목록 조회)으로 `body` 를 돌린다.
fn with_render_ctx<T>(ctx: &Ctx, body: impl FnOnce(&RenderCtx) -> Result<T, CardError>) -> Result<T, CardError> {
    let skills = installed_skill_entry_names(&ctx.home)?;
    let child_env = child_env_of(ctx.env);
    let mut listings = ModelListings::new();
    let listing = ListingCtx {
        listings: std::cell::RefCell::new(&mut listings),
        env: ctx.env,
        base: &ctx.home.root,
        clock: Arc::new(SystemClock),
        interrupt: None,
    };
    body(&RenderCtx { home_root: &ctx.home.root, child_env: &child_env, listing: &listing, skill_names: &skills })
}

/// 이 홈 local.conf 의 값(없으면 빈 값).
fn local_conf_values(ctx: &Ctx) -> Result<Vec<(String, String)>, CardError> {
    Ok(crate::conf_store::load(&ctx.home.local_conf).map_err(EngineError::from)?.values)
}

/// `draw_agent_cards` — 이 clone 의 local.conf 로 없거나 다른 카드를 그린다(init·설치 끝). 쓴 카드 경로를 돌려준다.
pub fn draw_agent_cards(ctx: &Ctx, root: &DestRoot, targets: &[CardTarget]) -> Result<Vec<String>, CardError> {
    let conf = local_conf_values(ctx)?;
    let outputs = with_render_ctx(ctx, |render| plan_agent_cards(render, root, targets, &conf))?;
    write_render_outputs(root, &outputs)?;
    if !outputs.is_empty() {
        ctx.out.line(&format!("  ✓ 에이전트 카드 {}개를 이 PC 의 local.conf 값으로 그렸습니다", outputs.len()));
    }
    Ok(outputs.into_iter().map(|output| output.relpath).collect())
}

/// `refresh_agent_cards` — 부트스트랩용. 없거나 다른 카드를 다시 그리고 알릴 한 줄을 돌려준다(바뀐 것이 없으면 None). 그리기
/// 오류면 아무 카드도 쓰지 않고 그 원인을 한 줄로 돌려준다(세션 시작을 막지 않는다). 그 밖의 오류는 그대로 올린다.
pub fn refresh_agent_cards(ctx: &Ctx) -> Result<Option<String>, CardError> {
    let root = DestRoot::pin(&ctx.home.root)?;
    let targets = card_targets(&root, ctx.out)?;
    let conf = local_conf_values(ctx)?;
    let outputs = match with_render_ctx(ctx, |render| plan_agent_cards(render, &root, &targets, &conf)) {
        Ok(outputs) => outputs,
        Err(CardError::Render(error)) => {
            return Ok(Some(format!("⚠ 에이전트 카드를 다시 그리지 못했다(지금 카드는 그대로): {error} 다시 그리는 명령: {REDRAW_COMMAND}")));
        }
        Err(error) => return Err(error),
    };
    if outputs.is_empty() {
        return Ok(None);
    }
    write_render_outputs(&root, &outputs)?;
    let shown: Vec<&str> = outputs.iter().take(NOTICE_PATH_LIMIT).map(|output| output.relpath.as_str()).collect();
    let more = if outputs.len() > NOTICE_PATH_LIMIT { " …" } else { "" };
    let notice = format!("✓ 에이전트 카드 {}개를 엔진 원본과 이 PC 의 local.conf 로 다시 그렸다 ({}{more}).", outputs.len(), shown.join(", "));
    let relpaths: Vec<&str> = outputs.iter().map(|output| output.relpath.as_str()).collect();
    Ok(Some(match session_reopen_notice(&relpaths) {
        Some(reopen) => format!("{notice} {reopen}"),
        None => notice,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board_git::testhome::{hermetic_env, Memory};
    use crate::env::Env;
    use crate::git::scripted::ScriptedGit;
    use crate::out::{Encoding, Sink};
    use crate::tempdir::TempDir;
    use crate::worktree_git::slot_fixture::FIXED_CLOCK;
    use pm_core::home::Home;
    use pm_core::render_rules::DELEGATE_MODEL_CONF_KEYS;
    use std::path::Path;

    /// 위임 프로필 다섯(Python `_ADOPTER0_DELEGATE_CONF` 와 같은 꼴) — 하네스, 모델, 추론.
    fn delegate_conf(harness: &str, model: &str) -> String {
        [("developer", "high"), ("developer.hard", "high"), ("researcher", "high"), ("architect", "max"), ("code-reviewer", "max")]
            .iter()
            .map(|(profile, reasoning)| {
                format!("delegate.{profile}.harness={harness}\ndelegate.{profile}.model={model}\ndelegate.{profile}.reasoning={reasoning}\n")
            })
            .collect()
    }

    struct Cards {
        _dir: TempDir,
        home: Home,
        env: Env,
        out: Out,
        stdout: Memory,
        stderr: Memory,
    }

    impl Cards {
        fn new(harnesses: Option<&str>, conf: &str) -> Cards {
            let dir = TempDir::new();
            let root = dir.path().join("home");
            std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
            if let Some(list) = harnesses {
                std::fs::write(root.join(".project_manager/install.json"), format!("{{\"schema\": 2, \"harnesses\": [{list}]}}")).unwrap();
            }
            std::fs::write(root.join(".project_manager/local.conf"), conf).unwrap();
            let home = crate::paths::home_at(&root, None, None).unwrap();
            let env = hermetic_env(dir.path());
            let (stdout, stderr) = (Memory::default(), Memory::default());
            let sink = |writer: Box<dyn std::io::Write>| Sink { writer, terminal: true, encoding: Encoding::Utf8 };
            let out = Out::new(sink(Box::new(stdout.clone())), sink(Box::new(stderr.clone())));
            Cards { _dir: dir, home, env, out, stdout, stderr }
        }

        fn root(&self) -> &Path {
            &self.home.root
        }

        fn with_ctx<T>(&self, body: impl FnOnce(&Ctx) -> T) -> T {
            let git = ScriptedGit::new();
            let ctx = Ctx { home: self.home.clone(), cwd: &self.home.root, env: &self.env, git: &git, out: &self.out, clock: &FIXED_CLOCK };
            body(&ctx)
        }

        fn draw(&self) -> Result<Vec<String>, CardError> {
            self.with_ctx(|ctx| {
                let root = DestRoot::pin(&ctx.home.root)?;
                let targets = card_targets(&root, ctx.out)?;
                draw_agent_cards(ctx, &root, &targets)
            })
        }

        fn card(&self, rel: &str) -> String {
            std::fs::read_to_string(self.root().join(rel)).unwrap()
        }
    }

    fn line_with<'a>(text: &'a str, start: &str) -> &'a str {
        text.lines().find(|line| line.trim_start_matches("# ").starts_with(start)).unwrap_or("")
    }

    /// 설치 기록이 없는 홈(제품 checkout)은 카드를 그리지 않는다(Python `test_product_checkout_draws_no_agent_cards`).
    #[test]
    fn no_receipt_draws_no_cards() {
        let cards = Cards::new(None, &delegate_conf("claude", "opus"));
        assert!(cards.draw().unwrap().is_empty());
        assert!(!cards.root().join(".claude").exists());
    }

    /// claude 카드 다섯이 local.conf 의 모델·추론 값으로 그려지고 다시 열기 알림 대상이다(Python
    /// `test_agent_card_renders_conf_model_through_local_conf`, `test_render_text_claude_cards_render_conf_reasoning`,
    /// `test_cards_render_local_conf_values_through_the_real_path`). 다시 그리면 쓰지 않는다.
    #[test]
    fn claude_cards_render_local_conf_values() {
        let cards = Cards::new(Some("\"claude\""), &format!("project.name=Acme\n{}", delegate_conf("claude", "opus")));
        let drawn = cards.draw().unwrap();
        assert_eq!(drawn, [
            ".claude/agents/architect.md",
            ".claude/agents/code-reviewer.md",
            ".claude/agents/developer-hard.md",
            ".claude/agents/developer.md",
            ".claude/agents/researcher.md"
        ]);
        cards.out.flush();
        assert_eq!(cards.stdout.text(), "  ✓ 에이전트 카드 5개를 이 PC 의 local.conf 값으로 그렸습니다\n");
        for (name, effort) in [("architect", "max"), ("code-reviewer", "max"), ("developer", "high"), ("developer-hard", "high"), ("researcher", "high")] {
            let text = cards.card(&format!(".claude/agents/{name}.md"));
            assert_eq!(line_with(&text, "model:"), "model: \"opus\"", "{name}");
            assert_eq!(line_with(&text, "effort:"), format!("effort: \"{effort}\""), "{name}");
            assert!(!text.contains("{{"), "{name}");
        }
        assert_eq!(session_reopen_notice(&drawn), Some(SESSION_REOPEN_NOTICE));
        assert!(cards.draw().unwrap().is_empty());
    }

    /// codex 카드는 TOML 필드로, opencode 카드는 모델 줄을 local.conf 값으로 그린다(Python `test_opencode_pro_model_local_conf_mapping`,
    /// `test_cards_render_local_conf_values_through_the_real_path` 의 codex 갈래).
    #[test]
    fn codex_and_opencode_cards_render() {
        let cards = Cards::new(Some("\"codex\", \"opencode\""), &format!("harness.opencode.pro_model=prov/pro\n{}", delegate_conf("codex", "gpt-x")));
        let drawn = cards.draw().unwrap();
        assert_eq!(drawn.len(), 11, "{drawn:?}");
        let developer = cards.card(".codex/agents/developer.toml");
        assert!(developer.contains("model = \"gpt-x\"\n") && developer.contains("model_reasoning_effort = \"high\"\n"), "{developer}");
        let pm = cards.card(".opencode/agents/pm.md");
        assert!(pm.contains("prov/pro"), "{pm}");
        assert!(drawn.iter().all(|rel| !cards.card(rel).contains("{{")));
    }

    /// 다른 하네스 프로필이면 모델·추론 줄이 함께 중화되고, 설정 안 한 모델은 TODO 로 중화된다(Python
    /// `test_unused_profile_neutralizes_model_and_reasoning_together`, `test_agent_card_unset_delegate_model_is_graceful_todo`).
    #[test]
    fn unused_and_unset_profiles_are_neutralized() {
        let cards = Cards::new(Some("\"claude\""), &delegate_conf("codex", "gpt-x"));
        cards.draw().unwrap();
        let text = cards.card(".claude/agents/developer.md");
        assert!(line_with(&text, "model:").starts_with("# model: "), "{text}");
        assert!(line_with(&text, "effort:").starts_with("# effort: "), "{text}");
        assert!(!text.lines().any(|line| line.starts_with("model:") || line.starts_with("effort:")), "{text}");
        let unset = Cards::new(Some("\"claude\""), "project.name=Acme\ndelegate.researcher.model=haiku\n");
        unset.draw().unwrap();
        let developer = unset.card(".claude/agents/developer.md");
        assert!(line_with(&developer, "model:").starts_with("# model: \"<model>\"") && developer.contains("delegate.developer.model="), "{developer}");
        assert!(!developer.contains("{{"));
        assert_eq!(line_with(&unset.card(".claude/agents/researcher.md"), "model:"), "model: \"haiku\"");
    }

    /// 빈 모델 값·빈 프로젝트 이름·하네스 허용값 밖 추론은 그리기 오류이고 카드를 하나도 쓰지 않는다(Python
    /// `test_agent_card_empty_delegate_model_is_loud_leak`, `test_empty_hard_model_fails_loud_with_the_conf_key`,
    /// `test_render_text_empty_local_conf_raises_with_hint`, `test_render_text_rejects_reasoning_outside_harness_ladder`).
    #[test]
    fn render_errors_write_no_card() {
        for (conf, needle) in [
            ("delegate.developer.model=\n".to_string(), "delegate.developer.model"),
            ("delegate.developer.hard.model=\n".to_string(), "{{DELEGATE_MODEL_DEVELOPER_HARD}}"),
            (delegate_conf("claude", "opus").replace("delegate.architect.reasoning=max", "delegate.architect.reasoning=ultra"), "delegate.architect.reasoning=ultra"),
        ] {
            let cards = Cards::new(Some("\"claude\""), &conf);
            match cards.draw() {
                Err(CardError::Render(error)) => assert!(error.0.contains(needle), "{needle}: {error}"),
                other => panic!("그리기 오류여야 한다: {other:?}"),
            }
            assert!(!cards.root().join(".claude").exists(), "{needle}");
        }
    }

    /// 같은 카드는 줄 끝이 달라도 쓰지 않고, 내용이 다르면 그 줄 끝(CRLF)으로 다시 쓴다(설계 실측 init_card_crlf_same·diff).
    #[test]
    fn crlf_cards_are_compared_ignoring_newlines_and_rewritten_with_crlf() {
        let cards = Cards::new(Some("\"claude\""), &delegate_conf("claude", "opus"));
        cards.draw().unwrap();
        let path = cards.root().join(".claude/agents/developer.md");
        let lf = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, lf.replace('\n', "\r\n")).unwrap();
        assert!(cards.draw().unwrap().is_empty());
        std::fs::write(&path, "old\r\ncard\r\n").unwrap();
        assert_eq!(cards.draw().unwrap(), [".claude/agents/developer.md"]);
        assert_eq!(std::fs::read(&path).unwrap(), lf.replace('\n', "\r\n").into_bytes());
    }

    /// 카드 자리가 링크·폴더이거나 `agents` 가 링크면 쓰기 전에 거절하고 홈 밖·홈 안에 아무것도 쓰지 않는다(설계 D2~D4).
    #[cfg(unix)]
    #[test]
    fn card_place_refusals_write_nothing() {
        for shape in ["card-link", "agents-link", "card-dir"] {
            let cards = Cards::new(Some("\"claude\""), &delegate_conf("claude", "opus"));
            let outside = cards.root().parent().unwrap().join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("developer.md"), "밖\n").unwrap();
            let agents = cards.root().join(".claude/agents");
            match shape {
                "card-link" => {
                    std::fs::create_dir_all(&agents).unwrap();
                    std::os::unix::fs::symlink(outside.join("developer.md"), agents.join("developer.md")).unwrap();
                }
                "agents-link" => {
                    std::fs::create_dir_all(cards.root().join(".claude")).unwrap();
                    std::os::unix::fs::symlink(&outside, &agents).unwrap();
                }
                _ => std::fs::create_dir_all(agents.join("developer.md")).unwrap(),
            }
            let error = cards.draw().unwrap_err();
            assert!(matches!(error, CardError::Dest(DestError::Refused(_))), "{shape}: {error}");
            assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1, "{shape}");
            assert_eq!(std::fs::read_to_string(outside.join("developer.md")).unwrap(), "밖\n", "{shape}");
            let written: Vec<_> = std::fs::read_dir(cards.root().join(".claude")).unwrap().collect();
            assert_eq!(written.len(), 1, "{shape}");
        }
    }

    /// 카드 토큰을 다른 역할 것으로 바꾸면 그린 결과가 달라진다(Python `test_card_conf_mismatch_is_red_on_the_resolution_path`, 민감도).
    #[test]
    fn swapped_card_token_changes_the_result() {
        let cards = Cards::new(Some("\"claude\""), &delegate_conf("claude", "opus").replace("delegate.architect.model=opus", "delegate.architect.model=other"));
        let original = shipped::file("templates/claude_code/.claude/agents/developer.md").unwrap();
        let swapped_text: &'static str =
            Box::leak(original.text().unwrap().replace("{{DELEGATE_MODEL_DEVELOPER}}", "{{DELEGATE_MODEL_ARCHITECT}}").into_boxed_str());
        let targets = [
            CardTarget { relpath: ".claude/agents/developer.md".into(), harness: "claude", source: original },
            CardTarget { relpath: ".claude/agents/swapped.md".into(), harness: "claude", source: ShippedFile { bytes: swapped_text.as_bytes(), ..original } },
        ];
        let conf = local_conf_values_of(&cards);
        let outputs = cards.with_ctx(|ctx| {
            let root = DestRoot::pin(&ctx.home.root).unwrap();
            with_render_ctx(ctx, |render| plan_agent_cards(render, &root, &targets, &conf)).unwrap()
        });
        assert_eq!(line_with(&outputs[0].text, "model:"), "model: \"opus\"");
        assert_eq!(line_with(&outputs[1].text, "model:"), "model: \"other\"");
    }

    fn local_conf_values_of(cards: &Cards) -> Vec<(String, String)> {
        crate::conf_store::load(&cards.home.local_conf).unwrap().values
    }

    /// 위임 토큰 표 전부가 어느 카드엔가 쓰이고, 세 카드 형식 모두 추론 토큰 다섯을 다 쓴다(Python
    /// `test_expected_consumption_covers_the_whole_token_table`, `test_reasoning_tokens_are_expected_in_every_card_format`).
    #[test]
    fn card_sources_consume_the_whole_delegate_token_table() {
        let cards = Cards::new(Some("\"claude\", \"codex\", \"opencode\""), "");
        let targets = cards.with_ctx(|ctx| card_targets(&DestRoot::pin(&ctx.home.root).unwrap(), ctx.out).unwrap());
        let token = |key: &str| format!("{{{{{key}}}}}");
        let table: Vec<&str> = DELEGATE_MODEL_CONF_KEYS.iter().map(|(key, _)| *key).collect();
        for key in &table {
            assert!(targets.iter().any(|target| target.source.text().unwrap().contains(&token(key))), "{key}");
        }
        let reasoning: Vec<&&str> = table.iter().filter(|key| key.starts_with("DELEGATE_REASONING_")).collect();
        assert_eq!(reasoning.len(), 5);
        for harness in ["claude", "codex", "opencode"] {
            for key in &reasoning {
                assert!(targets.iter().filter(|target| target.harness == harness).any(|target| target.source.text().unwrap().contains(&token(key))), "{harness} {key}");
            }
        }
        assert_eq!(targets.len(), 16);
    }

    /// 부트스트랩 다시 그리기: 그리기 오류면 알림 한 줄만 돌려주고 쓰지 않는다. 쓰면 앞 세 경로와 다시 열기 알림, 바뀐 것이 없으면 None.
    #[test]
    fn refresh_reports_drawn_cards_or_the_render_error() {
        let broken = Cards::new(Some("\"claude\""), "delegate.developer.model=\n");
        let notice = broken.with_ctx(refresh_agent_cards).unwrap().unwrap();
        assert!(notice.starts_with("⚠ 에이전트 카드를 다시 그리지 못했다(지금 카드는 그대로): ") && notice.ends_with(" 다시 그리는 명령: pm-config init"), "{notice}");
        assert!(!broken.root().join(".claude").exists());
        let cards = Cards::new(Some("\"claude\""), &delegate_conf("claude", "opus"));
        let notice = cards.with_ctx(refresh_agent_cards).unwrap().unwrap();
        assert_eq!(
            notice,
            format!("✓ 에이전트 카드 5개를 엔진 원본과 이 PC 의 local.conf 로 다시 그렸다 (.claude/agents/architect.md, .claude/agents/code-reviewer.md, .claude/agents/developer-hard.md …). {SESSION_REOPEN_NOTICE}")
        );
        assert_eq!(cards.with_ctx(refresh_agent_cards).unwrap(), None);
        cards.out.flush();
        assert_eq!(cards.stderr.text(), "");
    }
}
