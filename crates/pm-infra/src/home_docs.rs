//! PM 홈 문서와 설계 조사 — 문서 규칙을 부르는 자리와 조사 목록(스킬 설계 3.4절, 3.7절).

use crate::ctx::Ctx;
use crate::fs::{is_absent, is_file, listed_names, read_text_keep_newlines, FsError};
use crate::guard::{mark_editing, EditTarget};
use crate::lease_store::user_name;
use crate::manifest_store::read_manifest;
use crate::paths::{areas_file, tickets_dir, decisions_dir, display, rel_to_repo, wiki_dir};
use crate::pool_store::{edit_records, Records};
use crate::record_push::{changed_paths, committed_text, Place};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_core::home_doc_rules::{doc_problem, is_numbered, DocChange};
use pm_core::markdown_text::normalized_newlines;
use pm_core::spike_rules::{spike_name, spike_state, SpikeState};
use pm_core::ticket_rules::parse_ticket_text;
use pm_pycompat::pyyaml::Value;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MANIFEST: &str = ".project_manager/engine.manifest";
const NOT_A_SPIKE: char = '_';

/// 조사 문서 하나. `name` 은 조사 폴더 기준 `/` 경로에서 `.md` 를 뗀 것이다.
pub struct Spike {
    pub name: String,
    pub path: PathBuf,
}

impl Spike {
    /// 지금 글. 그 사이에 없어졌으면 None.
    pub fn text(&self) -> Result<Option<String>, PmError> {
        read_if_there(&self.path)
    }

    /// 쓰던 조사인가.
    pub fn is_draft(&self) -> Result<bool, PmError> {
        Ok(self.text()?.is_some_and(|text| spike_state(&text) == SpikeState::Draft))
    }
}

/// 조사 폴더.
pub fn spikes_dir(home: &Home) -> PathBuf {
    wiki_dir(home).join("raw").join("spikes")
}

/// 홈 뿌리 기준 `/` 경로.
pub fn home_rel(home: &Home, path: &Path) -> String {
    rel_to_repo(home, path).replace('\\', "/")
}

/// 파일을 읽지 못한 까닭. 경로가 없는 글이면 붙인다.
pub(crate) fn unreadable(path: &Path, error: impl Into<EngineError>) -> EngineError {
    let mut error = error.into();
    let path = display(path);
    if !error.detail.contains(&path) {
        error.detail = format!("{path} 를 읽을 수 없다. {}", error.detail);
    }
    error
}

/// 있으면 글, 없으면 None.
fn read_if_there(path: &Path) -> Result<Option<String>, PmError> {
    match read_text_keep_newlines(path) {
        Ok(text) => Ok(Some(text)),
        Err(FsError::Io { error, .. }) if is_absent(&error) => Ok(None),
        Err(error) => Err(unreadable(path, error).into()),
    }
}

fn date_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[0-9]{4}-[0-9]{2}-[0-9]{2}").expect("상수 정규식"))
}

/// 조사 폴더 아래의 `.md`(하위 폴더 포함, `_` 로 시작하는 파일 제외). 파일 이름의 날짜가 새것부터다. 글은 읽지 않는다. 한 파일을 읽지 못해도
/// 나머지를 보이는 것은 부르는 쪽의 몫이다.
pub fn spikes(home: &Home) -> Result<Vec<Spike>, PmError> {
    let top = spikes_dir(home);
    let (mut found, mut folders) = (Vec::new(), vec![(top, String::new())]);
    while let Some((folder, prefix)) = folders.pop() {
        for name in listed_names(&folder).map_err(EngineError::from)? {
            let path = folder.join(&name);
            if crate::fs::is_dir(&path).map_err(EngineError::from)? {
                folders.push((path, format!("{prefix}{name}/")));
            } else if let Some(stem) = name.strip_suffix(".md").filter(|stem| !stem.starts_with(NOT_A_SPIKE)) {
                found.push(Spike { name: format!("{prefix}{stem}"), path });
            }
        }
    }
    let date = |spike: &Spike| date_re().find_iter(&spike.name).last().map(|found| found.as_str().to_string());
    found.sort_by_cached_key(|spike| (std::cmp::Reverse(date(spike)), spike.name.clone()));
    Ok(found)
}

/// 이름으로 찾은 조사와 그 글. 이름의 꼴이 아니거나 파일이 없으면 None.
pub fn find_spike(home: &Home, given: &str) -> Result<Option<(Spike, String)>, PmError> {
    let Some(name) = spike_name(given) else { return Ok(None) };
    let path = spikes_dir(home).join(format!("{name}.md"));
    if !is_file(&path).map_err(EngineError::from)? {
        return Ok(None);
    }
    let spike = Spike { name, path };
    Ok(spike.text()?.map(|text| (spike, text)))
}

/// 조사를 찾지 못했을 때의 까닭. 쓰던 조사의 이름을 보인다.
pub fn no_such_spike(home: &Home, given: &str) -> Result<String, PmError> {
    let mut drafts = Vec::new();
    for spike in spikes(home)? {
        if spike.is_draft()? {
            drafts.push(spike.name);
        }
    }
    let drafts = if drafts.is_empty() { "쓰던 조사가 없다. `pm spike new <주제> '<제목>'` 로 만든다".to_string() } else { format!("쓰던 조사: {}", drafts.join(", ")) };
    Ok(format!("{given} 이라는 조사가 없다. {drafts}"))
}

