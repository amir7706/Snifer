use crate::config::{Config, MIN_SOL_RESERVE, MIN_GAP_PCT, MAX_GAP_PCT};
use crate::rpc_client::RpcClient;
use crate::types::*;
use crate::bitquery::PoolEvent;
use anyhow::Result;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

pub const PUMP_GRAD_PRICE: f64 = 85.0 / 206_900_000.0;

pub struct MigrationProcessor {
    rpc: RpcClient,
    cfg: Config,
    pump_price_cache: Mutex<HashMap<String, (f64, Instant)>>,
}

impl MigrationProcessor {
    pub fn new(cfg: Config) -> Self {
        let rpc = RpcClient::new(&cfg);
        Self { rpc, cfg, pump_price_cache: Mutex::new(HashMap::new()) }
    }

    fn log(&self, msg: &str) {
        crate::logger::log_msg("MIG", msg);
    }

    /// Process a pool event from Bitquery gRPC (dex_pools).
    pub async fn process_event(&self, event: &PoolEvent) -> Result<Option<TokenMigration>> {
        let mint = match &event.mint {
            Some(m) => m.clone(),
            None => return Ok(None),
        };

        // Get pump price from cache or RPC
        let pump_price = self.get_pump_price(&mint).await;

        // Calculate dex price from pool post-amounts with proper decimals
        let (dex_price, liq_sol, token_decimals) = match (event.base_post_amt, event.quote_post_amt,
                                          event.base_decimals, event.quote_decimals) {
            (Some(b), Some(q), Some(bd), Some(qd)) => {
                let b_amt = b as f64 / 10_f64.powi(bd as i32);
                let q_amt = q as f64 / 10_f64.powi(qd as i32);
                let price = if b_amt > 0.0 { q_amt / b_amt } else { 0.0 };
                let liq = q_amt; // quote side is SOL (Wrapped SOL)
                let td = bd.min(18) as u8; // token decimals (base currency)
                (price, liq, td)
            }
            _ => {
                self.log(&format!("NO_PRICE_DATA for {} (base_amt={:?} quote_amt={:?} bd={:?} qd={:?})",
                    crate::types::shorten_mint(&mint),
                    event.base_post_amt, event.quote_post_amt,
                    event.base_decimals, event.quote_decimals));
                (0.0, 0.0, 6u8)
            }
        };

        if pump_price <= 0.0 || dex_price <= 0.0 {
            if dex_price <= 0.0 {
                self.log(&format!("SKIP {}: dex_price=0 pump_price={:.8}", 
                    crate::types::shorten_mint(&mint), pump_price));
            }
            return Ok(None);
        }

        let gap_pct = ((dex_price - pump_price) / pump_price) * 100.0;

        // Quick negative check — skip heavily negative gaps to save RPC calls
        if gap_pct < -50.0 {
            return Ok(None);
        }

        if gap_pct.abs() < MIN_GAP_PCT && MIN_GAP_PCT > 0.0 {
            return Ok(None);
        }
        if gap_pct.abs() > MAX_GAP_PCT {
            return Ok(None);
        }

        self.log(&format!("GAP: {} {} gap={:+.2}% pump={:.8} dex={:.8} liq={:.1}",
            crate::types::shorten_mint(&mint), event.dex, gap_pct, pump_price, dex_price, liq_sol));

        let pump_accts = build_pump_swap_accounts(event, &mint, liq_sol, token_decimals);
        let ray_accts = build_raydium_accounts(event, liq_sol, token_decimals);

        Ok(Some(TokenMigration {
            idx: 0,
            trade_id: 0,
            trade_status: TradeStatus::Pending,
            mint: mint.clone(),
            mint_short: crate::types::shorten_mint(&mint),
            timestamp: crate::types::chrono_now(),
            dex: event.dex.clone(),
            liq_sol,
            pump_price,
            dex_price,
            gap_pct,
            pump_swap_accounts: pump_accts,
            raydium_accounts: ray_accts,
            meteora_accounts: None,
            pool_address: event.pool_address.clone(),
            token_decimals,
        }))
    }
}

