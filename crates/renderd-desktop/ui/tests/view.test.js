import assert from "node:assert/strict";
import { test } from "node:test";

import { describe } from "../scripts/view.js";

const metrics = { fps: null, bitrate_kbps: null, rtt_ms: null, decode_ms: null };

function status(patch) {
  return { role: "host", phase: "waiting", address: "192.168.1.20:4433", peer: null, stream: null, metrics, problem: null, pin: null, ...patch };
}

test("a waiting host shows its pairing PIN", () => {
  assert.equal(describe(status({ pin: "042917" }), "granted", "macos").pin, "042917");
});

test("no PIN shows when the host has none or has stopped", () => {
  assert.equal(describe(status({}), "granted", "macos").pin, null);
  assert.equal(describe(status({ phase: "stopped", pin: "042917" }), "granted", "macos").pin, null);
});

test("a viewer never shows a PIN of its own", () => {
  assert.equal(describe(status({ role: "viewer", phase: "connecting", pin: "042917" })).pin, null);
});

const refused = {
  kind: "pairing_failed",
  title: "The Mac did not accept the PIN",
  detail: "pairing failed: the PIN is wrong or has expired",
};

test("a refused PIN while retrying says what to do", () => {
  const view = describe(status({ role: "viewer", phase: "connecting", problem: refused }));
  assert.match(view.notice.text, /did not accept the PIN/);
});

test("a refused PIN that ended the viewer says what to do", () => {
  const view = describe(status({ role: "viewer", phase: "failed", problem: refused }));
  assert.equal(view.title, "The Mac did not accept the PIN");
  assert.match(view.lede, /6-digit PIN/);
});
