//! PLaMo の GGUF に埋め込まれたチャットテンプレートを llama-server で実行する。
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

const LANGUAGES: &str = "en zh zh-hans zh-hant ko ar az be bg bn ca ceb de es et eu fa fr gu he hi hr hu hy id it jv ka kk km lt lv ml mr ms my ne nl pa pl ru si sk sl sr sw ta te th tl ur uz vi";

#[derive(Deserialize)]
struct Config {
    translation: Settings,
}

#[derive(Deserialize)]
pub(super) struct Settings {
    port: u16,
    #[serde(default = "english")]
    target: String,
    #[serde(default = "languages")]
    languages: Vec<String>,
    #[serde(skip)]
    state: PathBuf,
}

fn english() -> String {
    "en".into()
}
fn languages() -> Vec<String> {
    ["en", "ko", "zh", "fr"].map(String::from).into()
}

fn directory(variable: &str, fallback: &str) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if cfg!(target_os = "macos") {
        return Some(home.join("Library/Application Support/rinze"));
    }
    Some(
        std::env::var_os(variable)
            .filter(|p| !p.is_empty())
            .map_or_else(|| home.join(fallback), PathBuf::from)
            .join("rinze"),
    )
}

impl Settings {
    pub(super) fn load() -> Option<Self> {
        let file = directory("XDG_CONFIG_HOME", ".config")?.join("config.toml");
        let state = directory("XDG_STATE_HOME", ".local/state")?.join("translation-target");
        Self::parse(&std::fs::read_to_string(file).ok()?, state)
    }

    pub(super) fn parse(text: &str, state: PathBuf) -> Option<Self> {
        let mut settings = toml::from_str::<Config>(text).ok()?.translation;
        if settings.port == 0
            || !settings.languages.contains(&settings.target)
            || settings
                .languages
                .iter()
                .any(|l| !LANGUAGES.split_whitespace().any(|code| l == code))
        {
            return None;
        }
        if let Ok(saved) = std::fs::read_to_string(&state)
            && settings.languages.contains(&saved)
        {
            settings.target = saved;
        }
        settings.state = state;
        Some(settings)
    }

    pub(super) fn cycle(&mut self, forward: bool) {
        let i = self
            .languages
            .iter()
            .position(|s| *s == self.target)
            .unwrap();
        let n = self.languages.len();
        self.target = self.languages[(i + if forward { 1 } else { n - 1 }) % n].clone();
        if crate::file::rewrite(&self.state, |_| Ok(self.target.clone())).is_err() {
            crate::log!("翻訳先を保存できない");
        }
    }

    pub(super) fn label(&self) -> String {
        format!("[JA → {}] ", self.target.to_ascii_uppercase())
    }

    pub(super) fn start(&self, text: String, abbrev: bool) -> Option<Receiver<Option<String>>> {
        static ACTIVE: AtomicUsize = AtomicUsize::new(0);
        if text.trim().is_empty() || text.len() > 8192 || text.contains("<|plamo:") {
            return None;
        }
        let port = self.port;
        let target = self.target.clone();
        let (tx, rx) = mpsc::channel();
        ACTIVE
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < 4).then_some(n + 1)
            })
            .ok()?;
        let result = std::thread::Builder::new().spawn(move || {
            let answer = translate(port, &text, &target, abbrev);
            ACTIVE.fetch_sub(1, Ordering::Relaxed);
            let _ = tx.send(answer);
        });
        if result.is_err() {
            ACTIVE.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        Some(rx)
    }
}

fn request(text: &str, target: &str, abbrev: bool) -> Value {
    let target = if target == "zh" { "zh-hans" } else { target };
    let (source, target) = if abbrev { ("en", "ja") } else { ("ja", target) };
    json!({
        "model": "plamo-3-translate",
        "messages": [{"role": "user", "content": text}],
        "chat_template_kwargs": {"source_lang": source, "target_lang": target},
        "temperature": 0, "max_tokens": 1024,
        "stop": ["<|plamo:tag|>", "<|plamo:bos|>"]
    })
}

// localhost の名前解決、プロキシ、リダイレクトを介さず、非ストリーミング応答だけを読む。
fn translate(port: u16, text: &str, target: &str, abbrev: bool) -> Option<String> {
    let mut socket =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_secs(1))
            .ok()?;
    socket
        .set_write_timeout(Some(Duration::from_secs(2)))
        .ok()?;
    let body = request(text, target, abbrev).to_string();
    write!(socket, "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).ok()?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut data = Vec::new();
    let mut buf = [0; 4096];
    loop {
        socket
            .set_read_timeout(Some(deadline.checked_duration_since(Instant::now())?))
            .ok()?;
        let n = socket.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
        if data.len() > 65536 {
            return None;
        }
    }
    let (header, body) = std::str::from_utf8(&data).ok()?.split_once("\r\n\r\n")?;
    if !header.starts_with("HTTP/1.1 200 ") {
        return None;
    }
    let response: Value = serde_json::from_str(body).ok()?;
    let choice = &response["choices"][0];
    let answer = choice["message"]["content"].as_str()?.trim();
    (choice["finish_reason"] == "stop"
        && !answer.is_empty()
        && !answer.chars().any(char::is_control))
    .then(|| answer.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 設定順に循環し前回の言語が無ければ既定に戻す() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("target");
        let load = |extra: &str| {
            Settings::parse(&format!("[translation]\nport=8000\n{extra}"), path.clone()).unwrap()
        };
        let mut settings = load("");
        assert_eq!(settings.label(), "[JA → EN] ");
        settings.cycle(false);
        assert_eq!(load("").target, "fr");
        settings.cycle(true);
        assert_eq!(load("").target, "en");
        settings.cycle(true);
        assert_eq!(load("").target, "ko");
        assert_eq!(load("languages=['de','en']\ntarget='de'").target, "de");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "ko");
    }

    #[test]
    fn 言語コードをテンプレートに渡す() {
        assert_eq!(
            request("本", "zh", false)["chat_template_kwargs"],
            json!({"source_lang":"ja","target_lang":"zh-hans"})
        );
        assert_eq!(
            request("book", "fr", true)["chat_template_kwargs"],
            json!({"source_lang":"en","target_lang":"ja"})
        );
    }
}
