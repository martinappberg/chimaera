//! Kai's private window socket. A text window only answers view requests.
//! A voice window also owns the receiver that keeps WebRTC alive.
use super::{
    chat_authenticate, frames, send_json, AppState, Arc, Duration, Message, Path, Response, State,
    WebSocket, WebSocketUpgrade,
};
use chimaera_agent::codex::{VoiceEvent, VoiceOffer};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{sleep, timeout};

#[derive(Deserialize)]
#[serde(untagged)]
enum Handshake {
    Voice(Offer),
    ViewOnly(ViewOnly),
}

#[derive(Deserialize)]
enum ViewOnly {
    #[serde(rename = "view")]
    View,
}

#[derive(Deserialize)]
struct Offer {
    sdp: String,
    context: String,
    #[serde(default)]
    view: bool,
}

const MAX_VIEW: usize = 1024 * 1024;

#[derive(Deserialize)]
pub(crate) struct View {
    request: u32,
    pub(crate) context: String,
    pub(crate) jpeg: Option<String>,
}

pub(crate) type ViewSender = mpsc::Sender<(bool, oneshot::Sender<View>)>;

// Avoid keeping selections in server state. Ask the initiating window at
// tool time. No window (including older clients) means the normal digest.
pub(crate) async fn current_view(state: &AppState, id: &str, pixels: bool) -> Option<View> {
    let (reply, rx) = oneshot::channel();
    crate::lock(&state.kai_views)
        .get(id)?
        .try_send((pixels, reply))
        .ok()?;
    timeout(Duration::from_secs(2), rx).await.ok()?.ok()
}

struct Registration<'a> {
    state: &'a AppState,
    id: &'a str,
    sender: ViewSender,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let mut views = crate::lock(&self.state.kai_views);
        if views
            .get(self.id)
            .is_some_and(|v| v.same_channel(&self.sender))
        {
            views.remove(self.id);
        }
    }
}

fn parse_view(bytes: &[u8], request: u32) -> Option<View> {
    use base64::Engine as _;
    let view: View = serde_json::from_slice(bytes).ok()?;
    if view.request != request || view.context.len() > 16384 {
        return None;
    }
    if let Some(jpeg) = &view.jpeg {
        let data = base64::engine::general_purpose::STANDARD
            .decode(jpeg)
            .ok()?;
        if !data.starts_with(&[0xff, 0xd8, 0xff]) || !data.ends_with(&[0xff, 0xd9]) {
            return None;
        }
    }
    Some(view)
}

