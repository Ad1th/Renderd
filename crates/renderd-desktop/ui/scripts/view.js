// Decides what the window says for a given state. No DOM in here, so it can
// be tested with plain node.

import * as format from "./format.js";

/**
 * What this computer is called on each platform, and what it calls the one it
 * shares to. A Mac keeps the familiar picture of a Mac that shares to a PC. On
 * Windows and Linux the other side could be any kind of computer (a PC can
 * share to a Mac, or to another PC), so the wording stays general there. For a
 * computer that shows a screen it is general on every platform.
 */
function names(platform) {
  switch (platform) {
    case "macos":
      return { here: "Mac", hostPeer: "PC" };
    case "linux":
      return { here: "computer", hostPeer: "other computer" };
    default:
      return { here: "PC", hostPeer: "other computer" };
  }
}

/** Whether a host on `platform` names no kind of computer for the other side. */
function general(platform) {
  return platform !== "macos";
}

/** What this computer is called when it shares its screen. */
function hostHere(platform) {
  return names(platform).here;
}

/** Labels under the two screens in the picture. */
export function stageLabels(role, platform) {
  const words = names(platform);
  const near = `This ${words.here}`;
  return { near, far: role === "host" && !general(platform) ? `Your ${words.hostPeer}` : "Other computer" };
}

/** How extend mode works on `platform`. */
function extendHint(platform) {
  switch (platform) {
    case "linux":
      return "The other computer gets its own virtual screen, if your desktop offers one (recent GNOME and KDE Plasma do). Otherwise it mirrors a screen.";
    case "windows":
      return "The other computer becomes an extra display. This needs the free Virtual Display Driver; without it the PC mirrors a screen.";
    default:
      return "The PC becomes an extra display";
  }
}

/** Text the page sets once, because it depends on the platform. */
export function labels(platform) {
  const wide = general(platform);
  const here = names(platform).here;
  return {
    hostAddress: "Address of the other computer",
    extendHint: extendHint(platform),
    mirrorHint: wide
      ? `The other computer shows the same picture as one of this ${here}'s screens`
      : "The PC shows the same picture as the Mac",
    codecHint: `Pick what this ${here} decodes best`,
    pinFrom: "PIN from the other computer",
    pinFor: wide ? "PIN for the other computer" : "PIN for the PC",
    controlTitle: wide ? "Allow control from the other computer" : "Allow control from the PC",
    controlHint: wide
      ? `The other computer can use this ${here}'s mouse and keyboard. It has to type a PIN shown here first.`
      : "The PC can use this Mac's mouse and keyboard. It has to type a PIN shown here first.",
  };
}

/** Whether something marked `data-only="macos linux"` shows on `platform`. */
export function availableOn(only, platform) {
  return !only || only.split(/\s+/).includes(platform);
}

/** The connect form fields that dial when Enter is pressed in them. */
const ENTER_FIELDS = ["host-input", "pin-input"];

/**
 * Whether a keydown in the connect form should connect. Only Enter in one of
 * its text fields does: Enter on a recent-host chip belongs to that chip.
 */
export function connectsOnEnter(event) {
  return event.key === "Enter" && !event.isComposing && ENTER_FIELDS.includes(event.target?.id);
}

/** What to do about a refused screen share, which differs by platform. */
function screenHint(platform) {
  switch (platform) {
    case "linux":
      return "Start sharing again and pick a screen in the prompt your desktop shows.";
    case "windows":
      return "Try again. The activity log in settings has the details.";
    default:
      return "Allow Renderd under Screen Recording in System Settings, then try again.";
  }
}

/** Words for a failure, by kind. */
function failure(status, platform) {
  const problem = status.problem ?? { kind: "other", title: "Something went wrong", detail: "" };
  const hints = {
    screen_recording: screenHint(platform),
    extend_failed: "Switch to Mirror below and start again.",
    capture_failed: "Try again. The activity log in settings has the details.",
    port_in_use: "Pick another port in settings, or close the app that is using this one.",
    missing_binary: "Reinstall Renderd. The part that does the streaming could not be started.",
    host_unreachable:
      "Check that both computers are on the same network and that Renderd is sharing on the other computer.",
    crashed: "Try again. If it keeps happening, the activity log in settings says why.",
    other: problem.detail,
  };
  return {
    eyebrow: "Stopped",
    title: problem.title,
    lede: hints[problem.kind] ?? problem.detail,
    primary: { label: "Try again", action: "start", quiet: false },
  };
}

