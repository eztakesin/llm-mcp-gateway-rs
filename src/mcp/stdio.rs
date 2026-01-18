use std::{
    collections::HashMap,
    process::Stdio,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{oneshot, Mutex},
};

async fn write_json_line(w: &mut BufWriter<ChildStdin>, msg: &Value) -> Result<()> {
    // One JSON-RPC message per line (NDJSON)
    let s = serde_json::to_string(msg).context("serialize MCP JSON-RPC message")?;
    w.write_all(s.as_bytes()).await.context("write MCP JSON")?;
    w.write_all(b"\n").await.context("write MCP newline")?;
    w.flush().await.context("flush MCP stdin")?;
    Ok(())
}

async fn read_json_line(r: &mut BufReader<ChildStdout>) -> Result<Option<Value>> {
    let mut line = String::new();
    let n = r.read_line(&mut line).await.context("read MCP stdout line")?;
    if n == 0 {
        // EOF
        return Ok(None);
    }

    let line = line.trim_end_matches(&['\r', '\n'][..]).trim().to_string();
    if line.is_empty() {
        // ignore empty lines
        return Ok(Some(Value::Null));
    }

    match serde_json::from_str::<Value>(&line) {
        Ok(v) => Ok(Some(v)),
        Err(e) => {
            // Robustness: if the server accidentally prints something to stdout,
            // do not crash the whole client; just warn and ignore.
            tracing::warn!("MCP stdout non-JSON line ignored: {} (line={:?})", e, line);
            Ok(Some(Value::Null))
        }
    }
}

pub struct McpStdioClient {
    name: String,
    protocol_version: String,

    writer: Mutex<BufWriter<ChildStdin>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    next_id: AtomicU64,

    // Serialize requests to the MCP server (safe default).
    call_lock: Mutex<()>,

    child: Mutex<Child>,
    tools: Mutex<Vec<Value>>,
}

impl McpStdioClient {
    pub async fn spawn(
        name: &str,
        protocol_version: String,
        command: String,
        args: Vec<String>,
        env: HashMap<String, String>,
        env_remove: Vec<String>,
    ) -> Result<Arc<Self>> {
        let mut cmd = Command::new(&command);
        cmd.args(&args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());

        for k in env_remove {
            cmd.env_remove(k);
        }

        let mut child = cmd.spawn().with_context(|| format!("spawn MCP server '{}'", name))?;

        let stdin = child.stdin.take().ok_or_else(|| anyhow!("MCP '{}' missing stdin", name))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("MCP '{}' missing stdout", name))?;

        let client = Arc::new(Self {
            name: name.to_string(),
            protocol_version,
            writer: Mutex::new(BufWriter::new(stdin)),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            call_lock: Mutex::new(()),
            child: Mutex::new(child),
            tools: Mutex::new(Vec::new()),
        });

        Self::spawn_reader_task(client.clone(), stdout);

        // MCP handshake
        client.initialize().await?;
        let tools = client.list_tools().await?;
        *client.tools.lock().await = tools;

        Ok(client)
    }

    fn spawn_reader_task(client: Arc<Self>, stdout: ChildStdout) {
        tokio::spawn(async move {
            let mut r = BufReader::new(stdout);

            loop {
                match read_json_line(&mut r).await {
                    Ok(None) => {
                        tracing::warn!("MCP '{}' reader stopped: EOF", client.name);
                        break;
                    }
                    Ok(Some(Value::Null)) => {
                        // ignored line
                        continue;
                    }
                    Ok(Some(msg)) => {
                        // route by id if present
                        let id_u64 = msg.get("id").and_then(|v| v.as_u64());

                        if let Some(id) = id_u64 {
                            let tx = client.pending.lock().await.remove(&id);
                            if let Some(tx) = tx {
                                let _ = tx.send(msg);
                            }
                        } else {
                            // Notifications/logs/etc (no id) -> ignore
                            // If you want debug:
                            // tracing::debug!("MCP '{}' notification: {}", client.name, msg);
                        }
                    }
                    Err(e) => {
                        tracing::warn!("MCP '{}' reader error: {}", client.name, e);
                        break;
                    }
                }
            }
        });
    }

    async fn request(&self, method: &str, params: Option<Value>) -> Result<Value> {
        let _guard = self.call_lock.lock().await;

        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();

        self.pending.lock().await.insert(id, tx);

        let mut msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
        });

        if let Some(p) = params {
            msg["params"] = p;
        }

        {
            let mut w = self.writer.lock().await;
            write_json_line(&mut *w, &msg).await?;
        }

        let resp = rx.await.context("MCP response channel closed")?;

        if let Some(err) = resp.get("error") {
            return Err(anyhow!("MCP error: {}", err));
        }

        Ok(resp.get("result").cloned().unwrap_or(Value::Null))
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<()> {
        let mut msg = json!({
            "jsonrpc": "2.0",
            "method": method,
        });

        if let Some(p) = params {
            msg["params"] = p;
        }

        let mut w = self.writer.lock().await;
        write_json_line(&mut *w, &msg).await?;
        Ok(())
    }

    async fn initialize(&self) -> Result<()> {
        let init_params = json!({
            "protocolVersion": self.protocol_version,
            "capabilities": {},
            "clientInfo": {
                "name": "apex-gateway-rs",
                "version": "0.1.0"
            }
        });

        let _ = self.request("initialize", Some(init_params)).await?;

        // Important: MCP expects this notification after initialize
        self.notify("notifications/initialized", None).await?;

        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Value>> {
        let result = self.request("tools/list", None).await?;
        Ok(result
            .get("tools")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default())
    }

    pub async fn tools_snapshot(&self) -> Vec<Value> {
        self.tools.lock().await.clone()
    }

    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<Value> {
        let params = json!({
            "name": name,
            "arguments": arguments,
        });

        self.request("tools/call", Some(params)).await
    }

    pub async fn close(&self) {
        let mut child = self.child.lock().await;
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}
