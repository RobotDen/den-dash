//! The server stops promptly on SIGTERM, as systemd sends it on a stop or restart, even with a
//! screen listening to its display's events (which used to hold the stop until systemd's timeout).

#![cfg(unix)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Send `request` and read until `until` appears; the connection, still open.
fn open(port: u16, request: &str, until: &str) -> (TcpStream, String) {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    sock.write_all(request.as_bytes()).unwrap();
    let mut got = Vec::new();
    while !String::from_utf8_lossy(&got).contains(until) {
        let mut buf = [0u8; 1024];
        let n = sock.read(&mut buf).unwrap();
        assert!(
            n > 0,
            "closed before {until:?}: {}",
            String::from_utf8_lossy(&got)
        );
        got.extend_from_slice(&buf[..n]);
    }
    (sock, String::from_utf8_lossy(&got).into_owned())
}

#[test]
fn sigterm_stops_the_server_promptly_with_a_screen_listening() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let d = data.to_str().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let host = format!("127.0.0.1:{port}");
    let mut server = Command::new(env!("CARGO_BIN_EXE_den-dash"))
        .args([
            "--listen",
            &host,
            "--data-dir",
            d,
            "--fixture",
            "sample-household",
        ])
        .env("DEN_DASH_LOG", "info")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the server didn't start"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // Sign in as the admin, who may preview (and listen to) any display.
    let out = Command::new(env!("CARGO_BIN_EXE_den-dash"))
        .args(["admin", "--data-dir", d, "code"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let code = text
        .split_whitespace()
        .find(|w| w.len() >= 32 && w.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or_else(|| panic!("no code in {text}"));
    let form = format!("code={code}");
    let (_, signed_in) = open(
        port,
        &format!(
            "POST /admin HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nConnection: close\r\n\
             Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{form}",
            form.len()
        ),
        "\r\n\r\n",
    );
    let cookie = signed_in
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("set-cookie: dd_admin=")
                .map(|_| {
                    let v = &l["set-cookie: dd_admin=".len()..];
                    v.split(';').next().unwrap().to_string()
                })
        })
        .unwrap_or_else(|| panic!("not signed in: {signed_in}"));
    // A screen's event stream, open (the admin's preview of it).
    let (mut events, _) = open(
        port,
        &format!(
            "GET /api/v0/displays/kitchen-panel/events HTTP/1.1\r\nHost: {host}\r\nCookie: dd_admin={cookie}\r\n\r\n"
        ),
        ": connected",
    );

    let began = Instant::now();
    let killed = Command::new("kill")
        .args(["-TERM", &server.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let status = loop {
        if let Some(s) = server.try_wait().unwrap() {
            break s;
        }
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "still running 5 s after SIGTERM"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "{status:?}");
    // The stream was ended, not left hanging.
    let mut rest = Vec::new();
    let _ = events.read_to_end(&mut rest);
    let mut log = String::new();
    server
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut log)
        .unwrap();
    assert!(
        log.contains("shutting down") && log.contains("stopped"),
        "{log}"
    );
}
