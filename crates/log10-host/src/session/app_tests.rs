//! How an app embeds the session without the `native` feature (wasm, or a host that polls the
//! session itself): its own Store, Model and Sleep, no tokio runtime. zenist copies this shape.

use super::{Cancel, Params, Ports, Session};
use crate::error::{Error, ModelError};
use crate::model::{Event, Item, Model, Resolve, Settings, Sleep, Stop};
use crate::prompt::Builder;
use crate::store::Store;
use crate::tools::{NoCell, Toolbox};
use log10_kernel::catalog;
use log10_kernel::entry::{Blob, Entry};
use log10_kernel::project::Request;
use log10_proto::{Seq, SessionId, TurnEnd};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use tokio::sync::mpsc::{Receiver, channel};

/// The app's journal, kept in memory and saved by the app as it likes.
#[derive(Default)]
struct Journal {
    log: RefCell<BTreeMap<SessionId, Vec<Entry>>>,
    blobs: RefCell<HashMap<Blob, Vec<u8>>>,
}

impl Store for Journal {
    async fn append(&self, s: &SessionId, e: &Entry) -> Result<Seq, Error> {
        let mut log = self.log.borrow_mut();
        let v = log.entry(s.clone()).or_default();
        v.push(e.clone());
        Ok(Seq(v.len() as u64 - 1))
    }
    async fn read(&self, s: &SessionId, from: Seq) -> Result<Vec<Entry>, Error> {
        let log = self.log.borrow();
        let all = log.get(s).map(Vec::as_slice).unwrap_or_default();
        Ok(all.iter().skip(from.0 as usize).cloned().collect())
    }
    async fn put_blob(&self, bytes: &[u8]) -> Result<Blob, Error> {
        let b = Blob::of(bytes);
        self.blobs.borrow_mut().insert(b, bytes.to_vec());
        Ok(b)
    }
    async fn get_blob(&self, b: &Blob) -> Result<Vec<u8>, Error> {
        let blobs = self.blobs.borrow();
        blobs
            .get(b)
            .cloned()
            .ok_or_else(|| Error::NotFound("blob".into()))
    }
    async fn sessions(&self) -> Result<Vec<SessionId>, Error> {
        Ok(self.log.borrow().keys().cloned().collect())
    }
}

/// The app's model. A real one encodes with `model::encode`, has the platform post it, and runs
/// the SSE bytes through `model::Decoder` (an HTTP error status goes through `model::classify`).
struct Canned;

impl Model for Canned {
    async fn send(
        &self,
        _: &Request,
        _: &Settings,
        _: Resolve<'_>,
    ) -> Result<Receiver<Item>, Error> {
        let events = [Event::Text("hello".into()), Event::Stop(Stop::EndTurn)];
        let (tx, rx) = channel(events.len());
        for e in events {
            tx.try_send(Ok(e))
                .map_err(|e| ModelError::Fatal(e.to_string()))?;
        }
        Ok(rx)
    }
}

#[test]
fn an_app_runs_a_turn_with_its_own_ports_and_no_runtime() {
    // The app's timer; here every wait is already over.
    let sleep: Sleep = Rc::new(|_| Box::pin(std::future::ready(())));
    let ports = Ports {
        store: Rc::new(Journal::default()),
        model: Rc::new(Canned),
        cell: Rc::new(NoCell),
        sleep,
    };
    let params = Params {
        settings: Settings {
            model: "m".into(),
            effort: None,
            max_output: None,
        },
        window: 32_768,
        tier_boundary: None,
    };
    let builder = Builder::app(
        "app",
        "You are the app's assistant.",
        catalog::Settings::default(),
    );
    let tools = Rc::new(Toolbox::default());
    let turn = async {
        let id = SessionId("s".into());
        let ws = "/app".to_owned();
        let env = || "<env/>".to_owned();
        let mut s = Session::open_with(id, ports, tools, builder, params, ws, env, None).await?;
        let end = s.run(Some("hi".into()), &Cancel::new()).await?;
        Ok::<_, Error>((end, s.entries().to_vec()))
    };
    // The app polls; a Pending would mean the session waits on one of the app's own futures.
    let Poll::Ready(r) = pin!(turn).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("the turn waited on nothing the app owns");
    };
    let (end, entries) = r.unwrap();
    assert_eq!(end, TurnEnd::Done);
    assert!(matches!(entries.last(), Some(Entry::Assistant { text, .. }) if text == "hello"));
}
