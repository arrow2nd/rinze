//! 接続内の SKK 入力に下書きと訳のプレビューを重ねる。原文の編集状態は確定まで残す。
use crate::plamo::{Job, MAX_BYTES, Settings};
use rinze_engine::{Converter, Key, Mode, Response, Session, TranslationSource};
use std::sync::mpsc::TryRecvError;

struct Draft {
    text: String,
    settings: Settings,
}

enum Translation {
    Waiting(Job),
    Preview(String),
}

#[derive(Default)]
pub(super) struct Input {
    pub(super) session: Session,
    draft: Option<Draft>,
    translation: Option<Translation>,
}

impl Input {
    pub(super) fn drafting(&self) -> bool {
        self.draft.is_some()
    }
    pub(super) fn previewing(&self) -> bool {
        matches!(self.translation, Some(Translation::Preview(_)))
    }
    pub(super) fn waiting(&self) -> bool {
        matches!(self.translation, Some(Translation::Waiting(_)))
    }

    pub(super) fn key(
        &mut self,
        name: &str,
        left: &str,
        converter: &mut dyn Converter,
    ) -> Result<Response, String> {
        if name == "translation-poll" {
            let waiting = self.waiting();
            self.poll();
            if waiting && self.translation.is_none() {
                return Ok(self.notice(converter, "翻訳に失敗"));
            }
            return Ok(self.render(converter));
        }
        if self.translation.is_some() {
            match name {
                "ctrl-g" => {
                    self.translation = None;
                    return Ok(self.render(converter));
                }
                "enter" => {
                    if self.waiting() {
                        return Ok(self.render(converter));
                    }
                    if let Some(Translation::Preview(text)) = self.translation.take() {
                        return Ok(self.commit(text));
                    }
                }
                "ctrl-t" => return Ok(self.render(converter)),
                _ => self.translation = None,
            }
        }
        if name == "ctrl-t" {
            return Ok(self.translate(converter));
        }
        let key = crate::parse_key(name)?;
        if !self.drafting() {
            return Ok(self.session.handle(key, left, converter));
        }
        Ok(self.edit(key, left, converter))
    }

    fn commit(&mut self, text: String) -> Response {
        let mut r = if self.draft.take().is_some() {
            self.session.discard_to(Mode::Hiragana)
        } else {
            self.session.discard()
        };
        r.commit = text;
        r
    }

    fn edit(&mut self, key: Key, left: &str, converter: &mut dyn Converter) -> Response {
        let draft = self.draft.as_mut().unwrap();
        if self.session.translation_idle() {
            match key {
                Key::Tab | Key::BackTab => draft.settings.cycle(key == Key::Tab),
                Key::Backspace => {
                    draft.text.pop();
                }
                Key::Enter => {
                    let text = std::mem::take(&mut draft.text);
                    return self.commit(text);
                }
                Key::Cancel => return self.commit(String::new()),
                _ => return self.type_key(key, left, converter),
            }
            return self.render(converter);
        }
        self.type_key(key, left, converter)
    }

    fn type_key(&mut self, key: Key, left: &str, converter: &mut dyn Converter) -> Response {
        let draft = self.draft.as_ref().unwrap();
        // 変換で確定する文字数は打鍵前には分からない。上限を超えたら変換状態も戻す。
        let before = self.session.clone();
        let context;
        let left = if left.is_empty() {
            &draft.text
        } else {
            context = [left, &draft.text].concat();
            &context
        };
        let mut r = self.session.handle(key, left, converter);
        if !r.handled {
            match key {
                Key::Space => r.commit.push(' '),
                Key::Char(c) => r.commit.push(c),
                _ => {}
            }
            r.handled = true;
        }
        self.capture(r, Some(before), converter)
    }

