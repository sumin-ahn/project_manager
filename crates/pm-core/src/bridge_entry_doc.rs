//! 1.x 의 틀에서 온 진입 문서(`CLAUDE.md`, `AGENTS.md`)를 2.x 의 짧은 문서로 옮기는 규칙. v2.1.0 에서 1.x 이전과 함께 지운다.
//!
//! 줄마다 1.x 의 글인지 `bridge_v1_entry_lines.txt` 로 가르고, 1.x 의 글이 아닌 줄은 모두 새 문서로 옮긴다. 한 줄 설명, 고유 제약, 폴더 표의 줄, 직접 쓴
//! 절은 제자리로 가고, 1.x 의 절에 더한 나머지는 끝의 절 하나에 1.x 의 절마다 모은다. 1.x 의 줄과 글자가 같은 줄은 1.x 의 것으로 본다.

use crate::bridge_rules::{is_interpreter_word, rewrite_text, WORD_BREAK};
use crate::fill_rules::{DEFAULT_TAGLINE, PROJECT_NAME_TOKEN, PROJECT_TAGLINE_TOKEN, TODO_MARKER};
use crate::install_rules::FREE_FORM_TOKENS;
use crate::markdown_text::strip_code;
use crate::sha256::sha256_hex;
use pm_pycompat::pyfmt::{py_rstrip, py_strip};
use std::collections::BTreeSet;
use std::sync::OnceLock;

const V1_LINES_TEXT: &str = include_str!("bridge_v1_entry_lines.txt");
/// 자료에 적은 해시의 글자 수.
const HASH_CHARS: usize = 16;
/// 1.x 의 틀에서 프로젝트의 이름이 들어간 TODO 줄의 앞뒤.
const NAME_HEAD: &str = "<!-- TODO: ";
const NAME_TAIL: &str = " 가 무엇을 하는 시스템인지 1~2 문장. -->";
/// 사용자가 채우던 1.x 의 절.
const TAGLINE: &str = "프로젝트 한 줄";
const LIMITS: &str = "프로젝트 고유 제약 (절대 위반 금지)";
const FOLDERS: &str = "핵심 디렉토리";
const LIMITS_TOKEN: &str = FREE_FORM_TOKENS[0];
/// 2.x 의 틀에서 폴더의 줄이 들어갈 자리와, 글을 채우면 빼는 줄.
const FOLDERS_TODO: &str = "<!-- TODO: 이 프로젝트의 코드 폴더";
const TODO_HEAD: &str = "<!-- TODO: ";
const GATHERED: &str = "## 1.x 의 절에 적어 둔 글";
const GATHERED_NOTE: &str = "1.x 문서의 절에 이 프로젝트가 더한 글이다. 맞는 절로 옮기고 이 절을 지운다.";
const LABEL_HEAD: &str = "### ";
/// 첫 제목 앞의 글을 모을 때의 이름.
const BEFORE_HEADINGS: &str = "머리말";
const COMMENT_OPEN: &str = "<!--";
const COMMENT_CLOSE: &str = "-->";
const FENCES: [&str; 2] = ["```", "~~~"];

/// 줄 하나, 또는 여는 줄부터 닫는 줄까지의 코드 블록이나 주석.
type Block<'a> = Vec<&'a str>;

struct Section<'a> {
    /// 제목 줄. 첫 제목 앞의 글이면 비어 있다.
    heading: &'a str,
    from_v1: bool,
    blocks: Vec<Block<'a>>,
}

/// 해석기 이름, TODO 표시, 낱말 사이의 글자를 뺀 줄.
fn plain(line: &str) -> String {
    py_rstrip(&line.replace(TODO_MARKER, "")).split(WORD_BREAK).filter(|word| !is_interpreter_word(word)).collect()
}

fn v1_lines() -> &'static BTreeSet<&'static str> {
    static LINES: OnceLock<BTreeSet<&'static str>> = OnceLock::new();
    LINES.get_or_init(|| V1_LINES_TEXT.lines().filter(|line| !line.starts_with('#')).collect())
}

fn project_name(line: &str) -> Option<&str> {
    py_strip(line).strip_prefix(NAME_HEAD)?.strip_suffix(NAME_TAIL)
}

/// 빈 줄이거나 1.x 의 진입 문서에 있던 줄인가.
fn is_v1(line: &str) -> bool {
    let plain = plain(line);
    py_strip(line).is_empty() || project_name(line).is_some() || !plain.is_empty() && v1_lines().contains(&sha256_hex(plain.as_bytes())[..HASH_CHARS])
}

