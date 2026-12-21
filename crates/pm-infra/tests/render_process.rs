//! opencode 카드 그리기의 실제 프로세스 시험 — 가짜 `opencode`(Unix `sh`, Windows `.cmd`)를 자식 PATH 에 두고 모델 목록 조회로
//! variant 허용집합을 정하는 갈래를 본다(Python `test_pm_render.py` 의 opencode variant 시험 셋, `test_s9_install_runtime.py` 의
//! 두 실행 홈 시험). 카드 원본은 실행 파일에 넣은 `templates/opencode/.opencode/agents/researcher.md` 다.
//!
//! 가짜 실행 파일은 자식 프로세스(`sh -c 'cat > … && chmod 755 …'`)가 쓴다(쓰기와 실행이 겹치는 `Text file busy` 를 피한다).
//! 시험 폴더는 끝날 때(실패 길 포함) 지운다. 프로세스 전체 상태(환경 변수)를 바꾸지 않는다.

use pm_core::render_rules::{RenderError, RenderInput};
use pm_infra::env::Env;
use pm_infra::harness::contract::{ListingCtx, ModelListings};
use pm_infra::process::{child_env_of, ChildEnv, SystemClock};
use pm_infra::render::{render_adapter, RenderCtx};
use pm_infra::shipped;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

static COUNTER: AtomicUsize = AtomicUsize::new(0);
const RESEARCHER_KEY: &str = "templates/opencode/.opencode/agents/researcher.md";
const RESEARCHER_CARD: &str = ".opencode/agents/researcher.md";
const CALLS: &str = "opencode-calls.txt";
const LISTING_ARGS: &str = "api GET /api/model --standalone";
const VARIANT_MODEL: &str = "ollama/ornith1.5:35b-a3b";
const PLAIN_MODEL: &str = "ollama/glm-5.2:cloud";

/// 시험 폴더 — 끝날 때(실패 길 포함) 지운다.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn work(tag: &str) -> Scratch {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("render-process-{tag}-{}-{n}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(if cfg!(windows) { dir } else { dir.canonicalize().unwrap() })
}

/// 모델 목록 응답(variants 가 있는 모델 하나, 없는 모델 하나).
fn listing() -> String {
    let model = |name: &str, variants: &[&str]| {
        let (provider, id) = name.split_once('/').unwrap();
        let variants: Vec<String> = variants.iter().map(|v| format!("{{\"id\": \"{v}\"}}")).collect();
        format!("{{\"id\": \"{id}\", \"providerID\": \"{provider}\", \"variants\": [{}], \"limit\": {{\"context\": 200000, \"output\": 32000}}}}", variants.join(", "))
    };
    format!("{{\"location\": {{\"directory\": \".\"}}, \"data\": [{}, {}]}}\n", model(PLAIN_MODEL, &[]), model(VARIANT_MODEL, &["low", "medium", "high"]))
}

/// 가짜 `opencode` 를 `bin` 에 둔다 — 부를 때마다 작업 폴더와 인자를 `bin/opencode-calls.txt` 에 적고 목록을 낸다.
fn fake_opencode(bin: &Path) {
    std::fs::create_dir_all(bin).unwrap();
    std::fs::write(bin.join("output.txt"), listing()).unwrap();
    let calls = bin.join(CALLS);
    let output = bin.join("output.txt");
    if cfg!(windows) {
        let body = format!("@echo off\r\n>> \"{}\" echo %CD%\t%*\r\ntype \"{}\"\r\n", calls.display(), output.display());
        std::fs::write(bin.join("opencode.cmd"), body).unwrap();
    } else {
        let body = format!("#!/bin/sh\nprintf '%s\\t%s\\n' \"$(pwd -P)\" \"$*\" >> '{}'\ncat '{}'\n", calls.display(), output.display());
        let target = bin.join("opencode");
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg("cat > \"$1\" && chmod 755 \"$1\"")
            .arg("sh")
            .arg(&target)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(child.stdin.as_mut().unwrap(), body.as_bytes()).unwrap();
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
    }
}