    pub(super) fn capture(
        &mut self,
        mut r: Response,
        before: Option<Session>,
        converter: &dyn Converter,
    ) -> Response {
        if let Some(draft) = &self.draft
            && draft.text.len()
                + r.commit.len()
                + r.preedit.len().max(self.session.direct_flush_len())
                + r.minibuffer
                    .as_ref()
                    .map_or(0, |m| m.text.len() + m.preedit.len())
                > MAX_BYTES
            && let Some(before) = before
        {
            self.session = before;
            return self.notice(converter, "下書きは8192バイトまで");
        }
        self.decorate(&mut r);
        r
    }

    fn decorate(&mut self, r: &mut Response) {
        if let Some(draft) = &mut self.draft {
            draft.text.push_str(&r.commit);
            r.commit.clear();
            r.preedit = [draft.settings.label(), &draft.text, &r.preedit].concat();
            r.passthrough = false;
        }
    }

    fn translate(&mut self, converter: &dyn Converter) -> Response {
        let source = self.session.translation_source();
        let idle = matches!(source, Some(TranslationSource::Idle));
        let (text, abbrev) = match source {
            Some(TranslationSource::Idle) => (String::new(), false),
            Some(TranslationSource::Japanese(s)) => (s, false),
            Some(TranslationSource::Abbrev(s)) => (s, true),
            None => return self.notice(converter, "語を確定してから翻訳"),
        };
        let job = if let Some(draft) = &self.draft {
            draft.settings.start(format!("{}{text}", draft.text), false)
        } else {
            let Some(settings) = Settings::load() else {
                return self.notice(converter, "翻訳設定を確認");
            };
            if idle {
                self.draft = Some(Draft { text, settings });
                return self.render(converter);
            }
            settings.start(text, abbrev)
        };
        if let Some(rx) = job {
            self.translation = Some(Translation::Waiting(rx));
            self.render(converter)
        } else {
            self.notice(converter, "翻訳を開始できない")
        }
    }

    fn poll(&mut self) {
        if let Some(Translation::Waiting(job)) = &self.translation {
            self.translation = match job.rx.try_recv() {
                Ok(Some(answer)) => Some(Translation::Preview(answer)),
                Err(TryRecvError::Empty) => return,
                _ => None,
            };
        }
    }

    fn notice(&mut self, converter: &dyn Converter, message: &str) -> Response {
        let mut r = self.render(converter);
        r.annotation = Some(message.to_string());
        r
    }

    fn render(&mut self, converter: &dyn Converter) -> Response {
        match &self.translation {
            Some(Translation::Preview(text)) => {
                let mut r = self.session.translation_view(true);
                let label = self
                    .draft
                    .as_ref()
                    .map(|d| d.settings.label())
                    .unwrap_or_default();
                r.preedit = [label, "▼", text].concat();
                r
            }
            Some(Translation::Waiting(_)) => {
                let mut r = self.session.translation_view(false);
                if let Some(draft) = &self.draft {
                    r.preedit = [draft.settings.label(), &draft.text, &r.preedit, " …"].concat();
                } else {
                    r.preedit.push_str(" …");
                }
                r
            }
            None => {
                let mut r = self.session.refresh(converter);
                self.decorate(&mut r);
                r
            }
        }
    }

    pub(super) fn translate_choice(
        &mut self,
        version: u64,
        word: &str,
        left: &str,
        converter: &mut dyn Converter,
    ) -> Response {
        let chosen = self.session.clone().choose(version, word, left, converter);
        if !chosen.handled || self.drafting() || self.translation.is_some() {
            return self.notice(converter, "候補を選び直してください");
        }
        let Some(settings) = Settings::load() else {
            return self.notice(converter, "翻訳設定を確認");
        };
        let Some(job) = settings.start(chosen.commit, false) else {
            return self.notice(converter, "翻訳を開始できない");
        };
        self.translation = Some(Translation::Waiting(job));
        self.render(converter)
    }

