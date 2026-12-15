//! 常駐プロセス。システム辞書 (複数を合わせたもの) と zenz を 1 つずつ持ち、接続ごとに [`rinze_engine::Session`] を作って msgpack-rpc で応答する。
//!
//! メソッド:
//! - `key(key: string, left_context: string) -> response`
//!   `key` は 1 文字か `space` `enter` `backspace` `ctrl-g` `ctrl-j` `ctrl-q` `ctrl-t` `translation-poll`。
//! - `flush([mode: string]) -> response` 入力途中のものを表示どおりに確定する。`mode` を渡せばそのモードへ切り替え、省けばモードを変えない。
//! - `discard([mode: string]) -> response` 入力途中のものを確定せずに捨てる。学習にも記録しない。`mode` を渡せばそのモードへ切り替え、省けばモードを変えない。
//! - `reset() -> response` `flush` したうえで、モードをひらがなに戻す。
//! - `choose(version: int, word: string, left_context: string) -> response` 見出しの入力中に、その読みの候補 `word` で確定する。
//!   `version` が最後の応答の版と違うか、`word` が候補に無ければ何もせず `handled` を false で返す。
//! - `translate-choice(version: int, word: string, left_context: string) -> response` 未確定の候補を検証して翻訳する。
//! - `lookup(reading: string, left_context: string) -> [string]` 送りがなの無い読みの候補を Space で変換したときと同じ順で返す。
//!   接続の入力状態に触れない。
//!
//! `response` は `{handled, commit, preedit, candidates, minibuffer, mode, passthrough, reading, version}` の map。
//! `candidates` は一覧の表示中だけ `{items: [[label, word], ...], page, pages}`、
//! `minibuffer` は辞書登録の入力欄か辞書から消すかの問いがあるときだけ `{prompt, text, preedit}` で、それ以外は nil。
//! `mode` は `hiragana` `katakana` `halfwidth-katakana` `ascii` `fullwidth-latin` のどれか。
//! `reading` は見出しの入力中 (▽) だけ Space で変換する読みで、それ以外は nil。`version` は要求を処理するたびに増える。

mod file;
pub mod history;
pub mod learning;
mod plamo;
mod translation;
pub mod user_dict;
mod worker;

use std::io::{self, BufReader, BufWriter, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use history::History;
use rinze_dict::{Dictionary, DictionaryBuilder};
use rinze_engine::{Converter, Key, Midashi, Mode, Pick, Query, Response};
use rinze_socket::msgpack as mp;
use rinze_zenz::Zenz;
use rmpv::Value;
use user_dict::UserDictionary;
use worker::Worker;

static VERBOSE: AtomicBool = AtomicBool::new(false);

pub fn set_verbose(verbose: bool) {
    VERBOSE.store(verbose, Ordering::Relaxed);
}

pub fn is_verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

/// 標準エラー出力へ 1 行書く。書けなくても無視する。
///
/// 自動起動した rinzed の標準エラー出力は起動したフロントエンドへのパイプなので、そのフロントエンドが終わると書けなくなる。
/// `eprintln!` はそこで panic し、ほかのフロントエンドの接続を処理しているスレッドごと落ちる。
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {{
        let _ = std::io::Write::write_fmt(
            &mut std::io::stderr(),
            format_args!("{}\n", format_args!($($arg)*)),
        );
    }};
}

macro_rules! verbose_log {
    ($($arg:tt)*) => {{
        if $crate::is_verbose() {
            $crate::log!($($arg)*);
        }
    }};
}

const GENERATE_WIDTH: usize = 8;
const MAX_PREDICTIONS: usize = 5;
/// zenz の点数づけと生成を待つ長さ。過ぎたら辞書と学習の履歴だけで変換を続ける。
/// 負荷の無いときの最悪 (生成で約 110 ms、点数づけで約 90 ms) の 2 倍ほどにしてある
const ZENZ_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_LOG_LIKELIHOOD_BELOW_BEST: f64 = 6.0;
const KANJI_LIKE_KATAKANA: [char; 2] = ['ヵ', 'ヶ'];
const MSGPACK_RPC_REQUEST: u64 = 0;
const MSGPACK_RPC_RESPONSE: u64 = 1;

pub struct Backend {
    pub dict: Dictionary,
    pub user: RwLock<UserDictionary>,
    pub learning: Learning,
    /// モデルを読めなかったときは None で、辞書と学習の履歴だけで並べる。
    scorer: Option<Worker<Scorer>>,
}

struct Scorer {
    zenz: Zenz<'static>,
    last: Option<Scored>,
}

struct Scored {
    left_context: String,
    reading: String,
    surfaces: Vec<String>,
    scores: Vec<f64>,
}

pub enum Learning {
    Off,
    On(RwLock<History>),
}

/// システム辞書を渡した順に読み、同じ見出しの候補を先の辞書の候補のあとに重複なく続けた 1 つの辞書にする。
pub fn load_dictionaries<P: AsRef<Path>>(
    paths: impl IntoIterator<Item = P>,
) -> Result<Dictionary, String> {
    let mut builder = DictionaryBuilder::new();
    for path in paths {
        let path = path.as_ref();
        let bytes =
            std::fs::read(path).map_err(|e| format!("辞書 {} を読めない: {e}", path.display()))?;
        builder.push_bytes(&bytes);
    }
    Ok(builder.finish())
}