/// 자식 환경 — Unix 는 PATH 만(가짜 폴더 + 시스템 폴더), Windows 는 이 프로세스 환경에 가짜 폴더를 PATH 앞에 둔다.
fn child_env(bin: &Path) -> ChildEnv {
    if cfg!(windows) {
        let mut env = child_env_of(&Env::capture());
        let joined = std::env::join_paths(
            std::iter::once(bin.to_path_buf()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())),
        )
        .unwrap();
        env.retain(|(name, _)| !name.eq_ignore_ascii_case("PATH"));
        env.push((OsString::from("PATH"), joined));
        env
    } else {
        vec![(OsString::from("PATH"), OsString::from(format!("{}:/usr/bin:/bin", bin.display())))]
    }
}

/// PATH 에 opencode 가 없는 자식 환경(빈 폴더 하나).
fn empty_path_env(empty: &Path) -> ChildEnv {
    std::fs::create_dir_all(empty).unwrap();
    vec![(OsString::from("PATH"), empty.as_os_str().to_os_string())]
}

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
}

/// 실행 홈 `home` 에서 researcher 카드를 그린다(Python `_render_opencode_researcher`).
fn render_researcher(home: &Path, child_env: &ChildEnv, operational: &[(&str, &str)], delegate_harness: &[(&str, &str)], empty_keys: &[&str])
    -> Result<String, RenderError> {
    let mut listings = ModelListings::new();
    let env = Env::from_pairs(Vec::<(String, String)>::new());
    let listing = ListingCtx { listings: std::cell::RefCell::new(&mut listings), env: &env, base: home, clock: Arc::new(SystemClock), interrupt: None };
    let skills: Vec<String> = Vec::new();
    let ctx = RenderCtx { home_root: home, child_env, listing: &listing, skill_names: &skills };
    let mut operational_values = pairs(&[("PROJECT_NAME", "Acme")]);
    operational_values.extend(pairs(operational));
    let empty: Vec<String> = empty_keys.iter().map(|key| key.to_string()).collect();
    let harness = pairs(delegate_harness);
    let input = RenderInput {
        operational: &operational_values,
        empty_keys: &empty,
        template_dirs: None,
        source: None,
        delegate_harness: &harness,
        card_path: Some(RESEARCHER_CARD),
        skill_names: &skills,
        check_reasoning: true,
    };
    let text = shipped::file(RESEARCHER_KEY).expect("넣은 researcher 카드").text().unwrap();
    render_adapter(&ctx, &text, &input)
}

const OPENCODE_PROFILE: [(&str, &str); 2] = [("DELEGATE_MODEL_RESEARCHER", "opencode"), ("DELEGATE_REASONING_RESEARCHER", "opencode")];
const CLAUDE_PROFILE: [(&str, &str); 2] = [("DELEGATE_MODEL_RESEARCHER", "claude"), ("DELEGATE_REASONING_RESEARCHER", "claude")];

fn calls(bin: &Path) -> Vec<(String, String)> {
    match std::fs::read_to_string(bin.join(CALLS)) {
        Ok(text) => text
            .replace("\r\n", "\n")
            .lines()
            .map(|line| {
                let (cwd, args) = line.split_once('\t').unwrap();
                (cwd.trim_end().to_string(), args.trim_end().to_string())
            })
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("{error}"),
    }
}

fn leak(result: Result<String, RenderError>) -> String {
    match result {
        Err(RenderError::Leak(error)) => error.0,
        other => panic!("누출 오류가 아니다: {other:?}"),
    }
}

/// 그 모델의 variants 에 있는 값은 `model:` 다음 줄 `variant:` 로 실리고 목록 조회는 한 번이다.
#[test]
fn opencode_card_renders_variant_from_model_variants() {
    let dir = work("variant");
    let bin = dir.0.join("bin");
    fake_opencode(&bin);
    let out = render_researcher(&dir.0, &child_env(&bin), &[("DELEGATE_MODEL_RESEARCHER", VARIANT_MODEL), ("DELEGATE_REASONING_RESEARCHER", "high")], &OPENCODE_PROFILE, &[])
        .unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[3], format!("model: \"{VARIANT_MODEL}\""));
    assert_eq!(lines[4], "variant: \"high\"");
    assert_eq!(calls(&bin).into_iter().map(|(_, args)| args).collect::<Vec<_>>(), [LISTING_ARGS]);
}

