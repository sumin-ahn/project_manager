//! 자리 표시 치환과 자유서술 채우기의 규칙 (Python `app/import_fill.py`·`app/import_render.py`·`app/add_harness.py`·
//! `infra/install_source.py`·`domain/install_rules.py` 의 순수 부분, R6-04).
//!
//! 치환 제외(방법론 문서·engine.manifest·소비 시점 토큰), 치환 지도와 한 번 훑는 치환, 줄마다 TODO 표시, 성분 차례, 템플릿 산출물
//! 이름, 채우기 드라이버 표와 프롬프트, 켜는 값 판정, 채우기 하네스 고르기, 모델 고르기 안내와 입력 해석, 상한 줄, 결과 줄, 신뢰
//! 안내 줄, playbook 스텁 글. 파일·프로세스를 건드리지 않고 바깥 입력이 무엇이든 panic 하지 않는다.
//!
//! Python 판과 다른 곳(설계 6장): 치환은 한 번 훑어 값 안의 자리 표시를 다시 바꾸지 않는다(D5). TODO 표시는 토큰이 든 그 줄에
//! 붙는다(D6, Python 은 줄 글을 문서 전체에서 처음 찾은 곳에 붙인다). 엔진 소스 갈래(`.project_manager/tools/**`)는 출하하지 않아
//! 옮기지 않는다(U1-A).

use crate::install_rules::REGISTERED_HARNESSES;
use crate::manifest_rules::ManifestEntry;
use crate::shell_render::shlex_join;
use pm_pycompat::pyfmt::{py_int, py_splitlines, py_strip};
use std::collections::BTreeSet;

/// 자유서술 자리 표시가 든 줄 끝에 붙이는 TODO 표시(Python `_mark_todos` 의 `marker`).
pub const TODO_MARKER: &str = " <!-- TODO: 손으로 채우세요 -->";
/// TODO 표시를 붙이지 않는 줄의 표지 글(대소문자 그대로).
const TODO_WORD: &str = "TODO";
/// `PM_PLAYBOOK_LOCAL_RELPATH` — 인스턴스 소유 playbook 스텁 자리.
pub const PLAYBOOK_LOCAL_RELPATH: &str = ".project_manager/wiki/pm_playbook.local.md";
/// `PM_PLAYBOOK_LOCAL_STUB` — 스텁 본문(Python 글 바이트 그대로, 910바이트).
pub const PLAYBOOK_LOCAL_STUB: &str = "---
title: PM Playbook — 프로젝트별 누적 학습 (instance)
type: playbook-local
---

# PM Playbook — 프로젝트 누적 학습·도메인 사례

> [[pm_playbook]] (엔진 · `pm update` 가 자동 갱신하는 **순수 방법론**)의 **프로젝트별 칸**.
> 이 파일은 **인스턴스 소유** — 프레임워크 갱신이 안 건드린다(manifest 밖·tracked).
> 이 프로젝트의 **누적 묶음 학습·도메인 사례**를 여기 적는다 (방법론 일반론은 [[pm_playbook]]).

## 누적 묶음 학습 (이 프로젝트 고유)

<!-- TODO: 이 프로젝트에서 정착한 묶음 운영 학습·도메인 특수 패턴을 누적한다.
  실시간 학습 trail 은 log/current.md entry 가 매체 — 여기엔 *정착된* 패턴만 받아 적는다. -->

## 도메인 사례

<!-- TODO: 이 프로젝트 도메인에 특화된 ticket/묶음 사례. 없으면 절 삭제. -->
";
/// 채우기 raw·프롬프트 파일 폴더(대상 기준).
pub const FILL_DIR: &str = ".project_manager/.local/fill";
/// `_WIKI_TEMPLATE_SUFFIX` — 1:1 산출물을 만드는 wiki 템플릿 이름 끝.
pub const WIKI_TEMPLATE_SUFFIX: &str = ".template.md";
/// `DEFAULT_TAGLINE` — `{{PROJECT_TAGLINE}}` 값.
pub const DEFAULT_TAGLINE: &str = "한 줄 프로젝트 설명";
/// `LIVE_HARNESS_ENV` — 자동 채우기를 켜는 환경 변수.
pub const LIVE_HARNESS_ENV: &str = "PM_IMPORT_LIVE_HARNESS";
/// `OPENCODE_MODEL_TOKEN` — opencode 모델 자리 표시.
pub const OPENCODE_MODEL_TOKEN: &str = "{{OPENCODE_PRO_MODEL}}";
/// `OPENCODE_MODEL_SOURCE_HARNESS` — 모델 목록을 조회하는 하네스.
pub const OPENCODE_MODEL_SOURCE_HARNESS: &str = "opencode";
/// `ENGINE_METADATA_RELPATHS` — 주석이 토큰을 설명으로 담는 엔진 메타데이터(치환 제외).
pub const ENGINE_METADATA_RELPATHS: [&str; 1] = [".project_manager/engine.manifest"];
/// `CONSUMPTION_TIME_TOKENS` — 그 파일의 그 토큰은 소비 시점이 채운다(설치 치환에서 뺀다).
pub const CONSUMPTION_TIME_TOKENS: [(&str, &[&str]); 2] = [
    (".project_manager/wiki/pm_state.template.md", &["{{DATE}}"]),
    (".project_manager/wiki/domain/_template.md", &["{{DATE}}"]),
];
/// 설치 치환 자리 표시(`_substitution_map` 차례).
pub const PROJECT_NAME_TOKEN: &str = "{{PROJECT_NAME}}";
pub const PROJECT_TAGLINE_TOKEN: &str = "{{PROJECT_TAGLINE}}";
pub const DATE_TOKEN: &str = "{{DATE}}";
/// 방법론 문서 절(`.project_manager/wiki/` 바로 아래 `pm_*.md`).
const WIKI_PREFIX: &str = ".project_manager/wiki/";
const METHODOLOGY_PREFIX: &str = "pm_";
const MARKDOWN_SUFFIX: &str = ".md";
/// 켜는 값(`_live_harness_allowed`, 대소문자 그대로).
const LIVE_HARNESS_ON_VALUES: [&str; 4] = ["1", "true", "yes", "on"];
/// 결과 줄의 제안 미리보기 글자 수.
const PREVIEW_CHARS: usize = 80;

