//! board git 과 기록 올리기의 순수 규칙 (Python `domain/board_git_rules.py`, `infra/git.git_parse_porcelain_z`). 파일·프로세스를
//! 건드리지 않는다.

use crate::gitattributes_rules::AREAS_UNION_DRIVER;
use crate::ticket_rules::STATUS_DIRS;
use pm_pycompat::pyfmt::py_strip;
use std::collections::{BTreeMap, BTreeSet};

/// 엔진이 board 에 넣는 텍스트 파일 확장자.
const BOARD_TEXT_ATTR_EXTENSIONS: [&str; 4] = ["md", "json", "txt", "jsonl"];

/// `_BOARD_GITATTRIBUTES_BLOCK`.
pub fn gitattributes_block() -> String {
    let mut block = String::from(
        "# areas.md = 멀티-PM prefix 레지스트리 — 동시 등록(행 append)이 merge 에서 충돌하지 않도록\n\
         # git 내장 union merge 드라이버로 양쪽 행을 모두 보존한다.\n\
         # board 는 별도 git 이라 superproject 루트의 같은 선언이 닿지 않는다 — 여기가 그 배포처다.\n",
    );
    block.push_str(&format!("areas.md merge={AREAS_UNION_DRIVER}\n"));
    block.push_str(
        "# Windows checkout에서도 엔진-소유 텍스트의 논리 개행을 LF로 유지한다(라운드 돌려받기 bytes·\n\
         # 재작성 byte 판정). 엔진의 표기 보존이 근본이고 이 선언은 그 위의 방어층이다.\n",
    );
    for extension in BOARD_TEXT_ATTR_EXTENSIONS {
        block.push_str(&format!("*.{extension} text eol=lf\n"));
    }
    block
}

// ── git 출력 해석 ─────────────────────────────────────────────────────────

/// `git_parse_porcelain_z` — `status --porcelain -z` 를 `(XY, 경로)` 로. rename·copy 는 원본 토큰을 건너뛴다.
pub fn parse_porcelain_z(out: &str) -> Vec<(String, String)> {
    let tokens: Vec<&str> = out.split('\0').collect();
    let mut entries = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let entry = tokens[index];
        index += 1;
        let chars: Vec<char> = entry.chars().collect();
        if chars.len() < 4 {
            continue;
        }
        let code: String = chars[..2].iter().collect();
        let path: String = chars[3..].iter().collect();
        if matches!(chars[0], 'R' | 'C') {
            index += 1;
        }
        if !path.is_empty() {
            entries.push((code, path));
        }
    }
    entries
}

/// `ls-tree -z` 한 항목(앞뒤 공백은 뗀다)이 `tickets/<상태>/<ID>[-…].md` 면 그 상태 폴더.
/// Python 정규식 `^tickets/(상태들)/<ID>(-.*)?\.md$` 와 같은 판정을 글 비교로 한다(`.` 은 줄바꿈과 맞지 않는다).
pub fn ticket_status_in_tree(entry: &str, ticket_id: &str) -> Option<&'static str> {
    let rest = py_strip(entry).strip_prefix("tickets/")?;
    let (status, name) = rest.split_once('/')?;
    let status = STATUS_DIRS.iter().copied().find(|known| *known == status)?;
    let tail = name.strip_prefix(ticket_id)?;
    if tail == ".md" {
        return Some(status);
    }
    let middle = tail.strip_prefix('-')?.strip_suffix(".md")?;
    (!middle.contains('\n')).then_some(status)
}

// ── 기록을 올리고 받는 규칙 (`record_push`) ─────────────────────────────────

/// 겹친 곳 표시의 이름표(`merge-file -L`).
pub const MARK_OURS: &str = "이 PC 의 글";
pub const MARK_BASE: &str = "바탕";
pub const MARK_THEIRS: &str = "올라간 글";

