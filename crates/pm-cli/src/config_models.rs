//! `pm config delegate models --harness <이름> --json` — 하네스가 인정하는 모델 목록 한 줄 (Python `cli/config_models.cmd_delegate_models`)
//! 과 콘솔 `[m]` 의 위임 모델 안내(`_print_delegate_model_guidance`, R6-07 설계 11.3절).
//!
//! 응답은 `{"harness", "kind", "models", "variants"}`(이 차례, 비 ASCII 그대로)다. `variants` 는 모델별 추론 강도를 내는 원천(opencode)
//! 만 객체이고 그 밖은 null 이다. 지원 밖 하네스는 사용 오류 2, 조회 실패는 3 이다. 조회는 R4-05 `ModelListings::get` 이 진입 홈
//! 뿌리에서 이 프로세스 환경으로 돌리고, Ctrl+C 는 그 트리를 끊고 130 이다.

use pm_core::delegate_model_rules::model_alias_members;
use pm_core::exit::{EngineError, Exit, PmError};
use pm_infra::ctx::Ctx;
use pm_infra::harness::contract::{model_source, ListingError, ModelListings, ModelSource, ModelSourceKind, MODEL_SOURCE};
use pm_infra::install_fill::installed_harnesses;
use pm_infra::out::Out;
use pm_infra::stores::local_config;
use std::path::Path;
use pm_infra::process::{child_env_of, SystemClock};
use pm_pycompat::pyfmt::py_repr_str;
use pm_pycompat::pyjson::{dumps, JValue, JsonLayout};
use std::sync::Arc;

/// 안내에 보이는 실조회 모델 수의 상한(콘솔 한 화면, 전량은 조회 명령으로).
const DELEGATE_MODEL_LIST_LIMIT: usize = 12;
const ALIAS_KIND: &str = "alias";
const LIVE_KIND: &str = "live";

/// `pm config delegate models`.
pub(crate) fn delegate_models(ctx: &Ctx, harness: &str) -> Result<Exit, PmError> {
    let Some(source) = model_source(harness) else {
        let supported: Vec<&str> = MODEL_SOURCE.iter().map(|(name, _)| *name).collect();
        ctx.out.err_line(&format!("[중단] 미지원 harness {} — 지원: {}.", py_repr_str(harness), supported.join(", ")));
        return Ok(Exit::UsageError);
    };
    crate::delegate_sub::interruptible(ctx, |guard| {
        let child_env = child_env_of(ctx.env);
        let mut listings = ModelListings::new();
        let listing = match listings.get(source, &ctx.home.root, &child_env, ctx.env, &ctx.home.root, Arc::new(SystemClock), Some(guard)) {
            Ok(listing) => listing,
            Err(ListingError::Contract(error)) => {
                ctx.out.err_line(&format!("[중단] {harness} 모델 목록을 얻지 못했다 — {error}"));
                return Ok(Exit::Unsuccessful);
            }
            Err(ListingError::Engine(error)) => return Err(error.into()),
        };
        let kind = match source.kind {
            ModelSourceKind::Alias(_) => ALIAS_KIND,
            ModelSourceKind::Live { .. } => LIVE_KIND,
        };
        let variants = listing.variants.map_or(JValue::Null, |variants| {
            JValue::Obj(
                variants.into_iter().map(|(model, names)| (model, JValue::Arr(names.into_iter().map(JValue::Str).collect()))).collect(),
            )
        });
        let document = JValue::Obj(vec![
            ("harness".into(), JValue::Str(harness.to_string())),
            ("kind".into(), JValue::Str(kind.to_string())),
            ("models".into(), JValue::Arr(listing.models.into_iter().map(JValue::Str).collect())),
            ("variants".into(), variants),
        ]);
        ctx.out.machine_line(&dumps(&document, JsonLayout::OneLine));
        Ok(Exit::Success)
    })
}

/// 실조회 하나 — (원천, 조회 폴더) → 모델 목록.
pub(crate) type ModelLister<'l> = dyn FnMut(&ModelSource, &Path) -> Result<Vec<String>, ListingError> + 'l;

/// 콘솔 `[m]` — 이 홈의 설치 하네스(PATH)·local.conf(엄격 읽기)·실조회(홈 뿌리, 이 프로세스 환경, 처리기 없음)로 안내를 쓴다.
pub(crate) fn delegate_model_guidance(ctx: &Ctx) -> Result<(), PmError> {
    let installed = installed_harnesses(ctx.env, &ctx.home.root)?;
    let conf = guidance_conf(ctx)?;
    let child_env = child_env_of(ctx.env);
    let mut listings = ModelListings::new();
    let mut lister = |source: &ModelSource, cwd: &Path| {
        listings.get(source, cwd, &child_env, ctx.env, cwd, Arc::new(SystemClock), None).map(|listing| listing.models)
    };
    print_model_guidance(ctx.out, &ctx.home.root, &installed, &conf, &mut lister)
}

