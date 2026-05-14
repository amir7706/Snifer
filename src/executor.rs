use crate::config::{
    TRADE_MIN_LIQ, TRADE_MIN_GAP, TRADE_MAX_GAP, TRADE_AMOUNT_SOL,
    PAPER_TRADE, SAFETY_CHECK_ENABLED,
};
use crate::jito::JitoClient;
use crate::rpc_client::RpcClient;
use crate::swap::{build_atomic_arb, calc_tip};
use crate::types::{DexDestination, TokenMigration, TradeStatus};
use anyhow::Result;
use solana_sdk::signature::Keypair;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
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
}

impl Executor {
    pub fn new(private_key_b58: Option<&str>, jito_url: &str, _helius_url: &str) -> Self {
        let wallet = private_key_b58.and_then(|pk| {
            bs58::decode(pk).into_vec().ok().and_then(|b| Keypair::from_bytes(&b).ok())
        });
        let cfg = crate::config::Config::from_env().unwrap();
        Self { wallet, jito: JitoClient::new(jito_url), rpc: RpcClient::new(&cfg) }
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

    /// Execute atomic arbitrage: Buy + Sell in one single transaction.
    /// If not profitable, the entire transaction reverts — zero risk.
    pub async fn execute_atomic_arb(
        &self,
        m: &TokenMigration,
        logger: &mut TradeLogger,
    ) -> Result<TradeRecord> {
        let trade_id = logger.next_trade_id();
        let ts = chrono_now();
        let tip = calc_tip(m.dex_price, m.pump_price);

        let base = TradeRecord {
            id: trade_id,
            timestamp: ts,
            mint: m.mint.clone(),
            dex: m.dex.to_string(),
            observed_price: m.dex_price,
            execution_price: 0.0,
            liq_sol: m.liq_sol,
            gap_pct: m.gap_pct,
            slippage_pct: 0.5,
            status: TradeStatus::Pending,
            error_reason: String::new(),
        };

        match self.evaluate(m) {
            TradeAction::Skip(reason) => {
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
                let mut r = base;
                r.status = TradeStatus::Error;
                r.error_reason = "no wallet".into();
                logger.log_trade(&r).await;
                return Ok(r);
            }
        };

        // Safety + swap building in parallel
        let safety_future = async {
            if !SAFETY_CHECK_ENABLED { return true; }
            match self.rpc.get_account_info(&m.mint).await {
                Ok(data) => Self::check_mint_safety_from_bytes(&data),
                Err(_) => false,
            }
        };

        let arb_future = build_atomic_arb(
            &m.mint, &m.dex, wallet, self.rpc.http_url(), m.dex_price, &m.pump_swap_accounts, &m.raydium_accounts,
        );

        let (arb_result, safe) = tokio::join!(arb_future, safety_future);

        if SAFETY_CHECK_ENABLED && !safe {
            let mut r = base;
            r.status = TradeStatus::Rug;
            r.error_reason = "mint/freeze authority enabled".into();
            logger.log_trade(&r).await;
            self.log_msg(&format!("#{} RUG {} {}: {}", r.id, m.mint_short, m.dex, r.error_reason));
            return Ok(r);
        }

        if PAPER_TRADE {
            // Paper atomic arb — simulate what would happen
            let expected_profit = (m.dex_price - m.pump_price) * TRADE_AMOUNT_SOL / m.dex_price;
            let mut r = base;
            r.status = TradeStatus::Success;
            r.execution_price = m.dex_price;
            logger.log_trade(&r).await;
            self.log_msg(&format!("#{} PAPER ATOMIC: {} {} | {} SOL @ liq={:.1} gap={:+.2}% | est_profit={:.6} SOL | tip={:.4} SOL",
                r.id, m.mint_short, m.dex, TRADE_AMOUNT_SOL, m.liq_sol, m.gap_pct, expected_profit, tip));
            return Ok(r);
        }

        // Real atomic arbitrage
        match arb_result {
            Ok(arb_tx) => {
                let bundle_result = self.jito.send_bundle(&arb_tx, wallet, tip).await;
                match bundle_result {
                    Ok(bundle_id) => {
                        // Poll for bundle confirmation before logging success
                        let mut confirmed = false;
                        for _ in 0..10 {
                            tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
                            match self.jito.get_bundle_status(&bundle_id).await {
                                Ok(status) => {
                                    if status == "success" {
                                        confirmed = true;
                                        break;
                                    } else if status == "failed" {
                                        break;
                                    }
                                }
                                Err(_) => {}
                            }
                        }

                        let mut r = base;
                        r.execution_price = m.dex_price; // Quote price - actual price requires tx parsing

                        if confirmed {
                            r.status = TradeStatus::Success;
                            logger.log_trade(&r).await;
                            self.log_msg(&format!("#{} ATOMIC ARB: {} {} | gap={:+.2}% | tip={:.4} SOL | bundle={} | CONFIRMED",
                                r.id, m.mint_short, m.dex, m.gap_pct, tip, bundle_id));
                        } else {
                            r.status = TradeStatus::Pending;
                            r.error_reason = "bundle sent, awaiting confirmation".into();
                            logger.log_trade(&r).await;
                            self.log_msg(&format!("#{} ATOMIC PENDING: {} {} | gap={:+.2}% | bundle={}",
                                r.id, m.mint_short, m.dex, m.gap_pct, bundle_id));
                        }
                        Ok(r)
                    }
                    Err(e) => {
                        let mut r = base;
                        r.status = TradeStatus::Rejected;
                        r.error_reason = format!("jito: {}", e);
                        logger.log_trade(&r).await;
                        self.log_msg(&format!("#{} REJECTED {}: {}", r.id, m.mint_short, r.error_reason));
                        Ok(r)
                    }
                }
            }
            Err(e) => {
                let mut r = base;
                r.status = TradeStatus::Rejected;
                r.error_reason = format!("arb: {}", e);
                logger.log_trade(&r).await;
                self.log_msg(&format!("#{} ERROR {}: {}", r.id, m.mint_short, r.error_reason));
                Ok(r)
            }
        }
    }

    fn log_msg(&self, msg: &str) {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true).append(true).open("pump_scanner.log")
        {
            let _ = std::io::Write::write_fmt(&mut f, format_args!("[{}] [EXEC] {}\n", chrono_now(), msg));
        }
    }
}

fn chrono_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs();
    format!("{:02}:{:02}:{:02}", (secs % 86400) / 3600, (secs % 3600) / 60, secs % 60)
}