/// 그 모델이 받지 않는 variant·모델 없음·PATH 에 opencode 없음은 카드에 싣지 않고 멈춘다(중화로 넘어가지 않는다).
#[test]
fn opencode_card_refuses_reasoning_the_model_lacks() {
    let dir = work("refuse");
    let bin = dir.0.join("bin");
    fake_opencode(&bin);
    let env = child_env(&bin);
    let message = leak(render_researcher(&dir.0, &env, &[("DELEGATE_MODEL_RESEARCHER", PLAIN_MODEL), ("DELEGATE_REASONING_RESEARCHER", "high")], &OPENCODE_PROFILE, &[]));
    for expected in ["delegate.researcher.reasoning=high", PLAIN_MODEL, "저장이면", "pm config update 를 다시 실행"] {
        assert!(message.contains(expected), "{message}");
    }
    let message = leak(render_researcher(&dir.0, &env, &[("DELEGATE_REASONING_RESEARCHER", "high")], &OPENCODE_PROFILE, &[]));
    assert!(message.contains("delegate.researcher.reasoning=high") && message.contains("모델 값이 없어"), "{message}");
    let missing = empty_path_env(&dir.0.join("empty-bin"));
    let message = leak(render_researcher(&dir.0, &missing, &[("DELEGATE_MODEL_RESEARCHER", VARIANT_MODEL), ("DELEGATE_REASONING_RESEARCHER", "high")], &OPENCODE_PROFILE, &[]));
    assert!(message.contains("PATH 부재"), "{message}");
}

/// 추론 값이 없거나 미사용 프로필이면 `variant` 줄을 중화하고 목록을 조회하지 않는다. 빈 값 키는 누출이다.
#[test]
fn opencode_variant_line_neutralized_without_lookup() {
    let dir = work("neutral");
    let bin = dir.0.join("bin");
    fake_opencode(&bin);
    let env = child_env(&bin);
    let unset = render_researcher(&dir.0, &env, &[("DELEGATE_MODEL_RESEARCHER", PLAIN_MODEL)], &OPENCODE_PROFILE, &[]).unwrap();
    let line = unset.lines().nth(4).unwrap();
    assert!(line.starts_with("# variant: ") && line.ends_with("  # TODO: pm config apply --set delegate.researcher.reasoning=<추론> 을 실행하면 이 줄이 그 값으로 그려진다"), "{line}");
    let unused = render_researcher(&dir.0, &env, &[("DELEGATE_MODEL_RESEARCHER", "opus"), ("DELEGATE_REASONING_RESEARCHER", "high")], &CLAUDE_PROFILE, &[]).unwrap();
    let line = unused.lines().nth(4).unwrap();
    assert!(line.starts_with("# variant: ") && line.contains("delegate.researcher.harness"), "{line}");
    assert!(calls(&bin).is_empty(), "조회가 일어났다");
    assert!(matches!(
        render_researcher(&dir.0, &env, &[("DELEGATE_MODEL_RESEARCHER", VARIANT_MODEL)], &OPENCODE_PROFILE, &["DELEGATE_REASONING_RESEARCHER"]),
        Err(RenderError::Leak(_))
    ));
}

/// 두 실행 홈은 각자의 홈 뿌리에서 모델 목록을 조회한다(Python `test_two_execution_homes_keep_destinations_and_reasoning_cwd_separate`,
/// R6-04 가 넘김).
#[test]
fn two_execution_homes_keep_reasoning_cwd_separate() {
    let dir = work("homes");
    let bin = dir.0.join("bin");
    fake_opencode(&bin);
    let env = child_env(&bin);
    let homes = [dir.0.join("engine-a"), dir.0.join("engine-b")];
    for home in &homes {
        std::fs::create_dir_all(home).unwrap();
        render_researcher(home, &env, &[("DELEGATE_MODEL_RESEARCHER", VARIANT_MODEL), ("DELEGATE_REASONING_RESEARCHER", "low")], &OPENCODE_PROFILE, &[]).unwrap();
    }
    let cwds: Vec<String> = calls(&bin).into_iter().map(|(cwd, _)| cwd).collect();
    assert_eq!(cwds, homes.iter().map(|home| home.display().to_string()).collect::<Vec<_>>());
}

