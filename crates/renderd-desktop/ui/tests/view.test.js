import assert from "node:assert/strict";
import { test } from "node:test";

import { availableOn, connectsOnEnter, describe, labels, stageLabels } from "../scripts/view.js";

const METRICS = { fps: null, bitrate_kbps: null, rtt_ms: null, send_queue_kb: null, decode_ms: null, lost_frames: null };

/** A status with everything empty except what the test sets. */
function status(role, phase, extra = {}) {
  return { role, phase, address: null, peer: null, stream: null, metrics: METRICS, problem: null, pin: null, ...extra };
}

test("a stopped host offers to start sharing", () => {
  const view = describe(status("host", "stopped"));
  assert.equal(view.title, "Share this Mac");
  assert.deepEqual(view.primary, { label: "Start sharing", action: "start", quiet: false });
  assert.equal(view.notice, undefined);
});

test("a waiting host shows the address without the default port", () => {
  const view = describe(status("host", "waiting", { address: "192.168.1.20:4433" }));
  assert.equal(view.address, "192.168.1.20");
  assert.equal(view.primary.action, "stop");
});

test("a live host shows three numbers and describes the stream", () => {
  const view = describe(
    status("host", "streaming", {
      peer: "192.168.1.34:53561",
      stream: { codec: "hevc", width: 2560, height: 1440, fps: 60 },
      metrics: { ...METRICS, fps: 59.7, bitrate_kbps: 8240, rtt_ms: 1.42 },
    }),
  );
  assert.equal(view.title, "Sharing to 192.168.1.34");
  assert.equal(view.lede, "2560×1440 at 60 fps, HEVC.");
  assert.deepEqual(
    view.stats.map((stat) => stat.value),
    ["60", "8.2", "1.4"],
  );
});

test("a missing screen recording permission adds a notice with an action", () => {
  const view = describe(status("host", "stopped"), "denied");
  assert.equal(view.notice.run, "grant");
  assert.equal(view.notice.action, "Allow");
});

test("the permission notice is not shown to a viewer", () => {
  const view = describe(status("viewer", "stopped"), "denied");
  assert.equal(view.notice, undefined);
});

test("a failed session explains itself and offers a retry", () => {
  const problem = { kind: "port_in_use", title: "Another app is already using this port", detail: "os error 48" };
  const view = describe(status("host", "failed", { problem }));
  assert.equal(view.title, problem.title);
  assert.match(view.lede, /another port/);
  assert.equal(view.primary.label, "Try again");
  assert.equal(view.notice, undefined);
});

test("an unknown failure falls back to the raw detail", () => {
  const problem = { kind: "other", title: "Something went wrong", detail: "decoder exploded" };
  assert.equal(describe(status("viewer", "failed", { problem })).lede, "decoder exploded");
});

test("an extend failure during a session tells the user to mirror", () => {
  const problem = { kind: "extend_failed", title: "macOS did not bring up the extra display", detail: "" };
  const view = describe(status("host", "waiting", { problem }));
  assert.match(view.notice.text, /Mirror/);
});

test("on Windows a missing extra display points to the free driver", () => {
  const problem = { kind: "extend_failed", title: "The extra display could not be added", detail: "" };
  const view = describe(status("host", "streaming", { problem, metrics: METRICS }), "unneeded", "windows");
  assert.match(view.notice.text, /Virtual Display Driver/);
  assert.equal(view.notice.run, "driver");
});