    pub(super) fn finish(&mut self, mut r: Response, discard: bool) -> Response {
        self.translation = None;
        if let Some(mut draft) = self.draft.take()
            && !discard
        {
            draft.text.push_str(&r.commit);
            r.commit = draft.text;
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Backend, History, Learning, SharedConverter, UserDictionary};
    use rinze_dict::Dictionary;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{RwLock, mpsc};

    fn backend() -> Backend {
        let mut history = History::in_memory();
        history.record_committed("あした", "明日", "", 1).unwrap();
        Backend::new(
            Dictionary::parse("あした /明日/\nとうきょう /東京/\n"),
            UserDictionary::in_memory(),
            None,
            Learning::On(RwLock::new(history)),
        )
    }

    fn draft(dir: &tempfile::TempDir, port: u16) -> Input {
        let settings = Settings::parse(
            &format!("[translation]\nport={port}"),
            dir.path().join("target"),
        )
        .unwrap();
        Input {
            draft: Some(Draft {
                text: String::new(),
                settings,
            }),
            ..Input::default()
        }
    }

    fn type_sentence(press: &mut impl FnMut(&str) -> Response) {
        for key in ["tab", "A", "s", "i", "t", "a"] {
            assert!(press(key).commit.is_empty());
        }
        assert_eq!(press("tab").preedit, "[JA → KO] ▼明日");
        press("ctrl-g");
        assert_eq!(press("space").preedit, "[JA → KO] ▼明日");
        for key in [
            "enter", "h", "a", "T", "o", "u", "k", "y", "o", "u", "space", "enter", "d", "e", "s",
            "u",
        ] {
            assert!(press(key).commit.is_empty());
        }
        let source = press(".").preedit;
        assert_eq!(source, "[JA → KO] 明日は東京です。");
    }

    fn reply(listener: &TcpListener) {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(&stream);
        let size: usize = reader
            .by_ref()
            .lines()
            .map(Result::unwrap)
            .find_map(|line| {
                line.strip_prefix("Content-Length: ")
                    .map(|s| s.parse().unwrap())
            })
            .unwrap();
        assert_eq!(reader.read_line(&mut String::new()).unwrap(), 2);
        let mut body = vec![0; size];
        reader.read_exact(&mut body).unwrap();
        let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(request["messages"][0]["content"], "明日は東京です。");
        assert_eq!(request["chat_template_kwargs"]["target_lang"], "ko");
        let answer =
            r#"{"choices":[{"finish_reason":"stop","message":{"content":"내일은 도쿄입니다."}}]}"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{answer}"
        )
        .unwrap();
        drop(stream);
    }

    #[test]
    fn 予測とインライン候補と読みと英字の翻訳対象を区別する() {
        let backend = backend();
        let converter = &mut SharedConverter {
            backend: &backend,
            read_only: false,
        };
        let mut session = Session::default();
        let mut source = |keys: &[&str]| {
            for key in keys {
                session.handle(crate::parse_key(key).unwrap(), "", converter);
            }
            match session.translation_source() {
                Some(TranslationSource::Japanese(s)) => s,
                Some(TranslationSource::Abbrev(s)) => format!("/{s}"),
                _ => String::new(),
            }
        };
        assert_eq!(source(&["A", "s", "i"]), "あし");
        assert_eq!(source(&["tab"]), "明日");
        assert_eq!(source(&["ctrl-g", "t"]), "");
        assert_eq!(source(&["a", "space"]), "明日");
        assert_eq!(source(&["ctrl-g", "ctrl-g", "/", "h", "i"]), "/hi");
    }

