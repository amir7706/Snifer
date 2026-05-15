use crate::config::{
    TRADE_AMOUNT_SOL, COMPUTE_UNITS, COMPUTE_UNIT_PRICE,
    BUY_SLIPPAGE, SELL_SLIPPAGE, EXECUTION_BUFFER, DEX_FEE_RATE,
    JITO_TIP_RATIO, JITO_TIP_MIN, JITO_TIP_MAX,
    MIN_PROFIT_SOL, SOLANA_BASE_FEE, ATA_RENT_SOL, BALANCE_BUFFER_SOL,
    JITO_TIP_ACCOUNTS,
};
use crate::types::{DexDestination, PumpSwapAccounts, RaydiumAccounts, MeteoraAccounts};
use anyhow::Result;
use solana_sdk::{
    commitment_config::CommitmentConfig,
    compute_budget::ComputeBudgetInstruction,
    hash::Hash,
    instruction::{AccountMeta, Instruction},
    message::{Message, VersionedMessage},
    pubkey::Pubkey,
    signature::{Keypair, Signer},
    transaction::VersionedTransaction,
};
use std::sync::Mutex;

// Shared blockhash cache refreshed by background worker every 200ms
use std::sync::LazyLock;
static SHARED_BLOCKHASH: LazyLock<Mutex<Option<Hash>>> = LazyLock::new(|| Mutex::new(None));

pub fn set_shared_blockhash(hash: Hash) {
    if let Ok(mut guard) = SHARED_BLOCKHASH.lock() {
        *guard = Some(hash);
    }
}

pub fn get_shared_blockhash() -> Option<Hash> {
    SHARED_BLOCKHASH.lock().ok().and_then(|g| *g)
}

/// Compute Anchor-style discriminator: sha256("global:<name>")[..8]
fn anchor_discriminator(name: &str) -> [u8; 8] {
    use sha2::{Sha256, Digest};
    let mut hasher = Sha256::new();
    hasher.update(format!("global:{}", name).as_bytes());
    let result = hasher.finalize();
    let mut disc = [0u8; 8];
    disc.copy_from_slice(&result[..8]);
    disc
}

/// Build an atomic arbitrage VersionedTransaction containing buy + sell instructions.
pub async fn build_atomic_arb(
    mint: &str,
    dex: &DexDestination,
    wallet: &Keypair,
    _rpc_url: &str,
    dex_price: f64,
    pump_swap_accounts: &Option<PumpSwapAccounts>,
    raydium_accounts: &Option<RaydiumAccounts>,
    meteora_accounts: &Option<MeteoraAccounts>,
    tip_sol: f64,
    token_decimals: u8,
    blockhash: Hash,
) -> Result<VersionedTransaction> {
    let wallet_pk = wallet.pubkey();
    let mint_pk: Pubkey = mint.parse()?;

    // Compute ATAs (deterministic, no RPC needed)
    let token_ata = spl_associated_token_account::get_associated_token_address(&wallet_pk, &mint_pk);
    let wsol: Pubkey = "So11111111111111111111111111111111111111112".parse()?;
    let _wsol_ata = spl_associated_token_account::get_associated_token_address(&wallet_pk, &wsol);

    let buy_ix = build_buy_instruction(mint, dex, wallet, &token_ata, dex_price, pump_swap_accounts, raydium_accounts, meteora_accounts, token_decimals)?;
    let sell_ix = build_sell_instruction(mint, dex, wallet, &token_ata, dex_price, pump_swap_accounts, raydium_accounts, meteora_accounts, token_decimals)?;

    // Inline idempotent ATA creation — zero latency, created atomically with the trade
    let create_token_ix = spl_associated_token_account::instruction::create_associated_token_account_idempotent(
        &wallet_pk, &wallet_pk, &mint_pk, &spl_token::id(),
    );
    let create_wsol_ix = spl_associated_token_account::instruction::create_associated_token_account_idempotent(
        &wallet_pk, &wallet_pk, &wsol, &spl_token::id(),
    );

    let mut instructions = Vec::new();
    instructions.push(ComputeBudgetInstruction::set_compute_unit_price(COMPUTE_UNIT_PRICE));
    instructions.push(ComputeBudgetInstruction::set_compute_unit_limit(COMPUTE_UNITS));
    instructions.push(create_wsol_ix);    // 1. Ensure WSOL pocket exists
    instructions.push(create_token_ix);   // 2. Ensure Token pocket exists
    instructions.push(buy_ix);            // 3. Buy (SOL → Token)
    instructions.push(sell_ix);           // 4. Sell (Token → SOL)

    // 5. Jito tip (LAST instruction — write-locked, only paid if tx succeeds)
    use std::sync::atomic::{AtomicU64, Ordering};
    static TIP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let idx = TIP_COUNTER.fetch_add(1, Ordering::Relaxed) as usize % JITO_TIP_ACCOUNTS.len();
    let tip_pk: Pubkey = JITO_TIP_ACCOUNTS[idx].parse()?;
    let tip_lamports = (tip_sol * 1_000_000_000.0) as u64;
    let tip_lamports = tip_lamports.max(500_000); // minimum 0.0005 SOL tip
    let tip_ix = solana_sdk::system_instruction::transfer(
        &wallet_pk, &tip_pk, tip_lamports,
    );
    instructions.push(tip_ix);
    
    if instructions.is_empty() {
        return Err(anyhow::anyhow!("No instructions generated for arb tx"));
    }

    let mut msg = Message::new(&instructions, Some(&wallet_pk));
    msg.recent_blockhash = blockhash;
    let vtx = VersionedTransaction::try_new(VersionedMessage::Legacy(msg), &[wallet])?;
    Ok(vtx)
}

