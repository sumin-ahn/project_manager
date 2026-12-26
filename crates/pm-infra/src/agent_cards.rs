//! PM 에이전트 정의(`.opencode/agents/pm.md`) 그리기. OpenCode 의 주 에이전트 정의이고, 모델 값이 clone 마다 다른 local.conf 에 있어 이 PC 에서
//! 그린다.
//!
//! 원본은 실행 파일 안 OpenCode 판의 파일이다. 설치 기록에 OpenCode 가 없으면 그리지 않는다. 그 자리의 링크·폴더·일반 파일 아님과 조상 링크는
//! 쓰기 전에 거절한다.

use crate::ctx::Ctx;
use crate::install_files::{preflight_render_outputs, rendered_text_matches_dest, write_render_outputs, DestError, DestRoot, RenderOutput};
use crate::install_receipt::{read_install_receipt, ReceiptError};
use crate::out::Out;
use crate::shipped::{self, render_shipped, ShippedError};
use crate::ticket_store::dominant_newline;
use pm_core::exit::EngineError;
use pm_core::render_rules::{Draw, DrawKind, RenderLeakError, PM_CARD_REL};
use pm_core::shipped_rules::template_key;

const OPENCODE: &str = "opencode";
const LF: &str = "\n";

/// 그리기 실패 — 채우지 못한 자리(부르는 쪽이 `[중단]` 으로 낸다)와 그 밖.
#[derive(Debug)]
pub enum CardError {
    Render(RenderLeakError),
    Engine(EngineError),
}

impl From<CardError> for EngineError {
    fn from(error: CardError) -> Self {
        match error {
            CardError::Render(error) => EngineError::new(RenderLeakError::TYPE_NAME, error.0),
            CardError::Engine(error) => error,
        }
    }
}

impl From<ReceiptError> for CardError {
    fn from(error: ReceiptError) -> Self {
        CardError::Engine(error.into())
    }
}

impl From<DestError> for CardError {
    fn from(error: DestError) -> Self {
        CardError::Engine(error.into())
    }
}

impl From<ShippedError> for CardError {
    fn from(error: ShippedError) -> Self {
        match error {
            ShippedError::Render(error) => CardError::Render(error),
            other => CardError::Engine(EngineError::new("실행 오류", other.to_string())),
        }
    }
}

/// 설치 기록에 OpenCode 가 있고 디스크의 글이 `conf` 로 그린 글과 다르면 쓸 내용을 돌려준다. 자리를 먼저 확인하고, 쓰지 않는다.
pub fn plan_pm_card(root: &DestRoot, out: &Out, conf: &[(String, String)]) -> Result<Option<RenderOutput>, CardError> {
    if !read_install_receipt(root.path(), out)?.is_some_and(|installed| installed.contains(&OPENCODE)) {
        return Ok(None);
    }
    preflight_render_outputs(root, &[PM_CARD_REL])?;
    let source = shipped::file(&template_key(OPENCODE, PM_CARD_REL)).expect("실행 파일에 든 PM 에이전트 정의");
    let text = render_shipped(&source, conf, &Draw { kind: DrawKind::Full, flat_command: false })?;
    if rendered_text_matches_dest(root, PM_CARD_REL, &text)? {
        return Ok(None);
    }
    let new_file_newline = std::str::from_utf8(source.bytes).map_or(LF, |source| dominant_newline(source, LF));
    Ok(Some(RenderOutput { relpath: PM_CARD_REL.to_string(), text, new_file_newline }))
}