test("a Windows PC can share and names no kind of computer for the other side", () => {
  const stopped = describe(status("host", "stopped"), "unneeded", "windows");
  assert.equal(stopped.title, "Share this PC");
  const waiting = describe(status("host", "waiting", { address: "192.168.1.20:4433" }), "unneeded", "windows");
  assert.equal(waiting.title, "Open Renderd on the other computer");
  assert.match(labels("windows").extendHint, /Virtual Display Driver/);
  assert.match(labels("windows").controlHint, /this PC's mouse and keyboard/);
});

test("the viewer names this computer by platform", () => {
  assert.equal(describe(status("viewer", "stopped"), "unneeded", "windows").title, "Use this PC as a display");
  assert.equal(describe(status("viewer", "stopped"), "unneeded", "macos").title, "Use this Mac as a display");
  assert.equal(describe(status("viewer", "stopped")).connectForm, true);
});

test("the viewer says whether it is searching or dialling", () => {
  assert.equal(describe(status("viewer", "connecting")).eyebrow, "Looking for a computer");
  const dialling = describe(status("viewer", "connecting", { address: "10.0.0.7:5000" }));
  assert.equal(dialling.title, "Connecting to 10.0.0.7:5000");
});

test("the stage labels follow role and platform", () => {
  assert.deepEqual(stageLabels("host", "macos"), { near: "This Mac", far: "Your PC" });
  assert.deepEqual(stageLabels("viewer", "macos"), { near: "This Mac", far: "Other computer" });
  assert.deepEqual(stageLabels("viewer", "windows"), { near: "This PC", far: "Other computer" });
  assert.deepEqual(stageLabels("host", "windows"), { near: "This PC", far: "Other computer" });
});

test("on Linux neither side is called a Mac or a PC", () => {
  assert.deepEqual(stageLabels("host", "linux"), { near: "This computer", far: "Other computer" });
  assert.deepEqual(stageLabels("viewer", "linux"), { near: "This computer", far: "Other computer" });
});

test("a Linux host talks about computers, not Macs", () => {
  const stopped = describe(status("host", "stopped"), "unneeded", "linux");
  assert.equal(stopped.title, "Share this computer");
  assert.doesNotMatch(stopped.lede, /Mac|PC/);
  const waiting = describe(status("host", "waiting", { address: "192.168.1.20:4433" }), "unneeded", "linux");
  assert.equal(waiting.title, "Open Renderd on the other computer");
  assert.match(waiting.lede, /this computer/);
});

test("a viewer calls the host no kind of computer, whatever it runs on itself", () => {
  for (const [platform, here] of [["linux", "computer"], ["windows", "PC"], ["macos", "Mac"]]) {
    const at = (phase, extra) => describe(status("viewer", phase, extra), "unneeded", platform);
    const stopped = at("stopped");
    assert.equal(stopped.title, `Use this ${here} as a display`);
    assert.equal(stopped.primary.label, "Find a computer");
    assert.equal(stopped.lede, `Start sharing on the other computer first. This ${here} finds it on the network.`);
    const searching = at("connecting");
    assert.equal(searching.eyebrow, "Looking for a computer");
    assert.doesNotMatch(searching.lede, /Mac|PC/);
    assert.equal(at("streaming", { metrics: METRICS }).title, "Showing the other computer");
    const lost = at("reconnecting");
    assert.doesNotMatch(`${lost.title} ${lost.lede}`, /Mac|PC/);
  }
});

test("a refused screen share on Linux does not point at macOS settings", () => {
  const problem = { kind: "screen_recording", title: "Renderd needs permission to record the screen", detail: "" };
  const failed = describe(status("host", "failed", { problem }), "unneeded", "linux");
  assert.doesNotMatch(failed.lede, /System Settings|macOS/);
  assert.match(failed.lede, /prompt/);
  const midway = describe(status("host", "waiting", { problem }), "unneeded", "linux");
  assert.doesNotMatch(midway.notice.text, /macOS/);
  assert.equal(midway.notice.action, null);
});

test("an unreachable host is named neutrally on Linux", () => {
  const problem = { kind: "host_unreachable", title: "Could not reach that computer", detail: "" };
  const view = describe(status("viewer", "failed", { problem }), "unneeded", "linux");
  assert.doesNotMatch(view.lede, /Mac/);
});

test("macOS keeps its permission notice", () => {
  const view = describe(status("host", "stopped"), "denied", "macos");
  assert.match(view.notice.text, /macOS/);
});

test("platform-only controls show where they apply", () => {
  assert.equal(availableOn(undefined, "linux"), true);
  assert.equal(availableOn("macos", "macos"), true);
  assert.equal(availableOn("macos", "linux"), false);
  assert.equal(availableOn("macos linux", "linux"), true);
  assert.equal(availableOn("macos linux", "windows"), false);
});

test("the page text follows the platform", () => {
  assert.equal(labels("macos").hostAddress, "Address of the other computer");
  assert.equal(labels("linux").hostAddress, "Address of the other computer");
  assert.match(labels("linux").codecHint, /this computer/);
  assert.match(labels("linux").extendHint, /virtual screen.*GNOME and KDE Plasma/);
  assert.match(labels("linux").extendHint, /mirrors a screen/);
  assert.equal(labels("macos").extendHint, "The PC becomes an extra display");
});

test("allowing control is worded for the host's platform", () => {
  assert.equal(labels("macos").controlTitle, "Allow control from the PC");
  assert.match(labels("macos").controlHint, /this Mac's mouse and keyboard/);
  assert.equal(labels("linux").controlTitle, "Allow control from the other computer");
  for (const text of [labels("linux").controlTitle, labels("linux").controlHint]) {
    assert.doesNotMatch(text, /Mac|PC/);
  }
});

test("control is offered on macOS and Linux hosts", () => {
  assert.ok(availableOn("macos linux", "macos"));
  assert.ok(availableOn("macos linux", "linux"));
  assert.ok(!availableOn("macos linux", "windows"));
});

test("a waiting host shows its pairing PIN", () => {
  const view = describe(status("host", "waiting", { address: "192.168.1.20:4433", pin: "042917" }), "granted", "macos");
  assert.equal(view.pin, "042917");
});

test("no PIN shows when the host has none or has stopped", () => {
  assert.equal(describe(status("host", "waiting"), "granted", "macos").pin, null);
  assert.equal(describe(status("host", "stopped", { pin: "042917" }), "granted", "macos").pin, null);
});

test("a viewer never shows a PIN of its own", () => {
  assert.equal(describe(status("viewer", "connecting", { pin: "042917" })).pin, null);
});

const refused = {
  kind: "pairing_failed",
  title: "The other computer did not accept the PIN",
  detail: "pairing failed: the PIN is wrong or has expired",
};

const needed = { kind: "pin_needed", title: "The other computer asks for a PIN", detail: "this host needs a PIN" };

test("a first connection asks for the PIN right there, with a way out", () => {
  const view = describe(status("viewer", "connecting", { problem: needed }));
  assert.equal(view.title, "Type the PIN");
  assert.match(view.lede, /shows 6 digits/);
  assert.doesNotMatch(view.lede, /did not accept/);
  assert.equal(view.pinForm, true);
  assert.deepEqual(view.primary, { label: "Connect", action: "pin", quiet: false });
  assert.deepEqual(view.secondary, { label: "Cancel", action: "stop" });
});

test("a refused PIN says so and asks for the new one", () => {
  for (const phase of ["connecting", "reconnecting", "failed"]) {
    const view = describe(status("viewer", phase, { problem: refused }));
    assert.match(view.lede, /did not accept that PIN/, phase);
    assert.equal(view.primary.action, "pin", phase);
  }
});

test("a viewer that gave up over the PIN has nothing to cancel", () => {
  assert.equal(describe(status("viewer", "failed", { problem: needed })).secondary, null);
});

test("the PIN step is over once the viewer starts again or gets in", () => {
  for (const phase of ["starting", "streaming", "stopping", "stopped"]) {
    assert.equal(describe(status("viewer", phase, { problem: needed })).pinForm, undefined, phase);
  }
});

test("a host never types a PIN", () => {
  assert.equal(describe(status("host", "waiting", { problem: refused })).pinForm, undefined);
});

test("Enter connects only from the address and PIN fields", () => {
  const enter = (id, extra = {}) => connectsOnEnter({ key: "Enter", isComposing: false, target: { id }, ...extra });
  assert.equal(enter("host-input"), true);
  assert.equal(enter("pin-input"), true);
  // A recent-host chip sits inside the form; Enter there picks the chip.
  assert.equal(enter(""), false);
  assert.equal(enter("recent"), false);
  assert.equal(enter("host-input", { isComposing: true }), false);
  assert.equal(enter("host-input", { key: "a" }), false);
});

test("the PIN step names no kind of computer", () => {
  for (const problem of [needed, refused]) {
    const view = describe(status("viewer", "connecting", { problem }), "unneeded", "macos");
    assert.doesNotMatch(`${view.title} ${view.lede}`, /Mac|PC/);
  }
});

test("only a Mac that shares names the other side in the PIN fields", () => {
  assert.equal(labels("macos").pinFrom, "PIN from the other computer");
  assert.equal(labels("macos").pinFor, "PIN for the PC");
  for (const text of [labels("linux").pinFrom, labels("linux").pinFor]) {
    assert.doesNotMatch(text, /Mac|PC/);
  }
});

test("control without Accessibility asks for it before sharing", () => {
  const checks = { control: true, accessibility: "denied" };
  const view = describe(status("host", "stopped"), "granted", "macos", checks);
  assert.equal(view.notice.run, "accessibility");
  assert.equal(describe(status("host", "stopped"), "granted", "macos", { ...checks, control: false }).notice, undefined);
  assert.equal(describe(status("host", "stopped"), "granted", "macos", { ...checks, accessibility: "granted" }).notice, undefined);
});

test("missing screen recording outranks missing Accessibility", () => {
  const view = describe(status("host", "stopped"), "denied", "macos", { control: true, accessibility: "denied" });
  assert.equal(view.notice.run, "grant");
});

test("a waiting host shows its connection code and a field for the reply", () => {
  const view = describe(status("host", "waiting", { code: "RD-ABCDE-FGHJK" }), "unneeded", "windows");
  assert.equal(view.code.text, "RD-ABCDE-FGHJK");
  assert.equal(view.code.reply, true);
  assert.match(view.code.hint, /other computer/);
});

test("a dialling viewer shows its reply code, and no code once live", () => {
  const dialling = describe(status("viewer", "connecting", { code: "RD-REPLY" }), "unneeded", "macos");
  assert.equal(dialling.code.label, "Reply code");
  assert.equal(dialling.code.reply, false);
  const live = describe(status("viewer", "streaming", { code: "RD-REPLY", metrics: METRICS }));
  assert.equal(live.code, null);
  assert.equal(describe(status("host", "waiting")).code, null);
});
