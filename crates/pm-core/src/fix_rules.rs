//! 만든 기록을 고치고 되돌리는 규칙. 목록 값의 꼴, 바뀐 칸 한 줄, 칸과 줄마다 거꾸로 하기다.
//!
//! 거꾸로 하기는 커밋의 앞뒤 글과 지금 글을 견준다. 커밋이 바꾼 칸과 줄만 앞의 것으로 돌리므로 그 뒤에 다른 곳이 바뀌었어도 된다. 같은 곳이 또
//! 바뀌었으면 고치지 않고 그 자리를 준다. 글은 모두 줄 끝이 `\n` 인 것이다.

use crate::finish_rules::NO_FILES;
use crate::rename_rules::{front_block, yaml_text};
use crate::ticket_rules::{is_valid_ticket_id, parse_ticket_text};
use pm_pycompat::pyfmt::py_str;
use pm_pycompat::pydifflib::{OpTag, SequenceMatcher};
use pm_pycompat::pyyaml::{safe_dump, safe_load, Value};
use std::collections::HashMap;

/// 목록을 비우는 값.
pub const NOTHING: &str = "none";

/// 목록 값 하나. `a,b` 는 Set, `+a,-b` 는 Change, `none` 은 빈 Set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListEdit {
    Set(Vec<String>),
    Change { add: Vec<String>, drop: Vec<String> },
}

/// 쉼표로 나눠 앞뒤 빈칸을 떼고 빈 조각과 겹침을 뺀다. `board new` 도 쓴다.
pub fn words(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for word in text.split(',').map(str::trim).filter(|word| !word.is_empty()) {
        if !found.iter().any(|known| known == word) {
            found.push(word.to_string());
        }
    }
    found
}

/// 옵션의 목록 값을 읽는다. `Err` 는 까닭이다.
pub fn list_edit(option: &str, text: &str) -> Result<ListEdit, String> {
    let words = words(text);
    if words == [NOTHING] {
        return Ok(ListEdit::Set(Vec::new()));
    }
    if words.is_empty() {
        return Err(format!("{option} 의 값이 비었다. 모두 지우려면 `{option} {NOTHING}`"));
    }
    let signed = words.iter().filter(|word| word.starts_with(['+', '-'])).count();
    if signed == 0 {
        return Ok(ListEdit::Set(words));
    }
    if signed < words.len() {
        return Err(format!("{option} 에 부호가 있는 것과 없는 것을 섞었다. 더하고 빼려면 `{option} +a,-b`, 통째로 바꾸려면 `{option} a,b`"));
    }
    let of = |sign: char| -> Vec<String> { words.iter().filter_map(|word| word.strip_prefix(sign)).map(|word| word.trim().to_string()).collect() };
    let (add, drop) = (of('+'), of('-'));
    if add.iter().chain(&drop).any(String::is_empty) || add.iter().any(|word| drop.contains(word)) {
        return Err(format!("{option} 의 값을 읽을 수 없다: {text}. 부호 뒤에 이름을 적고, 같은 이름을 더하면서 빼지 않는다"));
    }
    Ok(ListEdit::Change { add, drop })
}

impl ListEdit {
    pub fn apply(&self, now: &[String]) -> Vec<String> {
        match self {
            ListEdit::Set(words) => words.clone(),
            ListEdit::Change { add, drop } => {
                let kept: Vec<String> = now.iter().filter(|word| !drop.contains(word)).cloned().collect();
                let new: Vec<String> = add.iter().filter(|word| !kept.contains(word)).cloned().collect();
                kept.into_iter().chain(new).collect()
            }
        }
    }
}

// ── 바뀐 칸 ─────────────────────────────────────────────────────────────────

/// 머리말 두 벌에서 다른 칸 하나. 없는 칸은 None.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldChange {
    pub key: String,
    pub before: Option<Value>,
    pub after: Option<Value>,
}

/// 다른 칸을 앞의 차례로, 그 뒤에 새로 생긴 칸을 적는다.
pub fn field_changes(before: &Value, after: &Value) -> Vec<FieldChange> {
    let keys = |front: &Value| -> Vec<String> {
        let Value::Map(pairs) = front else { return Vec::new() };
        pairs.iter().filter_map(|(key, _)| key.as_str()).map(str::to_string).collect()
    };
    let mut all = keys(before);
    all.extend(keys(after).into_iter().filter(|key| before.get(key).is_none()));
    let pick = |key: String| {
        let (old, new) = (before.get(&key).cloned(), after.get(&key).cloned());
        (old != new).then_some(FieldChange { key, before: old, after: new })
    };
    all.into_iter().filter_map(pick).collect()
}

