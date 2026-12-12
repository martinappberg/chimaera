//! A private signaling socket for one window. The socket owns the receiver
//! that keeps the driver's call alive, including during WebRTC negotiation.
use super::{
    chat_authenticate, frames, send_json, AppState, Arc, Duration, Message, Path, Response, State,
    WebSocket, WebSocketUpgrade,
};
use chimaera_agent::codex::{VoiceEvent, VoiceOffer};
use serde::Deserialize;
use tokio::time::{sleep, timeout};

#[derive(Deserialize)]
struct Offer {
    sdp: String,
    context: String,
}

pub(crate) async fn kai_voice_ws(
    ws: WebSocketUpgrade,
    Path((workspace, id)): Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> Response {
    ws.max_message_size(96 * 1024)
        .max_frame_size(96 * 1024)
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
    let bound = || {
        crate::comms::enabled(state)
            && crate::workspaces::workspace_mastermind_mode(state, workspace, id).is_some()
            && state
                .chat
                .get(id)
                .is_some_and(|info| info.alive && info.agent == "codex")
    };
    if !bound() {
        return Err("Choose Codex to use voice.".into());
    }
    let Ok(Some(Ok(Message::Text(text)))) = timeout(Duration::from_secs(5), socket.recv()).await
    else {
        return Ok(());
    };
    let offer: Offer = serde_json::from_str(&text).map_err(|_| "Invalid voice offer.")?;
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
    let (events, mut replies) = tokio::sync::mpsc::channel(2);
    let (context, receiver) = tokio::sync::watch::channel(String::new());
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
    let mut ping = tokio::time::interval(Duration::from_secs(15));
    ping.tick().await;
    let mut waiting = false;
    loop {
        tokio::select! {
            event = replies.recv() => match event {
                Some(VoiceEvent::Answer(sdp)) => {
                    let frame = frames::voice_answer(&sdp);
                    let send = send_json(socket, &frame);
                    if !matches!(timeout(Duration::from_secs(5), send).await, Ok(Ok(()))) {
                        return Ok(());
                    }
                }
                Some(VoiceEvent::Error(reason)) => return Err(reason),
                None => return Ok(()),
            },
            frame = socket.recv() => match frame {
                Some(Ok(Message::Text(text))) if text.len() <= 16384 => {
                    context.send_replace(text.to_string());
                }
                Some(Ok(Message::Pong(_))) => waiting = false,
                Some(Ok(Message::Ping(_))) => (),
                _ => return Ok(()),
            },
            _ = ping.tick() => {
                if waiting || !bound() { return Ok(()); }
                state.chat.touch(id);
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
                "error",
                "Voice unavailable",
                frames::error("Voice is already active."),
            ),
        ],
    );
}