/// 제목 줄이면 `#` 의 수, 아니면 0.
fn depth(line: &str) -> usize {
    let count = line.len() - line.trim_start_matches('#').len();
    if count <= 6 && line[count..].starts_with(' ') { count } else { 0 }
}

/// 제목의 글. 앞의 `8. ` 같은 번호는 뗀다.
fn title(line: &str) -> &str {
    let text = py_strip(line.trim_start_matches('#'));
    let rest = text.trim_start_matches(|c: char| c.is_ascii_digit());
    if rest.len() < text.len() { rest.strip_prefix(". ").unwrap_or(text) } else { text }
}

/// 코드 블록이나 여러 줄 주석을 여는 줄이면 닫는 글.
fn block_end(line: &str) -> Option<&'static str> {
    if let Some(fence) = FENCES.into_iter().find(|fence| line.trim_start().starts_with(fence)) {
        return Some(fence);
    }
    let text = strip_code(line);
    (text.rfind(COMMENT_OPEN)? >= text.rfind(COMMENT_CLOSE).map_or(0, |at| at + 1)).then_some(COMMENT_CLOSE)
}

/// 줄들을 블록으로 나눈다. 닫지 않은 블록에는 닫는 글을 더한다. 그러지 않으면 뒤에 붙는 글이 그 안에 든다.
fn blocks<'a>(lines: &[&'a str]) -> Vec<Block<'a>> {
    let (mut found, mut rest) = (Vec::new(), lines);
    while let [first, after @ ..] = rest {
        let Some(end) = block_end(first) else {
            found.push(vec![*first]);
            rest = after;
            continue;
        };
        let closes = |line: &&str| if end == COMMENT_CLOSE { line.contains(end) } else { line.trim_start().starts_with(end) };
        match after.iter().position(closes) {
            Some(at) => {
                found.push(rest[..at + 2].to_vec());
                rest = &rest[at + 2..];
            }
            None => {
                found.push([rest, &[end]].concat());
                rest = &[];
            }
        }
    }
    found
}

/// 1.x 의 제목은 깊이와 관계없이, 사용자의 제목은 `#` 과 `##` 만 절을 나눈다.
fn sections<'a>(lines: &[&'a str]) -> Vec<Section<'a>> {
    let mut found = vec![Section { heading: "", from_v1: true, blocks: Vec::new() }];
    for block in blocks(lines) {
        let level = if block.len() == 1 { depth(block[0]) } else { 0 };
        let from_v1 = level > 0 && is_v1(block[0]);
        if from_v1 || [1, 2].contains(&level) {
            found.push(Section { heading: block[0], from_v1, blocks: Vec::new() });
        } else if let Some(section) = found.last_mut() {
            section.blocks.push(block);
        }
    }
    found
}

/// 1.x 의 줄이 아닌 것. 글자가 없는 줄(빈 줄, 표의 칸막이)은 바로 앞 줄을 남겼을 때만 남긴다.
fn own_lines<'a>(lines: &[&'a str], mut kept_last: bool) -> Vec<&'a str> {
    let keep = |line: &&&str| {
        kept_last = !is_v1(line) || kept_last && !line.chars().any(char::is_alphanumeric);
        kept_last
    };
    lines.iter().filter(keep).copied().collect()
}

/// 블록을 여닫는 줄에 사용자의 글이 없는가. 표시만 있는 줄은 해시로 가를 글이 없다.
fn is_v1_edge(line: &str) -> bool {
    is_v1(line) || py_strip(line).chars().all(|c| matches!(c, '`' | '~'))
}

/// 1.x 의 절에 사용자가 더한 줄. 코드 블록과 주석은 안에 남길 줄이 있거나 여닫는 줄이 1.x 의 것이 아니면 여닫는 줄과 함께 남긴다.
fn own_text<'a>(blocks: &[Block<'a>]) -> Vec<&'a str> {
    let (mut kept, mut kept_last) = (Vec::new(), false);
    for block in blocks {
        let own = match &block[..] {
            [head, inner @ .., tail] => {
                let inner = own_lines(inner, false);
                if inner.is_empty() && is_v1_edge(head) && is_v1_edge(tail) { Vec::new() } else { [&[*head], &inner[..], &[*tail]].concat() }
            }
            line => own_lines(line, kept_last),
        };
        kept_last = !own.is_empty();
        kept.extend(own);
    }
    kept
}

