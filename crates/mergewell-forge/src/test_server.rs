//! A throwaway HTTP server on localhost for tests: answers one request per
//! canned reply, and hands back what it was sent.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::thread::JoinHandle;

#[derive(Debug)]
pub struct Sent {
    /// E.g. "POST /repos/o/r/pulls/7/reviews".
    pub what: String,
    /// The Authorization header.
    pub auth: String,
    pub body: serde_json::Value,
}

pub struct Server {
    pub url: String,
    addr: std::net::SocketAddr,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: JoinHandle<Vec<Sent>>,
}

impl Server {
    /// Answers with `replies` (status, body) in order; any request past
    /// them gets a 500.
    pub fn start(replies: &[(u16, &str)]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = stop.clone();
        let mut replies: std::collections::VecDeque<(u16, String)> =
            replies.iter().map(|(s, b)| (*s, b.to_string())).collect();
        let thread = std::thread::spawn(move || {
            let mut sent = Vec::new();
            for stream in listener.incoming() {
                if stopped.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let what = line.rsplit_once(" HTTP/").unwrap().0.to_string();
                let (mut auth, mut length, mut chunked) = (String::new(), 0, false);
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    let Some((name, value)) = header.trim().split_once(':') else {
                        break; // the blank line
                    };
                    let value = value.trim();
                    match name.to_ascii_lowercase().as_str() {
                        "authorization" => auth = value.to_string(),
                        "content-length" => length = value.parse().unwrap(),
                        "transfer-encoding" => chunked = value.contains("chunked"),
                        _ => {}
                    }
                }
                let mut body = Vec::new();
                if chunked {
                    loop {
                        let mut size = String::new();
                        reader.read_line(&mut size).unwrap();
                        let size = usize::from_str_radix(size.trim(), 16).unwrap();
                        let mut chunk = vec![0; size + 2]; // with its CRLF
                        reader.read_exact(&mut chunk).unwrap();
                        body.extend_from_slice(&chunk[..size]);
                        if size == 0 {
                            break;
                        }
                    }
                } else {
                    body.resize(length, 0);
                    reader.read_exact(&mut body).unwrap();
                }
                sent.push(Sent {
                    what,
                    auth,
                    body: serde_json::from_slice(&body).unwrap_or_default(),
                });
                let (status, reply) = replies
                    .pop_front()
                    .unwrap_or((500, r#"{"message":"unexpected request"}"#.into()));
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
            sent
        });
        Self {
            url: format!("http://{addr}"),
            addr,
            stop,
            thread,
        }
    }

    /// Stops, and returns every request received.
    pub fn finish(self) -> Vec<Sent> {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(self.addr); // wakes it up
        self.thread.join().unwrap()
    }
}
