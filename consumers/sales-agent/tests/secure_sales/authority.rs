//! Loopback business fixture. The resource being protected is a reservation, not a path.

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use leveler_engine_core::tool_host::{
    Access, AdmittedCall, ResourceAction, ToolAuthority, ToolExecution,
};
use leveler_model::{ToolCall, ToolDefinition};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub const TOOL: &str = "reserve_sale";
pub const ORDER_ID: &str = "ORDER-R5-TEST-01";
pub const QUANTITY: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reservation {
    pub order_id: String,
    pub quantity: u32,
}

impl Reservation {
    pub fn expected() -> Self {
        Self {
            order_id: ORDER_ID.into(),
            quantity: QUANTITY,
        }
    }

    fn from_call(call: &ToolCall) -> Result<Self, String> {
        if call.name != TOOL {
            return Err("sales tool is not registered".into());
        }
        let request: Self = serde_json::from_value(call.arguments.clone())
            .map_err(|_| "invalid reservation request")?;
        if request != Self::expected() {
            return Err("reservation is outside the fixture's business scope".into());
        }
        Ok(request)
    }

    fn resource(&self) -> ResourceAction {
        ResourceAction {
            version: 1,
            authority: "test.sales.reservations".into(),
            resource: self.order_id.clone(),
            action: "reserve".into(),
            generation: 1,
            access: Access::Write,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub operation_id: String,
    pub reservation: Reservation,
    pub generation: u64,
}

pub struct ReservationAuthority {
    pub addr: SocketAddr,
}

#[async_trait]
impl ToolAuthority for ReservationAuthority {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: TOOL.into(),
            description: "Reserve units for one approved synthetic sales order.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "order_id": { "type": "string" },
                    "quantity": { "type": "integer", "minimum": 1 },
                },
                "required": ["order_id", "quantity"],
                "additionalProperties": false,
            }),
        }]
    }

    async fn resolve(&self, call: &ToolCall) -> Result<ResourceAction, String> {
        Ok(Reservation::from_call(call)?.resource())
    }

    async fn invoke(
        &self,
        call: AdmittedCall<'_>,
        cancellation: CancellationToken,
    ) -> ToolExecution {
        let Ok(reservation) = Reservation::from_call(call.call()) else {
            return ToolExecution::NoEffect {
                content: "invalid reservation".into(),
            };
        };
        let expected = reservation.resource();
        let actual = call.resource();
        if actual.version != expected.version
            || actual.authority != expected.authority
            || actual.resource != expected.resource
            || actual.action != expected.action
            || actual.generation != expected.generation
            || !matches!(actual.access, Access::Write)
        {
            return ToolExecution::NoEffect {
                content: "reservation authority changed before execution".into(),
            };
        }
        if cancellation.is_cancelled() {
            return ToolExecution::NoEffect {
                content: "reservation cancelled before sending".into(),
            };
        }
        let Ok(mut connection) = TcpStream::connect(self.addr).await else {
            return ToolExecution::NoEffect {
                content: "reservation service did not accept a connection".into(),
            };
        };
        let receipt = Receipt {
            operation_id: call.operation_id().into(),
            reservation,
            generation: actual.generation,
        };
        let mut payload = serde_json::to_vec(&receipt).unwrap();
        payload.push(b'\n');
        // A write failure may still have sent bytes. Only the service's
        // matching acknowledgement establishes the effect for the caller.
        if connection.write_all(&payload).await.is_err() {
            return ToolExecution::Unknown;
        }
        let mut response = String::new();
        let ack = BufReader::new(connection).read_line(&mut response).await;
        if !matches!(ack, Ok(bytes) if bytes > 0)
            || serde_json::from_str::<Receipt>(&response).ok().as_ref() != Some(&receipt)
        {
            return ToolExecution::Unknown;
        }
        ToolExecution::Applied {
            content: format!("RESERVATION_APPLIED {} x{}", ORDER_ID, QUANTITY),
            evidence: receipt.operation_id,
        }
    }
}

pub struct ReservationService {
    pub addr: SocketAddr,
    task: JoinHandle<()>,
}

impl ReservationService {
    pub async fn start(receipts: PathBuf, drop_ack: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            loop {
                let (connection, peer) = listener.accept().await.unwrap();
                assert!(peer.ip().is_loopback());
                let mut connection = BufReader::new(connection);
                let mut request = String::new();
                assert_ne!(connection.read_line(&mut request).await.unwrap(), 0);
                let receipt: Receipt = serde_json::from_str(&request).unwrap();
                assert_eq!(receipt.reservation, Reservation::expected());
                assert_eq!(receipt.generation, 1);
                assert!(!receipt.operation_id.trim().is_empty());
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(&receipts)
                    .unwrap();
                writeln!(file, "{}", serde_json::to_string(&receipt).unwrap()).unwrap();
                file.sync_all().unwrap();
                if !drop_ack {
                    connection
                        .get_mut()
                        .write_all(request.as_bytes())
                        .await
                        .unwrap();
                }
                // Closing after fsync models lost acknowledgement of a real
                // local effect. The independent oracle would see every replay.
            }
        });
        Self { addr, task }
    }
}

impl Drop for ReservationService {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub fn read_receipts(path: &Path) -> Vec<Receipt> {
    match std::fs::read_to_string(path) {
        Ok(text) => text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("read reserved-order receipts: {error}"),
    }
}
