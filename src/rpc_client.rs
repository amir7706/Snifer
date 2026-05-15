use crate::config::Config;
use crate::types::*;
use anyhow::Result;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::RwLock;

pub struct RpcClient {
    client: reqwest::Client,
    urls: Vec<String>,
    current_idx: Arc<RwLock<usize>>,
}

impl RpcClient {
    pub fn new(cfg: &Config) -> Self {
        Self {
            client: reqwest::Client::new(),
            urls: cfg.rpc_urls.clone(),
            current_idx: Arc::new(RwLock::new(0)),
        }
    }

    pub async fn http_url(&self) -> String {
        let idx = *self.current_idx.read().await;
        self.urls[idx % self.urls.len()].clone()
    }

    async fn rotate_url(&self) -> String {
        let mut idx = self.current_idx.write().await;
        *idx = (*idx + 1) % self.urls.len();
        let new_url = self.urls[*idx].clone();
        crate::logger::log_msg("RPC", &format!("Rotating to RPC: {}", new_url));
        new_url
    }

    pub async fn get_transaction(&self, signature: &str) -> Result<TxResult> {
        self.get_transaction_with_retry(signature, 3).await
    }

    pub async fn get_transaction_with_retry(&self, signature: &str, max_retries: u32) -> Result<TxResult> {
        let mut last_err = anyhow::anyhow!("Unknown error");
        for attempt in 0..max_retries {
            let url = self.http_url().await;
            let body = json!({
                "jsonrpc": "2.0", "id": 1,
                "method": "getTransaction",
                "params": [
                    signature,
                    { "encoding": "jsonParsed", "commitment": "confirmed", "maxSupportedTransactionVersion": 0 }
                ]
            });

            match self.client.post(&url).json(&body).send().await {
                Ok(resp) => {
                    if resp.status() == 429 {
                        crate::logger::log_msg("RPC", &format!("429 Rate Limit on {}", url));
                        self.rotate_url().await;
                        continue;
                    }
                    match resp.json::<TxResponse>().await {
                        Ok(data) => {
                            if let Some(res) = data.result {
                                return Ok(res);
                            } else {
                                last_err = anyhow::anyhow!("Transaction not found: {}", signature);
                            }
                        }
                        Err(e) => last_err = anyhow::anyhow!("JSON error: {}", e),
                    }
                }
                Err(e) => {
                    last_err = anyhow::anyhow!("HTTP error: {}", e);
                    self.rotate_url().await;
                }
            }
            if attempt < max_retries - 1 {
                tokio::time::sleep(std::time::Duration::from_millis(500 * (attempt + 1) as u64)).await;
            }
        }
        Err(last_err)
    }

    pub async fn get_account_info(&self, pubkey: &str) -> Result<Vec<u8>> {
        let mut last_err = anyhow::anyhow!("Unknown error");
        for _ in 0..3 {
            let url = self.http_url().await;
            let body = json!({
                "jsonrpc": "2.0", "id": 1,
                "method": "getAccountInfo",
                "params": [pubkey, { "encoding": "base64", "commitment": "confirmed" }]
            });

            match self.client.post(&url).json(&body).send().await {
                Ok(resp) => {
                    if resp.status() == 429 {
                        self.rotate_url().await;
                        continue;
                    }
                    match resp.json::<AccountInfoResponse>().await {
                        Ok(data) => {
                            let value = data.result.and_then(|r| r.value)
                                .ok_or_else(|| anyhow::anyhow!("Account not found: {}", pubkey))?;
                            if let Some(b64) = value.data.first().and_then(|v| v.as_str()) {
                                use base64::Engine;
                                let engine = base64::engine::general_purpose::STANDARD;
                                return Ok(engine.decode(b64)?);
                            } else {
                                return Err(anyhow::anyhow!("No base64 data for account {}", pubkey));
                            }
                        }
                        Err(e) => last_err = anyhow::anyhow!("JSON error: {}", e),
                    }
                }
                Err(e) => {
                    last_err = anyhow::anyhow!("HTTP error: {}", e);
                    self.rotate_url().await;
                }
            }
        }
        Err(last_err)
    }

    pub async fn get_multiple_accounts(&self, pubkeys: &[String]) -> Result<Vec<AccountValue>> {
        let mut last_err = anyhow::anyhow!("Unknown error");
        for _ in 0..3 {
            let url = self.http_url().await;
            let body = json!({
                "jsonrpc": "2.0", "id": 1,
                "method": "getMultipleAccounts",
                "params": [pubkeys, { "encoding": "base64", "commitment": "confirmed" }]
            });

            match self.client.post(&url).json(&body).send().await {
                Ok(resp) => {
                    if resp.status() == 429 {
                        self.rotate_url().await;
                        continue;
                    }
                    match resp.json::<MultiAccountsResponse>().await {
                        Ok(data) => {
                            let values = data.result.ok_or_else(|| anyhow::anyhow!("getMultipleAccounts returned null"))?;
                            let result: Vec<AccountValue> = values.into_iter().flatten().collect();
                            return Ok(result);
                        }
                        Err(e) => last_err = anyhow::anyhow!("JSON error: {}", e),
                    }
                }
                Err(e) => {
                    last_err = anyhow::anyhow!("HTTP error: {}", e);
                    self.rotate_url().await;
                }
            }
        }
        Err(last_err)
    }

    pub async fn get_balance(&self, pubkey: &str) -> Result<u64> {
        let mut last_err = anyhow::anyhow!("Unknown error");
        for _ in 0..3 {
            let url = self.http_url().await;
            let body = json!({
                "jsonrpc": "2.0", "id": 1,
                "method": "getBalance",
                "params": [pubkey, { "commitment": "confirmed" }]
            });
            match self.client.post(&url).json(&body).send().await {
                Ok(resp) => {
                    if resp.status() == 429 {
                        self.rotate_url().await;
                        continue;
                    }
                    let json_val: serde_json::Value = resp.json().await?;
                    if let Some(val) = json_val["result"]["value"].as_u64() {
                        return Ok(val);
                    } else {
                        last_err = anyhow::anyhow!("getBalance failed: {:?}", json_val);
                    }
                }
                Err(e) => {
                    last_err = anyhow::anyhow!("HTTP error: {}", e);
                    self.rotate_url().await;
                }
            }
        }
        Err(last_err)
    }

    pub async fn get_latest_blockhash(&self) -> Result<solana_sdk::hash::Hash> {
        let mut last_err = anyhow::anyhow!("Unknown error");
        for _ in 0..3 {
            let url = self.http_url().await;
            let body = json!({
                "jsonrpc": "2.0", "id": 1,
                "method": "getLatestBlockhash",
                "params": [{ "commitment": "processed" }]
            });
            match self.client.post(&url).json(&body).send().await {
                Ok(resp) => {
                    if resp.status() == 429 {
                        self.rotate_url().await;
                        continue;
                    }
                    let json_val: serde_json::Value = resp.json().await?;
                    if let Some(bh_str) = json_val["result"]["value"]["blockhash"].as_str() {
                        use std::str::FromStr;
                        return Ok(solana_sdk::hash::Hash::from_str(bh_str)?);
                    } else {
                        last_err = anyhow::anyhow!("getLatestBlockhash failed: {:?}", json_val);
                    }
                }
                Err(e) => {
                    last_err = anyhow::anyhow!("HTTP error: {}", e);
                    self.rotate_url().await;
                }
            }
        }
        Err(last_err)
    }
}
