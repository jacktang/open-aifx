//! A server run as a child process, one JSON message per line.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::client::{Failure, MAX_MESSAGE};
use super::{protocol, transport};
use crate::exit::Error;

pub struct Server {
    child: Child,
    /// Messages for the thread that writes, so a server that stops reading cannot block us.
    outbox: Option<SyncSender<String>>,
    lines: Receiver<std::io::Result<String>>,
    /// The end of the server's stderr, shown only if something goes wrong.
    log: Arc<Mutex<String>>,
}

impl Server {
    pub fn start(
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<Server, Error> {
        let mut child = Command::new(command)
            .args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| transport(format!("cannot start `{command}`: {e}")))?;
        let stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");

        // Bounded, so a server that floods us waits instead of filling memory.
        let (send, lines) = sync_channel(4);
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                let read = (&mut reader).take(MAX_MESSAGE).read_line(&mut line);
                let done = !matches!(read, Ok(n) if n > 0);
                let message = read.map(|_| line);
                if done || send.send(message).is_err() {
                    break;
                }
            }
        });
        let log = Arc::new(Mutex::new(String::new()));
        let tail = Arc::clone(&log);
        thread::spawn(move || {
            let mut chunk = [0; 1024];
            while let Ok(n) = stderr.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let mut log = tail.lock().expect("not poisoned");
                log.push_str(&String::from_utf8_lossy(&chunk[..n]));
                let excess = log.len().saturating_sub(2000);
                let cut = (excess..=log.len()).find(|i| log.is_char_boundary(*i));
                log.drain(..cut.unwrap_or(0));
            }
        });

        let mut stdin = child.stdin.take().expect("piped");
        let (outbox, queued) = sync_channel::<String>(16);
        thread::spawn(move || {
            for message in queued {
                if writeln!(stdin, "{message}")
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    break;
                }
            }
        });

        Ok(Server {
            outbox: Some(outbox),
            child,
            lines,
            log,
        })
    }

    pub fn notify(&mut self, message: &Value) -> Result<(), Failure> {
        let outbox = self.outbox.as_ref().expect("open until drop");
        match outbox.try_send(message.to_string()) {
            Ok(()) => Ok(()),
            // It is not reading what we already sent.
            Err(TrySendError::Full(_)) => Err(Failure::Timeout),
            Err(TrySendError::Disconnected(_)) => Err(self.gone("it closed its input")),
        }
    }

    /// Sends a request and waits for the response with the same id.
    pub fn request(&mut self, message: &Value, timeout: Duration) -> Result<Value, Failure> {
        self.notify(message)?;
        let deadline = Instant::now() + timeout;
        loop {
            // Checked here too: queued lines are returned even with no time left.
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Failure::Timeout);
            }
            let line = match self.lines.recv_timeout(left) {
                Ok(Ok(line)) => line,
                Ok(Err(e)) => {
                    return Err(Failure::Fatal(protocol(format!("unreadable output: {e}"))));
                }
                Err(RecvTimeoutError::Timeout) => return Err(Failure::Timeout),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(self.gone("it closed its output"));
                }
            };
            // Servers sometimes print other things on stdout.
            let Ok(reply) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match reply.get("method").and_then(Value::as_str) {
                // Older servers may ask us things; only `ping` is supported.
                Some(method) if reply.get("id").is_some() => {
                    let mut answer = json!({"jsonrpc": "2.0", "id": reply["id"]});
                    if method == "ping" {
                        answer["result"] = json!({});
                    } else {
                        answer["error"] = json!({"code": -32601, "message": "not supported"});
                    }
                    // Dropped if the server is not reading; the deadline still applies.
                    let _ = self.notify(&answer);
                }
                Some(_) => {}
                None if reply.get("id") == message.get("id") => return Ok(reply),
                None => {}
            }
        }
    }

    fn gone(&mut self, why: &str) -> Failure {
        // Give the stderr reader a moment to catch up.
        thread::sleep(Duration::from_millis(100));
        let log = self.log.lock().expect("not poisoned").trim().to_string();
        let detail = if log.is_empty() {
            String::new()
        } else {
            format!("; it said: {log}")
        };
        Failure::Fatal(transport(format!("the server stopped: {why}{detail}")))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // Closing stdin asks the server to exit.
        self.outbox.take();
        for _ in 0..50 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
