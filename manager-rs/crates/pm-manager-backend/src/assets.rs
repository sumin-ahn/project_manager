//! 화면 산출물 표(이름 → 바이트). 서버는 이 표에 정확히 있는 이름만 낸다 — 폴더 목록, 퍼센트 풀기, 경로 거슬러 오르기가 없다.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// 표에 꼭 있어야 하는 이름(`/` 가 내는 파일).
pub(crate) const INDEX_NAME: &str = "index.html";
/// 표의 이름 구분자(OS 와 무관).
const NAME_SEPARATOR: &str = "/";
/// 확장자별 형. 표에 없는 확장자는 `OCTET_STREAM`.
const CONTENT_TYPES: [(&str, &str); 5] = [
    (".html", "text/html; charset=utf-8"),
    (".js", "text/javascript; charset=utf-8"),
    (".wasm", "application/wasm"),
    (".css", "text/css; charset=utf-8"),
    (".svg", "image/svg+xml"),
];
const OCTET_STREAM: &str = "application/octet-stream";

pub struct Assets {
    files: HashMap<String, Cow<'static, [u8]>>,
}

#[derive(Debug)]
pub enum AssetsError {
    /// 표에 `index.html` 이 없다. 값은 읽은 폴더(받은 표면 None).
    MissingIndex(Option<PathBuf>),
    /// 같은 이름이 두 번 왔다.
    Duplicate(String),
    /// 폴더 안 파일 이름이 UTF-8 이 아니다.
    NotUtf8Name(PathBuf),
    /// 폴더를 읽지 못했다.
    Io { path: PathBuf, error: std::io::Error },
}

impl fmt::Display for AssetsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AssetsError::MissingIndex(Some(folder)) => {
                write!(f, "화면 산출물 폴더에 {INDEX_NAME} 이 없다: {}", folder.display())
            }
            AssetsError::MissingIndex(None) => write!(f, "화면 산출물 표에 {INDEX_NAME} 이 없다"),
            AssetsError::Duplicate(name) => write!(f, "화면 산출물 표에 같은 이름이 둘이다: {name}"),
            AssetsError::NotUtf8Name(path) => write!(f, "화면 산출물 파일 이름이 UTF-8 이 아니다: {}", path.display()),
            AssetsError::Io { path, error } => write!(f, "화면 산출물을 읽지 못했다: {} ({error})", path.display()),
        }
    }
}

impl std::error::Error for AssetsError {}