/// ユーザー辞書の候補にシステム辞書の候補を続け、重複を 1 つにまとめる。ユーザー辞書で外した語はシステム辞書から取らない。
pub fn lookup(dict: &Dictionary, user: &UserDictionary, midashi: &Midashi) -> Vec<String> {
    let key = midashi.key();
    let ignored = user.ignored(&key);
    let mut words: Vec<String> = user.lookup(&key).map(String::from).collect();
    for word in dict.lookup(&key) {
        if !words.iter().any(|w| w == word) && !ignored.iter().any(|i| i == word) {
            words.push(word.to_string());
        }
    }
    words
}

fn in_dictionary(dict: &Dictionary, user: &UserDictionary, key: &str, word: &str) -> bool {
    if user.lookup(key).any(|w| w == word) {
        return true;
    }
    dict.lookup(key).any(|w| w == word) && !user.ignored(key).iter().any(|i| i == word)
}

/// 表記 `surface` が読み `reading` (ひらがな) に対応しうるか。
/// 表記の中のかなは読みの同じ位置のかなと一致し、かな以外 (漢字や英字) の連なりは読みの 1 字以上に当たるものとして調べる。
/// 制御文字を含む表記は受け付けない。
pub fn reads_as(surface: &str, reading: &str) -> bool {
    if surface.chars().any(char::is_control) {
        return false;
    }
    let mut reading_buf = ['\0'; 63];
    let mut rlen = 0;
    let mut reading_overflow = false;
    for c in reading.chars() {
        if rlen < reading_buf.len() {
            reading_buf[rlen] = c;
            rlen += 1;
        } else {
            reading_overflow = true;
            break;
        }
    }
    if !reading_overflow {
        return reads_as_bitset(surface, &reading_buf[..rlen]);
    }
    reads_as_long(surface, reading)
}

fn reads_as_bitset(surface: &str, reading: &[char]) -> bool {
    let n = reading.len();
    let full_mask = (1u64 << (n + 1)) - 1;
    let mut reach: u64 = 1;
    let mut chars = surface.chars().peekable();
    while let Some(c) = chars.next() {
        let mut next: u64 = 0;
        match hiragana(c) {
            Some(kana) => {
                let mut bits = reach & ((1u64 << n) - 1);
                while bits != 0 {
                    let i = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    if reading[i] == kana {
                        next |= 1u64 << (i + 1);
                    }
                }
            }
            None => {
                while chars.peek().is_some_and(|&c| hiragana(c).is_none()) {
                    chars.next();
                }
                if reach != 0 {
                    let first = reach.trailing_zeros();
                    if (first as usize) < n {
                        next = full_mask & !((1u64 << (first + 1)) - 1);
                    }
                }
            }
        }
        reach = next;
        if reach == 0 {
            return false;
        }
    }
    (reach & (1u64 << n)) != 0
}

fn reads_as_long(surface: &str, reading: &str) -> bool {
    let reading: Vec<char> = reading.chars().collect();
    let mut reach = vec![false; reading.len() + 1];
    let mut next = vec![false; reading.len() + 1];
    reach[0] = true;
    let mut chars = surface.chars().peekable();
    while let Some(c) = chars.next() {
        next.fill(false);
        match hiragana(c) {
            Some(kana) => {
                for i in (0..reading.len()).filter(|&i| reach[i] && reading[i] == kana) {
                    next[i + 1] = true;
                }
            }
            None => {
                while chars.peek().is_some_and(|&c| hiragana(c).is_none()) {
                    chars.next();
                }
                if let Some(first) = reach.iter().position(|&r| r) {
                    next[first + 1..].fill(true);
                }
            }
        }
        std::mem::swap(&mut reach, &mut next);
    }
    reach[reading.len()]
}

fn hiragana(c: char) -> Option<char> {
    match c {
        c if KANJI_LIKE_KATAKANA.contains(&c) => None,
        'ぁ'..='ゖ' | 'ー' => Some(c),
        'ァ'..='ヶ' => char::from_u32(c as u32 - 0x60),
        _ => None,
    }
}

impl Backend {
    // zenz は 1 本のスレッドだけで動かす。llama.cpp の OpenMP は、計算を頼んだスレッドごとに待機するスレッドを作って持ち続けるので、
    // 接続ごとのスレッドで計算すると、点数づけを頼んだ接続の数だけスレッドとメモリが増える
    pub fn new(
        dict: Dictionary,
        user: UserDictionary,
        zenz: Option<Zenz<'static>>,
        learning: Learning,
    ) -> Self {
        Self {
            dict,
            user: RwLock::new(user),
            learning,
            scorer: zenz.map(|zenz| Worker::spawn(Scorer { zenz, last: None })),
        }
    }

