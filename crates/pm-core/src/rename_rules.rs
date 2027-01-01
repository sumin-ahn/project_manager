//! 이름과 번호 바꾸기의 규칙. 글과 JSON 속의 번호, 머리말의 지난 이름, `reid` 의 짝, 모듈 문서의 링크를 고친다.
//!
//! 글은 한 번에 지나가며 고치고, 고친 글을 다시 보지 않는다. 그래서 두 번호를 맞바꿔도 섞이지 않는다. 바뀌지 않는 곳은 줄 끝까지 바이트
//! 그대로다.

use crate::worktree_records::TITLE_KEY;
use crate::cluster_rules::CLUSTER_ID_PREFIX;
use crate::prefix_rules::IdMap;
use crate::session_rules::{asker_name, module_name_ok, parse_session_name, previous_name, SessionRole, REBASED_KEY};
use crate::ticket_rules::{fold_key, is_valid_ticket_id, ticket_id_number, ticket_prefix, STATUS_DIRS};
use pm_pycompat::pyjson::JValue;
use pm_pycompat::pyyaml::{safe_load, Value};
use std::collections::{HashMap, HashSet};

/// 머리말의 지난 이름 칸.
pub const FORMERLY: &str = "formerly";
const TICKET_HEAD: &str = "T-";
const MARKDOWN: &str = ".md";
/// 번호를 그대로 두는 머리말 칸. 지난 이름, 경로와 브랜치, 세션 이름이 든다.
const KEPT_FRONT: [&str; 9] = [FORMERLY, "touches", "branch", "base_branch", "spike", "covers", "test", "claimed_by", "created_by"];
/// 번호를 그대로 두는 JSON 칸. `loose` 는 나중에 git 의 것과 견주는 커밋 제목이고, `rebased` 는 코드의 경로, `tests` 는 돌린 명령이다.
const KEPT_JSON: [&str; 14] =
    [FORMERLY, TITLE_KEY, "covers", "editing", "files", "commits", "home_editing", "git", "name", "task", "session", "loose", REBASED_KEY, "tests"];
/// 엔진이 라운드에 적는 줄의 처음.
const ENGINE_LINE: &str = "<!-- pm ";
/// 바로 뒤의 번호가 그 티켓의 폴더나 파일인 마디(상태 폴더 여섯과 함께).
const TICKET_FOLDERS: [&str; 3] = ["rounds", "clusters", "tickets"];
/// 티켓의 임시 폴더가 있는 자리. 다른 `tmp/` 는 티켓의 것이 아니다.
const TICKET_TMP: [&str; 2] = [".local/tmp", r".local\tmp"];
const SAMPLES: usize = 3;

/// 고친 곳의 수, 다른 이름의 일부라 둔 곳의 수와 앞의 셋.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Places {
    pub changed: usize,
    pub kept: usize,
    pub samples: Vec<String>,
}

/// 바꿀 번호.
pub struct Words {
    /// 티켓 번호와 티켓 하나짜리 묶음(`C-<번호>`).
    ids: HashMap<String, String>,
    /// 옛 번호마다의 티켓 파일 이름(확장자를 뺀 옛 이름, 새 이름).
    files: HashMap<String, Vec<(String, String)>>,
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

impl Words {
    /// `files` 는 (옛 번호, 확장자를 뺀 티켓 파일의 이름).
    pub fn new(ids: &IdMap, files: &[(String, String)]) -> Words {
        let clusters = ids.iter().map(|(old, new)| (format!("{CLUSTER_ID_PREFIX}{old}"), format!("{CLUSTER_ID_PREFIX}{new}")));
        let mut words = Words { ids: ids.iter().cloned().chain(clusters).collect(), files: HashMap::new() };
        for (old, stem) in files {
            if let Some((new, tail)) = words.ids.get(old).zip(stem.strip_prefix(old.as_str())) {
                let renamed = format!("{new}{tail}");
                words.files.entry(old.clone()).or_default().push((stem.clone(), renamed));
            }
        }
        words
    }

    /// 번호는 그대로이고 파일 이름만 바뀐 티켓들. (번호, 확장자를 뺀 옛 이름, 새 이름)이다.
    pub fn stems(files: &[(String, String, String)]) -> Words {
        let mut words = Words { ids: HashMap::new(), files: HashMap::new() };
        for (id, old, new) in files {
            words.files.entry(id.clone()).or_default().push((old.clone(), new.clone()));
        }
        words
    }

    pub fn id(&self, old: &str) -> Option<&str> {
        self.ids.get(old).map(String::as_str)
    }

