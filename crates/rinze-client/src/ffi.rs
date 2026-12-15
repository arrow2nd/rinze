//! C ABI。ヘッダ `include/rinze_client.h` は cbindgen で作り、`header_matches_ffi` のテストでずれを見つける。
//!
//! 返す文字列は UTF-8 で NUL で終わり、持ち主 (service、client、response) を次に呼ぶか解放するまで有効。
//! どの関数も panic を外に出さず、NULL を渡されても落ちない。
//!
//! 安全に呼ぶ条件はどの関数も同じで、ポインタにはこの API が返して解放していないものか NULL を、文字列には NUL で終わるものを渡す。
//! 同じ client と response を複数のスレッドから同時に使わない。
#![allow(clippy::missing_safety_doc)]

use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::ptr;
use std::sync::Arc;

use crate::{
    Client, Error, LeftContext, Mode, Options, Origin, Response, Service, Status, Surrounding,
};

const EMPTY: &CStr = c"";

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RinzeMode {
    Hiragana,
    Katakana,
    HalfwidthKatakana,
    Ascii,
    FullwidthLatin,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RinzeStatus {
    Ready,
    Starting,
    Unavailable,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RinzeFailure {
    None,
    /// rinzed を起動中で、要求を処理していない。`rinze_service_poll` で待ち受けを始めたかを確かめる。
    Starting,
    Unavailable,
    /// 時間内に応答が無かったが、要求は rinzed に届いていて入力状態も残っている。表示はそのままにし、打鍵はアプリへ通さない。
    /// 応答は次の要求の前に読む。そのときも応答が無ければ、入力状態を捨てて Lost を返す。
    Delayed,
    /// 接続が切れたか応答を待ち切れず、rinzed 側の入力状態は失われた。
    Lost,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RinzeLeftContext {
    /// surrounding text を渡さなかったので、空の左文脈を送った。
    Unknown,
    Surrounding,
    /// surrounding text に入っていた rinze の未確定文字列を除いた。
    PreeditRemoved,
}

pub struct RinzeService {
    service: Arc<Service>,
    message: Option<CString>,
}

pub struct RinzeClient {
    client: Client,
    failure: RinzeFailure,
    message: Option<CString>,
    left_context: Option<CString>,
}

struct CandidateFfi {
    label: [c_char; 5],
    word: Option<CString>,
    annotation: Option<CString>,
}

pub struct RinzeResponse {
    handled: bool,
    translating: bool,
    translation_preview: bool,
    drafting: bool,
    passthrough: bool,
    idle: bool,
    mode: RinzeMode,
    page: usize,
    pages: usize,
    prediction_selected: i32,
    commit: Option<CString>,
    preedit: Option<CString>,
    annotation: Option<CString>,
    candidates: Vec<CandidateFfi>,
    predictions: Vec<(Option<CString>, Option<CString>, Option<CString>)>,
    minibuffer: Option<[Option<CString>; 3]>,
}

fn c_str_ptr(s: &Option<CString>) -> *const c_char {
    s.as_ref().map_or(EMPTY.as_ptr(), |cs| cs.as_ptr())
}

fn to_cstring(s: String) -> Option<CString> {
    if s.is_empty() {
        return None;
    }
    let bytes = s.into_bytes();
    if bytes.contains(&0) {
        let filtered: Vec<u8> = bytes.into_iter().filter(|&b| b != 0).collect();
        if filtered.is_empty() {
            None
        } else {
            CString::new(filtered).ok()
        }
    } else {
        CString::new(bytes).ok()
    }
}

fn c_from_str(s: &str) -> Option<CString> {
    if s.is_empty() {
        return None;
    }
    if s.as_bytes().contains(&0) {
        let filtered: Vec<u8> = s.bytes().filter(|&b| b != 0).collect();
        if filtered.is_empty() {
            None
        } else {
            CString::new(filtered).ok()
        }
    } else {
        CString::new(s.as_bytes()).ok()
    }
}

fn label_buf(ch: char) -> [c_char; 5] {
    let mut buf = [0 as c_char; 5];
    if ch == '\0' {
        return buf;
    }
    let mut utf8 = [0u8; 4];
    for (dst, &src) in buf.iter_mut().zip(ch.encode_utf8(&mut utf8).as_bytes()) {
        *dst = src as c_char;
    }
    buf
}

fn guarded<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

unsafe fn text<'a>(s: *const c_char) -> Option<std::borrow::Cow<'a, str>> {
    (!s.is_null()).then(|| unsafe { CStr::from_ptr(s) }.to_string_lossy())
}

impl From<Mode> for RinzeMode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Hiragana => RinzeMode::Hiragana,
            Mode::Katakana => RinzeMode::Katakana,
            Mode::HalfwidthKatakana => RinzeMode::HalfwidthKatakana,
            Mode::Ascii => RinzeMode::Ascii,
            Mode::FullwidthLatin => RinzeMode::FullwidthLatin,
        }
    }
}

