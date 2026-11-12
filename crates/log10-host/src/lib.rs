//! log10 host. See spec/design.md §3.1 and spec/workplan.md.
#![forbid(unsafe_code)]

#[cfg(feature = "native")]
pub mod a2a;
#[cfg(feature = "native")]
pub mod actor;
pub mod cell;
#[cfg(feature = "native")]
pub mod conductor;
#[cfg(feature = "native")]
pub mod config;
#[cfg(feature = "native")]
pub mod egress;
pub mod error;
#[cfg(feature = "native")]
pub mod local_cell;
#[cfg(feature = "native")]
pub mod mcp;
pub mod model;
pub mod prompt;
pub mod session;
pub mod store;
#[cfg(feature = "native")]
pub mod tooling;
pub mod tools;
#[cfg(feature = "native")]
pub mod transport;

#[cfg(test)]
#[cfg(feature = "native")]
mod testutil;

pub use error::{Error, ModelError};

#[cfg(test)]
#[cfg(feature = "native")]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "tests"
)]
mod tests {
    use super::*;
    use cell::{Cell, Output};
    use log10_kernel::entry::{Blob, Entry};
    use log10_kernel::project::Request;
    use log10_proto::{Seq, SessionId};
    use model::{Event, Item, Model, Settings, Stop};
    use serde_json::{Value, json};
    use std::sync::Mutex;
    use store::Store;
    use tokio::sync::mpsc::{Receiver, channel};

    #[derive(Default)]
    struct MemStore {
        log: Mutex<Vec<(SessionId, Entry)>>,
        blobs: Mutex<Vec<(Blob, Vec<u8>)>>,
    }

    impl Store for MemStore {
        async fn append(&self, s: &SessionId, e: &Entry) -> Result<Seq, Error> {
            let mut log = self.log.lock().unwrap();
            let n = log.iter().filter(|(id, _)| id == s).count();
            log.push((s.clone(), e.clone()));
            Ok(Seq(n as u64))
        }
        async fn read(&self, s: &SessionId, from: Seq) -> Result<Vec<Entry>, Error> {
            let log = self.log.lock().unwrap();
            let all = log.iter().filter(|(id, _)| id == s);
            Ok(all.skip(from.0 as usize).map(|(_, e)| e.clone()).collect())
        }
        async fn put_blob(&self, bytes: &[u8]) -> Result<Blob, Error> {
            let b = Blob::of(bytes);
            self.blobs.lock().unwrap().push((b, bytes.to_vec()));
            Ok(b)
        }
        async fn get_blob(&self, b: &Blob) -> Result<Vec<u8>, Error> {
            let blobs = self.blobs.lock().unwrap();
            let hit = blobs.iter().find(|(k, _)| k == b);
            hit.map(|(_, v)| v.clone())
                .ok_or_else(|| Error::NotFound("blob".into()))
        }
        async fn sessions(&self) -> Result<Vec<SessionId>, Error> {
            let mut ids: Vec<_> = self
                .log
                .lock()
                .unwrap()
                .iter()
                .map(|(i, _)| i.clone())
                .collect();
            ids.dedup();
            Ok(ids)
        }
    }

    struct Echo;

    impl Model for Echo {
        async fn send(
            &self,
            _: &Request,
            _: &Settings,
            _: crate::model::Resolve<'_>,
        ) -> Result<Receiver<Item>, Error> {
            let (tx, rx) = channel(4);
            tx.send(Ok(Event::Text("hi".into()))).await.unwrap();
            tx.send(Ok(Event::Stop(Stop::EndTurn))).await.unwrap();
            Ok(rx)
        }
    }

    impl Cell for Echo {
        async fn run(&self, name: &str, args: &Value) -> Result<Output, Error> {
            Ok(Output {
                model: format!("{name} {args}"),
                display: None,
                exit: Some(0),
            })
        }
        fn effect(&self, _: &str, _: &Value) -> Option<log10_kernel::policy::Effect> {
            None
        }
        async fn cancel(&self) -> Result<(), Error> {
            Ok(())
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn fakes_satisfy_the_ports() {
        let store = MemStore::default();
        let sid = SessionId("s".into());
        let blob = store.put_blob(b"x").await.unwrap();
        assert_eq!(store.get_blob(&blob).await.unwrap(), b"x");
        assert!(matches!(
            store.get_blob(&Blob::of(b"y")).await,
            Err(Error::NotFound(_))
        ));
        assert!(store.read(&sid, Seq(0)).await.unwrap().is_empty());

        let req = Request {
            system: String::new(),
            tools: vec![],
            messages: vec![],
        };
        let settings = Settings {
            model: "m".into(),
            effort: None,
            max_output: None,
        };
        let mut rx = Echo.send(&req, &settings, &|_| None).await.unwrap();
        assert_eq!(rx.recv().await, Some(Ok(Event::Text("hi".into()))));
        assert_eq!(rx.recv().await, Some(Ok(Event::Stop(Stop::EndTurn))));

        let out = Echo.run("read", &json!({"p": 1})).await.unwrap();
        assert_eq!(out.exit, Some(0));
        assert!(Echo.cancel().await.is_ok());
        assert_eq!(
            Error::from(ModelError::RateLimited { retry_after: None }).to_string(),
            "rate limited"
        );
    }
}