    /// 한 덩이 글. 명령 줄, 편지의 글, 할 일.
    pub fn line(&self, text: &str, places: &mut Places) -> String {
        let bytes = text.as_bytes();
        let mut out = String::with_capacity(text.len());
        let (mut copied, mut at) = (0, 0);
        while at < bytes.len() {
            if !is_word(bytes[at]) {
                at += 1;
                continue;
            }
            let start = at;
            while at < bytes.len() && is_word(bytes[at]) {
                at += 1;
            }
            let word = &text[start..at];
            if !word.contains(TICKET_HEAD) {
                continue;
            }
            let found = self.id(word).map(|new| (at, new)).or_else(|| self.file_at(word, &text[start..]).map(|(length, new)| (start + length, new)));
            match found {
                Some((end, new)) if names_a_ticket(text, start) => {
                    out.push_str(&text[copied..start]);
                    out.push_str(new);
                    (copied, at) = (end, end);
                    places.changed += 1;
                }
                Some(_) => keep(text, start, at, places),
                None if self.holds_an_id(word) => keep(text, start, at, places),
                None => {}
            }
        }
        out.push_str(&text[copied..]);
        out
    }

    /// `rest` 의 처음이 바뀌는 티켓의 파일 이름(`T-0012-쿠폰-칸.md`)이면 확장자 앞까지의 길이와 새 이름.
    fn file_at(&self, word: &str, rest: &str) -> Option<(usize, &str)> {
        word.match_indices('-').find_map(|(dash, _)| {
            self.files.get(&word[..dash])?.iter().find_map(|(stem, new)| {
                let tail = rest.strip_prefix(stem.as_str())?.strip_prefix(MARKDOWN)?;
                (!tail.bytes().next().is_some_and(is_word)).then_some((stem.len(), new.as_str()))
            })
        })
    }

    /// 낱말의 한 부분이 바뀌는 번호인가(`T-0012-full`, `gate-T-0012`). `T-0012` 는 `T-00120` 이나 `XT-0012` 의 부분이 아니다.
    fn holds_an_id(&self, word: &str) -> bool {
        let bytes = word.as_bytes();
        word.match_indices(TICKET_HEAD).filter(|(start, _)| *start == 0 || !bytes[start - 1].is_ascii_alphanumeric()).any(|(start, head)| {
            (start + head.len()..=word.len())
                .filter(|end| bytes.get(*end).is_none_or(|next| !next.is_ascii_alphanumeric()))
                .any(|end| self.ids.contains_key(&word[start..end]))
        })
    }

    /// 머리말이 있는 문서.
    pub fn document(&self, text: &str, places: &mut Places) -> String {
        let mut out = String::with_capacity(text.len());
        let mut front = false;
        let mut kept = false;
        // 바뀌는 줄들을 한 덩이로 고친다. 줄마다 나누지 않아도 규칙이 같다.
        let (mut from, mut at) = (0, 0);
        for (number, line) in text.split_inclusive('\n').enumerate() {
            let bare = line.trim_end_matches(['\n', '\r']);
            if number == 0 && bare == "---" {
                front = true;
            } else if front && bare == "---" {
                (front, kept) = (false, false);
            } else if let Some(key) = front.then(|| front_key(bare)).flatten() {
                kept = KEPT_FRONT.contains(&key);
            }
            if kept || bare.trim_start().starts_with(ENGINE_LINE) {
                out.push_str(&self.line(&text[from..at], places));
                out.push_str(line);
                from = at + line.len();
            }
            at += line.len();
        }
        out.push_str(&self.line(&text[from..], places));
        out
    }

