//! 설치 명령의 순수 규칙 (Python `cli/import_cmd.main` 의 하네스 고르기 글, `app/install_board._board_areas_scaffold`,
//! `cli/config_models._conf_assignment`, `infra/install_source._variant_render_relpaths`, R6-05).
//!
//! Python 판과 다른 곳: `--name`·`--opencode-model`·`--board-remote` 와 설치 대상 경로의 줄을 나누는 글자와 제어 문자를
//! 쓰기 전에 거절한다(설계 N3, Python 은 출하 파일을 쓴 뒤 traceback 으로 끝나거나 YAML 을 깨뜨린다). `--set` 의 키·값도 같다(clap 2).

use crate::install_rules::{ADD_HARNESS_ADAPTER, REGISTERED_HARNESSES};
use crate::manifest_rules::ManifestEntry;
use pm_pycompat::pyfmt::{py_repr_str, py_strip};
use std::collections::BTreeSet;
use std::fmt;

/// `--fill` 값(`FILL_CHOICES`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillMode {
    Auto,
    Manual,
}

impl FillMode {
    pub fn name(self) -> &'static str {
        match self {
            FillMode::Auto => "auto",
            FillMode::Manual => "manual",
        }
    }
}

/// `FILL_CHOICES`(clap 값 목록 차례).
pub const FILL_CHOICES: [&str; 2] = ["auto", "manual"];

/// 신규 공유 board 의 상태 폴더 빈 표시 파일 이름.
pub const STATUS_KEEP_FILE: &str = ".gitkeep";

/// Python `str.splitlines` 가 줄을 나누는 글자.
const LINE_BREAKS: [char; 10] = ['\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}'];

/// 받지 않는 글자의 갈래.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForbiddenChar {
    /// 줄을 나누는 글자(local.conf 한 줄에 키 하나를 깨뜨린다).
    LineBreak(char),
    /// 그 밖의 제어 문자(단말·파일에 그대로 쓸 수 없다).
    Control(char),
}

/// 값의 첫 줄 나눔 글자.
pub fn line_break_char(value: &str) -> Option<char> {
    value.chars().find(|c| LINE_BREAKS.contains(c))
}

/// 값의 받지 않는 첫 글자 — 줄 나눔이 먼저, 그다음 제어 문자(`allow_tab` 이면 탭은 받는다).
pub fn forbidden_char(value: &str, allow_tab: bool) -> Option<ForbiddenChar> {
    if let Some(c) = line_break_char(value) {
        return Some(ForbiddenChar::LineBreak(c));
    }
    value.chars().find(|c| c.is_control() && !(allow_tab && *c == '\t')).map(ForbiddenChar::Control)
}

/// 인자 값의 거절 글(N3) — 없으면 None. `allow_tab` 은 `--name` 만 참이다(탭이 든 이름은 받는다).
pub fn option_value_refusal(option: &str, value: &str, allow_tab: bool) -> Option<String> {
    Some(match forbidden_char(value, allow_tab)? {
        ForbiddenChar::LineBreak(_) => format!(
            "오류: {option} 값에 줄을 나누는 글자가 있습니다: {}. local.conf 는 한 줄에 키 하나라 이 값을 쓸 수 없습니다.",
            py_repr_str(value)
        ),
        ForbiddenChar::Control(_) => {
            format!("오류: {option} 값에 제어 문자가 있습니다: {}. 출력과 파일에 그대로 쓸 수 없는 글자라 이 값을 받지 않습니다.", py_repr_str(value))
        }
    })
}

/// 설치 대상·홈 경로의 거절 글 — 줄 나눔·제어 문자(탭 포함)가 있으면. 경로는 계획 줄·areas 행·안내 글에 그대로 들어간다.
pub fn target_path_refusal(label: &str, shown: &str) -> Option<String> {
    forbidden_char(shown, false).map(|_| {
        format!("오류: {label} 경로에 줄을 나누는 글자나 제어 문자가 있습니다: {}. 그런 이름의 폴더에는 설치하지 않습니다.", py_repr_str(shown))
    })
}

