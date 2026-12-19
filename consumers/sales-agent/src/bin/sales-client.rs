#[cfg(unix)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use leveler_engine_core::host::{HostClient, HostEndpoint};
    use sales_agent_consumer::sales_control::{Settings, json_lines, remote};

    let settings = Settings::parse()?;
    let endpoint = HostEndpoint::new(settings.root.join("ipc"), settings.product)?;
    let client = HostClient::connect(endpoint).await?;
    Ok(json_lines(async |control| remote(&client, control).await).await?)
}

#[cfg(not(unix))]
fn main() {
    eprintln!("Sales IPC client requires the generic Unix local transport");
    std::process::exit(1);
}
