//! 表記の違いを無視して照合するための正規化。

use std::borrow::Cow;
use unicode_normalization::UnicodeNormalization;

/// 照合用の表記への変換。
///
/// 大文字と小文字、全角と半角、ひらがなとカタカナの違いをなくした文字列を返す。
pub fn normalize(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        return if text.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(text.to_ascii_lowercase())
        } else {
            Cow::Borrowed(text)
        };
    }
    let folded: String = text
        .nfkc()
        .flat_map(char::to_lowercase)
        .map(hiragana_to_katakana)
        .collect();
    if folded == text {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(folded)
    }
}

/// ひらがな 1 文字のカタカナへの変換。
fn hiragana_to_katakana(c: char) -> char {
    match c {
        'ぁ'..='ゖ' | 'ゝ' | 'ゞ' => char::from_u32(c as u32 + 0x60).unwrap_or(c),
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnd_2_ignores_case_width_and_kana() {
        assert_eq!(normalize("README.md"), "readme.md");
        assert_eq!(normalize("ＡＢＣ１２３"), "abc123");
        assert_eq!(normalize("みつもり"), normalize("ミツモリ"));
        assert_eq!(normalize("ﾐﾂﾓﾘ"), normalize("ミツモリ"));
        assert_eq!(normalize("ｶﾞｲﾄﾞ"), normalize("がいど"));
    }

    #[test]
    fn fnd_2_ignores_decomposed_marks() {
        assert_eq!(normalize("カ\u{3099}イト\u{3099}"), normalize("ガイド"));
    }
}