/// 받을 때 견주는 티켓 파일 경로 조각 — (상태 폴더 앞, 파일 이름). `tickets`, `ideas` 의 상태 폴더에 든 파일만이다.
fn status_file(path: &str) -> Option<(&str, &str)> {
    let (folder, name) = path.rsplit_once('/')?;
    let (base, status) = folder.rsplit_once('/')?;
    let kind = base.rsplit('/').next()?;
    (matches!(kind, "tickets" | "ideas") && status != "rounds").then_some((base, name))
}

/// 티켓 파일의 (번호, 번호를 뗀 나머지 이름). 제목이 숫자로 끝나면 번호가 둘 이상으로 읽힌다. `shortest` 면 짧은 것이다.
fn ticket_name(path: &str, shortest: bool) -> Option<(String, &str)> {
    let (_, name) = status_file(path)?;
    let mut ids = crate::ticket_rules::ticket_ids_in_name(name);
    let id = if shortest { ids.pop()? } else { ids.into_iter().next()? };
    let rest = &name[id.len()..];
    Some((id, rest))
}

/// 옛 경로 → 새 경로. 짝은 셋뿐이다: 대소문자만 다른 경로, 티켓(상태 폴더 이동이나 번호 바꾸기), 번호가 바뀐 티켓의 라운드.
/// 후보가 하나가 아니면 짝짓지 않는다.
pub fn pairs(gone: &[String], added: &BTreeSet<String>) -> BTreeMap<String, String> {
    let folded: BTreeMap<String, &String> = added.iter().map(|path| (path.to_lowercase(), path)).collect();
    let mut out: BTreeMap<String, String> =
        gone.iter().filter_map(|old| Some((old.clone(), folded.get(&old.to_lowercase())?.to_string()))).collect();
    // 이름까지 같은 것(상태 폴더 이동) 먼저, 그다음 번호를 뗀 나머지가 같은 것(번호 바꾸기).
    let moved = |path: &str| status_file(path).map(|(base, name)| format!("{base}/{name}"));
    let renumbered = |path: &str, shortest: bool| ticket_name(path, shortest).filter(|(_, rest)| *rest != ".md").map(|(_, rest)| rest.to_string());
    for key in [&moved as &dyn Fn(&str) -> Option<String>, &|path| renumbered(path, false), &|path| renumbered(path, true)] {
        let taken: BTreeSet<&String> = out.iter().flat_map(|(old, new)| [old, new]).collect();
        let (mut olds, mut news): (BTreeMap<String, Vec<&String>>, BTreeMap<String, Vec<&String>>) = Default::default();
        for path in gone.iter().filter(|path| !taken.contains(path)) {
            key(path).into_iter().for_each(|name| olds.entry(name).or_default().push(path));
        }
        for path in added.iter().filter(|path| !taken.contains(path)) {
            key(path).into_iter().for_each(|name| news.entry(name).or_default().push(path));
        }
        let found: Vec<(String, String)> = olds
            .iter()
            .filter_map(|(name, old)| match (old.as_slice(), news.get(name).map(Vec::as_slice)) {
                ([old], Some([new])) => Some((old.to_string(), new.to_string())),
                _ => None,
            })
            .collect();
        out.extend(found);
    }
    let ids: BTreeMap<String, String> =
        out.iter().flat_map(|(old, new)| [false, true].map(|shortest| Some((ticket_name(old, shortest)?, ticket_name(new, shortest)?)))).flatten().filter(|((_, old), (_, new))| old == new).map(|((old, _), (new, _))| (old, new)).collect();
    for old in gone {
        let parts: Vec<&str> = old.split('/').collect();
        let [base @ .., "rounds", id, name] = parts.as_slice() else { continue };
        let Some(new_id) = ids.get(*id).filter(|_| !out.contains_key(old)) else { continue };
        let new = base.iter().copied().chain(["rounds", new_id, name]).collect::<Vec<_>>().join("/");
        if added.contains(&new) {
            out.insert(old.clone(), new);
        }
    }
    out
}

/// 겹친 곳 표시가 남은 글인가.
pub fn has_conflict_mark(bytes: &[u8]) -> bool {
    let marks = [format!("<<<<<<< {MARK_OURS}"), format!(">>>>>>> {MARK_THEIRS}")];
    bytes.split(|byte| *byte == b'\n').any(|line| marks.iter().any(|mark| line.starts_with(mark.as_bytes())))
}

