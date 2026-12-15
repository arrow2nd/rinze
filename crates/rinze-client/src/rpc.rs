use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use rinze_socket::frame::{FrameScanner, MAX_MESSAGE_BYTES, ScanStatus};
use rinze_socket::msgpack as mp;
use rmpv::Value;

const MSGPACK_RPC_REQUEST: u64 = 0;
const MSGPACK_RPC_RESPONSE: u64 = 1;

// 待ち切れなかった応答は捨てずに、次の要求の前に読む。rinzed は 1 接続の要求を順に処理するので、応答も送った順に来る
pub(crate) struct Connection {
    stream: UnixStream,
    send_buf: Vec<u8>,
    received: Vec<u8>,
    scanner: FrameScanner,
    next_msgid: u32,
    unanswered: VecDeque<u32>,
    read_timeout: Option<Duration>,
}

pub(crate) enum CallError {
    /// 時間内に応答が無かった。要求は rinzed に届いていて、応答は [`Connection::settle`] で読める。
    NoResponse,
    Broken(String),
    Rejected(String),
}

fn io_error(e: io::Error) -> CallError {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => CallError::NoResponse,
        _ => CallError::Broken(e.to_string()),
    }
}

impl Connection {
    pub(crate) fn open(socket: &Path, timeout: Duration) -> io::Result<Self> {
        let stream = rinze_socket::connect_verified(socket)?;
        stream.set_write_timeout(Some(timeout))?;
        stream.set_read_timeout(Some(timeout))?;
        Ok(Connection {
            stream,
            send_buf: Vec::with_capacity(256),
            received: Vec::new(),
            scanner: FrameScanner::new(MAX_MESSAGE_BYTES),
            next_msgid: 0,
            unanswered: VecDeque::new(),
            read_timeout: Some(timeout),
        })
    }

    pub(crate) fn has_unanswered(&self) -> bool {
        !self.unanswered.is_empty()
    }

    /// 待ち切れなかった要求の応答を、`timeout` まで待って送った順に返す。rinzed が拒んだ要求は `Err` の理由になる。
    pub(crate) fn settle(
        &mut self,
        timeout: Duration,
    ) -> Result<Vec<Result<Value, String>>, CallError> {
        let deadline = Instant::now() + timeout;
        let mut replies = Vec::new();
        while self.has_unanswered() {
            replies.push(self.receive_until(Some(deadline), timeout)?);
        }
        Ok(replies)
    }

    /// 待ち切れなかった応答を [`Connection::settle`] で読み終えてから呼ぶ。
    pub(crate) fn call(
        &mut self,
        method: &str,
        params: &[&str],
        timeout: Duration,
    ) -> Result<Value, CallError> {
        debug_assert!(!self.has_unanswered());
        let msgid = self.next_msgid;
        self.next_msgid = self.next_msgid.wrapping_add(1);
        self.send_buf.clear();
        encode_request(&mut self.send_buf, msgid, method, params)
            .map_err(|e| CallError::Broken(e.to_string()))?;
        // 書きかけで止まった要求のあとには続けて書けないので、書けなければ時間切れでも接続を捨てさせる
        self.stream
            .write_all(&self.send_buf)
            .map_err(|e| CallError::Broken(e.to_string()))?;
        self.unanswered.push_back(msgid);
        self.receive_until(None, timeout)?
            .map_err(CallError::Rejected)
    }

    fn set_read_timeout(&mut self, timeout: Duration) -> Result<(), CallError> {
        if self.read_timeout != Some(timeout) {
            self.stream
                .set_read_timeout(Some(timeout))
                .map_err(io_error)?;
            self.read_timeout = Some(timeout);
        }
        Ok(())
    }

    fn receive_until(
        &mut self,
        mut deadline: Option<Instant>,
        initial_timeout: Duration,
    ) -> Result<Result<Value, String>, CallError> {
        let mut first_read = deadline.is_none();
        loop {
            while let Some(reply) = self.take_message()? {
                let Value::Array(mut elems) = reply else {
                    return Err(CallError::Broken("応答が msgpack-rpc の形でない".into()));
                };
                if elems.len() != 4 {
                    return Err(CallError::Broken("応答が msgpack-rpc の形でない".into()));
                }
                let expected = self.unanswered.front().copied().map(u64::from);
                if elems[0].as_u64() != Some(MSGPACK_RPC_RESPONSE) || elems[1].as_u64() != expected
                {
                    continue;
                }
                self.unanswered.pop_front();
                let result = elems.pop().unwrap();
                let error = elems.pop().unwrap();
                return Ok(if error.is_nil() {
                    Ok(result)
                } else {
                    Err(error.to_string())
                });
            }
            if first_read {
                first_read = false;
                if initial_timeout.is_zero() {
                    return Err(CallError::NoResponse);
                }
                self.set_read_timeout(initial_timeout)?;
            } else {
                let dl = *deadline.get_or_insert_with(|| Instant::now() + initial_timeout);
                let remaining = dl.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(CallError::NoResponse);
                }
                self.set_read_timeout(remaining)?;
            }
            let mut chunk = [0; 4096];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(CallError::Broken("rinzed が接続を閉じた".into())),
                Ok(n) => {
                    if self.received.len().saturating_add(n) > MAX_MESSAGE_BYTES {
                        return Err(CallError::Broken("応答が大きすぎる".into()));
                    }
                    self.received.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                    if deadline.is_none() {
                        deadline = Some(Instant::now() + initial_timeout);
                    }
                }
                Err(e) => return Err(io_error(e)),
            }
        }
    }

    // 時間切れで途中までしか読めなかった応答は、残りが届くまで `received` に置いておく
    fn take_message(&mut self) -> Result<Option<Value>, CallError> {
        match self.scanner.scan(&self.received) {
            Ok(ScanStatus::NeedMore) => Ok(None),
            Ok(ScanStatus::Complete(len)) => {
                let value = rmpv::decode::read_value(&mut &self.received[..len])
                    .map_err(|e| CallError::Broken(e.to_string()))?;
                self.received.drain(..len);
                if self.received.is_empty() && self.received.capacity() > 8192 {
                    self.received.shrink_to(8192);
                }
                Ok(Some(value))
            }
            Err(e) => Err(CallError::Broken(e.to_string())),
        }
    }
}

