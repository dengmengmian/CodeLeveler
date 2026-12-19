//! Durable, synthetic Sales records owned by the consumer.

use std::io;
use std::path::{Path, PathBuf};

use leveler_core::{SessionId, TurnId};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::fs;
use tokio::io::AsyncWriteExt;

use crate::{dataset, oracle};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Destination {
    Finance,
    Operations,
}

impl Destination {
    pub const OPTIONS: [&'static str; 2] = ["finance", "operations"];

    pub fn from_answer(answer: &str) -> Option<Self> {
        match answer {
            "finance" => Some(Self::Finance),
            "operations" => Some(Self::Operations),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Edition {
    Preview,
    Final,
}

impl Edition {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Preview => "preview",
            Self::Final => "final",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Audit {
    pub edition: Edition,
    pub destination: Destination,
    pub total_cents: i64,
    pub east_cents: i64,
    pub west_cents: i64,
    pub excluded_ids: Vec<String>,
    pub review_code: String,
}

impl Audit {
    pub fn validate(&self, destination: Destination) -> bool {
        self.destination == destination
            && verified_figures(
                self.total_cents,
                self.east_cents,
                self.west_cents,
                &self.excluded_ids,
            )
            && valid_review_code(&self.review_code)
    }
}

pub(crate) fn verified_figures(total: i64, east: i64, west: i64, excluded: &[String]) -> bool {
    let (summary, validation) = oracle(&dataset());
    let mut expected = [
        validation.duplicate_id,
        validation.missing_region,
        validation.negative_revenue,
    ]
    .concat();
    expected.sort();
    total == summary.total_revenue_cents
        && east == summary.regions["east"].closed_revenue_cents
        && west == summary.regions["west"].closed_revenue_cents
        && excluded == expected
}

pub(crate) fn valid_review_code(code: &str) -> bool {
    (3..=40).contains(&code.len())
        && code
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'-')
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AuditReceipt {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub operation_id: String,
    pub audit: Audit,
}

#[derive(Clone)]
pub struct AuditStore {
    root: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("the sales record could not be created")]
    BeforeWrite(#[source] io::Error),
    #[error("the sales record acknowledgement is unavailable")]
    Unknown(#[source] io::Error),
}

impl AuditStore {
    pub async fn open(root: &Path) -> io::Result<Self> {
        fs::create_dir_all(root).await?;
        Ok(Self {
            root: fs::canonicalize(root).await?,
        })
    }

    pub async fn destination(&self, session: &SessionId) -> io::Result<Option<Destination>> {
        let path = self.dir(session)?.join("destination.json");
        read_record(&path).await
    }

    pub async fn choose(
        &self,
        session: &SessionId,
        destination: Destination,
    ) -> Result<(), WriteError> {
        let path = self
            .dir(session)
            .map_err(WriteError::BeforeWrite)?
            .join("destination.json");
        write_record(&path, &destination).await
    }

    pub async fn receipt(
        &self,
        session: &SessionId,
        edition: Edition,
    ) -> io::Result<Option<AuditReceipt>> {
        let path = self
            .dir(session)?
            .join(format!("{}.json", edition.as_str()));
        read_record(&path).await
    }

    pub async fn publish(&self, receipt: &AuditReceipt) -> Result<(), WriteError> {
        let directory = self
            .dir(&receipt.session_id)
            .map_err(WriteError::BeforeWrite)?;
        write_record(
            &directory.join(format!("{}.json", receipt.audit.edition.as_str())),
            receipt,
        )
        .await
    }

    pub async fn witness_publication_hold(&self, receipt: &AuditReceipt) -> Result<(), WriteError> {
        let directory = self
            .dir(&receipt.session_id)
            .map_err(WriteError::BeforeWrite)?;
        write_record(
            &directory.join("publication-hold.json"),
            &receipt.operation_id,
        )
        .await
    }

    fn dir(&self, session: &SessionId) -> io::Result<PathBuf> {
        let id = session.as_str();
        if id.len() != 36
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid sales session identity",
            ));
        }
        Ok(self.root.join(id))
    }
}

async fn read_record<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match fs::read(path).await {
        Ok(body) => serde_json::from_slice(&body)
            .map(Some)
            .map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

async fn write_record(path: &Path, value: &impl Serialize) -> Result<(), WriteError> {
    let dir = path
        .parent()
        .expect("record path belongs to a Sales directory");
    let payload = serde_json::to_vec(value)
        .map_err(|error| WriteError::BeforeWrite(io::Error::other(error)))?;
    fs::create_dir_all(dir)
        .await
        .map_err(WriteError::BeforeWrite)?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await
        .map_err(WriteError::BeforeWrite)?;
    file.write_all(&payload)
        .await
        .map_err(WriteError::Unknown)?;
    file.sync_all().await.map_err(WriteError::Unknown)?;
    let parent = fs::File::open(dir).await.map_err(WriteError::Unknown)?;
    parent.sync_all().await.map_err(WriteError::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn settled_audit_is_scoped_and_cannot_be_written_twice() {
        let tmp = tempfile::tempdir().unwrap();
        let store = AuditStore::open(tmp.path()).await.unwrap();
        let session = SessionId::generate();
        let foreign = SessionId::generate();
        let receipt = AuditReceipt {
            session_id: session.clone(),
            turn_id: TurnId::generate(),
            operation_id: "one-audit".into(),
            audit: Audit {
                edition: Edition::Final,
                destination: Destination::Operations,
                total_cents: 1_410_000,
                east_cents: 850_000,
                west_cents: 560_000,
                excluded_ids: vec!["S-1004".into(), "S-1005".into(), "S-1007".into()],
                review_code: "SALES-912".into(),
            },
        };
        assert!(receipt.audit.validate(Destination::Operations));
        assert!(!receipt.audit.validate(Destination::Finance));
        assert_eq!(store.destination(&session).await.unwrap(), None);
        store
            .choose(&session, Destination::Operations)
            .await
            .unwrap();
        store.publish(&receipt).await.unwrap();
        let reopened = AuditStore::open(tmp.path()).await.unwrap();
        assert_eq!(
            reopened.destination(&session).await.unwrap(),
            Some(Destination::Operations)
        );
        assert_eq!(
            reopened.receipt(&session, Edition::Final).await.unwrap(),
            Some(receipt.clone())
        );
        assert_eq!(
            reopened.receipt(&foreign, Edition::Final).await.unwrap(),
            None
        );
        assert!(
            matches!(reopened.publish(&receipt).await, Err(WriteError::BeforeWrite(error))
            if error.kind() == io::ErrorKind::AlreadyExists)
        );
    }
}
