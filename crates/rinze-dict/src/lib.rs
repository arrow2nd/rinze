//! SKK 辞書。見出し (送りありなら `あt` のように読みと送りがなの子音) から候補を引く。

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

/// 見出しと候補の文字列を連続バッファに詰め、見出しの順に並べた `entries` を二分探索で引く。
/// 末尾の番兵で各範囲の終端を表すため、`Entry` は 8 バイト、候補オフセットは 4 バイトで済む。
#[derive(Debug, Default)]
pub struct Dictionary {
    key_text: String,
    val_text: String,
    entries: Vec<Entry>,
    written_starts: Vec<u32>,
    ignored: HashMap<String, Vec<String>>,
}

/// 構築時の一時範囲。
#[derive(Debug, Clone, Copy)]
struct Span {
    start: u32,
    end: u32,
}

impl Span {
    fn push(text: &mut String, s: &str) -> Self {
        let start = index(text.len());
        text.push_str(s);
        Self {
            start,
            end: index(text.len()),
        }
    }

    fn of(self, text: &str) -> &str {
        &text[self.start as usize..self.end as usize]
    }
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    key_start: u32,
    written_start: u32,
}

/// 読み込んだ 1 行。`source` は渡された辞書の番号。
struct ParsedLine {
    key: Span,
    written: Range<u32>,
    source: usize,
}

/// 複数の辞書を 1 つずつ読み込みながら統合するためのビルダー。
/// 全ファイルの生データを同時にメモリへ置かずに済む。
#[derive(Default)]
pub struct DictionaryBuilder {
    raw_text: String,
    lines: Vec<ParsedLine>,
    parsed: Vec<Span>,
    ignored: HashMap<String, Vec<String>>,
    sources: usize,
}

impl DictionaryBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_bytes(&mut self, bytes: &[u8]) {
        self.push(&decode(bytes));
    }

    pub fn push(&mut self, dict: &str) {
        let source = self.sources;
        self.sources += 1;
        let mut ignored_here: HashMap<&str, Vec<String>> = HashMap::new();
        let mut written_buf = Vec::new();
        let mut ignored_buf = Vec::new();
        for (key, rest) in dict
            .lines()
            .filter(|line| !line.starts_with(';'))
            .filter_map(|line| line.split_once(" /"))
            .filter(|(key, _)| !key.chars().any(char::is_control))
        {
            parse_line_into(rest, &mut written_buf, &mut ignored_buf);
            if !written_buf.is_empty() {
                let start = index(self.parsed.len());
                self.parsed.extend(
                    written_buf
                        .iter()
                        .map(|w| Span::push(&mut self.raw_text, w)),
                );
                self.lines.push(ParsedLine {
                    key: Span::push(&mut self.raw_text, key),
                    written: start..index(self.parsed.len()),
                    source,
                });
            }
            if !ignored_buf.is_empty() {
                ignored_here.insert(key, std::mem::take(&mut ignored_buf));
            }
        }
        for (key, words) in ignored_here {
            let merged = self.ignored.entry(key.to_string()).or_default();
            for word in words {
                if !merged.contains(&word) {
                    merged.push(word);
                }
            }
        }
    }

    pub fn finish(mut self) -> Dictionary {
        if self.lines.is_empty() {
            return Dictionary {
                ignored: self.ignored,
                ..Dictionary::default()
            };
        }
        let raw = &self.raw_text;
        self.lines.sort_by(|a, b| a.key.of(raw).cmp(b.key.of(raw)));

        let mut key_text = String::with_capacity(raw.len() / 3);
        let mut val_text = String::with_capacity(raw.len() * 2 / 3);
        let mut entries = Vec::new();
        let mut written_starts = Vec::with_capacity(self.parsed.len() + 1);
        let mut seen_words: Vec<&str> = Vec::new();

        for run in self.lines.chunk_by(|a, b| a.key.of(raw) == b.key.of(raw)) {
            let key_start = index(key_text.len());
            key_text.push_str(run[0].key.of(raw));
            let written_start = index(written_starts.len());
            seen_words.clear();

            for (i, line) in run.iter().enumerate() {
                if run
                    .get(i + 1)
                    .is_some_and(|next| next.source == line.source)
                {
                    continue;
                }
                for &span in &self.parsed[line.written.start as usize..line.written.end as usize] {
                    let s = span.of(raw);
                    let word = word_of(s);
                    if !seen_words.contains(&word) {
                        seen_words.push(word);
                        written_starts.push(index(val_text.len()));
                        val_text.push_str(s);
                    }
                }
            }
            entries.push(Entry {
                key_start,
                written_start,
            });
        }

        // 末尾の番兵
        entries.push(Entry {
            key_start: index(key_text.len()),
            written_start: index(written_starts.len()),
        });
        written_starts.push(index(val_text.len()));

        key_text.shrink_to_fit();
        val_text.shrink_to_fit();
        entries.shrink_to_fit();
        written_starts.shrink_to_fit();
        Dictionary {
            key_text,
            val_text,
            entries,
            written_starts,
            ignored: self.ignored,
        }
    }
}

