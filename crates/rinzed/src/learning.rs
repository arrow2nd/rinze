//! 確定した候補への加点 (学習)。zenz の点数と履歴だけを受け取る純粋な関数にしてある。
//!
//! 見出しごとに、選び直した候補 (最初に出た候補でなかったもの) とそのときの左文脈の末尾を記録し、
//! 同じ左文脈で再変換したときは強く加点して先頭に出し、文脈が一致しないときは最後に選び直した候補だけに控えめに加点する。

/// 1 つの見出しで確定したことのある候補。
/// `context` は正規化済みの左文脈末尾、`last` は最後に確定した時刻 (UNIX 時刻のミリ秒)、
/// `learned` は最初の候補以外を選び直して確定したか (true のものだけを変換順位の加点に使う)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub word: String,
    pub context: String,
    pub last: u64,
    pub learned: bool,
}

/// 左文脈が履歴と一致したときの加点 (nat)。同じ文脈で選び直した候補を先頭に出す。
pub const CONTEXT_MATCH: f64 = 8.0;
/// 左文脈があるときの汎用加点 (nat)。これより僅差の候補だけを入れ替える。
pub const WITH_CONTEXT: f64 = 0.75;
/// 左文脈が空のときの加点 (nat)。zenz に手がかりが無いので、履歴を強く効かせる。
pub const WITHOUT_CONTEXT: f64 = 3.0;
/// 履歴に保存する左文脈の最大文字数 (末尾から切り出す)。
pub const MAX_CONTEXT_CHARS: usize = 8;
const MAX_CHOICES_PER_KEY: usize = 64;

/// 履歴の保存・照合に使う左文脈を正規化する。
/// 制御文字を除いて末尾の空白を取り、末尾の最大 [`MAX_CONTEXT_CHARS`] 文字を返す。
pub fn normalize_context(left_context: &str) -> String {
    let mut tail = ['\0'; MAX_CONTEXT_CHARS];
    let mut count = 0;
    let mut seen_non_ws = false;
    for c in left_context.chars().rev() {
        if c.is_control() {
            continue;
        }
        if !seen_non_ws {
            if c.is_whitespace() {
                continue;
            }
            seen_non_ws = true;
        }
        tail[count] = c;
        count += 1;
        if count == MAX_CONTEXT_CHARS {
            break;
        }
    }
    let mut out = String::with_capacity(count * 3);
    for &c in tail[..count].iter().rev() {
        out.push(c);
    }
    out
}

fn is_hiragana(c: char) -> bool {
    matches!(c, 'ぁ'..='ゖ' | 'ー')
}

/// 保存した左文脈と現在の左文脈の共通末尾長を返す。
/// 助詞 1〜2 文字だけでの誤爆を避けるため、3 文字以上、または非ひらがなを含む 2 文字以上の一致だけを認める。
pub(crate) fn matched_suffix_len(saved: &str, current: &str) -> Option<usize> {
    if saved.is_empty() || current.is_empty() {
        return None;
    }
    let mut len = 0;
    let mut has_non_hiragana = false;
    for (a, b) in saved.chars().rev().zip(current.chars().rev()) {
        if a != b {
            break;
        }
        len += 1;
        if !is_hiragana(a) {
            has_non_hiragana = true;
        }
    }
    if len >= 3 || (len >= 2 && has_non_hiragana) {
        Some(len)
    } else {
        None
    }
}

/// 加点対象となる唯一の候補とその加点を返す。
/// 左文脈が一致する履歴があれば最長一致・最新の 1 件だけに [`CONTEXT_MATCH`] を、
/// 一致する履歴が無ければ見出し全体で最後に選び直した 1 件だけに汎用加点を返す。
pub fn winner<'a>(choices: &'a [Choice], left_context: &str) -> Option<(&'a str, f64)> {
    if choices.is_empty() {
        return None;
    }
    let current = normalize_context(left_context);
    if !current.is_empty()
        && let Some((_, _, matched)) = choices
            .iter()
            .filter(|c| c.learned)
            .filter_map(|c| matched_suffix_len(&c.context, &current).map(|len| (len, c.last, c)))
            .max_by_key(|&(len, last, _)| (len, last))
    {
        return Some((matched.word.as_str(), CONTEXT_MATCH));
    }

    let latest = choices
        .iter()
        .filter(|c| c.learned)
        .max_by_key(|c| c.last)?;
    let boost = if current.is_empty() {
        WITHOUT_CONTEXT
    } else {
        WITH_CONTEXT
    };
    Some((latest.word.as_str(), boost))
}

