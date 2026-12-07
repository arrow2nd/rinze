const HIRAGANA_TO_KATAKANA: u32 = 0x60;
const FULLWIDTH_ASCII_OFFSET: u32 = 0xFEE0;

pub(crate) fn katakana(hiragana: &str) -> String {
    hiragana.chars().map(katakana_char).collect()
}

fn katakana_char(c: char) -> char {
    match c {
        'ぁ'..='ゖ' | 'ゝ' | 'ゞ' => {
            char::from_u32(c as u32 + HIRAGANA_TO_KATAKANA).unwrap_or(c)
        }
        _ => c,
    }
}

pub(crate) fn halfwidth_katakana(kana: &str) -> String {
    let mut out = String::with_capacity(kana.len());
    for c in kana.chars().map(katakana_char) {
        if let Some(half) = halfwidth_char(c) {
            out.push_str(half);
        } else {
            out.push(fullwidth_ascii_to_ascii(c).unwrap_or(c));
        }
    }
    out
}

fn fullwidth_ascii_to_ascii(c: char) -> Option<char> {
    matches!(c, '！'..='～')
        .then(|| char::from_u32(c as u32 - FULLWIDTH_ASCII_OFFSET))
        .flatten()
}

fn halfwidth_char(c: char) -> Option<&'static str> {
    if ('ァ'..='ヶ').contains(&c) {
        return Some(KATAKANA_HALFWIDTH[(c as u32 - 'ァ' as u32) as usize]);
    }
    match c {
        '。' => Some("｡"),
        '「' => Some("｢"),
        '」' => Some("｣"),
        '、' => Some("､"),
        '・' => Some("･"),
        'ー' => Some("ｰ"),
        '゛' => Some("ﾞ"),
        '゜' => Some("ﾟ"),
        '〜' => Some("~"),
        _ => None,
    }
}

// U+30A1 ('ァ') ..= U+30F6 ('ヶ') の連続 86 文字
#[rustfmt::skip]
const KATAKANA_HALFWIDTH: [&str; 86] = [
    "ｧ", "ｱ", "ｨ", "ｲ", "ｩ", "ｳ", "ｪ", "ｴ", "ｫ", "ｵ",
    "ｶ", "ｶﾞ", "ｷ", "ｷﾞ", "ｸ", "ｸﾞ", "ｹ", "ｹﾞ", "ｺ", "ｺﾞ",
    "ｻ", "ｻﾞ", "ｼ", "ｼﾞ", "ｽ", "ｽﾞ", "ｾ", "ｾﾞ", "ｿ", "ｿﾞ",
    "ﾀ", "ﾀﾞ", "ﾁ", "ﾁﾞ", "ｯ", "ﾂ", "ﾂﾞ", "ﾃ", "ﾃﾞ", "ﾄ", "ﾄﾞ",
    "ﾅ", "ﾆ", "ﾇ", "ﾈ", "ﾉ",
    "ﾊ", "ﾊﾞ", "ﾊﾟ", "ﾋ", "ﾋﾞ", "ﾋﾟ", "ﾌ", "ﾌﾞ", "ﾌﾟ",
    "ﾍ", "ﾍﾞ", "ﾍﾟ", "ﾎ", "ﾎﾞ", "ﾎﾟ",
    "ﾏ", "ﾐ", "ﾑ", "ﾒ", "ﾓ",
    "ｬ", "ﾔ", "ｭ", "ﾕ", "ｮ", "ﾖ",
    "ﾗ", "ﾘ", "ﾙ", "ﾚ", "ﾛ",
    "ﾜ", "ﾜ", "ｲ", "ｴ", "ｦ", "ﾝ",
    "ｳﾞ", "ｶ", "ｹ",
];

// ddskk の `skk-jisx0208-latin-vector` の既定値と同じ表。`"` `'` `-` `` ` `` `~` は ASCII の全角形ではない文字になる。
#[rustfmt::skip]
const FULLWIDTH_LATIN: [char; 95] = [
    '　', '！', '”', '＃', '＄', '％', '＆', '’', '（', '）', '＊', '＋', '，', '−', '．', '／',
    '０', '１', '２', '３', '４', '５', '６', '７', '８', '９', '：', '；', '＜', '＝', '＞', '？',
    '＠', 'Ａ', 'Ｂ', 'Ｃ', 'Ｄ', 'Ｅ', 'Ｆ', 'Ｇ', 'Ｈ', 'Ｉ', 'Ｊ', 'Ｋ', 'Ｌ', 'Ｍ', 'Ｎ', 'Ｏ',
    'Ｐ', 'Ｑ', 'Ｒ', 'Ｓ', 'Ｔ', 'Ｕ', 'Ｖ', 'Ｗ', 'Ｘ', 'Ｙ', 'Ｚ', '［', '＼', '］', '＾', '＿',
    '‘', 'ａ', 'ｂ', 'ｃ', 'ｄ', 'ｅ', 'ｆ', 'ｇ', 'ｈ', 'ｉ', 'ｊ', 'ｋ', 'ｌ', 'ｍ', 'ｎ', 'ｏ',
    'ｐ', 'ｑ', 'ｒ', 'ｓ', 'ｔ', 'ｕ', 'ｖ', 'ｗ', 'ｘ', 'ｙ', 'ｚ', '｛', '｜', '｝', '〜',
];

pub(crate) fn fullwidth_latin(c: char) -> Option<char> {
    let index = (c as u32).checked_sub(' ' as u32)? as usize;
    FULLWIDTH_LATIN.get(index).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ひらがなをカタカナにする() {
        assert_eq!(katakana("ゔぁいおりん、ゕゖ"), "ヴァイオリン、ヵヶ");
        assert_eq!(katakana("漢字かな1"), "漢字カナ1");
    }

    #[test]
    fn 半角カナの濁点と半濁点は2文字になる() {
        assert_eq!(halfwidth_katakana("がっぱゔ"), "ｶﾞｯﾊﾟｳﾞ");
        assert_eq!(halfwidth_katakana("カタカナ"), "ｶﾀｶﾅ");
        assert_eq!(halfwidth_katakana("「らーめん」、。"), "｢ﾗｰﾒﾝ｣､｡");
        assert_eq!(
            halfwidth_katakana("？！：；1〜※"),
            "?!:;1~※",
            "全角の英数記号と「〜」は半角にし、対応の無い文字はそのまま"
        );
    }

    #[test]
    fn 全角英字はddskkの表に従う() {
        let typed: String = "Ab1 -~\"".chars().filter_map(fullwidth_latin).collect();
        assert_eq!(typed, "Ａｂ１　−〜”");
        assert_eq!(fullwidth_latin('\u{7f}'), None);
        assert_eq!(fullwidth_latin('あ'), None);
    }
}
