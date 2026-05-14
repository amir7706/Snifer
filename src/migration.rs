use crate::config::{Config, MIN_GAP_PCT, MAX_GAP_PCT, MIN_SOL_RESERVE};
use crate::rpc_client::RpcClient;
use crate::types::*;
use crate::dex;
use crate::types::TradeStatus;
use anyhow::Result;
use std::fs::OpenOptions;
use std::io::Write;

/// Fallback graduation price if bonding curve fetch fails
pub const PUMP_GRAD_PRICE: f64 = 85.0 / 206_900_000.0;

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

pub struct MigrationProcessor {
    rpc: RpcClient,
    cfg: Config,
}

impl MigrationProcessor {
    pub fn new(cfg: Config) -> Self {
        let rpc = RpcClient::new(&cfg);
        Self { rpc, cfg }
    }

    fn log_msg(&self, msg: &str) {
        if let Ok(mut f) = OpenOptions::new()
            .create(true).append(true).open("pump_scanner.log")
        {
            let _ = writeln!(f, "[{}] {}", chrono_now_static(), msg);
        }
    }

    pub async fn process_log(
        &self,
        logs: &[String],
        signature: &str,
    ) -> Result<Option<TokenMigration>> {
        let joined = logs.join(" ");
        let dex = dex::detect_dex(&joined);
        let dex = match dex {
            Some(d) => d,
            None => return Ok(None),
        };

        // Fetch transaction and bonding curve in parallel
        let tx_future = self.rpc.get_transaction_with_retry(signature, 5);
        let mint = extract_mint_from_logs(&logs).unwrap_or_default();
        let bc_future = async {
            let bc_key = derive_bonding_curve(&mint, &self.cfg.pump_fun_program)?;
            self.rpc.get_account_info(&bc_key).await.ok()
                .and_then(|data| decode_bonding_curve(&data))
                .map(|s| calculate_pump_price(&s))
        };

        let (tx_result, pump_price) = tokio::join!(tx_future, bc_future);
        let tx = tx_result?;
        let pump_price = pump_price.unwrap_or(PUMP_GRAD_PRICE);

        if pump_price <= 0.0 || pump_price.is_nan() {
            self.log_msg("WARNING: pump price invalid, using fallback constant");
        }
        let pump_price = if pump_price > 0.0 && !pump_price.is_nan() { pump_price } else { PUMP_GRAD_PRICE };

        // Use DEX-specific vault extraction first (precise), fall back to greedy sum
        let vault_balances = self.fetch_vault_balances_fallback(&tx, &dex).await
            .or_else(|| extract_vault_balances(&tx));

        let (sol_reserve, token_reserve) = match vault_balances {
            Some(b) => b,
            None => {
                self.log_msg(&format!("REJECTED: no vault balances (sig={})", &signature[..12]));
                return Ok(None);
            }
        };

        if sol_reserve < MIN_SOL_RESERVE {
            self.log_msg(&format!("REJECTED: {} SOL < MIN {}", sol_reserve, MIN_SOL_RESERVE));
            return Ok(None);
        }

        let dex_price = sol_reserve / token_reserve;
        let mint_addr = match find_mint_address(&tx) {
            Some(m) => m,
            None => {
                self.log_msg("REJECTED: no mint in tx");
                return Ok(None);
            }
        };

        let gap_pct = if pump_price > 0.0 {
            ((dex_price - pump_price) / pump_price) * 100.0
        } else {
            0.0
        };

        if gap_pct.abs() < MIN_GAP_PCT && MIN_GAP_PCT > 0.0 {
            self.log_msg(&format!("REJECTED: gap {}% < MIN {}%", gap_pct, MIN_GAP_PCT));
            return Ok(None);
        }

        if gap_pct.abs() > MAX_GAP_PCT {
            self.log_msg(&format!("REJECTED: gap {}% > MAX {}%", gap_pct, MAX_GAP_PCT));
            return Ok(None);
        }

        self.log_msg(&format!("GAP: {} {} | liq={:.1} | pump={:.8} dex={:.8} gap={:+.2}%",
            &mint_addr[..12], dex, sol_reserve, pump_price, dex_price, gap_pct));

        let pump_swap_accounts = if dex == DexDestination::PumpSwap {
            extract_pumpswap_accounts(&tx, &self.cfg)
        } else {
            None
        };

        let raydium_accounts = if dex == DexDestination::RaydiumAmmV4 {
            extract_raydium_accounts(&tx, &self.cfg)
        } else {
            None
        };

        Ok(Some(TokenMigration {
            idx: 0,
            trade_id: 0,
            trade_status: TradeStatus::Pending,
            mint: mint_addr.clone(),
            mint_short: shorten_mint(&mint_addr),
            timestamp: chrono_now(),
            dex,
            liq_sol: sol_reserve,
            pump_price,
            dex_price,
            gap_pct,
            pump_swap_accounts,
            raydium_accounts,
        }))
    }

