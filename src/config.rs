use std::env;
use anyhow::Result;

pub struct Config {
    pub helius_api_key: String,
    pub wss_url: String,
    pub http_url: String,
    pub pump_fun_program: String,
    pub pumpswap_amm: String,
    pub raydium_amm_v4: String,
    pub raydium_clmm: String,
    pub meteora_dlmm: String,
    pub meteora_dbc: String,
    pub migration_authority: String,
    pub jito_url: String,
    pub private_key: Option<String>,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        dotenvy::dotenv().ok();
        let key = env::var("HELIUS_API_KEY")
            .expect("HELIUS_API_KEY must be set in .env or environment");
        Ok(Self {
            wss_url: format!("wss://mainnet.helius-rpc.com/?api-key={}", key),
            http_url: format!("https://mainnet.helius-rpc.com/?api-key={}", key),
            helius_api_key: key,
            pump_fun_program: "6EF8rrecthR5Dkzon8Nwu78hRvfCKubJ14M5uBEwF6P".into(),
            pumpswap_amm: "Bay6oceH9fJKBRHGP5D4bD4sWpmSwMn52FMfXEA".into(),
            raydium_amm_v4: "675kPX9MHTjS2zt1qTB1DX4oGmCzUx3T3hx8K7kfG".into(),
            raydium_clmm: "CAMMCzo5YL8w4VFF8KVHrK22GGUsp5VTaW7grrKgrWqK".into(),
            meteora_dlmm: "LBR389J7ysunv7S7sSU3A79nzYJdHqcByv1SByNsc8J".into(),
            meteora_dbc: "dbcij3LWUppWqq96dh6gJWwBifmcGfLSB5D4DuSMaqN".into(),
            migration_authority: "39azUYFWPz3VHgKCf3VChUwbpURdCHRxjWVowf5jUJjg".into(),
            jito_url: env::var("JITO_URL").unwrap_or_else(|_| "https://mainnet.block-engine.jito.wtf/api/v1/bundles".into()),
            private_key: env::var("PRIVATE_KEY").ok(),
        })
    }
}

// Scanner thresholds
pub const MIN_SOL_RESERVE: f64 = 5.0;
pub const MIN_GAP_PCT: f64 = 0.0;
pub const MAX_GAP_PCT: f64 = 100.0;
pub const MAX_DISPLAY_TOKENS: usize = 50;
pub const TOKEN_DECIMALS: u8 = 6;

// Execution thresholds
pub const TRADE_MIN_LIQ: f64 = 10.0;
pub const TRADE_MIN_GAP: f64 = 0.5;
pub const TRADE_MAX_GAP: f64 = 100.0;
pub const JITO_TIP_SOL: f64 = 0.002;
pub const TRADE_AMOUNT_SOL: f64 = 0.03;
pub const COMPUTE_UNITS: u32 = 250_000;
pub const SELL_SLIPPAGE: f64 = 1.0;
pub const PAPER_TRADE: bool = true;

// Jito tip account
pub const JITO_TIP_ACCOUNT: &str = "Cw8DEiYg7M9p2SscT7FbLY2iNtoKn6GTiKf4cT3sWbqK";

// Trade history
pub const TRADE_HISTORY_FILE: &str = "trades.csv";

// Safety checks
pub const SAFETY_CHECK_ENABLED: bool = true;