    fn with_scorer<R: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Scorer) -> rinze_zenz::Result<R> + Send + 'static,
    ) -> rinze_zenz::Result<R> {
        let scorer = self.scorer.as_ref().ok_or("zenz のモデルを読めていない")?;
        scorer
            .call(ZENZ_TIMEOUT, job)
            .map_err(|e| format!("zenz: {e}"))?
    }

    pub fn user(&self) -> RwLockReadGuard<'_, UserDictionary> {
        self.user.read().unwrap_or_else(|e| e.into_inner())
    }

    fn user_mut(&self) -> RwLockWriteGuard<'_, UserDictionary> {
        self.user.write().unwrap_or_else(|e| e.into_inner())
    }

    fn history(&self) -> Option<RwLockReadGuard<'_, History>> {
        match &self.learning {
            Learning::Off => None,
            Learning::On(history) => Some(history.read().unwrap_or_else(|e| e.into_inner())),
        }
    }

    fn history_mut(&self) -> Option<RwLockWriteGuard<'_, History>> {
        match &self.learning {
            Learning::Off => None,
            Learning::On(history) => Some(history.write().unwrap_or_else(|e| e.into_inner())),
        }
    }

    /// 候補が 2 件以上あれば zenz の点数に学習の加点を足して並べ替える。
    /// abbrev の候補と、zenz が点数をつけられなかった (遅れたか動かない) 候補は、辞書の順に学習の加点だけで並べ替える。
    pub fn candidates(&self, query: &Query) -> Vec<String> {
        self.candidates_for(query, false)
    }

    fn candidates_for(&self, query: &Query, private: bool) -> Vec<String> {
        let words = lookup(&self.dict, &self.user(), query.midashi);
        if words.len() < 2 {
            return words;
        }
        let key = query.midashi.key();
        let winner = self.history().and_then(|h| {
            learning::winner(h.choices(&key), query.left_context)
                .map(|(word, boost)| (word.to_string(), boost))
        });
        let bonus = |word: &str| {
            winner
                .as_ref()
                .filter(|(w, _)| w == word)
                .map_or(0.0, |(_, b)| *b)
        };
        let scores = match query.midashi {
            Midashi::Abbrev(_) => None,
            Midashi::Kana { .. } => {
                let started = Instant::now();
                match self.score_for(query.left_context, query.midashi, &words, private) {
                    Ok(scores) => {
                        if !private {
                            verbose_log!(
                                "rinzed: {key} {} 件 {:.1}ms",
                                words.len(),
                                started.elapsed().as_secs_f64() * 1e3
                            );
                        }
                        Some(scores)
                    }
                    Err(e) => {
                        if !private {
                            verbose_log!("rinzed: {key} は辞書と学習の履歴の順で返す: {e}");
                        }
                        None
                    }
                }
            }
        };
        let scores = scores.unwrap_or_else(|| vec![0.0; words.len()]);
        learning::rank(words, &scores, bonus)
    }

    /// 送りがなを含めた表記の、左文脈に対する対数尤度を `words` と同じ順で返す。
    pub fn score(
        &self,
        left_context: &str,
        midashi: &Midashi,
        words: &[String],
    ) -> rinze_zenz::Result<Vec<f64>> {
        self.score_for(left_context, midashi, words, false)
    }

    fn score_for(
        &self,
        left_context: &str,
        midashi: &Midashi,
        words: &[String],
        private: bool,
    ) -> rinze_zenz::Result<Vec<f64>> {
        let Midashi::Kana { reading, okuri } = midashi else {
            return Err("abbrev の見出しは読みが無いので点数をつけない".into());
        };
        let okuri = okuri.as_ref().map_or("", |o| o.kana.as_str());
        let surfaces: Vec<String> = words.iter().map(|w| format!("{w}{okuri}")).collect();
        let reading = format!("{reading}{okuri}");
        let left_context = left_context.to_string();
        self.with_scorer(move |scorer| {
            if private {
                return scorer
                    .zenz
                    .private(|z| z.score(&left_context, &reading, &surfaces));
            }
            if let Some(scored) = scorer.last.as_ref().filter(|s| {
                s.left_context == left_context && s.reading == reading && s.surfaces == surfaces
            }) {
                return Ok(scored.scores.clone());
            }
            let scores = scorer.zenz.score(&left_context, &reading, &surfaces)?;
            scorer.last = Some(Scored {
                left_context,
                reading,
                surfaces,
                scores: scores.clone(),
            });
            Ok(scores)
        })
    }

    /// zenz が生成した表記のうち、読みと送りがなに対応するものを良い順に返す。読みと同じひらがなの表記は除く。
    /// zenz は読みをかなで受け取るので、abbrev では生成しない。
    pub fn generate(&self, query: &Query) -> Vec<String> {
        self.generate_for(query, false)
    }

    fn generate_for(&self, query: &Query, private: bool) -> Vec<String> {
        let Midashi::Kana {
            reading: stem_reading,
            okuri,
        } = query.midashi
        else {
            return Vec::new();
        };
        let okuri = okuri.as_ref().map_or("", |o| o.kana.as_str());
        let reading = format!("{stem_reading}{okuri}");
        let started = Instant::now();
        let (left_context, asked) = (query.left_context.to_string(), reading.clone());
        let generated = match self.with_scorer(move |scorer| {
            let generate = |z: &mut Zenz<'_>| z.generate(&left_context, &asked, GENERATE_WIDTH);
            if private {
                scorer.zenz.private(generate)
            } else {
                generate(&mut scorer.zenz)
            }
        }) {
            Ok(g) => g,
            Err(e) => {
                if !private {
                    verbose_log!("rinzed: {reading} の生成に失敗した: {e}");
                }
                return Vec::new();
            }
        };
        let Some(best) = generated.first().map(|g| g.score) else {
            return Vec::new();
        };
        let user = self.user();
        let ignored = user.ignored(&query.midashi.key());
        let mut words: Vec<String> = Vec::new();
        for g in generated
            .iter()
            .filter(|g| g.score >= best - MAX_LOG_LIKELIHOOD_BELOW_BEST)
        {
            let Some(stem) = g.text.strip_suffix(okuri) else {
                continue;
            };
            if stem.is_empty()
                || stem == stem_reading
                || !reads_as(stem, stem_reading)
                || words.iter().any(|w| w == stem)
                || ignored.iter().any(|i| i == stem)
            {
                continue;
            }
            words.push(stem.to_string());
        }
        if !private {
            verbose_log!(
                "rinzed: {reading} を生成 {:.1}ms {:?} から {:?}",
                started.elapsed().as_secs_f64() * 1e3,
                generated.iter().map(|g| &g.text).collect::<Vec<_>>(),
                words
            );
        }
        words
    }

    pub fn register(&self, midashi: &Midashi, word: &str) {
        let key = midashi.key();
        match self.user_mut().register(midashi, word) {
            Ok(()) => verbose_log!("rinzed: {key} /{word}/ を登録した"),
            Err(e) => verbose_log!("rinzed: {key} /{word}/ を登録できなかった: {e}"),
        }
    }

    pub fn purge(&self, midashi: &Midashi, word: &str) {
        let key = midashi.key();
        match self.user_mut().purge(midashi, word, &self.dict) {
            Ok(true) => verbose_log!("rinzed: {key} /{word}/ を辞書から消した"),
            Ok(false) => verbose_log!("rinzed: {key} /{word}/ は消してある"),
            Err(e) => verbose_log!("rinzed: {key} /{word}/ を消せなかった: {e}"),
        }
        if let Some(mut history) = self.history_mut() {
            match history.forget(&key, word) {
                Ok(true) => verbose_log!("rinzed: {key} /{word}/ を学習の履歴から消した"),
                Ok(false) => {}
                Err(e) => verbose_log!("rinzed: {key} /{word}/ を学習の履歴から消せなかった: {e}"),
            }
        }
    }

    pub fn annotation(&self, midashi: &Midashi, word: &str) -> Option<String> {
        let key = midashi.key();
        self.user()
            .annotation(&key, word)
            .map(str::to_string)
            .or_else(|| self.dict.annotation(&key, word).map(str::to_string))
    }

    /// 最初に出した候補をそのまま確定したときは予測用の履歴にだけ記録し (ランキング加点には使わない)、
    /// 選び直して確定したときはランキング加点にも使う学習履歴に記録する。辞書の候補でない語 (生成した表記) は記録しない。
    pub fn committed(&self, query: &Query, word: &str, pick: Pick) {
        if matches!(self.learning, Learning::Off) {
            return;
        }
        if pick == Pick::First && query.midashi.okuri().is_some() {
            return;
        }
        let key = query.midashi.key();
        if !in_dictionary(&self.dict, &self.user(), &key, word) {
            return;
        }
        let Some(mut history) = self.history_mut() else {
            return;
        };
        let started = Instant::now();
        let result = match pick {
            Pick::First => history.record_committed(&key, word, query.left_context, now_millis()),
            Pick::Other => history.record(&key, word, query.left_context, now_millis()),
        };
        match result {
            Ok(()) => verbose_log!(
                "rinzed: {key} /{word}/ を学習の履歴に書いた {:.1}ms",
                started.elapsed().as_secs_f64() * 1e3
            ),
            Err(e) => verbose_log!("rinzed: {key} /{word}/ を学習の履歴に書けなかった: {e}"),
        }
    }

    /// 見出し入力中 (▽) の読みに対して、確定履歴とユーザー辞書の前方一致から最大 [`MAX_PREDICTIONS`] 件の予測候補を返す。
    pub fn predict(&self, left_context: &str, reading: &str) -> Vec<(String, String)> {
        if reading.is_empty() {
            return Vec::new();
        }
        let user = self.user();
        let mut results: Vec<(String, String)> = Vec::new();
        if let Some(history) = self.history() {
            for (key, word) in history.predict(left_context, reading, MAX_PREDICTIONS * 2) {
                if word == reading || user.ignored(&key).iter().any(|i| i == &word) {
                    continue;
                }
                if !results.iter().any(|(_, w)| w == &word) {
                    results.push((key, word));
                    if results.len() == MAX_PREDICTIONS {
                        return results;
                    }
                }
            }
        }
        for (key, word) in user.prefix_lookup(reading) {
            if key.ends_with(|c: char| c.is_ascii_lowercase()) || word == reading {
                continue;
            }
            if !results.iter().any(|(_, w)| w == word) {
                results.push((key.to_string(), word.to_string()));
                if results.len() == MAX_PREDICTIONS {
                    break;
                }
            }
        }
        results
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

struct SharedConverter<'a> {
    backend: &'a Backend,
    read_only: bool,
}

