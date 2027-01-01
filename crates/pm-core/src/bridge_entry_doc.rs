//! 1.x 의 틀에서 온 진입 문서(`CLAUDE.md`, `AGENTS.md`)를 2.x 의 짧은 문서로 옮기는 규칙. v2.1.0 에서 1.x 이전과 함께 지운다.
//!
//! 줄마다 1.x 의 글인지 `bridge_v1_entry_lines.txt` 로 가르고(있던 자리가 다르면 사용자의 글이다. 주석 속 예시를 꺼내 쓴 줄이 그렇다), 1.x 의 글이 아닌 줄은 모두 새 문서로 옮긴다. 한 줄 설명, 고유 제약, 폴더 표의 줄, 직접 쓴
//! 절은 제자리로 가고, 1.x 의 절에 더한 나머지는 끝의 절 하나에 1.x 의 절마다 모은다. 1.x 의 줄과 글자가 같은 줄은 1.x 의 것으로 본다.

use crate::bridge_rules::{is_interpreter_word, rewrite_text, WORD_BREAK};
use crate::fill_rules::{DEFAULT_TAGLINE, PROJECT_NAME_TOKEN, PROJECT_TAGLINE_TOKEN, TODO_MARKER};
use crate::install_rules::FREE_FORM_TOKENS;
use crate::markdown_text::strip_code;
use crate::sha256::sha256_hex;
use pm_pycompat::pyfmt::{py_rstrip, py_strip};
use std::collections::BTreeMap;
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
/// 모은 절 안에서 1.x 의 절마다 붙이는 제목의 머리. 사용자의 소제목과 갈린다.
const LABEL_HEAD: &str = "### 1.x 의 절: ";
/// 첫 제목 앞의 글을 모을 때의 이름.
const BEFORE_HEADINGS: &str = "머리말";
const COMMENT_OPEN: &str = "<!--";
const COMMENT_CLOSE: &str = "-->";
const FENCES: [char; 2] = ['`', '~'];
const FENCE_LENGTH: usize = 3;
/// 견줄 때 해석기 이름 대신 넣는 낱말.
const ANY_INTERPRETER: &str = "python";

/// 줄이 있는 자리. 1.x 의 줄은 1.x 에서 있던 자리에 있을 때만 1.x 의 것이다.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Text,
    Comment,
    Code,
    /// 블록을 여닫는 줄.
    Edge,
}

impl Place {
    /// 자료에 적은 글자.
    fn mark(self) -> char {
        match self {
            Place::Text => 't',
            Place::Comment => 'c',
            Place::Code => 'f',
            Place::Edge => 'e',
        }
    }
}

/// 본문의 줄 하나, 또는 여는 줄부터 닫는 줄까지의 코드 블록이나 주석.
struct Block<'a> {
    place: Place,
    lines: Vec<&'a str>,
    /// 닫는 줄이 원문에 있었는가.
    closed: bool,
}

struct Section<'a> {
    /// 제목 줄. 첫 제목 앞의 글이면 비어 있다.
    heading: &'a str,
    from_v1: bool,
    blocks: Vec<Block<'a>>,
}

/// 해석기 이름을 하나로 맞추고 TODO 표시와 줄 끝의 빈칸을 뺀 줄. 나머지 글자는 들여쓰기까지 그대로다.
fn plain(line: &str) -> String {
    let line = line.replace(TODO_MARKER, "");
    let same = |piece: &str| {
        let word = piece.strip_suffix(WORD_BREAK).unwrap_or(piece);
        if is_interpreter_word(word) { format!("{ANY_INTERPRETER}{}", &piece[word.len()..]) } else { piece.to_string() }
    };
    py_rstrip(&line).split_inclusive(WORD_BREAK).map(same).collect()
}

/// 줄의 해시와 그 줄이 있던 자리들.
fn v1_lines() -> &'static BTreeMap<&'static str, &'static str> {
    static LINES: OnceLock<BTreeMap<&'static str, &'static str>> = OnceLock::new();
    LINES.get_or_init(|| V1_LINES_TEXT.lines().filter(|line| !line.starts_with('#')).filter_map(|line| line.split_once(' ')).collect())
}

fn project_name(line: &str) -> Option<&str> {
    py_strip(line).strip_prefix(NAME_HEAD)?.strip_suffix(NAME_TAIL)
}

