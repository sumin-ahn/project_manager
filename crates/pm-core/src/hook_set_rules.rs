//! 어댑터 훅 세트 판정 규칙 (Python `app/hook_sets.py` 의 `judge_adapter_hook_sets`·`judge_adapter_hook_entrypoints`·
//! `hook_set_fix_lines`·`hook_entrypoint_advisory_lines`, `domain/adapter_specs.py` 의 `ADAPTER_HOOK_SET` 을 Rust 판 훅 진입으로 바꿔 옮김).
//!
//! 판정 대상은 채택자 설정(`.claude/settings.json`, `.codex/hooks.json`)의 `hooks` 아래 명령 글이다. 명령 글에서 보는 것은 홈의 훅 실행
//! 파일 경로(`.project_manager/bin/pm`, `\` 는 `/` 로 읽음) 포함 여부와 `hook <하네스> <이름>` 꼴 하나다. 실행 파일을 부르지 않는
//! 명령(채택자 자신의 훅)은 판정하지 않는다. 기대 진입점은 출하본 설정에서 뽑는다(부르는 쪽이 출하본 단위를 넘긴다).
//! 소견은 셋이다: 실행 파일 없음·모르는 이름(정방향, 갱신·`--check` 를 막음)과 진입점 빠짐(알림).

use crate::adapter_documents::hook_event_commands;
use crate::platform::Os;
use pm_pycompat::pyjson::{py_repr_value, JValue};
use regex::Regex;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// 홈의 훅 실행 파일(POSIX, 홈 뿌리 기준).
pub const HOOK_BINARY_REL: &str = ".project_manager/bin/pm";
/// 홈의 훅 실행 파일(Windows).
pub const HOOK_BINARY_REL_WINDOWS: &str = ".project_manager/bin/pm.exe";

/// 훅 세트 하나 — 하네스, 채택자 설정 경로, 그 설정의 출하본 키.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookSetSpec {
    pub harness: &'static str,
    pub config_relpath: &'static str,
    pub template_key: &'static str,
}

/// 훅 명령을 설정에 담는 하네스(OpenCode 는 설정에 훅 명령이 없다).
pub const HOOK_SETS: [HookSetSpec; 2] = [
    HookSetSpec { harness: "claude", config_relpath: ".claude/settings.json", template_key: "templates/claude_code/.claude/settings.json" },
    HookSetSpec { harness: "codex", config_relpath: ".codex/hooks.json", template_key: "templates/codex/.codex/hooks.json" },
];

/// 그 하네스의 훅 세트.
pub fn hook_set(harness: &str) -> Option<&'static HookSetSpec> {
    HOOK_SETS.iter().find(|spec| spec.harness == harness)
}

/// 그 설정 경로의 훅 세트.
pub fn hook_set_for_config(config_relpath: &str) -> Option<&'static HookSetSpec> {
    HOOK_SETS.iter().find(|spec| spec.config_relpath == config_relpath)
}

/// 이 OS 의 훅 실행 파일 자리.
pub fn hook_binary_rel(os: Os) -> &'static str {
    match os {
        Os::Windows => HOOK_BINARY_REL_WINDOWS,
        Os::Other => HOOK_BINARY_REL,
    }
}

/// 묶음의 matcher 키 — 없음(JSON null 도 같다), 글, 그 밖의 JSON 값.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Matcher {
    Absent,
    Text(String),
    Other,
}

impl Matcher {
    fn of(value: &JValue) -> Matcher {
        match value {
            JValue::Null => Matcher::Absent,
            JValue::Str(text) => Matcher::Text(text.clone()),
            _ => Matcher::Other,
        }
    }

    /// 같은 진입점 자리인가 — 글끼리 같거나 둘 다 없음. 그 밖의 값은 어떤 자리와도 같지 않다.
    fn same_place(&self, other: &Matcher) -> bool {
        match (self, other) {
            (Matcher::Absent, Matcher::Absent) => true,
            (Matcher::Text(left), Matcher::Text(right)) => left == right,
            _ => false,
        }
    }

    /// 기능 표 단위의 matcher 자리(없음은 빈 글).
    fn unit_text(&self) -> &str {
        match self {
            Matcher::Text(text) => text,
            _ => "",
        }
    }

    /// Python `repr` 꼴(글은 `'*'`, 없음은 `None`).
    fn repr(&self) -> String {
        match self {
            Matcher::Absent => "None".to_string(),
            Matcher::Text(text) => py_repr_value(&JValue::Str(text.clone())),
            Matcher::Other => "?".to_string(),
        }
    }
}

