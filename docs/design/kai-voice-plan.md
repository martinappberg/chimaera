# Voice conversations with kai

2026-12-11 · [Feature and controls](../features/assistant.md#talk-to-kai) · [Codex protocol](../../crates/chimaera-agent/protocol/codex.md#realtime-voice)

A user reading a file should be able to ask a question, open a second file
and ask a follow-up without moving the keyboard away from their work.

## One conversation, three sizes

The waveform beside the input starts Codex voice. The microphone beside it
keeps its existing single-question behavior. Hide the waveform unless the
workspace has a compatible signed-in Codex and the window supports audio.

Unless pinned, start with a draggable 50 px χ. The same bars follow the user's
voice and kai's reply. A soft halo marks kai speaking. A thin ring pulses
while waiting for a reply or while the agent works. The orb stays circular
through collapse and fade-out. Reduced motion keeps the static shapes.
Reveal mute and stop on hover or keyboard focus. A tap opens the floating
chat, where the controls are always available. The outward arrows open the
full conversation in the side pane. Floating the pane brings the card back.
An unpinned card shrinks to χ when focus moves elsewhere. Pinning keeps
the expanded card visible. Keep one audio connection across all three views.

## What kai can see

Use the initiating window's [existing context](../features/assistant.md#what-it-knows-automatic-context).
Send a bounded text description when voice starts. Refresh it when the user
speaks again if the view or selection has changed. A filename identifies the
view. Include recent chat outcomes and distinguish waiting from finished.
For typed and spoken Kai, `workspace_status` gets the live selection from
the active window. Supply an existing image crop directly. When the tool
asks for the surrounding view, show the mark on the focused preview. Use
only registered content and keep desktop capture outside this path.

## Lifetime

Only the initiating window plays and records audio. Codex handles both
directions over WebRTC. Keep audio, captions and signaling out of chat
replay. The card follows the latest spoken exchange and the pane keeps
recent captions alongside tool activity. Hide with the shortcut or switch
apps to release the microphone and pause playback and view sharing.
Reacquire the microphone on the existing connection only when Kai is
visible, focused and unmuted. Stop on
explicit close, page unload, workspace change or disconnect. Starting
again after a stop always requires another press.

An existing Claude conversation stays on Claude. The maintainer tried
`/voice call` in the terminal and could not start a conversation.
[Anthropic's voice FAQ](https://support.claude.com/en/articles/11101966-use-voice-mode)
describes dictation for Claude Code. Its
[transcript support](../../crates/chimaera-agent/protocol/claude-code.md#voice-call-context)
does not establish that a client can open a voice conversation.
