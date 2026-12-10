/**
 * The `autocomplete` value for a field that asks for a secret: a password, or
 * a code such as a Duo SMS passcode. The native app limits macOS's "Fill code
 * … From Mail/Messages" offer to fields marked `one-time-code`
 * (crates/chimaera-app/Info.plist), so a prompt that does not name a password
 * is marked one: a texted passcode can be filled, a password prompt is left
 * alone.
 */
export function secretAutocomplete(prompt: string): "one-time-code" | "off" {
  return /password|passphrase/i.test(prompt) ? "off" : "one-time-code";
}