/// 실행 홈 `home` 에서 opencode 카드 갱신 계획(`plan_agent_cards`)을 세운다 — (산출, 쓸 카드 경로).
fn plan_cards(home: &Path, child_env: &ChildEnv) -> Result<Vec<pm_infra::install_files::RenderOutput>, pm_infra::agent_cards::CardError> {
    let root = pm_infra::install_files::DestRoot::pin(home).unwrap();
    let sink = || pm_infra::out::Sink { writer: Box::new(std::io::sink()), terminal: false, encoding: pm_infra::out::Encoding::Utf8 };
    let out = pm_infra::out::Out::new(sink(), sink());
    let targets = pm_infra::agent_cards::card_targets(&root, &out).unwrap();
    let mut listings = ModelListings::new();
    let env = Env::from_pairs(Vec::<(String, String)>::new());
    let listing = ListingCtx { listings: std::cell::RefCell::new(&mut listings), env: &env, base: home, clock: Arc::new(SystemClock), interrupt: None };
    let skills: Vec<String> = Vec::new();
    let ctx = RenderCtx { home_root: home, child_env, listing: &listing, skill_names: &skills };
    let conf = pairs(&[
        ("project.name", "Acme"),
        ("delegate.researcher.harness", "opencode"),
        ("delegate.researcher.model", VARIANT_MODEL),
        ("delegate.researcher.reasoning", "high"),
    ]);
    pm_infra::agent_cards::plan_agent_cards(&ctx, &root, &targets, &conf)
}

/// 비교 그리기는 추론 값을 확인하지 않는다 — 디스크 카드와 같으면 모델 목록을 조회하지 않고 쓸 것이 없다. 디스크 카드가 다르면 확인
/// 그리기를 하고, 조회가 실패하면 그 추론 키를 적은 누출 오류다(Python `test_pm_render.py::test_unchanged_cards_skip_the_reasoning_lookup`).
#[test]
fn unchanged_cards_skip_the_reasoning_lookup() {
    let dir = work("unchanged");
    let home = dir.0.join("home");
    std::fs::create_dir_all(home.join(".project_manager")).unwrap();
    std::fs::write(home.join(".project_manager").join("install.json"), "{\"schema\": 2, \"harnesses\": [\"opencode\"]}").unwrap();
    let bin = dir.0.join("bin");
    fake_opencode(&bin);
    let outputs = plan_cards(&home, &child_env(&bin)).unwrap();
    assert!(outputs.iter().any(|output| output.relpath == RESEARCHER_CARD), "{:?}", outputs.iter().map(|o| &o.relpath).collect::<Vec<_>>());
    assert_eq!(calls(&bin).len(), 1, "처음 그리기의 조회는 researcher 한 번");
    let root = pm_infra::install_files::DestRoot::pin(&home).unwrap();
    pm_infra::install_files::write_render_outputs(&root, &outputs).unwrap();
    // 같은 카드는 조회 없이 쓸 것이 없다(PATH 에 opencode 가 없어도 된다).
    let missing = empty_path_env(&dir.0.join("empty-bin"));
    assert!(plan_cards(&home, &missing).unwrap().is_empty());
    assert_eq!(calls(&bin).len(), 1, "같은 카드인데 조회했다");
    // 디스크 카드가 다르면 확인 그리기가 조회를 하고, 조회 실패는 누출 오류다.
    let card = RESEARCHER_CARD.split('/').fold(home.clone(), |path, part| path.join(part));
    std::fs::write(&card, format!("{}\n덧붙인 줄\n", std::fs::read_to_string(&card).unwrap())).unwrap();
    match plan_cards(&home, &missing) {
        Err(pm_infra::agent_cards::CardError::Render(error)) => assert!(error.0.contains("delegate.researcher.reasoning=high"), "{}", error.0),
        other => panic!("누출 오류가 아니다: {:?}", other.map(|outputs| outputs.len())),
    }
}
