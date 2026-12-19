#[cfg(unix)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use leveler_engine_core::host::{Host, HostEndpoint};
    use sales_agent_consumer::{
        runtime_sales::{PublicationAck, build_sales_runtime},
        sales_control::Settings,
    };
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    let settings = Settings::parse()?;
    let ack = if settings.hold_ack {
        PublicationAck::Hold
    } else {
        PublicationAck::Deliver
    };
    let handler = Arc::new(build_sales_runtime(&settings.state(), ack).await?);
    let endpoint = HostEndpoint::new(settings.root.join("ipc"), settings.product)?;
    let host = Host::bind(endpoint, handler)?;
    let stop = CancellationToken::new();
    let signal = stop.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            signal.cancel();
        }
    });
    Ok(host.serve(stop).await?)
}

#[cfg(not(unix))]
fn main() {
    eprintln!("Sales IPC host requires the generic Unix local transport");
    std::process::exit(1);
}
