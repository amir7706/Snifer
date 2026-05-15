mod config;
mod types;
mod rpc_client;
mod migration;
mod executor;
mod jito;
mod swap;
mod bitquery;
mod logger;
mod watchlist;
mod state;
mod storage;
mod web;
use crate::config::{PAPER_TRADE, TRADE_AMOUNT_SOL, TRADE_MIN_GAP, TRADE_MAX_GAP, TRADE_MIN_LIQ, SAFETY_CHECK_ENABLED, TRADE_HISTORY_FILE};
use crate::migration::MigrationProcessor;
use crate::executor::{Executor, TradeLogger};
use crate::bitquery::BitqueryClient;
use crate::watchlist::Watchlist;
use crate::state::{ConfigData, SharedState, WatchedTokenData, TradeRecordData};
use crate::storage::TradeStore;
use solana_sdk::signature::Signer;
use std::collections::VecDeque;
use std::sync::Arc;
use anyhow::Result;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

fn log_msg(msg: &str) {
    logger::log_msg("MAIN", msg);
}

const MAX_SEEN_SIGS: usize = 5000;

#[tokio::main]
async fn main() -> Result<()> {
    println!("Pump Scanner v0.5 starting...");
    logger::init_log("pump_scanner.log");
    log_msg("=== START v0.5 ===");

    let cfg = config::Config::from_env()?;

    // ── Shared State ──
    let executor = Executor::new(cfg.private_key.as_deref(), cfg.jito_urls.clone(), cfg.rpc_urls.clone());
    let config_data = ConfigData {
        min_liq: TRADE_MIN_LIQ,
        min_gap: TRADE_MIN_GAP,
        max_gap: TRADE_MAX_GAP,
        trade_amount: TRADE_AMOUNT_SOL,
        paper_trade: PAPER_TRADE,
        safety_check: SAFETY_CHECK_ENABLED,
        dexes: vec!["PumpSwap".into(), "Raydium".into()],
        wallet: match &executor.wallet {
            Some(kp) => { let pk = kp.pubkey().to_string(); if pk.len()>11 { format!("{}..{}", &pk[..4], &pk[pk.len()-3..]) } else { pk } }
            None => "No Wallet".into(),
        },
    };
    let state = Arc::new(SharedState::new(config_data));

    // ── Task 1: Bitquery gRPC Bot ──
    let (event_tx, mut event_rx) = mpsc::channel::<crate::bitquery::PoolEvent>(512);
    let bq = BitqueryClient::new(&cfg);
    bq.set_sender(event_tx);
    let bq = Arc::new(bq);
    let bq_task = bq.clone();
    tokio::spawn(async move {
        log_msg("Bitquery gRPC: starting...");
        if let Err(e) = bq_task.run().await {
            log_msg(&format!("Bitquery FATAL: {}", e));
        }
    });

    // ── Background: blockhash refresh with URL rotation ──
    let rpc_urls = cfg.rpc_urls.clone();
    tokio::spawn(async move {
        let mut current_idx = 0;
        let mut bh_rpc = solana_client::nonblocking::rpc_client::RpcClient::new_with_commitment(
            rpc_urls[current_idx].clone(), solana_sdk::commitment_config::CommitmentConfig::processed(),
        );
        loop {
            match bh_rpc.get_latest_blockhash().await {
                Ok(bh) => {
                    crate::swap::set_shared_blockhash(bh);
                }
                Err(e) => {
                    log_msg(&format!("Blockhash refresh failed on {}: {}", rpc_urls[current_idx], e));
                    current_idx = (current_idx + 1) % rpc_urls.len();
                    log_msg(&format!("Rotating blockhash RPC to: {}", rpc_urls[current_idx]));
                    bh_rpc = solana_client::nonblocking::rpc_client::RpcClient::new_with_commitment(
                        rpc_urls[current_idx].clone(), solana_sdk::commitment_config::CommitmentConfig::processed(),
                    );
                }
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    });

    // ── Core Components ──
    let processor = MigrationProcessor::new(config::Config::from_env()?);
    let mut trade_logger = TradeLogger::new(TRADE_HISTORY_FILE).await?;
    let trade_store = TradeStore::new("trades.jsonl");
    let mut watchlist = Watchlist::new(600);
    let mut seen_sigs: VecDeque<String> = VecDeque::new();
    let mut seen_set: std::collections::HashSet<String> = std::collections::HashSet::new();
    let startup = Instant::now();

    // ── Task 2: Web Dashboard ──
    let web_state = state.clone();
    tokio::spawn(async move {
        web::serve(web_state, 8080).await;
    });

    log_msg(&format!("Bot ready. Trade amount: {} SOL | Paper: {} | Safety: {}", 
        TRADE_AMOUNT_SOL, PAPER_TRADE, SAFETY_CHECK_ENABLED));

    // ── Main Bot Loop (event-driven) ──
    let mut state_update_interval = tokio::time::interval(Duration::from_secs(1));
    
    loop {
        tokio::select! {
            // Process incoming events
            Some(event) = event_rx.recv() => {
                // Dedup with bounded set
                if !seen_set.insert(event.signature.clone()) { continue; }
                seen_sigs.push_back(event.signature.clone());
                while seen_sigs.len() > MAX_SEEN_SIGS {
                    if let Some(old) = seen_sigs.pop_front() {
                        seen_set.remove(&old);
                    }
                }

                if let Ok(mut s) = state.inner.write() { s.events_count += 1; }

                let is_scanning = state.inner.read().map(|s| s.scan_enabled).unwrap_or(false);
                if !is_scanning { continue; }

                match processor.process_event(&event).await {
                    Ok(Some(m)) => {
                        watchlist.add_or_update(
                            &m.mint, &m.mint_short, m.dex.clone(), &event.pool_address,
                            m.pump_price, m.dex_price, m.liq_sol, m.token_decimals,
                            m.pump_swap_accounts.clone(), m.raydium_accounts.clone(),
                        );
                    }
                    _ => {}
                }
            }

            // Periodic state updates + trade processing
            _ = state_update_interval.tick() => {
                if let Ok(mut state_write) = state.inner.write() {
                    state_write.uptime_secs = startup.elapsed().as_secs();
                    state_write.bitquery_connected = true;
                }

                // Check for manual trade request
                let pending = state.inner.read().ok().and_then(|s| s.pending_trade_mint.clone());
                if let Some(ref mint_to_trade) = pending {
                    let found = watchlist.active_tokens().into_iter().find(|t| t.mint == *mint_to_trade);
                    if let Some(t) = found {
                        // Build TokenMigration WITH swap accounts from watchlist
                        let token_migration = crate::types::TokenMigration {
                            idx: 0, trade_id: 0, trade_status: crate::types::TradeStatus::Pending,
                            mint: t.mint.clone(), mint_short: t.mint_short.clone(),
                            timestamp: crate::types::chrono_now(),
                            dex: t.dex.clone(),
                            liq_sol: t.liq_sol,
                            pump_price: t.pump_price,
                            dex_price: t.current_dex_price,
                            gap_pct: t.arb_gap_pct(),
                            pump_swap_accounts: t.pump_swap_accounts.clone(),
                            raydium_accounts: t.raydium_accounts.clone(),
                            meteora_accounts: None,
                            pool_address: t.pool.clone(),
                            token_decimals: t.token_decimals,
                        };

                        log_msg(&format!("MANUAL TRADE: {} {} gap={:+.2}% liq={:.1}",
                            t.mint_short, t.dex, t.arb_gap_pct(), t.liq_sol));

                        let trade = executor.execute_atomic_arb(
                            &token_migration, &mut trade_logger, Some(state.clone())
                        ).await;

                        match trade {
                            Ok(record) => {
                                let profit = record.gap_pct / 100.0 * TRADE_AMOUNT_SOL;
                                let trade_data = TradeRecordData {
                                    id: record.id, timestamp: record.timestamp.clone(),
                                    mint: t.mint_short.clone(), dex: t.dex.to_string(),
                                    gap_pct: record.gap_pct, profit_sol: profit.max(0.0),
                                    status: record.status.to_string(),
                                    error_reason: record.error_reason.clone(),
                                };
                                trade_store.append(&trade_data);

                                let result_status = record.status.to_string();
                                let result_error = if record.status == crate::types::TradeStatus::Success {
                                    String::new()
                                } else {
                                    record.error_reason.clone()
                                };

                                if let Ok(mut s) = state.inner.write() {
                                    if record.status == crate::types::TradeStatus::Success {
                                        s.total_profit_est += profit;
                                        s.trades_count += 1;
                                    }
                                    s.recent_trades.insert(0, trade_data);
                                    if s.recent_trades.len() > 20 { s.recent_trades.pop(); }
                                    s.last_trade_result = Some(crate::state::TradeResultData {
                                        token: t.mint_short.clone(),
                                        dex: t.dex.to_string(),
                                        gap_pct: record.gap_pct,
                                        profit_sol: profit.max(0.0),
                                        status: result_status.clone(),
                                        error_reason: result_error,
                                        time: crate::types::chrono_now(),
                                    });
                                    s.pending_trade_mint = None;
                                    s.trade_phase = "idle".into();
                                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
                                    s.cooldown_until = now + 30;
                                }
                                log_msg(&format!("#{} RESULT: {} | status={}", record.id, t.mint_short, result_status));
                            }
                            Err(e) => {
                                if let Ok(mut s) = state.inner.write() {
                                    s.last_trade_result = Some(crate::state::TradeResultData {
                                        token: t.mint_short.clone(),
                                        dex: t.dex.to_string(),
                                        gap_pct: t.arb_gap_pct(), profit_sol: 0.0,
                                        status: "Error".into(),
                                        error_reason: format!("{}", e),
                                        time: crate::types::chrono_now(),
                                    });
                                    s.pending_trade_mint = None;
                                    s.trade_phase = "idle".into();
                                }
                                log_msg(&format!("TRADE ERROR: {} {}", t.mint_short, e));
                            }
                        }
                    } else {
                        if let Ok(mut s) = state.inner.write() {
                            s.pending_trade_mint = None;
                            s.trade_phase = "idle".into();
                            s.last_trade_result = Some(crate::state::TradeResultData {
                                token: mint_to_trade.clone(), dex: "?".into(),
                                gap_pct: 0.0, profit_sol: 0.0,
                                status: "Error".into(),
                                error_reason: "token not in watchlist (expired?)".into(),
                                time: crate::types::chrono_now(),
                            });
                        }
                    }
                }

                // Update watchlist snapshot
                let _expired = watchlist.purge_expired();
                let active = watchlist.active_tokens();
                let max_show: usize = 20;
                let active: Vec<_> = active.into_iter().take(max_show).collect();

                if let Ok(mut s) = state.inner.write() {
                    s.watchlist = active.iter().map(|t| WatchedTokenData {
                        mint: t.mint.clone(),
                        mint_short: t.mint_short.clone(),
                        dex: t.dex.to_string(),
                        pump_price: t.pump_price,
                        init_dex_price: t.init_dex_price,
                        current_dex_price: t.current_dex_price,
                        arb_pct: t.arb_gap_pct(),
                        price_change_pct: t.price_change_pct(),
                        age_secs: t.age_secs(),
                        status: if t.arb_gap_pct() > 0.5 { "⚡PROFITABLE".into() }
                                else if t.arb_gap_pct() > -50.0 { "◇ Watching".into() }
                                else { "✕ Skip".into() },
                    }).collect();
                    s.watchlist_count = s.watchlist.len();
                }
            }
        }
    }
}