pub(crate) async fn kai_voice_ws(
    ws: WebSocketUpgrade,
    Path((workspace, id)): Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> Response {
    ws.max_message_size(MAX_VIEW)
        .max_frame_size(MAX_VIEW)
        .on_upgrade(move |mut socket| async move {
            if chat_authenticate(&mut socket, &state).await.is_none() {
                return;
            }
            if let Err(reason) = signal(&mut socket, &state, &workspace, &id).await {
                let _ = timeout(
                    Duration::from_secs(2),
                    send_json(&mut socket, &frames::error(&reason)),
                )
                .await;
            }
        })
}

async fn signal(
    socket: &mut WebSocket,
    state: &AppState,
    workspace: &str,
    id: &str,
) -> Result<(), String> {
    let Ok(Some(Ok(Message::Text(text)))) = timeout(Duration::from_secs(5), socket.recv()).await
    else {
        return Ok(());
    };
    if text.len() > 96 * 1024 {
        return Err("Invalid voice offer.".into());
    }
    let handshake: Handshake = serde_json::from_str(&text).map_err(|_| "Invalid kai handshake.")?;
    let voice = matches!(handshake, Handshake::Voice(_));
    let bound = || {
        crate::comms::enabled(state)
            && crate::workspaces::workspace_mastermind_mode(state, workspace, id).is_some()
            && state
                .chat
                .get(id)
                .is_some_and(|info| info.alive && (!voice || info.agent == "codex"))
    };
    if !bound() {
        return Err("Kai is unavailable for this window.".into());
    }
    let (events, mut replies) = mpsc::channel(2);
    let (context, receiver) = tokio::sync::watch::channel(String::new());
    let mut wants_view = false;
    if let Handshake::Voice(offer) = handshake {
        wants_view = offer.view;
        if !offer.sdp.starts_with("v=0") || offer.sdp.len() > 65536 || offer.context.len() > 16384 {
            return Err("Invalid voice offer.".into());
        }
        if state.chat.is_asleep(id) {
            state.chat.wake(id);
            timeout(Duration::from_secs(12), async {
                while state.chat.is_asleep(id) {
                    sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .map_err(|_| "kai is waking up. Try again in a moment.")?;
        }
        if !bound() {
            return Ok(());
        }
        state.chat.touch(id);
        context.send_replace(offer.context);
        state
            .chat
            .start_voice(
                id,
                VoiceOffer {
                    sdp: offer.sdp,
                    context: receiver,
                    events,
                },
            )
            .map_err(|e| e.to_string())?;
    }
    let mut ping = tokio::time::interval(Duration::from_secs(15));
    ping.tick().await;
    let mut waiting = false;
    let (sender, mut requests) = mpsc::channel(1);
    let register = || {
        crate::lock(&state.kai_views).insert(id.to_owned(), sender.clone());
        Registration {
            state,
            id,
            sender: sender.clone(),
        }
    };
    let mut registration = (!voice).then(register);
    let mut serial = 0u32;
    let mut pending: Option<oneshot::Sender<View>> = None;
    loop {
        tokio::select! {
            event = replies.recv(), if voice => match event {
                Some(VoiceEvent::Answer(sdp)) => {
                    if wants_view && bound() {
                        registration = Some(register());
                    }
                    let frame = frames::voice_answer(&sdp);
                    let send = send_json(socket, &frame);
                    if !matches!(timeout(Duration::from_secs(5), send).await, Ok(Ok(()))) {
                        return Ok(());
                    }
                }
                Some(VoiceEvent::Error(reason)) => return Err(reason),
                None => return Ok(()),
            },
            Some((pixels, reply)) = requests.recv(), if registration.is_some() => {
                if !bound() { return Ok(()); }
                if reply.is_closed() || pending.as_ref().is_some_and(|p| !p.is_closed()) {
                    continue;
                }
                serial = serial.wrapping_add(1);
                let frame = frames::voice_view(serial, pixels);
                if !matches!(timeout(Duration::from_secs(2), send_json(socket, &frame)).await, Ok(Ok(()))) {
                    return Ok(());
                }
                pending = Some(reply);
            },
            frame = socket.recv() => match frame {
                Some(Ok(Message::Text(text))) if voice && text.len() <= 16384 => {
                    context.send_replace(text.to_string());
                }
                // A late answer must not be mistaken for a newer request or
                // passed through appendText as a spoken turn.
                Some(Ok(Message::Binary(bytes))) if registration.is_some() => {
                    if pending.is_some() && bound() {
                        if let Some(view) = parse_view(&bytes, serial) {
                            if let Some(reply) = pending.take() {
                                let _ = reply.send(view);
                            }
                        }
                    }
                }
                Some(Ok(Message::Pong(_))) => waiting = false,
                Some(Ok(Message::Ping(_))) => (),
                _ => return Ok(()),
            },
            _ = ping.tick() => {
                if waiting || !bound() { return Ok(()); }
                if voice { state.chat.touch(id); }
                waiting = true;
                let send = socket.send(Message::Ping(Default::default()));
                if !matches!(timeout(Duration::from_secs(3), send).await, Ok(Ok(()))) {
                    return Ok(());
                }
            }
        }
    }
}

#[test]
fn kai_voice_text_window_requires_explicit_view_handshake() {
    assert!(matches!(
        serde_json::from_str::<Handshake>(r#""view""#),
        Ok(Handshake::ViewOnly(_))
    ));
    assert!(matches!(
        serde_json::from_str::<Handshake>(r#"{"sdp":"v=0","context":"kai","view":true}"#),
        Ok(Handshake::Voice(Offer { view: true, .. }))
    ));
    assert!(serde_json::from_str::<Handshake>(r#"{"view":true}"#).is_err());
}

#[test]
fn kai_voice_socket_fixture() {
    use chimaera_wire_fixtures::{case, pin};
    pin(
        "kai-voice",
        "crates/chimaera-server/src/ws/kai_voice.rs",
        "Private signaling for kai voice.",
        vec![
            case(
                "answer",
                "WebRTC answer for this window",
                frames::voice_answer("v=0\r\n"),
            ),
            case(
                "view",
                "Ask the voice window for the current selection or focused view",
                frames::voice_view(1, true),
            ),
            case(
                "error",
                "Voice unavailable",
                frames::error("Voice is already active."),
            ),
        ],
    );
}

#[test]
fn kai_voice_view_is_bounded_and_correlated() {
    let bytes = br#"{"request":2,"context":"selected in paper.pdf","jpeg":"/9j/2Q=="}"#;
    assert!(parse_view(bytes, 1).is_none());
    assert!(parse_view(bytes, 2).is_some());
    assert!(parse_view(br#"{"request":2,"context":"","jpeg":"invalid"}"#, 2).is_none());
    let big = serde_json::json!({"request":2,"context":"x".repeat(16385)});
    assert!(parse_view(big.to_string().as_bytes(), 2).is_none());
}
