use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use ripcord_protocol::{
    Event, Method, Ready,
    frame::{ClientFrame, EventFrame, Outcome, ServerFrame},
};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{Message, protocol::CloseFrame},
};

use crate::Error;

/// The server closes idle connections after 60 s.
const PING_INTERVAL: Duration = Duration::from_secs(20);

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
type Reply = oneshot::Sender<Result<Value, Error>>;

/// Why the server closed the connection. `code` is one of `protocol::close`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseInfo {
    pub code: u16,
    pub reason: String,
}

struct Request {
    method: &'static str,
    params: Value,
    reply: Reply,
}

/// Sends requests on an open connection. Clones share the connection; it
/// closes when every clone is dropped.
#[derive(Clone)]
pub struct Connection {
    requests: mpsc::UnboundedSender<Request>,
    closed: Arc<Mutex<Option<CloseInfo>>>,
}

impl Connection {
    /// Sends a request and waits for its response.
    pub async fn request<M: Method>(&self, params: M::Params) -> Result<M::Output, Error> {
        let params = serde_json::to_value(params).map_err(|e| Error::Protocol(e.to_string()))?;
        let (reply, response) = oneshot::channel();
        let request = Request {
            method: M::NAME,
            params,
            reply,
        };
        self.requests.send(request).map_err(|_| self.closed())?;
        let value = response.await.map_err(|_| self.closed())??;
        serde_json::from_value(value)
            .map_err(|e| Error::Protocol(format!("decoding the {} result: {e}", M::NAME)))
    }

    fn closed(&self) -> Error {
        Error::Closed(self.closed.lock().expect("close lock").clone())
    }
}

/// The connection's events after `ready`, in order.
pub struct Events {
    events: mpsc::UnboundedReceiver<EventFrame>,
    closed: Arc<Mutex<Option<CloseInfo>>>,
}

impl Events {
    /// The next event, or `None` once the connection has closed.
    pub async fn next(&mut self) -> Option<EventFrame> {
        self.events.recv().await
    }

    /// The server's close code and reason, once the connection has closed
    /// with one.
    pub fn close_info(&self) -> Option<CloseInfo> {
        self.closed.lock().expect("close lock").clone()
    }
}

fn ws_url(base_url: &str) -> Result<String, Error> {
    let rest = if let Some(rest) = base_url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base_url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        return Err(Error::Protocol(format!("not an http(s) URL: {base_url}")));
    };
    Ok(format!("{rest}/ws"))
}

fn text(frame: &ClientFrame) -> Message {
    Message::text(serde_json::to_string(frame).expect("frames serialize"))
}

fn close_info(frame: CloseFrame) -> CloseInfo {
    CloseInfo {
        code: frame.code.into(),
        reason: frame.reason.to_string(),
    }
}

pub(crate) async fn connect(
    base_url: &str,
    token: &str,
) -> Result<(Connection, Ready, Events), Error> {
    let (mut socket, _) = tokio_tungstenite::connect_async(ws_url(base_url)?).await?;
    socket
        .send(text(&ClientFrame::Auth {
            token: token.to_string(),
        }))
        .await?;
    let ready = loop {
        match socket.next().await {
            Some(Ok(Message::Text(message))) => {
                match serde_json::from_str::<ServerFrame>(message.as_str()) {
                    Ok(ServerFrame::Ev(EventFrame {
                        event: Event::Ready(ready),
                        ..
                    })) => break *ready,
                    other => return Err(Error::Protocol(format!("expected ready, got {other:?}"))),
                }
            }
            Some(Ok(Message::Close(frame))) => return Err(Error::Closed(frame.map(close_info))),
            Some(Ok(_)) => continue,
            Some(Err(error)) => return Err(error.into()),
            None => return Err(Error::Closed(None)),
        }
    };

    let (requests_tx, requests) = mpsc::unbounded_channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    let closed = Arc::new(Mutex::new(None));
    tokio::spawn(run(socket, requests, events_tx, closed.clone()));
    Ok((
        Connection {
            requests: requests_tx,
            closed: closed.clone(),
        },
        ready,
        Events { events, closed },
    ))
}

/// Owns the socket: writes requests and pings, routes responses to their
/// callers and events to [`Events`].
async fn run(
    mut socket: Socket,
    mut requests: mpsc::UnboundedReceiver<Request>,
    events: mpsc::UnboundedSender<EventFrame>,
    closed: Arc<Mutex<Option<CloseInfo>>>,
) {
    let mut pending: HashMap<u64, Reply> = HashMap::new();
    let mut next_id = 1;
    let mut ping =
        tokio::time::interval_at(tokio::time::Instant::now() + PING_INTERVAL, PING_INTERVAL);
    let close = loop {
        tokio::select! {
            request = requests.recv() => {
                let Some(request) = request else {
                    let _ = socket.close(None).await;
                    break None;
                };
                let id = next_id;
                next_id += 1;
                let frame = ClientFrame::Req { id, m: request.method.to_string(), p: request.params };
                if let Err(error) = socket.send(text(&frame)).await {
                    let _ = request.reply.send(Err(error.into()));
                    break None;
                }
                pending.insert(id, request.reply);
            }
            _ = ping.tick() => {
                if socket.send(text(&ClientFrame::Ping)).await.is_err() {
                    break None;
                }
            }
            message = socket.next() => match message {
                Some(Ok(Message::Text(message))) => match serde_json::from_str::<ServerFrame>(message.as_str()) {
                    Ok(ServerFrame::Res(response)) => {
                        if let Some(reply) = pending.remove(&response.id) {
                            let _ = reply.send(match response.outcome {
                                Outcome::Ok(value) => Ok(value),
                                Outcome::Err(body) => Err(Error::Api(body)),
                            });
                        }
                    }
                    Ok(ServerFrame::Ev(event)) => {
                        let _ = events.send(event);
                    }
                    Ok(ServerFrame::Pong) => {}
                    Err(error) => tracing::warn!(%error, "undecodable server frame"),
                },
                Some(Ok(Message::Close(frame))) => break frame.map(close_info),
                Some(Ok(_)) => {}
                Some(Err(_)) | None => break None,
            },
        }
    };
    *closed.lock().expect("close lock") = close.clone();
    for (_, reply) in pending {
        let _ = reply.send(Err(Error::Closed(close.clone())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websocket_url_follows_the_http_scheme() {
        assert_eq!(
            ws_url("http://127.0.0.1:4991").unwrap(),
            "ws://127.0.0.1:4991/ws"
        );
        assert_eq!(
            ws_url("https://chat.example.com").unwrap(),
            "wss://chat.example.com/ws"
        );
        assert!(ws_url("chat.example.com").is_err());
    }
}