    /// JSON 의 글 값 모두. 바뀐 것이 있으면 참. 키는 바꾸지 않는다.
    pub fn json(&self, value: &mut JValue) -> bool {
        match value {
            JValue::Str(text) => {
                let mut places = Places::default();
                let new = self.line(text, &mut places);
                let changed = places.changed > 0;
                if changed {
                    *text = new;
                }
                changed
            }
            JValue::Arr(items) => items.iter_mut().fold(false, |changed, item| self.json(item) | changed),
            JValue::Obj(pairs) => {
                pairs.iter_mut().filter(|(key, _)| !KEPT_JSON.contains(&key.as_str())).fold(false, |changed, (_, item)| self.json(item) | changed)
            }
            _ => false,
        }
    }
}

/// 글이 가리키는 티켓마다의 (자리, 지금 번호). `known` 은 지금 번호와 지난 번호마다의 지금 번호다. 티켓 파일의 이름도 그 티켓을 가리킨다.
pub fn named_tickets(text: &str, known: &HashMap<String, String>) -> Vec<(usize, String)> {
    let bytes = text.as_bytes();
    let (mut found, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        let start = at;
        while at < bytes.len() && is_word(bytes[at]) {
            at += 1;
        }
        let word = &text[start..at];
        if word.contains(TICKET_HEAD) && names_a_ticket(text, start) {
            let bare = word.strip_prefix(CLUSTER_ID_PREFIX).unwrap_or(word);
            let in_file_name = || {
                let name = text[start..].split(|character: char| character.is_whitespace() || "()[]|`'\"<>,".contains(character)).next().unwrap_or_default();
                let named = name.contains(MARKDOWN).then(|| word.match_indices('-').find_map(|(dash, _)| known.get(&word[..dash])));
                named.flatten()
            };
            found.extend(known.get(bare).or_else(in_file_name).map(|now| (start, now.clone())));
        }
        at = at.max(start + 1);
        while !text.is_char_boundary(at) {
            at += 1;
        }
    }
    found
}

/// 이 자리의 번호가 티켓을 가리키는가. 바로 앞이 `/` 이면 앞 마디로 가른다. 다른 폴더의 경로와 브랜치는 그 이름의 것이다.
fn names_a_ticket(text: &str, start: usize) -> bool {
    let Some(before) = text[..start].strip_suffix('/') else { return true };
    let from = before.bytes().rposition(|byte| !(is_word(byte) || byte == b'.')).map_or(0, |at| at + 1);
    let part = &before[from..];
    part.is_empty() || TICKET_TMP.iter().any(|folder| before.ends_with(folder)) || TICKET_FOLDERS.contains(&part) || STATUS_DIRS.contains(&part) || part.starts_with(|first: char| first.is_ascii_uppercase())
}

fn keep(text: &str, start: usize, end: usize, places: &mut Places) {
    places.kept += 1;
    let from = text[..start].bytes().rposition(|byte| !(is_word(byte) || byte == b'.' || byte == b'/')).map_or(0, |at| at + 1);
    let sample = &text[from..end];
    if places.samples.len() < SAMPLES && !places.samples.iter().any(|known| known == sample) {
        places.samples.push(sample.to_string());
    }
}

// ── 머리말 ──────────────────────────────────────────────────────────────────

/// 머리말의 맨 앞 칸 이름. 이어지는 줄과 목록의 항목은 None.
fn front_key(line: &str) -> Option<&str> {
    let (key, rest) = line.split_once(':')?;
    let plain = !key.is_empty() && !key.starts_with('-') && key.bytes().all(is_word);
    (plain && (rest.is_empty() || rest.starts_with([' ', '\t', '\r', '\n']))).then_some(key)
}

/// 머리말 줄들의 (처음, 끝) 바이트. `---` 줄은 뺀다. 머리말이 없으면 None.
fn front_lines(text: &str) -> Option<Vec<(usize, usize)>> {
    let mut lines = text.split_inclusive('\n');
    let first = lines.next().filter(|line| line.trim_end_matches(['\n', '\r']) == "---")?;
    let mut at = first.len();
    let mut found = Vec::new();
    for line in lines {
        if line.trim_end_matches(['\n', '\r']) == "---" {
            return Some(found);
        }
        found.push((at, at + line.len()));
        at += line.len();
    }
    None
}

/// 그 칸의 (처음, 끝) 바이트. 이어지는 줄까지다.
pub(crate) fn front_block(text: &str, key: &str) -> Option<(usize, usize)> {
    let lines = front_lines(text)?;
    let from = lines.iter().position(|(start, end)| front_key(&text[*start..*end]) == Some(key))?;
    let to = lines[from + 1..].iter().position(|(start, end)| front_key(&text[*start..*end]).is_some()).map_or(lines.len(), |next| from + 1 + next);
    Some((lines[from].0, lines[to - 1].1))
}

/// 머리말의 `formerly`. 없으면 빈 목록, 글의 목록이 아니면 까닭.
pub fn former_names(front: &Value) -> Result<Vec<String>, String> {
    let bad = || format!("{FORMERLY} 는 지난 이름의 목록이다. 엔진이 적는 칸이다. 고친 것이 있으면 되돌린다");
    match front.get(FORMERLY) {
        None => Ok(Vec::new()),
        Some(Value::Seq(names)) => names.iter().map(|name| name.as_str().map(str::to_string).ok_or_else(bad)).collect(),
        Some(_) => Err(bad()),
    }
}

/// 지난 이름을 하나 더한 목록. 지금 이름은 뺀다. 겹치지 않고 새것이 뒤다.
pub fn with_former(names: &[String], old: &str, now: &str) -> Vec<String> {
    names.iter().map(String::as_str).filter(|name| *name != old).chain([old]).filter(|name| *name != now).map(str::to_string).collect()
}

/// YAML 목록 안의 글 하나. 글로 읽히지 않는 이름(`2026`, `true`)은 따옴표로 싼다.
pub(crate) fn yaml_text(name: &str) -> String {
    match safe_load(name) {
        Ok(Value::Str(read)) if read == name => name.to_string(),
        _ => format!("'{name}'"),
    }
}

/// 머리말의 칸 하나를 그 글(YAML)로 바꾼다. None 이면 뺀다. 여러 줄 목록도 한 칸이다. 없던 칸은 `after` 가운데 먼저 있는 칸 뒤에, 그것도 없으면 머리말의
/// 끝에 넣는다. 머리말이 없으면 그대로다.
pub fn set_front(text: &str, key: &str, value: Option<&str>, after: &[&str]) -> String {
    let Some(lines) = front_lines(text) else { return text.to_string() };
    // 문서의 많은 쪽 줄 끝을 쓴다.
    let end_of_line = if text.matches("\r\n").count() * 2 > text.matches('\n').count() { "\r\n" } else { "\n" };
    let line = value.map_or(String::new(), |value| format!("{key}: {value}{end_of_line}"));
    let (from, to) = front_block(text, key).unwrap_or_else(|| {
        let end = after.iter().find_map(|known| front_block(text, known)).map(|(_, end)| end);
        let end = end.or(lines.last().map(|(_, end)| *end)).unwrap_or_else(|| text.find('\n').map_or(text.len(), |at| at + 1));
        (end, end)
    });
    format!("{}{line}{}", &text[..from], &text[to..])
}

/// 머리말의 `formerly` 칸을 그 목록으로 바꾼다. 비면 지우고, 없으면 `id` 칸(없으면 `type` 칸) 뒤에 넣는다.
pub fn set_former(text: &str, names: &[String]) -> String {
    let list = format!("[{}]", names.iter().map(|name| yaml_text(name)).collect::<Vec<_>>().join(", "));
    set_front(text, FORMERLY, (!names.is_empty()).then_some(&list), &["id", "type"])
}

/// 잡은 사람과 만든 사람(`<사용자>/<task>`)의 task 부분을 고친다. 다른 사용자의 것은 둔다. `created_by` 는 `/` 가 없으면 사용자의 이름이라 이
/// PC 의 사용자를 모를 때만 고친다. 고칠 것이 없으면 None.
pub fn moved_claims(text: &str, old: &str, new: &str, user: Option<&str>) -> Option<String> {
    let mut out = text.to_string();
    for key in ["claimed_by", "created_by"] {
        let Some((start, end)) = front_block(&out, key) else { continue };
        let line = &out[start..end];
        let Some((head, value)) = line.split_once(':') else { continue };
        let tail = &value[value.trim_end().len()..];
        let owner = value.trim().trim_matches(['\'', '"']);
        let moved = match owner.rsplit_once('/') {
            Some((by, task)) => (task == old && user.is_none_or(|user| user == by)).then(|| format!("{by}/{new}")),
            None => (owner == old && (key == "claimed_by" || user.is_none())).then(|| new.to_string()),
        };
        if let Some(moved) = moved {
            let line = format!("{head}: {}{tail}", yaml_text(&moved));
            out.replace_range(start..end, &line);
        }
    }
    (out != text).then_some(out)
}

// ── `reid` 의 짝 ────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairProblem {
    /// 꼴이 틀렸다.
    Form(String),
    /// 그 번호의 티켓이 없다.
    Missing(String),
}