impl Converter for SharedConverter<'_> {
    fn candidates(&mut self, query: &Query) -> Vec<String> {
        self.backend.candidates_for(query, self.read_only)
    }

    fn generate(&mut self, query: &Query) -> Vec<String> {
        self.backend.generate_for(query, self.read_only)
    }

    fn register(&mut self, midashi: &Midashi, word: &str) {
        if !self.read_only {
            self.backend.register(midashi, word)
        }
    }

    fn purge(&mut self, midashi: &Midashi, word: &str) {
        if !self.read_only {
            self.backend.purge(midashi, word)
        }
    }

    fn committed(&mut self, query: &Query, word: &str, pick: Pick) {
        if !self.read_only {
            self.backend.committed(query, word, pick)
        }
    }

    fn annotation(&self, midashi: &Midashi, word: &str) -> Option<String> {
        self.backend.annotation(midashi, word)
    }

    fn predict(&mut self, left_context: &str, reading: &str) -> Vec<(String, String)> {
        self.backend.predict(left_context, reading)
    }
}

/// 1 接続ぶんの要求を、接続が切れるまで順に処理する。
pub fn serve(stream: UnixStream, backend: &Backend) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = BufWriter::new(stream);
    let mut session = translation::Input::default();
    let mut frame = Vec::new();
    while rinze_socket::frame::read_frame(
        &mut reader,
        rinze_socket::frame::MAX_MESSAGE_BYTES,
        &mut frame,
    )? {
        let message = rmpv::decode::read_value(&mut frame.as_slice()).map_err(io::Error::other)?;
        if frame.capacity() > 64 * 1024 {
            frame.clear();
            frame.shrink_to(4096);
        }
        let Some([kind, msgid, method, params]) = message.as_array().map(Vec::as_slice) else {
            continue;
        };
        if kind.as_u64() != Some(MSGPACK_RPC_REQUEST) {
            continue;
        }
        let result = dispatch(&mut session, backend, method.as_str().unwrap_or(""), params);
        write_rpc_reply(&mut writer, msgid, result, backend)?;
        writer.flush()?;
    }
    Ok(())
}

