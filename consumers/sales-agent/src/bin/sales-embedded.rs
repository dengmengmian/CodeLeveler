use leveler_engine_core::host::HostHandler;
use sales_agent_consumer::{
    runtime_sales::{PublicationAck, build_sales_runtime},
    sales_control::{Settings, embedded, json_lines},
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::parse()?;
    let ack = if settings.hold_ack {
        PublicationAck::Hold
    } else {
        PublicationAck::Deliver
    };
    let host = build_sales_runtime(&settings.state(), ack).await?;
    host.start().await?;
    let result = json_lines(async |control| embedded(&host, control).await).await;
    host.shutdown().await?;
    Ok(result?)
}
