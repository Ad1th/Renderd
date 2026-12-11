import assert from "node:assert/strict";
import { test } from "node:test";

import { parsePin, pinFresh, secondsLeft, spaced, PIN_LIFETIME_MS } from "../scripts/pin.js";

test("six digits are a PIN", () => {
  assert.deepEqual(parsePin("123456"), { pin: "123456" });
  assert.deepEqual(parsePin("000000"), { pin: "000000" });
});

test("spaces and dashes are ignored", () => {
  assert.deepEqual(parsePin(" 123 456 "), { pin: "123456" });
  assert.deepEqual(parsePin("123-456"), { pin: "123456" });
});

test("a blank field means no PIN", () => {
  assert.deepEqual(parsePin(""), { pin: null });
  assert.deepEqual(parsePin("   "), { pin: null });
  assert.deepEqual(parsePin(undefined), { pin: null });
});

test("anything else is refused", () => {
  for (const typed of ["12345", "1234567", "12345a", "abcdef", "１２３４５６"]) {
    assert.match(parsePin(typed).error, /6 digits/, typed);
  }
});

test("a PIN is shown for 60 seconds", () => {
  assert.equal(pinFresh(1000, 1000), true);
  assert.equal(pinFresh(1000, 1000 + PIN_LIFETIME_MS - 1), true);
  assert.equal(pinFresh(1000, 1000 + PIN_LIFETIME_MS), false);
  assert.equal(pinFresh(null, 1000), false);
});

test("the countdown rounds up and stops at zero", () => {
  assert.equal(secondsLeft(0, 0), 60);
  assert.equal(secondsLeft(0, 59_001), 1);
  assert.equal(secondsLeft(0, 90_000), 0);
});

test("a PIN reads as two groups of three", () => {
  assert.equal(spaced("042917"), "042 917");
  assert.equal(spaced("12"), "12");
});

test("a bad PIN names the Mac only on a Mac", () => {
  assert.equal(parsePin("123", "macos").error, "The PIN is the 6 digits shown on the Mac.");
  assert.equal(parsePin("123", "windows").error, "The PIN is the 6 digits shown on the other computer.");
  assert.equal(parsePin("123", "linux").error, "The PIN is the 6 digits shown on the other computer.");
});