/// 훅 명령 한 줄 — 이벤트, 묶음 matcher, 명령 글(`command`·`commandWindows` 각각 한 줄).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookUnit {
    pub event: String,
    pub matcher: Matcher,
    pub command: String,
}

/// 설정 문서의 훅 명령 줄(문서 차례). 구조가 어긋난 항목은 빠진다(R6-03 `hook_event_commands`).
pub fn hook_units(document: &JValue) -> Vec<HookUnit> {
    hook_event_commands(document)
        .into_iter()
        .flat_map(|(event, commands)| {
            commands.into_iter().map(move |(matcher, command)| HookUnit { event: event.clone(), matcher: Matcher::of(&matcher), command })
        })
        .collect()
}

/// 명령 글이 홈의 훅 실행 파일을 부르는가(`\` 는 `/` 로 읽는다, `pm.exe` 도 포함).
pub fn invokes_binary(command: &str) -> bool {
    command.replace('\\', "/").contains(HOOK_BINARY_REL)
}

/// `hook <하네스> <이름>` 의 이름을 찾는 정규식(하네스마다 한 번 만든다).
fn name_pattern(harness: &str) -> Regex {
    static PATTERNS: OnceLock<Mutex<HashMap<String, Regex>>> = OnceLock::new();
    let mut patterns = PATTERNS.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    patterns
        .entry(harness.to_string())
        .or_insert_with(|| {
            let pattern = format!(r#"(?:^|[\s"'])hook\s+{}\s+["']?([A-Za-z][A-Za-z0-9_-]*)["']?(?:$|[\s;&|)"'])"#, regex::escape(harness));
            Regex::new(&pattern).expect("고정 꼴의 정규식")
        })
        .clone()
}

/// 명령 글이 부르는 훅 이름(나온 차례, 겹치지 않게). 실행 파일 경로와 이름이 같은 명령 글에 함께 있어야 한다.
pub fn invoked_names(command: &str, harness: &str) -> Vec<String> {
    if !invokes_binary(command) {
        return Vec::new();
    }
    name_pattern(harness).captures_iter(command).map(|captures| captures[1].to_string()).collect()
}

/// 이 판의 pm 이 아는 훅 이름.
pub fn supported_names(harness: &str) -> &'static [&'static str] {
    match harness {
        "claude" => &crate::hook_rules::CLAUDE_HOOK_NAMES,
        "codex" => &crate::hook_rules::CODEX_ENTRYPOINT_EVENTS,
        _ => &[],
    }
}

/// 진입점 — (이벤트, matcher, 훅 이름).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entrypoint {
    pub event: String,
    pub matcher: Matcher,
    pub name: String,
}

/// 출하본 단위에서 뽑은 기대 진입점(단위 차례, 같은 세 값은 하나).
pub fn expected_entrypoints(template: &[HookUnit], harness: &str) -> Vec<Entrypoint> {
    let mut out: Vec<Entrypoint> = Vec::new();
    for unit in template {
        for name in invoked_names(&unit.command, harness) {
            let entrypoint = Entrypoint { event: unit.event.clone(), matcher: unit.matcher.clone(), name };
            if !out.contains(&entrypoint) {
                out.push(entrypoint);
            }
        }
    }
    out
}

/// 설정에 그 진입점이 있는가 — 같은 이벤트, 같은 matcher 자리의 단위가 그 이름을 부른다.
pub fn entrypoint_is_present(units: &[HookUnit], harness: &str, entrypoint: &Entrypoint) -> bool {
    units.iter().any(|unit| {
        unit.event == entrypoint.event
            && unit.matcher.same_place(&entrypoint.matcher)
            && invoked_names(&unit.command, harness).contains(&entrypoint.name)
    })
}

/// 기능 표의 단위 글 `"<matcher 글 또는 빈 글>:.project_manager/bin/pm hook <하네스> <이름>"`.
pub fn feature_unit(entrypoint: &Entrypoint, harness: &str) -> String {
    format!("{}:{HOOK_BINARY_REL} hook {harness} {}", entrypoint.matcher.unit_text(), entrypoint.name)
}

/// 정방향 소견의 종류.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookSetKind {
    MissingBinary,
    UnsupportedName,
}

/// 정방향 소견 — 설정이 부르는 것을 이 홈이 실행하지 못한다. `subject` 는 실행 파일 자리나 훅 이름이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookSetFinding {
    pub harness: &'static str,
    pub config_relpath: &'static str,
    pub kind: HookSetKind,
    pub subject: String,
}