/// 사람에게 보이는 칸의 이름.
pub fn field_name(key: &str) -> &str {
    match key {
        "title" => "제목",
        "created_by" => "task",
        "claimed_by" => "잡은 쪽",
        "depends_on" => "먼저 끝낼 티켓",
        "touches" => "고칠 파일",
        "tags" => "태그",
        "tier" => "난이도",
        "design" => "설계",
        "estimate" => "크기",
        "cluster" => "묶음",
        "tickets" => "멤버",
        "status" => "상태",
        "disposition_reason" => "버린 까닭",
        "amends" => "한 부분을 바꾼 결정",
        "supersedes" => "통째로 바꾼 결정",
        "refines" => "덧붙인 결정",
        "related" => "함께 볼 것",
        "amended_by" => "바꾼 기록",
        "superseded_by" => "대신한 기록",
        other => other,
    }
}

/// 한 줄로 보이는 값. 없거나 빈 것은 `없음` 이다.
fn shown(value: Option<&Value>) -> String {
    let text = match value {
        Some(Value::Seq(items)) => items.iter().map(py_str).collect::<Vec<_>>().join(", "),
        Some(Value::Null) | None => String::new(),
        Some(value) => py_str(value),
    };
    if text.is_empty() { "없음".to_string() } else { text }
}

fn items(value: Option<&Value>) -> Option<Vec<String>> {
    match value {
        Some(Value::Seq(items)) => Some(items.iter().map(py_str).collect()),
        _ => None,
    }
}

/// 두 글에서 사용자가 같으면 task 만.
fn owners(before: String, after: String) -> (String, String) {
    match (before.rsplit_once('/'), after.rsplit_once('/')) {
        (Some((one, old)), Some((two, new))) if one == two => (old.to_string(), new.to_string()),
        _ => (before, after),
    }
}

/// `제목: 옛 → 새`. 목록은 `태그: +ui, -api`. 미리보기, 결과, 되돌리기가 함께 쓴다.
pub fn change_line(change: &FieldChange) -> String {
    let name = field_name(&change.key);
    // 고칠 파일이 없다는 표시(`none`)는 파일이 아니다.
    let listed = |value: &Option<Value>| items(value.as_ref()).map(|items| items.into_iter().filter(|item| change.key != "touches" || item != NO_FILES).collect::<Vec<_>>());
    if let (Some(before), Some(after)) = (listed(&change.before), listed(&change.after)) {
        let gone = before.iter().filter(|item| !after.contains(item)).map(|item| format!("-{item}"));
        let new = after.iter().filter(|item| !before.contains(item)).map(|item| format!("+{item}"));
        let parts: Vec<String> = gone.chain(new).collect();
        if !parts.is_empty() {
            return format!("{name}: {}", parts.join(", "));
        }
    }
    let (before, after) = owners(shown(change.before.as_ref()), shown(change.after.as_ref()));
    format!("{name}: {before} → {after}")
}

/// 되돌릴 줄을 지금 글에서 하나로 찾지 못한 까닭의 머리.
pub const LINE_GONE: &str = "줄이 바뀌었거나 없다";

// ── 머리말에서 거꾸로 하기 ──────────────────────────────────────────────────

/// 티켓의 자리를 정하는 칸. 그 뒤에 상태가 바뀌었으면 거꾸로 하지 않는다. 잡힌 티켓이 다른 task 로 가거나 잡은 것이 풀리지 않게 한다.
const PLACE_KEYS: [&str; 4] = ["status", "created_by", "claimed_by", "cluster"];

/// 고칠 때마다 바뀌는 날짜.
const UPDATED: &str = "updated";

/// 글을 머리말(닫는 `---` 줄까지)과 나머지로 나눈다. 머리말이 없으면 앞이 빈 글이다.
pub fn split_front(text: &str) -> (&str, &str) {
    let end = text.strip_prefix("---\n").and_then(|rest| rest.find("\n---\n"));
    end.map_or(("", text), |at| text.split_at("---\n".len() + at + "\n---\n".len()))
}

