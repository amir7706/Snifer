use crate::types::{DexDestination, PumpSwapAccounts, RaydiumAccounts};
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct WatchedToken {
    pub mint: String,
    pub mint_short: String,
    pub dex: DexDestination,
    pub pool: String,
    pub pump_price: f64,
    pub init_dex_price: f64,
    pub current_dex_price: f64,
    pub listed_at: Instant,
    pub seen_count: u32,
    pub liq_sol: f64,
    pub token_decimals: u8,
    pub pump_swap_accounts: Option<PumpSwapAccounts>,
    pub raydium_accounts: Option<RaydiumAccounts>,
}

impl WatchedToken {
    /// Arbitrage gap between pump price and initial DEX price
    pub fn arb_gap_pct(&self) -> f64 {
        if self.pump_price > 0.0 {
            ((self.init_dex_price - self.pump_price) / self.pump_price) * 100.0
        } else {
            0.0
        }
    }

    /// Price change since migration (current vs initial)
    pub fn price_change_pct(&self) -> f64 {
        if self.init_dex_price > 0.0 {
            ((self.current_dex_price - self.init_dex_price) / self.init_dex_price) * 100.0
        } else {
            0.0
        }
    }

    pub fn age_secs(&self) -> u64 {
        self.listed_at.elapsed().as_secs()
    }

    pub fn is_expired(&self, ttl: Duration) -> bool {
        self.listed_at.elapsed() > ttl
    }
}

pub struct Watchlist {
    ttl: Duration,
    tokens: HashMap<String, WatchedToken>,
}

impl Watchlist {
    pub fn new(ttl_secs: u64) -> Self {
        Self {
            ttl: Duration::from_secs(ttl_secs),
            tokens: HashMap::new(),
        }
    }

    pub fn add_or_update(&mut self, mint: &str, mint_short: &str, dex: DexDestination,
                          pool: &str, pump_price: f64, dex_price: f64, liq_sol: f64,
                          token_decimals: u8,
                          pump_swap_accounts: Option<PumpSwapAccounts>,
                          raydium_accounts: Option<RaydiumAccounts>) {
        if let Some(existing) = self.tokens.get_mut(mint) {
            // Update current price, keep initial
            existing.current_dex_price = dex_price;
            existing.seen_count += 1;
            // Update accounts if we have better data
            if pump_swap_accounts.is_some() { existing.pump_swap_accounts = pump_swap_accounts; }
            if raydium_accounts.is_some() { existing.raydium_accounts = raydium_accounts; }
            if liq_sol > existing.liq_sol { existing.liq_sol = liq_sol; }
        } else {
            let token = WatchedToken {
                mint: mint.to_string(),
                mint_short: mint_short.to_string(),
                dex,
                pool: pool.to_string(),
                pump_price,
                init_dex_price: dex_price,
                current_dex_price: dex_price,
                listed_at: Instant::now(),
                seen_count: 1,
                liq_sol,
                token_decimals,
                pump_swap_accounts,
                raydium_accounts,
            };
            self.tokens.insert(mint.to_string(), token);
        }
    }

    pub fn purge_expired(&mut self) -> Vec<String> {
        let expired: Vec<String> = self.tokens.iter()
            .filter(|(_, t)| t.is_expired(self.ttl))
            .map(|(k, _)| k.clone())
            .collect();
        for k in &expired {
            self.tokens.remove(k);
        }
        expired
    }

    pub fn active_tokens(&self) -> Vec<WatchedToken> {
        let mut v: Vec<&WatchedToken> = self.tokens.values().filter(|t| !t.is_expired(self.ttl)).collect();
        v.sort_by(|a, b| a.listed_at.cmp(&b.listed_at));
        v.into_iter().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.tokens.len()
    }
}