/// 거절 까닭으로 싣는 git 글 — 까닭이 아닌 줄을 뺀 마지막 세 줄. `push --porcelain` 의 ref 줄은 탭으로 나뉘어 있다.
pub fn refusal_lines(text: &str) -> String {
    const NOISE: [&str; 4] = ["To ", "hint:", "error: failed to push some refs", "Done"];
    const SHOWN: usize = 3;
    let text = text.replace('\t', " ");
    let lines: Vec<&str> = text
        .lines()
        .map(|line| py_strip(line.strip_prefix("remote:").unwrap_or(line)))
        .filter(|line| !line.is_empty() && !NOISE.iter().any(|noise| line.starts_with(noise)))
        .collect();
    lines[lines.len().saturating_sub(SHOWN)..].join(" / ")
}

/// 합치지 못한 파일 하나.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Overlap {
    pub path: String,
    pub why: OverlapWhy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OverlapWhy {
    SameLine,
    RemoteRemoved,
    BothNew,
    Link,
}

impl OverlapWhy {
    fn text(self) -> &'static str {
        match self {
            OverlapWhy::SameLine => "같은 줄",
            OverlapWhy::RemoteRemoved => "원격이 지움",
            OverlapWhy::BothNew => "저마다 새로 만듦",
            OverlapWhy::Link => "링크",
        }
    }
}

fn paths_text<'a>(overlaps: impl Iterator<Item = &'a Overlap>) -> String {
    overlaps.map(|overlap| overlap.path.as_str()).collect::<Vec<_>>().join(", ")
}

/// 남이 고치던 파일과 겹쳐 받지 못할 때의 글(아무것도 바뀌지 않았다).
pub fn receive_stopped_text(overlaps: &[Overlap]) -> String {
    let listed = overlaps.iter().map(|overlap| format!("{} ({})", overlap.path, overlap.why.text())).collect::<Vec<_>>();
    format!("멈춤: 원격의 변경과 이 PC 에서 고치던 글을 합칠 수 없다: {}. 고치던 세션이 먼저 올린다", listed.join(", "))
}

