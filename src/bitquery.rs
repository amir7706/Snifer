use crate::config::Config;
use crate::types::DexDestination;
use anyhow::Result;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use tokio::sync::mpsc;
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;

pub mod solana_corecast {
    tonic::include_proto!("solana_corecast");
}

pub mod solana_messages {
    tonic::include_proto!("solana_messages");
}

use solana_corecast::core_cast_client::CoreCastClient;
use solana_corecast::{AddressFilter, SubscribePoolsRequest, SubscribeTradesRequest};

fn bs58(bytes: &[u8]) -> String {
    bs58::encode(bytes).into_string()
}

#[derive(Debug, Clone)]
pub struct PoolEvent {
    pub signature: String,
    pub slot: u64,
    pub mint: Option<String>,
    pub dex: DexDestination,
    pub pool_address: String,
    /// Post-amounts from pool creation for price calculation
    pub base_post_amt: Option<u64>,
    pub quote_post_amt: Option<u64>,
    pub base_decimals: Option<u32>,
    pub quote_decimals: Option<u32>,
    /// Raw account addresses from the pool creation instruction (for swap building)
    pub ix_accounts: Vec<String>,
}

pub type EventSender = mpsc::Sender<PoolEvent>;

pub struct BitqueryClient {
    token: String,
    programs: Vec<String>,
    sender: Arc<Mutex<Option<EventSender>>>,
}

impl BitqueryClient {
    pub fn new(cfg: &Config) -> Self {
        Self {
            token: cfg.bitquery_token.clone(),
            programs: vec![
                cfg.pumpswap_amm.clone(),
                cfg.raydium_amm_v4.clone(),
            ],
            sender: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_sender(&self, tx: EventSender) {
        if let Ok(mut g) = self.sender.lock() {
            *g = Some(tx);
        }
    }

    pub async fn run(&self) -> Result<()> {
        loop {
            let tx = self.sender.lock().ok().and_then(|g| g.clone());
            match self.connect(&tx).await {
                Ok(()) => {
                    crate::logger::log_msg("BQ", "stream ended (reconnect 1s)");
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
                Err(e) => {
                    crate::logger::log_msg("BQ", &format!("error: {} (reconnect 5s)", e));
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                }
            }
        }
    }

    async fn connect(&self, tx: &Option<EventSender>) -> Result<()> {
        let channel = Channel::from_shared("https://corecast.bitquery.io".to_string())?
            .initial_stream_window_size(Some(16 * 1024 * 1024))
            .initial_connection_window_size(Some(128 * 1024 * 1024))
            .keep_alive_timeout(std::time::Duration::from_secs(5))
            .keep_alive_while_idle(true)
            .connect()
            .await?;

        let mut client = CoreCastClient::new(channel);

        // Subscription 1: dex_pools — detect new pools (migrations)
        let pool_req = SubscribePoolsRequest {
            program: Some(AddressFilter { addresses: self.programs.clone() }),
            pool: None,
            token: None,
        };
        let mut req = tonic::Request::new(pool_req);
        req.metadata_mut().insert("authorization", MetadataValue::try_from(format!("Bearer {}", self.token))?);
        let mut pool_stream = client.dex_pools(req).await?.into_inner();
        crate::logger::log_msg("BQ", "dex_pools connected");

        // Track pool addresses seen via dex_pools
        let known_pools: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));

        loop {
            tokio::select! {
                pool_msg = pool_stream.message() => {
                    match pool_msg? {
                        Some(msg) => self.handle_pool(msg, tx, &known_pools),
                        None => return Ok(()),
                    }
                }
            }
        }
    }

    fn handle_pool(&self, msg: solana_corecast::PoolLiquidityChangeStreamMessage, tx: &Option<EventSender>,
                    known_pools: &Arc<Mutex<HashSet<String>>>) {
        let signature = msg.transaction.as_ref().map(|t| bs58(&t.signature)).unwrap_or_default();
        let slot = msg.block.as_ref().map(|b| b.slot).unwrap_or(0);
        let ok = msg.transaction.as_ref().and_then(|t| t.status.as_ref()).map(|s| s.success).unwrap_or(false);
        if !ok || signature.is_empty() { return; }

        if let Some(event) = &msg.pool_event {
            let dex = Self::map_dex(&event.dex);
            if dex == DexDestination::Unknown { return; }

            let pool_address = event.market.as_ref().map(|m| bs58(&m.market_address)).unwrap_or_default();
            let mint = event.market.as_ref().and_then(|m| {
                let is_wsol = |addr: &str| addr == "So11111111111111111111111111111111111111112";
                m.base_currency.as_ref().map(|c| bs58(&c.mint_address))
                    .filter(|a| !is_wsol(a))
                    .or_else(|| m.quote_currency.as_ref().map(|c| bs58(&c.mint_address)))
            });

            // Extract decimals and post-amounts for price calculation
            let (base_decimals, quote_decimals) = event.market.as_ref()
                .map(|m| (
                    m.base_currency.as_ref().map(|c| c.decimals),
                    m.quote_currency.as_ref().map(|c| c.decimals),
                )).unwrap_or((None, None));
            let (base_post_amt, quote_post_amt) = (
                event.base_currency.as_ref().map(|b| b.post_amount),
                event.quote_currency.as_ref().map(|q| q.post_amount),
            );

            // Extract account addresses from the instruction (for swap vault derivation)
            let ix_accounts: Vec<String> = event.instruction.as_ref()
                .map(|inst| inst.accounts.iter()
                    .map(|a| bs58(&a.address))
                    .collect()
                ).unwrap_or_default();

            // Track this pool
            if let Ok(mut pools) = known_pools.lock() {
                pools.insert(pool_address.clone());
            }

            if let Some(s) = tx {
                let _ = s.try_send(PoolEvent {
                    signature, slot, mint, dex, pool_address,
                    base_post_amt, quote_post_amt,
                    base_decimals, quote_decimals,
                    ix_accounts,
                });
            }
        }
    }

    fn map_dex(dex: &Option<solana_messages::DexInfo>) -> DexDestination {
        match dex {
            Some(d) => {
                let f = d.protocol_family.to_lowercase();
                if f.contains("pump") { DexDestination::PumpSwap }
                else if f.contains("raydium") { DexDestination::RaydiumAmmV4 }
                else if f.contains("meteora") {
                    let n = d.protocol_name.to_lowercase();
                    if n.contains("dlmm") { DexDestination::MeteoraDlmm }
                    else { DexDestination::MeteoraDbc }
                }
                else { DexDestination::Unknown }
            }
            None => DexDestination::Unknown,
        }
    }
}