fn is_blank(line: &str) -> bool {
    py_strip(line).is_empty()
}

/// 앞뒤의 빈 줄을 뺀다.
fn trimmed<'a>(lines: Vec<&'a str>) -> Vec<&'a str> {
    let Some(first) = lines.iter().position(|line| !is_blank(line)) else { return Vec::new() };
    let last = lines.iter().rposition(|line| !is_blank(line)).map_or(lines.len(), |at| at + 1);
    lines[first..last].to_vec()
}

/// 새 문서의 제자리로 갈 글.
#[derive(Default)]
struct Slots<'a> {
    tagline: Vec<&'a str>,
    limits: Vec<&'a str>,
    folders: Vec<&'a str>,
}

fn add_paragraph<'a>(slot: &mut Vec<&'a str>, lines: Vec<&'a str>) {
    if !slot.is_empty() {
        slot.push("");
    }
    slot.extend(lines);
}

/// 2.x 의 틀 `template` 에 제자리로 갈 글을 넣은 줄들. 글을 넣은 자리의 TODO 줄은 빼고, 넣을 글이 없는 자리에는 설치가 넣는 글을 둔다. 넣은 글은 `slots` 에서
/// 빠진다.
fn filled(template: &str, slots: &mut Slots, heading: Option<&str>, name: Option<&str>, with_limits: bool) -> Vec<String> {
    let (mut out, mut hidden, mut todo) = (Vec::new(), false, true);
    let owned = |lines: Vec<&str>| lines.into_iter().map(str::to_string).collect::<Vec<_>>();
    for line in template.lines() {
        if depth(line) > 0 {
            hidden = title(line) == LIMITS && !with_limits;
        }
        if hidden {
            continue;
        }
        if line == PROJECT_TAGLINE_TOKEN || line == LIMITS_TOKEN {
            let (slot, installed) = if line == LIMITS_TOKEN { (&mut slots.limits, format!("{line}{TODO_MARKER}")) } else { (&mut slots.tagline, DEFAULT_TAGLINE.to_string()) };
            let text = owned(std::mem::take(slot));
            todo = text.is_empty();
            out.extend(if todo { vec![installed] } else { text });
        } else if line.starts_with(FOLDERS_TODO) {
            let rows = owned(std::mem::take(&mut slots.folders));
            out.extend(if rows.is_empty() { vec![line.to_string()] } else { rows });
        } else if line.starts_with(TODO_HEAD) {
            if todo && (name.is_some() || !line.contains(PROJECT_NAME_TOKEN)) {
                out.push(line.replace(PROJECT_NAME_TOKEN, name.unwrap_or_default()));
            }
            todo = true;
        } else {
            out.push(heading.filter(|_| depth(line) == 1).unwrap_or(line).to_string());
        }
    }
    out
}

