use std::env;
use anyhow::Result;

pub struct Config {
    pub rpc_urls: Vec<String>,
    pub jito_urls: Vec<String>,
    pub bitquery_token: String,
    pub pump_fun_program: String,
    pub pumpswap_amm: String,
    pub raydium_amm_v4: String,
    pub meteora_dlmm: String,
    pub meteora_dbc: String,
    pub private_key: Option<String>,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        dotenvy::dotenv().ok();
        
        let helius_key = env::var("HELIUS_API_KEY")
            .expect("HELIUS_API_KEY must be set in .env");
        let bitquery_token = env::var("BITQUERY_TOKEN")
            .expect("BITQUERY_TOKEN must be set in .env");

        // RPC URLs rotation
        let mut rpc_urls = vec![
            format!("https://mainnet.helius-rpc.com/?api-key={}", helius_key),
            format!("https://tokyo.helius-rpc.com/?api-key={}", helius_key),
            format!("https://ny.helius-rpc.com/?api-key={}", helius_key),
            format!("https://frankfurt.helius-rpc.com/?api-key={}", helius_key),
        ];
        if let Ok(qn) = env::var("QUIKNODE_HTTPS") {
            if !qn.is_empty() { rpc_urls.insert(0, qn); }
        }

        // Jito URLs rotation
        let mut jito_urls = vec![
            "https://mainnet.block-engine.jito.wtf/api/v1/bundles".to_string(),
            "https://tokyo.mainnet.block-engine.jito.wtf/api/v1/bundles".to_string(),
            "https://ny.mainnet.block-engine.jito.wtf/api/v1/bundles".to_string(),
            "https://frankfurt.mainnet.block-engine.jito.wtf/api/v1/bundles".to_string(),
            "https://slc.mainnet.block-engine.jito.wtf/api/v1/bundles".to_string(),
        ];
        if let Ok(custom_jito) = env::var("JITO_URL") {
            if !custom_jito.is_empty() && !jito_urls.contains(&custom_jito) {
                jito_urls.insert(0, custom_jito);
            }
        }

        Ok(Self {
            rpc_urls,
            jito_urls,
            bitquery_token,
            pump_fun_program: "6EF8rrecthR5DkZJvJC6qY3o3kK5qjZ3i6Y9wN2D3m8".into(),
            pumpswap_amm: "pAMMBay6oceH9fJKBRHGP5D4bD4sWpmSwMn52FMfXEA".into(),
            raydium_amm_v4: "675kPX9MHTjS2zt1qfr1NYHuzeLXfQM9H24wFSUt1Mp8".into(),
            meteora_dlmm: "LBUZKhRxPF3XUpBCjp4YzTKgLccjZhTSDM9YuVaPwxo".into(),
            meteora_dbc: "dbcij3LWUppWqq96dh6gJWwBifmcGfLSB5D4DuSMaqN".into(),
            private_key: env::var("PRIVATE_KEY").ok(),
        })
    }
}

// Scanner thresholds
pub const MIN_SOL_RESERVE: f64 = 5.0;
pub const MIN_GAP_PCT: f64 = 0.0;
pub const MAX_GAP_PCT: f64 = 100.0;
pub const MAX_DISPLAY_TOKENS: usize = 50;

// Execution thresholds
pub const TRADE_MIN_LIQ: f64 = 5.0;
pub const TRADE_MIN_GAP: f64 = 5.0;
pub const TRADE_MAX_GAP: f64 = 100.0;
pub const TRADE_AMOUNT_SOL: f64 = 0.05;
pub const COMPUTE_UNITS: u32 = 400_000;
pub const COMPUTE_UNIT_PRICE: u64 = 50_000;
pub const BUY_SLIPPAGE: f64 = 5.0;
pub const SELL_SLIPPAGE: f64 = 3.0;
pub const EXECUTION_BUFFER: f64 = 0.5;
pub const DEX_FEE_RATE: f64 = 0.003;
pub const JITO_TIP_RATIO: f64 = 0.5;
pub const JITO_TIP_MIN: f64 = 0.003;
pub const JITO_TIP_MAX: f64 = 0.01;
pub const MIN_PROFIT_SOL: f64 = 0.002;
pub const SOLANA_BASE_FEE: f64 = 0.000005;
pub const ATA_RENT_SOL: f64 = 0.002039;
pub const BALANCE_BUFFER_SOL: f64 = 0.005;
pub const PAPER_TRADE: bool = false;
pub const MAX_TRADES: u64 = 10;

// Jito tip accounts (rotated randomly at runtime)
pub const JITO_TIP_ACCOUNTS: &[&str] = &[
    "96gYZGLnJYVFmbjzopPSU6QiEV5fGqZNyN9nmNhvrZU5",
    "HFqU5x63VTqvQss8hp11i4wVV8bD44PvwucfZ2bU7gRe",
    "Cw8CFyM9FkoMi7K7Crf6HNQqf4uEMzpKw6QNghXLvLkY",
    "ADaUMid9yfUytqMBgopwjb2DTLSokTSzL1zt6iGPaS49",
    "DfXygSm4jCyNCybVYYK6DwvWqjKee8pbDmJGcLWNDXjh",
];

// PumpSwap AMM constants
pub const PUMPSWAP_GLOBAL_SEED: &[u8] = b"global";

// Trade history
pub const TRADE_HISTORY_FILE: &str = "trades.csv";

// Safety checks
pub const SAFETY_CHECK_ENABLED: bool = true;