/// 확정한 조사가 아니면 그 까닭과 다음 명령. `must_exist` 가 거짓이면 조사로 풀리지 않는 값은 None(다른 문서를 가리키는 값이다).
pub fn spike_problem(home: &Home, given: &str, must_exist: bool) -> Result<Option<String>, PmError> {
    Ok(match find_spike(home, given)? {
        Some((_, text)) if spike_state(&text) == SpikeState::Sealed => None,
        Some((Spike { name, .. }, _)) => Some(format!("{name} 은 확정한 조사가 아니다. 사용자가 확인하면: `pm spike seal {name} --user-ack {name}`")),
        None if must_exist => Some(no_such_spike(home, given)?),
        None => None,
    })
}

/// 세션 `id` 의 표시가 있고 마지막 커밋과 다른 PM 홈 문서. board 의 파일은 다른 저장소라 뺀다.
pub fn marked_docs(ctx: &Ctx, records: &Records, id: u64) -> Result<Vec<String>, PmError> {
    let areas = areas_file(&ctx.home).map_err(EngineError::from)?;
    let mut marked: Vec<PathBuf> = records.home_editing.iter().filter(|(_, holder)| *holder == id).map(|(path, _)| ctx.home.root.join(path)).collect();
    marked.retain(|path| *path != areas && !path.starts_with(tickets_dir(&ctx.home)));
    if marked.is_empty() {
        return Ok(Vec::new());
    }
    Ok(changed_paths(ctx, Place::Home, Some(&marked))?.iter().map(|path| home_rel(&ctx.home, path)).collect())
}

/// 세션 `id` 의 표시가 있는 결정 기록 가운데 `changed` 에 없는 것. 발행이 이미 커밋해 고치지 않으면 바뀐 문서로 보이지 않는다. 다른 사람이
/// 발행한 것은 이 세션이 열었다가 되돌린 것이라 뺀다.
pub fn untouched_decisions(ctx: &Ctx, records: &Records, id: u64, changed: &[String]) -> Result<Vec<String>, PmError> {
    let folder = format!("{}/", home_rel(&ctx.home, &decisions_dir(&ctx.home)));
    let marked = records.home_editing.iter().filter(|(path, holder)| *holder == id && path.strip_prefix(&folder).is_some_and(is_numbered) && !changed.contains(path));
    let me = user_name(&ctx.home, ctx.git, None)?;
    let mut found = Vec::new();
    for (path, _) in marked {
        let Some(text) = read_if_there(&ctx.home.root.join(path))? else { continue };
        // 머리말이 없거나 꼴이 틀리면 누구의 것인지 모르니 규칙이 보게 둔다.
        let author = parse_ticket_text(&text, path).ok().and_then(|(front, _)| front.get("author").and_then(Value::as_str).map(str::to_string));
        // `<사람>/<task>` 이고, task 를 모를 때 발행했으면 사람만 있다.
        let theirs = author.zip(me.as_ref()).is_some_and(|(author, me)| author.split('/').next() != Some(me.as_str()));
        if !theirs {
            found.push(path.clone());
        }
    }
    Ok(found)
}

/// 문서마다 규칙에 걸린 것.
pub fn doc_problems(ctx: &Ctx, paths: &[String]) -> Result<Vec<String>, PmError> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let shipped = match read_manifest(&ctx.home.root.join(MANIFEST)) {
        Ok(entries) => entries,
        Err(FsError::Io { error, .. }) if is_absent(&error) => Vec::new(),
        Err(error) => return Err(EngineError::from(error).into()),
    };
    let mut problems = Vec::new();
    for path in paths {
        let file = ctx.home.root.join(path);
        let (before, after) = (committed_text(ctx, Place::Home, &file)?, read_if_there(&file)?);
        // 줄 끝만 다른 것은 git 이 바뀐 것으로 치지 않는다.
        let after = after.map(|text| normalized_newlines(&text));
        let change = DocChange { path, before: before.as_deref(), after: after.as_deref() };
        problems.extend(doc_problem(&change, shipped.iter().any(|entry| entry.path == *path)));
    }
    Ok(problems)
}

/// 엔진이 방금 만든 문서에 세션 `id` 의 표시를 한다. 같은 경로에 남아 있던 옛 표시는 바꾼다.
pub fn mark_new_doc(ctx: &Ctx, records: &Records, id: u64, path: &str) -> Result<(), PmError> {
    let seen = records.home_editing.iter().find(|(marked, _)| marked == path).map(|(_, holder)| *holder);
    let target = EditTarget { slot: None, key: path.to_string(), seen };
    // 표시를 읽은 뒤에 다른 세션이 그 문서를 집었으면 그 세션의 것으로 둔다.
    mark_editing(&ctx.home, id, &[target])?.unwrap_or(());
    Ok(())
}

/// 문서 하나의 표시를 지운다.
pub fn clear_doc_mark(home: &Home, path: &str) -> Result<(), PmError> {
    edit_records(home, |records| {
        records.home_editing.retain(|(marked, _)| marked != path);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::home_at;
    use crate::tempdir::TempDir;

    /// 하위 폴더까지, 양식은 빼고, 이름의 날짜가 새것부터. 폴더가 없으면 비어 있다.
    #[test]
    fn spikes_are_listed_newest_first() {
        let dir = TempDir::new();
        let home = home_at(dir.path(), None, None).unwrap();
        assert!(spikes(&home).unwrap().is_empty());
        let top = spikes_dir(&home);
        std::fs::create_dir_all(top.join("web")).unwrap();
        for name in ["_template.md", "old-2026-01-02.md", "undated.md", "web/arch-2026-12-01.md", "note.txt"] {
            std::fs::write(top.join(name), "x").unwrap();
        }
        let names: Vec<String> = spikes(&home).unwrap().into_iter().map(|spike| spike.name).collect();
        assert_eq!(names, ["web/arch-2026-12-01", "old-2026-01-02", "undated"]);
    }
}