/// 빈 줄이거나 1.x 의 진입 문서의 그 자리에 있던 줄인가.
fn is_v1(line: &str, place: Place) -> bool {
    is_blank(line) || project_name(line).is_some() || v1_lines().get(&sha256_hex(plain(line).as_bytes())[..HASH_CHARS]).is_some_and(|places| places.contains(place.mark()))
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

/// 코드 블록이나 여러 줄 주석을 여는 줄이면 그 자리와 닫는 글. 울타리는 들여쓰기와 길이까지 여는 줄과 같다.
fn opened(line: &str) -> Option<(Place, &str)> {
    let text = line.trim_start();
    for mark in FENCES {
        let rest = text.trim_start_matches(mark);
        // 백틱 뒤에 백틱이 또 있으면 한 줄 코드다.
        if text.len() - rest.len() >= FENCE_LENGTH && !(mark == '`' && rest.contains(mark)) {
            return Some((Place::Code, &line[..line.len() - rest.len()]));
        }
    }
    let text = strip_code(line);
    (text.rfind(COMMENT_OPEN)? >= text.rfind(COMMENT_CLOSE).map_or(0, |at| at + 1)).then_some((Place::Comment, COMMENT_CLOSE))
}

fn closes(line: &str, place: Place, end: &str) -> bool {
    if place == Place::Comment {
        return line.contains(end);
    }
    // 여는 울타리와 같은 글자만, 그 길이 이상이다.
    let (fence, line) = (end.trim_start(), py_strip(line));
    line.strip_prefix(fence).is_some_and(|rest| rest.chars().all(|c| fence.starts_with(c)))
}

/// 줄들을 블록으로 나눈다. 닫지 않은 블록에는 닫는 글을 더한다. 그러지 않으면 뒤에 붙는 글이 그 안에 든다.
fn blocks<'a>(lines: &[&'a str]) -> Vec<Block<'a>> {
    let (mut found, mut rest) = (Vec::new(), lines);
    while let [first, after @ ..] = rest {
        let Some((place, end)) = opened(first) else {
            found.push(Block { place: Place::Text, lines: vec![*first], closed: true });
            rest = after;
            continue;
        };
        match after.iter().position(|line| closes(line, place, end)) {
            Some(at) => {
                found.push(Block { place, lines: rest[..at + 2].to_vec(), closed: true });
                rest = &rest[at + 2..];
            }
            None => {
                found.push(Block { place, lines: [rest, &[end]].concat(), closed: false });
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
        let level = if block.place == Place::Text { depth(block.lines[0]) } else { 0 };
        let from_v1 = level > 0 && is_v1(block.lines[0], Place::Text);
        if from_v1 || [1, 2].contains(&level) {
            found.push(Section { heading: block.lines[0], from_v1, blocks: Vec::new() });
        } else if let Some(section) = found.last_mut() {
            section.blocks.push(block);
        }
    }
    found
}

/// 블록에서 사용자가 쓴 줄. 여닫는 줄이 1.x 의 것이 아니면 사용자의 블록이라 통째로 남긴다. 1.x 의 블록이면 1.x 의 줄이 아닌 것만 여닫는 줄과 함께 남긴다.
fn own_block<'a>(block: &Block<'a>) -> Vec<&'a str> {
    let [head, inner @ .., tail] = &block.lines[..] else { return Vec::new() };
    if !is_v1(head, Place::Edge) || block.closed && !is_v1(tail, Place::Edge) {
        return block.lines.clone();
    }
    let mut kept_last = false;
    let own: Vec<&str> = inner.iter().copied().filter(|line| keeps(!is_v1(line, block.place), line, &mut kept_last)).collect();
    if own.is_empty() { own } else { [&[*head], &own[..], &[*tail]].concat() }
}

/// 줄을 남기는가. 글자가 없는 줄(빈 줄, 표의 칸막이)은 1.x 의 줄과 같아도 바로 앞을 남겼으면 남긴다.
fn keeps(own: bool, line: &str, kept_last: &mut bool) -> bool {
    *kept_last = own || *kept_last && !line.chars().any(char::is_alphanumeric);
    *kept_last
}