/// 1.x 의 틀에서 온 진입 문서의 글을 2.x 의 틀 `template` 로 옮긴 글. 옛 명령은 새 명령으로 바뀐다. `## 프로젝트 한 줄` 절이 없으면 None 이다. 옮긴 글에는 그
/// 절이 없어 두 번 옮기지 않는다.
pub fn carry_entry_doc(old: &str, template: &str) -> Option<String> {
    let text = old.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let lines: Vec<&str> = text.trim_end_matches('\n').split('\n').collect();
    let mut sections = sections(&lines);
    if !sections.iter().any(|section| section.from_v1 && title(section.heading) == TAGLINE) {
        return None;
    }
    let heading = sections.get_mut(1).filter(|first| !first.from_v1 && depth(first.heading) == 1).map(|first| {
        first.from_v1 = true;
        first.heading
    });
    let name = sections.iter().flat_map(|section| section.blocks.iter().flatten()).find_map(|line| project_name(line)).filter(|name| !name.is_empty());
    let (mut slots, mut own_sections, mut groups) = (Slots::default(), Vec::new(), Vec::new());
    for section in &sections {
        if !section.from_v1 {
            own_sections.push(trimmed([vec![section.heading], section.blocks.concat()].concat()));
            continue;
        }
        let label = title(section.heading);
        let mut own = own_text(&section.blocks);
        if label.ends_with(FOLDERS) {
            let (rows, rest) = own.into_iter().partition(|line| line.starts_with('|') && line.chars().any(char::is_alphanumeric));
            slots.folders.extend::<Vec<&str>>(rows);
            own = rest;
        }
        let own = trimmed(own);
        match label {
            _ if own.is_empty() => {}
            TAGLINE => add_paragraph(&mut slots.tagline, own),
            LIMITS => add_paragraph(&mut slots.limits, own),
            "" => groups.push((BEFORE_HEADINGS, own)),
            _ => groups.push((label, own)),
        }
    }
    let with_limits = lines.iter().any(|line| depth(line) > 0 && title(line) == LIMITS);
    let mut out = filled(template, &mut slots, heading, name, with_limits);
    // 틀에 자리가 없는 글도 잃지 않는다.
    groups.extend([(TAGLINE, slots.tagline), (LIMITS, slots.limits), (FOLDERS, slots.folders)].into_iter().filter(|(_, lines)| !lines.is_empty()));
    let mut add = |lines: &[&str]| out.extend([""].iter().chain(lines).map(|line| line.to_string()));
    own_sections.iter().for_each(|lines| add(lines));
    if !groups.is_empty() {
        add(&[GATHERED, "", GATHERED_NOTE]);
    }
    for (label, lines) in groups {
        add(&[&format!("{LABEL_HEAD}{label}")]);
        add(&lines);
    }
    let new = rewrite_text(&(out.join("\n") + "\n")).0;
    Some(if old.contains("\r\n") { new.replace('\n', "\r\n") } else { new })
}

