//! PLaMo の GGUF に埋め込まれたチャットテンプレートを llama-server で実行する。
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

pub(super) const MAX_BYTES: usize = 8192;

// 接続の登録と取消の早い方だけが初期化する。取消が先なら原文を送らない。
type Connection = Arc<OnceLock<Option<TcpStream>>>;

pub(super) struct Job {
    pub(super) rx: Receiver<Option<String>>,
    connection: Connection,
}

impl Job {
    pub(super) fn new(rx: Receiver<Option<String>>) -> Self {
        Self {
            rx,
            connection: Arc::default(),
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(socket) = self.connection.get_or_init(|| None) {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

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
    #[serde(skip)]
    label: String,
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
        let mut seen = std::collections::HashSet::new();
        settings.languages.retain(|lang| seen.insert(lang.clone()));
        if let Ok(saved) = std::fs::read_to_string(&state)
            && settings.languages.contains(&saved)
        {
            settings.target = saved;
        }
        settings.state = state;
        settings.update_label();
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
        self.update_label();
        if crate::file::rewrite(&self.state, |_| Ok(self.target.clone())).is_err() {
            crate::log!("翻訳先を保存できない");
        }
    }

    fn update_label(&mut self) {
        self.label = format!("[JA → {}] ", self.target.to_ascii_uppercase());
    }

    pub(super) fn label(&self) -> &str {
        &self.label
    }

    pub(super) fn start(&self, text: String, abbrev: bool) -> Option<Job> {
        static ACTIVE: AtomicUsize = AtomicUsize::new(0);
        if text.trim().is_empty() || text.len() > MAX_BYTES || text.contains("<|plamo:") {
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
        let job = Job::new(rx);
        let connection = job.connection.clone();
        let result = std::thread::Builder::new().spawn(move || {
            let answer = translate(port, &text, &target, abbrev, &connection);
            ACTIVE.fetch_sub(1, Ordering::Relaxed);
            let _ = tx.send(answer);
        });
        if result.is_err() {
            ACTIVE.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        Some(job)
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
fn translate(
    port: u16,
    text: &str,
    target: &str,
    abbrev: bool,
    connection: &Connection,
) -> Option<String> {
    if connection.get().is_some() {
        return None;
    }
    let mut socket =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_secs(1))
            .ok()?;
    connection.set(Some(socket.try_clone().ok()?)).ok()?;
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
        let mut duplicate = load("languages=['en','en','ko']");
        assert_eq!(duplicate.target, "ko");
        duplicate.cycle(true);
        assert_eq!(duplicate.target, "en");
        duplicate.cycle(true);
        assert_eq!(duplicate.target, "ko");
        duplicate.cycle(false);
        assert_eq!(duplicate.target, "en");
        duplicate.cycle(false);
        assert_eq!(std::fs::read_to_string(path).unwrap(), "ko");
    }

    #[test]
    fn 取消後は応答を待たずに四枠すべてを再利用できる() {
        // 同時実行数の上限はプロセスで共有するため、他のテストの通信から隔離する。
        if std::env::var_os("RINZE_TEST_SLOTS").is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "plamo::tests::取消後は応答を待たずに四枠すべてを再利用できる",
                ])
                .env("RINZE_TEST_SLOTS", "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let settings =
            Settings::parse(&format!("[translation]\nport={port}"), PathBuf::new()).unwrap();
        let start = || settings.start("文".into(), false);
        let mut sockets = Vec::new();
        for _ in 0..2 {
            let mut jobs = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(2);
            while jobs.len() < 4 {
                assert!(Instant::now() < deadline);
                if let Some(job) = start() {
                    jobs.push(job);
                    let (mut s, _) = listener.accept().unwrap();
                    s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                    s.read_exact(&mut [0; 1]).unwrap();
                    sockets.push(s);
                } else {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            assert!(start().is_none());
            drop(jobs);
        }
    }

    #[test]
    fn 接続前に取り消した原文を送信しない() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let job = Job::new(mpsc::channel().1);
        let connection = job.connection.clone();
        drop(job);
        assert!(
            translate(
                listener.local_addr().unwrap().port(),
                "文",
                "en",
                false,
                &connection
            )
            .is_none()
        );
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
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
