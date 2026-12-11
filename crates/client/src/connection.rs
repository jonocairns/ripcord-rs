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
/// The server answers every ping, so this much silence means the socket is
/// dead, as after sleep and wake or a network change.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(45);
/// How long connecting, authenticating, and waiting for `ready` may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
type Reply = oneshot::Sender<Result<Value, Error>>;

/// Why the server closed the connection. `code` is one of `protocol::close`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseInfo {
    pub code: u16,
    pub reason: String,
}

/// Why the connection task stopped.
#[derive(Debug, Clone)]
enum Ended {
    Closed(Option<CloseInfo>),
    Protocol(String),
}

impl Ended {
    fn error(&self) -> Error {
        match self {
            Ended::Closed(info) => Error::Closed(info.clone()),
            Ended::Protocol(message) => Error::Protocol(message.clone()),
        }
    }
}

type Shared = Arc<Mutex<Option<Ended>>>;

fn ended_error(shared: &Shared) -> Option<Error> {
    shared.lock().expect("end lock").as_ref().map(Ended::error)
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
    ended: Shared,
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
        self.requests.send(request).map_err(|_| self.ended())?;
        let value = response.await.map_err(|_| self.ended())??;
        serde_json::from_value(value)
            .map_err(|e| Error::Protocol(format!("decoding the {} result: {e}", M::NAME)))
    }

    fn ended(&self) -> Error {
        ended_error(&self.ended).unwrap_or(Error::Closed(None))
    }
}

/// The connection's events after `ready`, in order.
pub struct Events {
    events: mpsc::UnboundedReceiver<EventFrame>,
    ended: Shared,
}

impl Events {
    /// The next event, or `None` once the connection has closed.
    pub async fn next(&mut self) -> Option<EventFrame> {
        self.events.recv().await
    }

    /// Why the stream ended, once [`Events::next`] has returned `None`:
    /// [`Error::Closed`] with the server's close frame, or [`Error::Protocol`]
    /// when the server sent a frame this client could not decode. [`Client`]
    /// reconnects for a fresh `ready` unless the code is `close::KICKED` or
    /// `close::BANNED`.
    ///
    /// [`Client`]: crate::Client
    pub fn ended(&self) -> Option<Error> {
        ended_error(&self.ended)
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

/// Fails with [`Error::Closed`] without a close frame when the server takes
/// longer than [`CONNECT_TIMEOUT`].
pub(crate) async fn connect(
    base_url: &str,
    token: &str,
    instance_id: Option<&str>,
) -> Result<(Connection, Ready, Events), Error> {
    let url = ws_url(base_url)?;
    let (socket, ready) =
        tokio::time::timeout(CONNECT_TIMEOUT, handshake(&url, token, instance_id))
            .await
            .map_err(|_| Error::Closed(None))??;

    let (requests_tx, requests) = mpsc::unbounded_channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    let ended: Shared = Arc::new(Mutex::new(None));
    tokio::spawn(run(socket, requests, events_tx, ended.clone()));
    Ok((
        Connection {
            requests: requests_tx,
            ended: ended.clone(),
        },
        ready,
        Events { events, ended },
    ))
}

/// Opens the socket, authenticates, and waits for `ready`.
async fn handshake(
    url: &str,
    token: &str,
    instance_id: Option<&str>,
) -> Result<(Socket, Ready), Error> {
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await?;
    socket
        .send(text(&ClientFrame::Auth {
            token: token.to_string(),
            client_instance_id: instance_id.map(str::to_string),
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
    Ok((socket, ready))
}

/// Owns the socket: writes requests and pings, routes responses to their
/// callers and events to [`Events`].
async fn run(
    mut socket: Socket,
    mut requests: mpsc::UnboundedReceiver<Request>,
    events: mpsc::UnboundedSender<EventFrame>,
    shared: Shared,
) {
    let mut pending: HashMap<u64, Reply> = HashMap::new();
    let mut next_id = 1;
    let mut ping =
        tokio::time::interval_at(tokio::time::Instant::now() + PING_INTERVAL, PING_INTERVAL);
    let silence = tokio::time::sleep(SILENCE_TIMEOUT);
    tokio::pin!(silence);
    let ended = loop {
        tokio::select! {
            // Closing would wait on the dead socket, so just drop it.
            () = &mut silence => break Ended::Closed(None),
            request = requests.recv() => {
                let Some(request) = request else {
                    let _ = socket.close(None).await;
                    break Ended::Closed(None);
                };
                let id = next_id;
                next_id += 1;
                let frame = ClientFrame::Req { id, m: request.method.to_string(), p: request.params };
                if let Err(error) = socket.send(text(&frame)).await {
                    let _ = request.reply.send(Err(error.into()));
                    break Ended::Closed(None);
                }
                pending.insert(id, request.reply);
            }
            _ = ping.tick() => {
                if socket.send(text(&ClientFrame::Ping)).await.is_err() {
                    break Ended::Closed(None);
                }
            }
            message = socket.next() => {
                silence.as_mut().reset(tokio::time::Instant::now() + SILENCE_TIMEOUT);
                match message {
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
                        // Skipping the frame would leave a gap in the event stream
                        // that the caller cannot see, so end the connection.
                        Err(error) => {
                            let _ = socket.close(None).await;
                            break Ended::Protocol(format!("undecodable server frame: {error}"));
                        }
                    },
                    Some(Ok(Message::Close(frame))) => break Ended::Closed(frame.map(close_info)),
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => break Ended::Closed(None),
                    }
            }
        }
    };
    for (_, reply) in pending.drain() {
        let _ = reply.send(Err(ended.error()));
    }
    *shared.lock().expect("end lock") = Some(ended);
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

    /// A server that sends `ready`, then the given frame, then waits.
    async fn fake_server(after_ready: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            socket.next().await; // auth
            let ready = serde_json::json!({
                "t": "ev", "seq": 1, "e": "ready",
                "d": {
                    "protocolVersion": 1,
                    "server": {"id": "s", "name": "n", "version": "1", "hasPassword": false, "allowNewUsers": true},
                    "me": {"id": 1, "identity": "a", "mustChangePassword": false, "totpEnabled": false}
                }
            });
            socket.send(Message::text(ready.to_string())).await.unwrap();
            socket.next().await; // the request
            socket.send(Message::text(after_ready)).await.unwrap();
            while socket.next().await.is_some() {}
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn an_undecodable_frame_ends_the_connection_with_a_protocol_error() {
        // A known event with a payload of the wrong shape.
        let url = fake_server(r#"{"t":"ev","seq":2,"e":"user.presence","d":{"userId":"x"}}"#).await;
        let (conn, _, mut events) = connect(&url, "token", None).await.unwrap();
        let request =
            conn.request::<ripcord_protocol::methods::TotpStatus>(ripcord_protocol::Empty {});
        assert!(matches!(request.await, Err(Error::Protocol(_))));
        assert!(events.next().await.is_none());
        assert!(matches!(events.ended(), Some(Error::Protocol(_))));
        assert!(matches!(
            conn.request::<ripcord_protocol::methods::TotpStatus>(ripcord_protocol::Empty {})
                .await,
            Err(Error::Protocol(_))
        ));
    }
}
