use crate::config::{
    TRADE_MIN_LIQ, TRADE_MIN_GAP, TRADE_MAX_GAP,
    PAPER_TRADE, SAFETY_CHECK_ENABLED,
};
use crate::jito::JitoClient;
use crate::rpc_client::RpcClient;
use crate::swap::{build_atomic_arb, calc_tip, calc_total_costs};
use crate::types::{DexDestination, TokenMigration, TradeStatus};
use crate::state::SharedState;
use anyhow::Result;
use solana_sdk::signature::Keypair;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::io::AsyncWriteExt;

#[derive(Debug, Clone)]
pub struct TradeRecord {
    pub id: u64,
    pub timestamp: String,
    pub mint: String,
    pub dex: String,
    pub observed_price: f64,
    pub execution_price: f64,
    pub liq_sol: f64,
    pub gap_pct: f64,
    pub slippage_pct: f64,
    pub status: TradeStatus,
    pub error_reason: String,
}

impl TradeRecord {
    fn header() -> &'static str { "id,timestamp,mint,dex,observed_price,execution_price,liq_sol,gap_pct,slippage_pct,status,error\n" }
    fn to_csv(&self) -> String {
        format!("{},{},{},{},{:.12},{:.12},{:.1},{:.4},{:.2},{},{}\n",
            self.id, self.timestamp, self.mint, self.dex,
            self.observed_price, self.execution_price,
            self.liq_sol, self.gap_pct, self.slippage_pct,
            self.status, self.error_reason)
    }
}

pub struct TradeLogger {
    file: tokio::fs::File,
    next_id: Arc<AtomicU64>,
}

impl TradeLogger {
    pub async fn new(path: &str) -> Result<Self> {
        let exists = tokio::fs::try_exists(path).await.unwrap_or(false);
        let mut file = tokio::fs::OpenOptions::new()
            .create(true).append(true).open(path).await?;
        if !exists { file.write_all(TradeRecord::header().as_bytes()).await?; }
        Ok(Self { file, next_id: Arc::new(AtomicU64::new(1)) })
    }
    pub fn next_trade_id(&self) -> u64 { self.next_id.fetch_add(1, Ordering::SeqCst) }
    pub async fn log_trade(&mut self, record: &TradeRecord) {
        let line = record.to_csv();
        let _ = self.file.write_all(line.as_bytes()).await;
        let _ = self.file.flush().await;
    }
}

pub enum TradeAction {
    Execute,
    Skip(String),
}

pub struct Executor {
    pub wallet: Option<Keypair>,
    pub jito: JitoClient,
    pub rpc: RpcClient,
    mint_safety_cache: Mutex<HashMap<String, (bool, Instant)>>,
    last_jito_send: Mutex<Instant>,
}

impl Executor {
    pub fn new(private_key_b58: Option<&str>, jito_urls: Vec<String>, _rpc_urls: Vec<String>) -> Self {
        let wallet = private_key_b58.and_then(|pk| {
            bs58::decode(pk).into_vec().ok().and_then(|b| Keypair::from_bytes(&b).ok())
        });
        
        // Re-load config for local constants if needed, but use passed URLs
        let cfg = crate::config::Config::from_env().unwrap_or_else(|_| {
            panic!("Failed to load config in Executor::new");
        });

        Self {
            wallet,
            jito: JitoClient::new(jito_urls),
            rpc: RpcClient::new(&cfg), // This now uses cfg.rpc_urls
            mint_safety_cache: Mutex::new(HashMap::new()),
            last_jito_send: Mutex::new(Instant::now() - std::time::Duration::from_secs(10)),
        }
    }

    pub fn evaluate(&self, m: &TokenMigration) -> TradeAction {
        if m.liq_sol < TRADE_MIN_LIQ {
            return TradeAction::Skip(format!("liq {:.1} < MIN {}", m.liq_sol, TRADE_MIN_LIQ));
        }
        if m.gap_pct < -90.0 {
            return TradeAction::Skip(format!("crash: gap {:.1}% < -90%", m.gap_pct));
        }
        if m.gap_pct < TRADE_MIN_GAP {
            return TradeAction::Skip(format!("gap {:.2} < MIN {}", m.gap_pct, TRADE_MIN_GAP));
        }
        if m.gap_pct > TRADE_MAX_GAP {
            return TradeAction::Skip(format!("gap {:.2} > MAX {}", m.gap_pct, TRADE_MAX_GAP));
        }
        if !matches!(m.dex, DexDestination::PumpSwap | DexDestination::RaydiumAmmV4) {
            return TradeAction::Skip(format!("DEX {:?} not supported", m.dex));
        }
        if m.dex == DexDestination::PumpSwap && m.pump_swap_accounts.is_none() {
            return TradeAction::Skip("no PumpSwap accounts extracted".into());
        }
        if m.dex == DexDestination::RaydiumAmmV4 && m.raydium_accounts.is_none() {
            return TradeAction::Skip("no Raydium accounts extracted".into());
        }
        if self.wallet.is_none() {
            return TradeAction::Skip("no PRIVATE_KEY".into());
        }
        TradeAction::Execute
    }