/// 프롬프트 전달 방식(`FILL_PROMPT_STDIN`·`FILL_PROMPT_FILE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptTransport {
    Stdin,
    /// 표준 입력의 사건 한 줄.
    StdinEvent,
    File,
}

/// 채우기 드라이버 — 하네스, 명령 두 낱말, 증분 진행 신호를 내는가, 프롬프트 전달 방식(`FILL_DRIVER_BY_CMD` 한 행).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FillDriver {
    pub harness: &'static str,
    pub command: [&'static str; 2],
    pub emits_progress: bool,
    pub transport: PromptTransport,
}

/// `FILL_DRIVER_BY_CMD` — 선언 차례.
pub const FILL_DRIVERS: [FillDriver; 4] = [
    FillDriver { harness: "claude", command: ["claude", "-p"], emits_progress: false, transport: PromptTransport::Stdin },
    FillDriver { harness: "opencode", command: ["opencode", "run"], emits_progress: true, transport: PromptTransport::File },
    FillDriver { harness: "codex", command: ["codex", "exec"], emits_progress: true, transport: PromptTransport::Stdin },
    FillDriver { harness: "agy", command: ["agy", "--input-format"], emits_progress: true, transport: PromptTransport::StdinEvent },
];

/// 하네스의 채우기 드라이버(없으면 None).
pub fn fill_driver(harness: &str) -> Option<&'static FillDriver> {
    FILL_DRIVERS.iter().find(|driver| driver.harness == harness)
}

/// `FILL_CAPABLE_HARNESSES` — 등록 차례로 드라이버가 있는 하네스.
pub fn fill_capable_harnesses() -> Vec<&'static str> {
    REGISTERED_HARNESSES.into_iter().filter(|harness| fill_driver(harness).is_some()).collect()
}

/// Python `sorted(Path)` 의 성분 차례 — `/` 로 나눈 조각 목록을 앞 조각부터 견준다(`a/b` 가 `a.b` 보다 앞).
pub fn path_order(rels: &[String]) -> Vec<&str> {
    let mut ordered: Vec<&str> = rels.iter().map(String::as_str).collect();
    ordered.sort_by(|left, right| {
        let parts = |rel: &'_ str| rel.split('/').filter(|part| !part.is_empty() && *part != ".").map(str::to_string).collect::<Vec<_>>();
        parts(left).cmp(&parts(right))
    });
    ordered
}

/// `_is_template_scaffold(filename)` — `*.template.md`·`_template.md`·`*_template.md`.
fn is_template_scaffold(filename: &str) -> bool {
    let stem = filename.strip_suffix(MARKDOWN_SUFFIX).unwrap_or(filename);
    stem.ends_with(".template") || stem == "_template" || stem.ends_with("_template")
}

/// `_derive_sed_exclude_relpaths` 의 파생 — manifest 항목 가운데 `.project_manager/wiki/` 바로 아래 `pm_*.md` 이고 템플릿이 아닌 것.
pub fn sed_exclude_relpaths(entries: &[ManifestEntry]) -> BTreeSet<String> {
    entries
        .iter()
        .map(|entry| entry.path.replace('\\', "/"))
        .filter(|rel| {
            rel.strip_prefix(WIKI_PREFIX).is_some_and(|rest| {
                !rest.contains('/') && rest.ends_with(MARKDOWN_SUFFIX) && rest.starts_with(METHODOLOGY_PREFIX) && !is_template_scaffold(rest)
            })
        })
        .collect()
}

/// 경로가 `owned` 와 같거나 `/owned` 로 끝나는가(Python 의 suffix 판정).
fn same_or_suffix(rel: &str, owned: &str) -> bool {
    rel == owned || rel.strip_suffix(owned).is_some_and(|head| head.ends_with('/'))
}

/// `_is_engine_metadata(rel)`.
fn is_engine_metadata(rel: &str) -> bool {
    ENGINE_METADATA_RELPATHS.iter().any(|owned| same_or_suffix(rel, owned))
}