fn front_value(front: &str) -> Result<Value, Vec<String>> {
    parse_ticket_text(front, "머리말").map(|(value, _)| value).map_err(|error| vec![error.to_string()])
}

/// 지금 목록에서 커밋이 더한 것을 빼고 뺀 것을 제자리에 넣는다. 그사이 그것들이 또 바뀌었으면 None.
fn undone_list(now: &[String], before: &[String], after: &[String]) -> Option<Vec<String>> {
    let added: Vec<&String> = after.iter().filter(|item| !before.contains(item)).collect();
    let gone: Vec<&String> = before.iter().filter(|item| !after.contains(item)).collect();
    if (added.is_empty() && gone.is_empty()) || !added.iter().all(|item| now.contains(item)) || gone.iter().any(|item| now.contains(item)) {
        return None;
    }
    let mut result: Vec<String> = now.iter().filter(|item| !added.contains(item)).cloned().collect();
    for item in gone {
        let at = before.iter().position(|known| known == item).expect("앞의 목록에 있다");
        let after = before[..at].iter().rev().find_map(|earlier| result.iter().position(|known| known == earlier));
        result.insert(after.map_or(0, |index| index + 1), item.clone());
    }
    Some(result)
}

/// 목록 칸의 글 덩이. `like` 가 `[a, b]` 꼴이면 그 꼴로 적는다.
fn list_block(key: &str, values: &[String], like: &str) -> String {
    let value = Value::Map(vec![(Value::Str(key.to_string()), Value::Seq(values.iter().cloned().map(Value::Str).collect()))]);
    if like.contains(": [") {
        let line = format!("{key}: [{}]\n", values.iter().map(|item| yaml_text(item)).collect::<Vec<_>>().join(", "));
        if safe_load(&line).is_ok_and(|read| read == value) {
            return line;
        }
    }
    safe_dump(&value)
}

/// 머리말의 칸 이름들(적힌 차례).
fn keys(front: &Value) -> Vec<&str> {
    let Value::Map(pairs) = front else { return Vec::new() };
    pairs.iter().filter_map(|(key, _)| key.as_str()).collect()
}

/// 머리말(`split_front` 의 앞)에서 거꾸로 하기. 바뀐 칸의 글 덩이를 앞의 것 그대로 옮겨, 적힌 꼴(`[a, b]` 나 줄마다 `- a`)이 남는다. `Err` 는 그
/// 뒤에 또 바뀐 칸(앞의 값과 지금 값)이다.
pub fn undo_front(now: &str, before: &str, after: &str) -> Result<String, Vec<String>> {
    if before.is_empty() && after.is_empty() {
        return Ok(now.to_string());
    }
    let (now_value, before_value, after_value) = (front_value(now)?, front_value(before)?, front_value(after)?);
    let moved = now_value.get("status") != after_value.get("status");
    let order = keys(&before_value);
    let mut text = now.to_string();
    let mut problems = Vec::new();
    for change in field_changes(&before_value, &after_value) {
        let key = change.key.as_str();
        let current = now_value.get(key);
        // 그 뒤에 또 고친 날짜는 그대로 둔다.
        if current == change.before.as_ref() || (key == UPDATED && current != change.after.as_ref()) {
            continue;
        }
        let place = front_block(&text, key);
        let block = front_block(before, key).map(|(from, to)| before[from..to].to_string()).unwrap_or_default();
        let new = if moved && PLACE_KEYS.contains(&key) {
            None
        } else if current == change.after.as_ref() {
            Some(block)
        } else {
            let lists = (items(current), items(change.before.as_ref()), items(change.after.as_ref()));
            let (Some(now), Some(before), Some(after)) = lists else {
                problems.push(conflict(&change, current));
                continue;
            };
            let like = place.map_or("", |(from, to)| &text[from..to]);
            undone_list(&now, &before, &after).map(|values| list_block(key, &values, like))
        };
        let Some(new) = new else {
            problems.push(conflict(&change, current));
            continue;
        };
        // 없어진 칸은 앞의 글에서 바로 앞에 있던 칸 뒤에 넣는다.
        let (from, to) = place.unwrap_or_else(|| {
            let at = order.iter().position(|known| *known == key).unwrap_or(0);
            let after = order[..at].iter().rev().find_map(|earlier| front_block(&text, earlier)).map_or("---\n".len(), |(_, end)| end);
            (after, after)
        });
        text.replace_range(from..to, &new);
    }
    if problems.is_empty() { Ok(text) } else { Err(problems) }
}

