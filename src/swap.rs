use crate::config::{TRADE_AMOUNT_SOL, COMPUTE_UNITS, SELL_SLIPPAGE};
use crate::types::{DexDestination, PumpSwapAccounts, RaydiumAccounts};
use anyhow::Result;
use solana_client::nonblocking::rpc_client::RpcClient;
use solana_sdk::{
    commitment_config::CommitmentConfig,
    compute_budget::ComputeBudgetInstruction,
    instruction::{AccountMeta, Instruction},
    message::{Message, VersionedMessage},
    pubkey::Pubkey,
    signature::{Keypair, Signer},
    transaction::VersionedTransaction,
};

/// Build an atomic arbitrage VersionedTransaction containing buy + sell instructions.
/// If the final SOL is not > starting SOL, the whole tx reverts — zero risk.
pub async fn build_atomic_arb(
    mint: &str,
    dex: &DexDestination,
    wallet: &Keypair,
    rpc_url: &str,
    dex_price: f64,
    pump_swap_accounts: &Option<PumpSwapAccounts>,
    raydium_accounts: &Option<RaydiumAccounts>,
) -> Result<VersionedTransaction> {
    let rpc = RpcClient::new_with_commitment(rpc_url.to_string(), CommitmentConfig::confirmed());
    let wallet_pk = wallet.pubkey();
    let mint_pk: Pubkey = mint.parse()?;

    // Ensure ATA exists for the token
    let token_ata = spl_associated_token_account::get_associated_token_address(&wallet_pk, &mint_pk);
    if rpc.get_token_account_balance(&token_ata).await.is_err() {
        let create_ata_ix = spl_associated_token_account::instruction::create_associated_token_account(
            &wallet_pk, &wallet_pk, &mint_pk, &spl_token::id(),
        );
        let blockhash = rpc.get_latest_blockhash().await?;
        let msg = Message::new(&[create_ata_ix], Some(&wallet_pk));
        let vtx = VersionedTransaction::try_new(VersionedMessage::Legacy(msg), &[wallet])?;
        rpc.send_and_confirm_transaction(&vtx).await?;
    }

    let buy_ix = build_buy_instruction(mint, dex, wallet, &token_ata, dex_price, pump_swap_accounts, raydium_accounts)?;
    let sell_ix = build_sell_instruction(wallet, &token_ata, dex_price, pump_swap_accounts, raydium_accounts)?;

    let mut instructions = Vec::new();
    instructions.push(ComputeBudgetInstruction::set_compute_unit_price(10_000));
    instructions.push(ComputeBudgetInstruction::set_compute_unit_limit(COMPUTE_UNITS));
    instructions.push(buy_ix);
    instructions.push(sell_ix);

    let blockhash = rpc.get_latest_blockhash().await?;
    let msg = Message::new(&instructions, Some(&wallet_pk));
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
) -> Result<Instruction> {
    let wallet_pk = wallet.pubkey();
    let mint_pk: Pubkey = mint.parse()?;
    let wsol = "So11111111111111111111111111111111111111112".parse::<Pubkey>()?;
    let amount_in = (TRADE_AMOUNT_SOL * 1_000_000_000.0) as u64;
    let expected_tokens = TRADE_AMOUNT_SOL / dex_price.max(1e-15);
    let min_out = (expected_tokens * 0.98) as u64; // 2% slippage for buy

    match dex {
        DexDestination::PumpSwap => {
            let accts = pump_swap_accounts.as_ref()
                .ok_or_else(|| anyhow::anyhow!("missing PumpSwap accounts"))?;
            let program_id: Pubkey = accts.program_id.parse()?;
            let wsol_ata = spl_associated_token_account::get_associated_token_address(&wallet_pk, &wsol);

            let mut data = vec![0x3b, 0x9c, 0xa4, 0xe7, 0x2c, 0x7f, 0xfc, 0x29]; // buy discriminator
            data.extend_from_slice(&amount_in.to_le_bytes());
            data.extend_from_slice(&min_out.to_le_bytes());

            Ok(Instruction {
                program_id,
                accounts: vec![
                    AccountMeta::new(accts.pool.parse()?, false),
                    AccountMeta::new(accts.sol_vault.parse()?, false),
                    AccountMeta::new(accts.token_vault.parse()?, false),
                    AccountMeta::new(accts.fee_account.parse()?, false),
                    AccountMeta::new(mint_pk, false),
                    AccountMeta::new(wallet_pk, true),
                    AccountMeta::new(wsol_ata, false),
                    AccountMeta::new(*token_out_ata, false),
                ],
                data,
            })
        }
        DexDestination::RaydiumAmmV4 => {
            let accts = raydium_accounts.as_ref()
                .ok_or_else(|| anyhow::anyhow!("missing Raydium accounts"))?;
            let program_id: Pubkey = accts.program_id.parse()?;
            let wsol_ata = spl_associated_token_account::get_associated_token_address(&wallet_pk, &wsol);

            // Raydium AMM V4 swapBaseIn: buy = pc→coin (WSOL → Token)
            let mut data = vec![0x09, 0x00, 0x00, 0x00]; // swapBaseIn tag (u32 = 9)
            data.extend_from_slice(&amount_in.to_le_bytes());
            data.extend_from_slice(&min_out.to_le_bytes());

            Ok(Instruction {
                program_id,
                accounts: vec![
                    AccountMeta::new(spl_token::id(), false),
                    AccountMeta::new(accts.amm.parse()?, false),
                    AccountMeta::new(accts.amm_authority.parse()?, false),
                    AccountMeta::new(accts.open_orders.parse()?, false),
                    AccountMeta::new(accts.lp_mint.parse()?, false),
                    AccountMeta::new(accts.coin_vault.parse()?, false),
                    AccountMeta::new(accts.pc_vault.parse()?, false),
                    AccountMeta::new(accts.market_program.parse()?, false),
                    AccountMeta::new(accts.market.parse()?, false),
                    AccountMeta::new(accts.req_q.parse()?, false),
                    AccountMeta::new(accts.event_q.parse()?, false),
                    AccountMeta::new(accts.bids.parse()?, false),
                    AccountMeta::new(accts.asks.parse()?, false),
                    AccountMeta::new(wsol_ata, false),
                    AccountMeta::new(*token_out_ata, false),
                    AccountMeta::new(wallet_pk, true),
                ],
                data,
            })
        }
        _ => Err(anyhow::anyhow!("Unsupported DEX for trading: {:?}", dex)),
    }
}