    async fn fetch_vault_balances_fallback(&self, tx: &TxResult, dex: &DexDestination) -> Option<(f64, f64)> {
        let inner = tx.meta.inner_instructions.as_ref()?;
        let addr_map = Self::build_address_map(tx);

        let (target_program, sol_idx, token_idx) = match dex {
            DexDestination::PumpSwap => (&self.cfg.pumpswap_amm[..], 2usize, 3usize),
            DexDestination::RaydiumAmmV4 => (&self.cfg.raydium_amm_v4[..], 10usize, 11usize),
            _ => return None,
        };

        for group in inner {
            let list = group.get("instructions").and_then(|i| i.as_array())?;
            for inst in list {
                let pid = match inst.get("programId").and_then(|v| v.as_str())
                    .or_else(|| inst.get("program_id").and_then(|v| v.as_str())) {
                    Some(p) => p,
                    None => continue,
                };
                if !pid.contains(target_program) { continue; }

                let accounts_val = match inst.get("accounts").and_then(|v| v.as_array()) {
                    Some(a) => a,
                    None => continue,
                };

                let accounts: Vec<String> = accounts_val.iter()
                    .filter_map(|v| Self::resolve_account(v, &addr_map))
                    .collect();

                if sol_idx >= accounts.len() || token_idx >= accounts.len() { continue; }

                let accts = self.rpc.get_multiple_accounts(
                    &[accounts[sol_idx].clone(), accounts[token_idx].clone()]
                ).await.ok()?;
                if accts.len() < 2 { continue; }

                let sol_lamports = accts[0].lamports.unwrap_or(0) as f64;
                if sol_lamports == 0.0 { continue; }
                let sol = sol_lamports / 1_000_000_000.0;

                let token = if let Some(b64) = accts[1].data.first().and_then(|v| v.as_str()) {
                    use base64::Engine;
                    if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64) {
                        if raw.len() >= 72 {
                            let amt = u64::from_le_bytes(raw[64..72].try_into().unwrap_or([0; 8]));
                            (amt as f64) / 1_000_000.0
                        } else { 0.0 }
                    } else { 0.0 }
                } else { 0.0 };

                if sol > 0.0 && token > 0.0 {
                    self.log_msg(&format!("VAULT_FALLBACK SUCCESS: {:.1} SOL / {:.0} tok", sol, token));
                    return Some((sol, token));
                }
            }
        }
        None
    }

    fn build_address_map(tx: &TxResult) -> Vec<String> {
        let mut map: Vec<String> = tx.transaction.message.account_keys
            .iter().map(|k| k.pubkey.clone()).collect();
        if let Some(ref loaded) = tx.meta.loaded_addresses {
            map.extend(loaded.writable.iter().cloned());
            map.extend(loaded.readonly.iter().cloned());
        }
        map
    }

    fn resolve_account(val: &serde_json::Value, addr_map: &[String]) -> Option<String> {
        val.as_str()
            .map(|s| s.to_string())
            .or_else(|| {
                val.as_u64().and_then(|idx| {
                    addr_map.get(idx as usize).cloned()
                })
            })
    }
}