const PUMPSWAP_ID: &str = "pAMMBay6oceH9fJKBRHGP5D4bD4sWpmSwMn52FMfXEA";
const RAYDIUM_ID: &str = "675kPX9MHTjS2zt1qfr1NYHuzeLXfQM9H24wFSUt1Mp8";

/// Build PumpSwap accounts from pool event instruction accounts.
/// PumpSwap pool creation has varying account layouts depending on the instruction.
/// We extract pool, vaults, and fee from known positions.
fn build_pump_swap_accounts(event: &crate::bitquery::PoolEvent, mint: &str, liq_sol: f64, token_decimals: u8) -> Option<PumpSwapAccounts> {
    if event.dex != DexDestination::PumpSwap { return None; }
    
    let a = &event.ix_accounts;
    if a.len() < 4 {
        return None;
    }

    // Try to find the pool address and vaults from the instruction accounts.
    // PumpSwap pool creation typically has: pool, user, base_mint, quote_mint, 
    // pool_base_vault, pool_quote_vault, ...
    // The exact layout varies, so we use the pool_address from the event
    // and the first few accounts as vaults.
    let pool = if !event.pool_address.is_empty() {
        event.pool_address.clone()
    } else {
        a[0].clone()
    };

    // For PumpSwap, accounts[0] and [1] are typically sol_vault and token_vault
    // But this depends on the instruction type. Use what we have.
    let (sol_vault, token_vault, fee_account) = if a.len() >= 4 {
        (a[0].clone(), a[1].clone(), a[3].clone())
    } else {
        return None;
    };

    Some(PumpSwapAccounts {
        sol_vault,
        token_vault,
        pool,
        fee_account,
        program_id: PUMPSWAP_ID.to_string(),
        mint: mint.to_string(),
        liq_sol,
        token_decimals,
    })
}

/// Build Raydium accounts from pool event instruction accounts.
/// Raydium initialize2 account layout (Bitquery may offset these):
fn build_raydium_accounts(event: &crate::bitquery::PoolEvent, liq_sol: f64, token_decimals: u8) -> Option<RaydiumAccounts> {
    if event.dex != DexDestination::RaydiumAmmV4 { return None; }
    
    let a = &event.ix_accounts;
    
    // Raydium initialize2 has ~20 accounts. The exact indices depend on
    // how Bitquery reports them. Try multiple known layouts.
    if a.len() >= 22 {
        // Layout variant 1: indices as previously used (Bitquery format)
        Some(RaydiumAccounts {
            program_id: RAYDIUM_ID.to_string(),
            amm: a[10].clone(),
            amm_authority: a[11].clone(),
            open_orders: a[12].clone(),
            target_orders: if a.len() > 13 { a[13].clone() } else { a[12].clone() },
            coin_vault: a[14].clone(),
            pc_vault: a[15].clone(),
            market_program: a[20].clone(),
            market: a[21].clone(),
            bids: if a.len() > 24 { a[24].clone() } else { String::new() },
            asks: if a.len() > 25 { a[25].clone() } else { String::new() },
            event_q: if a.len() > 23 { a[23].clone() } else { String::new() },
            liq_sol,
            token_decimals,
        })
    } else if a.len() >= 16 {
        // Layout variant 2: direct instruction accounts
        Some(RaydiumAccounts {
            program_id: RAYDIUM_ID.to_string(),
            amm: a[3].clone(),
            amm_authority: a[4].clone(),
            open_orders: a[5].clone(),
            target_orders: a[6].clone(),
            coin_vault: a[9].clone(),
            pc_vault: a[10].clone(),
            market_program: a[14].clone(),
            market: a[15].clone(),
            bids: String::new(),
            asks: String::new(),
            event_q: String::new(),
            liq_sol,
            token_decimals,
        })
    } else {
        None
    }
}