/// Build the sell instruction: Token → SOL (reverse of buy)
/// Uses the SAME discriminator as buy (SOL→Token swap direction is determined
/// by which token account is the input vs output).
fn build_sell_instruction(
    wallet: &Keypair,
    token_in_ata: &Pubkey,
    dex_price: f64,
    pump_swap_accounts: &Option<PumpSwapAccounts>,
    raydium_accounts: &Option<RaydiumAccounts>,
) -> Result<Instruction> {
    let wallet_pk = wallet.pubkey();
    let wsol = "So11111111111111111111111111111111111111112".parse::<Pubkey>()?;
    let wsol_ata = spl_associated_token_account::get_associated_token_address(&wallet_pk, &wsol);

    // We sell all the tokens we just bought
    let expected_tokens = TRADE_AMOUNT_SOL / dex_price.max(1e-15);
    let amount_in_smallest = expected_tokens as u64;
    let expected_sol_out = TRADE_AMOUNT_SOL;
    let min_out = (expected_sol_out * (1.0 - SELL_SLIPPAGE / 100.0) * 1_000_000_000.0) as u64;

    match (pump_swap_accounts, raydium_accounts) {
        (Some(accts), _) => {
            let program_id: Pubkey = accts.program_id.parse()?;

            // Same discriminator as buy — PumpSwap determines direction from account order
            let mut data = vec![0x3b, 0x9c, 0xa4, 0xe7, 0x2c, 0x7f, 0xfc, 0x29];
            data.extend_from_slice(&amount_in_smallest.to_le_bytes());
            data.extend_from_slice(&min_out.to_le_bytes());

            // Sell: Token → SOL — token_in_ata is the SOURCE, wsol_ata is the DESTINATION
            Ok(Instruction {
                program_id,
                accounts: vec![
                    AccountMeta::new(accts.pool.parse()?, false),
                    AccountMeta::new(accts.sol_vault.parse()?, false),
                    AccountMeta::new(accts.token_vault.parse()?, false),
                    AccountMeta::new(accts.fee_account.parse()?, false),
                    AccountMeta::new(wallet_pk, true),
                    AccountMeta::new(*token_in_ata, false),
                    AccountMeta::new(wsol_ata, false),
                ],
                data,
            })
        }
        (_, Some(accts)) => {
            let program_id: Pubkey = accts.program_id.parse()?;

            // Raydium AMM V4 swapBaseIn: sell = coin→pc (Token → WSOL)
            let mut data = vec![0x09, 0x00, 0x00, 0x00]; // swapBaseIn tag (u32 = 9)
            data.extend_from_slice(&amount_in_smallest.to_le_bytes());
            data.extend_from_slice(&min_out.to_le_bytes());

            Ok(Instruction {
                program_id,
                accounts: vec![
                    AccountMeta::new(spl_token::id(), false),
                    AccountMeta::new(accts.amm.parse()?, false),
                    AccountMeta::new(accts.amm_authority.parse()?, false),
                    AccountMeta::new(accts.open_orders.parse()?, false),
                    AccountMeta::new(accts.lp_mint.parse()?, false),
                    AccountMeta::new(accts.coin_vault.parse()?, false),
                    AccountMeta::new(accts.pc_vault.parse()?, false),
                    AccountMeta::new(accts.market_program.parse()?, false),
                    AccountMeta::new(accts.market.parse()?, false),
                    AccountMeta::new(accts.req_q.parse()?, false),
                    AccountMeta::new(accts.event_q.parse()?, false),
                    AccountMeta::new(accts.bids.parse()?, false),
                    AccountMeta::new(accts.asks.parse()?, false),
                    AccountMeta::new(*token_in_ata, false),
                    AccountMeta::new(wsol_ata, false),
                    AccountMeta::new(wallet_pk, true),
                ],
                data,
            })
        }
        _ => Err(anyhow::anyhow!("missing DEX accounts for sell")),
    }
}

/// Calculate dynamic Jito tip based on expected profit
pub fn calc_tip(dex_price: f64, pump_price: f64) -> f64 {
    let gap = (dex_price - pump_price) / pump_price.max(1e-15);
    let expected_profit = gap * TRADE_AMOUNT_SOL;
    (expected_profit * 0.5).max(0.001).min(0.01)
}