fn conflict(change: &FieldChange, now: Option<&Value>) -> String {
    let (before, now) = owners(shown(change.before.as_ref()), shown(now));
    format!("{}: 앞의 값 \"{before}\", 지금 \"{now}\"", field_name(&change.key))
}

/// 결과에 보이는 글의 길이.
const BRIEF: usize = 60;

/// 한 줄로 줄인 글.
pub fn brief(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let shown: String = line.chars().take(BRIEF).collect();
    if shown.len() < line.len() { shown + "…" } else { shown }
}

/// 꼭 한 곳에 있는 글을 바꾼다. `Err` 는 찾은 자리의 줄 번호다(없으면 빈 목록). 겹쳐 놓인 자리도 센다.
pub fn replace_once(text: &str, old: &str, new: &str) -> Result<String, Vec<usize>> {
    let places: Vec<usize> = text.char_indices().map(|(at, _)| at).filter(|at| !old.is_empty() && text[*at..].starts_with(old)).collect();
    match places.as_slice() {
        [at] => Ok(format!("{}{new}{}", &text[..*at], &text[at + old.len()..])),
        places => Err(places.iter().map(|at| text[..*at].matches('\n').count() + 1).collect()),
    }
}

// ── 줄에서 거꾸로 하기 ──────────────────────────────────────────────────────

/// 바뀐 줄의 묶음. `at` 은 커밋 뒤의 글에서의 자리, `old` 와 `new` 는 앞뒤의 줄이다.
struct Hunk<'a> {
    at: usize,
    old: &'a [&'a str],
    new: &'a [&'a str],
}

/// 바뀐 묶음들. 두 글에 한 번씩만 있는 줄을 짝지어 나누고 그 사이마다 견준다. 통째로 견주면 빈 줄이 많은 큰 log 에서 몇 분이 걸린다. 표의 줄이 다른
/// 표로 옮겨 간 것도 줄마다의 묶음이다.
fn hunks<'a>(before: &'a [&'a str], after: &'a [&'a str]) -> Vec<Hunk<'a>> {
    let (mut found, mut from) = (Vec::new(), (0, 0));
    for (one, two) in single_lines(before, after).into_iter().chain([(before.len(), after.len())]) {
        let (before, after) = (&before[from.0..one], &after[from.1..two]);
        let same = |pairs: &mut dyn Iterator<Item = (&&str, &&str)>| pairs.take_while(|(one, two)| one == two).count();
        let head = same(&mut before.iter().zip(after));
        let most = before.len().min(after.len()) - head;
        let tail = same(&mut before.iter().rev().zip(after.iter().rev())).min(most);
        let (before, after) = (&before[head..before.len() - tail], &after[head..after.len() - tail]);
        let changed = SequenceMatcher::new(before, after, false).get_opcodes().into_iter().filter(|code| code.tag != OpTag::Equal);
        found.extend(changed.map(|code| Hunk { at: from.1 + head + code.j1, old: &before[code.i1..code.i2], new: &after[code.j1..code.j2] }));
        from = (one + 1, two + 1);
    }
    found
}

/// 두 글에 한 번씩만 있는 줄의 자리 짝. 차례가 어긋나지 않는 가장 긴 것만이다.
fn single_lines(before: &[&str], after: &[&str]) -> Vec<(usize, usize)> {
    fn once<'a>(lines: &[&'a str]) -> HashMap<&'a str, Option<usize>> {
        let mut seen = HashMap::new();
        for (at, line) in lines.iter().enumerate() {
            seen.entry(*line).and_modify(|found| *found = None).or_insert(Some(at));
        }
        seen
    }
    let (first, second) = (once(before), once(after));
    let pairs: Vec<(usize, usize)> = before.iter().enumerate().filter(|(_, line)| first[*line].is_some()).filter_map(|(at, line)| Some((at, (*second.get(*line)?)?))).collect();
    // ends[n] 은 길이 n+1 인 차례의 끝 가운데 뒤쪽 자리가 가장 앞인 것이다.
    let (mut ends, mut previous): (Vec<usize>, Vec<Option<usize>>) = (Vec::new(), Vec::new());
    for (at, pair) in pairs.iter().enumerate() {
        let length = ends.partition_point(|end| pairs[*end].1 < pair.1);
        previous.push(length.checked_sub(1).map(|before| ends[before]));
        if length == ends.len() { ends.push(at) } else { ends[length] = at }
    }
    let mut chain: Vec<(usize, usize)> = std::iter::successors(ends.last().copied(), |at| previous[*at]).map(|at| pairs[at]).collect();
    chain.reverse();
    chain
}