/// 올리려던 자기 파일과 겹쳤을 때의 글(받기는 끝났고 이 PC 의 글은 파일에 있다).
pub fn own_overlap_text(overlaps: &[Overlap]) -> String {
    let of = |whys: &[OverlapWhy]| paths_text(overlaps.iter().filter(|overlap| whys.contains(&overlap.why)));
    let mut parts = Vec::new();
    let marked = of(&[OverlapWhy::SameLine]);
    if !marked.is_empty() {
        parts.push(format!("겹친 곳을 파일에 표시했다: {marked}. 고친 뒤 같은 명령을 다시 부른다"));
    }
    let removed = of(&[OverlapWhy::RemoteRemoved]);
    if !removed.is_empty() {
        parts.push(format!("원격이 지운 파일이다: {removed}. 이 PC 의 글은 두었다. 다시 부르면 새 파일로 올라간다"));
    }
    let apart = of(&[OverlapWhy::BothNew, OverlapWhy::Link]);
    if !apart.is_empty() {
        parts.push(format!("원격도 같은 파일을 올렸다: {apart}. 이 PC 의 글은 두었다. 원격의 글과 견줘 고친 뒤 다시 부르면 이 PC 의 글로 바뀐다"));
    }
    format!("멈춤: {}", parts.join(". "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticket_status_in_tree_follows_python_pattern() {
        assert_eq!(ticket_status_in_tree("tickets/claimed/T-0001-x.md", "T-0001"), Some("claimed"));
        assert_eq!(ticket_status_in_tree(" tickets/open/T-0001.md\n", "T-0001"), Some("open"));
        assert_eq!(ticket_status_in_tree("tickets/open/T-00012.md", "T-0001"), None);
        assert_eq!(ticket_status_in_tree("tickets/clusters/T-0001.md", "T-0001"), None);
        assert_eq!(ticket_status_in_tree("tickets/done/T-0001-a\nb.md", "T-0001"), None);
        assert_eq!(ticket_status_in_tree("tickets/done/T-0001-.md", "T-0001"), Some("done"));
    }

    #[test]
    fn pairs_are_case_moves_renumbers_and_their_rounds() {
        let pair = |gone: &[&str], added: &[&str]| {
            let gone: Vec<String> = gone.iter().map(|path| path.to_string()).collect();
            pairs(&gone, &added.iter().map(|path| path.to_string()).collect()).into_iter().collect::<Vec<_>>()
        };
        let one = |old: &str, new: &str| vec![(old.to_string(), new.to_string())];
        assert_eq!(pair(&["a/B.md"], &["a/b.md"]), one("a/B.md", "a/b.md"));
        // 상태 폴더 이동(아이디어와 slug 없는 티켓도), board 를 떼지 않은 홈의 긴 경로도 같다.
        assert_eq!(pair(&["w/tickets/open/T-0001.md"], &["w/tickets/done/T-0001.md"]), one("w/tickets/open/T-0001.md", "w/tickets/done/T-0001.md"));
        assert_eq!(pair(&["ideas/open/0001-x.md"], &["ideas/killed/0001-x.md"]), one("ideas/open/0001-x.md", "ideas/killed/0001-x.md"));
        // 번호 바꾸기와 그 티켓의 라운드.
        let found = pair(&["tickets/open/T-0001-x.md", "tickets/rounds/T-0001/01-dev.md"], &["tickets/draft/T-PAY-001-x.md", "tickets/rounds/T-PAY-001/01-dev.md"]);
        assert_eq!(found.len(), 2, "{found:?}");
        // 제목이 숫자로 끝나 번호가 갈리는 이름도 같다.
        for (old, new) in [("T-0008", "T-pay-0001"), ("T-pay-0001", "T-0008")] {
            let (from, to) = (format!("tickets/open/{old}-phase-2.md"), format!("tickets/open/{new}-phase-2.md"));
            let rounds = [old, new].map(|id| format!("tickets/rounds/{id}/01-dev.md"));
            assert_eq!(pair(&[&from, &rounds[0]], &[&to, &rounds[1]]), [(from.clone(), to.clone()), (rounds[0].clone(), rounds[1].clone())]);
        }
        // 짝이 아닌 것: 이름만 같은 다른 티켓의 라운드, 후보가 둘, 이름이 없는 번호끼리, 티켓 자리가 아닌 파일.
        assert!(pair(&["tickets/rounds/T-0001/01-dev.md"], &["tickets/rounds/T-0050/01-dev.md"]).is_empty());
        assert!(pair(&["tickets/open/T-0001-x.md", "tickets/open/T-0002-x.md"], &["tickets/open/T-0101-x.md", "tickets/open/T-0102-x.md"]).is_empty());
        assert!(pair(&["tickets/open/T-0001.md"], &["tickets/open/T-0002.md"]).is_empty());
        assert!(pair(&["docs/one/x.md"], &["docs/two/x.md"]).is_empty());
    }

    #[test]
    fn refusal_lines_drop_what_is_not_a_reason() {
        let text = "remote: 규칙: 서명 필요        \nTo /x.git\n ! [remote rejected] a -> main (pre-receive hook declined)\nerror: failed to push some refs to '/x.git'\nhint: x\n";
        assert_eq!(refusal_lines(text), "규칙: 서명 필요 / ! [remote rejected] a -> main (pre-receive hook declined)");
        assert_eq!(refusal_lines("To /x.git\n!\tabc:refs/heads/main\t[rejected] (fetch first)\nDone\n"), "! abc:refs/heads/main [rejected] (fetch first)");
        assert_eq!(refusal_lines("1\n2\n3\n4\n"), "2 / 3 / 4");
        assert_eq!(refusal_lines("error: failed to push some refs to x\n"), "");
    }
}
