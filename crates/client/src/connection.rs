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

use crate::{
    Error,
    diagnostics::{Action, Outbox, Reason, Stage},
};
use ripcord_protocol::diagnostics::{channel, rpc_name};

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
    traceparent: String,
    params: Value,
    reply: Reply,
}

/// Sends requests on an open connection. Clones share the connection; it
/// closes when every clone is dropped.
#[derive(Clone)]
pub struct Connection {
    requests: mpsc::UnboundedSender<Request>,
    outbox: Outbox,
    ended: Shared,
}

impl Connection {
    /// Sends a request and waits for its response.
    pub async fn request<M: Method>(&self, params: M::Params) -> Result<M::Output, Error> {
        let params = serde_json::to_value(params).map_err(|e| Error::Protocol(e.to_string()))?;
        let action = Action::new(&self.outbox, rpc_name(M::NAME), channel(M::NAME, &params));
        self.request_with::<M>(params, &action).await
    }

    pub(crate) async fn request_with<M: Method>(
        &self,
        params: Value,
        action: &Action,
    ) -> Result<M::Output, Error> {
        let quiet = matches!(M::NAME, "messages.typing" | "voice.updateState");
        if !quiet {
            action.stage(Stage::Request, Reason::Ok);
        }
        let result = self.exchange::<M>(params, action.traceparent()).await;
        if !quiet || result.is_err() {
            action.result(Stage::Acknowledge, &result);
        }
        result
    }