/// 사람이 나눠 옮길 글을 모은 절의 줄 번호(1부터)와 1.x 의 절 이름. 그 절이 없으면 None 이다.
pub fn gathered(doc: &str) -> Option<(usize, Vec<String>)> {
    let at = doc.lines().position(|line| line == GATHERED)? + 1;
    let labels = doc.lines().skip(at).take_while(|line| !line.starts_with("## ")).filter_map(|line| line.strip_prefix(LABEL_HEAD));
    Some((at, labels.map(str::to_string).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fill_rules::{mark_todo_lines, substitute_text};

    const TEMPLATES: [&str; 4] = [
        include_str!("../../../templates/claude_code/CLAUDE.md"),
        include_str!("../../../templates/codex/AGENTS.md"),
        include_str!("../../../templates/opencode/AGENTS.md"),
        include_str!("../../../templates/agy/AGENTS.md"),
    ];
    const V100: &str = include_str!("../../pm-cli/tests/fixtures/bridge_v111/entry/v1.0.0-AGENTS.md");
    const V150: &str = include_str!("../../pm-cli/tests/fixtures/bridge_v111/entry/v1.5.0-CLAUDE.md");
    const V190_LITE: &str = include_str!("../../pm-cli/tests/fixtures/bridge_v111/entry/v1.9.0-AGENTS.lite.md");
    const V111: [&str; 2] =
        [include_str!("../../pm-cli/tests/fixtures/bridge_v111/12-CLAUDE.md"), include_str!("../../pm-cli/tests/fixtures/bridge_v111/13-AGENTS.md")];

    /// 설치가 채운 글. 1.x 와 2.x 가 같은 꼴로 채운다.
    fn installed(template: &str, interpreter: &str) -> String {
        let template = template.replace("\r\n", "\n");
        let tests = format!("{interpreter} -m pytest tests/ -q");
        let values = [("{{PY}}", interpreter), ("{{TEST_CMD}}", tests.as_str()), (PROJECT_NAME_TOKEN, "probe"), (PROJECT_TAGLINE_TOKEN, DEFAULT_TAGLINE)];
        let filled = substitute_text(&template, &values).unwrap_or(template);
        mark_todo_lines(&filled, &FREE_FORM_TOKENS).map_or(filled, |(text, _)| text)
    }

    /// `old` 의 줄 하나를 바꾼다.
    fn with(text: &str, old: &str, new: &str) -> String {
        assert_eq!(text.matches(old).count(), 1, "{old}");
        text.replace(old, new)
    }

    #[test]
    fn untouched_documents_become_the_installed_text() {
        assert!(v1_lines().len() == 980 && v1_lines().iter().all(|hash| hash.len() == HASH_CHARS && hash.bytes().all(|byte| byte.is_ascii_hexdigit())));
        let new = TEMPLATES.map(|template| installed(template, ""));
        for interpreter in ["python3", "python", "py", "/opt/v/bin/python3.12", r"C:\v\Scripts\python.exe"] {
            let old = [V100, V150, V190_LITE].map(|text| installed(text, interpreter)).into_iter().chain(V111.map(|text| text.replace("\r\n", "\n").replace("python3", interpreter)));
            for old in old {
                // 하네스를 더하면 스킬을 두 가지로 적는다.
                let both = if old.contains("(opencode) / ") { old.clone() } else { old.replace("`/pm-bootstrap`", "`/pm-bootstrap`(opencode) / `$pm-bootstrap`(codex)") };
                for (template, new) in TEMPLATES.iter().zip(&new) {
                    assert_eq!(carry_entry_doc(&old, template).as_ref(), Some(new), "{interpreter}\n{old}");
                    assert_eq!(carry_entry_doc(&both, template).as_ref(), Some(new), "{interpreter}");
                }
            }
        }
        assert!(new.iter().all(|text| gathered(text).is_none()));
    }

    #[test]
    fn every_added_text_is_kept() {
        let texts: [&[&str]; 7] = [
            &["우리 규칙 하나."],
            &["#### 사용자의 소제목"],
            &["| `deploy/` | 배포 스크립트 |"],
            &["```sh", "make release", "```"],
            &["<!-- 사용자가 적은", "     두 줄 주석 -->"],
            // 글이 여닫는 줄에만 있다.
            &["```x``` 로 적지 않는다", "```"],
            &["## 배포", "", "- 금요일에는 하지 않는다."],
        ];
        for template in [V100, V150, V190_LITE].map(|text| installed(text, "python3")) {
            let lines: Vec<&str> = template.lines().collect();
            let blocks = blocks(&lines);
            let new = installed(TEMPLATES[0], "");
            for at in 0..=blocks.len() {
                for text in texts {
                    if text[0] == "## 배포" && !blocks.get(at).is_none_or(|next| next[0].starts_with("## ")) {
                        continue;
                    }
                    let old = [&blocks[..at].concat(), text, &blocks[at..].concat()].concat().join("\n") + "\n";
                    let carried = carry_entry_doc(&old, TEMPLATES[0]).unwrap();
                    let mut rest: Vec<&str> = carried.lines().collect();
                    for line in text.iter().filter(|line| !line.is_empty()) {
                        let place = rest.iter().position(|kept| kept == line).unwrap_or_else(|| panic!("잃은 줄 {line}\n{old}\n=====\n{carried}"));
                        rest.remove(place);
                    }
                    let known = |line: &&str| line.is_empty() || new.lines().any(|known| known == *line) || [GATHERED, GATHERED_NOTE].contains(line) || line.starts_with(LABEL_HEAD);
                    rest.retain(|line| !known(line));
                    assert!(rest.is_empty(), "1.x 의 줄이 남았다 {rest:?}\n{old}");
                    assert_eq!(carry_entry_doc(&carried, TEMPLATES[0]), None);
                }
            }
        }
        // 닫지 않은 블록은 닫힌다. 그 뒤에 붙는 글이 블록 안에 들지 않는다.
        let base = installed(V150, "python3");
        for (open, close) in [("```\n우리 명령\n", "```\n"), ("<!-- 우리 메모\n둘째 줄\n", "-->\n")] {
            let carried = carry_entry_doc(&format!("{base}{open}"), TEMPLATES[0]).unwrap();
            assert!(carried.ends_with(&format!("### {FOLDERS}\n\n{open}{close}")), "{carried}");
        }
        // 틀에 자리가 없으면 모은다.
        let old = with(&with(&base, DEFAULT_TAGLINE, "결제한다."), "{{PROJECT_CONSTRAINTS}} <!-- TODO: 손으로 채우세요 -->", "- 정수만.");
        let carried = carry_entry_doc(&with(&old, "<!-- TODO: 프로젝트의 실제 코드 디렉토리 행을 여기 추가한다. -->", "| `src/` | 코드 |"), "# 새 문서\n").unwrap();
        let (line, labels) = gathered(&carried).unwrap();
        assert_eq!((carried.lines().nth(line - 1), labels), (Some(GATHERED), [TAGLINE, LIMITS, FOLDERS].map(str::to_string).to_vec()));
        assert!(["결제한다.", "- 정수만.", "| `src/` | 코드 |"].iter().all(|text| carried.lines().any(|line| line == *text)), "{carried}");
    }

    /// v1.5.0 의 문서를 고친 글.
    fn edited() -> String {
        let text = installed(V150, "python3");
        let text = with(&text, "# CLAUDE.md\n", "# CLAUDE.md (결제 서버)\n");
        let text = with(&text, DEFAULT_TAGLINE, "가맹점의 결제를 받아 정산한다.");
        let text = with(&text, "{{PROJECT_CONSTRAINTS}} <!-- TODO: 손으로 채우세요 -->", "- 금액은 정수로만 다룬다.");
        let text = with(&text, "<!-- TODO: 프로젝트의 실제 코드 디렉토리 행을 여기 추가한다. -->", "| `src/` | 서버 코드 |");
        let text = with(&text, "## 핵심 디렉토리\n", "## 배포\n\n- 배포 전에 `python3 .project_manager/tools/board.py list` 를 본다.\n\n## 핵심 디렉토리\n");
        with(&text, "### 프로젝트 고유 제약", "- **커밋은 영어로 쓴다.**\n\n### 프로젝트 고유 제약")
    }

    #[test]
    fn an_edited_document_has_this_text() {
        let old = edited();
        let template = TEMPLATES[0].replace("\r\n", "\n");
        let shown: Vec<&str> = template.lines().filter(|line| !line.starts_with(TODO_HEAD)).collect();
        let filled = shown.join("\n") + "\n";
        let filled = with(&filled, "# CLAUDE.md\n", "# CLAUDE.md (결제 서버)\n");
        let filled = with(&with(&filled, PROJECT_TAGLINE_TOKEN, "가맹점의 결제를 받아 정산한다."), LIMITS_TOKEN, "- 금액은 정수로만 다룬다.");
        let tail = "\n## 배포\n\n- 배포 전에 `pm board list` 를 본다.\n\n## 1.x 의 절에 적어 둔 글\n\n1.x 문서의 절에 이 프로젝트가 더한 글이다. 맞는 절로 옮기고 이 절을 지운다.\n\n### 작업 원칙 (반드시)\n\n- **커밋은 영어로 쓴다.**\n";
        let want = format!("{filled}| `src/` | 서버 코드 |\n{tail}");
        let carried = carry_entry_doc(&old, TEMPLATES[0]).unwrap();
        assert_eq!(carried, want);
        let line = want.lines().position(|line| line == GATHERED).unwrap() + 1;
        assert_eq!(gathered(&want), Some((line, vec!["작업 원칙 (반드시)".to_string()])));
        assert_eq!(carry_entry_doc(&carried, TEMPLATES[0]), None, "두 번 옮기지 않는다");
        // 줄 끝은 옛 글을 따르고, BOM 과 끝의 빈 줄은 글이 아니다.
        let windows = old.replace('\n', "\r\n");
        assert_eq!(carry_entry_doc(&windows, TEMPLATES[0]), Some(want.replace('\n', "\r\n")));
        assert_eq!(gathered(&want.replace('\n', "\r\n")).unwrap().0, line);
        for same in [format!("\u{feff}{old}"), old.trim_end().to_string(), format!("{old}\n\n\n")] {
            assert_eq!(carry_entry_doc(&same, TEMPLATES[0]).as_ref(), Some(&want));
        }
        // 고유 제약 절을 지운 문서에는 새 문서에서도 그 절이 없다.
        let (head, rest) = old.split_once("### 프로젝트 고유 제약").unwrap();
        let without = carry_entry_doc(&format!("{head}{}", &rest[rest.find("## 배포").unwrap()..]), TEMPLATES[0]).unwrap();
        assert!(!without.contains("고유 제약") && without.contains("## 폴더\n"), "{without}");
    }

    #[test]
    fn documents_written_by_hand_are_not_touched() {
        let installed = installed(V150, "python3");
        for text in [
            "",
            "\u{feff}",
            "```",
            "<!--",
            "# 결제 서버\n\n## 프로젝트 한 줄 소개\n\n- 글\n",
            "# 결제 서버\n\n```\n## 프로젝트 한 줄\n```\n",
            "# 결제 서버\n\n<!--\n## 프로젝트 한 줄\n-->\n",
            &format!("```\n닫지 않은 블록\n{}", installed.replace("```", "")),
        ] {
            assert_eq!(carry_entry_doc(text, TEMPLATES[0]), None, "{text}");
        }
    }
}