/// 묶음이 지금 글에서 있는 자리. `later` 는 커밋 뒤의 글에서 지금 글까지 바뀐 묶음들이다. 위에서 늘고 준 줄만큼 옮기고, 그 뒤에 묶음의 줄이 바뀌었으면
/// 없다. 글이 같은 줄이 여러 곳이어도 다른 줄을 고르지 않는다.
fn place_of(later: &[Hunk], hunk: &Hunk) -> Option<usize> {
    let end = hunk.at + hunk.new.len();
    let (mut added, mut gone) = (0, 0);
    for change in later {
        let from = change.at + gone - added;
        let to = from + change.old.len();
        if from >= end {
            break;
        }
        if to > hunk.at {
            return None;
        }
        added += change.new.len();
        gone += change.old.len();
    }
    Some(hunk.at + added - gone)
}

/// 본문과 머리말 없는 글에서 거꾸로 하기. `Err` 는 찾지 못한 줄이다.
pub fn undo_lines(now: &str, before: &str, after: &str) -> Result<String, Vec<String>> {
    if before == after {
        return Ok(now.to_string());
    }
    fn split(text: &str) -> Vec<&str> {
        text.split('\n').collect()
    }
    let (before, after, now) = (split(before), split(after), split(now));
    let later = hunks(&after, &now);
    let (mut lines, mut problems) = (now.clone(), Vec::new());
    // 뒤에서부터 바꾸므로 앞의 자리가 밀리지 않는다.
    for hunk in hunks(&before, &after).iter().rev() {
        match place_of(&later, hunk) {
            Some(at) => {
                lines.splice(at..at + hunk.new.len(), hunk.old.iter().copied());
            }
            None => {
                let line = hunk.new.iter().chain(hunk.old).find(|line| !line.trim().is_empty()).copied().unwrap_or_default();
                problems.insert(0, format!("{LINE_GONE}: {line}"));
            }
        }
    }
    if problems.is_empty() { Ok(lines.join("\n")) } else { Err(problems) }
}

// ── 제목과 커밋 ─────────────────────────────────────────────────────────────

/// 본문의 첫 제목줄(`# <번호> — ` 로 시작하는 줄)의 제목을 바꾼다. 그 꼴이 아니면 그대로다.
pub fn retitled(body: &str, id: &str, title: &str) -> String {
    let head = format!("# {id} — ");
    let mut done = false;
    let change = |line: &str| {
        if done || !line.starts_with(&head) {
            return line.to_string();
        }
        done = true;
        format!("{head}{title}{}", if line.ends_with('\n') { "\n" } else { "" })
    };
    body.split_inclusive('\n').map(change).collect()
}

/// 되돌리는 커밋의 제목의 앞부분. 명령으로 만든 기록을 고친 것이다.
const FIX_VERBS: [&str; 8] = ["edit ", "discard ", "reopen ", "undo ", "adr edit ", "adr discard ", "log edit ", "log discard "];

/// 티켓의 번호를 바꾼 커밋인가. task 나 세션의 이름을 바꾼 것은 아니다.
pub fn renumbered(subject: &str) -> bool {
    subject.strip_prefix("이름 바꾸기 ").and_then(|rest| rest.split(' ').next()).is_some_and(is_valid_ticket_id)
}