    async fn exchange<M: Method>(
        &self,
        params: Value,
        traceparent: String,
    ) -> Result<M::Output, Error> {
        let (reply, response) = oneshot::channel();
        let request = Request {
            method: M::NAME,
            traceparent,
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
    action: &Action,
) -> Result<(Connection, Ready, Events), Error> {
    let origin = crate::signal_origin(base_url)
        .ok_or_else(|| Error::Protocol("Enter a trusted HTTPS server address.".into()))?;
    open(&format!("{origin}/ws"), token, instance_id, action).await
}

async fn open(
    url: &str,
    token: &str,
    instance_id: Option<&str>,
    action: &Action,
) -> Result<(Connection, Ready, Events), Error> {
    let mut stage = Stage::Connect;
    let result = tokio::time::timeout(
        CONNECT_TIMEOUT,
        handshake(url, token, instance_id, action, &mut stage),
    )
    .await;
    let (socket, ready) = match result {
        Ok(Ok(opened)) => opened,
        Ok(Err(e)) => {
            action.stage(stage, crate::diagnostics::reason(&e));
            return Err(e);
        }
        Err(_) => {
            action.stage(stage, Reason::Timeout);
            return Err(Error::Closed(None));
        }
    };
    let outbox = action.outbox().clone();
    if !outbox.bind(&ready.server.id, ready.me.id) {
        return Err(Error::Closed(Some(CloseInfo {
            code: ripcord_protocol::close::KICKED,
            reason: "Account or server changed".into(),
        })));
    }
    action.stage(Stage::InitialState, Reason::Ok);

    let (requests_tx, requests) = mpsc::unbounded_channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    let ended: Shared = Arc::new(Mutex::new(None));
    tokio::spawn(run(
        socket,
        requests,
        events_tx,
        ended.clone(),
        outbox.clone(),
    ));
    Ok((
        Connection {
            requests: requests_tx,
            outbox,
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
    action: &Action,
    stage: &mut Stage,
) -> Result<(Socket, Ready), Error> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = url.into_client_request()?;
    request
        .headers_mut()
        .insert("traceparent", action.traceparent().parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await?;
    action.stage(Stage::Connect, Reason::Ok);
    *stage = Stage::Authenticate;
    socket
        .send(text(&ClientFrame::Auth {
            token: token.to_string(),
            client_instance_id: instance_id.map(str::to_string),
        }))
        .await?;
    *stage = Stage::InitialState;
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
            Some(Ok(Message::Close(frame))) => {
                *stage = Stage::Authenticate;
                return Err(Error::Closed(frame.map(close_info)));
            }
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
    mut socket: WebSocketStream<impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>,
    mut requests: mpsc::UnboundedReceiver<Request>,
    events: mpsc::UnboundedSender<EventFrame>,
    shared: Shared,
    outbox: Outbox,
) {
    let mut pending: HashMap<u64, Reply> = HashMap::new();
    let mut next_id = 1;
    let mut ping =
        tokio::time::interval_at(tokio::time::Instant::now() + PING_INTERVAL, PING_INTERVAL);
    let silence = tokio::time::sleep(SILENCE_TIMEOUT);
    let period = Duration::from_millis(350);
    let mut batch_id = 0u64;
    let mut waiting = None;
    let mut flush = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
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
                let frame = ClientFrame::Req { id, m: request.method.to_string(), p: request.params, traceparent: Some(request.traceparent) };
                if let Err(error) = socket.send(text(&frame)).await {
                    let _ = request.reply.send(Err(error.into()));
                    break Ended::Closed(None);
                }
                pending.insert(id, request.reply);
            }
            _ = flush.tick() => {
                if let Some(deadline) = waiting {
                    if tokio::time::Instant::now() < deadline { continue; }
                    outbox.finish(false);
                    waiting = None;
                }
                if let Some(batch) = outbox.batch() {
                    batch_id += 1;
                    // The control frame follows the batch on the same stream.
                    // Only a matching pong retires it. Backpressure must never
                    // end a chat session or block reading for another tick.
                    let attempt = async {
                        socket.feed(Message::text(batch)).await?;
                        socket.send(Message::Ping(batch_id.to_be_bytes().to_vec().into())).await
                    };
                    match tokio::time::timeout(Duration::from_millis(25), attempt).await {
                        Ok(Ok(())) => waiting = Some(tokio::time::Instant::now() + SILENCE_TIMEOUT),
                        Ok(Err(_)) => break Ended::Closed(None),
                        Err(_) => outbox.finish(false),
                    }
                }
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
                    Some(Ok(Message::Pong(data))) if waiting.is_some() && data[..] == batch_id.to_be_bytes() => {
                        outbox.finish(true);
                        waiting = None;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => break Ended::Closed(None),
                    }
            }
        }
    };
    outbox.finish(false);
    for (_, reply) in pending.drain() {
        let _ = reply.send(Err(ended.error()));
    }
    *shared.lock().expect("end lock") = Some(ended);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn diagnostic_backpressure_does_not_disconnect_chat() {
        use tokio_tungstenite::tungstenite::protocol::Role;
        let (client, peer) = tokio::io::duplex(64);
        let socket = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let mut server = WebSocketStream::from_raw_socket(peer, Role::Server, None).await;
        let (tx, rx) = mpsc::unbounded_channel();
        let (events, _incoming) = mpsc::unbounded_channel();
        let outbox = Outbox::default();
        assert!(outbox.bind("server", 1));
        let action = Action::new(&outbox, "messages.send", Some(3));
        action.stage(Stage::Request, Reason::Ok);
        let task = tokio::spawn(run(socket, rx, events, Shared::default(), outbox));

        // Block the first batch for longer than the old two-second write
        // timeout, then let the same connection send and acknowledge chat.
        tokio::time::sleep(Duration::from_millis(2600)).await;
        let (reply, response) = oneshot::channel();
        tx.send(Request {
            method: "messages.send",
            traceparent: action.traceparent(),
            params: serde_json::json!({"channelId":3,"content":"test","files":[]}),
            reply,
        })
        .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut stalled = false;
            while let Some(message) = server.next().await {
                let Message::Text(text) = message.unwrap() else {
                    continue;
                };
                let frame: Value = serde_json::from_str(&text).unwrap();
                if frame["t"] == "diagnostics" {
                    stalled = true;
                    continue;
                }
                assert!(stalled);
                assert_eq!(frame["m"], "messages.send");
                let ack = serde_json::json!({"t":"res","id":frame["id"],"ok":true});
                server.send(Message::text(ack.to_string())).await.unwrap();
                break;
            }
            assert_eq!(response.await.unwrap().unwrap(), Value::Bool(true));
        })
        .await
        .unwrap();
        drop(server);
        task.await.unwrap();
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
        format!("ws://{addr}/ws")
    }

    #[tokio::test]
    async fn an_undecodable_frame_ends_the_connection_with_a_protocol_error() {
        // A known event with a payload of the wrong shape.
        let url = fake_server(r#"{"t":"ev","seq":2,"e":"user.presence","d":{"userId":"x"}}"#).await;
        let (conn, _, mut events) = open(&url, "token", None, &Action::local("connect"))
            .await
            .unwrap();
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