/// 정방향 판정 — 실행 파일을 부르는 단위가 있는데 실행 파일이 없으면 하나, 그 단위들이 부르는 이름 가운데 이 판이 모르는 것은
/// 이름마다 하나(처음 나온 차례). 실행 파일 없음이 먼저다.
pub fn judge_config(spec: &'static HookSetSpec, units: &[HookUnit], binary_rel: &str, binary_present: bool) -> Vec<HookSetFinding> {
    let finding = |kind, subject: &str| HookSetFinding { harness: spec.harness, config_relpath: spec.config_relpath, kind, subject: subject.to_string() };
    let calling: Vec<&HookUnit> = units.iter().filter(|unit| invokes_binary(&unit.command)).collect();
    let mut out = Vec::new();
    if !calling.is_empty() && !binary_present {
        out.push(finding(HookSetKind::MissingBinary, binary_rel));
    }
    let supported = supported_names(spec.harness);
    let mut unknown: Vec<String> = Vec::new();
    for unit in calling {
        for name in invoked_names(&unit.command, spec.harness) {
            if !supported.contains(&name.as_str()) && !unknown.contains(&name) {
                unknown.push(name);
            }
        }
    }
    out.extend(unknown.iter().map(|name| finding(HookSetKind::UnsupportedName, name)));
    out
}

/// 진입점 소견 — 이 판의 출하본 진입점이 채택자 설정에 없다(알림).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntrypointFinding {
    pub harness: &'static str,
    pub config_relpath: &'static str,
    pub entrypoint: Entrypoint,
}

/// 진입점 판정 — 기대 진입점 차례로 설정에 없는 것.
pub fn judge_entrypoints(spec: &'static HookSetSpec, units: &[HookUnit], expected: &[Entrypoint]) -> Vec<EntrypointFinding> {
    expected
        .iter()
        .filter(|entrypoint| !entrypoint_is_present(units, spec.harness, entrypoint))
        .map(|entrypoint| EntrypointFinding { harness: spec.harness, config_relpath: spec.config_relpath, entrypoint: entrypoint.clone() })
        .collect()
}

/// 정방향 소견의 사유. 설정에서 읽은 값은 훅 이름뿐이고 이름 꼴(`[A-Za-z][A-Za-z0-9_-]*`)이 줄바꿈·제어 문자를 막는다.
pub fn finding_detail(finding: &HookSetFinding) -> String {
    match finding.kind {
        HookSetKind::MissingBinary => {
            format!("{} 이 실행하는 훅 실행 파일이 설치돼 있지 않다 ({}) — 이 훅은 실행될 때마다 실패한다", finding.config_relpath, finding.subject)
        }
        HookSetKind::UnsupportedName => format!(
            "{} 이 부르는 훅 이름 `{}` 을 이 판의 pm 이 모른다 — 그 훅은 실행될 때마다 실패한다(Claude 가드 항목과 Codex PreToolUse 는 그 도구 호출을 막는다)",
            finding.config_relpath, finding.subject
        ),
    }
}

/// 정방향 소견의 고칠 줄. 실행 파일 없음의 고칠 줄(진입 스크립트 안내)은 R6-07 이 붙인다(그 글은 R6-07 몫이다).
pub fn finding_fix_lines(finding: &HookSetFinding) -> Vec<String> {
    match finding.kind {
        HookSetKind::MissingBinary => Vec::new(),
        HookSetKind::UnsupportedName => {
            vec![format!("pm config sync-adapter-config --accept {} (백업 후 이 판의 config 로 되돌린다)", finding.config_relpath)]
        }
    }
}

/// 진입점 소견의 사유.
pub fn entrypoint_detail(finding: &EntrypointFinding) -> String {
    let entrypoint = &finding.entrypoint;
    format!(
        "{} 에 {} 진입점(matcher {} → pm hook {} {})이 없다 — 이 진입점의 가드는 실행되지 않는다",
        finding.config_relpath,
        entrypoint.event,
        entrypoint.matcher.repr(),
        finding.harness,
        entrypoint.name
    )
}

/// 진입점 소견의 고칠 줄 둘.
pub fn entrypoint_fix_lines(finding: &EntrypointFinding) -> [String; 2] {
    [
        format!("pm config sync-adapter-config --accept {} (이 판의 진입점을 담은 config 로 되돌린다)", finding.config_relpath),
        "채택자가 그 이벤트의 훅을 의도적으로 끈 상태면 이 줄은 무시해도 된다(차단 아님)".to_string(),
    ]
}
