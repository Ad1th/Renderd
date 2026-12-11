// The 6-digit pairing PIN, on both sides. No DOM in here, so it can be tested
// with plain node. The Rust side checks the PIN again before using it.

/** How long the host keeps a PIN before it makes a new one. */
export const PIN_LIFETIME_MS = 60_000;

/**
 * Reads a PIN the user typed. Spaces and dashes are ignored, and a blank
 * field is fine: this computer may already be paired with the host.
 * `platform` names the host in the error: off macOS it may not be a Mac.
 *
 * Returns `{ pin }` (null when blank) or `{ error }` with a sentence to show.
 */
export function parsePin(typed, platform = "macos") {
  const digits = String(typed ?? "").replace(/[\s-]/g, "");
  if (digits === "") return { pin: null };
  if (/^[0-9]{6}$/.test(digits)) return { pin: digits };
  // Only from a Mac is the host most likely a Mac; elsewhere it could be anything.
  const host = platform === "macos" ? "Mac" : "other computer";
  return { error: `The PIN is the 6 digits shown on the ${host}.` };
}

/** Whether a PIN first seen at `seenAt` is still worth showing at `now`. */
export function pinFresh(seenAt, now) {
  return seenAt !== null && now - seenAt < PIN_LIFETIME_MS;
}

/** Whole seconds left on a PIN first seen at `seenAt`. */
export function secondsLeft(seenAt, now) {
  return Math.max(0, Math.ceil((PIN_LIFETIME_MS - (now - seenAt)) / 1000));
}

/** `042917` as `042 917`, easier to read out and type. */
export function spaced(pin) {
  return pin.length === 6 ? `${pin.slice(0, 3)} ${pin.slice(3)}` : pin;
}
