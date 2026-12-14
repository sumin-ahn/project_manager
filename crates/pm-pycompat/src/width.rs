//! 터미널 표시 폭 (Python `infra/console.py` 의 `_display_width`·`_pad_display`, Python 3.12 `unicodedata` 15.0.0).
//!
//! 폭 갈래 표(`width_table.rs`)는 `tools/twoway/gen_width_table.py` 가 만든다. console 폭은 결합 글자(결합 등급 0 아님)가 0,
//! 그 밖의 넓은 글자(east_asian_width W·F)가 2, 나머지가 1 이다. local_conf 폭(키 표, Python `cli/local_conf._display_width`)은
//! 넓은 글자가 2, 나머지가 1 이다(결합 글자를 빼지 않는다).

use crate::width_table::WIDTH_CLASSES;

/// 결합 등급이 0 이 아닌 글자(`unicodedata.combining(ch) != 0`).
pub const COMBINING: u8 = 1;
/// east_asian_width 가 W 또는 F 인 글자.
pub const WIDE: u8 = 2;

/// 글자의 폭 갈래 비트(`COMBINING`·`WIDE`). 표에 없으면 0.
pub fn width_class(c: char) -> u8 {
    let code = u32::from(c);
    match WIDTH_CLASSES.binary_search_by(|&(start, end, _)| {
        if end < code {
            std::cmp::Ordering::Less
        } else if start > code {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    }) {
        Ok(index) => WIDTH_CLASSES[index].2,
        Err(_) => 0,
    }
}

/// console 폭 한 글자(결합 0, 넓음 2, 그 밖 1).
pub fn char_width(c: char) -> usize {
    let class = width_class(c);
    if class & COMBINING != 0 {
        0
    } else if class & WIDE != 0 {
        2
    } else {
        1
    }
}

/// Python `_display_width(text)`.
pub fn display_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// Python `_pad_display(text, width)` — 표시 폭이 모자란 만큼 오른쪽에 공백을 붙인다(넘치면 그대로).
pub fn pad_display(text: &str, width: usize) -> String {
    let mut padded = text.to_string();
    padded.push_str(&" ".repeat(width.saturating_sub(display_width(text))));
    padded
}

/// local_conf 폭 한 글자(`WIDE` 비트면 2, 그 밖 1 — 결합이면서 넓은 글자도 2).
pub fn local_conf_width(c: char) -> usize {
    if width_class(c) & WIDE != 0 {
        2
    } else {
        1
    }
}

/// Python `local_conf._display_width(text)`.
pub fn local_conf_display_width(text: &str) -> usize {
    text.chars().map(local_conf_width).sum()
}

#[cfg(test)]
mod tests {
    //! Python `test_display_width_counts_wide_chars_as_two` 와 설계 8.3절의 글자들.
    use super::*;

    #[test]
    fn console_width_of_chosen_characters() {
        for (code, want) in [
            (0x41, 1),
            (0x300, 0),
            (0x3099, 0),
            (0x302A, 0),
            (0xAC00, 2),
            (0xFF01, 2),
            (0x1F600, 2),
            (0x1F1E6, 1),
            (0xE0001, 1),
        ] {
            assert_eq!(char_width(char::from_u32(code).unwrap()), want, "U+{code:04X}");
        }
        // 결합이면서 넓은 글자는 console 폭 0 이고 갈래에는 두 비트가 다 있다(R3-06 local_conf 폭은 WIDE 만 본다).
        assert_eq!(width_class('\u{302A}'), COMBINING | WIDE);
        // local_conf 폭은 결합 글자를 빼지 않는다(U+0300 1, U+302A 2).
        for (code, want) in [(0x41, 1), (0x300, 1), (0x302A, 2), (0xAC00, 2), (0x1F1E6, 1)] {
            assert_eq!(local_conf_width(char::from_u32(code).unwrap()), want, "U+{code:04X}");
        }
        assert_eq!(local_conf_display_width("기본값a\u{300}"), 8);
    }

    /// `test_display_width_counts_wide_chars_as_two` — 전각 2칸·반각 1칸, 채우기도 같은 기준.
    #[test]
    fn display_width_counts_wide_chars_as_two() {
        assert_eq!(display_width("한글a"), 5);
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width(""), 0);
        assert_eq!(pad_display("한", 4), "한  ");
        assert_eq!(pad_display("한글한", 4), "한글한");
    }
}