/// Build the buy instruction: SOL → Token
fn build_buy_instruction(
    mint: &str,
    dex: &DexDestination,
    wallet: &Keypair,
    token_out_ata: &Pubkey,
    dex_price: f64,
    pump_swap_accounts: &Option<PumpSwapAccounts>,
    raydium_accounts: &Option<RaydiumAccounts>,
    meteora_accounts: &Option<MeteoraAccounts>,
    token_decimals: u8,
) -> Result<Instruction> {
    let wallet_pk = wallet.pubkey();
    let mint_pk: Pubkey = mint.parse()?;
    let wsol: Pubkey = "So11111111111111111111111111111111111111112".parse()?;
    let wsol_ata = spl_associated_token_account::get_associated_token_address(&wallet_pk, &wsol);

    // Amount in SOL (lamports)
    let amount_sol_lamports = (TRADE_AMOUNT_SOL * 1_000_000_000.0) as u64;
    // Expected tokens out (in smallest unit with proper decimals)
    let token_unit = 10_f64.powi(token_decimals as i32);
    let expected_tokens = (TRADE_AMOUNT_SOL / dex_price.max(1e-15)) * token_unit;
    let min_tokens_out = (expected_tokens * (1.0 - BUY_SLIPPAGE / 100.0)) as u64;

    match dex {
        DexDestination::PumpSwap => {
            let accts = pump_swap_accounts.as_ref()
                .ok_or_else(|| anyhow::anyhow!("missing PumpSwap accounts"))?;
            let program_id: Pubkey = accts.program_id.parse()?;

            // Derive global config PDA
            let (global_config, _) = Pubkey::find_program_address(
                &[b"global"], &program_id,
            );

            // PumpSwap buy: discriminator + token_amount_to_buy(u64) + max_sol_cost(u64)
            let buy_disc = anchor_discriminator("buy");
            let max_sol_cost = (amount_sol_lamports as f64 * (1.0 + BUY_SLIPPAGE / 100.0)) as u64;
            let tokens_to_buy = (expected_tokens) as u64;

            let mut data = Vec::with_capacity(24);
            data.extend_from_slice(&buy_disc);
            data.extend_from_slice(&tokens_to_buy.to_le_bytes());
            data.extend_from_slice(&max_sol_cost.to_le_bytes());

            Ok(Instruction {
                program_id,
                accounts: vec![
                    AccountMeta::new(accts.pool.parse()?, false),           // pool
                    AccountMeta::new(wallet_pk, true),                       // user (signer)
                    AccountMeta::new_readonly(global_config, false),         // global_config PDA
                    AccountMeta::new_readonly(mint_pk, false),               // base_mint (token)
                    AccountMeta::new_readonly(wsol, false),                  // quote_mint (WSOL)
                    AccountMeta::new(*token_out_ata, false),                 // user_base_token_account
                    AccountMeta::new(wsol_ata, false),                       // user_quote_token_account
                    AccountMeta::new(accts.token_vault.parse()?, false),     // pool_base_token_account
                    AccountMeta::new(accts.sol_vault.parse()?, false),       // pool_quote_token_account
                    AccountMeta::new(accts.fee_account.parse()?, false),     // protocol_fee_recipient
                    AccountMeta::new_readonly(spl_token::id(), false),       // token_program
                    AccountMeta::new_readonly(solana_sdk::system_program::id(), false), // system_program
                ],
                data,
            })
        }
        DexDestination::RaydiumAmmV4 => {
            let accts = raydium_accounts.as_ref()
                .ok_or_else(|| anyhow::anyhow!("missing Raydium accounts"))?;
            let program_id: Pubkey = accts.program_id.parse()?;

            // Raydium AMM V4 swapBaseIn: tag(1 byte) + amount_in(u64) + min_out(u64)
            let mut data = Vec::with_capacity(17);
            data.push(9u8); // SwapBaseIn instruction tag
            data.extend_from_slice(&amount_sol_lamports.to_le_bytes());
            data.extend_from_slice(&min_tokens_out.to_le_bytes());

            Ok(Instruction {
                program_id,
                accounts: vec![
                    AccountMeta::new_readonly(spl_token::id(), false),       // 0: token_program
                    AccountMeta::new(accts.amm.parse()?, false),             // 1: amm
                    AccountMeta::new_readonly(accts.amm_authority.parse()?, false), // 2: amm_authority
                    AccountMeta::new(accts.open_orders.parse()?, false),     // 3: open_orders
                    AccountMeta::new(accts.target_orders.parse()?, false),   // 4: target_orders
                    AccountMeta::new(accts.coin_vault.parse()?, false),      // 5: coin_vault
                    AccountMeta::new(accts.pc_vault.parse()?, false),        // 6: pc_vault
                    AccountMeta::new_readonly(accts.market_program.parse()?, false), // 7: market_program
                    AccountMeta::new(accts.market.parse()?, false),          // 8: market
                    AccountMeta::new(accts.bids.parse()?, false),            // 9: bids
                    AccountMeta::new(accts.asks.parse()?, false),            // 10: asks
                    AccountMeta::new(accts.event_q.parse()?, false),         // 11: event_q
                    AccountMeta::new(wsol_ata, false),                       // 12: user_source (WSOL)
                    AccountMeta::new(*token_out_ata, false),                 // 13: user_dest (Token)
                    AccountMeta::new(wallet_pk, true),                       // 14: user_owner
                ],
                data,
            })
        }
        DexDestination::MeteoraDbc | DexDestination::MeteoraDlmm => {
            let accts = meteora_accounts.as_ref()
                .ok_or_else(|| anyhow::anyhow!("missing Meteora accounts"))?;
            let program_id: Pubkey = accts.program_id.parse()?;

            let mut data = vec![0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]; // swap tag
            data.extend_from_slice(&amount_sol_lamports.to_le_bytes());
            data.extend_from_slice(&min_tokens_out.to_le_bytes());

            Ok(Instruction {
                program_id,
                accounts: vec![
                    AccountMeta::new_readonly(spl_token::id(), false),
                    AccountMeta::new(accts.pool.parse()?, false),
                    AccountMeta::new(wsol_ata, false),
                    AccountMeta::new(*token_out_ata, false),
                    AccountMeta::new(accts.sol_vault.parse()?, false),
                    AccountMeta::new(accts.token_vault.parse()?, false),
                    AccountMeta::new(accts.fee_account.parse()?, false),
                    AccountMeta::new(wallet_pk, true),
                ],
                data,
            })
        }
        _ => Err(anyhow::anyhow!("Unsupported DEX for trading: {:?}", dex)),
    }
}

