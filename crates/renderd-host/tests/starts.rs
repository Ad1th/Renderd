//! The host program starts and stops on the system the tests run on.
//!
//! Up to 1.4.1 the host ended by itself right after it started on macOS 15
//! and on Windows. Every other test passed, because none ran the program.

use std::io::{BufRead, BufReader};
use std::net::UdpSocket;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const START_TIMEOUT: Duration = Duration::from_secs(30);
const STOP_TIMEOUT: Duration = Duration::from_secs(15);

fn wait(host: &mut Child) -> Option<ExitStatus> {
    let deadline = Instant::now() + STOP_TIMEOUT;
    while Instant::now() < deadline {
        if let Some(status) = host.try_wait().unwrap() {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = host.kill();
    None
}

/// A host that has started, and what it logged so far.
struct Started {
    host: Child,
    lines: mpsc::Receiver<String>,
    log: Vec<String>,
    reader: JoinHandle<()>,
    _home: tempfile::TempDir,
}

/// The last line the host logs while it starts.
const READY: &str = "entering run loop";

/// Starts the host the way the app does. Its log is read for as long as it
/// runs, or only until it has started.
fn start(read_on: bool) -> Started {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("renderd.toml");
    // Only this computer needs to reach it, and a firewall then stays quiet.
    std::fs::write(&config, "[network]\nbind_address = \"127.0.0.1\"\n").unwrap();
    // A port of its own, so a host that already runs here is not in the way.
    let port = UdpSocket::bind("127.0.0.1:0")
        .and_then(|socket| socket.local_addr())
        .unwrap()
        .port();

    let mut host = Command::new(env!("CARGO_BIN_EXE_renderd-host"))
        .arg("--config")
        .arg(&config)
        .args(["--exit-with-parent", "--port", &port.to_string()])
        .envs(["HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "APPDATA"].map(|v| (v, home.path())))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let (tx, lines) = mpsc::channel();
    let stderr = BufReader::new(host.stderr.take().unwrap());
    let reader = std::thread::spawn(move || {
        for line in stderr.lines().map_while(Result::ok) {
            let ready = line.contains(READY);
            let _ = tx.send(line);
            if ready && !read_on {
                break;
            }
        }
    });

    let mut log = Vec::new();
    while !log.iter().any(|l: &String| l.contains(READY)) {
        let Ok(line) = lines.recv_timeout(START_TIMEOUT) else {
            let _ = host.kill();
            let status = host.wait().unwrap();
            panic!("the host did not start ({status}):\n{}", log.join("\n"));
        };
        log.push(line);
    }
    Started {
        host,
        lines,
        log,
        reader,
        _home: home,
    }
}

#[test]
fn the_host_stops_when_the_app_closes_its_input() {
    let mut started = start(true);
    drop(started.host.stdin.take());
    let status = wait(&mut started.host);
    started.reader.join().unwrap();
    started.log.extend(started.lines.try_iter());
    assert!(
        status.is_some_and(|s| s.success()),
        "the host did not stop cleanly ({status:?}):\n{}",
        started.log.join("\n")
    );
}

/// When the app crashes, nobody reads the host's log any more either.
#[test]
fn the_host_stops_when_the_app_is_gone() {
    let mut started = start(false);
    started.reader.join().unwrap();
    drop(started.host.stdin.take());
    let status = wait(&mut started.host);
    assert!(
        status.is_some_and(|s| s.success()),
        "the host did not stop cleanly: {status:?}"
    );
}