function hostView(status, platform) {
  const peer = format.hostOnly(status.peer);
  const here = hostHere(platform);
  const wide = general(platform);
  switch (status.phase) {
    case "stopped":
      return {
        eyebrow: "Ready",
        title: `Share this ${here}`,
        lede: wide
          ? "Another computer shows this screen. No cables, no accounts, nothing leaves your network."
          : "Another computer becomes a second display. No cables, no accounts, nothing leaves your network.",
        primary: { label: "Start sharing", action: "start", quiet: false },
      };
    case "starting":
      return {
        eyebrow: "Starting",
        title: "Getting ready",
        lede: "This takes a moment.",
        primary: { label: "Cancel", action: "stop", quiet: true },
      };
    case "waiting":
      return {
        eyebrow: wide ? "Waiting for the other computer" : "Waiting for your PC",
        title: wide ? "Open Renderd on the other computer" : "Open Renderd on the PC",
        lede: `It finds this ${here} by itself. If it does not, type this address there.`,
        address: format.shortAddress(status.address),
        primary: { label: "Stop sharing", action: "stop", quiet: true },
      };
    case "connecting":
      return {
        eyebrow: "Connecting",
        title: peer ? `Saying hello to ${peer}` : "Saying hello",
        lede: "Agreeing on a picture format.",
        primary: { label: "Stop sharing", action: "stop", quiet: true },
      };
    case "streaming":
      return {
        eyebrow: "Live",
        title: peer ? `Sharing to ${peer}` : "Sharing",
        lede: streamLine(status),
        stats: [
          { label: "FPS", value: format.fps(status.metrics.fps) },
          { label: "Mbps", value: format.mbps(status.metrics.bitrate_kbps) },
          { label: "Ping", value: format.ms(status.metrics.rtt_ms), unit: "ms" },
        ],
        primary: { label: "Stop sharing", action: "stop", quiet: true },
      };
    case "stopping":
      return {
        eyebrow: "Stopping",
        title: "Wrapping up",
        lede: "",
        primary: { label: "Stopping", action: null, quiet: true },
      };
    default:
      return failure(status, platform);
  }
}

function viewerView(status, platform) {
  const { here } = names(platform);
  const host = format.shortAddress(status.address);
  const stop = { label: "Cancel", action: "stop", quiet: true };
  switch (status.phase) {
    case "stopped":
      return {
        eyebrow: "Ready",
        title: `Use this ${here} as a display`,
        lede: `Start sharing on the other computer first. This ${here} finds it on the network.`,
        primary: { label: "Find a computer", action: "start", quiet: false },
        connectForm: true,
      };
    case "starting":
      return { eyebrow: "Starting", title: "Getting ready", lede: "This takes a moment.", primary: stop };
    case "connecting":
      return {
        eyebrow: host ? "Connecting" : "Looking for a computer",
        title: host ? `Connecting to ${host}` : "Looking around the network",
        lede: "Not found after a few seconds? Cancel and type the address shown on the other computer.",
        primary: stop,
      };
    case "reconnecting":
      return {
        eyebrow: "Reconnecting",
        title: "Lost the connection, trying again",
        lede: "The picture comes back by itself once the other computer is reachable.",
        primary: { label: "Disconnect", action: "stop", quiet: true },
      };
    case "streaming":
      return {
        eyebrow: "Live",
        title: host ? `Showing ${format.hostOnly(status.address)}` : "Showing the other computer",
        lede: streamLine(status),
        stats: [
          { label: "FPS", value: format.fps(status.metrics.fps) },
          { label: "Mbps", value: format.mbps(status.metrics.bitrate_kbps) },
          { label: "Decode", value: format.ms(status.metrics.decode_ms), unit: "ms" },
        ],
        primary: { label: "Disconnect", action: "stop", quiet: true },
      };
    case "stopping":
      return {
        eyebrow: "Stopping",
        title: "Wrapping up",
        lede: "",
        primary: { label: "Stopping", action: null, quiet: true },
      };
    default:
      return failure(status, platform);
  }
}

/**
 * The connection code (host) or reply code (viewer) and what to do with it,
 * while the session waits for the other side.
 */
function codeView(status) {
  if (!status.code) return null;
  if (status.role === "host") {
    return {
      text: status.code,
      label: "Connection code",
      hint: "On another network, send this code to the other computer and paste it there. If it does not connect, the other computer shows a reply code: paste it below.",
      reply: true,
    };
  }
  return {
    text: status.code,
    label: "Reply code",
    hint: "Not connected after a few seconds? Send this code back and paste it on the other computer.",
    reply: false,
  };
}