/// Build the sell instruction: Token → SOL
fn build_sell_instruction(
    mint: &str,
    _dex: &DexDestination,
    wallet: &Keypair,
    token_in_ata: &Pubkey,
    dex_price: f64,
    pump_swap_accounts: &Option<PumpSwapAccounts>,
    raydium_accounts: &Option<RaydiumAccounts>,
    meteora_accounts: &Option<MeteoraAccounts>,
    token_decimals: u8,
) -> Result<Instruction> {
    let wallet_pk = wallet.pubkey();
    let mint_pk: Pubkey = mint.parse()?;
    let wsol: Pubkey = "So11111111111111111111111111111111111111112".parse()?;
    let wsol_ata = spl_associated_token_account::get_associated_token_address(&wallet_pk, &wsol);

    // We sell all the tokens we just bought
    let token_unit = 10_f64.powi(token_decimals as i32);
    let expected_tokens = (TRADE_AMOUNT_SOL / dex_price.max(1e-15)) * token_unit;
    let tokens_to_sell = expected_tokens as u64;
    // Minimum SOL to receive (in lamports) with slippage
    let expected_sol_lamports = (TRADE_AMOUNT_SOL * 1_000_000_000.0) as u64;
    let min_sol_out = (expected_sol_lamports as f64 * (1.0 - (SELL_SLIPPAGE + EXECUTION_BUFFER) / 100.0)) as u64;

    if let Some(accts) = pump_swap_accounts {
        let program_id: Pubkey = accts.program_id.parse()?;

        // Derive global config PDA
        let (global_config, _) = Pubkey::find_program_address(
            &[b"global"], &program_id,
        );

        // PumpSwap sell: discriminator + tokens_to_sell(u64) + min_sol_output(u64)
        let sell_disc = anchor_discriminator("sell");
        let mut data = Vec::with_capacity(24);
        data.extend_from_slice(&sell_disc);
        data.extend_from_slice(&tokens_to_sell.to_le_bytes());
        data.extend_from_slice(&min_sol_out.to_le_bytes());

        return Ok(Instruction {
            program_id,
            accounts: vec![
                AccountMeta::new(accts.pool.parse()?, false),           // pool
                AccountMeta::new(wallet_pk, true),                       // user (signer)
                AccountMeta::new_readonly(global_config, false),         // global_config PDA
                AccountMeta::new_readonly(mint_pk, false),               // base_mint
                AccountMeta::new_readonly(wsol, false),                  // quote_mint
                AccountMeta::new(*token_in_ata, false),                  // user_base_token_account
                AccountMeta::new(wsol_ata, false),                       // user_quote_token_account
                AccountMeta::new(accts.token_vault.parse()?, false),     // pool_base_token_account
                AccountMeta::new(accts.sol_vault.parse()?, false),       // pool_quote_token_account
                AccountMeta::new(accts.fee_account.parse()?, false),     // protocol_fee_recipient
                AccountMeta::new_readonly(spl_token::id(), false),       // token_program
                AccountMeta::new_readonly(solana_sdk::system_program::id(), false), // system_program
            ],
            data,
        });
    }
    if let Some(accts) = raydium_accounts {
        let program_id: Pubkey = accts.program_id.parse()?;

        // Raydium sell: tag(1) + amount_in(u64) + min_out(u64)
        let mut data = Vec::with_capacity(17);
        data.push(9u8); // SwapBaseIn
        data.extend_from_slice(&tokens_to_sell.to_le_bytes());
        data.extend_from_slice(&min_sol_out.to_le_bytes());

        return Ok(Instruction {
            program_id,
            accounts: vec![
                AccountMeta::new_readonly(spl_token::id(), false),
                AccountMeta::new(accts.amm.parse()?, false),
                AccountMeta::new_readonly(accts.amm_authority.parse()?, false),
                AccountMeta::new(accts.open_orders.parse()?, false),
                AccountMeta::new(accts.target_orders.parse()?, false),
                AccountMeta::new(accts.coin_vault.parse()?, false),
                AccountMeta::new(accts.pc_vault.parse()?, false),
                AccountMeta::new_readonly(accts.market_program.parse()?, false),
                AccountMeta::new(accts.market.parse()?, false),
                AccountMeta::new(accts.bids.parse()?, false),
                AccountMeta::new(accts.asks.parse()?, false),
                AccountMeta::new(accts.event_q.parse()?, false),
                AccountMeta::new(*token_in_ata, false),          // user_source (Token)
                AccountMeta::new(wsol_ata, false),               // user_dest (WSOL)
                AccountMeta::new(wallet_pk, true),               // user_owner
            ],
            data,
        });
    }
    if let Some(accts) = meteora_accounts {
        let program_id: Pubkey = accts.program_id.parse()?;
        let mut data = vec![0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        data.extend_from_slice(&tokens_to_sell.to_le_bytes());
        data.extend_from_slice(&min_sol_out.to_le_bytes());
        return Ok(Instruction {
            program_id,
            accounts: vec![
                AccountMeta::new_readonly(spl_token::id(), false),
                AccountMeta::new(accts.pool.parse()?, false),
                AccountMeta::new(*token_in_ata, false),
                AccountMeta::new(wsol_ata, false),
                AccountMeta::new(accts.token_vault.parse()?, false),
                AccountMeta::new(accts.sol_vault.parse()?, false),
                AccountMeta::new(accts.fee_account.parse()?, false),
                AccountMeta::new(wallet_pk, true),
            ],
            data,
        });
    }
    Err(anyhow::anyhow!("missing DEX accounts for sell"))
}

#[derive(Debug, Clone)]
pub struct TradeCosts {
    pub dex_fees: f64,
    pub jito_tip: f64,
    pub network_fee: f64,
    pub rent_reserved: f64,
    pub total_cost: f64,
    pub total_outlay: f64,
    pub min_gap_needed: f64,
    pub net_profit: f64,
}

/// Calculate all costs for a trade. Returns None if not profitable.
pub fn calc_total_costs(dex_price: f64, pump_price: f64) -> Option<TradeCosts> {
    let gap = (dex_price - pump_price) / pump_price.max(1e-15);
    let gross_profit = gap * TRADE_AMOUNT_SOL;
    let dex_fees = TRADE_AMOUNT_SOL * DEX_FEE_RATE * 2.0;
    let jito_tip = (gross_profit * JITO_TIP_RATIO).max(JITO_TIP_MIN).min(JITO_TIP_MAX).max(0.0);
    let network_fee = SOLANA_BASE_FEE + (COMPUTE_UNITS as f64 * COMPUTE_UNIT_PRICE as f64 * 1e-15);
    let rent_reserved = ATA_RENT_SOL;
    let total_cost = dex_fees + jito_tip + network_fee;
    let total_outlay = total_cost + rent_reserved;
    let net_profit = gross_profit - total_cost;
    let min_gap_needed = ((total_cost + MIN_PROFIT_SOL) / TRADE_AMOUNT_SOL) * 100.0;

    if net_profit < MIN_PROFIT_SOL {
        return None;
    }

    Some(TradeCosts { dex_fees, jito_tip, network_fee, rent_reserved, total_cost, total_outlay, min_gap_needed, net_profit })
}

/// Calculate dynamic Jito tip based on expected profit
pub fn calc_tip(dex_price: f64, pump_price: f64) -> f64 {
    let gap = (dex_price - pump_price) / pump_price.max(1e-15);
    let expected_profit = gap * TRADE_AMOUNT_SOL;
    (expected_profit * JITO_TIP_RATIO).max(JITO_TIP_MIN).min(JITO_TIP_MAX)
}