/// `_conf_assignment(text)` — `키=값` 하나 → (키, 값), 키·값 앞뒤 공백을 뗀다. 빈 값은 그 줄을 지우라는 뜻이다. 꼴이 아니거나 키에
/// 줄 나눔·제어 문자가 있거나 값에 줄 나눔·제어 문자(탭 제외)가 있으면 거절 사유(clap 값 오류, 종료 코드 2)다.
pub fn parse_conf_assignment(raw: &str) -> Result<(String, String), String> {
    let Some((key, value)) = raw.split_once('=') else {
        return Err(format!("`키=값` 꼴이 아니다: {}", py_repr_str(raw)));
    };
    let (key, value) = (py_strip(key), py_strip(value));
    if key.is_empty() {
        return Err(format!("`키=값` 꼴이 아니다: {}", py_repr_str(raw)));
    }
    if forbidden_char(key, false).is_some() {
        return Err(format!("`키=값` 의 키에 줄을 나누는 글자나 제어 문자가 있다: {}", py_repr_str(key)));
    }
    match forbidden_char(value, true) {
        Some(ForbiddenChar::LineBreak(_)) => Err(format!("`키=값` 의 값에 줄을 나누는 글자가 있다: {}", py_repr_str(value))),
        Some(ForbiddenChar::Control(_)) => Err(format!("`키=값` 의 값에 제어 문자가 있다: {}", py_repr_str(value))),
        None => Ok((key.to_string(), value.to_string())),
    }
}

/// 같은 키를 여러 번 준 `--set` 을 Python dict 처럼 — 처음 나온 자리에 마지막 값.
pub fn merge_assignments(sets: &[(String, String)]) -> Vec<(String, String)> {
    let mut merged: Vec<(String, String)> = Vec::new();
    for (key, value) in sets {
        match merged.iter_mut().find(|(known, _)| known == key) {
            Some((_, existing)) => existing.clone_from(value),
            None => merged.push((key.clone(), value.clone())),
        }
    }
    merged
}

/// 하네스 고르기 결과 — 고른 것(등록 차례), PATH 에 없어 뺀 것, `--harness` 를 생략했는가.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarnessPick {
    pub selected: Vec<&'static str>,
    pub left_out: Vec<&'static str>,
    pub defaulted: bool,
}

/// 하네스 고르기 거절(Python 글 그대로).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HarnessPickError {
    NoneOnPath,
    ExplicitOffPath { missing: Vec<&'static str>, on_path: Vec<&'static str> },
}

impl fmt::Display for HarnessPickError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HarnessPickError::NoneOnPath => write!(
                f,
                "오류: 이 PC 의 PATH 에 하네스 실행 파일({})이 하나도 없습니다. 쓸 하네스를 설치하거나 그 실행 파일 폴더를 PATH 에 넣은 뒤 다시 실행하십시오.",
                REGISTERED_HARNESSES.join(", ")
            ),
            HarnessPickError::ExplicitOffPath { missing, on_path } => {
                let rerun = if on_path.is_empty() {
                    "하십시오.".to_string()
                } else {
                    format!("하거나, --harness 를 생략해 PATH 에 있는 하네스({})만 설치하십시오.", on_path.join(", "))
                };
                write!(f, "오류: --harness 로 고른 {} 의 실행 파일이 PATH 에 없습니다. 설치하거나 PATH 에 넣은 뒤 다시 실행{rerun}", missing.join(", "))
            }
        }
    }
}

/// `--harness` 를 생략하면 PATH 에 있는 하네스(하나도 없으면 거절), 주면 고른 것이 모두 PATH 에 있어야 한다. 빈 선택으로 진행하지 않는다.
pub fn pick_harnesses(explicit: Option<&[&'static str]>, on_path: &[&'static str]) -> Result<HarnessPick, HarnessPickError> {
    match explicit {
        None => {
            if on_path.is_empty() {
                return Err(HarnessPickError::NoneOnPath);
            }
            let left_out = REGISTERED_HARNESSES.into_iter().filter(|harness| !on_path.contains(harness)).collect();
            Ok(HarnessPick { selected: on_path.to_vec(), left_out, defaulted: true })
        }
        Some(chosen) => {
            let missing: Vec<&'static str> = chosen.iter().copied().filter(|harness| !on_path.contains(harness)).collect();
            if !missing.is_empty() {
                return Err(HarnessPickError::ExplicitOffPath { missing, on_path: on_path.to_vec() });
            }
            Ok(HarnessPick { selected: chosen.to_vec(), left_out: Vec::new(), defaulted: false })
        }
    }
}

/// `--harness` 를 생략했을 때의 안내 한 줄(표준 출력). 고른 것이 있을 때만.
pub fn default_pick_line(pick: &HarnessPick) -> Option<String> {
    if !pick.defaulted {
        return None;
    }
    let mut line = format!("[pm import] 하네스(--harness 생략): PATH 에 있는 {} 를 설치합니다.", pick.selected.join(", "));
    if !pick.left_out.is_empty() {
        line.push_str(&format!(" PATH 에 없어 뺀 하네스: {}.", pick.left_out.join(", ")));
    }
    Some(line)
}

