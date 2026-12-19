use leveler_core::TurnId;
use leveler_engine_core::{EngineError, PersistentEngine, TurnInteraction};
use leveler_model::Message;

struct Question(tokio::sync::Notify);

#[async_trait::async_trait]
impl TurnInteraction for Question {
    type Request = bool;
    type Answer = TurnId;

    async fn ask(&self, id: &TurnId, wait: &bool) -> TurnId {
        if *wait {
            self.0.notify_one();
            std::future::pending::<()>().await;
        }
        id.clone()
    }
}

#[tokio::test]
async fn questions_bind_to_the_live_turn_and_stop_on_cancel() {
    let dir = tempfile::tempdir().unwrap();
    leveler_core::private_fs::restrict_dir(dir.path()).unwrap();
    let engine = PersistentEngine::open(dir.path()).await.unwrap();
    let session = engine.create().await.unwrap();
    let turn = engine
        .start(&session, Message::user_input("start"))
        .await
        .unwrap();
    let port = Question(tokio::sync::Notify::new());
    assert_eq!(turn.ask(&port, &false).await.unwrap(), *turn.id());
    let (answer, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(turn.ask(&port, &true), async {
            port.0.notified().await;
            assert!(turn.cancel().await.unwrap());
        })
    })
    .await
    .expect("cancel must wake a pending question");
    assert!(matches!(answer, Err(EngineError::Cancelled)));
    assert!(matches!(
        turn.ask(&port, &false).await,
        Err(EngineError::Cancelled)
    ));
}