/// 되돌릴 수 있는 커밋의 글인가. 아니면 대신 할 것의 글.
pub fn undoable(subject: &str) -> Result<(), &'static str> {
    if FIX_VERBS.iter().any(|verb| subject.starts_with(verb)) || renumbered(subject) {
        return Ok(());
    }
    Err(match subject.split(' ').next().unwrap_or_default() {
        "new" => "만든 티켓은 버린다: `pm board discard <티켓> --reason '<까닭>'`",
        "claim" => "잡은 티켓은 놓는다: `pm board unclaim <티켓>`",
        "complete" => "끝낸 티켓은 다시 연다: `pm board reopen <티켓> --reason '<까닭>'`",
        "block" => "막은 티켓은 푼다: `pm board unblock <티켓>`",
        "이름" => "이름을 바꾼 것은 같은 명령에 지금 것과 앞의 것을 거꾸로 적어 다시 바꾼다",
        _ => "`pm undo` 는 `pm board edit`, `pm adr edit`, `pm log edit` 처럼 고치는 명령이 한 것만 되돌린다. 되돌릴 수 있는 것은 `pm undo` 로 본다",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(front: &str, body: &str) -> String {
        format!("---\n{front}---\n{body}")
    }

    #[test]
    fn a_list_is_set_changed_or_emptied() {
        let now = ["a".to_string(), "b".to_string()];
        let applied = |value: &str| list_edit("--tag", value).unwrap().apply(&now);
        assert_eq!(applied(" c, d ,,c"), ["c", "d"]);
        assert_eq!(applied("+c,-a,+b"), ["b", "c"]);
        assert!(applied("none").is_empty());
        assert_eq!(applied("-none"), ["a", "b"], "부호가 붙으면 이름이다");
        for (value, said) in [("+a,b", "섞었다"), ("", "`--tag none`"), (" , ", "비었다"), ("+", "읽을 수 없다"), ("+a,-a", "읽을 수 없다")] {
            assert!(list_edit("--tag", value).unwrap_err().contains(said), "{value:?}");
        }
    }

    #[test]
    fn a_change_is_said_in_one_line() {
        let read = |front: &str| safe_load(front).unwrap();
        let lines = |before: &str, after: &str| field_changes(&read(before), &read(after)).iter().map(change_line).collect::<Vec<_>>();
        assert_eq!(
            lines("title: 옛\ntags: [a, b]\ncreated_by: kim/main\nestimate: S\n", "title: 새\ntags: [b, c]\ncreated_by: kim/coupon\ncluster: C-pay\n"),
            ["제목: 옛 → 새", "태그: -a, +c", "task: main → coupon", "크기: S → 없음", "묶음: 없음 → C-pay"]
        );
        assert_eq!(lines("created_by: kim/main\ntags: [a, b]\n", "created_by: lee/main\ntags: [b, a]\n"), ["task: kim/main → lee/main", "태그: a, b → b, a"]);
        assert!(lines("title: a\n", "title: a\n").is_empty());
    }

    /// 고친 뒤 잡힌 티켓에서 제목과 태그만 돌아가고, 앞의 글이 적힌 꼴 그대로다.
    #[test]
    fn only_the_changed_fields_go_back() {
        let before = text("id: T-0001\ntitle: \"옛: 것\"\nstatus: open\nclaimed_by: null\ntags: [a, b]\ntouches:\n- x\n", "");
        let after = text("id: T-0001\ntitle: 새\nstatus: open\nclaimed_by: null\ntags:\n- b\n- c\ntouches:\n- x\n", "");
        let now = text("id: T-0001\ntitle: 새\nstatus: claimed\nclaimed_by: kim/main\ntags:\n- b\n- c\n- d\ntouches:\n- y\n", "");
        assert_eq!(undo_front(&now, &before, &after).unwrap(), text("id: T-0001\ntitle: \"옛: 것\"\nstatus: claimed\nclaimed_by: kim/main\ntags:\n- a\n- b\n- d\ntouches:\n- y\n", ""));
        // 적힌 꼴이 `[a]` 면 그 꼴로 적는다.
        let flow = now.replace("tags:\n- b\n- c\n- d\n", "tags: [b, c, d]\n");
        assert!(undo_front(&flow, &before, &after).unwrap().contains("\ntags: [a, b, d]\n"));
        // 고친 날짜는 되돌리되, 그 뒤에 또 고쳤으면 그 날짜를 둔다.
        let dated = |title: &str, day: &str| text(&format!("title: {title}\nupdated: 2026-12-0{day}\n"), "");
        assert_eq!(undo_front(&dated("새", "2"), &dated("옛", "1"), &dated("새", "2")).unwrap(), dated("옛", "1"));
        assert_eq!(undo_front(&dated("새", "5"), &dated("옛", "1"), &dated("새", "2")).unwrap(), dated("옛", "5"));
        // 그대로면 앞의 것과 바이트까지 같다.
        assert_eq!(undo_front(&after, &before, &after).unwrap(), before);
    }

    #[test]
    fn a_field_changed_again_stops_the_undo() {
        let before = text("title: 옛\nstatus: open\ncreated_by: kim/main\ncluster: C-pay\ntags: [a]\n", "");
        let after = text("title: 새\nstatus: open\ncreated_by: kim/coupon\ntags: [b]\n", "");
        let again = text("title: 또\nstatus: open\ncreated_by: kim/coupon\ntags: [a, c]\n", "");
        assert_eq!(undo_front(&again, &before, &after).unwrap_err(), ["제목: 앞의 값 \"옛\", 지금 \"또\"", "태그: 앞의 값 \"a\", 지금 \"a, c\""]);
        // 옮긴 뒤 잡혔으면 옮긴 것은 돌리지 않는다. 이미 앞의 값인 칸은 겹침이 아니다.
        let claimed = text("title: 옛\nstatus: claimed\ncreated_by: kim/coupon\ntags: [b]\n", "");
        assert_eq!(undo_front(&claimed, &before, &after).unwrap_err(), ["task: 앞의 값 \"main\", 지금 \"coupon\"", "묶음: 앞의 값 \"C-pay\", 지금 \"없음\""]);
        // 없어진 칸은 앞에 있던 칸 뒤로 돌아온다.
        assert_eq!(undo_front(&after, &before, &after).unwrap(), before);
    }

    /// 커밋 뒤에 바로 붙은 줄이 더해져도 된다. 그 줄이 또 바뀌었으면 멈춘다.
    #[test]
    fn lines_go_back_beside_later_lines() {
        let (before, after) = ("# log\n\n## 하나\n세 번 실패\n", "# log\n\n## 하나\n두 번 실패\n");
        let now = "# log\n\n## 하나\n두 번 실패\n## 둘\n글\n";
        assert_eq!(undo_lines(now, before, after).unwrap(), "# log\n\n## 하나\n세 번 실패\n## 둘\n글\n");
        assert_eq!(undo_lines("# log\n\n## 하나\n네 번 실패\n", before, after).unwrap_err(), ["줄이 바뀌었거나 없다: 두 번 실패"]);
        // 표의 행이 더해진 색인.
        let (before, after) = ("| 1 | 가 |\n| 2 | 나 |\n", "| 1 | 가 |\n| 2 | 다 |\n");
        assert_eq!(undo_lines("| 1 | 가 |\n| 2 | 다 |\n| 3 | 라 |\n", before, after).unwrap(), "| 1 | 가 |\n| 2 | 나 |\n| 3 | 라 |\n");
        // 더한 절을 빼고, 지운 줄을 제자리에 넣는다. 같은 줄이 여러 곳이면 위의 줄로 가른다.
        assert_eq!(undo_lines("쓰던 글\n\n## 절\n값\n", "글\n", "글\n\n## 절\n값\n").unwrap(), "쓰던 글\n");
        assert_eq!(undo_lines("a\nx\nb\nx\nz\n", "a\nx\nb\nx\ny\n", "a\nx\nb\nx\n").unwrap(), "a\nx\nb\nx\ny\nz\n");
        assert_eq!(undo_lines("a\n-\nc\n-\ne\n", "a\n-\nb\n-\ne\n", "a\n-\nc\n-\ne\n").unwrap(), "a\n-\nb\n-\ne\n");
        // 다른 표로 옮긴 줄 사이에 그 뒤에 더한 줄은 남는다.
        assert_eq!(undo_lines("표\n2\n3\n새 줄\n\n표 둘\n1\n", "표\n1\n2\n3\n\n표 둘\n", "표\n2\n3\n\n표 둘\n1\n").unwrap(), "표\n1\n2\n3\n새 줄\n\n표 둘\n");
        // 같은 줄이 다른 곳에 있어도 그 커밋이 바꾼 줄만 본다. 그 줄이 또 바뀌었으면 멈춘다.
        let (before, after) = ("가\n- 통과\n나\n- 실패", "가\n- 통과\n나\n- 통과");
        assert_eq!(undo_lines("가\n- 통과\n나\n- 보류", before, after).unwrap_err(), ["줄이 바뀌었거나 없다: - 통과"]);
        assert_eq!(undo_lines("앞\n가\n- 보류\n나\n- 통과\n뒤", before, after).unwrap(), "앞\n가\n- 보류\n나\n- 실패\n뒤");
        // 지운 줄의 자리에 그 뒤의 줄이 더해졌으면 그 앞에 돌아온다.
        assert_eq!(undo_lines("a\n새\nc", "a\nb\nc", "a\nc").unwrap(), "a\nb\n새\nc");
        // 위의 줄이 바뀌었어도 자리는 그대로다. 지운 자리를 둘러싼 줄이 모두 바뀌었으면 정할 수 없다.
        assert_eq!(undo_lines("x\nx\n", "y\nx\nx\n", "x\nx\n").unwrap(), "y\nx\nx\n");
        assert!(undo_lines("가\n나", "x\ny\nz", "x\nz").is_err());
    }

    /// 같은 줄이 많은 글을 마구 고쳐도, 그 앞뒤에 더한 줄만 남기고 처음으로 돌아온다.
    #[test]
    fn any_change_goes_back_between_later_lines() {
        let mut seed = 7u64;
        let mut next = |most: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % most
        };
        for _ in 0..3000 {
            let mut lines = |most: u64| (0..1 + next(most)).map(|_| next(9).to_string()).collect::<Vec<_>>();
            let (before, mut after) = (lines(12), lines(4));
            after.splice(0..0, before.iter().take(before.len() / 2).cloned());
            let (before, after) = (before.join("\n"), after.join("\n"));
            let now = |text: &str| format!("앞\n둘\n{text}\n뒤");
            let wrapped = |text: &str| format!("둘\n{text}");
            assert_eq!(undo_lines(&now(&after), &wrapped(&before), &wrapped(&after)).unwrap(), now(&before), "{before:?} {after:?}");
        }
    }

    #[test]
    fn a_document_is_split_after_its_front() {
        assert_eq!(split_front("---\na: 1\n---\n글\n---\n"), ("---\na: 1\n---\n", "글\n---\n"));
        assert_eq!(split_front("# 글\n"), ("", "# 글\n"));
        assert_eq!(split_front("---\n글\n"), ("", "---\n글\n"));
    }

    #[test]
    fn the_first_heading_follows_the_title() {
        assert_eq!(retitled("글\n# T-0001 — 옛\n# T-0001 — 옛\n", "T-0001", "새"), "글\n# T-0001 — 새\n# T-0001 — 옛\n");
        assert_eq!(retitled("# T-00012 — 옛", "T-0001", "새"), "# T-00012 — 옛");
        assert_eq!(retitled("# T-0001 — 옛", "T-0001", "새"), "# T-0001 — 새");
    }

    #[test]
    fn only_fixing_commits_are_undone() {
        for subject in ["edit T-0001 (제목)", "discard T-0001 (dropped: x)", "reopen T-0001", "undo 3f2a91c", "adr edit ADR-0001", "log discard 2027-01-01 note"] {
            assert_eq!(undoable(subject), Ok(()), "{subject}");
        }
        for (subject, said) in [("new T-0001", "discard"), ("claim T-0001", "unclaim"), ("complete T-0001", "reopen"), ("이름 바꾸기 a → b", "거꾸로"), ("edited by hand", "pm undo")] {
            assert!(undoable(subject).unwrap_err().contains(said), "{subject}");
        }
    }

    /// 한 곳에 있을 때만 바꾼다. 없으면 빈 목록, 여럿이면 줄 번호다. 겹쳐 놓인 것도 센다.
    #[test]
    fn a_text_is_replaced_only_when_it_is_in_one_place() {
        let text = "가\n| 나 | 다 |\n```\n나\n```\n";
        assert_eq!(replace_once(text, "다 |\n```", "라 |\n```").unwrap(), "가\n| 나 | 라 |\n```\n나\n```\n");
        assert_eq!(replace_once(text, "가\n", "").unwrap(), &text["가\n".len()..]);
        assert_eq!(replace_once(text, "나", "x"), Err(vec![2, 4]));
        assert_eq!(replace_once("aaa", "aa", "b"), Err(vec![1, 1]));
        assert_eq!(replace_once(text, "없음", "x"), Err(Vec::new()));
        assert_eq!(replace_once(text, "", "x"), Err(Vec::new()));
    }
}
