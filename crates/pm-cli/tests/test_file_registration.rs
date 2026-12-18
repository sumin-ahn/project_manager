//! 통합 시험 등록 확인(T-1169). 엔진 crate 는 `autotests = false` 라 `Cargo.toml` 의 `[[test]]` 뿌리 파일(`tests/it.rs` 등)과 뿌리
//! 파일의 `mod` 줄이 가리키는 파일만 빌드하고, `mod` 줄을 더하지 않은 시험 파일은 경고 없이 빠진다. `crates/` 아래 crate 마다
//! `tests/` 바로 아래 `.rs` 파일이 모두 그 둘 가운데 하나인지 본다. 도우미 폴더(`tests/<폴더>/`)와 `.rs` 가 아닌 파일은 보지 않는다.

use pm_pycompat::pyjson::JValue;
use pm_pycompat::pytomllib;
use std::collections::BTreeSet;
use std::path::Path;

/// 뿌리 파일 글에서 `mod <이름>;` 줄이 가리키는 파일(`tests/` 기준). 줄 머리의 속성 `#[…]` 는 건너뛰고, 그 가운데
/// `#[path = "…"]` 가 있으면 다음 `mod` 줄의 파일은 그 경로다.
fn declared_files(root: &str) -> Vec<String> {
    let mut files = Vec::new();
    let mut path = None;
    for line in root.lines() {
        let mut rest = line.trim();
        while let Some(attribute) = rest.strip_prefix("#[") {
            let Some(end) = attribute.find(']') else { break };
            if let Some(value) = attribute[..end].strip_prefix("path").map(str::trim_start).and_then(|value| value.strip_prefix('=')) {
                path = Some(value.trim().trim_matches('"').to_string());
            }
            rest = attribute[end + 1..].trim_start();
        }
        let rest = rest.strip_prefix("pub(crate) ").or_else(|| rest.strip_prefix("pub ")).unwrap_or(rest);
        let Some((name, _)) = rest.strip_prefix("mod ").and_then(|rest| rest.split_once(';')) else { continue };
        files.push(path.take().unwrap_or_else(|| format!("{}.rs", name.trim())));
    }
    files
}

#[test]
fn every_test_file_is_registered() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut names: Vec<_> = std::fs::read_dir(crates).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    names.sort();
    let mut unregistered = Vec::new();
    for name in names {
        let tests = crates.join(&name).join("tests");
        if !tests.is_dir() {
            continue;
        }
        let manifest = pytomllib::loads(&std::fs::read_to_string(crates.join(&name).join("Cargo.toml")).unwrap()).unwrap();
        let roots: Vec<String> = match manifest.get("test") {
            Some(JValue::Arr(targets)) => {
                targets.iter().filter_map(|target| target.get("path")?.as_str()?.strip_prefix("tests/").map(str::to_string)).collect()
            }
            _ => Vec::new(),
        };
        let mut registered: BTreeSet<String> = roots.iter().cloned().collect();
        for root in &roots {
            registered.extend(declared_files(&std::fs::read_to_string(tests.join(root)).unwrap()));
        }
        let mut files: Vec<String> = std::fs::read_dir(&tests)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file() && path.extension().is_some_and(|extension| extension == "rs"))
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        files.sort();
        let name = name.to_string_lossy();
        unregistered.extend(files.iter().filter(|file| !registered.contains(*file)).map(|file| format!("crates/{name}/tests/{file}")));
    }
    assert!(unregistered.is_empty(), "빌드되지 않는 시험 파일(그 crate 의 tests/it.rs 에 `mod <파일 이름>;` 을 더한다):\n{}", unregistered.join("\n"));
}
