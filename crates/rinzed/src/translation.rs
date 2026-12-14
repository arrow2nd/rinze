//! 接続内の SKK 入力に下書きと訳のプレビューを重ねる。原文の編集状態は確定まで残す。
use crate::plamo::Settings;
use rinze_engine::{Converter, Key, Mode, Response, Session, TranslationSource};
use std::sync::mpsc::{Receiver, TryRecvError};

struct Draft {
    text: String,
    settings: Settings,
}

enum Translation {
    Waiting(Receiver<Option<String>>),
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
        if matches!(
            self.session.translation_source(),
            Some(TranslationSource::Idle)
        ) {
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
        let context = format!("{left}{}", draft.text);
        let mut r = self.session.handle(key, &context, converter);
        if !r.handled {
            match key {
                Key::Space => r.commit.push(' '),
                Key::Char(c) => r.commit.push(c),
                _ => {}
            }
            r.handled = true;
        }
        self.capture(r)
    }

    pub(super) fn capture(&mut self, mut r: Response) -> Response {
        if let Some(draft) = &mut self.draft {
            draft.text.push_str(&r.commit);
            r.commit.clear();
            r.preedit = format!("{}{}{}", draft.settings.label(), draft.text, r.preedit);
            r.passthrough = false;
        }
        r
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
        if let Some(Translation::Waiting(rx)) = &self.translation {
            self.translation = match rx.try_recv() {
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
        let r = self.session.refresh(converter);
        let mut r = self.capture(r);
        if let Some(state) = &self.translation {
            r.predictions = None;
            r.reading = None;
            r.annotation = None;
            match state {
                Translation::Waiting(_) => r.preedit.push_str(" …"),
                Translation::Preview(text) => {
                    let label = self
                        .draft
                        .as_ref()
                        .map(|d| d.settings.label())
                        .unwrap_or_default();
                    r.preedit = format!("{label}▼{text}");
                }
            }
        }
        r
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
        assert_eq!(
            input.key("ctrl-g", "", converter).unwrap().preedit,
            "[JA → EN] あ"
        );
        let (tx, rx) = mpsc::channel();
        input.translation = Some(Translation::Waiting(rx));
        assert_eq!(
            input.key("tab", "", converter).unwrap().preedit,
            "[JA → KO] あ"
        );
        assert!(tx.send(Some("old".into())).is_err());
        let (tx, rx) = mpsc::channel();
        input.translation = Some(Translation::Waiting(rx));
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
}