const PAIR_SHAPE: &str = "지금 번호=새 번호 로 적는다. 예: pm board reid T-0012=T-0112";
const RANGE: &str = "..";

/// 번호 하나를 (접두, 번호, 자릿수)로.
fn read_id(text: &str) -> Result<(Option<String>, u64, usize), PairProblem> {
    let number = is_valid_ticket_id(text).then(|| ticket_id_number(text).ok().flatten()).flatten();
    let number = number.ok_or_else(|| PairProblem::Form(format!("{text} 는 티켓 번호가 아니다. {PAIR_SHAPE}")))?;
    let digits = text.rsplit_once('-').map_or(0, |(_, digits)| digits.len());
    Ok((ticket_prefix(text), number, digits))
}

fn write_id(prefix: Option<&str>, number: u64, digits: usize) -> String {
    match prefix {
        Some(prefix) => format!("T-{prefix}-{number:0digits$}"),
        None => format!("T-{number:0digits$}"),
    }
}

/// `reid` 의 인자를 (옛 번호, 새 번호)로. 범위는 `existing` 에 있는 번호만 고르고, 하나도 없으면 지난 번호 `former` 에서 고른다(이미 바꾼 것을
/// 다시 부른 경우다). 홑짝의 옛 번호는 어느 쪽에 있어도 된다.
pub fn parse_pairs(args: &[String], existing: &[String], former: &[String]) -> Result<IdMap, PairProblem> {
    let form = |text: String| Err(PairProblem::Form(text));
    let mut pairs = IdMap::new();
    for arg in args {
        let Some((old, new)) = arg.split_once('=') else { return form(format!("새 번호가 없다. {PAIR_SHAPE}")) };
        let (new_prefix, new_number, digits) = read_id(new)?;
        let Some((first, last)) = old.split_once(RANGE) else {
            read_id(old)?;
            if ![existing, former].iter().any(|ids| ids.iter().any(|id| id == old)) {
                return Err(PairProblem::Missing(old.to_string()));
            }
            pairs.push((old.to_string(), new.to_string()));
            continue;
        };
        let ((prefix, from, _), (last_prefix, to, _)) = (read_id(first)?, read_id(last)?);
        if prefix != last_prefix || from >= to {
            return form(format!("{old} 는 범위가 아니다. 같은 프리픽스의 작은 번호에서 큰 번호로 적는다. 예: T-0012..T-0014=T-0112"));
        }
        let inside = |ids: &[String]| -> Vec<(u64, String)> {
            let read = ids.iter().filter_map(|id| Some((read_id(id).ok()?, id.clone())));
            let mut found: Vec<(u64, String)> = read.filter(|((other, number, _), _)| *other == prefix && (from..=to).contains(number)).map(|((_, number, _), id)| (number, id)).collect();
            found.sort();
            found
        };
        let found = Some(inside(existing)).filter(|found| !found.is_empty()).unwrap_or_else(|| inside(former));
        if found.is_empty() {
            return Err(PairProblem::Missing(old.to_string()));
        }
        for (number, id) in found {
            let Some(moved) = new_number.checked_add(number - from) else { return form(format!("{arg} 의 새 번호가 너무 크다")) };
            pairs.push((id, write_id(new_prefix.as_deref(), moved, digits)));
        }
    }
    let (mut olds, mut news) = (HashSet::new(), HashSet::new());
    for (old, new) in &pairs {
        if old == new {
            return form(format!("{old} 의 새 번호가 지금 번호와 같다"));
        }
        if !olds.insert(old.clone()) {
            return form(format!("{old} 를 두 번 적었다"));
        }
        let (prefix, number, _) = read_id(new)?;
        if !news.insert((fold_key(prefix.as_deref()), number)) {
            return form(format!("새 번호 {new} 를 두 번 적었다"));
        }
    }
    Ok(pairs)
}