/// UTF-8 として読めなければ EUC-JP として読む。SKK-JISYO.L などの配布物は EUC-JP。
pub fn decode(bytes: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) => encoding_rs::EUC_JP.decode(bytes).0,
    }
}

impl Dictionary {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self::parse(&decode(bytes))
    }

    pub fn parse(text: &str) -> Self {
        Self::merged([text])
    }

    /// 辞書を渡した順に読んで 1 つにする。同じ見出しの候補は、先の辞書の候補のあとに重複なく続ける。
    /// 重複した語の書き方 (注釈) は先の辞書のものを残す。1 つの辞書に同じ見出しの行が 2 つあれば、後の行を使う。
    pub fn merged<T: AsRef<str>>(texts: impl IntoIterator<Item = T>) -> Self {
        let mut builder = DictionaryBuilder::new();
        for dict in texts {
            builder.push(dict.as_ref());
        }
        builder.finish()
    }

    fn entry_count(&self) -> usize {
        self.entries.len().saturating_sub(1)
    }

    fn key_at(&self, i: usize) -> &str {
        let start = self.entries[i].key_start as usize;
        let end = self.entries[i + 1].key_start as usize;
        &self.key_text[start..end]
    }

    fn written_at(&self, j: usize) -> &str {
        let start = self.written_starts[j] as usize;
        let end = self.written_starts[j + 1] as usize;
        &self.val_text[start..end]
    }

    fn written_range(&self, i: usize) -> Range<usize> {
        let start = self.entries[i].written_start as usize;
        let end = self.entries[i + 1].written_start as usize;
        start..end
    }

    fn find_entry(&self, key: &str) -> Option<usize> {
        let mut lo = 0;
        let mut hi = self.entry_count();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self.key_at(mid).cmp(key) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(mid),
            }
        }
        None
    }

    fn lower_bound(&self, prefix: &str) -> usize {
        let mut lo = 0;
        let mut hi = self.entry_count();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.key_at(mid) < prefix {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// 見出しの候補の、辞書での書き方 (注釈を含む) を辞書の順に返す。
    fn written_of(&self, key: &str) -> impl Iterator<Item = &str> {
        let range = self.find_entry(key).map_or(0..0, |i| self.written_range(i));
        range.map(|j| self.written_at(j))
    }

    /// 見出しの候補を辞書の順に、注釈を除いて返す。
    pub fn lookup(&self, key: &str) -> impl Iterator<Item = &str> {
        self.written_of(key).map(word_of)
    }

    /// `prefix` で始まる見出しと、その候補 (注釈を除く) の組を見出しの辞書順で返す。
    pub fn prefix_lookup<'a>(
        &'a self,
        prefix: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a str)> {
        let count = self.entry_count();
        let start = if prefix.is_empty() {
            count
        } else {
            self.lower_bound(prefix)
        };
        (start..count)
            .take_while(move |&i| self.key_at(i).starts_with(prefix))
            .flat_map(move |i| {
                let key = self.key_at(i);
                self.written_range(i)
                    .map(move |j| (key, word_of(self.written_at(j))))
            })
    }

    /// 候補 `word` の辞書での書き方 (注釈を含む)。
    pub fn written(&self, key: &str, word: &str) -> Option<&str> {
        self.written_of(key)
            .find(|written| word_of(written) == word)
    }

    /// 候補 `word` の注釈 (`;` 以降)。空や `*` で始まる内部コメントは None。
    pub fn annotation(&self, key: &str, word: &str) -> Option<&str> {
        self.written(key, word).and_then(annotation_of)
    }

    /// 見出しの行の `(skk-ignore-dic-word ...)` に書かれた語 (注釈を除く)。
    pub fn ignored(&self, key: &str) -> &[String] {
        self.ignored.get(key).map_or(&[], Vec::as_slice)
    }
}