impl Assets {
    /// 받은 표 그대로(실행 파일에 넣은 산출물). 이름은 `/` 로 이은 상대 경로이고 `index.html` 이 있어야 한다.
    pub fn from_files(files: Vec<(String, Cow<'static, [u8]>)>) -> Result<Assets, AssetsError> {
        Self::build(files, None)
    }

    /// 폴더 아래 모든 파일(링크는 따라간다). 이름은 폴더 기준 상대 경로를 `/` 로 이은 글이다.
    pub fn read_dir(dist: &Path) -> Result<Assets, AssetsError> {
        let mut files = Vec::new();
        collect(dist, "", &mut files)?;
        Self::build(files, Some(dist.to_path_buf()))
    }

    fn build(files: Vec<(String, Cow<'static, [u8]>)>, folder: Option<PathBuf>) -> Result<Assets, AssetsError> {
        let mut table = HashMap::new();
        for (name, bytes) in files {
            if table.contains_key(&name) {
                return Err(AssetsError::Duplicate(name));
            }
            table.insert(name, bytes);
        }
        if !table.contains_key(INDEX_NAME) {
            return Err(AssetsError::MissingIndex(folder));
        }
        Ok(Assets { files: table })
    }

    /// 요청 길(질의를 뗀 글)의 파일과 형. `/` 는 `index.html`, 그 밖은 첫 `/` 를 뗀 이름이 표에 정확히 있을 때만.
    pub(crate) fn lookup(&self, path: &str) -> Option<(&[u8], &'static str)> {
        let name = if path == NAME_SEPARATOR { INDEX_NAME } else { path.strip_prefix(NAME_SEPARATOR)? };
        self.files.get(name).map(|bytes| (bytes.as_ref(), content_type(name)))
    }
}

/// 이름의 확장자로 정한 형.
pub(crate) fn content_type(name: &str) -> &'static str {
    CONTENT_TYPES.iter().find(|(extension, _)| name.ends_with(extension)).map_or(OCTET_STREAM, |(_, kind)| kind)
}

fn collect(folder: &Path, prefix: &str, files: &mut Vec<(String, Cow<'static, [u8]>)>) -> Result<(), AssetsError> {
    let io = |path: &Path, error| AssetsError::Io { path: path.to_path_buf(), error };
    for entry in std::fs::read_dir(folder).map_err(|error| io(folder, error))? {
        let path = entry.map_err(|error| io(folder, error))?.path();
        let file_name = path.file_name().map(|name| name.to_os_string()).unwrap_or_default();
        let name = file_name.to_str().ok_or_else(|| AssetsError::NotUtf8Name(path.clone()))?;
        let name = format!("{prefix}{name}");
        let metadata = std::fs::metadata(&path).map_err(|error| io(&path, error))?;
        if metadata.is_dir() {
            collect(&path, &format!("{name}{NAME_SEPARATOR}"), files)?;
        } else {
            let bytes = std::fs::read(&path).map_err(|error| io(&path, error))?;
            files.push((name, Cow::Owned(bytes)));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(names: &[&'static str]) -> Result<Assets, AssetsError> {
        Assets::from_files(names.iter().map(|name| (name.to_string(), Cow::Borrowed(name.as_bytes()))).collect())
    }

    /// 서버가 내는 것은 받은 표가 전부다 (Python `test_the_screen_bundle_is_what_the_server_serves`).
    #[test]
    fn the_screen_bundle_is_what_the_server_serves() {
        let assets = table(&["index.html", "assets/app.js"]).expect("표");
        assert_eq!(assets.lookup("/"), Some((&b"index.html"[..], "text/html; charset=utf-8")));
        assert_eq!(assets.lookup("/assets/app.js"), Some((&b"assets/app.js"[..], "text/javascript; charset=utf-8")));
        for path in ["/assets/", "/assets", "/missing", "/../index.html", "/%69ndex.html", "index.html", ""] {
            assert_eq!(assets.lookup(path), None, "{path}");
        }
    }

    #[test]
    fn a_table_without_index_html_is_refused() {
        assert!(matches!(table(&["app.js"]), Err(AssetsError::MissingIndex(None))));
        assert!(matches!(table(&["index.html", "index.html"]), Err(AssetsError::Duplicate(_))));
    }

    #[test]
    fn a_folder_is_read_with_slash_names_and_needs_index_html() {
        let root = std::env::temp_dir().join(format!("pm-manager-backend-assets-{}", std::process::id()));
        std::fs::create_dir_all(root.join("dist/assets/deep")).expect("폴더");
        std::fs::write(root.join("dist/index.html"), "<html>").expect("파일");
        std::fs::write(root.join("dist/assets/deep/app.wasm"), b"\0asm").expect("파일");
        std::fs::create_dir_all(root.join("empty")).expect("폴더");
        let read = Assets::read_dir(&root.join("dist"));
        let missing = Assets::read_dir(&root.join("empty"));
        let absent = Assets::read_dir(&root.join("absent"));
        std::fs::remove_dir_all(&root).expect("정리");
        let assets = read.expect("표");
        assert_eq!(assets.lookup("/assets/deep/app.wasm"), Some((&b"\0asm"[..], "application/wasm")));
        assert!(matches!(missing, Err(AssetsError::MissingIndex(Some(_)))));
        assert!(matches!(absent, Err(AssetsError::Io { .. })));
    }

    #[test]
    fn the_content_type_follows_the_extension_table() {
        let cases = [
            ("a.html", "text/html; charset=utf-8"),
            ("a.js", "text/javascript; charset=utf-8"),
            ("a.wasm", "application/wasm"),
            ("a.css", "text/css; charset=utf-8"),
            ("a.svg", "image/svg+xml"),
            ("a.png", "application/octet-stream"),
            ("a.json", "application/octet-stream"),
            ("noext", "application/octet-stream"),
        ];
        for (name, kind) in cases {
            assert_eq!(content_type(name), kind, "{name}");
        }
    }
}