/// `_should_substitute(rel, exclude)` — 제외 사유(방법론 문서, 엔진 메타데이터)가 없으면 치환 대상이다.
pub fn should_substitute(rel: &str, exclude: &BTreeSet<String>) -> bool {
    !exclude.contains(rel) && !is_engine_metadata(rel)
}

/// `_consumption_time_tokens(rel)` — 이 파일에서 설치 치환을 하지 않을 토큰.
pub fn consumption_time_tokens(rel: &str) -> &'static [&'static str] {
    CONSUMPTION_TIME_TOKENS.iter().find(|(owned, _)| same_or_suffix(rel, owned)).map_or(&[], |(_, tokens)| tokens)
}

/// `_substitution_map(project_name, today)` — 이름·한 줄 설명·날짜 차례.
pub fn substitution_map(project_name: &str, today: &str) -> [(&'static str, String); 3] {
    [
        (PROJECT_NAME_TOKEN, project_name.to_string()),
        (PROJECT_TAGLINE_TOKEN, DEFAULT_TAGLINE.to_string()),
        (DATE_TOKEN, today.to_string()),
    ]
}

/// 한 번 훑는 치환 — 앞에서부터 지도의 토큰을 찾아 값으로 바꾸고 넣은 값은 다시 훑지 않는다(D5). 빈 값의 토큰은 넣지 않는다.
/// 결과가 원문과 같으면 None.
pub fn substitute_text(text: &str, subs: &[(&str, &str)]) -> Option<String> {
    let active: Vec<(&str, &str)> = subs.iter().copied().filter(|(token, value)| !token.is_empty() && !value.is_empty()).collect();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        match active.iter().find(|(token, _)| rest.starts_with(token)) {
            Some((token, value)) => {
                out.push_str(value);
                rest = &rest[token.len()..];
            }
            None => {
                let width = rest.chars().next().map_or(1, char::len_utf8);
                out.push_str(&rest[..width]);
                rest = &rest[width..];
            }
        }
    }
    (out != text).then_some(out)
}

/// 줄마다 TODO 표시 — 토큰이 든 줄 가운데 `TODO` 가 없는 줄의 본문(끝 `\r`·`\n` 을 뗀 것) 뒤에 표시를 붙이고 줄 끝은 그대로 둔다.
/// (새 글, 표시한 토큰(정렬, 중복 없음)). 바뀐 줄이 없으면 None.
pub fn mark_todo_lines(text: &str, tokens: &[&str]) -> Option<(String, Vec<String>)> {
    let mut marked: BTreeSet<String> = BTreeSet::new();
    let mut out = String::with_capacity(text.len());
    for line in py_splitlines(text, true) {
        let hits: Vec<&str> = tokens.iter().copied().filter(|token| !token.is_empty() && line.contains(token)).collect();
        if hits.is_empty() || line.contains(TODO_WORD) {
            out.push_str(line);
            continue;
        }
        let body = line.trim_end_matches(['\r', '\n']);
        out.push_str(body);
        out.push_str(TODO_MARKER);
        out.push_str(&line[body.len()..]);
        marked.extend(hits.into_iter().map(str::to_string));
    }
    (!marked.is_empty()).then(|| (out, marked.into_iter().collect()))
}

/// `_generated_template_sibling(rel)` — `x.template.md` → `x.md`.
pub fn generated_template_sibling(rel: &str) -> Option<String> {
    rel.strip_suffix(WIKI_TEMPLATE_SUFFIX).map(|stem| format!("{stem}{MARKDOWN_SUFFIX}"))
}

/// `_build_fill_prompt(dest_root, tokens)` — `dest_shown` 은 `str(dest_root)`.
pub fn fill_prompt(dest_shown: &str, tokens: &[&str]) -> String {
    let token_lines: Vec<String> = tokens.iter().map(|token| format!("  - {token}")).collect();
    format!(
        "이 저장소({dest_shown})를 분석해 PM 프레임워크 자유서술 placeholder 를 채울 초안을 제안하라.\n\
         확정이 아니라 사람이 검토할 *초안*이다. 다음 placeholder 각각에 대해 한국어로 제안하라:\n\
         {}\n\n  \
         - {{{{PROJECT_CONSTRAINTS}}}}: 이 프로젝트의 아키텍처 불변식·금지(핵심 결정 경계 등).\n  \
         - {{{{PROTECTED_PATHS}}}}: code author + ADR 없이 건드리면 안 되는 파일/디렉토리.\n  \
         - {{{{USER_GATE_ITEMS}}}}: PM 자율 결정 밖 — 사용자 사전 동의가 필요한 행위.\n\
         불확실하면 빈 항목으로 두고 사람이 채우도록 TODO 를 남겨라.",
        token_lines.join("\n")
    )
}

/// `_live_harness_allowed` 의 값 판정 — 앞뒤 공백을 뗀 값이 `1`·`true`·`yes`·`on`(대소문자 그대로)일 때만 켜짐. `--fill` 값은
/// 부르는 쪽(R6-05)이 본다.
pub fn live_harness_opted_in(value: Option<&str>) -> bool {
    LIVE_HARNESS_ON_VALUES.contains(&py_strip(value.unwrap_or("")))
}

