use anyhow::Result;
use serde_json::json;
use solana_sdk::transaction::VersionedTransaction;
use base64::Engine;
use std::sync::Arc;
use tokio::sync::RwLock;
use futures::future::select_all;

pub struct JitoClient {
    client: reqwest::Client,
    urls: Vec<String>,
    current_idx: Arc<RwLock<usize>>,
}

impl JitoClient {
    pub fn new(jito_urls: Vec<String>) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            urls: jito_urls,
            current_idx: Arc::new(RwLock::new(0)),
        }
    }

    pub async fn current_url(&self) -> String {
        let idx = *self.current_idx.read().await;
        self.urls[idx % self.urls.len()].clone()
    }

    async fn rotate_url(&self) -> String {
        let mut idx = self.current_idx.write().await;
        *idx = (*idx + 1) % self.urls.len();
        let new_url = self.urls[*idx].clone();
        crate::logger::log_msg("JITO", &format!("Rotating to Jito: {}", new_url));
        new_url
    }

    pub async fn send_bundle(&self, swap_tx: &VersionedTransaction) -> Result<String> {
        let tx_bytes = bincode::serialize(swap_tx)
            .map_err(|e| anyhow::anyhow!("Failed to serialize tx: {}", e))?;
        let engine = base64::engine::general_purpose::STANDARD;
        let encoded = engine.encode(&tx_bytes);

        let body = json!({
            "jsonrpc": "2.0", "id": 1,
            "method": "sendBundle",
            "params": [
                [encoded],
                { 
                    "encoding": "base64",
                    "maxSupportedTransactionVersion": 0 
                }
            ]
        });

        // Parallel Submission: Send to all Jito regional endpoints simultaneously
        let mut futures = Vec::new();
        for url in &self.urls {
            let client = self.client.clone();
            let body_clone = body.clone();
            let url_clone = url.clone();
            futures.push(tokio::spawn(async move {
                match client.post(&url_clone).json(&body_clone).send().await {
                    Ok(resp) => {
                        match resp.json::<serde_json::Value>().await {
                            Ok(json) => {
                                if let Some(bundle_id) = json["result"].as_str() {
                                    return Ok(bundle_id.to_string());
                                }
                                if let Some(err) = json.get("error") {
                                    let msg = err.get("message").and_then(|m| m.as_str()).unwrap_or("unknown");
                                    return Err(anyhow::anyhow!("Jito error on {}: {}", url_clone, msg));
                                }
                                Err(anyhow::anyhow!("Unexpected response from {}", url_clone))
                            }
                            Err(e) => Err(anyhow::anyhow!("JSON decode error on {}: {}", url_clone, e))
                        }
                    }
                    Err(e) => Err(anyhow::anyhow!("HTTP error on {}: {}", url_clone, e))
                }
            }));
        }

        // Wait for the first success or for all to fail
        let mut last_err = anyhow::anyhow!("All Jito submissions failed");
        let mut results = select_all(futures).await;
        
        loop {
            match results.0 {
                Ok(Ok(bundle_id)) => return Ok(bundle_id),
                Ok(Err(e)) => last_err = e,
                Err(e) => last_err = anyhow::anyhow!("Task join error: {}", e),
            }

            if results.2.is_empty() { break; }
            results = select_all(results.2).await;
        }

        Err(last_err)
    }

    pub async fn get_bundle_status(&self, bundle_id: &str) -> Result<(String, serde_json::Value)> {
        let body = json!({
            "jsonrpc": "2.0", "id": 1,
            "method": "getBundleStatuses",
            "params": [[bundle_id]]
        });

        let mut last_err = anyhow::anyhow!("Unknown error");
        for _ in 0..2 {
            let url = self.current_url().await;
            match self.client.post(&url).json(&body).send().await {
                Ok(resp) => {
                    let resp_val: serde_json::Value = resp.json().await?;
                    if let Some(bundle) = resp_val["result"]["value"].as_array().and_then(|a| a.first()) {
                        let status = bundle["confirmation_status"]
                            .as_str()
                            .or_else(|| bundle["status"].as_str())
                            .unwrap_or("unknown")
                            .to_string();

                        let normalized = match status.as_str() {
                            "landed" | "confirmed" | "finalized" => "success".to_string(),
                            "failed" | "rejected" | "dropped" => "failed".to_string(),
                            other => other.to_string(),
                        };
                        return Ok((normalized, resp_val));
                    }
                    last_err = anyhow::anyhow!("Bundle status not found for {}", bundle_id);
                }
                Err(e) => {
                    last_err = anyhow::anyhow!("Jito status HTTP error: {}", e);
                    self.rotate_url().await;
                }
            }
        }
        Err(last_err)
    }
}
