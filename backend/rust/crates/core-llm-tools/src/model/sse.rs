//! Incremental Server-Sent Events (SSE) parser for async byte streams.

use std::collections::VecDeque;
use std::time::Duration;

use bytes::Bytes;
use futures::{Stream, StreamExt};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

#[derive(Debug, Default)]
pub struct SseParser {
    buf: Vec<u8>,
    event_type: Option<String>,
    data_lines: Vec<String>,
    ready: VecDeque<SseEvent>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) {
        self.buf.extend_from_slice(chunk);
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line_bytes = self.buf.drain(..=pos).collect::<Vec<u8>>();
            // Drop trailing '\n' and optional '\r'
            if line_bytes.last() == Some(&b'\n') {
                line_bytes.pop();
            }
            if line_bytes.last() == Some(&b'\r') {
                line_bytes.pop();
            }
            let line = String::from_utf8_lossy(&line_bytes);
            self.process_line(&line);
        }
    }

    pub fn finish(&mut self) {
        if !self.buf.is_empty() {
            let mut line_bytes = std::mem::take(&mut self.buf);
            if line_bytes.last() == Some(&b'\r') {
                line_bytes.pop();
            }
            let line = String::from_utf8_lossy(&line_bytes);
            self.process_line(&line);
        }
        self.dispatch();
    }

    pub fn pop_event(&mut self) -> Option<SseEvent> {
        self.ready.pop_front()
    }

    fn process_line(&mut self, line: &str) {
        if line.is_empty() {
            self.dispatch();
            return;
        }
        if line.starts_with(':') {
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, rest)) => (f, rest.strip_prefix(' ').unwrap_or(rest)),
            None => (line, ""),
        };
        match field {
            "event" => {
                self.event_type = Some(value.to_string());
            }
            "data" => {
                self.data_lines.push(value.to_string());
            }
            _ => {}
        }
    }

    fn dispatch(&mut self) {
        if self.data_lines.is_empty() && self.event_type.is_none() {
            return;
        }
        let event = self.event_type.take();
        let data = self.data_lines.join("\n");
        self.data_lines.clear();
        if !data.is_empty() || event.is_some() {
            self.ready.push_back(SseEvent { event, data });
        }
    }
}

pub enum SseStreamError {
    Timeout,
    Transport(reqwest::Error),
}

pub struct SseReader<S> {
    stream: S,
    parser: SseParser,
    idle_timeout: Duration,
    eof: bool,
}

impl<S> SseReader<S>
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Unpin,
{
    pub fn new(stream: S, idle_timeout: Duration) -> Self {
        Self {
            stream,
            parser: SseParser::new(),
            idle_timeout,
            eof: false,
        }
    }

    pub async fn next_event(&mut self) -> Result<Option<SseEvent>, SseStreamError> {
        loop {
            if let Some(ev) = self.parser.pop_event() {
                return Ok(Some(ev));
            }
            if self.eof {
                return Ok(None);
            }
            match tokio::time::timeout(self.idle_timeout, self.stream.next()).await {
                Ok(Some(Ok(chunk))) => {
                    self.parser.push(&chunk);
                }
                Ok(Some(Err(err))) => {
                    return Err(SseStreamError::Transport(err));
                }
                Ok(None) => {
                    self.eof = true;
                    self.parser.finish();
                }
                Err(_) => {
                    return Err(SseStreamError::Timeout);
                }
            }
        }
    }
}