/// `_resolve_fill_harness(arg, selected)` — 명시값이 있으면 그 값, 없으면 선택(등록 차례)의 첫 하네스. 선택이 비면 None.
pub fn resolve_fill_harness(explicit: Option<&'static str>, selected: &[&'static str]) -> Option<&'static str> {
    explicit.filter(|harness| !harness.is_empty()).or_else(|| selected.first().copied())
}

/// `_prompt_model_choice` 의 안내 — (목록 줄들, 입력 안내(개행 없음)).
pub fn model_choice_lines(models: &[String]) -> (Vec<String>, String) {
    let mut lines = vec![format!("opencode 가용 모델 ({OPENCODE_MODEL_TOKEN} 에 쓸 모델 선택):")];
    lines.extend(models.iter().enumerate().map(|(index, model)| format!("  {}) {model}", index + 1)));
    (lines, format!("  번호 입력 (1-{}, 빈 입력 = 건너뜀): ", models.len()))
}

/// 유니코드 10진 숫자(Nd) 블록의 0 자리(Unicode 15.0, Python 3.12 `unicodedata`). 각 블록은 0~9 가 이어진다.
const DECIMAL_ZEROS: [u32; 68] = [
    0x30, 0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66, 0xDE6, 0xE50, 0xED0, 0xF20, 0x1040, 0x1090,
    0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90, 0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0,
    0xFF10, 0x104A0, 0x10D30, 0x11066, 0x110F0, 0x11136, 0x111D0, 0x112F0, 0x11450, 0x114D0, 0x11650, 0x116C0, 0x11730, 0x118E0, 0x11950,
    0x11C50, 0x11D50, 0x11DA0, 0x11F50, 0x16A60, 0x16AC0, 0x16B50, 0x1D7CE, 0x1D7D8, 0x1D7E2, 0x1D7EC, 0x1D7F6, 0x1E140, 0x1E2F0, 0x1E4F0,
    0x1E950, 0x1FBF0,
];
const DIGITS_PER_BLOCK: u32 = 10;

/// Python `int(text)` — 유니코드 10진 숫자를 ASCII 로 바꾼 뒤 `py_int`(부호, 밑줄, 앞뒤 공백).
fn python_int(text: &str) -> Option<i64> {
    let ascii: String = text
        .chars()
        .map(|c| {
            let code = u32::from(c);
            DECIMAL_ZEROS
                .iter()
                .find(|zero| (**zero..**zero + DIGITS_PER_BLOCK).contains(&code))
                .and_then(|zero| char::from_digit(code - zero, DIGITS_PER_BLOCK))
                .unwrap_or(c)
        })
        .collect();
    py_int(&ascii)
}

/// `_prompt_model_choice` 의 입력 해석 — EOF(None)·빈 줄·정수 아님·범위 밖은 고름 없음.
pub fn parse_model_choice(models: &[String], line: Option<&str>) -> Option<String> {
    let choice = py_strip(line.filter(|line| !line.is_empty())?);
    if choice.is_empty() {
        return None;
    }
    let index = python_int(choice)?;
    let position = usize::try_from(index).ok().filter(|index| (1..=models.len()).contains(index))?;
    models.get(position - 1).cloned()
}

/// `_real_harness_runner` 의 상한 줄(표준 오류).
pub fn fill_limits_line(idle_seconds: Option<f64>, wall_seconds: f64) -> String {
    let idle = idle_seconds.map_or_else(|| "비활성(증분 신호 없음)".to_string(), |idle| format!("{idle:.0}초"));
    format!("[fill auto] 실행 상한: idle={idle} · wall={wall_seconds:.0}초 (중단: Ctrl-C)")
}

/// 채우기 결과. `Failed` 의 `raw_shown` 은 raw 파일의 대상 상대 경로(OS 표기)다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FillReport {
    /// 복사분에 자유서술 자리 표시가 없다(실패가 아니다).
    NothingToFill,
    /// 수동 채우기 — 실제로 표시한 토큰(정렬).
    Marked { todos: Vec<String> },
    /// 자동 채우기 회신 — 토큰마다 같은 회신을 제안으로 둔다(파일은 바꾸지 않는다).
    Suggested { harness: &'static str, argv: Vec<String>, tokens: Vec<&'static str>, reply: String },
    /// 자동 채우기 실패 — 원문은 raw 파일에 있다.
    Failed { harness: &'static str, argv: Vec<String>, raw_shown: String },
}

impl FillReport {
    /// Python `FillResult.note`.
    pub fn note(&self) -> String {
        match self {
            FillReport::NothingToFill => "자유서술 placeholder 가 트리에 없음 — 처리 불필요.".to_string(),
            FillReport::Marked { .. } => "자유서술 placeholder 를 TODO 로 표시 — 채택자가 손으로 채운다(하니스 미구동).".to_string(),
            FillReport::Suggested { .. } => "하니스 구동 제안 — 사람 검토 후 손으로 반영(자동 확정 아님).".to_string(),
            FillReport::Failed { raw_shown, .. } => format!("하니스 구동 실패 — 제안 없음. 부분/오류 출력 원문 보존: {raw_shown}"),
        }
    }
}

