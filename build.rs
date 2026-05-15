fn main() -> Result<(), Box<dyn std::error::Error>> {
    tonic_build::configure()
        .build_server(false)
        .compile(
            &[
                "protos/solana/corecast/corecast.proto",
                "protos/solana/corecast/request.proto",
                "protos/solana/corecast/stream_message.proto",
                "protos/solana/dex_block_message.proto",
                "protos/solana/block_message.proto",
                "protos/solana/token_block_message.proto",
            ],
            &["protos"],
        )?;
    Ok(())
}