fn encode_request(w: &mut impl Write, msgid: u32, method: &str, params: &[&str]) -> io::Result<()> {
    mp::write_array_len(w, 4)?;
    mp::write_u64(w, MSGPACK_RPC_REQUEST)?;
    mp::write_u64(w, u64::from(msgid))?;
    mp::write_str(w, method)?;
    mp::write_array_len(w, params.len())?;
    for p in params {
        mp::write_str(w, p)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(msgid: u32, preedit: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        let message = Value::Array(vec![
            MSGPACK_RPC_RESPONSE.into(),
            msgid.into(),
            Value::Nil,
            preedit.into(),
        ]);
        rmpv::encode::write_value(&mut bytes, &message).unwrap();
        bytes
    }

    fn request_id(server: &mut UnixStream) -> u32 {
        let request = rmpv::decode::read_value(server).unwrap();
        request.as_array().unwrap()[1].as_u64().unwrap() as u32
    }

    fn pair() -> (Connection, UnixStream) {
        let (client, server) = UnixStream::pair().unwrap();
        let connection = Connection {
            stream: client,
            send_buf: Vec::new(),
            received: Vec::new(),
            scanner: FrameScanner::new(MAX_MESSAGE_BYTES),
            next_msgid: 0,
            unanswered: VecDeque::new(),
            read_timeout: None,
        };
        (connection, server)
    }

    #[test]
    fn 待ち切れなかった応答は次の要求の前に順に読み_途中で切れた応答も続きを待つ() {
        let (mut connection, mut server) = pair();
        let short = Duration::from_millis(50);
        assert!(matches!(
            connection.call("key", &[], short),
            Err(CallError::NoResponse)
        ));
        let first = request_id(&mut server);
        let late = reply(first, "▼漢字");
        let (head, tail) = late.split_at(late.len() / 2);
        server.write_all(head).unwrap();
        assert!(matches!(
            connection.settle(short),
            Err(CallError::NoResponse)
        ));
        server.write_all(tail).unwrap();
        let replies = connection.settle(short).ok().unwrap();
        assert_eq!(replies, [Ok(Value::from("▼漢字"))]);
        assert!(!connection.has_unanswered());

        let handle = std::thread::spawn(move || {
            let second = request_id(&mut server);
            server.write_all(&reply(second, "▼感じ")).unwrap();
            server
        });
        let answer = connection.call("key", &[], Duration::from_secs(5));
        assert_eq!(answer.ok(), Some(Value::from("▼感じ")));
        handle.join().unwrap();
    }

    #[test]
    fn 遅延確定の回収後に接続が切れても次の入力に持ち越さない() {
        let service = crate::Service::new(crate::Options {
            socket: Some("unused".into()),
            program: None,
        })
        .unwrap();
        let mut client = crate::Client::new(service);
        let (mut old, mut server) = pair();
        assert!(matches!(
            old.call("key", &[], Duration::ZERO),
            Err(CallError::NoResponse)
        ));
        let send = |server: &mut UnixStream, commit: &str| {
            let id = request_id(server);
            let body = Value::Map(vec![
                ("commit".into(), commit.into()),
                ("mode".into(), "hiragana".into()),
                ("version".into(), 1.into()),
            ]);
            let reply = Value::Array(vec![
                MSGPACK_RPC_RESPONSE.into(),
                id.into(),
                Value::Nil,
                body,
            ]);
            rmpv::encode::write_value(server, &reply).unwrap();
        };
        send(&mut server, "前の入力欄");
        client.connection = Some(old);
        let peer = std::thread::spawn(move || request_id(&mut server));
        assert!(matches!(client.key("a", None), Err(crate::Error::Lost(_))));
        peer.join().unwrap();
        assert!(client.late_commit.is_empty());

        let (new, mut server) = pair();
        client.connection = Some(new);
        let peer = std::thread::spawn(move || send(&mut server, "あ"));
        assert_eq!(client.key("a", None).unwrap().commit, "あ");
        peer.join().unwrap();
    }

    #[test]
    fn 上限を超える応答は本体を待たずに拒む() {
        let (mut connection, mut server) = pair();
        let handle = std::thread::spawn(move || {
            let _ = request_id(&mut server);
            // str32 で 2 GiB を宣言するヘッダだけ送る
            server.write_all(b"\xdb\x7f\xff\xff\xff").unwrap();
            server
        });
        let result = connection.call("key", &[], Duration::from_secs(5));
        assert!(matches!(result, Err(CallError::Broken(_))));
        handle.join().unwrap();
    }
}