/// 결과 줄의 제안 미리보기 — 앞뒤 공백을 뗀 회신의 첫 줄 앞 80글자.
fn preview(reply: &str) -> String {
    py_splitlines(py_strip(reply), false).first().map_or_else(String::new, |line| line.chars().take(PREVIEW_CHARS).collect())
}

/// `_print_fill_result(result, dry_run=False)` 의 줄(표준 출력).
pub fn fill_report_lines(report: &FillReport) -> Vec<String> {
    let auto_head = |harness: &str, argv: &[String]| {
        let words: Vec<&str> = argv.iter().map(String::as_str).collect();
        vec![format!("[fill auto] harness={harness}  live=True"), format!("  구동 명령: {}", shlex_join(&words))]
    };
    match report {
        FillReport::Marked { todos } if !todos.is_empty() => {
            vec![format!("✓ 자유서술 placeholder TODO 표시: {} (채택자가 손으로 채웁니다).", todos.join("·"))]
        }
        FillReport::NothingToFill | FillReport::Marked { .. } => vec![format!("  fill(manual): {}", report.note())],
        FillReport::Suggested { harness, argv, tokens, reply } => {
            let mut lines = auto_head(harness, argv);
            lines.push("  제안된 자유서술 placeholder 값 (검토 후 손으로 반영 — 자동 확정 아님):".to_string());
            let shown = preview(reply);
            lines.extend(tokens.iter().map(|token| format!("    {token} → {shown}")));
            lines.push(format!("  메모: {}", report.note()));
            lines
        }
        FillReport::Failed { harness, argv, .. } => {
            let mut lines = auto_head(harness, argv);
            lines.push(format!("  메모: {}", report.note()));
            lines
        }
    }
}

/// 설치와 하네스 추가의 출력 끝에 내는, 사용자가 처음 한 번 직접 할 일. 없는 하네스는 빈 목록이다.
pub fn first_use_lines(harness: &str) -> &'static [&'static str] {
    match harness {
        "claude" => claude_trust_lines(),
        "codex" => codex_trust_lines(),
        "agy" => agy_first_use_lines(),
        _ => &[],
    }
}

/// agy 안내(첫 줄은 빈 줄).
fn agy_first_use_lines() -> &'static [&'static str] {
    &[
        "",
        "⚠️  agy 를 처음 쓰기 전에 직접 할 일:",
        "  1) 이 PC 에서 agy 를 처음 쓰면, 먼저 `agy` 를 한 번 열어 약관과 자료 사용을 직접 정한다. 세션이 대신 고르지 않는다.",
        "  2) 이 폴더에서 agy 를 처음 열면 폴더를 신뢰하는지 묻는다. 신뢰를 고른다.",
        "  3) agy 설정 파일(~/.gemini/antigravity-cli/settings.json)의 맨 위 객체에 다음 줄을 직접 넣는다. pm 은 그 파일을 읽지도 쓰지도 않는다.",
        "     \"statusLine\": {\"type\": \"command\", \"command\": \"pm hook agy statusline\"}",
        "     압축이 가까울 때의 안내와 압축 뒤의 맡은 일이 저절로 들어온다.",
    ]
}

/// `_print_codex_trust_guidance` 의 줄(첫 줄은 빈 줄).
pub fn codex_trust_lines() -> &'static [&'static str] {
    &[
        "",
        "⚠️  codex 어댑터 활성화 전 2단계 trust 승인 필요 (미승인 시 위임/훅이 실행되지 않음):",
        "  1) 이 디렉토리에서 대화형 `codex` 를 1회 열어 프로젝트 trust 를 수락한다",
        "     (`.codex/agents/*.toml`·`config.toml` 은 trusted project 한정 로드).",
        "  2) codex 안에서 `/hooks` 로 hook trust 를 승인한다 (PreCompact ctx checkpoint 안내가 실행되려면 필요).",
        "  검증: 대화형 codex 에서 위임 역할 4개(architect/developer/code-reviewer/researcher)가 스폰 목록에 뜨는지 확인한다.",
    ]
}

