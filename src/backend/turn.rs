use futures::Stream;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

/// A chat already has a turn running; one at a time keeps history in order.
#[derive(Debug)]
pub struct Busy;

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This chat is already answering")
    }
}

impl std::error::Error for Busy {}

/// One running turn: an append-only log of what happened (`user`, `tool`, `delta`,
/// `error`, then `done`). The turn belongs to the server, not to a connection, so any
/// number of clients can follow it, join late, or drop and come back.
pub struct Turn {
    log: Mutex<Vec<(&'static str, Value)>>,
    changed: watch::Sender<()>,
}

impl Turn {
    pub fn new() -> Self {
        Self {
            log: Mutex::new(Vec::new()),
            changed: watch::channel(()).0,
        }
    }

    pub fn push(&self, kind: &'static str, data: Value) {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).push((kind, data));
        self.changed.send_modify(|_| ());
    }

    /// Every event from `from` on: what is already logged, then new ones as they land,
    /// ending after `done`. Reconnecting with the count seen so far resumes the turn.
    pub fn follow(self: Arc<Self>, from: usize) -> impl Stream<Item = (&'static str, Value)> {
        async_stream::stream! {
            // Subscribe before reading, so an event pushed in between is never missed.
            let mut changed = self.changed.subscribe();
            let mut next = from;
            loop {
                let batch: Vec<_> = {
                    let log = self.log.lock().unwrap_or_else(|e| e.into_inner());
                    log.iter().skip(next).cloned().collect()
                };
                for (kind, data) in batch {
                    next += 1;
                    yield (kind, data.clone());
                    if kind == "done" {
                        return;
                    }
                }
                if changed.changed().await.is_err() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Turn;
    use futures::StreamExt;
    use serde_json::json;
    use std::sync::Arc;

    #[tokio::test]
    async fn a_follower_gets_the_past_then_the_live_events_and_can_resume() {
        let turn = Arc::new(Turn::new());
        turn.push("user", json!("hi"));
        turn.push("delta", json!("he"));

        // Joins late: sees what already happened, then waits for the rest.
        let late = tokio::spawn(turn.clone().follow(0).collect::<Vec<_>>());
        tokio::task::yield_now().await;
        turn.push("delta", json!("llo"));
        turn.push("done", json!(null));

        let kinds: Vec<_> = late.await.unwrap().into_iter().map(|(kind, _)| kind).collect();
        assert_eq!(kinds, ["user", "delta", "delta", "done"]);

        // Reconnects after two events: gets only the remainder.
        let rest: Vec<_> = turn.follow(2).collect().await;
        assert_eq!(rest.len(), 2);
        assert_eq!(rest[0].1, json!("llo"));
    }
}
