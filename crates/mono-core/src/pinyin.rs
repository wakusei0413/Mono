//! Finding Chinese text by its pinyin.

use pinyin::ToPinyin as _;

/// `text` spelled in lower-case pinyin, in full and as initials (`zhoujielun`
/// and `zjl`). Other characters stay, without spaces.
pub fn pinyin_keys(text: &str) -> (String, String) {
    let mut full = String::with_capacity(text.len() * 2);
    let mut initials = String::with_capacity(text.len());
    for ch in text.chars() {
        if let Some(py) = ch.to_pinyin() {
            let plain = py.plain();
            full.push_str(plain);
            if let Some(first) = plain.chars().next() {
                initials.push(first);
            }
        } else if !ch.is_whitespace() {
            for lc in ch.to_lowercase() {
                full.push(lc);
                initials.push(lc);
            }
        }
    }
    (full, initials)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spells_chinese_and_keeps_the_rest() {
        assert_eq!(
            pinyin_keys("周杰伦 Live"),
            ("zhoujielunlive".into(), "zjllive".into())
        );
    }
}