    #[test]
    fn 複数の変換を一文で一度だけ送り訳だけを確定する() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut input = draft(&dir, listener.local_addr().unwrap().port());
        let backend = backend();
        let converter = &mut SharedConverter {
            backend: &backend,
            read_only: true,
        };
        let mut press = |key: &str| input.key(key, "", converter).unwrap();
        type_sentence(&mut press);
        assert!(backend.predict("", "とう").is_empty());
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());
        listener.set_nonblocking(false).unwrap();
        assert!(press("ctrl-t").preedit.ends_with('…'));
        assert!(press("enter").commit.is_empty());
        reply(&listener);
        for _ in 0..200 {
            if press("translation-poll").preedit == "[JA → KO] ▼내일은 도쿄입니다." {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(press("enter").commit, "내일은 도쿄입니다.");
        assert!(press("enter").commit.is_empty());
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());
    }

    #[test]
    fn 取消と切替と失敗で原文を保ち遅れた応答を無視する() {
        let dir = tempfile::tempdir().unwrap();
        let mut input = draft(&dir, 8000);
        let backend = backend();
        let converter = &mut SharedConverter {
            backend: &backend,
            read_only: true,
        };
        input.key("a", "", converter).unwrap();
        input.translation = Some(Translation::Preview("A".into()));
        assert!(input.previewing());
        assert_eq!(
            input.key("ctrl-g", "", converter).unwrap().preedit,
            "[JA → EN] あ"
        );
        let (tx, rx) = mpsc::channel();
        input.translation = Some(Translation::Waiting(Job::new(rx)));
        assert_eq!(
            input.key("tab", "", converter).unwrap().preedit,
            "[JA → KO] あ"
        );
        assert!(tx.send(Some("old".into())).is_err());
        let (tx, rx) = mpsc::channel();
        input.translation = Some(Translation::Waiting(Job::new(rx)));
        tx.send(None).unwrap();
        assert_eq!(
            input
                .key("translation-poll", "", converter)
                .unwrap()
                .preedit,
            "[JA → KO] あ"
        );
        assert_eq!(input.key("enter", "", converter).unwrap().commit, "あ");
    }

    #[test]
    fn 上限を超える打鍵は確定せず直前の状態を保つ() {
        let dir = tempfile::tempdir().unwrap();
        let mut input = draft(&dir, 8000);
        let backend = backend();
        let c = &mut SharedConverter {
            backend: &backend,
            read_only: true,
        };
        let prefix = "あ".repeat(2729) + "ab";
        input.draft.as_mut().unwrap().text = prefix.clone();
        assert_eq!(prefix.len(), MAX_BYTES - 3);
        let full = input.key("a", "", c).unwrap();
        assert!(full.preedit.ends_with("abあ"));
        let rejected = input.key("a", "", c).unwrap();
        assert!(rejected.annotation.is_some());
        assert!(rejected.commit.is_empty());
        assert_eq!(rejected.preedit, full.preedit);
        assert_eq!(rejected.version, full.version + 1);
        input.key("backspace", "", c).unwrap();
        assert_eq!(input.key("enter", "", c).unwrap().commit, prefix);
    }

    #[test]
    fn 確定時に展開する子音も下書きの上限に含める() {
        let dir = tempfile::tempdir().unwrap();
        let backend = backend();
        let c = &mut SharedConverter {
            backend: &backend,
            read_only: true,
        };
        for remaining in [1, 2, 3] {
            let mut input = draft(&dir, 8000);
            let mut expected = "a".repeat(MAX_BYTES - remaining);
            input.draft.as_mut().unwrap().text = expected.clone();
            let r = input.key("n", "", c).unwrap();
            assert!(r.commit.is_empty());
            assert_eq!(r.annotation.is_some(), remaining < 3);
            if remaining == 3 {
                expected.push('ん');
            }
            let r = input.session.flush(c);
            assert_eq!(input.finish(r, false).commit, expected);
        }
    }

    #[test]
    fn 翻訳待ちの取消と破棄で通信を終了し次の入力先に残さない() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let backend = backend();
        let c = &mut SharedConverter {
            backend: &backend,
            read_only: true,
        };
        for discard in [false, true] {
            let mut input = draft(&dir, listener.local_addr().unwrap().port());
            input.key("a", "", c).unwrap();
            assert!(input.key("ctrl-t", "", c).unwrap().preedit.ends_with('…'));
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            socket.read_exact(&mut [0; 1]).unwrap();
            if !discard {
                assert_eq!(input.key("ctrl-g", "", c).unwrap().preedit, "[JA → EN] あ");
            }
            let r = input.session.discard();
            assert!(input.finish(r, true).commit.is_empty());
            socket.read_to_end(&mut Vec::new()).unwrap();
            assert!(!input.waiting() && !input.drafting());
            assert_eq!(input.key("i", "", c).unwrap().commit, "い");
        }
    }
}