/// `word` への加点。
/// 左文脈が一致する履歴があれば最長一致・最新の 1 件だけに [`CONTEXT_MATCH`] を加点し、
/// 一致する履歴が無ければ見出し全体で最後に選び直した 1 件だけに汎用加点を行う。
pub fn bonus(choices: &[Choice], word: &str, left_context: &str) -> f64 {
    winner(choices, left_context)
        .filter(|&(w, _)| w == word)
        .map_or(0.0, |(_, b)| b)
}

/// `scores` は `words` と同じ順の点数。点数と加点の和の大きい順に並べ、同点なら元の順を保つ。
pub fn rank(words: Vec<String>, scores: &[f64], bonus: impl Fn(&str) -> f64) -> Vec<String> {
    let mut scored: Vec<(String, f64)> = words
        .into_iter()
        .zip(scores)
        .map(|(word, score)| {
            let total = score + bonus(&word);
            (word, total)
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored.into_iter().map(|(word, _)| word).collect()
}

/// 時刻が前後しても (別の rinzed の記録と合わせるときなど)、新しいほうを残す。
pub fn record(choices: &mut Vec<Choice>, word: &str, left_context: &str, at: u64) {
    record_with_kind(choices, word, left_context, at, true);
}

/// `learned` が true なら選び直し履歴 (ランキング加点対象)、false なら予測専用の確定履歴として記録する。
pub fn record_with_kind(
    choices: &mut Vec<Choice>,
    word: &str,
    left_context: &str,
    at: u64,
    learned: bool,
) {
    let context = normalize_context(left_context);
    match choices
        .iter_mut()
        .find(|c| c.word == word && c.context == context)
    {
        Some(choice) => {
            choice.last = choice.last.max(at);
            choice.learned |= learned;
        }
        None => {
            choices.push(Choice {
                word: word.to_string(),
                context,
                last: at,
                learned,
            });
            if choices.len() > MAX_CHOICES_PER_KEY
                && let Some((oldest, _)) = choices.iter().enumerate().min_by_key(|(_, c)| c.last)
            {
                choices.remove(oldest);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history(entries: &[(&str, &str, u64)]) -> Vec<Choice> {
        let mut choices = Vec::new();
        for (word, context, at) in entries {
            record(&mut choices, word, context, *at);
        }
        choices
    }

    fn ranked(scores: &[(&str, f64)], choices: &[Choice], left: &str) -> Vec<String> {
        let words = scores.iter().map(|(w, _)| w.to_string()).collect();
        let scores: Vec<f64> = scores.iter().map(|(_, s)| *s).collect();
        rank(words, &scores, |w| bonus(choices, w, left))
    }

    #[test]
    fn 履歴が無ければ点数の順に並べる() {
        assert_eq!(
            ranked(
                &[("会", -3.0), ("和", -1.0), ("合", -2.0)],
                &[],
                "マヨネーズを"
            ),
            ["和", "合", "会"]
        );
    }

    #[test]
    fn 僅差なら選び直した候補が上がり_点差が大きければ文脈が勝つ() {
        let chose = history(&[("浩", "", 1)]);
        assert_eq!(
            ranked(&[("博", -5.0), ("浩", -5.5)], &chose, "友達の")[0],
            "浩"
        );
        assert_eq!(
            ranked(&[("博", -5.0), ("浩", -6.0)], &chose, "友達の")[0],
            "博",
            "文脈が一致しないときの加点は 1 nat に届かない"
        );
        assert_eq!(
            ranked(&[("博", -5.0), ("浩", -7.5)], &chose, "")[0],
            "浩",
            "左文脈が無ければ加点を大きくする"
        );
        assert_eq!(
            ranked(&[("博", -5.0), ("浩", -8.5)], &chose, " ")[0],
            "博",
            "空白だけの左文脈も文脈なしとして扱い、それでも点差が大きければ zenz の順"
        );
    }

    #[test]
    fn 同じ左文脈では強く加点し_前文の変化や末尾空白も許容する() {
        let chose = history(&[("浩", "佐藤", 1)]);
        assert_eq!(bonus(&chose, "浩", "佐藤"), CONTEXT_MATCH);
        assert_eq!(bonus(&chose, "浩", "佐藤 "), CONTEXT_MATCH);
        assert_eq!(bonus(&chose, "浩", "昨日、佐藤"), CONTEXT_MATCH);
        assert_eq!(
            ranked(&[("ヒロシ", -2.0), ("浩", -5.0)], &chose, "明日は佐藤")[0],
            "浩"
        );
        assert_eq!(
            bonus(&chose, "浩", "田中"),
            WITH_CONTEXT,
            "別の苗字では汎用加点に留める"
        );
    }

    #[test]
    fn 同じ左文脈で選び直すと新しい候補に切り替わる() {
        let chose = history(&[("浩", "佐藤", 1), ("宏", "佐藤", 2)]);
        assert_eq!(bonus(&chose, "宏", "佐藤"), CONTEXT_MATCH);
        assert_eq!(bonus(&chose, "浩", "佐藤"), 0.0);
        // 別の苗字で選び直しても、元の苗字の記憶は残る
        let with_other = history(&[("浩", "佐藤", 1), ("宏", "田中", 2)]);
        assert_eq!(bonus(&with_other, "浩", "佐藤"), CONTEXT_MATCH);
        assert_eq!(bonus(&with_other, "宏", "田中"), CONTEXT_MATCH);
    }

    #[test]
    fn ひらがな2文字だけの共通末尾では文脈一致とみなさない() {
        let chose = history(&[("鑑賞", "映画では", 1)]);
        assert_eq!(
            bonus(&chose, "鑑賞", "家では"),
            WITH_CONTEXT,
            "「では」の 2 文字一致では強く加点しない"
        );
        let hiragana3 = history(&[("合", "これで", 1)]);
        assert_eq!(
            bonus(&hiragana3, "合", "これで"),
            CONTEXT_MATCH,
            "ひらがなでも 3 文字以上一致すれば文脈一致"
        );
    }

    #[test]
    fn 最後に選び直した候補だけに加点する() {
        let chose = history(&[("浩", "", 1), ("博", "", 2)]);
        assert_eq!(bonus(&chose, "博", "友達の"), WITH_CONTEXT);
        assert_eq!(bonus(&chose, "浩", "友達の"), 0.0);
        let chose_again = history(&[("浩", "", 1), ("博", "", 2), ("浩", "", 3)]);
        assert_eq!(bonus(&chose_again, "浩", "友達の"), WITH_CONTEXT);
        assert_eq!(bonus(&chose_again, "博", "友達の"), 0.0);
    }

    #[test]
    fn 記録は時刻の新しいほうを残す() {
        let mut choices = history(&[("浩", "佐藤", 5)]);
        record(&mut choices, "浩", "佐藤", 3);
        assert_eq!(
            choices,
            [Choice {
                word: "浩".into(),
                context: "佐藤".into(),
                last: 5,
                learned: true,
            }]
        );
    }

    #[test]
    fn 同点なら元の順を保つ() {
        let none = ranked(&[("ファイル", 0.0), ("フィール", 0.0)], &[], "");
        assert_eq!(none, ["ファイル", "フィール"]);
        let chose = history(&[("フィール", "", 1)]);
        let chosen_first = ranked(&[("ファイル", 0.0), ("フィール", 0.0)], &chose, "");
        assert_eq!(chosen_first, ["フィール", "ファイル"]);
    }
}