/// `_print_claude_trust_guidance` 의 줄(첫 줄은 빈 줄).
pub fn claude_trust_lines() -> &'static [&'static str] {
    &[
        "",
        "⚠️  Claude Code permissions.allow 적용 조건 안내:",
        "  이 디렉토리를 아직 trust 승인하지 않았다면 출하 `.claude/settings.json`의",
        "  `permissions.allow`가 적용되지 않으며 전역 설정에 의존한다.",
        "  콘솔의 \"Ignoring N permissions.allow entries\" 경고가 이 상태의 실측 신호다.",
        "  첫 대화형 `claude` 세션에서 trust 다이얼로그를 수락하면 적용된다.",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install_rules::{FREE_FORM_TOKENS, HARNESS_TEMPLATE_DIRS};
    use crate::render_rules::{HARNESS_LABEL_BY_TEMPLATE_DIR, SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR};

    fn owned(rels: &[&str]) -> Vec<String> {
        rels.iter().map(|rel| rel.to_string()).collect()
    }

    /// 치환 대상 판정은 확장자를 묻지 않는다 — 제외 사유가 없으면 아직 없는 형식도 대상이다(Python
    /// `test_adapter_token_substitution.py::test_should_substitute_includes_any_adapter_format`). 제외 사유(방법론 문서, 엔진 메타데이터)는
    /// 그대로 뺀다.
    #[test]
    fn should_substitute_includes_any_adapter_format() {
        let none = BTreeSet::new();
        for rel in [
            ".codex/agents/developer.toml",
            ".claude/agents/developer.md",
            ".claude/settings.json",
            ".opencode/plugins/pm.js",
            "run.sh",
            ".future/agents/developer.yaml",
            ".future/config.jsonc",
        ] {
            assert!(should_substitute(rel, &none), "{rel}");
        }
        assert!(!should_substitute(".project_manager/engine.manifest", &none));
        let methodology: BTreeSet<String> = [".project_manager/wiki/pm_role.md".to_string()].into_iter().collect();
        assert!(!should_substitute(".project_manager/wiki/pm_role.md", &methodology));
        assert!(should_substitute(".future/config.jsonc", &methodology));
    }

    /// 한 번 훑기(D5) — 값 안의 자리 표시를 다시 바꾸지 않고, 빈 값은 넣지 않으며, 바뀐 것이 없으면 None. 줄 끝·모르는 꼴은 그대로.
    #[test]
    fn substitution_scans_once_and_skips_empty_values() {
        let subs = [("{{PROJECT_NAME}}", "X {{DATE}} Y"), ("{{PROJECT_TAGLINE}}", "한 줄"), ("{{DATE}}", "2026-12-11")];
        assert_eq!(
            substitute_text("{{PROJECT_NAME}}|{{PROJECT_TAGLINE}}|{{DATE}}", &subs).as_deref(),
            Some("X {{DATE}} Y|한 줄|2026-12-11")
        );
        assert_eq!(substitute_text("{{PROJECT_NAME}}TE}}", &[("{{PROJECT_NAME}}", "{{DA")]).as_deref(), Some("{{DATE}}"));
        assert_eq!(substitute_text("{{{{DATE}}}}", &subs).as_deref(), Some("{{2026-12-11}}"));
        assert_eq!(substitute_text("a\r\n{{DATE}}\rb\u{2028}{{date}} {{ DATE }}", &subs).as_deref(), Some("a\r\n2026-12-11\rb\u{2028}{{date}} {{ DATE }}"));
        assert_eq!(substitute_text("{{PROJECT_NAME}}", &[("{{PROJECT_NAME}}", "")]), None);
        assert_eq!(substitute_text("{{DATE}}", &[("{{DATE}}", "{{DATE}}")]), None);
        assert_eq!(substitute_text("", &subs), None);
        assert_eq!(substitute_text("\u{feff}{{DATE}}", &subs).as_deref(), Some("\u{feff}2026-12-11"));
        let again = substitute_text("{{PROJECT_NAME}}", &subs).unwrap();
        assert_eq!(substitute_text(&again, &[("{{PROJECT_NAME}}", "X {{DATE}} Y")]), None);
    }

    /// 줄마다 표시(D6) — 표시는 토큰이 든 그 줄에만, `TODO` 가 든 줄은 건너뛰고 줄 끝(CRLF·CR·U+2028) 바이트를 지킨다. 한 줄 두
    /// 토큰은 표시 하나에 두 토큰 보고. 두 번째 실행은 바뀌지 않는다.
    #[test]
    fn todo_marks_follow_each_line() {
        let tokens = FREE_FORM_TOKENS;
        let text = "TODO x {{PROTECTED_PATHS}}\n{{PROTECTED_PATHS}}\n";
        let (marked, todos) = mark_todo_lines(text, &tokens).unwrap();
        assert_eq!(marked, format!("TODO x {{{{PROTECTED_PATHS}}}}\n{{{{PROTECTED_PATHS}}}}{TODO_MARKER}\n"));
        assert_eq!(todos, ["{{PROTECTED_PATHS}}"]);
        assert_eq!(mark_todo_lines(&marked, &tokens), None);
        let (crlf, todos) = mark_todo_lines("{{PROJECT_CONSTRAINTS}} and {{USER_GATE_ITEMS}}\r\nz\rq {{USER_GATE_ITEMS}}\r", &tokens).unwrap();
        assert_eq!(crlf, format!("{{{{PROJECT_CONSTRAINTS}}}} and {{{{USER_GATE_ITEMS}}}}{TODO_MARKER}\r\nz\rq {{{{USER_GATE_ITEMS}}}}{TODO_MARKER}\r"));
        assert_eq!(todos, ["{{PROJECT_CONSTRAINTS}}", "{{USER_GATE_ITEMS}}"]);
        let (ls, _) = mark_todo_lines("a {{USER_GATE_ITEMS}}\u{2028}b", &tokens).unwrap();
        assert_eq!(ls, format!("a {{{{USER_GATE_ITEMS}}}}\u{2028}{TODO_MARKER}b"));
        let (same_line_twice, _) = mark_todo_lines("same {{PROJECT_CONSTRAINTS}}\nsame {{PROJECT_CONSTRAINTS}}", &tokens).unwrap();
        assert_eq!(same_line_twice.matches(TODO_MARKER).count(), 2);
        assert_eq!(mark_todo_lines("{{USER_GATE_ITEMS}} <!-- TODO: already -->\n", &tokens), None);
        assert!(mark_todo_lines("{{USER_GATE_ITEMS}} todo\n", &tokens).is_some());
        assert_eq!(mark_todo_lines("", &tokens), None);
    }

    /// 성분 차례 — `a/b` 가 `a.b` 앞, `pm-x/` 아래가 `pm-x-y/` 앞(글자 차례와 다르다).
    #[test]
    fn path_order_compares_components() {
        let rels = owned(&["a.b", "a/b", "pm-x-y/c", "pm-x/c", "A", "a"]);
        assert_eq!(path_order(&rels), ["A", "a", "a/b", "a.b", "pm-x/c", "pm-x-y/c"]);
        assert!(path_order(&[]).is_empty());
    }

    /// 제외 판정 — 방법론 문서(바로 아래 `pm_*.md`, 템플릿 아님)·engine.manifest·소비 시점 토큰의 그 토큰만.
    #[test]
    fn exclusion_follows_manifest_and_engine_metadata() {
        let entry = |path: &str| ManifestEntry { path: path.to_string(), render: false, target_owned: false, source_rel: None };
        let entries: Vec<ManifestEntry> = [
            ".project_manager/wiki/pm_role.md",
            ".project_manager/wiki/pm_new.md",
            ".project_manager/wiki/pm_state.template.md",
            ".project_manager/wiki/pm_x_template.md",
            ".project_manager/wiki/sub/pm_a.md",
            ".project_manager/wiki/README.md",
            ".project_manager\\wiki\\pm_win.md",
            "CLAUDE.md",
        ]
        .map(entry)
        .to_vec();
        let exclude = sed_exclude_relpaths(&entries);
        assert_eq!(exclude, [".project_manager/wiki/pm_new.md", ".project_manager/wiki/pm_role.md", ".project_manager/wiki/pm_win.md"].map(String::from).into());
        assert!(!should_substitute(".project_manager/wiki/pm_role.md", &exclude));
        assert!(!should_substitute(".project_manager/engine.manifest", &exclude));
        assert!(!should_substitute("x/.project_manager/engine.manifest", &exclude));
        assert!(should_substitute("x.project_manager/engine.manifest", &exclude));
        assert!(should_substitute(".project_manager/wiki/pm_state.template.md", &exclude));
        assert_eq!(consumption_time_tokens(".project_manager/wiki/pm_state.template.md"), ["{{DATE}}"]);
        assert_eq!(consumption_time_tokens(".project_manager/wiki/domain/_template.md"), ["{{DATE}}"]);
        assert!(consumption_time_tokens(".project_manager/wiki/pm_state.md").is_empty());
    }

    /// 켜는 값 — 앞뒤 공백을 떼고 네 값만, 대소문자 그대로(`TRUE`·전각 `１` 은 꺼짐).
    #[test]
    fn opt_in_values() {
        for on in ["1", " 1\n", "true", "yes", "on"] {
            assert!(live_harness_opted_in(Some(on)), "{on:?}");
        }
        for off in [None, Some(""), Some("TRUE"), Some("On"), Some("0"), Some("no"), Some("2"), Some("１"), Some("\t")] {
            assert!(!live_harness_opted_in(off), "{off:?}");
        }
    }

    /// 드라이버 표와 채우기 가능 하네스는 등록 표에서 나온다(Python `test_fill_capability_and_runner_mapping_are_registry_derived`).
    /// 판 이름마다 표기 두 표에 값이 있다(표기 미등록 검사를 옮기지 않는 대신의 표 완결성).
    #[test]
    fn driver_table_and_notation_tables_are_complete() {
        assert_eq!(fill_capable_harnesses(), REGISTERED_HARNESSES);
        for harness in fill_capable_harnesses() {
            let driver = fill_driver(harness).unwrap();
            assert_eq!(driver.command[0], harness);
        }
        assert_eq!(fill_driver("codex").unwrap().transport, PromptTransport::Stdin);
        assert_eq!(fill_driver("opencode").unwrap().transport, PromptTransport::File);
        assert!(!fill_driver("claude").unwrap().emits_progress);
        assert!(fill_driver("gemini").is_none());
        for (_, dirs) in HARNESS_TEMPLATE_DIRS {
            for dir in dirs {
                assert!(SKILL_ENTRY_PREFIX_BY_TEMPLATE_DIR.iter().any(|(name, _)| name == dir), "{dir}");
                assert!(HARNESS_LABEL_BY_TEMPLATE_DIR.iter().any(|(name, _)| name == dir), "{dir}");
            }
        }
    }

    /// 모델 고르기 입력 — EOF·빈 줄·정수 아님·0·범위 밖은 고름 없음, 유니코드 10진 숫자·부호·밑줄은 Python `int` 처럼 읽는다.
    #[test]
    fn model_choice_parsing() {
        let models = owned(&["m/a", "m/b", "m/c"]);
        let pick = |line: Option<&str>| parse_model_choice(&models, line);
        assert_eq!(pick(Some("2\n")).as_deref(), Some("m/b"));
        assert_eq!(pick(Some(" +2 ")).as_deref(), Some("m/b"));
        assert_eq!(pick(Some("\u{662}")).as_deref(), Some("m/b"));
        assert_eq!(pick(Some("\u{ff12}")).as_deref(), Some("m/b"));
        for none in [None, Some(""), Some("\n"), Some("x"), Some("0"), Some("4"), Some("-1"), Some("2_0"), Some("99999999999999999999")] {
            assert_eq!(pick(none), None, "{none:?}");
        }
        let (lines, prompt) = model_choice_lines(&models);
        assert_eq!(lines, ["opencode 가용 모델 ({{OPENCODE_PRO_MODEL}} 에 쓸 모델 선택):", "  1) m/a", "  2) m/b", "  3) m/c"]);
        assert_eq!(prompt, "  번호 입력 (1-3, 빈 입력 = 건너뜀): ");
    }

    /// 결과 줄 — 수동(표시 있음·없음), 없음, 제안(80자 넘는 첫 줄, 빈 줄로 시작), 실패.
    #[test]
    fn report_lines() {
        assert_eq!(fill_report_lines(&FillReport::NothingToFill), ["  fill(manual): 자유서술 placeholder 가 트리에 없음 — 처리 불필요."]);
        assert_eq!(
            fill_report_lines(&FillReport::Marked { todos: owned(&["{{A}}", "{{B}}"]) }),
            ["✓ 자유서술 placeholder TODO 표시: {{A}}·{{B}} (채택자가 손으로 채웁니다)."]
        );
        let long = format!("\n\n  {}\n둘째", "가".repeat(90));
        let lines = fill_report_lines(&FillReport::Suggested {
            harness: "claude",
            argv: owned(&["claude", "-p"]),
            tokens: vec!["{{A}}"],
            reply: long,
        });
        assert_eq!(lines[1], "  구동 명령: claude -p");
        assert_eq!(lines[3], format!("    {{{{A}}}} → {}", "가".repeat(80)));
        let failed = FillReport::Failed { harness: "codex", argv: owned(&["codex", "exec", "-C", "a b"]), raw_shown: "r.txt".into() };
        assert_eq!(fill_report_lines(&failed)[1], "  구동 명령: codex exec -C 'a b'");
        // 실패 메모에 Python 메모 글의 "(fail-soft)" 를 쓰지 않는다(티켓 결정 PM 판단 3, D16).
        assert_eq!(failed.note(), "하니스 구동 실패 — 제안 없음. 부분/오류 출력 원문 보존: r.txt");
        assert_eq!(fill_report_lines(&failed)[2], "  메모: 하니스 구동 실패 — 제안 없음. 부분/오류 출력 원문 보존: r.txt");
        assert_eq!(fill_limits_line(None, 3600.0), "[fill auto] 실행 상한: idle=비활성(증분 신호 없음) · wall=3600초 (중단: Ctrl-C)");
        assert_eq!(fill_limits_line(Some(900.0), 3600.0), "[fill auto] 실행 상한: idle=900초 · wall=3600초 (중단: Ctrl-C)");
    }

    /// 템플릿 산출물 이름, 채우기 하네스 고르기, 스텁 길이.
    #[test]
    fn small_rules() {
        assert_eq!(generated_template_sibling(".project_manager/wiki/pm_state.template.md").as_deref(), Some(".project_manager/wiki/pm_state.md"));
        assert_eq!(generated_template_sibling(".project_manager/wiki/domain/_template.md"), None);
        assert_eq!(resolve_fill_harness(Some("codex"), &["claude"]), Some("codex"));
        assert_eq!(resolve_fill_harness(None, &["opencode", "codex"]), Some("opencode"));
        assert_eq!(resolve_fill_harness(None, &[]), None);
        assert_eq!(PLAYBOOK_LOCAL_STUB.len(), 910);
        assert_eq!(substitution_map("n", "d")[1], ("{{PROJECT_TAGLINE}}", DEFAULT_TAGLINE.to_string()));
        assert!(fill_prompt("/x", &["{{A}}"]).contains("이 저장소(/x)를 분석해"));
        assert_eq!(codex_trust_lines().len(), 6);
        assert_eq!(claude_trust_lines()[0], "");
    }

    /// 설치 출력과 훅의 글이 같은 줄을 넣으라고 한다.
    #[test]
    fn agy_first_use_shows_the_statusline_setup() {
        let lines = first_use_lines("agy");
        assert_eq!(lines.iter().filter(|line| line.trim() == crate::agy_hook_rules::AGY_STATUSLINE_SETUP).count(), 1);
        for harness in ["claude", "codex", "opencode"] {
            assert!(!first_use_lines(harness).concat().contains("statusline"), "{harness}");
        }
    }
}