// ── 세션과 모듈 ─────────────────────────────────────────────────────────────

/// `pm session rename` 이 바꾸는 것.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameChange {
    /// 모듈 문서와 그 모듈의 모든 세션.
    Module { old: String, new: String },
    /// 세션 하나의 `#` 뒤.
    Mark { old: String, new: String },
}

/// 두 세션 이름이 무엇을 바꾸는가. `Err` 는 까닭과 옳은 명령이다.
pub fn name_change(old: &str, new: &str) -> Result<NameChange, String> {
    let (from, to) = (parse_session_name(old)?, parse_session_name(new)?);
    if old == new {
        return Err(format!("{old} 은 지금 이름과 같다"));
    }
    if !from.role.is_pm() && old.split('#').next() == new.split('#').next() {
        return Ok(NameChange::Mark { old: old.to_string(), new: new.to_string() });
    }
    let developer = |module: &str| format!("{}-{module}", SessionRole::Developer.as_str());
    match (from.module, to.module) {
        (Some(one), Some(two)) if one == two => Err("난이도는 이름으로 바꾸지 않는다. `pm board edit <티켓> --tier hard` 로 정하면 맡길 때 이름이 따라온다".to_string()),
        (Some(one), Some(two)) if from.hard || to.hard || from.fork.is_some() || to.fork.is_some() => {
            Err(format!("모듈 이름은 그 모듈의 세션 모두에 함께 바뀐다: `pm session rename {} {}`", developer(&one), developer(&two)))
        }
        (Some(one), Some(two)) => Ok(NameChange::Module { old: one, new: two }),
        _ => Err("역할은 바꾸지 않는다. Developer 의 모듈 이름이나 `#` 뒤만 바꾼다".to_string()),
    }
}

/// `old` 모듈의 세션이면 `new` 모듈의 이름. `-hard` 와 `#` 뒤는 그대로다. 앞 대화의 이름은 묻는 세션을 따른다.
pub fn moved_session(name: &str, old: &str, new: &str) -> Option<String> {
    if let Some(asker) = asker_name(name) {
        return moved_session(asker, old, new).map(|name| previous_name(&name));
    }
    let parsed = parse_session_name(name).ok().filter(|parsed| parsed.module.as_deref() == Some(old))?;
    let head = format!("{}-", SessionRole::Developer.as_str());
    let tail = name.strip_prefix(&head)?.strip_prefix(old)?;
    debug_assert!(module_name_ok(new) && parsed.role == SessionRole::Developer);
    Some(format!("{head}{new}{tail}"))
}

/// 모듈 문서의 링크와 경로를 고친다. `path` 는 `domain/` 부터의 옛 경로, `beside` 는 그 문서와 같은 폴더의 글인가이다.
pub fn module_links(text: &str, path: &str, new: &str, beside: bool) -> (String, usize) {
    let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
    let old = file.strip_suffix(MARKDOWN).unwrap_or(file);
    let not_part = |next: Option<u8>| !next.is_some_and(|byte| is_word(byte) || byte == b'.');
    let (mut out, mut copied, mut at, mut count) = (String::with_capacity(text.len()), 0, 0, 0);
    let bytes = text.as_bytes();
    while at < bytes.len() {
        let rest = &bytes[at..];
        let after = |head: &[u8]| rest.strip_prefix(head).filter(|_| !old.is_empty()).and_then(|rest| rest.strip_prefix(old.as_bytes()));
        // (이름 앞까지의 길이). 이름 뒤는 링크를 끝내거나 이어 주는 글자여야 한다.
        let found = if after(b"[[").is_some_and(|rest| rest.first().is_some_and(|byte| b"]|#".contains(byte))) {
            Some(2)
        } else if rest.starts_with(path.as_bytes()) && not_part(rest.get(path.len()).copied()) && (at == 0 || !is_word(bytes[at - 1])) {
            Some(folder.len() + 1)
        } else {
            [&b"]("[..], b"](./"].into_iter().filter(|_| beside).find_map(|head| {
                let end = after(head)?.strip_prefix(MARKDOWN.as_bytes())?.first()?;
                b")# ".contains(end).then_some(head.len())
            })
        };
        match found {
            Some(length) => {
                out.push_str(&text[copied..at + length]);
                out.push_str(new);
                at += length + old.len();
                copied = at;
                count += 1;
            }
            None => at += 1,
        }
    }
    out.push_str(&text[copied..]);
    (out, count)
}