#[allow(clippy::large_enum_variant)]
enum DispatchResult {
    Response {
        response: Response,
        translating: bool,
        previewing: bool,
        drafting: bool,
    },
    Lookup {
        words: Vec<String>,
        key: String,
    },
}

fn dispatch(
    input: &mut translation::Input,
    backend: &Backend,
    method: &str,
    params: &Value,
) -> Result<DispatchResult, String> {
    let params = params.as_array().map(Vec::as_slice).unwrap_or(&[]);
    let converter = &mut SharedConverter {
        backend,
        read_only: input.drafting() || method == "translate-choice",
    };
    let session = &mut input.session;
    let response = match method {
        "key" => {
            let [key, left] = params else {
                return Err("key は (key, left_context) を受け取る".into());
            };
            input.key(
                key.as_str().unwrap_or(""),
                left.as_str().unwrap_or(""),
                converter,
            )?
        }
        "flush" => match params {
            [] => session.flush(converter),
            [mode] => session.flush_to(parse_mode(mode.as_str().unwrap_or(""))?, converter),
            _ => return Err("flush は引数なし、または (mode) を受け取る".into()),
        },
        "discard" => match params {
            [] => session.discard(),
            [mode] => session.discard_to(parse_mode(mode.as_str().unwrap_or(""))?),
            _ => return Err("discard は引数なし、または (mode) を受け取る".into()),
        },
        "reset" => session.reset(converter),
        "choose" | "translate-choice" => {
            let [version, word, left] = params else {
                return Err("choose は (version, word, left_context) を受け取る".into());
            };
            let version = version.as_u64().ok_or("version が数でない")?;
            let word = word.as_str().unwrap_or("");
            let left = left.as_str().unwrap_or("");
            if method == "translate-choice" {
                input.translate_choice(version, word, left, converter)
            } else {
                let before = converter.read_only.then(|| session.clone());
                let r = session.choose(version, word, left, converter);
                input.capture(r, before, converter)
            }
        }
        "lookup" => {
            let [reading, left] = params else {
                return Err("lookup は (reading, left_context) を受け取る".into());
            };
            let midashi = Midashi::Kana {
                reading: reading.as_str().unwrap_or("").to_string(),
                okuri: None,
            };
            let query = Query {
                left_context: left.as_str().unwrap_or(""),
                midashi: &midashi,
            };
            let words = converter.candidates(&query);
            let key = midashi.key();
            return Ok(DispatchResult::Lookup { words, key });
        }
        _ => return Err(format!("未知のメソッド: {method}")),
    };
    let response = match method {
        "key" | "choose" | "translate-choice" => response,
        _ => input.finish(response, method == "discard"),
    };
    Ok(DispatchResult::Response {
        response,
        translating: input.waiting(),
        previewing: input.previewing(),
        drafting: input.drafting(),
    })
}

