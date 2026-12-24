//! 다음 훅이 그 하네스 세션의 모델에 넣을 글(담아 둔 글). 도구 호출 앞의 훅이 모델에 말할 길이 없는 하네스에서 쓴다.

use crate::fs::{append_atomic, exclusive_file_lock, is_absent, read_text, FsError, DEFAULT_LOCK_MODE};
use crate::paths::{display, session_notes_file};
use pm_core::exit::{EngineError, PmError};
use pm_core::home::Home;
use pm_pycompat::pyjson::{dumps, loads, JValue, JsonLayout};
use std::path::PathBuf;

/// 담는 것 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    Text(String),
    /// 대화가 찬 정도의 안내. 그 뒤에 압축이 끝났으면 옛말이라 꺼내지 않는다.
    Guidance(String),
    /// 압축이 끝났다는 표시.
    Compacted,
}

impl Note {
    fn to_line(&self) -> String {
        let (kind, text) = match self {
            Note::Text(text) => ("text", Some(text)),
            Note::Guidance(text) => ("guidance", Some(text)),
            Note::Compacted => ("compacted", None),
        };
        let mut pairs = vec![("kind".to_string(), JValue::Str(kind.into()))];
        pairs.extend(text.map(|text| ("text".to_string(), JValue::Str(text.clone()))));
        dumps(&JValue::Obj(pairs), JsonLayout::OneLine) + "\n"
    }

    fn from_line(line: &str) -> Option<Note> {
        let row = loads(line).ok()?;
        let text = || row.get("text").and_then(JValue::as_str).map(str::to_string);
        match row.get("kind").and_then(JValue::as_str)? {
            "text" => text().map(Note::Text),
            "guidance" => text().map(Note::Guidance),
            "compacted" => Some(Note::Compacted),
            _ => None,
        }
    }
}

/// 꺼낸 것(담은 차례). 마지막 압축 표시보다 앞의 `Guidance` 는 빠져 있다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Taken {
    pub compacted: bool,
    pub texts: Vec<String>,
}

fn lock_path(home: &Home, session: &str) -> PathBuf {
    session_notes_file(home, session).with_extension("notes.lock")
}

fn engine(error: PmError) -> EngineError {
    match error {
        PmError::Engine(error) => error,
        PmError::Reject(text) => EngineError::new("거절", text),
    }
}

/// 한 줄을 덧붙인다.
pub fn leave(home: &Home, session: &str, note: &Note) -> Result<(), EngineError> {
    exclusive_file_lock(&lock_path(home, session), DEFAULT_LOCK_MODE, || Ok(append_atomic(&session_notes_file(home, session), &note.to_line()).map_err(EngineError::from)?))
        .map_err(engine)
}

/// 모두 꺼내고 파일을 비운다. 담긴 것이 없으면 잠그지 않는다. 읽을 수 없는 줄이면 오류이고 글은 남는다. 지우지 않는 까닭: Windows 는
/// 다른 훅이 그 파일을 보는 동안 지운 이름을 잠깐 접근 거부로 답한다.
pub fn take(home: &Home, session: &str) -> Result<Taken, EngineError> {
    let path = session_notes_file(home, session);
    match std::fs::metadata(&path) {
        Ok(found) if found.len() > 0 => {}
        Ok(_) => return Ok(Taken::default()),
        Err(error) if is_absent(&error) => return Ok(Taken::default()),
        Err(error) => return Err(FsError::io(error, &path).into()),
    }
    exclusive_file_lock(&lock_path(home, session), DEFAULT_LOCK_MODE, || {
        let text = match read_text(&path) {
            Ok(text) => text,
            Err(FsError::Io { error, .. }) if is_absent(&error) => return Ok(Taken::default()),
            Err(error) => return Err(EngineError::from(error).into()),
        };
        let mut notes = Vec::new();
        for line in text.lines().filter(|line| !line.is_empty()) {
            notes.push(Note::from_line(line).ok_or_else(|| EngineError::new("형식 오류", format!("담아 둔 글을 읽을 수 없다: {}", display(&path))))?);
        }
        std::fs::OpenOptions::new().write(true).truncate(true).open(&path).map_err(|error| EngineError::from(FsError::io(error, &path)))?;
        let compacted = notes.iter().rposition(|note| *note == Note::Compacted);
        let texts = notes.into_iter().enumerate().filter_map(|(index, note)| match note {
            Note::Text(text) => Some(text),
            Note::Guidance(text) => compacted.is_none_or(|at| index > at).then_some(text),
            Note::Compacted => None,
        });
        Ok(Taken { compacted: compacted.is_some(), texts: texts.collect() })
    })
    .map_err(engine)
}
