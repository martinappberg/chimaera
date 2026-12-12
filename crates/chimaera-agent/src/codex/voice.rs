//! Only signaling crosses the driver. WebRTC carries audio directly between
//! the initiating window and Codex. No SDP or audio belongs in the journal.
use super::{CodexMapper, DriverStep};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

pub struct VoiceOffer {
    pub sdp: String,
    pub context: watch::Receiver<String>,
    pub events: mpsc::Sender<VoiceEvent>,
}

pub enum VoiceEvent {
    Answer(String),
    Error(String),
}

impl VoiceOffer {
    pub(crate) fn reject(self, reason: &str) {
        let _ = self.events.try_send(VoiceEvent::Error(reason.to_owned()));
    }
}

pub(super) struct Call {
    start: u64,
    context_rpc: Option<u64>,
    connected: bool,
    context: watch::Receiver<String>,
    events: mpsc::Sender<VoiceEvent>,
}

impl CodexMapper {
    pub(super) fn start_voice(&mut self, offer: VoiceOffer) -> DriverStep {
        let mut step = DriverStep::default();
        if offer.events.is_closed() {
            return step;
        }
        if self.voice.is_some() {
            offer.reject("Voice is already active.");
            return step;
        }
        let id = self.rpc_id();
        step.outbound.push(json!({
            "id": id, "method": "thread/realtime/start",
            "params": {"threadId":self.thread_id, "version":"v3", "outputModality":"audio",
                "transport":{"type":"webrtc","sdp":offer.sdp}}
        }));
        self.voice = Some(Call {
            start: id,
            context_rpc: None,
            connected: false,
            context: offer.context,
            events: offer.events,
        });
        step
    }

    fn end_voice(&mut self, step: &mut DriverStep, reason: Option<&str>) {
        let Some(call) = self.voice.take() else {
            return;
        };
        if let Some(reason) = reason {
            let _ = call.events.try_send(VoiceEvent::Error(reason.to_owned()));
        }
        step.outbound
            .push(json!({"id":self.rpc_id(), "method":"thread/realtime/stop",
            "params":{"threadId":self.thread_id}}));
    }

    pub(super) fn voice_frame(
        &mut self,
        frame: &Value,
        method: &str,
        step: &mut DriverStep,
    ) -> bool {
        let Some(call) = self.voice.as_mut() else {
            return false;
        };
        if method.is_empty() {
            let Some(id) = frame["id"].as_u64() else {
                return false;
            };
            if call.start != id && call.context_rpc != Some(id) {
                return false;
            }
            if !frame["error"].is_null() {
                self.end_voice(step, Some("Codex couldn't set up voice for this session."));
            } else if call.context_rpc == Some(id) {
                call.context_rpc = None;
            }
            return true;
        }
        let params = &frame["params"];
        if !method.starts_with("thread/realtime/")
            || frame.get("id").is_some()
            || params["threadId"] != self.thread_id
        {
            return false;
        }
        match method {
            "thread/realtime/sdp" if !call.connected => {
                if let Some(sdp) = params["sdp"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 65536)
                {
                    call.connected = true;
                    let _ = call.events.try_send(VoiceEvent::Answer(sdp.to_owned()));
                } else {
                    self.end_voice(step, Some("Codex returned an invalid voice connection."));
                }
            }
            "thread/realtime/closed" => self.voice = None,
            "thread/realtime/error" => self.end_voice(
                step,
                Some("Codex voice is unavailable. Check your connection and Codex account."),
            ),
            _ => {}
        }
        true
    }

    pub(super) fn voice_tick(&mut self, step: &mut DriverStep) {
        let Some(call) = self.voice.as_mut() else {
            return;
        };
        if call.events.is_closed() {
            self.end_voice(step, None);
        } else if call.connected
            && call.context_rpc.is_none()
            && call.context.has_changed().unwrap_or(false)
        {
            // Collapse navigation bursts to the newest view. A file or
            // selection must never acquire the developer instruction role.
            let text = call.context.borrow_and_update().clone();
            let id = self.rpc_id();
            self.voice.as_mut().unwrap().context_rpc = Some(id);
            step.outbound
                .push(json!({"id":id,"method":"thread/realtime/appendText",
                "params":{"threadId":self.thread_id, "role":"user", "text":text}}));
        }
    }
}
