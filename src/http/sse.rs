//! Server-sent events for one `tools/call` that asked for progress.
//!
//! The response body owns the pending call, so closing the request drops it:
//! that cancels a sessionless call, while a session call is only a handle to
//! its own task and keeps running.
use axum::{
    body::Body,
    http::header,
    response::{IntoResponse, Response},
};
use serde_json::Value;
use std::{
    future::Future,
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, ReadBuf},
    sync::mpsc::UnboundedReceiver,
};
use tokio_util::io::ReaderStream;

/// The final response, or `None` when the call was cancelled.
pub(super) type Pending = Pin<Box<dyn Future<Output = Option<Value>> + Send>>;

struct Events {
    call: Option<Pending>,
    notifications: UnboundedReceiver<Value>,
    buffer: Vec<u8>,
    sent: usize,
}

impl Events {
    fn queue(&mut self, message: &Value) {
        self.buffer = format!("event: message\ndata: {message}\n\n").into_bytes();
        self.sent = 0;
    }
}

impl AsyncRead for Events {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            if this.sent < this.buffer.len() {
                let count = out.remaining().min(this.buffer.len() - this.sent);
                out.put_slice(&this.buffer[this.sent..this.sent + count]);
                this.sent += count;
                return Poll::Ready(Ok(()));
            }
            // Nothing is added once the call is over: end of stream.
            let Some(call) = this.call.as_mut() else {
                return Poll::Ready(Ok(()));
            };
            if let Poll::Ready(Some(message)) = this.notifications.poll_recv(cx) {
                this.queue(&message);
                continue;
            }
            // Polling the call may emit a notification; its waker is already
            // registered above, so the next poll delivers it.
            let Poll::Ready(response) = call.as_mut().poll(cx) else {
                return Poll::Pending;
            };
            this.call = None;
            if let Some(response) = response {
                this.queue(&response);
            }
        }
    }
}

pub(super) fn response(call: Pending, notifications: UnboundedReceiver<Value>) -> Response {
    let events = Events {
        call: Some(call),
        notifications,
        buffer: Vec::new(),
        sent: 0,
    };
    (
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        Body::from_stream(ReaderStream::new(events)),
    )
        .into_response()
}
