use tokio_tungstenite::{connect_async, tungstenite::Message};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::env;

#[tokio::main]
async fn main() {
    let key = env::var("HELIUS_API_KEY").unwrap_or_else(|_| "2aaf379d-e3f8-4d5a-842c-6f61f12fdff9".into());
    let url = format!("wss://mainnet.helius-rpc.com/?api-key={}", key);

    println!("Connecting...");
    let (ws_stream, _) = connect_async(&url).await.unwrap();
    let (mut write, mut read) = ws_stream.split();

    // Subscribe to 39az wallet logs
    let sub = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "logsSubscribe",
        "params": [
            {"mentions": ["39azUYFWPz3VHgKCf3VChUwbpURdCHRxjWVowf5jUJjg"]},
            {"commitment": "processed"}
        ]
    });

    write.send(Message::Text(sub.to_string())).await.unwrap();
    println!("Subscribed to 39az wallet. Waiting 60s...");

    // Also try the pump.fun program as backup
    let sub2 = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "logsSubscribe",
        "params": [
            {"mentions": ["6EF8rrecthR5Dkzon8Nwu78hRvfCKubJ14M5uBEwF6P"]},
            {"commitment": "processed"}
        ]
    });
    // Don't subscribe to program logs to keep it clean

    let mut count = 0u64;
    for _ in 0..600 {
        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;

        if let Ok(Some(msg)) = tokio::time::timeout(
            tokio::time::Duration::from_millis(10),
            read.next(),
        ).await {
            match msg {
                Ok(Message::Text(text)) => {
                    let parsed: Value = serde_json::from_str(&text).unwrap_or_default();
                    if parsed.get("id").is_some() { 
                        if let Some(rid) = parsed["id"].as_u64() {
                            println!("Subscription {} registered: {:?}", rid, parsed.get("result"));
                        }
                        continue; 
                    }
                    count += 1;
                    let method = parsed["method"].as_str().unwrap_or("?");
                    let params = &parsed["params"];
                    let slot = params["result"]["context"]["slot"].as_u64().unwrap_or(0);
                    let logs = &params["result"]["value"]["logs"];
                    let sig = params["result"]["value"]["signature"].as_str().unwrap_or("?");
                    let log_count = logs.as_array().map(|a| a.len()).unwrap_or(0);

                    println!("\n[#{}] method={} slot={} sig={} logs={}", 
                        count, method, slot, &sig[..12.min(sig.len())], log_count);

                    if let Some(arr) = logs.as_array() {
                        for l in arr.iter().take(8) {
                            let s = l.as_str().unwrap_or("");
                            if s.contains("invoke") || s.contains("log:") || s.contains("initialize2") || s.contains("migrate") {
                                println!("  {}", if s.len() > 120 { &s[..120] } else { s });
                            }
                        }
                    }
                }
                Ok(Message::Close(_)) => { println!("Closed"); break; }
                Err(e) => println!("Error: {}", e),
                _ => {}
            }
        }

        if count >= 20 {
            println!("\nGot 20 events, stopping...");
            break;
        }
    }

    println!("\nDone. Total events: {}", count);
}
