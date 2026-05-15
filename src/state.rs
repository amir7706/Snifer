use serde::{Deserialize, Serialize};
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchedTokenData {
    pub mint: String,
    pub mint_short: String,
    pub dex: String,
    pub pump_price: f64,
    pub init_dex_price: f64,
    pub current_dex_price: f64,
    pub arb_pct: f64,
    pub price_change_pct: f64,
    pub age_secs: u64,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TradeRecordData {
    pub id: u64,
    pub timestamp: String,
    pub mint: String,
    pub dex: String,
    pub gap_pct: f64,
    pub profit_sol: f64,
    pub status: String,
    pub error_reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TradeResultData {
    pub token: String,
    pub dex: String,
    pub gap_pct: f64,
    pub profit_sol: f64,
    pub status: String,
    pub error_reason: String,
    pub time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigData {
    pub min_liq: f64,
    pub min_gap: f64,
    pub max_gap: f64,
    pub trade_amount: f64,
    pub paper_trade: bool,
    pub safety_check: bool,
    pub dexes: Vec<String>,
    pub wallet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotState {
    pub events_count: u64,
    pub trades_count: u64,
    pub watchlist_count: usize,
    pub total_profit_est: f64,
    pub uptime_secs: u64,
    pub bitquery_connected: bool,
    pub scan_enabled: bool,
    pub pending_trade_mint: Option<String>,
    pub cooldown_until: u64,
    pub last_trade_result: Option<TradeResultData>,
    pub watchlist: Vec<WatchedTokenData>,
    pub recent_trades: Vec<TradeRecordData>,
    pub config: ConfigData,
    pub last_price_updates: Vec<PriceUpdate>,
    pub trade_phase: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PriceUpdate {
    pub mint: String,
    pub price: f64,
    pub time: String,
}

impl BotState {
    pub fn new(config: ConfigData) -> Self {
        Self {
            events_count: 0,
            trades_count: 0,
            watchlist_count: 0,
            total_profit_est: 0.0,
            uptime_secs: 0,
            bitquery_connected: false,
            scan_enabled: false,
            pending_trade_mint: None,
            cooldown_until: 0,
            last_trade_result: None,
            watchlist: Vec::new(),
            recent_trades: Vec::new(),
            config,
            last_price_updates: Vec::new(),
            trade_phase: "idle".into(),
        }
    }
}

pub struct SharedState {
    pub inner: std::sync::RwLock<BotState>,
    pub started: Instant,
}

impl SharedState {
    pub fn new(config: ConfigData) -> Self {
        Self {
            inner: std::sync::RwLock::new(BotState::new(config)),
            started: Instant::now(),
        }
    }
}