fn write_rpc_reply(
    w: &mut impl Write,
    msgid: &Value,
    result: Result<DispatchResult, String>,
    backend: &Backend,
) -> io::Result<()> {
    mp::write_array_len(w, 4)?;
    mp::write_u64(w, MSGPACK_RPC_RESPONSE)?;
    if let Some(id) = msgid.as_u64() {
        mp::write_u64(w, id)?;
    } else {
        rmpv::encode::write_value(w, msgid).map_err(io::Error::other)?;
    }
    match result {
        Ok(DispatchResult::Response {
            response: r,
            translating: waiting,
            previewing,
            drafting,
        }) => {
            mp::write_nil(w)?;
            write_response(w, &r, waiting, previewing, drafting)
        }
        Ok(DispatchResult::Lookup { words, key }) => {
            mp::write_nil(w)?;
            let user = backend.user();
            mp::write_array_len(w, words.len())?;
            for word in &words {
                let note = user
                    .annotation(&key, word)
                    .or_else(|| backend.dict.annotation(&key, word));
                mp::write_array_len(w, 2)?;
                mp::write_str(w, word)?;
                mp::write_opt_str(w, note)?;
            }
            Ok(())
        }
        Err(e) => {
            mp::write_str(w, &e)?;
            mp::write_nil(w)
        }
    }
}

fn write_response(
    w: &mut impl Write,
    r: &Response,
    waiting: bool,
    previewing: bool,
    drafting: bool,
) -> io::Result<()> {
    mp::write_map_len(w, 14)?;
    mp::write_str(w, "translation_preview")?;
    mp::write_bool(w, previewing)?;
    mp::write_str(w, "translating")?;
    mp::write_bool(w, waiting)?;
    mp::write_str(w, "drafting")?;
    mp::write_bool(w, drafting)?;

    mp::write_str(w, "handled")?;
    mp::write_bool(w, r.handled)?;

    mp::write_str(w, "commit")?;
    mp::write_str(w, &r.commit)?;

    mp::write_str(w, "preedit")?;
    mp::write_str(w, &r.preedit)?;

    mp::write_str(w, "annotation")?;
    mp::write_opt_str(w, r.annotation.as_deref())?;

    mp::write_str(w, "candidates")?;
    write_candidates(w, r.candidates.as_ref())?;

    mp::write_str(w, "predictions")?;
    write_predictions(w, r.predictions.as_ref())?;

    mp::write_str(w, "minibuffer")?;
    write_minibuffer(w, r.minibuffer.as_ref())?;

    mp::write_str(w, "mode")?;
    mp::write_str(w, mode_name(r.mode))?;

    mp::write_str(w, "passthrough")?;
    mp::write_bool(w, r.passthrough)?;

    mp::write_str(w, "reading")?;
    mp::write_opt_str(w, r.reading.as_deref())?;

    mp::write_str(w, "version")?;
    mp::write_u64(w, r.version)
}

fn write_candidates(
    w: &mut impl Write,
    page: Option<&rinze_engine::CandidatePage>,
) -> io::Result<()> {
    let Some(page) = page else {
        return mp::write_nil(w);
    };
    mp::write_map_len(w, 3)?;
    mp::write_str(w, "items")?;
    mp::write_array_len(w, page.items.len())?;
    let mut label_buf = [0u8; 4];
    for item in &page.items {
        mp::write_array_len(w, 3)?;
        mp::write_str(w, item.label.encode_utf8(&mut label_buf))?;
        mp::write_str(w, &item.word)?;
        mp::write_opt_str(w, item.annotation.as_deref())?;
    }
    mp::write_str(w, "page")?;
    mp::write_u64(w, page.page as u64)?;
    mp::write_str(w, "pages")?;
    mp::write_u64(w, page.pages as u64)
}

fn write_predictions(
    w: &mut impl Write,
    preds: Option<&rinze_engine::Predictions>,
) -> io::Result<()> {
    let Some(preds) = preds else {
        return mp::write_nil(w);
    };
    mp::write_map_len(w, 2)?;
    mp::write_str(w, "items")?;
    mp::write_array_len(w, preds.items.len())?;
    for item in preds.items.iter() {
        mp::write_array_len(w, 3)?;
        mp::write_str(w, &item.word)?;
        mp::write_str(w, &item.reading)?;
        mp::write_opt_str(w, item.annotation.as_deref())?;
    }
    mp::write_str(w, "selected")?;
    match preds.selected {
        Some(i) => mp::write_u64(w, i as u64),
        None => mp::write_nil(w),
    }
}

fn write_minibuffer(w: &mut impl Write, line: Option<&rinze_engine::Minibuffer>) -> io::Result<()> {
    let Some(line) = line else {
        return mp::write_nil(w);
    };
    mp::write_map_len(w, 3)?;
    mp::write_str(w, "prompt")?;
    mp::write_str(w, &line.prompt)?;
    mp::write_str(w, "text")?;
    mp::write_str(w, &line.text)?;
    mp::write_str(w, "preedit")?;
    mp::write_str(w, &line.preedit)
}

