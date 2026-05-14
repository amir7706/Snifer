use crate::types::DexDestination;
use std::sync::{Arc, Mutex};

/// A token we bought and are holding for sell.
#[derive(Debug, Clone)]
pub struct ActivePosition {
    pub trade_id: u64,
    pub mint: String,
    pub dex: DexDestination,
    pub entry_price: f64,
    pub amount_in_sol: f64,
    pub tokens_received: f64,
    pub tx_signature: String,
}

pub type PositionStore = Arc<Mutex<Vec<ActivePosition>>>;

pub fn new_position_store() -> PositionStore {
    Arc::new(Mutex::new(Vec::new()))
}