/// 이 clone 의 local.conf 로 그린 것과 다르면 쓴다(init·설치 끝).
pub fn draw_pm_card(ctx: &Ctx, root: &DestRoot) -> Result<(), CardError> {
    let conf = crate::conf_store::load(&ctx.home.local_conf).map_err(|error| CardError::Engine(error.into()))?.values;
    if let Some(output) = plan_pm_card(root, ctx.out, &conf)? {
        write_render_outputs(root, &[output])?;
        ctx.out.line(&format!("  ✓ {PM_CARD_REL} 를 이 PC 의 local.conf 값으로 그렸습니다"));
    }
    Ok(())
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
    use std::path::{Path, PathBuf};

    const DRAWN: &str = "  ✓ .opencode/agents/pm.md 를 이 PC 의 local.conf 값으로 그렸습니다\n";

    struct Card {
        _dir: TempDir,
        home: Home,
        env: Env,
        out: Out,
        stdout: Memory,
    }

    impl Card {
        fn new(harnesses: Option<&str>, conf: &str) -> Card {
            let dir = TempDir::new();
            let root = dir.path().join("home");
            std::fs::create_dir_all(root.join(".project_manager/.local")).unwrap();
            if let Some(list) = harnesses {
                std::fs::write(root.join(".project_manager/install.json"), format!("{{\"schema\": 2, \"harnesses\": [{list}]}}")).unwrap();
            }
            std::fs::write(root.join(".project_manager/local.conf"), conf).unwrap();
            let home = crate::paths::home_at(&root, None, None).unwrap();
            let env = hermetic_env(dir.path());
            let stdout = Memory::default();
            let sink = |writer: Box<dyn std::io::Write>| Sink { writer, terminal: true, encoding: Encoding::Utf8 };
            let out = Out::new(sink(Box::new(stdout.clone())), sink(Box::new(Memory::default())));
            Card { _dir: dir, home, env, out, stdout }
        }

        fn root(&self) -> &Path {
            &self.home.root
        }

        fn path(&self) -> PathBuf {
            self.root().join(PM_CARD_REL)
        }

        /// 그리고, 지금까지의 표준 출력을 돌려준다.
        fn draw(&self) -> Result<String, CardError> {
            let git = ScriptedGit::new();
            let ctx = Ctx { home: self.home.clone(), cwd: &self.home.root, env: &self.env, git: &git, out: &self.out, clock: &FIXED_CLOCK };
            draw_pm_card(&ctx, &DestRoot::pin(&self.home.root).unwrap())?;
            self.out.flush();
            Ok(self.stdout.text())
        }
    }

    /// 설치 기록이 없거나 OpenCode 가 없는 홈에는 아무것도 그리지 않는다.
    #[test]
    fn homes_without_opencode_draw_nothing() {
        for harnesses in [None, Some("\"claude\", \"codex\", \"agy\"")] {
            let card = Card::new(harnesses, "harness.opencode.pro_model=prov/pro\n");
            assert_eq!(card.draw().unwrap(), "");
            let left: Vec<_> = std::fs::read_dir(card.root()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
            assert_eq!(left, [".project_manager"]);
        }
    }

    /// 모델 값을 local.conf 에서 채우고, 값이 없으면 그 줄을 주석으로 바꿔 채우는 명령을 적는다. 다시 그리면 쓰지 않는다.
    #[test]
    fn the_model_comes_from_local_conf() {
        let card = Card::new(Some("\"claude\", \"opencode\""), "harness.opencode.pro_model=prov/pro\n");
        assert_eq!(card.draw().unwrap(), DRAWN);
        let text = std::fs::read_to_string(card.path()).unwrap();
        assert!(text.lines().any(|line| line == "model: \"prov/pro\"") && !text.contains("{{"), "{text}");
        assert!(!card.root().join(".claude").exists());
        assert_eq!(card.draw().unwrap(), DRAWN, "다시 그리면 줄도 파일도 더하지 않는다");
        let unset = Card::new(Some("\"opencode\""), "");
        unset.draw().unwrap();
        let text = std::fs::read_to_string(unset.path()).unwrap();
        assert!(text.contains("\n# model: \"<provider/model>\"  # TODO: pm config apply --set harness.opencode.pro_model="), "{text}");
    }

    /// 빈 모델 값은 그리기 오류이고 아무것도 쓰지 않는다.
    #[test]
    fn an_empty_model_writes_nothing() {
        let card = Card::new(Some("\"opencode\""), "harness.opencode.pro_model=\n");
        match card.draw() {
            Err(CardError::Render(error)) => assert!(error.0.contains("harness.opencode.pro_model="), "{error}"),
            other => panic!("그리기 오류여야 한다: {other:?}"),
        }
        assert!(!card.root().join(".opencode").exists());
    }

    /// 줄 끝만 다른 파일은 쓰지 않고, 내용이 다르면 그 줄 끝(CRLF)으로 다시 쓴다.
    #[test]
    fn crlf_is_kept() {
        let card = Card::new(Some("\"opencode\""), "harness.opencode.pro_model=prov/pro\n");
        card.draw().unwrap();
        let lf = std::fs::read_to_string(card.path()).unwrap();
        std::fs::write(card.path(), lf.replace('\n', "\r\n")).unwrap();
        assert_eq!(card.draw().unwrap(), DRAWN);
        std::fs::write(card.path(), "old\r\ncard\r\n").unwrap();
        assert_eq!(card.draw().unwrap(), DRAWN.repeat(2));
        assert_eq!(std::fs::read(card.path()).unwrap(), lf.replace('\n', "\r\n").into_bytes());
    }

    /// 그 자리가 링크나 폴더이거나 `agents` 가 링크면 쓰기 전에 거절하고 홈 밖과 홈 안에 아무것도 쓰지 않는다.
    #[cfg(unix)]
    #[test]
    fn unsafe_places_are_refused() {
        for shape in ["card-link", "agents-link", "card-dir"] {
            let card = Card::new(Some("\"opencode\""), "harness.opencode.pro_model=prov/pro\n");
            let outside = card.root().parent().unwrap().join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("pm.md"), "밖\n").unwrap();
            let agents = card.root().join(".opencode/agents");
            match shape {
                "card-link" => {
                    std::fs::create_dir_all(&agents).unwrap();
                    std::os::unix::fs::symlink(outside.join("pm.md"), card.path()).unwrap();
                }
                "agents-link" => {
                    std::fs::create_dir_all(card.root().join(".opencode")).unwrap();
                    std::os::unix::fs::symlink(&outside, &agents).unwrap();
                }
                _ => std::fs::create_dir_all(card.path()).unwrap(),
            }
            assert!(matches!(card.draw(), Err(CardError::Engine(_))), "{shape}");
            assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1, "{shape}");
            assert_eq!(std::fs::read_to_string(outside.join("pm.md")).unwrap(), "밖\n", "{shape}");
        }
    }
}
