use crate::config::{JITO_TIP_ACCOUNT, JITO_TIP_SOL, COMPUTE_UNITS};
use anyhow::Result;
use serde_json::json;
use solana_sdk::{
    compute_budget::ComputeBudgetInstruction,
    instruction::{AccountMeta, Instruction},
    message::{Message, VersionedMessage},
    pubkey::Pubkey,
    signature::{Keypair, Signer},
    system_instruction,
    transaction::VersionedTransaction,
};

pub struct JitoClient {
    client: reqwest::Client,
    url: String,
    tip_pubkey: Pubkey,
}

impl JitoClient {
    pub fn new(jito_url: &str) -> Self {
        let tip_pubkey = JITO_TIP_ACCOUNT.parse().expect("Invalid Jito tip account");
        Self {
            client: reqwest::Client::new(),
            url: jito_url.to_string(),
            tip_pubkey,
        }
    }

    pub fn build_bundle(
        &self,
        swap_tx: &VersionedTransaction,
        keypair: &Keypair,
        tip_sol: f64,
    ) -> Vec<String> {
        let tip_ix = Instruction {
            program_id: solana_sdk::system_program::id(),
            accounts: vec![
                AccountMeta::new(keypair.pubkey(), true),
                AccountMeta::new(self.tip_pubkey, false),
            ],
            data: system_instruction::transfer(
                &keypair.pubkey(),
                &self.tip_pubkey,
                (tip_sol * 1_000_000_000.0) as u64,
            )
            .data,
        };

        let blockhash = swap_tx.message.recent_blockhash();
        let msg = Message::new(&[tip_ix], Some(&keypair.pubkey()));
        let tip_tx = VersionedTransaction::try_new(VersionedMessage::Legacy(msg), &[keypair])
            .unwrap_or_else(|_| panic!("tip tx failed"));

        let mut bundle_txs = Vec::new();
        let swap_bytes = bincode::serialize(swap_tx).unwrap_or_default();
        bundle_txs.push(bs58::encode(&swap_bytes).into_string());
        let tip_bytes = bincode::serialize(&tip_tx).unwrap_or_default();
        bundle_txs.push(bs58::encode(&tip_bytes).into_string());
        bundle_txs
    }

    pub async fn send_bundle(&self, swap_tx: &VersionedTransaction, keypair: &Keypair, tip_sol: f64) -> Result<String> {
        let bundle = self.build_bundle(swap_tx, keypair, tip_sol);

        let body = json!({
            "jsonrpc": "2.0", "id": 1,
            "method": "sendBundle",
            "params": [bundle]
        });

        let resp: serde_json::Value = self.client
            .post(&self.url)
            .json(&body)
            .send()
            .await?
            .json()
            .await?;

        let bundle_id = resp["result"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Jito sendBundle failed: {:?}", resp))?;

        Ok(bundle_id.to_string())
    }

    pub async fn get_bundle_status(&self, bundle_id: &str) -> Result<String> {
        let body = json!({
            "jsonrpc": "2.0", "id": 1,
            "method": "getBundleStatuses",
            "params": [[bundle_id]]
        });

        let resp: serde_json::Value = self.client
            .post(&self.url)
            .json(&body)
            .send()
            .await?
            .json()
            .await?;

        let status = resp["result"]["value"][0]["status"]
            .as_str()
            .unwrap_or("unknown")
            .to_string();

        Ok(status)
    }

    pub async fn get_bundle_transactions(&self, bundle_id: &str) -> Result<Vec<String>> {
        let body = json!({
            "jsonrpc": "2.0", "id": 1,
            "method": "getBundleStatuses",
            "params": [[bundle_id]]
        });

        let resp: serde_json::Value = self.client
            .post(&self.url)
            .json(&body)
            .send()
            .await?
            .json()
            .await?;

        let txs = resp["result"]["value"][0]["transactions"]
            .as_array()
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();

        Ok(txs)
    }
}