impl MigrationProcessor {
    async fn get_pump_price(&self, mint: &str) -> f64 {
        // Check cache first (30s TTL)
        if let Ok(cache) = self.pump_price_cache.lock() {
            if let Some((price, t)) = cache.get(mint) {
                if t.elapsed() < std::time::Duration::from_secs(30) {
                    return *price;
                }
            }
        }

        // Fetch from RPC
        let pump_prog = &self.cfg.pump_fun_program;
        let price = match derive_bonding_curve(mint, pump_prog) {
            Some(key) => {
                match self.rpc.get_account_info(&key).await {
                    Ok(data) => decode_bonding_curve(&data)
                        .map(|s| calculate_pump_price(&s))
                        .unwrap_or(PUMP_GRAD_PRICE),
                    Err(_) => PUMP_GRAD_PRICE,
                }
            }
            None => PUMP_GRAD_PRICE,
        };

        let price = if price > 0.0 && !price.is_nan() { price } else { PUMP_GRAD_PRICE };

        if let Ok(mut cache) = self.pump_price_cache.lock() {
            cache.insert(mint.to_string(), (price, Instant::now()));
            // Prune cache if too large
            if cache.len() > 500 {
                let old: Vec<String> = cache.iter()
                    .filter(|(_, (_, t))| t.elapsed() > std::time::Duration::from_secs(120))
                    .map(|(k, _)| k.clone())
                    .collect();
                for k in old { cache.remove(&k); }
            }
        }
        price
    }
}

pub struct BondingCurveState {
    pub mint: [u8; 32],
    pub virtual_token_reserves: u64,
    pub virtual_sol_reserves: u64,
    pub real_token_reserves: u64,
    pub real_sol_reserves: u64,
    pub token_total_supply: u64,
    pub complete: bool,
}

pub fn decode_bonding_curve(data: &[u8]) -> Option<BondingCurveState> {
    if data.len() < 113 || data.len() > 120 { return None; }
    if &data[0..8] != compute_bc_discriminator().as_slice() { return None; }
    let mut mint = [0u8; 32];
    mint.copy_from_slice(&data[8..40]);
    Some(BondingCurveState {
        mint,
        virtual_token_reserves: u64::from_le_bytes(data[72..80].try_into().ok()?),
        virtual_sol_reserves: u64::from_le_bytes(data[80..88].try_into().ok()?),
        real_token_reserves: u64::from_le_bytes(data[88..96].try_into().ok()?),
        real_sol_reserves: u64::from_le_bytes(data[96..104].try_into().ok()?),
        token_total_supply: u64::from_le_bytes(data[104..112].try_into().ok()?),
        complete: data[112] != 0,
    })
}

fn compute_bc_discriminator() -> [u8; 8] {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(b"account:BondingCurve");
    let r = h.finalize();
    let mut out = [0u8; 8];
    for i in 0..8 { out[i] = r[i]; }
    out
}

pub fn calculate_pump_price(state: &BondingCurveState) -> f64 {
    let total_sol = (state.virtual_sol_reserves as f64) + (state.real_sol_reserves as f64);
    let total_tok = (state.virtual_token_reserves as f64) + (state.real_token_reserves as f64);
    if total_tok == 0.0 || total_sol == 0.0 { return 0.0; }
    let tu = 10u64.pow(6) as f64;
    let su = 1_000_000_000.0;
    (total_sol / su) / (total_tok / tu)
}

fn derive_bonding_curve(mint: &str, pump_program: &str) -> Option<String> {
    let mb = bs58::decode(mint).into_vec().ok()?;
    if mb.len() != 32 { return None; }
    let mut ma = [0u8; 32];
    ma.copy_from_slice(&mb);
    let mpk = solana_program::pubkey::Pubkey::new_from_array(ma);
    let pb = bs58::decode(pump_program).into_vec().ok()?;
    if pb.len() != 32 { return None; }
    let mut pa = [0u8; 32];
    pa.copy_from_slice(&pb);
    let ppk = solana_program::pubkey::Pubkey::new_from_array(pa);
    let (pda, _) = solana_program::pubkey::Pubkey::find_program_address(
        &[b"bonding-curve", mpk.as_ref()], &ppk,
    );
    Some(pda.to_string())
}
