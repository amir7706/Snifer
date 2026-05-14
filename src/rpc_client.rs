use crate::config::Config;
use crate::types::*;
use anyhow::Result;
use serde_json::json;

pub struct RpcClient {
    client: reqwest::Client,
    url: String,
}

impl RpcClient {
    pub fn new(cfg: &Config) -> Self {
        Self {
            client: reqwest::Client::new(),
            url: cfg.http_url.clone(),
        }
    }

    pub fn http_url(&self) -> &str {
        &self.url
    }

    pub async fn get_transaction(&self, signature: &str) -> Result<TxResult> {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "getTransaction",
            "params": [
                signature,
                {
                    "encoding": "jsonParsed",
                    "commitment": "confirmed",
                    "maxSupportedTransactionVersion": 0
                }
            ]
        });

        let resp: TxResponse = self.client
            .post(&self.url)
            .json(&body)
            .send()
            .await?
            .json()
            .await?;

        resp.result.ok_or_else(|| anyhow::anyhow!("Transaction not found: {}", signature))
    }

    pub async fn get_transaction_with_retry(&self, signature: &str, max_retries: u32) -> Result<TxResult> {
        let delays = [200u64, 300, 500, 1000, 2000];
        let attempts = (max_retries as usize).min(delays.len());
        for i in 0..attempts {
            match self.get_transaction(signature).await {
                Ok(tx) => return Ok(tx),
                Err(e) => {
                    if i < attempts - 1 {
                        tokio::time::sleep(std::time::Duration::from_millis(delays[i])).await;
                    } else {
                        return Err(e);
                    }
                }
            }
        }
        anyhow::bail!("Failed after {} retries", max_retries)
    }

    pub async fn get_account_info(&self, pubkey: &str) -> Result<Vec<u8>> {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "getAccountInfo",
            "params": [
                pubkey,
                { "encoding": "base64", "commitment": "confirmed" }
            ]
        });

        let resp: AccountInfoResponse = self.client
            .post(&self.url)
            .json(&body)
            .send()
            .await?
            .json()
            .await?;

        let value = resp.result
            .and_then(|r| r.value)
            .ok_or_else(|| anyhow::anyhow!("Account not found: {}", pubkey))?;

        if let Some(b64) = value.data.first().and_then(|v| v.as_str()) {
            use base64::Engine;
            let engine = base64::engine::general_purpose::GeneralPurpose::new(
                &base64::alphabet::STANDARD,
                base64::engine::GeneralPurposeConfig::new(),
            );
            Ok(engine.decode(b64)?)
        } else {
            anyhow::bail!("No base64 data for account {}", pubkey);
        }
    }

    pub async fn get_multiple_accounts(&self, pubkeys: &[String]) -> Result<Vec<AccountValue>> {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "getMultipleAccounts",
            "params": [
                pubkeys,
                { "encoding": "base64", "commitment": "confirmed" }
            ]
        });

        let resp: MultiAccountsResponse = self.client
            .post(&self.url)
            .json(&body)
            .send()
            .await?
            .json()
            .await?;

        let values = resp.result
            .ok_or_else(|| anyhow::anyhow!("getMultipleAccounts returned null"))?;

        let result: Vec<AccountValue> = values.into_iter()
            .flatten()
            .collect();

        if result.len() < pubkeys.len() {
            anyhow::bail!("getMultipleAccounts: expected {} accounts, got {}", pubkeys.len(), result.len());
        }

        Ok(result)
    }
}
