use crate::{ActiveTurn, EngineError, ExecutionFence};
use leveler_core::TurnId;

/// A typed exchange with a human. The authority still validates any grant.
#[async_trait::async_trait]
pub trait TurnInteraction: Send + Sync {
    type Request: Sync;
    type Answer: Send;

    async fn ask(&self, turn: &TurnId, request: &Self::Request) -> Self::Answer;
}

impl ActiveTurn<'_> {
    pub async fn ask<P: TurnInteraction + ?Sized>(
        &self,
        port: &P,
        request: &P::Request,
    ) -> Result<P::Answer, EngineError> {
        let fence = self.ownership_fence();
        let cancel = self.cancellation();
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(EngineError::Cancelled),
            result = async {
                fence.ensure_current().await.map_err(EngineError::StaleOwnership)?;
                let answer = port.ask(self.id(), request).await;
                fence.ensure_current().await.map_err(EngineError::StaleOwnership)?;
                Ok(answer)
            } => result,
        }
    }
}