const OKURI_ARI: &str = ";; okuri-ari entries.";
const OKURI_NASI: &str = ";; okuri-nasi entries.";
// ddskk は候補に `(skk-ignore-dic-word "語" ...)` があると、引数の語を同じ見出しのほかの辞書の候補から除く
const IGNORE_DIC_WORD: &str = "(skk-ignore-dic-word";

/// SKK 辞書の節。abbrev の見出し (`file`) も送りなしの節に入る。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    OkuriAri,
    OkuriNasi,
}

/// 語を辞書から消す方法。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purge<'a> {
    /// 行から語を除く。
    Delete,
    /// 行から語を除き、ほかの辞書にもあるその語を ddskk と同じく `(skk-ignore-dic-word "語")` で候補から外す。
    /// 中身はほかの辞書での語の書き方 (注釈を含む)。ddskk は注釈を含めた書き方で候補と照らし合わせる。
    Ignore(&'a str),
}

fn is_unwritable_key(key: &str) -> bool {
    key.is_empty() || key.starts_with(';') || key.contains(' ') || key.chars().any(char::is_control)
}

/// SKK 辞書のテキストに語を足したテキストを返す。ユーザー辞書の書き換えに使う。
///
/// 同じ見出しの行があれば語をその候補の先頭に置き (既にあれば先頭へ移し)、無ければ `section` の節の先頭に行を足す。
/// `(skk-ignore-dic-word ...)` に語があれば外す。ほかの行は注釈や式も含めてそのまま残す。`key` は送りありなら `あt` のように子音で終わる。
/// 見出しか語が SKK 辞書に書けない (見出しが空、`;` で始まる、空白や制御文字を含む。語が `/` `;` や制御文字を含む、式や送りがなブロックと見分けられない) なら None を返す。
pub fn add_entry(text: &str, section: Section, key: &str, word: &str) -> Option<String> {
    if is_unwritable_key(key)
        || word.is_empty()
        || word.contains(['/', ';'])
        || word.chars().any(char::is_control)
        || word.starts_with(['(', '['])
    {
        return None;
    }
    let mut lines = lines_of(text);
    let prefix = format!("{key} /");
    match lines.iter().position(|l| l.starts_with(&prefix)) {
        Some(index) => {
            let mut items = vec![word.to_string()];
            let mut in_okuri_block = false;
            for item in items_of(&lines[index][prefix.len()..]) {
                in_okuri_block = (in_okuri_block || item.starts_with('[')) && item != "]";
                if let Some(args) = ignore_args(item) {
                    let args: Vec<String> =
                        args.into_iter().filter(|a| word_of(a) != word).collect();
                    if !args.is_empty() {
                        items.push(ignore_item(&args));
                    }
                } else if in_okuri_block || item == "]" || word_of(item) != word {
                    items.push(item.to_string());
                }
            }
            lines[index] = Cow::Owned(line_of(key, &items));
        }
        None => insert_line(&mut lines, section, line_of(key, &[word.to_string()])),
    }
    Some(join_lines(&lines, text.len() + key.len() + word.len() + 8))
}