impl From<RinzeMode> for Mode {
    fn from(mode: RinzeMode) -> Self {
        match mode {
            RinzeMode::Hiragana => Mode::Hiragana,
            RinzeMode::Katakana => Mode::Katakana,
            RinzeMode::HalfwidthKatakana => Mode::HalfwidthKatakana,
            RinzeMode::Ascii => Mode::Ascii,
            RinzeMode::FullwidthLatin => Mode::FullwidthLatin,
        }
    }
}

impl From<Response> for RinzeResponse {
    fn from(response: Response) -> Self {
        let idle = response.is_idle();
        let (page, pages, candidates) = match response.candidates {
            Some(p) => (
                p.page,
                p.pages,
                p.items
                    .into_iter()
                    .map(|item| CandidateFfi {
                        label: label_buf(item.label),
                        word: to_cstring(item.word),
                        annotation: item.annotation.and_then(to_cstring),
                    })
                    .collect(),
            ),
            None => (0, 0, Vec::new()),
        };
        let (prediction_selected, predictions) = match response.predictions {
            Some(p) => (
                p.selected.and_then(|i| i32::try_from(i).ok()).unwrap_or(-1),
                p.items
                    .into_iter()
                    .map(|item| {
                        (
                            to_cstring(item.word),
                            to_cstring(item.reading),
                            item.annotation.and_then(to_cstring),
                        )
                    })
                    .collect(),
            ),
            None => (-1, Vec::new()),
        };
        let minibuffer = response.minibuffer.map(|m| {
            [
                to_cstring(m.prompt),
                to_cstring(m.text),
                to_cstring(m.preedit),
            ]
        });
        RinzeResponse {
            handled: response.handled,
            translating: response.translating,
            translation_preview: response.translation_preview,
            drafting: response.drafting,
            passthrough: response.passthrough,
            idle,
            mode: response.mode.into(),
            page,
            pages,
            prediction_selected,
            commit: to_cstring(response.commit),
            preedit: to_cstring(response.preedit),
            annotation: response.annotation.and_then(to_cstring),
            candidates,
            predictions,
            minibuffer,
        }
    }
}

