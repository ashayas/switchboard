//! Port of client.go: requests to the client (clipboard, dialogs, notifications, badge).

use crate::ops::Op;
use crate::session::{PendingRequest, Session};
use crate::types::*;
use caution_wire::{ClientRequest, Request, REPLY_UNSUPPORTED};
use serde_json::Value;

impl FileDialog {
    fn request(&self, kind: Request) -> ClientRequest {
        ClientRequest {
            kind,
            title: self.title.clone(),
            name: self.name.clone(),
            types: self.types.clone(),
            folders: self.folders,
            multiple: self.multiple,
            ..Default::default()
        }
    }
}

impl Session {
    pub fn read_clipboard(&self, f: impl FnOnce(String) + 'static) {
        self.client_request(ClientRequest { kind: Request::Clipboard, ..Default::default() }, Some(Box::new(move |r| {
            f(r.ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default())
        })));
    }
    pub fn open_url(&self, url: impl Into<String>) {
        self.client_request(ClientRequest { kind: Request::OpenURL, text: url.into(), ..Default::default() }, None);
    }
    pub fn notify(&self, title: impl Into<String>, body: impl Into<String>) {
        self.client_request(
            ClientRequest { kind: Request::Notify, title: title.into(), text: body.into(), ..Default::default() },
            None,
        );
    }
    pub fn open_dialog(&self, d: FileDialog, f: impl FnOnce(Result<Vec<String>, Error>) + 'static) {
        self.client_request(d.request(Request::OpenDialog), Some(Box::new(move |r| {
            f(r.map(|v| {
                v.as_array()
                    .map(|a| a.iter().filter_map(|p| p.as_str()).filter(|p| !p.is_empty()).map(String::from).collect())
                    .unwrap_or_default()
            }))
        })));
    }
    pub fn save_dialog(&self, d: FileDialog, f: impl FnOnce(Result<String, Error>) + 'static) {
        self.client_request(d.request(Request::SaveDialog), Some(Box::new(move |r| {
            f(r.map(|v| v.as_str().unwrap_or("").to_string()))
        })));
    }
    pub fn set_badge(&self, text: impl Into<String>) {
        let text = text.into();
        self.0.st.borrow_mut().badge = text.clone();
        // queued while disconnected too, so the seq moves and a resume remounts with the badge
        if self.mounted() {
            self.push_op(Op::Request(ClientRequest { kind: Request::Badge, text, ..Default::default() }));
        }
    }
    pub fn reduced_motion(&self) -> bool {
        self.0.st.borrow().reduced_motion
    }
    pub fn color_scheme(&self) -> ColorScheme {
        self.0.st.borrow().scheme.clone().unwrap_or(ColorScheme::Light)
    }
    pub fn on_color_scheme(&self, f: impl Fn(ColorScheme) + 'static) {
        self.0.st.borrow_mut().on_scheme = Some(std::rc::Rc::new(f));
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn client_request(&self, mut req: ClientRequest, done: Option<Box<dyn FnOnce(Result<Value, Error>)>>) {
        let (ended, failing) = {
            let st = self.0.st.borrow();
            (st.ended, st.failing_late)
        };
        if ended {
            // a retry from inside this callback is dropped so it cannot recurse
            if let Some(done) = done {
                if !failing {
                    self.0.st.borrow_mut().failing_late = true;
                    self.safely("client reply", || done(Err(Error::Disconnected)));
                    self.0.st.borrow_mut().failing_late = false;
                }
            }
            return;
        }
        let conn = self.0.st.borrow().conn.as_ref().map(|c| c.0);
        let Some(done) = done else {
            if conn.is_some() {
                self.push_op(Op::Request(req));
            }
            return;
        };
        let id = {
            let mut st = self.0.st.borrow_mut();
            st.req_id += 1;
            let id = st.req_id;
            st.pending.insert(id, PendingRequest { conn, done });
            id
        };
        req.id = id;
        // while disconnected it waits for the next adopt to fail it, so a retry from the callback cannot spin
        if conn.is_some() {
            self.push_op(Op::Request(req));
        }
    }

    pub(crate) fn reply(&self, m: crate::session::ClientMsg) {
        let p = {
            let mut st = self.0.st.borrow_mut();
            match st.pending.get(&m.id) {
                Some(p) if p.conn == Some(m.from) => st.pending.remove(&m.id),
                _ => None,
            }
        };
        let Some(p) = p else { return };
        let r = match m.err.as_str() {
            "" => Ok(m.value),
            REPLY_UNSUPPORTED => Err(Error::Unsupported),
            e => Err(Error::Client(e.to_string())),
        };
        (p.done)(r);
    }

    pub(crate) fn drop_pending(&self) {
        let pending = std::mem::take(&mut self.0.st.borrow_mut().pending);
        for (_, p) in pending {
            self.safely("client reply", || (p.done)(Err(Error::Disconnected)));
        }
    }
}