/// 1.x 의 절에 사용자가 더한 줄. `filled_by_user` 는 사용자가 채우는 절이다. 1.x 가 그 본문에 둔 것은 자리 글과 주석뿐이라, 다른 글은 1.x 의 다른 절에 있던 줄이어도
/// 사용자의 것이다.
fn own_text<'a>(blocks: &[Block<'a>], filled_by_user: bool) -> Vec<&'a str> {
    let (mut kept, mut kept_last) = (Vec::new(), false);
    for block in blocks {
        match block.place {
            Place::Text => {
                let line = block.lines[0];
                let placed = !filled_by_user || is_blank(line) || line.trim_start().starts_with(COMMENT_OPEN) || [LIMITS_TOKEN, DEFAULT_TAGLINE].contains(&plain(line).as_str());
                if keeps(!(placed && is_v1(line, Place::Text)), line, &mut kept_last) {
                    kept.push(line);
                }
            }
            _ => {
                let own = if filled_by_user && block.place == Place::Code { block.lines.clone() } else { own_block(block) };
                kept_last = !own.is_empty();
                kept.extend(own);
            }
        }
    }
    kept
}

/// 1.x 의 폴더 표에 사용자가 더하거나 고친 줄을 블록들에서 떼어 낸다. 1.x 의 표의 줄에 이어진 것만이다(사이의 한 줄 주석은 이어진 것으로 본다). 코드 블록, 주석, 따로 둔 표는
/// 그대로 둔다.
fn take_folder_rows<'a>(blocks: &mut Vec<Block<'a>>) -> Vec<&'a str> {
    let (mut rows, mut in_table) = (Vec::new(), false);
    blocks.retain(|block| {
        let line = block.lines[0];
        if block.place == Place::Text && line.trim_start().starts_with(COMMENT_OPEN) {
            return true;
        }
        let written = block.place == Place::Text && line.starts_with('|') && line.chars().any(char::is_alphanumeric);
        let own = written && !is_v1(line, Place::Text);
        if own && in_table {
            rows.push(line);
            return false;
        }
        in_table = written && !own || in_table && block.place == Place::Text && line.starts_with('|');
        true
    });
    rows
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
    let name = sections.iter().flat_map(|section| section.blocks.iter().flat_map(|block| &block.lines)).find_map(|line| project_name(line)).filter(|name| !name.is_empty());
    let (mut slots, mut own_sections, mut groups) = (Slots::default(), Vec::new(), Vec::new());
    for section in &mut sections {
        if !section.from_v1 {
            own_sections.push(trimmed(std::iter::once(section.heading).chain(section.blocks.iter().flat_map(|block| block.lines.iter().copied())).collect()));
            continue;
        }
        let label = title(section.heading);
        if label.ends_with(FOLDERS) {
            slots.folders.extend(take_folder_rows(&mut section.blocks));
        }
        let own = trimmed(own_text(&section.blocks, [TAGLINE, LIMITS].contains(&label)));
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
    let lines: Vec<&str> = doc.lines().collect();
    let at = lines.iter().position(|line| *line == GATHERED)? + 1;
    let texts = blocks(&lines[at..]).into_iter().filter(|block| block.place == Place::Text).map(|block| block.lines[0]);
    let labels = texts.take_while(|line| !line.starts_with("## ")).filter_map(|line| line.strip_prefix(LABEL_HEAD));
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

    fn joined<'a>(blocks: &[Block<'a>]) -> Vec<&'a str> {
        blocks.iter().flat_map(|block| block.lines.iter().copied()).collect()
    }

    /// 모은 절에서 1.x 의 절 하나의 글.
    fn under<'a>(doc: &'a str, label: &str) -> &'a str {
        let text = doc.split_once(&format!("\n{LABEL_HEAD}{label}\n\n")).unwrap_or_else(|| panic!("{label}\n{doc}")).1;
        text.split_once(&format!("\n\n{LABEL_HEAD}")).map_or(text.trim_end(), |(text, _)| text)
    }

    /// `old` 의 줄 하나를 바꾼다.
    fn with(text: &str, old: &str, new: &str) -> String {
        assert_eq!(text.matches(old).count(), 1, "{old}");
        text.replace(old, new)
    }

    #[test]
    fn untouched_documents_become_the_installed_text() {
        assert!(v1_lines().len() == 1015 && v1_lines().iter().all(|(hash, places)| hash.len() == HASH_CHARS && places.chars().all(|place| "tcfe".contains(place))));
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
        let texts: [&[&str]; 11] = [
            &["우리 규칙 하나."],
            &["#### 사용자의 소제목"],
            &["| `deploy/` | 배포 스크립트 |"],
            &["```sh", "make release", "```"],
            &["<!-- 사용자가 적은", "     두 줄 주석 -->"],
            &["```x``` 로 적지 않는다"],
            // 여닫는 줄에만 새 글이 있다.
            &["```sh 우리 명령", "python3 .project_manager/tools/board.py list", "```"],
            &["````md", "```bash", "make check", "```", "````"],
            // 1.x 가 주석 안에 둔 예시를 꺼내 썼다.
            &["       - 외부 입력은 sanitize 후에만 핵심 로직/LLM 에 전달."],
            &["<!--", "| `old/` | 꺼 둔 줄 |", "-->"],
            &["## 배포", "", "- 금요일에는 하지 않는다."],
        ];
        for template in [V100, V150, V190_LITE].map(|text| installed(text, "python3")) {
            let lines: Vec<&str> = template.lines().collect();
            let blocks = blocks(&lines);
            let new = installed(TEMPLATES[0], "");
            for at in 0..=blocks.len() {
                for text in texts {
                    if text[0] == "## 배포" && !blocks.get(at).is_none_or(|next| next.lines[0].starts_with("## ")) {
                        continue;
                    }
                    let old = [&joined(&blocks[..at]), text, &joined(&blocks[at..])].concat().join("\n") + "\n";
                    let carried = carry_entry_doc(&old, TEMPLATES[0]).unwrap();
                    // 옛 명령만 새 명령이 된다.
                    let text = rewrite_text(&text.join("\n")).0;
                    assert!(format!("\n{carried}").contains(&format!("\n{text}\n")), "잃거나 갈라진 글 {text}\n{old}\n=====\n{carried}");
                    let mut rest: Vec<&str> = carried.lines().collect();
                    for line in text.lines().filter(|line| !line.is_empty()) {
                        rest.remove(rest.iter().position(|kept| *kept == line).unwrap());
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
        for (open, close) in [("```\n우리 명령\n", "```\n"), ("  ~~~~\n  우리 명령\n~~~\n", "  ~~~~\n"), ("<!-- 우리 메모\n둘째 줄\n", "-->\n")] {
            let carried = carry_entry_doc(&format!("{base}{open}"), TEMPLATES[0]).unwrap();
            assert!(carried.ends_with(&format!("{LABEL_HEAD}{FOLDERS}\n\n{open}{close}")), "{carried}");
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
        let tail = "\n## 배포\n\n- 배포 전에 `pm board list` 를 본다.\n\n## 1.x 의 절에 적어 둔 글\n\n1.x 문서의 절에 이 프로젝트가 더한 글이다. 맞는 절로 옮기고 이 절을 지운다.\n\n### 1.x 의 절: 작업 원칙 (반드시)\n\n- **커밋은 영어로 쓴다.**\n";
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

    /// 1.x 가 고유 제약의 주석에 둔 예시를 꺼내 쓴 것과, 1.x 의 다른 절에 있던 글을 옮겨 적은 것은 사용자의 제약이다.
    #[test]
    fn limits_taken_from_the_old_examples_are_kept() {
        let old = V111[0].replace("\r\n", "\n");
        let (head, rest) = old.split_once(&format!("### {LIMITS}\n")).unwrap();
        let (seat, rest) = rest.split_once("<!-- TODO: 이").unwrap();
        let (comment, tail) = rest.split_once("-->\n").unwrap();
        let examples: Vec<&str> = comment.lines().filter(|line| line.starts_with("       - ")).collect();
        assert_eq!(examples.len(), 3);
        let all = [examples[2].trim_start(), examples[0]].join("\n");
        let moved = "- **최소 변경.** ticket 요구만 수행하고 무관한 리포맷·기능 추가 금지.\n\n```bash\npm board list\n```";
        assert!(is_v1(moved.lines().next().unwrap(), Place::Text));
        for text in [examples[2].trim_start().to_string(), examples.join("\n").trim_start().to_string(), format!("- 금액은 정수로만 다룬다.\n{all}\n- 로그에 카드 번호를 남기지 않는다."), moved.to_string()] {
            // 주석을 지웠거나 그대로 두고 그 앞이나 뒤에 적었다.
            for body in [format!("\n{text}\n"), format!("\n{text}\n<!-- TODO: 이{comment}-->\n"), format!("{seat}<!-- TODO: 이{comment}-->\n{text}\n")] {
                let carried = carry_entry_doc(&format!("{head}### {LIMITS}\n{body}{tail}"), TEMPLATES[0]).unwrap();
                assert!(carried.contains(&format!("## {LIMITS}\n\n{text}\n\n## 폴더\n")), "{text}\n{carried}");
                assert_eq!(gathered(&carried), None);
            }
        }
    }

    /// 꺼 둔 표의 줄, 폴더 그림, 따로 둔 표는 새 폴더 표로 흩어지지 않는다. 1.x 의 표에 이어 적은 줄만 간다.
    #[test]
    fn only_rows_of_the_old_folder_table_move_to_the_new_table() {
        let base = installed(V150, "python3");
        let apart = "<!--\n| `old/` | 꺼 둔 줄 |\n-->\n\n```\nsrc\n|-- api\n|-- web\n```\n\n| 서버 | 포트 | 담당 |\n|---|---|---|\n| 결제 | 80 | 가 |";
        let carried = carry_entry_doc(&format!("{base}| `src/` | 코드 |\n\n{apart}\n"), TEMPLATES[0]).unwrap();
        assert_eq!(under(&carried, FOLDERS), apart);
        assert!(carried.contains("자리는 그 안의 `README.md` |\n| `src/` | 코드 |\n\n## 1.x"), "{carried}");
        let broken = "| `old/` | 글 <!-- 여러 줄\n메모 -->";
        assert_eq!(under(&carry_entry_doc(&format!("{base}{broken}\n"), TEMPLATES[0]).unwrap(), FOLDERS), broken);
        // 고친 줄과 표 가운데에 더한 줄도 1.x 의 표에 이어져 있다.
        let edited = with(&base, "| `.claude/agents/` | researcher", "| `docs/` | 문서 |\n| `.claude/agents/` | 우리 researcher");
        let carried = carry_entry_doc(&edited, TEMPLATES[0]).unwrap();
        assert!(carried.contains("`README.md` |\n| `docs/` | 문서 |\n| `.claude/agents/` | 우리 researcher") && gathered(&carried).is_none(), "{carried}");
    }

    /// 1.x 의 절에 적은 글은 울타리, 표의 칸막이, 빈 줄까지 그대로 이어져 있다.
    #[test]
    fn added_blocks_stay_in_one_piece() {
        let base = installed(V150, "python3");
        for text in [
            "````\n```sh\n```\n````\n\n뒤의 글이다.",
            "````md\n```bash\npm board list\n```\n````\n뒤의 글이다.",
            "```sh\n``` 이 줄은 닫지 않는다\nmake\n```\n뒤의 글이다.",
            "~~~\n```\n~~~\n뒤의 글이다.",
            "```sh\nmake\n`````\n뒤의 글이다.",
            "| 단계 | 사람 |\n|---|---|\n| 리뷰 | 가 |\n\n첫 문단이다.\n\n둘째 문단이다.",
        ] {
            let carried = carry_entry_doc(&with(&base, "### 프로젝트 고유 제약", &format!("{text}\n\n### 프로젝트 고유 제약")), TEMPLATES[0]).unwrap();
            assert_eq!(under(&carried, "작업 원칙 (반드시)"), text);
        }
    }

    /// 안내의 절 이름은 1.x 의 절뿐이고 빠진 것이 없다. 사용자의 소제목과 코드 블록 안의 `## ` 는 세지 않는다.
    #[test]
    fn gathered_names_every_old_section() {
        let old = with(&installed(V150, "python3"), "### 프로젝트 고유 제약", "### 우리 규칙\n\n```sh\n## 배포\n### 1.x 의 절: 가짜\nmake\n```\n\n### 프로젝트 고유 제약");
        let carried = carry_entry_doc(&format!("{}\n막히면 묻는다.\n", with(&old, "## 작업이 끝나면\n", "## 작업이 끝나면\n\n로그를 본다.\n")), TEMPLATES[0]).unwrap();
        assert_eq!(gathered(&carried).unwrap().1, ["작업이 끝나면", "작업 원칙 (반드시)", FOLDERS], "{carried}");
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
