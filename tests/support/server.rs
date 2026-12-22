//! A vendor on this machine. It answers each connection the way a test says.

use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Received {
    #[allow(dead_code)] // not every test that includes this file looks at it
    pub method: String,
    pub path: String,
    /// Names are lowercase.
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

impl Received {
    #[allow(dead_code)] // not every test that includes this file looks at them
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

pub struct Server {
    pub url: String,
    received: Arc<Mutex<Vec<Received>>>,
}

impl Server {
    /// `answer` gets the number of the request, from 0.
    pub fn start(answer: impl Fn(usize, &Received, &mut Reply) + Send + Sync + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
        let url = format!("http://{}", listener.local_addr().expect("an address"));
        let received = Arc::new(Mutex::new(Vec::new()));
        let log = received.clone();
        let answer = Arc::new(answer);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (log, answer) = (log.clone(), answer.clone());
                thread::spawn(move || {
                    let Some(request) = read(&stream) else {
                        return;
                    };
                    let number = {
                        let mut log = log.lock().unwrap();
                        log.push(request.clone());
                        log.len() - 1
                    };
                    answer(number, &request, &mut Reply(stream));
                });
            }
        });
        Server { url, received }
    }

    pub fn received(&self) -> Vec<Received> {
        self.received.lock().unwrap().clone()
    }
}

fn read(stream: &TcpStream) -> Option<Received> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut words = line.split_whitespace();
    let (method, path) = (words.next()?.to_owned(), words.next()?.to_owned());
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let Some((name, value)) = line.trim_end().split_once(": ") else {
            break;
        };
        headers.push((name.to_ascii_lowercase(), value.to_owned()));
    }
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .map_or(0, |(_, value)| value.parse().expect("a length"));
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(Received {
        method,
        path,
        headers,
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    })
}

/// The connection to answer on. Dropping it closes the connection.
pub struct Reply(TcpStream);

#[allow(dead_code)] // not every test that includes this file uses every kind of answer
impl Reply {
    pub fn json(&mut self, status: u16, headers: &str, body: &Value) {
        self.whole(status, "application/json", headers, &body.to_string());
    }

    pub fn whole(&mut self, status: u16, kind: &str, headers: &str, body: &str) {
        let length = body.len();
        self.send(
            format!(
                "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\ncontent-length: {length}\r\n\
                 connection: close\r\n{headers}\r\n{body}"
            )
            .as_bytes(),
        );
    }

    /// The head of a stream. Its body ends when the connection closes.
    pub fn stream(&mut self, headers: &str) {
        self.send(
            format!(
                "HTTP/1.1 200 X\r\ncontent-type: text/event-stream\r\nconnection: close\r\n{headers}\r\n"
            )
            .as_bytes(),
        );
    }

    /// Whether the client was still there to take it.
    pub fn send(&mut self, bytes: &[u8]) -> bool {
        self.0
            .write_all(bytes)
            .and_then(|()| self.0.flush())
            .is_ok()
    }

    /// Waits for the client to close the connection. `false` when it did not.
    pub fn sees_hang_up(&mut self, within: Duration) -> bool {
        self.0.set_read_timeout(Some(within)).expect("a timeout");
        matches!(self.0.read(&mut [0; 16]), Ok(0)) || {
            let kind = self.0.read(&mut [0; 16]).err().map(|error| error.kind());
            kind == Some(std::io::ErrorKind::ConnectionReset)
        }
    }
}