/** One line describing the stream, like "2560x1440 at 60 fps, HEVC". */
function streamLine(status) {
  const stream = status.stream;
  if (!stream) return "";
  return `${format.size(stream)} at ${Math.round(stream.fps)} fps, ${format.codec(stream.codec)}.`;
}

/** Where a viewer can type the PIN that the other computer shows. */
const PIN_PHASES = ["connecting", "reconnecting", "failed"];

/**
 * The step in which this computer types the PIN the other one shows, or null
 * when none is asked for. The host asks every new computer once.
 */
function pinStep(status) {
  const kind = status.problem?.kind;
  if (status.role !== "viewer" || !PIN_PHASES.includes(status.phase)) return null;
  if (kind !== "pin_needed" && kind !== "pairing_failed") return null;
  return {
    eyebrow: "One more step",
    title: "Type the PIN",
    lede:
      kind === "pin_needed"
        ? "The other computer shows 6 digits. You only do this once."
        : "The other computer did not accept that PIN. Type the 6 digits it shows now.",
    primary: { label: "Connect", action: "pin", quiet: false },
    // A viewer that gave up has nothing left to cancel.
    secondary: status.phase === "failed" ? null : { label: "Cancel", action: "stop" },
    pinForm: true,
    pin: null,
    code: null,
  };
}

/** Notices for problems the session carries on through. */
const ONGOING = {
  capture_failed: {
    text: "The screen could not be captured. The activity log in settings says why.",
    action: null,
    run: null,
  },
  host_unreachable: { text: "No answer from that address yet. Still trying.", action: null, run: null },
};

/** Notices for problems the session carries on through, worded for `platform`. */
function ongoing(kind, platform) {
  if (kind === "extend_failed") {
    if (platform === "windows") {
      return {
        text: "No extra display, so the other computer mirrors this PC. Install the free Virtual Display Driver, then share again to extend.",
        action: "Get it",
        run: "driver",
      };
    }
    if (platform === "linux") {
      return {
        text: "Your desktop gave no virtual screen, so a screen is mirrored instead.",
        action: null,
        run: null,
      };
    }
    return {
      text: "macOS did not bring up the extra display. Stop, switch to Mirror, and start again.",
      action: null,
      run: null,
    };
  }
  return ONGOING[kind];
}

/**
 * Everything the panel shows for `status`.
 *
 * `access` is the screen recording state on macOS: sharing cannot work
 * without it, so a notice is added while it is missing. On Linux the desktop
 * asks when sharing starts, so a refusal arrives as a problem instead.
 * Windows asks nothing.
 * `platform` mostly changes what the computers are called. `checks` holds
 * `control` (control from the PC is on) and `accessibility` (the macOS
 * permission that control needs).
 */
export function describe(status, access = "unneeded", platform = "macos", checks = {}) {
  const asked = pinStep(status);
  if (asked) return asked;

  const view = status.role === "host" ? hostView(status, platform) : viewerView(status, platform);

  const grant =
    platform === "linux"
      ? { text: "Screen sharing was not allowed. Start again and pick a screen when asked.", action: null, run: null }
      : { text: "macOS has not allowed Renderd to record the screen yet.", action: "Allow", run: "grant" };
  const live = status.phase !== "failed" && status.phase !== "stopped";

  // The host asks a new viewer for this PIN, once.
  view.pin = status.role === "host" && live ? (status.pin ?? null) : null;
  view.code = live && status.phase !== "streaming" ? codeView(status) : null;

  if (status.role === "host" && access === "denied" && status.phase !== "streaming") {
    view.notice = grant;
  } else if (status.problem && live) {
    // A problem that did not end the session, like a dial that will be retried.
    view.notice = ongoing(status.problem.kind, platform) ?? { text: status.problem.title, action: null, run: null };
    if (status.problem.kind === "screen_recording") view.notice = grant;
  }
  // Control from the PC needs Accessibility on macOS. Say so before the PC
  // tries, rather than after nothing happens.
  if (
    !view.notice &&
    status.role === "host" &&
    checks.control &&
    checks.accessibility === "denied" &&
    status.phase !== "streaming"
  ) {
    view.notice = {
      text: "Allow Renderd under Accessibility, so the PC can use this Mac's mouse and keyboard.",
      action: "Allow",
      run: "accessibility",
    };
  }
  return view;
}
