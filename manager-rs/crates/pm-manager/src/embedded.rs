//! 실행 파일에 넣은 화면 산출물 표(build.rs 산출). 뒤쪽 서버의 정적 파일 표로만 쓴다.

include!(concat!(env!("OUT_DIR"), "/ui_files.rs"));

#[cfg(test)]
mod tests {
    use super::FILES;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn read_folder(folder: &Path, prefix: &str, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(folder).expect("화면 산출물 폴더") {
            let path = entry.expect("항목").path();
            let name = format!("{prefix}{}", path.file_name().and_then(|name| name.to_str()).expect("UTF-8 이름"));
            if path.is_dir() {
                read_folder(&path, &format!("{name}/"), out);
            } else {
                out.insert(name, std::fs::read(&path).expect("파일"));
            }
        }
    }

    /// 표가 빌드 때의 `manager-rs/target/ui-dist` 와 이름·바이트로 같고 `index.html` 이 있다.
    #[test]
    fn the_embedded_table_is_the_screen_folder_byte_for_byte() {
        let dist = ["..", "..", "target", "ui-dist"].iter().fold(PathBuf::from(env!("CARGO_MANIFEST_DIR")), |path, part| path.join(part));
        let mut folder = BTreeMap::new();
        read_folder(&dist, "", &mut folder);
        let table: BTreeMap<String, Vec<u8>> = FILES.iter().map(|(name, bytes)| (name.to_string(), bytes.to_vec())).collect();
        assert_eq!(table.len(), FILES.len(), "같은 이름이 둘이다");
        assert_eq!(table.keys().collect::<Vec<_>>(), folder.keys().collect::<Vec<_>>());
        for (name, bytes) in &folder {
            assert!(table[name] == *bytes, "바이트가 다르다: {name}");
        }
        assert!(table.contains_key("index.html"));
        assert!(FILES.windows(2).all(|pair| pair[0].0 < pair[1].0), "이름 순이 아니다");
    }
}
