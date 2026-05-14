use crate::types::DexDestination;

/// A registered DEX with its program IDs and keyword triggers.
/// To add a new DEX, just add an entry here and a variant to DexDestination.
pub struct DexEntry {
    pub name: &'static str,
    pub program_ids: &'static [&'static str],
    pub keywords: &'static [&'static str],
    pub destination: DexDestination,
}

/// Returns the full registry of known DEXes.
/// The order matters: more specific matches should come first.
pub fn registry() -> Vec<DexEntry> {
    vec![
        DexEntry {
            name: "PumpSwap",
            program_ids: &["Bay6oceH9fJKBRHGP5D4bD4sWpmSwMn52FMfXEA"],
            keywords: &["migrate"],
            destination: DexDestination::PumpSwap,
        },
        DexEntry {
            name: "Raydium AMM V4",
            program_ids: &["675kPX9MHTjS2zt1qTB1DX4oGmCzUx3T3hx8K7kfG"],
            keywords: &["initialize2"],
            destination: DexDestination::RaydiumAmmV4,
        },
        DexEntry {
            name: "Raydium CLMM",
            program_ids: &["CAMMCzo5YL8w4VFF8KVHrK22GGUsp5VTaW7grrKgrWqK"],
            keywords: &["initialize_config", "initialize_pool"],
            destination: DexDestination::RaydiumClmm,
        },
        DexEntry {
            name: "Meteora DLMM",
            program_ids: &["LBR389J7ysunv7S7sSU3A79nzYJdHqcByv1SByNsc8J"],
            keywords: &["initialize_lb_pair", "initialize_bin_array"],
            destination: DexDestination::MeteoraDlmm,
        },
        DexEntry {
            name: "Meteora DBC",
            program_ids: &["dbcij3LWUppWqq96dh6gJWwBifmcGfLSB5D4DuSMaqN"],
            keywords: &["migrate", "migration", "complete"],
            destination: DexDestination::MeteoraDbc,
        },
    ]
}

/// Scans log text for any registered DEX.
/// Returns the first match, or None if no DEX is found.
pub fn detect_dex(logs: &str) -> Option<DexDestination> {
    for entry in registry() {
        let matches_program = entry.program_ids.iter().any(|id| logs.contains(id));
        let matches_keyword = entry.keywords.iter().any(|k| logs.contains(k));
        if matches_program || matches_keyword {
            return Some(entry.destination.clone());
        }
    }
    None
}

/// Logs all matching DEX info for diagnostic purposes.
/// Returns a string like "Raydium CLMM (CAMMCzo5YL...)"
pub fn describe_match(logs: &str) -> String {
    for entry in registry() {
        let matches_program = entry.program_ids.iter().any(|id| logs.contains(id));
        let matches_keyword = entry.keywords.iter().any(|k| logs.contains(k));
        if matches_program {
            let pid = entry.program_ids.first().unwrap_or(&"");
            let short = if pid.len() > 12 { &pid[..12] } else { pid };
            return format!("{} ({})", entry.name, short);
        }
        if matches_keyword {
            return format!("{} (keyword)", entry.name);
        }
    }
    "Unknown DEX".into()
}
