use megagrid_core::auth::{AuthProvider, OfflineAuth};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Тимчасовий CLI для етапу 1: `megagrid-cli play --nick Test`.
    let args: Vec<String> = std::env::args().collect();
    let nick = args
        .iter()
        .position(|a| a == "--nick")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| "Player".into());
    let session = OfflineAuth::new(nick)?.session()?;
    println!("{} {}", session.name, session.uuid);
    Ok(())
}