/// `socket` が NULL なら既定のソケット。`program` は接続できなかったときに `--socket` を付けて起動する rinzed で、NULL なら起動しない。
/// 既定のソケットを決められなければ NULL を返す。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_service_new(
    socket: *const c_char,
    program: *const c_char,
) -> *mut RinzeService {
    guarded(ptr::null_mut(), || {
        let options = Options {
            socket: unsafe { text(socket) }.map(|s| PathBuf::from(s.as_ref())),
            program: unsafe { text(program) }.map(|s| PathBuf::from(s.as_ref())),
        };
        match Service::new(options) {
            Ok(service) => Box::into_raw(Box::new(RinzeService {
                service,
                message: None,
            })),
            Err(_) => ptr::null_mut(),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_service_free(service: *mut RinzeService) {
    guarded((), || {
        if !service.is_null() {
            drop(unsafe { Box::from_raw(service) });
        }
    })
}

/// rinzed の起動を待っている間に呼び、待ち受けを始めたか、起動に失敗したかを返す。待たずに戻る。
/// `message` には UNAVAILABLE のときの理由を入れる。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_service_poll(
    service: *mut RinzeService,
    message: *mut *const c_char,
) -> RinzeStatus {
    guarded(RinzeStatus::Unavailable, || {
        let Some(service) = (unsafe { service.as_mut() }) else {
            return RinzeStatus::Unavailable;
        };
        let (status, text) = match service.service.poll() {
            Status::Ready => (RinzeStatus::Ready, None),
            Status::Starting => (RinzeStatus::Starting, Some(Error::Starting.to_string())),
            Status::Unavailable(reason) => (RinzeStatus::Unavailable, Some(reason)),
        };
        service.message = text.and_then(to_cstring);
        if !message.is_null() {
            unsafe { *message = c_str_ptr(&service.message) };
        }
        status
    })
}

/// rinzed の入力状態 1 つ (1 接続) に当たる。入力欄ごとに作る。接続は最初の要求のときに張る。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_client_new(service: *const RinzeService) -> *mut RinzeClient {
    guarded(ptr::null_mut(), || {
        let Some(service) = (unsafe { service.as_ref() }) else {
            return ptr::null_mut();
        };
        Box::into_raw(Box::new(RinzeClient {
            client: Client::new(Arc::clone(&service.service)),
            failure: RinzeFailure::None,
            message: None,
            left_context: None,
        }))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_client_free(client: *mut RinzeClient) {
    guarded((), || {
        if !client.is_null() {
            drop(unsafe { Box::from_raw(client) });
        }
    })
}

fn finish(client: &mut RinzeClient, result: Result<Response, Error>) -> *mut RinzeResponse {
    match result {
        Ok(response) => {
            client.failure = RinzeFailure::None;
            client.message = None;
            Box::into_raw(Box::new(response.into()))
        }
        Err(err) => {
            client.failure = match &err {
                Error::Starting => RinzeFailure::Starting,
                Error::Unavailable(_) => RinzeFailure::Unavailable,
                Error::Delayed(_) => RinzeFailure::Delayed,
                Error::Lost(_) => RinzeFailure::Lost,
            };
            client.message = to_cstring(err.to_string());
            ptr::null_mut()
        }
    }
}

fn request(
    client: *mut RinzeClient,
    f: impl FnOnce(&mut Client) -> Result<Response, Error>,
) -> *mut RinzeResponse {
    guarded(ptr::null_mut(), || match unsafe { client.as_mut() } {
        Some(client) => {
            let result = f(&mut client.client);
            finish(client, result)
        }
        None => ptr::null_mut(),
    })
}

/// `key` は rinzed のキーの名前 (1 文字か `space` `enter` `backspace` `ctrl-g` `ctrl-j` `ctrl-q` `ctrl-t` `translation-poll`)。
/// `surrounding` は入力先のカーソルの前後の文字列、`cursor` はその中のカーソルの位置 (文字数)。取れなければ `surrounding` に NULL を渡す。
/// 失敗すると NULL を返し、理由は `rinze_client_failure` で読む。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_client_key(
    client: *mut RinzeClient,
    key: *const c_char,
    surrounding: *const c_char,
    cursor: usize,
) -> *mut RinzeResponse {
    let key = unsafe { text(key) }.unwrap_or_default();
    let surrounding = unsafe { text(surrounding) };
    let response = request(client, |c| {
        c.key(
            &key,
            surrounding
                .as_deref()
                .map(|text| Surrounding { text, cursor }),
        )
    });
    if let Some(client) = unsafe { client.as_mut() } {
        let text = client
            .client
            .last_left_context()
            .map_or("", |l: &LeftContext| l.text.as_str());
        let unchanged = match &client.left_context {
            None => text.is_empty(),
            Some(prev) => prev.as_bytes() == text.as_bytes(),
        };
        if !unchanged {
            client.left_context = c_from_str(text);
        }
    }
    response
}

/// 入力途中のものを確定せずに捨てる。入力モードは変えない。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_client_discard(client: *mut RinzeClient) -> *mut RinzeResponse {
    request(client, Client::discard)
}

/// 入力途中のものを確定せずに捨て、入力モードを `mode` にする。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_client_discard_to(
    client: *mut RinzeClient,
    mode: RinzeMode,
) -> *mut RinzeResponse {
    if let Some(client) = unsafe { client.as_mut() } {
        client.left_context = None;
    }
    request(client, |c| c.discard_to(mode.into()))
}

/// 入力途中のものを表示どおりに確定する。入力モードは変えない。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_client_flush(client: *mut RinzeClient) -> *mut RinzeResponse {
    request(client, Client::flush)
}

/// 入力途中のものを表示どおりに確定し、入力モードを `mode` にする。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_client_switch_mode(
    client: *mut RinzeClient,
    mode: RinzeMode,
) -> *mut RinzeResponse {
    request(client, |c| c.switch_mode(mode.into()))
}