/// SKK 辞書のテキストから、見出し `key` の語 `word` を送りがなブロックの中も含めて除いたテキストを返す。
/// 候補が無くなった行と送りがなブロックは消す。
/// [`Purge::Ignore`] では、行の `(skk-ignore-dic-word ...)` を 1 つにまとめて語を足し、ddskk と同じく候補の先頭に置く。行が無ければ `section` の節に作る。
/// テキストが変わらない (消す語が無い、既に外している) なら None を返す。
pub fn purge_entry(
    text: &str,
    section: Section,
    key: &str,
    word: &str,
    purge: Purge,
) -> Option<String> {
    if is_unwritable_key(key) || word.is_empty() || word.chars().any(char::is_control) {
        return None;
    }
    if let Purge::Ignore(written) = purge
        && (written.is_empty() || written.chars().any(char::is_control))
    {
        return None;
    }
    let prefix = format!("{key} /");
    let mut lines = lines_of(text);
    let index = lines.iter().position(|l| l.starts_with(&prefix));
    let items: Vec<&str> =
        index.map_or_else(Vec::new, |i| items_of(&lines[i][prefix.len()..]).collect());
    let is_word = |item: &str| !item.starts_with(['[', '(']) && item != "]";
    let mut kept: Vec<String> = Vec::new();
    let mut ignored: Vec<String> = Vec::new();
    let mut removed = false;
    for &item in &items {
        if is_word(item) && word_of(item) == word {
            removed = true;
            continue;
        }
        if item == "]" && kept.last().is_some_and(|last| last.starts_with('[')) {
            kept.pop();
            continue;
        }
        match (purge, ignore_args(item)) {
            (Purge::Ignore(_), Some(args)) => ignored.extend(args),
            _ => kept.push(item.to_string()),
        }
    }
    if let Purge::Ignore(written) = purge {
        let already_ignored = ignored.iter().any(|a| word_of(a) == word);
        if already_ignored && !removed {
            return None;
        }
        if !already_ignored {
            ignored.push(written.to_string());
        }
        kept.insert(0, ignore_item(&ignored));
    } else if !removed {
        return None;
    }
    match (index, kept.is_empty()) {
        (Some(i), true) => {
            lines.remove(i);
        }
        (Some(i), false) => lines[i] = Cow::Owned(line_of(key, &kept)),
        (None, _) => insert_line(&mut lines, section, line_of(key, &kept)),
    }
    Some(join_lines(&lines, text.len() + 64))
}

fn lines_of(text: &str) -> Vec<Cow<'_, str>> {
    if text.is_empty() {
        vec![
            Cow::Borrowed(";; -*- coding: utf-8 -*-"),
            Cow::Borrowed(OKURI_ARI),
            Cow::Borrowed(OKURI_NASI),
        ]
    } else {
        text.lines().map(Cow::Borrowed).collect()
    }
}

fn insert_line(lines: &mut Vec<Cow<'_, str>>, section: Section, line: String) {
    let header = match section {
        Section::OkuriAri => OKURI_ARI,
        Section::OkuriNasi => OKURI_NASI,
    };
    let at = lines
        .iter()
        .position(|l| l.as_ref() == header)
        .map_or(lines.len(), |i| i + 1);
    lines.insert(at, Cow::Owned(line));
}

fn items_of(rest: &str) -> impl Iterator<Item = &str> {
    rest.split('/').filter(|i| !i.is_empty())
}

fn line_of(key: &str, items: &[String]) -> String {
    let cap = key.len() + 3 + items.iter().map(|s| s.len() + 1).sum::<usize>();
    let mut out = String::with_capacity(cap);
    out.push_str(key);
    out.push_str(" /");
    for item in items {
        out.push_str(item);
        out.push('/');
    }
    out
}

