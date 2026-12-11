//! 명령 하나의 티켓 머리말 기억 — 파일마다 한 번 읽고, 훑기마다 Python 과 같은 경고 줄을 다시 낸다.
//!
//! Python `lint` 는 티켓 폴더를 여섯 번 훑고(`_all_tickets` 넷, 본문의 `open`·`claimed`, 구 역할 절의 상태 다섯과 `.drafts`)
//! 그때마다 읽지 못한 티켓의 경고 줄을 표준 오류에 다시 쓴다. 여기서는 판정(`soft_judgment`)을 경로마다 기억하고, 훑기를
//! 부를 때마다 그 훑기의 폴더 차례와 이름 순서대로 경고 글을 다시 쓴다. 출력 바이트는 같고 읽기는 파일당 한 번이다.

use crate::out::Out;
use crate::paths::tickets_dir;
use crate::ticket_store::{soft_judgment, sorted_glob};
use pm_core::exit::EngineError;
use pm_core::home::Home;
use pm_pycompat::pyyaml::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

const TICKET_GLOB: &str = "T-*.md";

/// 읽은 티켓 하나.
#[derive(Debug, Clone)]
pub struct Scanned {
    pub status: String,
    pub path: PathBuf,
    pub fm: Value,
    pub body: String,
}

impl Scanned {
    /// 파일 이름(`p.name`).
    pub fn file_name(&self) -> String {
        self.path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

/// 명령 하나의 티켓 판정 기억.
pub struct TicketScan<'a> {
    home: &'a Home,
    out: &'a Out,
    judged: RefCell<HashMap<PathBuf, Result<(Value, String), String>>>,
}

impl<'a> TicketScan<'a> {
    pub fn new(home: &'a Home, out: &'a Out) -> TicketScan<'a> {
        TicketScan { home, out, judged: RefCell::new(HashMap::new()) }
    }

    /// `statuses` 폴더(tickets 아래, `.drafts` 포함)를 차례대로, 폴더마다 이름 순서로 훑는다. 읽지 못한 티켓은 경고 줄을
    /// 쓰고 뺀다.
    pub fn scan(&self, statuses: &[&str]) -> Result<Vec<Scanned>, EngineError> {
        let mut found = Vec::new();
        for status in statuses {
            for path in sorted_glob(&tickets_dir(self.home).join(status), TICKET_GLOB)? {
                let judgment = self
                    .judged
                    .borrow_mut()
                    .entry(path.clone())
                    .or_insert_with(|| soft_judgment(self.home, &path))
                    .clone();
                match judgment {
                    Ok((fm, body)) => found.push(Scanned { status: status.to_string(), path, fm, body }),
                    Err(warning) => self.out.err_line(&warning),
                }
            }
        }
        Ok(found)
    }
}