/// 안내가 읽는 local.conf(엄격 읽기 — 읽기 실패는 엔진 오류, 없으면 빈 값).
pub(crate) fn guidance_conf(ctx: &Ctx) -> Result<Vec<(String, String)>, PmError> {
    local_config(&ctx.home).map_err(|error| PmError::Engine(EngineError::from(error)))
}

/// 안내 본문(Python 바이트 그대로). 실조회는 `Live` 원천만 하고 조회 폴더는 홈 뿌리다. 계약 실패(모델 0개 포함)는 표준 오류 한 줄과
/// 형식 안내로 낮춘 사실, 엔진 오류는 올린다.
pub(crate) fn print_model_guidance(out: &Out, root: &Path, installed: &[&str], conf: &[(String, String)], lister: &mut ModelLister) -> Result<(), PmError> {
    out.line("");
    out.line("## 위임 모델 안내 (local.conf `delegate.<role>[.hard].model` 단일 진실):");
    if installed.is_empty() {
        out.line("  (설치된 하네스 없음 — 안내할 대상이 없다. 하네스를 설치한 뒤 다시 보라.)");
    }
    for harness in installed {
        let source = model_source(harness).expect("설치 하네스는 등록 하네스다");
        out.line(&format!("  - {harness}: 값 형식 {} · 확인 {}", source.value_format, source.how_to_check));
        if !matches!(source.kind, ModelSourceKind::Live { .. }) {
            continue;
        }
        let models = match lister(source, root) {
            Ok(models) => models,
            Err(ListingError::Contract(error)) => {
                out.err_line(&format!("{error} — 모델 자동해소 skip"));
                out.line(&format!("      ⚠ 목록 조회 실패 — 위 형식 안내로 수준을 낮춘다(사유는 위 stderr 한 줄). 직접 확인: {}", source.how_to_check));
                continue;
            }
            Err(ListingError::Engine(error)) => return Err(error.into()),
        };
        let shown = &models[..models.len().min(DELEGATE_MODEL_LIST_LIMIT)];
        out.line(&format!("      가용 모델 {}개: {}", models.len(), shown.join(", ")));
        if models.len() > shown.len() {
            out.line(&format!("      (앞 {}개만 표시 — 전량은 {})", shown.len(), source.how_to_check));
        }
    }
    let aliases = model_alias_members(conf);
    if aliases.is_empty() {
        out.line("  (`delegate.model_alias` 선언 없음 — 같은 기반 모델의 다른 표기를 묶을 때만 선언한다. 목록을 위해 만들 필요는 없다.)");
    } else {
        out.line("  이 환경에서 쓰는 모델 (`delegate.model_alias` 선언 멤버):");
        for (name, members) in aliases {
            out.line(&format!("    - {name}: {}", members.join(", ")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    //! Python `test_pm_config_console.py` 의 모델 안내 시험 아홉(옮김). 설치 하네스와 실조회는 주입한다(실제 하네스를 띄우지 않는다).
    use super::*;
    use crate::test_git::{ScriptedGit, TestHome};
    use pm_infra::harness::contract::HarnessContractError;
    use pm_infra::out::{Encoding, Sink};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    #[derive(Clone, Default)]
    struct Recorder(Rc<RefCell<Vec<u8>>>);

    impl std::io::Write for Recorder {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Recorder {
        fn text(&self) -> String {
            String::from_utf8(self.0.borrow().clone()).unwrap()
        }
    }

    /// 안내 한 번 — (표준 출력, 표준 오류, 조회한 (하네스 확인 글, 폴더)).
    fn guide(installed: &[&str], conf: &[(&str, &str)], answer: &dyn Fn() -> Result<Vec<String>, ListingError>) -> (String, String, Vec<(String, PathBuf)>) {
        let (stdout, stderr) = (Recorder::default(), Recorder::default());
        let out = Out::new(
            Sink { writer: Box::new(stdout.clone()), terminal: false, encoding: Encoding::Utf8 },
            Sink { writer: Box::new(stderr.clone()), terminal: false, encoding: Encoding::Utf8 },
        );
        let conf: Vec<(String, String)> = conf.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect();
        let mut seen = Vec::new();
        let mut lister = |source: &ModelSource, cwd: &Path| {
            seen.push((source.how_to_check.to_string(), cwd.to_path_buf()));
            answer()
        };
        print_model_guidance(&out, Path::new("/home-root"), installed, &conf, &mut lister).unwrap();
        out.finish().unwrap();
        (stdout.text(), stderr.text(), seen)
    }

    fn real(models: &[&str]) -> Result<Vec<String>, ListingError> {
        Ok(models.iter().map(|model| model.to_string()).collect())
    }

    #[test]
    fn model_guidance_cases() {
        let two = || real(&["provider/real-a", "provider/real-b"]);
        // lists_only_installed_harnesses: 설치된 claude 만, 조회 0.
        let (out, _, seen) = guide(&["claude"], &[], &two);
        assert!(out.contains("  - claude: 값 형식 별칭 또는 풀네임 · 확인 `claude --help` 의 모델 옵션 설명\n"), "{out}");
        assert!(!out.contains("opencode") && !out.contains("codex") && seen.is_empty(), "{out}");
        assert!(out.starts_with("\n## 위임 모델 안내 (local.conf `delegate.<role>[.hard].model` 단일 진실):\n"), "{out}");
        // shows_opencode_real_list·lists_models_in_the_home_folder: 실조회 한 번, 조회 폴더는 홈 뿌리.
        let (out, _, seen) = guide(&["opencode"], &[], &two);
        assert_eq!(seen, [("`opencode api GET /api/model --standalone`".to_string(), PathBuf::from("/home-root"))]);
        assert!(out.contains("      가용 모델 2개: provider/real-a, provider/real-b\n"), "{out}");
        // truncates_long_lists_and_points_at_the_query: 앞 12개와 전량 안내.
        let models: Vec<String> = (0..DELEGATE_MODEL_LIST_LIMIT + 3).map(|index| format!("provider/model-{index}")).collect();
        let long = || Ok(models.clone());
        let (out, _, _) = guide(&["opencode"], &[], &long);
        assert!(out.contains(&format!("      가용 모델 {}개: ", models.len())) && out.contains("provider/model-11\n"), "{out}");
        assert!(!out.contains("provider/model-12"), "{out}");
        assert!(out.contains("      (앞 12개만 표시 — 전량은 `opencode api GET /api/model --standalone`)\n"), "{out}");
        // degrades_loudly_when_the_query_fails: 계약 실패(모델 0개 포함)는 표준 오류 한 줄과 낮춘 사실, 형식 안내는 남는다.
        let failed = || Err(ListingError::Contract(HarnessContractError::new("opencode 모델 목록이 비었다")));
        let (out, err, _) = guide(&["opencode"], &[], &failed);
        assert_eq!(err, "opencode 모델 목록이 비었다 — 모델 자동해소 skip\n");
        assert!(out.contains("  - opencode: 값 형식 provider/model · ") && out.contains("      ⚠ 목록 조회 실패 — 위 형식 안내로 수준을 낮춘다(사유는 위 stderr 한 줄). 직접 확인: `opencode api GET /api/model --standalone`\n"), "{out}");
        // shows_declared_alias_members: 선언 멤버를 이름 차례로.
        let (out, _, _) = guide(&["claude"], &[("delegate.model_alias.high", "opus, claude-opus-5"), ("delegate.model_alias.fast", "haiku")], &two);
        assert!(out.ends_with("  이 환경에서 쓰는 모델 (`delegate.model_alias` 선언 멤버):\n    - fast: haiku\n    - high: opus, claude-opus-5\n"), "{out}");
        // does_not_require_alias_declaration·handles_no_installed_harness.
        let (out, _, _) = guide(&[], &[], &two);
        assert_eq!(
            out,
            "\n## 위임 모델 안내 (local.conf `delegate.<role>[.hard].model` 단일 진실):\n  (설치된 하네스 없음 — 안내할 대상이 없다. 하네스를 설치한 뒤 다시 보라.)\n  (`delegate.model_alias` 선언 없음 — 같은 기반 모델의 다른 표기를 묶을 때만 선언한다. 목록을 위해 만들 필요는 없다.)\n"
        );
        // 엔진 오류는 낮추지 않고 올린다.
        let engine = || Err(ListingError::Engine(EngineError::new("KeyboardInterrupt", "x")));
        let (stdout, stderr) = (Recorder::default(), Recorder::default());
        let out = Out::new(Sink { writer: Box::new(stdout), terminal: false, encoding: Encoding::Utf8 }, Sink { writer: Box::new(stderr), terminal: false, encoding: Encoding::Utf8 });
        let mut lister = |_: &ModelSource, _: &Path| engine();
        assert!(matches!(print_model_guidance(&out, Path::new("/r"), &["opencode"], &[], &mut lister), Err(PmError::Engine(_))));
    }

    /// without_injected_conf_reads_the_real_local_conf — 콘솔 `[m]` 은 홈의 local.conf 를 엄격하게 읽는다(UTF-8 아님은 엔진 오류).
    #[test]
    fn guidance_reads_the_home_local_conf_strictly() {
        let home = TestHome::new();
        let git = ScriptedGit::new();
        let ctx = home.ctx(&git);
        std::fs::write(&ctx.home.local_conf, "delegate.model_alias.high=opus, claude-opus-5\n").unwrap();
        assert_eq!(guidance_conf(&ctx).unwrap(), [("delegate.model_alias.high".to_string(), "opus, claude-opus-5".to_string())]);
        std::fs::write(&ctx.home.local_conf, b"user=\xff\n").unwrap();
        assert!(matches!(guidance_conf(&ctx), Err(PmError::Engine(error)) if error.kind == "UnicodeDecodeError"));
    }
}
