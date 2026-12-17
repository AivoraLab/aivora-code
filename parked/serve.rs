use anyhow::Result;
use aivora_config::AivoraConfig;
use aivora_core::Agent;
use aivora_provider::OpenAiCompatibleProvider;
use clap::Parser;

#[derive(Parser, Debug)]
#[command(name = "aivora-serve", version = "0.2.0")]
struct Args {
    /// Listen address, e.g. 127.0.0.1:49375 (NOT 49374, that is OpenCode)
    #[arg(long, default_value = "127.0.0.1:49375")]
    addr: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let cfg = AivoraConfig::load()?;
    let profile = cfg.provider.clone().expect("no [provider] in aivora.toml or ~/.aivora/config.toml");
    let key = cfg.api_key()?;
    let provider = OpenAiCompatibleProvider::new(&profile.base_url, &key, &profile.model);
    let mut agent = Agent::new(provider);
    agent.max_rounds = cfg.max_rounds;
    println!("aivora-serve 0.2.0 on {} model {}", args.addr, profile.model);
    aivora_server::serve(agent, &args.addr).await
}