fn join_lines(lines: &[Cow<'_, str>], cap: usize) -> String {
    let mut out = String::with_capacity(cap);
    for line in lines {
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn index(n: usize) -> u32 {
    u32::try_from(n).expect("辞書は 4 GiB に収まる")
}

fn word_of(written: &str) -> &str {
    written.split(';').next().unwrap_or("")
}

fn annotation_of(written: &str) -> Option<&str> {
    let (_, note) = written.split_once(';')?;
    (!note.is_empty() && !note.starts_with('*')).then_some(note)
}

fn parse_line_into<'a>(rest: &'a str, written: &mut Vec<&'a str>, ignored: &mut Vec<String>) {
    written.clear();
    ignored.clear();
    let mut in_okuri_block = false;
    for item in rest.split('/') {
        // 送りありエントリの `[る/図/]` は送りがなごとの候補の重複なので読み飛ばす
        if item.starts_with('[') {
            in_okuri_block = true;
            continue;
        }
        if item == "]" {
            in_okuri_block = false;
            continue;
        }
        if in_okuri_block {
            continue;
        }
        if let Some(args) = ignore_args(item) {
            ignored.extend(args.iter().map(|a| word_of(a).to_string()));
            continue;
        }
        let word = word_of(item);
        // `(concat ...)` などの Lisp 式の候補は評価しないので捨てる。制御文字を含む候補も打鍵として誤動作しうるので捨てる
        if word.is_empty() || word.starts_with('(') || item.chars().any(char::is_control) {
            continue;
        }
        written.push(item);
    }
}

// 引数は Emacs Lisp の文字列で、ddskk は `;` を `\073` のようにエスケープして書く
fn ignore_args(item: &str) -> Option<Vec<String>> {
    let body = item.strip_prefix(IGNORE_DIC_WORD)?.strip_suffix(')')?;
    let mut args = Vec::new();
    let mut chars = body.chars().peekable();
    loop {
        match chars.next()? {
            ' ' => continue,
            '"' => {}
            _ => return None,
        }
        let mut arg = String::new();
        loop {
            match chars.next()? {
                '"' => break,
                '\\' => match chars.next()? {
                    'n' => arg.push('\n'),
                    'r' => arg.push('\r'),
                    d @ '0'..='7' => {
                        let mut code = d.to_digit(8)?;
                        for _ in 0..2 {
                            code = code * 8 + chars.next()?.to_digit(8)?;
                        }
                        arg.push(char::from_u32(code)?);
                    }
                    c => arg.push(c),
                },
                c => arg.push(c),
            }
        }
        args.push(arg);
        if chars.peek().is_none() {
            return Some(args);
        }
    }
}

// ddskk の `skk-compose-ignore-word-sub-quote-char` と同じく、辞書に書けない文字を含む引数だけをエスケープする
fn ignore_item(args: &[String]) -> String {
    let quoted: Vec<String> = args
        .iter()
        .map(|arg| {
            if !arg.contains(['/', '\n', '\r', '"', ';', '\\']) {
                return format!("\"{arg}\"");
            }
            let mut out = String::from("\"");
            for c in arg.chars() {
                match c {
                    ';' => out.push_str("\\073"),
                    '/' => out.push_str("\\057"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        })
        .collect();
    format!("{IGNORE_DIC_WORD} {})", quoted.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words<'a>(dict: &'a Dictionary, key: &str) -> Vec<&'a str> {
        dict.lookup(key).collect()
    }

    #[test]
    fn 注釈と送りがなブロックと式を除き重複をまとめる() {
        let dict = Dictionary::parse(
            ";; okuri-ari entries.\n\
             あt /合;fit/会/[っ/合/会/]/遭/(concat \"x\")/合/\n\
             あした /明日/朝/\n",
        );
        assert_eq!(words(&dict, "あt"), ["合", "会", "遭"]);
        assert_eq!(words(&dict, "あした"), ["明日", "朝"]);
        assert!(words(&dict, "ない").is_empty());
    }

    #[test]
    fn 辞書を合わせると同じ見出しの候補を渡した順に重複なく並べる() {
        let dict = Dictionary::merged([
            "たなか /田中;姓/田仲;姓/\nあした /明日/\n",
            "たなか /田中;人名/多中/\nしんじゅく /新宿/\nあした /(skk-ignore-dic-word \"朝\")/\n",
            "たなか /田中町/多中/\n",
        ]);
        assert_eq!(words(&dict, "たなか"), ["田中", "田仲", "多中", "田中町"]);
        assert_eq!(words(&dict, "しんじゅく"), ["新宿"]);
        assert_eq!(
            dict.written("たなか", "田中"),
            Some("田中;姓"),
            "重複した語は先の辞書の書き方を残す"
        );
        assert_eq!(dict.ignored("あした"), ["朝"]);
    }

    #[test]
    fn 一つの辞書に同じ見出しの行が二つあれば後の行を使う() {
        let dict = Dictionary::merged(["あさ /麻/\nあした /明日/\nあさ /朝/浅/\n", "あさ /麻/\n"]);
        assert_eq!(words(&dict, "あさ"), ["朝", "浅", "麻"]);
        assert_eq!(words(&dict, "あした"), ["明日"]);
    }

    #[test]
    fn 注釈つきの候補は辞書での書き方を引ける() {
        let dict = Dictionary::parse("あした /明日/晨;あさ/朝;*内部メモ/翌;/旦;あさ;よあけ/\n");
        assert_eq!(dict.written("あした", "晨"), Some("晨;あさ"));
        assert_eq!(dict.written("あした", "明日"), Some("明日"));
        assert_eq!(dict.annotation("あした", "晨"), Some("あさ"));
        assert_eq!(dict.annotation("あした", "旦"), Some("あさ;よあけ"));
        assert_eq!(dict.annotation("あした", "明日"), None);
        assert_eq!(dict.annotation("あした", "朝"), None);
        assert_eq!(dict.annotation("あした", "翌"), None);
    }

    #[test]
    fn skk_ignore_dic_word_に書いた語を見出しごとに引ける() {
        let dict = Dictionary::parse(
            "あした /朝/(skk-ignore-dic-word \"明日\" \"晨\\073あさ\")/\nあさ /朝/\n",
        );
        assert_eq!(words(&dict, "あした"), ["朝"]);
        assert_eq!(dict.ignored("あした"), ["明日", "晨"]);
        assert!(dict.ignored("あさ").is_empty());
    }

    #[test]
    fn 語を足すと節の先頭か同じ見出しの候補の先頭に入る() {
        let text = add_entry("", Section::OkuriNasi, "まよねーず", "マヨネーズ").unwrap();
        let text = add_entry(&text, Section::OkuriAri, "あe", "和").unwrap();
        let text = add_entry(&text, Section::OkuriAri, "あe", "会").unwrap();
        let text = add_entry(&text, Section::OkuriAri, "あe", "和").unwrap();
        assert_eq!(
            text,
            ";; -*- coding: utf-8 -*-\n\
             ;; okuri-ari entries.\n\
             あe /和/会/\n\
             ;; okuri-nasi entries.\n\
             まよねーず /マヨネーズ/\n"
        );
        let dict = Dictionary::parse(&text);
        assert_eq!(words(&dict, "あe"), ["和", "会"]);
        assert_eq!(words(&dict, "まよねーず"), ["マヨネーズ"]);
    }

    #[test]
    fn 語を足しても他の行と注釈と式は残す() {
        let text = ";; 手で書いた行\nあさ /朝;morning/(concat \"a\")/\nよる /夜/\n";
        assert_eq!(
            add_entry(text, Section::OkuriNasi, "あさ", "麻").unwrap(),
            ";; 手で書いた行\nあさ /麻/朝;morning/(concat \"a\")/\nよる /夜/\n"
        );
        assert_eq!(
            add_entry(text, Section::OkuriNasi, "ひる", "昼").unwrap(),
            ";; 手で書いた行\nあさ /朝;morning/(concat \"a\")/\nよる /夜/\nひる /昼/\n",
            "節の見出しが無ければ末尾に足す"
        );
        assert_eq!(
            add_entry("はかr /計/図/[る/図/]/\n", Section::OkuriAri, "はかr", "図").unwrap(),
            "はかr /図/計/[る/図/]/\n",
            "送りがなブロックの中の同じ語は消さない"
        );
    }

    #[test]
    fn 辞書の書式で書けない見出しと語は足さない() {
        for word in [
            "a/b", "注;釈", "(concat)", "[る", "", "a\x1bb", "a\rb", "a\0b",
        ] {
            assert_eq!(
                add_entry("", Section::OkuriNasi, "あ", word),
                None,
                "{word:?}"
            );
        }
        for key in ["", ";x", "a b", "あ\nい", "あ\x1b"] {
            assert_eq!(
                add_entry("", Section::OkuriNasi, key, "語"),
                None,
                "{key:?}"
            );
        }
    }

    #[test]
    fn 制御文字を含む候補と見出しは読み込みでも削除でも無視する() {
        let dict = Dictionary::merged(["ぬぺ /正常/V\x1b:q\rq/注釈;\x1b/安全/\n\
             あ\x1b /危険/\n"]);
        assert_eq!(words(&dict, "ぬぺ"), ["正常", "安全"]);
        assert!(words(&dict, "あ\x1b").is_empty());

        assert_eq!(
            purge_entry("", Section::OkuriNasi, "あ\nい", "語", Purge::Ignore("語")),
            None
        );
        assert_eq!(
            purge_entry(
                "",
                Section::OkuriNasi,
                "あ",
                "語\x1b",
                Purge::Ignore("語\x1b")
            ),
            None
        );
        assert_eq!(
            purge_entry("", Section::OkuriNasi, "あ", "語", Purge::Ignore("語;\x1b")),
            None
        );
    }

    #[test]
    fn 英字の見出しは送りなしの節に入る() {
        let text = add_entry("", Section::OkuriNasi, "file", "ファイル").unwrap();
        assert_eq!(
            text,
            ";; -*- coding: utf-8 -*-\n\
             ;; okuri-ari entries.\n\
             ;; okuri-nasi entries.\n\
             file /ファイル/\n"
        );
    }

    #[test]
    fn 語を除くと候補が無くなった行と送りがなブロックも消える() {
        let text = ";; okuri-ari entries.\nあt /会;meet/合/[っ/会/]/[た/会/合/]/\n;; okuri-nasi entries.\nまよ /真夜/\n";
        let delete = |key, word| purge_entry(text, Section::OkuriNasi, key, word, Purge::Delete);
        assert_eq!(
            delete("あt", "会").unwrap(),
            ";; okuri-ari entries.\nあt /合/[た/合/]/\n;; okuri-nasi entries.\nまよ /真夜/\n"
        );
        assert_eq!(
            delete("まよ", "真夜").unwrap(),
            ";; okuri-ari entries.\nあt /会;meet/合/[っ/会/]/[た/会/合/]/\n;; okuri-nasi entries.\n"
        );
        assert_eq!(delete("まよ", "魔余"), None);
        assert_eq!(delete("よる", "夜"), None);
    }

    // 期待する行は、ddskk 17.2 (skk-server-host を nil にした状態) で共有辞書の語を X で消した、同じ順の操作のあとの個人辞書の行
    #[test]
    fn ほかの辞書にもある語を消すと_skk_ignore_dic_word_を候補の先頭に書く() {
        let ignore = |text, word, written| {
            purge_entry(
                text,
                Section::OkuriNasi,
                "あした",
                word,
                Purge::Ignore(written),
            )
        };
        assert_eq!(
            ignore("", "明日", "明日").unwrap(),
            ";; -*- coding: utf-8 -*-\n\
             ;; okuri-ari entries.\n\
             ;; okuri-nasi entries.\n\
             あした /(skk-ignore-dic-word \"明日\")/\n"
        );
        assert_eq!(
            ignore(
                "あした /晨;あさ/朝/(skk-ignore-dic-word \"明日\")/\n",
                "朝",
                "朝"
            )
            .unwrap(),
            "あした /(skk-ignore-dic-word \"明日\" \"朝\")/晨;あさ/\n"
        );
        assert_eq!(
            ignore(
                "あした /晨;あさ/明日/(skk-ignore-dic-word \"明日\")/\n",
                "晨",
                "晨;あさ"
            )
            .unwrap(),
            "あした /(skk-ignore-dic-word \"明日\" \"晨\\073あさ\")/明日/\n"
        );
        assert_eq!(
            ignore("あした /(skk-ignore-dic-word \"明日\")/\n", "明日", "明日"),
            None,
            "既に外している語では書き直さない"
        );
    }

    #[test]
    fn 外した語を足すと_skk_ignore_dic_word_からも除く() {
        assert_eq!(
            add_entry(
                "あした /晨;あさ/(skk-ignore-dic-word \"明日\" \"朝\")/\n",
                Section::OkuriNasi,
                "あした",
                "明日"
            )
            .unwrap(),
            "あした /明日/晨;あさ/(skk-ignore-dic-word \"朝\")/\n"
        );
        assert_eq!(
            add_entry(
                "あした /(skk-ignore-dic-word \"晨\\073あさ\")/\n",
                Section::OkuriNasi,
                "あした",
                "晨"
            )
            .unwrap(),
            "あした /晨/\n"
        );
    }

    #[test]
    fn euc_jp_の辞書を読める() {
        let (bytes, _, _) = encoding_rs::EUC_JP.encode("あした /明日/\n");
        assert_eq!(words(&Dictionary::from_bytes(&bytes), "あした"), ["明日"]);
    }

    #[test]
    fn バックスラッシュを含む語を_skk_ignore_dic_word_で往復できる() {
        let updated = purge_entry(
            "",
            Section::OkuriNasi,
            "きごう",
            "foo\\",
            Purge::Ignore("foo\\"),
        )
        .unwrap();
        assert!(updated.contains("(skk-ignore-dic-word \"foo\\\\\")"));
        let dict = Dictionary::parse(&updated);
        assert_eq!(dict.ignored("きごう"), ["foo\\"]);
    }

    #[test]
    fn 前方一致で見出しと候補を引ける() {
        let dict = Dictionary::parse("あ /亜/\nあした /明日/朝;あさ/\nあさ /朝/\nいし /石/\n");
        let hits: Vec<(&str, &str)> = dict.prefix_lookup("あし").collect();
        assert_eq!(hits, [("あした", "明日"), ("あした", "朝")]);
        let all_a: Vec<(&str, &str)> = dict.prefix_lookup("あ").collect();
        assert_eq!(
            all_a,
            [
                ("あ", "亜"),
                ("あさ", "朝"),
                ("あした", "明日"),
                ("あした", "朝")
            ]
        );
        assert_eq!(dict.prefix_lookup("").count(), 0);
    }
}