    fn check_mint_safety_from_bytes(data: &[u8]) -> bool {
        if data.len() < 82 { return false; }
        let mint_auth = u32::from_le_bytes(data[0..4].try_into().unwrap_or([1; 4]));
        let freeze_auth = u32::from_le_bytes(data[46..50].try_into().unwrap_or([1; 4]));
        mint_auth == 0 && freeze_auth == 0
    }

    fn set_phase(state: &Option<Arc<SharedState>>, phase: &str) {
        if let Some(s) = state {
            if let Ok(mut inner) = s.inner.write() {
                inner.trade_phase = phase.to_string();
            }
        }
    }

    /// Execute atomic arbitrage with real-time phase tracking.
    pub async fn execute_atomic_arb(
        &self,
        m: &TokenMigration,
        logger: &mut TradeLogger,
        state: Option<Arc<SharedState>>,
    ) -> Result<TradeRecord> {
        let trade_id = logger.next_trade_id();
        let ts = chrono_now();
        let tip = calc_tip(m.dex_price, m.pump_price);

        let base = TradeRecord {
            id: trade_id, timestamp: ts, mint: m.mint.clone(), dex: m.dex.to_string(),
            observed_price: m.dex_price, execution_price: 0.0, liq_sol: m.liq_sol,
            gap_pct: m.gap_pct, slippage_pct: 0.5, status: TradeStatus::Pending,
            error_reason: String::new(),
        };

        // Phase: Evaluating
        Self::set_phase(&state, "evaluating");

        match self.evaluate(m) {
            TradeAction::Skip(reason) => {
                Self::set_phase(&state, "idle");
                let mut r = base;
                r.status = TradeStatus::Rejected;
                r.error_reason = reason;
                logger.log_trade(&r).await;
                self.log_msg(&format!("#{} SKIP {} {}: {}", r.id, m.mint_short, m.dex, r.error_reason));
                return Ok(r);
            }
            TradeAction::Execute => {}
        }

        let wallet = match self.wallet.as_ref() {
            Some(w) => w,
            None => {
                Self::set_phase(&state, "idle");
                let mut r = base;
                r.status = TradeStatus::Error;
                r.error_reason = "no wallet".into();
                logger.log_trade(&r).await;
                return Ok(r);
            }
        };

        // Phase: Checking profitability
        Self::set_phase(&state, "checking_profit");
        let costs = calc_total_costs(m.dex_price, m.pump_price);
        if costs.is_none() {
            Self::set_phase(&state, "idle");
            let mut r = base;
            r.status = TradeStatus::Rejected;
            r.error_reason = "not profitable after fees".into();
            logger.log_trade(&r).await;
            self.log_msg(&format!("#{} SKIP {} {}: {}", r.id, m.mint_short, m.dex, r.error_reason));
            return Ok(r);
        }

        // Phase: Building tx with a fresh blockhash
        Self::set_phase(&state, "building_tx");

        let rpc_url = self.rpc.http_url().await;
        
        let safety_future = async {
            if !SAFETY_CHECK_ENABLED { return true; }
            if let Ok(cache) = self.mint_safety_cache.lock() {
                if let Some(&(safe, t)) = cache.get(&m.mint) {
                    if t.elapsed() < std::time::Duration::from_secs(30) {
                        return safe;
                    }
                }
            }
            let safe = match self.rpc.get_account_info(&m.mint).await {
                Ok(data) => Self::check_mint_safety_from_bytes(&data),
                Err(_) => false,
            };
            if let Ok(mut cache) = self.mint_safety_cache.lock() {
                cache.insert(m.mint.clone(), (safe, Instant::now()));
            }
            safe
        };

        // Fetch a fresh blockhash right before building/signing
        let blockhash = match self.rpc.get_latest_blockhash().await {
            Ok(bh) => bh,
            Err(_) => {
                // Fallback to shared cache if RPC fails
                crate::swap::get_shared_blockhash().unwrap_or_default()
            }
        };

        let arb_future = build_atomic_arb(
            &m.mint, &m.dex, wallet, &rpc_url, m.dex_price,
            &m.pump_swap_accounts, &m.raydium_accounts, &m.meteora_accounts, tip,
            m.token_decimals,
            blockhash,
        );

        let (arb_result, safe) = tokio::join!(arb_future, safety_future);

        if SAFETY_CHECK_ENABLED && !safe {
            Self::set_phase(&state, "idle");
            let mut r = base;
            r.status = TradeStatus::Rug;
            r.error_reason = "mint/freeze authority enabled".into();
            logger.log_trade(&r).await;
            self.log_msg(&format!("#{} RUG {} {}: {}", r.id, m.mint_short, m.dex, r.error_reason));
            return Ok(r);
        }

        if PAPER_TRADE {
            Self::set_phase(&state, "idle");
            let mut r = base;
            r.status = TradeStatus::Success;
            r.execution_price = m.dex_price;
            logger.log_trade(&r).await;
            self.log_msg(&format!("#{} PAPER: {} {} | gap={:+.2}%", r.id, m.mint_short, m.dex, m.gap_pct));
            return Ok(r);
        }

        // Phase: Sending to Jito
        Self::set_phase(&state, "sending_to_jito");

        match arb_result {
            Ok(arb_tx) => {
                // Rate limit: ensure at least 200ms between Jito sends
                {
                    let elapsed = self.last_jito_send.lock().map(|t| t.elapsed()).unwrap_or_default();
                    if elapsed < std::time::Duration::from_millis(200) {
                        tokio::time::sleep(std::time::Duration::from_millis(200) - elapsed).await;
                    }
                    if let Ok(mut t) = self.last_jito_send.lock() {
                        *t = Instant::now();
                    }
                }

                // Skip simulation to avoid Jito's 120s rate-limit penalty.
                // We rely on the atomic nature of the bundle for protection.
                
                let bundle_result = self.jito.send_bundle(&arb_tx).await;
                match bundle_result {
                    Ok(bundle_id) => {
                        // Phase: Confirming
                        Self::set_phase(&state, "confirming");

                        let mut confirmed = false;
                        let mut reject_reason = String::new();
                        let start_wait = Instant::now();
                        
                        for _ in 0..10 {
                            tokio::time::sleep(tokio::time::Duration::from_millis(800)).await;
                            match self.jito.get_bundle_status(&bundle_id).await {
                                Ok((status, full_resp)) => {
                                    if status == "success" {
                                        confirmed = true;
                                        break;
                                    } else if status == "failed" {
                                        let bundle = &full_resp["result"]["value"][0];
                                        reject_reason = bundle.get("error").and_then(|e| e.as_str())
                                            .or_else(|| bundle.get("rejection_error").and_then(|r| r.get("reason").and_then(|x| x.as_str())))
                                            .unwrap_or("unknown")
                                            .to_string();
                                        self.log_msg(&format!("#{} BUNDLE FAILED: {} reason={}", base.id, bundle_id, reject_reason));
                                        break;
                                    }
                                }
                                Err(_) => {
                                    // Turbo Timeout: If not found for more than 5 seconds, pivot immediately
                                    if start_wait.elapsed().as_secs() > 5 {
                                        reject_reason = "Bundle not found (Turbo Timeout)".to_string();
                                        self.log_msg(&format!("#{} BUNDLE TIMEOUT: {} not found after 5s", base.id, bundle_id));
                                        break;
                                    }
                                }
                            }
                        }

                        Self::set_phase(&state, "idle");
                        let mut r = base;
                        r.execution_price = m.dex_price;

                        if confirmed {
                            r.status = TradeStatus::Success;
                            logger.log_trade(&r).await;
                            self.log_msg(&format!("#{} CONFIRMED: {} {} | gap={:+.2}% | tip={:.4} SOL | bundle={}",
                                r.id, m.mint_short, m.dex, m.gap_pct, tip, bundle_id));
                        } else if !reject_reason.is_empty() {
                            r.status = TradeStatus::Rejected;
                            r.error_reason = format!("bundle rejected: {}", reject_reason);
                            logger.log_trade(&r).await;
                        } else {
                            r.status = TradeStatus::Pending;
                            r.error_reason = format!("bundle sent ({}), awaiting confirmation", bundle_id);
                            logger.log_trade(&r).await;
                            self.log_msg(&format!("#{} PENDING: {} {} | bundle={}", r.id, m.mint_short, m.dex, bundle_id));
                        }
                        Ok(r)
                    }
                    Err(e) => {
                        Self::set_phase(&state, "idle");
                        let mut r = base;
                        r.status = TradeStatus::Rejected;
                        r.error_reason = format!("jito: {}", e);
                        logger.log_trade(&r).await;
                        self.log_msg(&format!("#{} JITO ERROR {}: {}", r.id, m.mint_short, r.error_reason));
                        Ok(r)
                    }
                }
            }
            Err(e) => {
                Self::set_phase(&state, "idle");
                let mut r = base;
                r.status = TradeStatus::Error;
                r.error_reason = format!("build_tx: {}", e);
                logger.log_trade(&r).await;
                self.log_msg(&format!("#{} BUILD ERROR {}: {}", r.id, m.mint_short, r.error_reason));
                Ok(r)
            }
        }
    }

    fn log_msg(&self, msg: &str) {
        crate::logger::log_msg("EXEC", msg);
    }
}

fn chrono_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs();
    format!("{:02}:{:02}:{:02}", (secs % 86400) / 3600, (secs % 3600) / 60, secs % 60)
}