/// 直前の要求が失敗した理由。`message` には利用者に見せる文を入れる。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_client_failure(
    client: *const RinzeClient,
    message: *mut *const c_char,
) -> RinzeFailure {
    guarded(RinzeFailure::Lost, || {
        let Some(client) = (unsafe { client.as_ref() }) else {
            return RinzeFailure::Lost;
        };
        if !message.is_null() {
            unsafe { *message = c_str_ptr(&client.message) };
        }
        client.failure
    })
}

/// 直前の `rinze_client_key` で送った左文脈と、その取り方。診断に使う。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_client_left_context(
    client: *const RinzeClient,
    text: *mut *const c_char,
) -> RinzeLeftContext {
    guarded(RinzeLeftContext::Unknown, || {
        let Some(client) = (unsafe { client.as_ref() }) else {
            return RinzeLeftContext::Unknown;
        };
        if !text.is_null() {
            unsafe { *text = c_str_ptr(&client.left_context) };
        }
        match client.client.last_left_context() {
            None => RinzeLeftContext::Unknown,
            Some(LeftContext {
                origin: Origin::Surrounding,
                ..
            }) => RinzeLeftContext::Surrounding,
            Some(LeftContext {
                origin: Origin::PreeditRemoved,
                ..
            }) => RinzeLeftContext::PreeditRemoved,
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_free(response: *mut RinzeResponse) {
    guarded((), || {
        if !response.is_null() {
            drop(unsafe { Box::from_raw(response) });
        }
    })
}

fn read<T: Copy>(
    response: *const RinzeResponse,
    fallback: T,
    f: impl FnOnce(&RinzeResponse) -> T,
) -> T {
    guarded(fallback, || match unsafe { response.as_ref() } {
        Some(r) => f(r),
        None => fallback,
    })
}

/// false なら、`commit` を確定したあと元のキーをアプリにそのまま渡す。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_handled(response: *const RinzeResponse) -> bool {
    read(response, false, |r| r.handled)
}

/// 翻訳の下書きを編集中か。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_drafting(response: *const RinzeResponse) -> bool {
    read(response, false, |r| r.drafting)
}

/// 下書き、翻訳待ち、訳のプレビューのいずれかを表示中か。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_translation_active(response: *const RinzeResponse) -> bool {
    read(response, false, |r| {
        r.drafting || r.translating || r.translation_preview
    })
}

/// 翻訳が完了するまで translation-poll を送る。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_translating(response: *const RinzeResponse) -> bool {
    read(response, false, |r| r.translating)
}

/// true の間 (ASCII モード) は `ctrl-j` 以外のキーを rinzed に送らずアプリに渡してよい。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_passthrough(response: *const RinzeResponse) -> bool {
    read(response, false, |r| r.passthrough)
}

/// 未確定文字列、候補一覧、入力欄のどれも無い。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_idle(response: *const RinzeResponse) -> bool {
    read(response, true, |r| r.idle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_commit(response: *const RinzeResponse) -> *const c_char {
    read(response, EMPTY.as_ptr(), |r| c_str_ptr(&r.commit))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_preedit(response: *const RinzeResponse) -> *const c_char {
    read(response, EMPTY.as_ptr(), |r| c_str_ptr(&r.preedit))
}

/// インライン変換中に表示している候補の辞書注釈。無ければ空文字列。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_annotation(
    response: *const RinzeResponse,
) -> *const c_char {
    read(response, EMPTY.as_ptr(), |r| c_str_ptr(&r.annotation))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_mode(response: *const RinzeResponse) -> RinzeMode {
    read(response, RinzeMode::Hiragana, |r| r.mode)
}

/// 候補一覧を表示していなければ 0。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_candidate_count(response: *const RinzeResponse) -> usize {
    read(response, 0, |r| r.candidates.len())
}

/// 候補を選ぶキー。`rinze_client_key` にそのまま渡すと、その候補を確定する。範囲の外なら空文字列。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_candidate_label(
    response: *const RinzeResponse,
    index: usize,
) -> *const c_char {
    read(response, EMPTY.as_ptr(), |r| {
        r.candidates
            .get(index)
            .map_or(EMPTY.as_ptr(), |item| item.label.as_ptr())
    })
}

