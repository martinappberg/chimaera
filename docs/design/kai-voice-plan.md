# Voice conversations with kai

2026-12-11 · [Feature and controls](../features/assistant.md#talk-to-kai) · [Codex protocol](../../crates/chimaera-agent/protocol/codex.md#realtime-voice)

A user reading a file should be able to ask a question, open a second file
and ask a follow-up without moving the keyboard away from their work.

## One conversation, three sizes

The waveform beside the input starts Codex voice. The microphone beside it
keeps its existing single-question behavior. Hide the waveform unless the
workspace has a compatible signed-in Codex and the window supports audio.

Unless pinned, start with a draggable 44 px χ. The bars respond to the volume of kai's
reply. Reduced motion keeps the change of shape without the animation.
Reveal mute and stop on hover or keyboard focus. A tap opens the floating
chat, where the controls are always available. The outward arrows open the
full conversation in the side pane. Floating the pane brings the card back.
An unpinned card shrinks to χ when focus moves elsewhere. Pinning keeps
the expanded card visible. Keep one audio connection across all three views.

## What kai can see

Use the initiating window's [existing context](../features/assistant.md#what-it-knows-automatic-context).
Send a bounded text description when voice starts. Refresh it when the user
speaks again if the view or selection has changed. A filename identifies the
view. To refer to specific lines, select them. No image regions or desktop
video go over this path.

## Lifetime

Only the initiating window plays and records audio. Codex handles both
directions over WebRTC. Show the latest spoken exchange locally while
voice is active. Keep media, captions and connection details out of chat
replay. Stop on close, page hide, workspace change or disconnect. Starting
again always requires another press.

An existing Claude conversation stays on Claude. The maintainer tried
`/voice call` in the terminal and could not start a conversation.
[Anthropic's voice FAQ](https://support.claude.com/en/articles/11101966-use-voice-mode)
describes dictation for Claude Code. Its
[transcript support](../../crates/chimaera-agent/protocol/claude-code.md#voice-call-context)
does not establish that a client can open a voice conversation.