fn parse_key(name: &str) -> Result<Key, String> {
    let mut chars = name.chars();
    match (name, chars.next(), chars.next()) {
        ("space", ..) => Ok(Key::Space),
        ("enter", ..) => Ok(Key::Enter),
        ("backspace", ..) => Ok(Key::Backspace),
        ("tab", ..) => Ok(Key::Tab),
        ("shift-tab", ..) => Ok(Key::BackTab),
        ("ctrl-g", ..) => Ok(Key::Cancel),
        ("ctrl-j", ..) => Ok(Key::Kakutei),
        ("ctrl-q", ..) => Ok(Key::ToggleHalfwidth),
        (_, Some(c), None) => Ok(Key::Char(c)),
        _ => Err(format!("未知のキー: {name}")),
    }
}

fn parse_mode(name: &str) -> Result<Mode, String> {
    match name {
        "hiragana" => Ok(Mode::Hiragana),
        "katakana" => Ok(Mode::Katakana),
        "halfwidth-katakana" => Ok(Mode::HalfwidthKatakana),
        "ascii" => Ok(Mode::Ascii),
        "fullwidth-latin" => Ok(Mode::FullwidthLatin),
        _ => Err(format!("未知のモード: {name}")),
    }
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Hiragana => "hiragana",
        Mode::Katakana => "katakana",
        Mode::HalfwidthKatakana => "halfwidth-katakana",
        Mode::Ascii => "ascii",
        Mode::FullwidthLatin => "fullwidth-latin",
    }
}

#[cfg(test)]
mod tests {
    use rinze_engine::Okuri;

    use super::*;

    fn kana(reading: &str, okuri: Option<(char, &str)>) -> Midashi {
        Midashi::Kana {
            reading: reading.into(),
            okuri: okuri.map(|(consonant, kana)| Okuri {
                consonant,
                kana: kana.into(),
            }),
        }
    }