/// 머리말의 `needs` 칸 안에서 모듈 이름을 고친다. 고칠 것이 없으면 None.
pub fn moved_needs(text: &str, old: &str, new: &str) -> Option<String> {
    let (start, end) = front_block(text, "needs")?;
    let block = &text[start..end];
    let (mut out, mut at) = (text[..start].to_string(), 0);
    let colon = block.find(':')? + 1;
    out.push_str(&block[..colon]);
    let mut changed = false;
    let rest = &block[colon..];
    while at < rest.len() {
        let length = rest.as_bytes()[at..].iter().take_while(|byte| is_word(**byte)).count();
        let word = &rest[at..at + length];
        if word == old {
            let quoted = rest[..at].ends_with(['\'', '"']);
            out.push_str(&if quoted { new.to_string() } else { yaml_text(new) });
            changed = true;
        } else {
            out.push_str(word);
        }
        at += length;
        let plain = rest.as_bytes()[at..].iter().take_while(|byte| !is_word(**byte)).count();
        out.push_str(&rest[at..at + plain]);
        at += plain;
    }
    out.push_str(&text[end..]);
    changed.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_pycompat::pyjson::{dumps, loads, JsonLayout};

    fn map(pairs: &[(&str, &str)]) -> IdMap {
        pairs.iter().map(|(old, new)| (old.to_string(), new.to_string())).collect()
    }

    fn texts(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// 앞은 원래 글, 뒤는 고친 글. 같으면 두는 글이다.
    #[test]
    fn a_line_changes_only_whole_ids() {
        let files = [("T-0012".to_string(), "T-0012-쿠폰-칸".to_string()), ("T-0013".to_string(), "T-0013-refund-2".to_string())];
        let words = Words::new(&map(&[("T-0012", "T-0013"), ("T-0013", "T-0012"), ("T-pay-007", "T-0700"), ("T-12", "T-0900")]), &files);
        let rows = [
            // 맞바꿈. 고친 글을 다시 고치지 않는다.
            ("T-0012, T-0013", "T-0013, T-0012", 2, 0),
            ("[[T-0012]]를 T-0012에서 (T-0012) `pm board show T-0012`", "[[T-0013]]를 T-0013에서 (T-0013) `pm board show T-0013`", 4, 0),
            ("C-T-0012 C-T-pay-007", "C-T-0013 C-T-0700", 2, 0),
            // 더 긴 번호와 다른 글자의 일부.
            ("T-120 XT-12 xT-0012 T-0012abc T-00120 T-012", "T-120 XT-12 xT-0012 T-0012abc T-00120 T-012", 0, 0),
            ("T-0012-full gate-T-0012 T-0012_old T-pay-007-x", "T-0012-full gate-T-0012 T-0012_old T-pay-007-x", 0, 4),
            // 파일 이름.
            ("open/T-0012-쿠폰-칸.md T-0013-refund-2.md", "open/T-0013-쿠폰-칸.md T-0012-refund-2.md", 2, 0),
            ("T-0012-쿠폰-칸.mdx T-0012-다른.md", "T-0012-쿠폰-칸.mdx T-0012-다른.md", 0, 2),
            // 앞 마디.
            ("rounds/T-0012/01.md T-0013/T-0012 ADR-0001/T-0012 /T-0012 설계/T-0012", "rounds/T-0013/01.md T-0012/T-0013 ADR-0001/T-0013 /T-0013 설계/T-0013", 6, 0),
            ("dev/T-0012 origin/task/T-0012 ../T-0012", "dev/T-0012 origin/task/T-0012 ../T-0012", 0, 3),
        ];
        for (text, want, changed, kept) in rows {
            let mut places = Places::default();
            assert_eq!(words.line(text, &mut places), want);
            assert_eq!((places.changed, places.kept), (changed, kept), "{text}");
        }
        let mut places = Places::default();
        words.line("wip/T-0012-full wip/T-0012-full a/T-0012 b/T-0012 c/T-0012", &mut places);
        assert_eq!((places.kept, places.samples), (5, texts(&["wip/T-0012-full", "a/T-0012", "b/T-0012"])));
    }

    #[test]
    fn a_document_keeps_paths_records_and_line_ends() {
        let words = Words::new(&map(&[("T-0012", "T-0112")]), &[]);
        let text = "---\r\nid: T-0012\r\nformerly: [T-0012]\r\ntouches:\r\n- src/T-0012\r\n- T-0012\r\ndepends_on:\n- T-0012\r\nclaimed_by: T-0012\r\n---\r\n# T-0012\n```\r\ntouches: T-0012\r\n```\r\n<!-- pm {\"a\": \"T-0012\"} -->\r\n끝 T-0012";
        let want = "---\r\nid: T-0112\r\nformerly: [T-0012]\r\ntouches:\r\n- src/T-0012\r\n- T-0012\r\ndepends_on:\n- T-0112\r\nclaimed_by: T-0012\r\n---\r\n# T-0112\n```\r\ntouches: T-0112\r\n```\r\n<!-- pm {\"a\": \"T-0012\"} -->\r\n끝 T-0112";
        let mut places = Places::default();
        assert_eq!(words.document(text, &mut places), want);
        assert_eq!(places.changed, 5);
        // 머리말이 없는 글의 `touches:` 는 보통 글이다.
        assert_eq!(words.document("touches: T-0012\n", &mut places), "touches: T-0112\n");

        let mut value = loads(r#"{"ticket": "T-0012", "T-0012": 1, "round": "T-0012/01-qa.md", "covers": ["T-0012"], "files": {"a": "T-0012"}, "deep": [{"text": "T-0012 를"}], "git": {"branch": "T-0012"}, "n": 3}"#).unwrap();
        assert!(words.json(&mut value));
        assert_eq!(
            dumps(&value, JsonLayout::OneLine),
            r#"{"ticket": "T-0112", "T-0012": 1, "round": "T-0112/01-qa.md", "covers": ["T-0012"], "files": {"a": "T-0012"}, "deep": [{"text": "T-0112 를"}], "git": {"branch": "T-0012"}, "n": 3}"#
        );
        assert!(!words.json(&mut loads(r#"{"covers": ["T-0012"], "x": "T-0120"}"#).unwrap()));
        assert!(!words.json(&mut loads(r#"{"solving": {"rebased": ["T-0012.md"], "loose": ["t@t 1 T-0012 의 칸"]}, "tests": [["t T-0012", 0]]}"#).unwrap()));
        assert_eq!(words.line("/h/.project_manager/.local/tmp/T-0012/a /tmp/T-0012/a", &mut places), "/h/.project_manager/.local/tmp/T-0112/a /tmp/T-0012/a");
        assert_eq!(words.line(r"D:\h\.project_manager/.local\tmp/T-0012/a D:\tmp/T-0012/a", &mut places), r"D:\h\.project_manager/.local\tmp/T-0112/a D:\tmp/T-0012/a");
    }

    #[test]
    fn former_names_are_kept_in_the_front_matter() {
        let front = |text: &str| safe_load(text).unwrap();
        assert_eq!(former_names(&front("id: a\n")).unwrap(), Vec::<String>::new());
        assert_eq!(former_names(&front("formerly: [T-0001, T-a-002]\n")).unwrap(), ["T-0001", "T-a-002"]);
        for bad in ["formerly: T-0001", "formerly: [1]", "formerly:"] {
            assert!(former_names(&front(bad)).is_err(), "{bad}");
        }
        assert_eq!(with_former(&texts(&["a", "b"]), "c", "d"), ["a", "b", "c"]);
        assert_eq!(with_former(&texts(&["a", "b"]), "c", "a"), ["b", "c"], "자기 지난 이름으로 되돌아간다");
        assert_eq!(with_former(&texts(&["a"]), "a", "b"), ["a"]);

        let rows = [
            ("---\nid: a\ntitle: t\n---\nid: b\n", "---\nid: a\nformerly: [x, '7']\ntitle: t\n---\nid: b\n"),
            ("---\r\ntype: module\r\nrepo: r\r\n---\r\n", "---\r\ntype: module\r\nformerly: [x, '7']\r\nrepo: r\r\n---\r\n"),
            ("---\nid: a\nformerly:\n- old\n- older\ntitle: t\n---\n", "---\nid: a\nformerly: [x, '7']\ntitle: t\n---\n"),
            ("머리말 없음\n", "머리말 없음\n"),
        ];
        for (text, want) in rows {
            assert_eq!(set_former(text, &texts(&["x", "7"])), want);
        }
        assert_eq!(set_former("---\nid: a\nformerly: [x]\n---\n", &[]), "---\nid: a\n---\n");
    }

    #[test]
    fn only_this_users_claims_move() {
        let doc = |claimed: &str, created: &str| format!("---\r\nid: T-1\r\ncreated_by: {created}\r\nclaimed_by: {claimed}\r\n---\r\nclaimed_by: main\r\n");
        let me = Some("a@b.c");
        assert_eq!(moved_claims(&doc("a@b.c/main", "'a@b.c/main'"), "main", "coupon", me), Some(doc("a@b.c/coupon", "a@b.c/coupon")));
        assert_eq!(moved_claims(&doc("main", "main"), "main", "coupon", me), Some(doc("coupon", "main")), "`/` 없는 created_by 는 사용자다");
        assert_eq!(moved_claims(&doc("main", "main"), "main", "7", None), Some(doc("'7'", "'7'")));
        for other in ["bob/main", "a@b.c/main2", "null", "a@b.c"] {
            assert_eq!(moved_claims(&doc(other, "bob/main"), "main", "coupon", me), None, "{other}");
        }
    }

    #[test]
    fn pairs_are_read_and_refused() {
        let (here, former) = (texts(&["T-0012", "T-0014", "T-pay-003", "T-0100"]), texts(&["T-0050", "T-0051", "T-0013"]));
        let read = |args: &[&str]| parse_pairs(&texts(args), &here, &former);
        assert_eq!(read(&["T-0012=T-0014", "T-0014=T-0012"]).unwrap(), map(&[("T-0012", "T-0014"), ("T-0014", "T-0012")]));
        // 범위는 있는 번호만 간격을 지켜 옮기고, 자릿수는 적은 글자의 것이다. 지난 번호는 지금 번호가 없을 때만 본다.
        assert_eq!(read(&["T-0012..T-0014=T-mall-2"]).unwrap(), map(&[("T-0012", "T-mall-2"), ("T-0014", "T-mall-4")]));
        assert_eq!(read(&["T-0050..T-0059=T-0200"]).unwrap(), map(&[("T-0050", "T-0200"), ("T-0051", "T-0201")]));
        assert_eq!(read(&["T-0050=T-00012"]).unwrap(), map(&[("T-0050", "T-00012")]));
        for (args, why) in [
            (&["T-0012"][..], "새 번호가 없다"),
            (&["T-0012", "T-0112"], "새 번호가 없다"),
            (&["T-0012=x"], "x 는 티켓 번호가 아니다"),
            (&["T-0014..T-0012=T-0112"], "범위가 아니다"),
            (&["T-0012..T-pay-003=T-0112"], "범위가 아니다"),
            (&["T-0012=T-0012"], "지금 번호와 같다"),
            (&["T-0012=T-0112", "T-0012=T-0113"], "두 번 적었다"),
            (&["T-0012=T-0112", "T-0014=T-112"], "두 번 적었다"),
            (&["T-0012..T-0014=T-18446744073709551615"], "너무 크다"),
        ] {
            let Err(PairProblem::Form(text)) = read(args) else { panic!("{args:?}: {:?}", read(args)) };
            assert!(text.contains(why), "{text}");
        }
        assert_eq!(read(&["T-0999=T-0001"]), Err(PairProblem::Missing("T-0999".into())));
        assert_eq!(read(&["T-0900..T-0999=T-0001"]), Err(PairProblem::Missing("T-0900..T-0999".into())));
    }

    #[test]
    fn session_and_module_names() {
        let module = |old: &str, new: &str| Ok(NameChange::Module { old: old.into(), new: new.into() });
        assert_eq!(name_change("developer-order", "developer-sales"), module("order", "sales"));
        for (old, new) in [("developer-order", "developer-order#refund"), ("developer-order-hard#2", "developer-order-hard"), ("qa#2", "qa#web")] {
            assert_eq!(name_change(old, new), Ok(NameChange::Mark { old: old.into(), new: new.into() }));
        }
        for (old, new, why) in [
            ("developer-order-hard", "developer-sales-hard", "`pm session rename developer-order developer-sales`"),
            ("developer-order#2", "developer-sales#2", "`pm session rename developer-order developer-sales`"),
            ("developer-order", "developer-order-hard", "난이도"),
            ("qa", "architect", "역할"),
            ("developer", "developer-order", "역할"),
            ("pm", "pm#2", "역할"),
            ("qa", "qa", "같다"),
            ("Order", "qa", "읽을 수 없다"),
        ] {
            assert!(name_change(old, new).unwrap_err().contains(why), "{old} {new}");
        }
        assert_eq!(moved_session("developer-order-hard#2", "order", "sales").as_deref(), Some("developer-sales-hard#2"));
        assert_eq!(moved_session("prev:developer-order", "order", "sales").as_deref(), Some("prev:developer-sales"));
        for other in ["developer-order2", "developer-order-x", "developer", "qa", "prev:developer"] {
            assert_eq!(moved_session(other, "order", "sales"), None, "{other}");
        }
    }

    #[test]
    fn links_to_a_module_document() {
        let text = "[[order]] [[order|주문]] [[order#절]] [[order-x]] order [a](order.md) [b](./order.md#x) [c](x/order.md) `.project_manager/wiki/domain/shop/order.md` domain/web/order.md domain/shop/order.mdx";
        let (beside, count) = module_links(text, "domain/shop/order.md", "sales", true);
        assert_eq!(beside, "[[sales]] [[sales|주문]] [[sales#절]] [[order-x]] order [a](sales.md) [b](./sales.md#x) [c](x/order.md) `.project_manager/wiki/domain/shop/sales.md` domain/web/order.md domain/shop/order.mdx");
        assert_eq!(count, 6);
        assert_eq!(module_links(text, "domain/shop/order.md", "sales", false).1, 4);

        let doc = |needs: &str| format!("---\ntype: module\n{needs}test: order\n---\nneeds: order\n");
        for (was, will) in [("needs: order\n", "needs: sales\n"), ("needs: [a, order, order-x]\n", "needs: [a, sales, order-x]\n"), ("needs:\r\n- 'order'\r\n- b\r\n", "needs:\r\n- 'sales'\r\n- b\r\n")] {
            assert_eq!(moved_needs(&doc(was), "order", "sales"), Some(doc(will)));
        }
        assert_eq!(moved_needs(&doc("needs: [order-x]\n"), "order", "sales"), None);
        assert_eq!(moved_needs(&doc(""), "order", "sales"), None);
        assert_eq!(moved_needs(&doc("needs: a\n"), "a", "7").unwrap(), doc("needs: '7'\n"));
    }
}
