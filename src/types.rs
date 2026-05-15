use serde::Deserialize;

#[derive(Debug, Clone, PartialEq)]
pub enum DexDestination {
    PumpSwap,
    RaydiumAmmV4,
    RaydiumClmm,
    MeteoraDlmm,
    MeteoraDbc,
    Unknown,
}

impl std::fmt::Display for DexDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DexDestination::PumpSwap => write!(f, "PumpSwp"),
            DexDestination::RaydiumAmmV4 => write!(f, "Raydium"),
            DexDestination::RaydiumClmm => write!(f, "RayCLMM"),
            DexDestination::MeteoraDlmm => write!(f, "MetaDLM"),
            DexDestination::MeteoraDbc => write!(f, "MetaDBC"),
            DexDestination::Unknown => write!(f, "?"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TradeStatus {
    Pending,
    Success,
    Rejected,
    Error,
    Rug,
}

impl std::fmt::Display for TradeStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TradeStatus::Pending => write!(f, "Pending"),
            TradeStatus::Success => write!(f, "Success"),
            TradeStatus::Rejected => write!(f, "Rejected"),
            TradeStatus::Error => write!(f, "Error"),
            TradeStatus::Rug => write!(f, "Rug"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PumpSwapAccounts {
    pub sol_vault: String,
    pub token_vault: String,
    pub pool: String,
    pub fee_account: String,
    pub program_id: String,
    pub mint: String,
    pub liq_sol: f64,
    pub token_decimals: u8,
}

#[derive(Debug, Clone)]
pub struct RaydiumAccounts {
    pub program_id: String,
    pub amm: String,
    pub amm_authority: String,
    pub open_orders: String,
    pub target_orders: String,
    pub coin_vault: String,
    pub pc_vault: String,
    pub market_program: String,
    pub market: String,
    pub bids: String,
    pub asks: String,
    pub event_q: String,
    pub liq_sol: f64,
    pub token_decimals: u8,
}

#[derive(Debug, Clone)]
pub struct MeteoraAccounts {
    pub program_id: String,
    pub pool: String,
    pub sol_vault: String,
    pub token_vault: String,
    pub fee_account: String,
}

#[derive(Debug, Clone)]
pub struct TokenMigration {
    pub idx: u64,
    pub trade_id: u64,
    pub trade_status: TradeStatus,
    pub mint: String,
    pub mint_short: String,
    pub timestamp: String,
    pub dex: DexDestination,
    pub liq_sol: f64,
    pub pump_price: f64,
    pub dex_price: f64,
    pub gap_pct: f64,
    pub pump_swap_accounts: Option<PumpSwapAccounts>,
    pub raydium_accounts: Option<RaydiumAccounts>,
    pub meteora_accounts: Option<MeteoraAccounts>,
    pub pool_address: String,
    pub token_decimals: u8,
}

pub fn chrono_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs();
    format!("{:02}:{:02}:{:02}", (secs % 86400) / 3600, (secs % 3600) / 60, secs % 60)
}

pub fn shorten_mint(mint: &str) -> String {
    if mint.len() > 14 {
        format!("{}...{}", &mint[..8], &mint[mint.len() - 4..])
    } else { mint.to_string() }
}

// --- RPC Response Types ---

#[derive(Debug, Deserialize)]
pub struct TxResponse {
    pub result: Option<TxResult>,
}

#[derive(Debug, Deserialize)]
pub struct TxResult {
    pub slot: u64,
    pub transaction: TxData,
    pub meta: TxMeta,
}

#[derive(Debug, Deserialize)]
pub struct TxData {
    pub message: TxMessage,
}

#[derive(Debug, Deserialize)]
pub struct TxMessage {
    #[serde(rename = "accountKeys")]
    pub account_keys: Vec<AccountKey>,
}

#[derive(Debug, Deserialize)]
pub struct AccountKey {
    pub pubkey: String,
}

#[derive(Debug, Deserialize)]
pub struct TxMeta {
    #[serde(rename = "postTokenBalances")]
    pub post_token_balances: Vec<TokenBalance>,
    #[serde(rename = "postBalances")]
    pub post_balances: Option<Vec<u64>>,
    #[serde(rename = "innerInstructions")]
    pub inner_instructions: Option<Vec<serde_json::Value>>,
    #[serde(rename = "loadedAddresses")]
    pub loaded_addresses: Option<LoadedAddresses>,
    #[serde(rename = "logMessages")]
    pub log_messages: Option<Vec<String>>,
    pub err: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
pub struct LoadedAddresses {
    pub writable: Vec<String>,
    pub readonly: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct TokenBalance {
    pub mint: String,
    #[serde(rename = "uiTokenAmount")]
    pub ui_token_amount: UiTokenAmount,
}

#[derive(Debug, Deserialize)]
pub struct UiTokenAmount {
    #[serde(rename = "uiAmount")]
    pub ui_amount: Option<f64>,
}



// --- Account Info Types ---

#[derive(Debug, Deserialize)]
pub struct AccountInfoResponse {
    pub result: Option<AccountInfoResult>,
}

#[derive(Debug, Deserialize)]
pub struct AccountInfoResult {
    pub value: Option<AccountValue>,
}

#[derive(Debug, Deserialize)]
pub struct AccountValue {
    pub data: Vec<serde_json::Value>,
    pub owner: Option<String>,
    pub lamports: Option<u64>,
}

// --- Multiple Accounts ---

#[derive(Debug, Deserialize)]
pub struct MultiAccountsResponse {
    pub result: Option<Vec<Option<AccountValue>>>,
}