fn extract_pumpswap_accounts(tx: &TxResult, cfg: &Config) -> Option<PumpSwapAccounts> {
    let inner = tx.meta.inner_instructions.as_ref()?;
    let addr_map = MigrationProcessor::build_address_map(tx);
    let target = &cfg.pumpswap_amm;

    for group in inner {
        let list = group.get("instructions").and_then(|i| i.as_array())?;
        for inst in list {
            let pid = inst.get("programId").and_then(|v| v.as_str())
                .or_else(|| inst.get("program_id").and_then(|v| v.as_str()))?;
            if !pid.contains(target) { continue; }

            let accounts_val = inst.get("accounts").and_then(|v| v.as_array())?;
            let accounts: Vec<String> = accounts_val.iter()
                .filter_map(|v| MigrationProcessor::resolve_account(v, &addr_map))
                .collect();

            if accounts.len() < 6 { continue; }

            return Some(PumpSwapAccounts {
                sol_vault: accounts[0].clone(),
                token_vault: accounts[1].clone(),
                pool: accounts[2].clone(),
                fee_account: accounts[3].clone(),
                program_id: pid.to_string(),
            });
        }
    }
    None
}

fn extract_raydium_accounts(tx: &TxResult, cfg: &Config) -> Option<RaydiumAccounts> {
    let inner = tx.meta.inner_instructions.as_ref()?;
    let addr_map = MigrationProcessor::build_address_map(tx);
    let target = &cfg.raydium_amm_v4;

    for group in inner {
        let list = group.get("instructions").and_then(|i| i.as_array())?;
        for inst in list {
            let pid = inst.get("programId").and_then(|v| v.as_str())
                .or_else(|| inst.get("program_id").and_then(|v| v.as_str()))?;
            if !pid.contains(target.as_str()) { continue; }

            let accounts_val = inst.get("accounts").and_then(|v| v.as_array())?;
            let accounts: Vec<String> = accounts_val.iter()
                .filter_map(|v| MigrationProcessor::resolve_account(v, &addr_map))
                .collect();

            if accounts.len() < 22 { continue; }

            return Some(RaydiumAccounts {
                program_id: pid.to_string(),
                amm: accounts.get(10)?.clone(),
                amm_authority: accounts.get(11)?.clone(),
                open_orders: accounts.get(12)?.clone(),
                lp_mint: accounts.get(13)?.clone(),
                coin_vault: accounts.get(14)?.clone(),
                pc_vault: accounts.get(15)?.clone(),
                market_program: accounts.get(20)?.clone(),
                market: accounts.get(21)?.clone(),
                req_q: accounts.get(22)?.clone(),
                event_q: accounts.get(23)?.clone(),
                bids: accounts.get(24)?.clone(),
                asks: accounts.get(25)?.clone(),
            });
        }
    }
    None
}

fn extract_mint_from_logs(logs: &[String]) -> Option<String> {
    for bal in logs {
        if let Some(part) = bal.split_whitespace().find(|w| w.len() > 40) {
            let clean = part.trim_end_matches(&[',', '.', ')', ']', '}'][..]);
            if clean.len() >= 32 && clean.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Some(clean.to_string());
            }
        }
    }
    None
}

fn extract_vault_balances(tx: &TxResult) -> Option<(f64, f64)> {
    let wsol = "So11111111111111111111111111111111111111112";
    let mut sol = 0.0f64;
    let mut tok = 0.0f64;
    for bal in &tx.meta.post_token_balances {
        let amt = bal.ui_token_amount.ui_amount.unwrap_or(0.0);
        if bal.mint == wsol { sol += amt; }
        else if bal.mint.len() > 30 { tok += amt; }
    }
    if sol > 0.0 && tok > 0.0 { Some((sol, tok)) } else { None }
}

fn find_mint_address(tx: &TxResult) -> Option<String> {
    let wsol = "So11111111111111111111111111111111111111112";
    for bal in &tx.meta.post_token_balances {
        if bal.mint != wsol && bal.mint.len() > 30 { return Some(bal.mint.clone()); }
    }
    None
}

fn chrono_now_static() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs();
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}
