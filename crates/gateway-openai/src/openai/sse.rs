use anyhow::{anyhow, Result};
use axum::response::sse::Event;
use bytes::Bytes;
use futures::StreamExt;
use tokio::sync::mpsc;

fn find_delim(buf: &[u8]) -> Option<(usize, usize)> {
    // \n\n
    for i in 0..buf.len().saturating_sub(1) {
        if buf[i] == b'\n' && buf[i + 1] == b'\n' {
            return Some((i, 2));
        }
    }
    // \r\n\r\n
    for i in 0..buf.len().saturating_sub(3) {
        if buf[i] == b'\r' && buf[i + 1] == b'\n' && buf[i + 2] == b'\r' && buf[i + 3] == b'\n' {
            return Some((i, 4));
        }
    }
    None
}

fn parse_event_data(event_bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(event_bytes).to_string();
    let mut data_lines = Vec::new();

    for line in s.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim_start().to_string());
        }
    }

    data_lines.join("\n")
}

struct SseDataDecoder {
    buf: Vec<u8>,
}

impl SseDataDecoder {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn push(&mut self, chunk: &[u8]) {
        self.buf.extend_from_slice(chunk);
    }

    fn next_data(&mut self) -> Option<String> {
        let (idx, dlen) = find_delim(&self.buf)?;
        let event = self.buf[..idx].to_vec();
        self.buf.drain(..idx + dlen);
        Some(parse_event_data(&event))
    }
}

/// 返回值：是否看到了上游的 `[DONE]`
/// - true: 已看到且已转发
/// - false: 上游结束但没看到
pub async fn pump_passthrough_to_event_sender(resp: reqwest::Response, tx: mpsc::Sender<Event>) -> Result<bool> {
    let mut decoder = SseDataDecoder::new();
    let mut stream = resp.bytes_stream();

    while let Some(chunk) = stream.next().await {
        let chunk: Bytes = chunk.map_err(|e| anyhow!("upstream bytes_stream error: {}", e))?;
        decoder.push(&chunk);

        while let Some(data) = decoder.next_data() {
            if data.is_empty() {
                continue;
            }

            tx.send(Event::default().data(data.clone()))
                .await
                .map_err(|_| anyhow!("downstream SSE channel closed"))?;

            if data == "[DONE]" {
                return Ok(true);
            }
        }
    }

    Ok(false)
}