/// 送りがなを含めた候補。範囲の外なら空文字列。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_candidate_word(
    response: *const RinzeResponse,
    index: usize,
) -> *const c_char {
    read(response, EMPTY.as_ptr(), |r| {
        r.candidates
            .get(index)
            .map_or(EMPTY.as_ptr(), |item| c_str_ptr(&item.word))
    })
}

/// 候補の辞書注釈。無いか範囲の外なら空文字列。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_candidate_annotation(
    response: *const RinzeResponse,
    index: usize,
) -> *const c_char {
    read(response, EMPTY.as_ptr(), |r| {
        r.candidates
            .get(index)
            .map_or(EMPTY.as_ptr(), |item| c_str_ptr(&item.annotation))
    })
}

/// 表示中のページ (0 から)。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_page(response: *const RinzeResponse) -> usize {
    read(response, 0, |r| r.page)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_pages(response: *const RinzeResponse) -> usize {
    read(response, 0, |r| r.pages)
}

/// 予測候補を表示していなければ 0。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_prediction_count(response: *const RinzeResponse) -> usize {
    read(response, 0, |r| r.predictions.len())
}

/// 予測候補の表記。範囲の外なら空文字列。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_prediction_word(
    response: *const RinzeResponse,
    index: usize,
) -> *const c_char {
    read(response, EMPTY.as_ptr(), |r| {
        r.predictions
            .get(index)
            .map_or(EMPTY.as_ptr(), |(word, _, _)| c_str_ptr(word))
    })
}

/// 予測候補の読み (ひらがな)。範囲の外なら空文字列。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_prediction_reading(
    response: *const RinzeResponse,
    index: usize,
) -> *const c_char {
    read(response, EMPTY.as_ptr(), |r| {
        r.predictions
            .get(index)
            .map_or(EMPTY.as_ptr(), |(_, reading, _)| c_str_ptr(reading))
    })
}

/// 予測候補の辞書注釈。無いか範囲の外なら空文字列。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_prediction_annotation(
    response: *const RinzeResponse,
    index: usize,
) -> *const c_char {
    read(response, EMPTY.as_ptr(), |r| {
        r.predictions
            .get(index)
            .map_or(EMPTY.as_ptr(), |(_, _, note)| c_str_ptr(note))
    })
}

/// 選択中の予測候補の位置 (0 から)。未選択または予測候補が無ければ -1。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_prediction_selected(response: *const RinzeResponse) -> i32 {
    read(response, -1, |r| r.prediction_selected)
}

/// 辞書登録の入力欄か、辞書から消すかの問いがあれば true を返し、`prompt` `text` `preedit` を入れる。この順に並べて表示する。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rinze_response_minibuffer(
    response: *const RinzeResponse,
    prompt: *mut *const c_char,
    text: *mut *const c_char,
    preedit: *mut *const c_char,
) -> bool {
    read(response, false, |r| {
        let Some([p, t, e]) = &r.minibuffer else {
            return false;
        };
        for (out, value) in [(prompt, p), (text, t), (preedit, e)] {
            if !out.is_null() {
                unsafe { *out = c_str_ptr(value) };
            }
        }
        true
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn header_matches_ffi() {
        let crate_dir = env!("CARGO_MANIFEST_DIR");
        let path = format!("{crate_dir}/include/rinze_client.h");
        let mut generated = Vec::new();
        cbindgen::generate(crate_dir)
            .expect("cbindgen でヘッダを作れる")
            .write(&mut generated);
        if std::env::var_os("RINZE_WRITE_HEADER").is_some() {
            std::fs::write(&path, &generated).unwrap();
        }
        let committed = std::fs::read(&path).unwrap();
        assert!(
            generated == committed,
            "include/rinze_client.h が ffi.rs とずれている。RINZE_WRITE_HEADER=1 cargo test -p rinze-client header で作り直す"
        );
    }
}