/// `add_harness` 입구 검사 — 등록 하네스 하나가 아니면(`all`·조합 포함) 그 거절 글.
pub fn add_harness_refusal(harness: &str) -> Option<String> {
    if ADD_HARNESS_ADAPTER.iter().any(|(name, _, _)| *name == harness) {
        return None;
    }
    let names: Vec<String> = ADD_HARNESS_ADAPTER.iter().map(|(name, _, _)| py_repr_str(name)).collect();
    Some(format!(
        "오류: add_harness: harness 는 ({}) 중 하나여야 한다 (단일 harness 추가·집합 선택은 최초 import 소관): {}",
        names.join(", "),
        py_repr_str(harness)
    ))
}

/// `_board_areas_scaffold` — 신규 공유 board 의 첫 areas.md(정식 머리·구분선만, 데이터 행 없음).
pub fn board_areas_scaffold() -> String {
    format!(
        "# Area Registry\n\n> per-repo 레지스트리. `pm board init --prefix` / `pm config repo add` 가 등록.\n\n{}\n{}\n",
        crate::areas_rules::areas_header_line(),
        crate::areas_rules::areas_separator_line()
    )
}

/// `_variant_render_relpaths(template_root)` — 판 manifest 의 `@render` 선언 경로 전부(`\` 를 `/` 로).
pub fn variant_render_relpaths(manifest: &[ManifestEntry]) -> BTreeSet<String> {
    manifest.iter().filter(|entry| entry.render).map(|entry| entry.path.replace('\\', "/")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest_rules::parse_manifest_text;

    /// PATH 에 하네스가 하나도 없으면 빈 선택으로 진행하지 않고 거절, 생략은 PATH 의 하네스(안내 줄), 명시는 모두 PATH 에 있어야
    /// 한다(Python `test_t1082_*` 의 글).
    #[test]
    fn harness_pick_never_proceeds_with_an_empty_selection() {
        assert_eq!(pick_harnesses(None, &[]), Err(HarnessPickError::NoneOnPath));
        assert_eq!(
            HarnessPickError::NoneOnPath.to_string(),
            "오류: 이 PC 의 PATH 에 하네스 실행 파일(claude, opencode, codex, agy)이 하나도 없습니다. 쓸 하네스를 설치하거나 그 실행 파일 폴더를 PATH 에 넣은 뒤 다시 실행하십시오."
        );
        let pick = pick_harnesses(None, &["claude", "codex"]).unwrap();
        assert_eq!((pick.selected.as_slice(), pick.left_out.as_slice(), pick.defaulted), (&["claude", "codex"][..], &["opencode", "agy"][..], true));
        assert_eq!(
            default_pick_line(&pick).unwrap(),
            "[pm import] 하네스(--harness 생략): PATH 에 있는 claude, codex 를 설치합니다. PATH 에 없어 뺀 하네스: opencode, agy."
        );
        let all = pick_harnesses(None, &REGISTERED_HARNESSES).unwrap();
        assert_eq!(default_pick_line(&all).unwrap(), "[pm import] 하네스(--harness 생략): PATH 에 있는 claude, opencode, codex, agy 를 설치합니다.");
        let error = pick_harnesses(Some(&["claude", "codex"]), &["claude"]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "오류: --harness 로 고른 codex 의 실행 파일이 PATH 에 없습니다. 설치하거나 PATH 에 넣은 뒤 다시 실행하거나, --harness 를 생략해 PATH 에 있는 하네스(claude)만 설치하십시오."
        );
        let none = pick_harnesses(Some(&["codex"]), &[]).unwrap_err();
        assert_eq!(none.to_string(), "오류: --harness 로 고른 codex 의 실행 파일이 PATH 에 없습니다. 설치하거나 PATH 에 넣은 뒤 다시 실행하십시오.");
        let explicit = pick_harnesses(Some(&["codex"]), &["claude", "codex"]).unwrap();
        assert_eq!((explicit.selected, default_pick_line(&pick_harnesses(Some(&["codex"]), &["codex"]).unwrap())), (vec!["codex"], None));
    }

    /// 줄 나눔(Python `splitlines` 의 열 글자)과 제어 문자를 가른다. 탭은 `--name` 만 받는다. 글은 Python repr 꼴이라 줄을 나누지 않는다.
    #[test]
    fn line_breaks_and_controls_are_refused_with_one_line() {
        for c in LINE_BREAKS {
            let value = format!("a{c}b");
            assert_eq!(line_break_char(&value), Some(c));
            let text = option_value_refusal("--name", &value, true).unwrap();
            assert!(text.starts_with("오류: --name 값에 줄을 나누는 글자가 있습니다: 'a"), "{text}");
            assert_eq!(text.lines().count(), 1, "{c:?}");
        }
        assert_eq!(option_value_refusal("--name", "a\tb  {{DATE}} -x", true), None);
        assert_eq!(option_value_refusal("--name", &"가".repeat(300), true), None);
        let tab = option_value_refusal("--opencode-model", "a\tb", false).unwrap();
        assert_eq!(tab, "오류: --opencode-model 값에 제어 문자가 있습니다: 'a\\tb'. 출력과 파일에 그대로 쓸 수 없는 글자라 이 값을 받지 않습니다.");
        assert!(option_value_refusal("--board-remote", "x\u{1b}[2J", false).unwrap().contains("'x\\x1b[2J'"));
        assert_eq!(
            target_path_refusal("--new 대상", "/t/a\nb").unwrap(),
            "오류: --new 대상 경로에 줄을 나누는 글자나 제어 문자가 있습니다: '/t/a\\nb'. 그런 이름의 폴더에는 설치하지 않습니다."
        );
        assert_eq!(target_path_refusal("--new 대상", "/t/한글 폴더"), None);
    }

    /// `--set` 꼴: 키·값 앞뒤 공백을 떼고, 빈 값은 지우기, 꼴이 아니거나 키·값에 줄 나눔이 있으면 사유(Python `_conf_assignment` +
    /// R6-05 줄 나눔 거절, BE-2 가 넘긴 키 쪽). 같은 키는 처음 자리에 뒤 값.
    #[test]
    fn conf_assignment_shapes() {
        assert_eq!(parse_conf_assignment(" project.name = 다른이름 "), Ok(("project.name".into(), "다른이름".into())));
        assert_eq!(parse_conf_assignment("x="), Ok(("x".into(), String::new())));
        assert_eq!(parse_conf_assignment("a=b=c"), Ok(("a".into(), "b=c".into())));
        for bad in ["bogus", "=1", " =v"] {
            assert_eq!(parse_conf_assignment(bad), Err(format!("`키=값` 꼴이 아니다: {}", py_repr_str(bad))), "{bad}");
        }
        assert_eq!(parse_conf_assignment("project.name=a\nb"), Err("`키=값` 의 값에 줄을 나누는 글자가 있다: 'a\\nb'".into()));
        assert_eq!(parse_conf_assignment("project.name=a\u{2028}b"), Err("`키=값` 의 값에 줄을 나누는 글자가 있다: 'a\\u2028b'".into()));
        assert_eq!(parse_conf_assignment("project.name=a\u{7}b"), Err("`키=값` 의 값에 제어 문자가 있다: 'a\\x07b'".into()));
        assert_eq!(parse_conf_assignment("project.name=a\tb"), Ok(("project.name".into(), "a\tb".into())));
        assert_eq!(parse_conf_assignment("a\u{85}b=1"), Err("`키=값` 의 키에 줄을 나누는 글자나 제어 문자가 있다: 'a\\x85b'".into()));
        let sets = [("a".to_string(), "1".to_string()), ("b".into(), "2".into()), ("a".into(), "3".into())];
        assert_eq!(merge_assignments(&sets), vec![("a".to_string(), "3".to_string()), ("b".into(), "2".into())]);
    }

    /// add-harness 는 등록 하네스 하나만 받는다(`all`·조합·모르는 이름은 Python 글).
    #[test]
    fn add_harness_takes_one_registered_harness() {
        assert_eq!(add_harness_refusal("codex"), None);
        assert_eq!(
            add_harness_refusal("bogus").unwrap(),
            "오류: add_harness: harness 는 ('claude', 'opencode', 'codex', 'agy') 중 하나여야 한다 (단일 harness 추가·집합 선택은 최초 import 소관): 'bogus'"
        );
        assert!(add_harness_refusal("all").unwrap().ends_with(": 'all'"));
        assert!(add_harness_refusal("claude,codex").is_some());
    }

    /// 신규 board 뼈대는 정식 머리·구분선뿐이고, 판 `@render` 경로는 선언 그대로다.
    #[test]
    fn scaffold_and_render_paths() {
        let scaffold = board_areas_scaffold();
        assert!(scaffold.starts_with("# Area Registry\n\n> per-repo 레지스트리."), "{scaffold}");
        assert!(scaffold.ends_with(&format!("{}\n{}\n", crate::areas_rules::areas_header_line(), crate::areas_rules::areas_separator_line())));
        let manifest = parse_manifest_text(".claude/agents    @render\n.claude\\skills @render @target-owned\nCLAUDE.md\n");
        assert_eq!(variant_render_relpaths(&manifest).into_iter().collect::<Vec<_>>(), [".claude/agents", ".claude/skills"]);
        assert_eq!((FillMode::Auto.name(), FillMode::Manual.name()), (FILL_CHOICES[0], FILL_CHOICES[1]));
    }
}
