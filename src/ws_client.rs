use crate::config::Config;
use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message};

#[derive(Debug, Clone, PartialEq)]
pub enum LogSource {
    PumpFun,
    MeteoraDbc,
    MeteoraDlmm,
}

pub struct WssLog {
    pub signature: String,
    pub logs: Vec<String>,
    pub slot: u64,
    pub source: LogSource,
}

pub async fn connect_and_subscribe(
    cfg: &Config,
    tx: mpsc::Sender<WssLog>,
) -> Result<()> {
    let (ws_stream, _) = connect_async(cfg.wss_url.as_str()).await?;
    let (mut write, mut read) = ws_stream.split();

    // Send 3 separate subscriptions, each with a single mention
    let subs = vec![
        (1, &cfg.pump_fun_program, LogSource::PumpFun),
        (2, &cfg.meteora_dbc, LogSource::MeteoraDbc),
        (3, &cfg.meteora_dlmm, LogSource::MeteoraDlmm),
    ];

    for (id, program, _source) in &subs {
        let sub = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "logsSubscribe",
            "params": [
                { "mentions": [program] },
                { "commitment": "processed" }
            ]
        });
        write.send(Message::Text(sub.to_string())).await?;
    }

    // Map subscription ID -> source
    let mut sub_map: std::collections::HashMap<u64, LogSource> = std::collections::HashMap::new();
    let mut expected_responses = 3;

    while let Some(msg) = read.next().await {
        let msg = msg?;
        if let Message::Text(text) = msg {
            let parsed: Value = serde_json::from_str(&text)?;

            // Handle subscription responses
            if let Some(id) = parsed.get("id").and_then(|v| v.as_u64()) {
                if let Some(sid) = parsed.get("result").and_then(|v| v.as_u64()) {
                    if let Some((_, _, source)) = subs.iter().find(|(i, _, _)| *i == id) {
                        sub_map.insert(sid, source.clone());
                        expected_responses -= 1;
                    }
                }
                if expected_responses == 0 {
                    continue;
                }
                continue;
            }

            // Handle notifications
            if let Some(method) = parsed.get("method").and_then(|v| v.as_str()) {
                if method == "logsNotification" {
                    let params = &parsed["params"];
                    let sub_id = params["subscription"].as_u64().unwrap_or(0);
                    let result = &params["result"];
                    let value = &result["value"];
                    let context = &result["context"];

                    let signature = value["signature"].as_str().unwrap_or("").to_string();
                    let slot = context["slot"].as_u64().unwrap_or(0);
                    let logs: Vec<String> = value["logs"]
                        .as_array()
                        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
                        .unwrap_or_default();

                    let source = sub_map.get(&sub_id).cloned().unwrap_or(LogSource::PumpFun);

                    let _ = tx.send(WssLog { signature, logs, slot, source }).await;
                }
            }
        }
    }

    Ok(())
}