    #[test]
    fn 下書きの読みを診断と共有キャッシュに残さない() {
        // 詳細ログの設定と標準エラー出力を他のテストから隔離する。
        if std::env::var_os("RINZE_TEST_PRIVATE_LOG").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::下書きの読みを診断と共有キャッシュに残さない",
                    "--nocapture",
                ])
                .env("RINZE_TEST_PRIVATE_LOG", "1")
                .output()
                .unwrap();
            let log = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{log}");
            assert!(log.contains("rinzed: あした"), "{log}");
            assert!(!log.contains("ひみつ"), "{log}");
            return;
        }
        let zenz = std::env::var("RINZE_MODEL").ok().map(|path| {
            let model = Box::leak(Box::new(rinze_zenz::Model::load(path.as_ref()).unwrap()));
            Zenz::new(model, 8).unwrap()
        });
        let backend = Backend::new(
            Dictionary::parse("あした /明日/朝/\nひみつ /秘密/秘蜜/\n"),
            UserDictionary::in_memory(),
            zenz,
            Learning::Off,
        );
        set_verbose(true);
        let mut c = SharedConverter {
            backend: &backend,
            read_only: false,
        };
        c.candidates(&Query {
            midashi: &kana("あした", None),
            left_context: "",
        });
        c.read_only = true;
        let private = Query {
            midashi: &kana("ひみつ", None),
            left_context: "下書き",
        };
        c.candidates(&private);
        c.generate(&private);
        if backend.scorer.is_some() {
            let reading = backend
                .with_scorer(|s| Ok(s.last.as_ref().map(|x| x.reading.clone())))
                .unwrap();
            assert_eq!(reading.as_deref(), Some("あした"));
        }
    }

    #[test]
    fn 送りありは読みと子音で引く() {
        let dict = Dictionary::parse("あt /合/会/\nあ /亜/\n");
        let user = UserDictionary::in_memory();
        assert_eq!(
            lookup(&dict, &user, &kana("あ", Some(('t', "っ")))),
            ["合", "会"]
        );
        assert_eq!(lookup(&dict, &user, &kana("あ", None)), ["亜"]);
        assert!(
            lookup(&dict, &user, &kana("まよねーず", None)).is_empty(),
            "辞書に無い読みに候補を作らない"
        );
    }

    #[test]
    fn abbrev_は英字の見出しで引く() {
        let dict = Dictionary::parse("file /ファイル/\n");
        let user = UserDictionary::in_memory();
        assert_eq!(
            lookup(&dict, &user, &Midashi::Abbrev("file".into())),
            ["ファイル"]
        );
    }

    #[test]
    fn ユーザー辞書の語とシステム辞書の語を重複なく合わせる() {
        let dict = Dictionary::parse("あt /合/会/\n");
        let mut user = UserDictionary::in_memory();
        let at = kana("あ", Some(('t', "っ")));
        user.register(&at, "会").unwrap();
        user.register(&at, "遭").unwrap();
        assert_eq!(lookup(&dict, &user, &at), ["遭", "会", "合"]);
        user.purge(&at, "遭", &dict).unwrap();
        assert_eq!(
            lookup(&dict, &user, &at),
            ["会", "合"],
            "ユーザー辞書から消した語は出ない"
        );
    }

    #[test]
    fn システム辞書の語を消すと次の変換にも開き直したあとにも出ず_登録し直せば出る() {
        let dir = std::env::temp_dir().join(format!("rinzed-purge-shared-{}", std::process::id()));
        let path = dir.join("user.jisyo");
        let dict = Dictionary::parse("あした /明日/朝/晨;あさ/\n");
        let asita = kana("あした", None);
        let mut user = UserDictionary::open(path.clone()).unwrap();
        user.purge(&asita, "明日", &dict).unwrap();
        user.purge(&asita, "晨", &dict).unwrap();
        assert_eq!(lookup(&dict, &user, &asita), ["朝"]);
        let reopened = UserDictionary::open(path.clone()).unwrap();
        assert_eq!(lookup(&dict, &reopened, &asita), ["朝"]);
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("あした /(skk-ignore-dic-word \"明日\" \"晨\\073あさ\")/\n"),
            "ddskk と同じ書式で外した語を書く"
        );
        user.register(&asita, "明日").unwrap();
        assert_eq!(lookup(&dict, &user, &asita), ["明日", "朝"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn zenz_が無くても辞書と学習の履歴の順で変換する() {
        let mut history = History::in_memory();
        history.record("あした", "朝", "", 1).unwrap();
        let backend = Backend::new(
            Dictionary::parse("あした /明日/朝/晨/\n"),
            UserDictionary::in_memory(),
            None,
            Learning::On(RwLock::new(history)),
        );
        let asita = kana("あした", None);
        let query = |left_context| Query {
            left_context,
            midashi: &asita,
        };
        assert_eq!(
            backend.candidates(&query("")),
            ["朝", "明日", "晨"],
            "選び直した候補を先に出す"
        );
        assert_eq!(
            backend.candidates(&query("今日の")),
            ["朝", "明日", "晨"],
            "左文脈があっても点数が無いので履歴が効く"
        );
        assert!(
            backend.generate(&query("")).is_empty(),
            "生成できなければ辞書登録に進める"
        );
    }

    #[test]
    fn 辞書に無い語を消すとその読みの候補から外す() {
        let dict = Dictionary::parse("");
        let mut user = UserDictionary::in_memory();
        let mayo = kana("まよねーず", None);
        user.purge(&mayo, "マヨネーズ", &dict).unwrap();
        assert_eq!(user.ignored("まよねーず"), ["マヨネーズ"]);
    }

    #[test]
    fn 辞書の注釈を引けて_アスタリスク始まりは返さない() {
        let dict = Dictionary::parse("あした /明日/晨;あさ/朝;*内部/\n");
        let backend = Backend::new(dict, UserDictionary::in_memory(), None, Learning::Off);
        let asita = kana("あした", None);
        assert_eq!(backend.annotation(&asita, "晨").as_deref(), Some("あさ"));
        assert_eq!(backend.annotation(&asita, "明日"), None);
        assert_eq!(backend.annotation(&asita, "朝"), None);
    }

    #[test]
    fn 確定履歴とユーザー辞書の前方一致から左文脈優先で予測を返す() {
        let mut history = History::in_memory();
        history.record("ひろし", "浩", "佐藤", 10).unwrap();
        history.record_committed("ひみつ", "秘密", "", 20).unwrap();
        let mut user = UserDictionary::in_memory();
        user.register(&kana("ひこうき", None), "飛行機").unwrap();
        let backend = Backend::new(
            Dictionary::parse("ひみつ /秘密/秘/\n"),
            user,
            None,
            Learning::On(RwLock::new(history)),
        );
        assert_eq!(
            backend.predict("佐藤", "ひ"),
            [
                ("ひろし".to_string(), "浩".to_string()),
                ("ひみつ".to_string(), "秘密".to_string()),
                ("ひこうき".to_string(), "飛行機".to_string()),
            ]
        );
        assert_eq!(
            backend.predict("", "ひ"),
            [
                ("ひみつ".to_string(), "秘密".to_string()),
                ("ひろし".to_string(), "浩".to_string()),
                ("ひこうき".to_string(), "飛行機".to_string()),
            ]
        );
    }

    #[test]
    fn 表記が読みに対応するかを調べる() {
        for (surface, reading) in [
            ("マヨネーズ", "まよねーず"),
            ("会", "あ"),
            ("天気がいい", "てんきがいい"),
            ("ChatGPT", "ちゃっとじーぴーてぃー"),
            ("チャットGPT", "ちゃっとじーぴーてぃー"),
            ("一ヶ月", "いっかげつ"),
        ] {
            assert!(
                reads_as(surface, reading),
                "{surface} は {reading} と読める"
            );
        }
        for (surface, reading) in [
            ("マヨネーズ！", "まよねーず"),
            ("天気がよい", "てんきがいい"),
            ("あした。", "あした"),
            ("会え", "あ"),
            ("", "あ"),
            ("会\x1b", "あ"),
            ("明日\r", "あした"),
        ] {
            assert!(
                !reads_as(surface, reading),
                "{surface} は {reading} と読めない"
            );
        }
    }
}
