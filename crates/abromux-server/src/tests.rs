use super::*;
use abromux_core::wire::{read_frame, write_frame};
use std::io::{BufRead, BufReader};

/// A server in a thread, on a socket of its own.
fn server(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("abx-{name}-{}", std::process::id()));
    let sock = dir.join("s.sock");
    let s = sock.clone();
    let opts = Options {
        version: "test".into(),
        ..Default::default()
    };
    std::thread::spawn(move || serve(&s, &opts));
    while UnixStream::connect(&sock).is_err() {
        std::thread::sleep(Duration::from_millis(10));
    }
    sock
}

/// Send one request; the reply line, and the reader to go on with.
fn request(sock: &Path, req: Value) -> (Value, BufReader<UnixStream>, UnixStream) {
    let mut conn = UnixStream::connect(sock).unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    writeln!(conn, "{req}").unwrap();
    let mut r = BufReader::new(conn.try_clone().unwrap());
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    (serde_json::from_str(&line).unwrap(), r, conn)
}

/// Read OUTPUT frames until `want` shows up in them.
fn read_until(r: &mut impl Read, want: &str) -> String {
    let mut seen = String::new();
    while !seen.contains(want) {
        let (kind, p) = read_frame(r)
            .unwrap()
            .unwrap_or_else(|| panic!("stream ended before {want:?}: {seen}"));
        assert_eq!(kind, wire::OUTPUT, "{seen}");
        seen.push_str(&String::from_utf8_lossy(&p));
    }
    seen
}

/// What a streamed attach sends before its frames, as text: the server's
/// parsed screen when it has one, else the snapshot an app left and the
/// backlog.
fn attached_screen(reply: &Value, r: &mut impl Read) -> String {
    let n = |k: &str| reply[k].as_u64().unwrap_or(0) as usize;
    let mut screen = vec![0u8; n("screen")];
    let mut snap = vec![0u8; n("snapshot")];
    let mut backlog = vec![0u8; n("backlog")];
    r.read_exact(&mut screen).unwrap();
    r.read_exact(&mut snap).unwrap();
    r.read_exact(&mut backlog).unwrap();
    let mut text = String::from_utf8_lossy(&screen).into_owned();
    if reply["parsed"] == true {
        #[cfg(feature = "vt")]
        text.push_str(
            &abromux_vt::Terminal::from_snapshot(&snap, true)
                .unwrap()
                .screen_text(),
        );
    } else {
        text.push_str(&String::from_utf8_lossy(&snap));
    }
    text + &String::from_utf8_lossy(&backlog)
}

fn sh() -> Value {
    json!(["/bin/sh"])
}

#[test]
fn hello_reports_the_protocol() {
    let sock = server("hello");
    let (reply, ..) = request(&sock, json!({ "op": "hello" }));
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["server"], "abromux");
    assert_eq!(reply["protocol"], wire::PROTOCOL);
    assert_eq!(reply["version"], "test");
}

/// `shutdown` after the app: nothing happens while its link is up; once it
/// goes, the terminals end, the socket goes, and `then` runs.
#[test]
fn shuts_down_once_the_app_is_gone() {
    let sock = server("shutdown");
    let (hello, ..) = request(&sock, json!({ "op": "hello" }));
    assert_eq!(hello["pid"], std::process::id());
    assert!(hello["started"].as_u64().unwrap() > 0, "{hello}");
    let (reply, _r, _w) = request(
        &sock,
        json!({ "op": "spawn", "stream": true, "argv": sh(), "cwd": "/tmp" }),
    );
    let pid = reply["pid"].as_i64().unwrap() as i32;
    let (app, app_r, app_w) = request(&sock, json!({ "op": "app" }));
    assert_eq!(app["ok"], true, "{app}");
    let done = sock.with_file_name("then-ran");
    let (reply, ..) = request(
        &sock,
        json!({
            "op": "shutdown",
            "after_app": true,
            "then": ["/usr/bin/touch", done.to_string_lossy()],
        }),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    std::thread::sleep(Duration::from_millis(200));
    assert!(UnixStream::connect(&sock).is_ok(), "gone before the app");

    drop((app_r, app_w));
    let end = Instant::now() + Duration::from_secs(5);
    while (sock.exists() || !done.exists()) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!sock.exists(), "the socket is left");
    assert!(done.exists(), "`then` didn't run");
    // SAFETY: signal 0 only asks whether the process exists.
    assert_ne!(
        unsafe { libc::kill(pid, 0) },
        0,
        "the shell outlived the server"
    );
}

/// A streamed terminal: input and output in frames, a resize the program
/// sees, a detach that leaves it running with its output kept, and an
/// attach that brings back the app's snapshot and that output.
#[test]
fn streams_a_terminal_and_takes_it_back() {
    let sock = server("stream");
    let env = json!([["PROBE", "streamed"], ["PATH", "/bin:/usr/bin"]]);
    let (reply, mut r, mut w) = request(
        &sock,
        json!({ "op": "spawn", "stream": true, "argv": sh(), "env": env, "cwd": "/tmp" }),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    let id = reply["id"].as_str().unwrap().to_string();

    write_frame(&mut w, wire::INPUT, b"echo $PROBE-$((40+2))\n").unwrap();
    read_until(&mut r, "streamed-42");

    let size = Size {
        cols: 123,
        rows: 45,
        width: 0,
        height: 0,
    };
    write_frame(&mut w, wire::RESIZE, &size.encode()).unwrap();
    write_frame(&mut w, wire::INPUT, b"stty size\n").unwrap();
    read_until(&mut r, "45 123");

    // Quit: the stream ends at DETACHED, and what follows goes to the backlog.
    write_frame(&mut w, wire::SNAPSHOT, b"the screen").unwrap();
    write_frame(&mut w, wire::INPUT, b"sleep 0.3; echo later-$((1+1))\n").unwrap();
    write_frame(&mut w, wire::DETACH, b"").unwrap();
    loop {
        let (kind, _) = read_frame(&mut r)
            .unwrap()
            .expect("DETACHED before the end");
        if kind == wire::DETACHED {
            break;
        }
        assert_eq!(kind, wire::OUTPUT);
    }
    assert!(
        read_frame(&mut r).unwrap().is_none(),
        "closed after DETACHED"
    );
    std::thread::sleep(Duration::from_millis(800));

    let (reply, mut r, _w) = request(
        &sock,
        json!({ "op": "attach", "id": id, "stream": true, "owner": "mac-a" }),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    // The app's own snapshot and the backlog, or (the server parses it)
    // the server's whole screen.
    let screen = attached_screen(&reply, &mut r);
    assert!(screen.contains("later-2"), "{screen:?}");
    if reply["parsed"] != true {
        assert!(screen.starts_with("the screen"), "{screen:?}");
    }

    // Another app streams it too: both see what it prints, either types.
    let (other, mut ro, mut wo) = request(
        &sock,
        json!({ "op": "attach", "id": id, "stream": true, "owner": "mac-b" }),
    );
    assert_eq!(other["ok"], true, "{other}");
    attached_screen(&other, &mut ro);
    write_frame(&mut wo, wire::INPUT, b"echo both-$((2+2))\n").unwrap();
    read_until(&mut ro, "both-4");
    read_until(&mut r, "both-4");

    // The same app coming back on a new connection takes its own over; the
    // other app's stays.
    let (took, mut r2, mut w2) = request(
        &sock,
        json!({ "op": "attach", "id": id, "stream": true, "take": true, "owner": "mac-a" }),
    );
    assert_eq!(took["ok"], true, "{took}");
    assert_eq!(took["backlog"], 0);
    attached_screen(&took, &mut r2);
    while let Some((kind, _)) = read_frame(&mut r).unwrap() {
        assert_eq!(kind, wire::OUTPUT, "the old connection only ends");
    }
    let (r, w) = (&mut r2, &mut w2);
    write_frame(w, wire::INPUT, b"echo still-b\n").unwrap();
    read_until(&mut ro, "still-b");
    drop((ro, wo));

    write_frame(w, wire::INPUT, b"echo again\n").unwrap();
    read_until(r, "again");
    write_frame(w, wire::KILL, b"").unwrap();
    drop(w2);
    std::thread::sleep(Duration::from_millis(100));
    let (gone, ..) = request(&sock, json!({ "op": "attach", "id": id, "stream": true }));
    assert_eq!(gone["ok"], false, "gone after KILL");
}

/// A lost connection is a detach too: the program runs on.
#[test]
fn a_dropped_stream_lets_go() {
    let sock = server("drop");
    let (reply, _r, mut w) = request(
        &sock,
        json!({ "op": "spawn", "stream": true, "argv": sh(), "env": [["PATH", "/bin:/usr/bin"]] }),
    );
    let id = reply["id"].as_str().unwrap().to_string();
    write_frame(&mut w, wire::INPUT, b"sleep 0.2; echo after-drop\n").unwrap();
    drop((w, _r));
    std::thread::sleep(Duration::from_millis(600));
    let (reply, mut r, _w) = request(&sock, json!({ "op": "attach", "id": id, "stream": true }));
    assert_eq!(reply["ok"], true, "{reply}");
    let screen = attached_screen(&reply, &mut r);
    assert!(screen.contains("after-drop"), "{screen:?}");
}

#[test]
fn a_streamed_program_reports_how_it_ended() {
    let sock = server("exit");
    let (reply, mut r, _w) = request(
        &sock,
        json!({ "op": "spawn", "stream": true, "argv": ["/bin/sh", "-c", "echo bye; exit 3"] }),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    loop {
        let (kind, p) = read_frame(&mut r).unwrap().expect("EXIT before the end");
        if kind == wire::EXIT {
            let v: Value = serde_json::from_slice(&p).unwrap();
            assert_eq!(v["code"], 3);
            break;
        }
    }
    assert!(read_frame(&mut r).unwrap().is_none());
}

/// A streamed spawn with no argv runs the server's user's shell, with the
/// server's environment under the app's variables, and a `command`.
#[test]
fn a_streamed_spawn_uses_this_machines_shell_and_env() {
    let sock = server("env");
    let (reply, mut r, _w) = request(
        &sock,
        json!({
            "op": "spawn", "stream": true, "argv": [],
            "command": "echo \"[$PROBE][${HOME:+home}]\"",
            "env": [["PROBE", "app"]],
            "cwd": "/nonexistent/abromux"
        }),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    read_until(&mut r, "[app][home]");
}

/// A program flooding a streamed app that doesn't read: the server stops
/// reading the PTY instead of queueing without bound, and stays responsive.
#[test]
fn a_slow_app_holds_the_program_back() {
    let sock = server("flood");
    let (reply, _r, _w) = request(
        &sock,
        json!({ "op": "spawn", "stream": true, "argv": ["/bin/sh", "-c", "yes flood"] }),
    );
    assert_eq!(reply["ok"], true);
    std::thread::sleep(Duration::from_millis(500));
    let start = Instant::now();
    let (hello, ..) = request(&sock, json!({ "op": "hello" }));
    assert_eq!(hello["ok"], true);
    assert!(start.elapsed() < Duration::from_millis(500));
}

#[test]
fn bad_requests_are_refused() {
    let sock = server("bad");
    let (reply, ..) = request(&sock, json!({ "op": "nope" }));
    assert_eq!(reply["ok"], false);
    let (reply, ..) = request(
        &sock,
        json!({ "op": "attach", "id": "1-1", "stream": true }),
    );
    assert_eq!(reply["ok"], false);
}

// ---- the control socket -------------------------------------------------

/// A server with a control socket, in a thread.
fn server_with_control(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("abx-c-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let sock = dir.join("s.sock");
    let control = dir.join("c.sock");
    let (s, c) = (sock.clone(), control.clone());
    std::thread::spawn(move || {
        let opts = Options {
            version: "test".into(),
            control: Some(c),
            ..Default::default()
        };
        serve(&s, &opts)
    });
    while UnixStream::connect(&control).is_err() {
        std::thread::sleep(Duration::from_millis(10));
    }
    (sock, control)
}

/// One control call: `abromux`'s round trip.
fn ctl(control: &Path, method: &str, params: Value) -> Value {
    let mut conn = UnixStream::connect(control).unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    writeln!(
        conn,
        "{}",
        json!({ "id": 7, "method": method, "params": params })
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// The app's link: its reader, and a function that answers each control
/// connection the server hands it with `answer`.
fn app_link(sock: &Path) -> (BufReader<UnixStream>, UnixStream) {
    let (reply, mut r, w) = request(sock, json!({ "op": "app" }));
    assert_eq!(reply["ok"], true, "{reply}");
    // The server's model comes first: the app's replica starts from it.
    let first = next_msg(&mut r, "model");
    assert!(first["model"].is_object(), "{first}");
    (r, w)
}

/// The next message on the app's link that has `key`.
fn next_msg(link: &mut BufReader<UnixStream>, key: &str) -> Value {
    loop {
        let mut line = String::new();
        assert!(
            link.read_line(&mut line).unwrap() > 0,
            "the link closed before {key}"
        );
        let v: Value = serde_json::from_str(&line).unwrap();
        if !v[key].is_null() {
            return v;
        }
    }
}

/// Take the next `{"open":N}` from the link, open the app's side and
/// answer one request on it the way `f` says.
fn serve_one(sock: &Path, link: &mut BufReader<UnixStream>, f: impl Fn(&Value) -> Value) -> u64 {
    let open = next_msg(link, "open");
    let n = open["open"].as_u64().expect("an open");
    let mut side = UnixStream::connect(sock).unwrap();
    side.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    writeln!(side, "{}", json!({ "op": "control", "conn": n })).unwrap();
    let mut r = BufReader::new(side.try_clone().unwrap());
    let mut req = String::new();
    r.read_line(&mut req).unwrap();
    let req: Value = serde_json::from_str(&req).unwrap();
    let out = f(&req);
    writeln!(side, "{out}").unwrap();
    n
}

#[test]
fn without_the_app_the_server_answers_and_keeps() {
    let (sock, control) = server_with_control("away");
    assert_eq!(ctl(&control, "system.ping", json!({}))["result"], "pong");
    let r = ctl(&control, "status.set", json!({ "key": "k", "value": "v" }));
    assert_eq!(r["result"]["queued"], true, "{r}");
    let r = ctl(&control, "window.focus", json!({}));
    assert_eq!(r["code"], "app_closed");
    let (hello, ..) = request(&sock, json!({ "op": "hello" }));
    assert_eq!(hello["protocol"], 3);
    assert_eq!(hello["app"], false);
    assert_eq!(hello["control"], json!(control));
    let id = hello["host_id"].as_str().unwrap().to_string();
    assert_eq!(id.len(), 24);
    let (again, ..) = request(&sock, json!({ "op": "hello" }));
    assert_eq!(
        again["host_id"],
        id.as_str(),
        "the same machine says the same"
    );
}

#[test]
fn with_the_app_calls_go_to_it_and_kept_ones_are_replayed() {
    let (sock, control) = server_with_control("app");
    // Kept while away.
    ctl(
        &control,
        "notification.create",
        json!({ "body": "while away" }),
    );

    let (mut link, _w) = app_link(&sock);
    let (second, ..) = request(&sock, json!({ "op": "app" }));
    assert_eq!(second["ok"], false, "one app at a time");
    // First the replay of what was kept.
    let n = serve_one(&sock, &mut link, |req| {
        assert_eq!(req["method"], "notification.create");
        assert_eq!(req["params"]["body"], "while away");
        json!({ "id": req["id"], "ok": true, "result": {} })
    });
    assert_eq!(n, 0, "the replay is connection 0");

    // Then a live call, answered by the app.
    let c = control.clone();
    let caller = std::thread::spawn(move || ctl(&c, "window.focus", json!({})));
    serve_one(&sock, &mut link, |req| {
        assert_eq!(req["method"], "window.focus");
        json!({ "id": req["id"], "ok": true, "result": "focused by the app" })
    });
    let r = caller.join().unwrap();
    assert_eq!(r["result"], "focused by the app");

    // State the app sends is what the server answers with once it's gone.
    writeln!(
        &_w,
        "{}",
        json!({ "op": "state", "workspaces": [{ "ref": "workspace:3", "name": "VPS", "selected": true, "surfaces": [] }] })
    )
    .unwrap();
    drop((link, _w));
    std::thread::sleep(Duration::from_millis(100));
    let r = ctl(&control, "workspace.list", json!({}));
    assert_eq!(r["result"][0]["name"], "VPS", "{r}");
    let r = ctl(&control, "status.set", json!({ "key": "k", "value": "v" }));
    assert_eq!(r["result"]["workspace"], "workspace:3");
}

/// A call waiting for the app when its link drops is answered by the server.
#[test]
fn a_call_waiting_on_a_gone_app_is_answered_by_the_server() {
    let (sock, control) = server_with_control("gone");
    let (mut link, w) = app_link(&sock);
    let c = control.clone();
    let caller = std::thread::spawn(move || ctl(&c, "system.ping", json!({})));
    next_msg(&mut link, "open");
    drop((link, w));
    let r = caller.join().unwrap();
    assert_eq!(r["result"], "pong");
}

/// `{"op":"control"}` on the server's own socket is a control connection
/// (what `--server` sends over ssh).
#[test]
fn control_over_the_server_socket() {
    let (sock, _control) = server_with_control("direct");
    let mut conn = UnixStream::connect(&sock).unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(
        conn,
        "{}\n{}\n",
        json!({ "op": "control" }),
        json!({ "id": 1, "method": "system.ping" })
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line).unwrap();
    assert!(line.contains("pong"), "{line}");
}

/// Many starting at once: one serves, the others leave it to it.
#[test]
fn only_one_server_per_socket() {
    let dir = std::env::temp_dir().join(format!("abx-race-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let sock = dir.join("s.sock");
    let started: Vec<_> = (0..8)
        .map(|_| {
            let s = sock.clone();
            std::thread::spawn(move || {
                let opts = Options {
                    version: "test".into(),
                    ..Default::default()
                };
                let t = Instant::now();
                let _ = serve(&s, &opts);
                t.elapsed()
            })
        })
        .collect();
    while UnixStream::connect(&sock).is_err() {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(300));
    // All but one returned at once; the one serving is still at it.
    let done = started.iter().filter(|h| h.is_finished()).count();
    assert_eq!(done, 7, "seven left it to the first");
    let (hello, ..) = request(&sock, json!({ "op": "hello" }));
    assert_eq!(hello["ok"], true);
}

// ---- several clients, server-side parsing (phase 4) ------------------------

/// What `terms` says about terminal `id`.
fn term_info(sock: &Path, id: &str) -> Value {
    let (r, ..) = request(sock, json!({ "op": "terms" }));
    r["terms"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .cloned()
        .unwrap_or(Value::Null)
}

/// A terminal nobody watches keeps being parsed: its title, and a
/// notification it prints is kept for the app.
#[cfg(feature = "vt")]
#[test]
fn parses_what_nobody_watches() {
    let (sock, control) = server_with_control("parse");
    let env = json!([
        ["ABROMUX_SURFACE_ID", "surface:5"],
        ["PATH", "/bin:/usr/bin"]
    ]);
    let (reply, mut r, mut w) = request(
        &sock,
        json!({ "op": "spawn", "stream": true, "argv": sh(), "env": env }),
    );
    let id = reply["id"].as_str().unwrap().to_string();
    write_frame(&mut w, wire::DETACH, b"").unwrap();
    while read_frame(&mut r).unwrap().is_some() {}
    // Printed while nobody watches.
    let (reply2, mut r2, mut w2) =
        request(&sock, json!({ "op": "attach", "id": id, "stream": true }));
    attached_screen(&reply2, &mut r2);
    // (attach to type, then let go again)
    write_frame(
        &mut w2,
        wire::INPUT,
        b"sleep 0.3; printf '\\033]2;building\\007\\033]9;tests passed\\007'\n",
    )
    .unwrap();
    write_frame(&mut w2, wire::DETACH, b"").unwrap();
    while read_frame(&mut r2).unwrap().is_some() {}
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(term_info(&sock, &id)["title"], "building");
    let n = ctl(&control, "notification.list", json!({}));
    let list = n["result"].as_array().unwrap();
    assert!(
        list.iter()
            .any(|x| x["body"] == "tests passed" && x["surface"] == "surface:5"),
        "{n}"
    );
}

/// Another app with no screen of its own gets the server's.
#[cfg(feature = "vt")]
#[test]
fn a_fresh_client_gets_the_parsed_screen() {
    let sock = server("fresh");
    let (reply, mut r, mut w) = request(
        &sock,
        json!({ "op": "spawn", "stream": true, "argv": sh(), "env": [["PATH", "/bin:/usr/bin"]] }),
    );
    let id = reply["id"].as_str().unwrap().to_string();
    write_frame(&mut w, wire::INPUT, b"echo on-the-screen\n").unwrap();
    read_until(&mut r, "on-the-screen");
    let (other, mut ro, _wo) = request(
        &sock,
        json!({ "op": "attach", "id": id, "stream": true, "fresh": true }),
    );
    assert_eq!(other["parsed"], true, "{other}");
    let mut snap = vec![0u8; other["snapshot"].as_u64().unwrap() as usize];
    ro.read_exact(&mut snap).unwrap();
    let screen = abromux_vt::Terminal::from_snapshot(&snap, true)
        .unwrap()
        .screen_text();
    assert!(screen.contains("on-the-screen"), "{screen}");
}

/// A streamed attach to a terminal a local app holds asks the app to let
/// go, and is served once it has.
#[test]
fn a_second_client_asks_the_local_app_to_share() {
    let (sock, _control) = server_with_control("share");
    // The local app: its link, and a terminal it holds (the descriptor
    // comes with the reply; this test only needs the connection).
    let (mut link, _lw) = app_link(&sock);
    let (reply, hr, holder) = request(
        &sock,
        json!({ "op": "spawn", "argv": sh(), "env": [["PATH", "/bin:/usr/bin"]] }),
    );
    let id = reply["id"].as_str().unwrap().to_string();
    assert_eq!(term_info(&sock, &id)["held"], true);

    // Another app wants it.
    let s = sock.clone();
    let i = id.clone();
    let other = std::thread::spawn(move || {
        let (reply, r, w) = request(
            &s,
            json!({ "op": "attach", "id": i, "stream": true, "fresh": true }),
        );
        (reply, r, w)
    });
    let msg = next_msg(&mut link, "release");
    assert_eq!(msg["release"], id.as_str(), "the app is asked to share");
    // The app lets go (and would stream it itself now).
    drop((hr, holder));
    let (reply, mut r, mut w) = other.join().unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    let mut skip = vec![
        0u8;
        reply["snapshot"].as_u64().unwrap() as usize
            + reply["backlog"].as_u64().unwrap() as usize
    ];
    r.read_exact(&mut skip).unwrap();
    write_frame(&mut w, wire::INPUT, b"echo shared-$((3*3))\n").unwrap();
    read_until(&mut r, "shared-9");
    assert_eq!(term_info(&sock, &id)["held"], false);
    assert_eq!(term_info(&sock, &id)["streams"], 1);
}

/// Once the other app leaves, the local app (streaming it now) is told it
/// can hold it again.
#[test]
fn the_local_app_is_told_to_hold_it_again() {
    let (sock, _control) = server_with_control("reclaim");
    let (reply, r, w) = request(&sock, json!({ "op": "app", "owner": "mac-a" }));
    assert_eq!(reply["ok"], true);
    let mut link = r;
    next_msg(&mut link, "model");
    let _lw = w;
    let (reply, _ra, _wa) = request(
        &sock,
        json!({ "op": "spawn", "stream": true, "argv": sh(), "owner": "mac-a" }),
    );
    let id = reply["id"].as_str().unwrap().to_string();
    let (other, rb, wb) = request(
        &sock,
        json!({ "op": "attach", "id": id, "stream": true, "owner": "mac-b" }),
    );
    assert_eq!(other["ok"], true);
    drop((rb, wb));
    let msg = next_msg(&mut link, "reclaim");
    assert_eq!(msg["reclaim"], id.as_str(), "{msg}");
}

/// A port forwarded through the server: `connect`, then bytes both ways.
#[test]
fn forwards_a_port() {
    let sock = server("forward");
    let web = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = web.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut c, _) = web.accept().unwrap();
        let mut req = [0u8; 4];
        c.read_exact(&mut req).unwrap();
        c.write_all(b"pong").unwrap();
    });
    let (ports, ..) = request(&sock, json!({ "op": "ports" }));
    assert!(
        ports["ports"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["port"] == port),
        "{ports}"
    );
    let (reply, mut r, mut w) = request(&sock, json!({ "op": "connect", "port": port }));
    assert_eq!(reply["ok"], true, "{reply}");
    w.write_all(b"ping").unwrap();
    let mut back = [0u8; 4];
    r.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"pong");
    let (refused, ..) = request(&sock, json!({ "op": "connect", "port": 1 }));
    assert_eq!(refused["ok"], false);
}

// ---- the model replica (phase 2) -------------------------------------------

#[test]
fn keeps_a_replica_of_the_apps_model() {
    use abromux_model::{Event, Model, Node, Workspace, stamp};
    let (sock, _control) = server_with_control("model");
    let (mut link, mut lw) = app_link(&sock);
    // Someone watching from the start.
    let (snap, mut sub, _sw) = request(&sock, json!({ "op": "subscribe" }));
    assert_eq!(snap["model"]["seq"], 0);

    let ws = |id: u64, name: &str| Workspace {
        id,
        name: name.into(),
        layout: Node::default(),
        ..Default::default()
    };
    let events = stamp(
        0,
        vec![
            Event::Workspace {
                index: 0,
                workspace: Box::new(ws(1, "home")),
            },
            Event::Workspace {
                index: 1,
                workspace: Box::new(ws(2, "vps")),
            },
            Event::Selected { id: Some(2) },
        ],
    );
    writeln!(lw, "{}", json!({ "op": "events", "events": events })).unwrap();
    for want in 1..=3 {
        let mut line = String::new();
        sub.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["seq"], want, "{v}");
    }
    let (m, ..) = request(&sock, json!({ "op": "model" }));
    let m: Model = serde_json::from_value(m["model"].clone()).unwrap();
    assert_eq!((m.seq, m.workspaces.len(), m.selected), (3, 2, Some(2)));

    // A gap: the app is asked for the whole model, which subscribers get.
    let late = stamp(5, vec![Event::Removed { id: 1 }]);
    writeln!(lw, "{}", json!({ "op": "events", "events": late })).unwrap();
    next_msg(&mut link, "resync");
    let whole = Model {
        seq: 6,
        workspaces: vec![ws(2, "vps")],
        selected: Some(2),
    };
    writeln!(lw, "{}", json!({ "op": "model", "model": whole })).unwrap();
    let mut line = String::new();
    sub.read_line(&mut line).unwrap();
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["model"]["seq"], 6, "{v}");
    let (m, ..) = request(&sock, json!({ "op": "model" }));
    assert_eq!(m["model"]["workspaces"][0]["name"], "vps");
}

/// The server is the source of the model: the app proposes, the server
/// stamps; what the server owns (status, progress, names) it answers itself
/// and has the app mirror; the rest goes to the app.
#[test]
fn the_server_owns_the_model() {
    use abromux_model::{Event, Node, Tab, Workspace};
    let (sock, control) = server_with_control("owns");
    let (mut link, mut lw) = app_link(&sock);
    let ws = Workspace {
        id: 4,
        name: "vps".into(),
        layout: Node::Pane {
            id: 1,
            active: 0,
            tabs: vec![Tab {
                surface: 7,
                kind: "terminal".into(),
                ..Default::default()
            }],
        },
        ..Default::default()
    };
    // The app proposes; the server stamps it and says so.
    let change = vec![Event::Workspace {
        index: 0,
        workspace: Box::new(ws),
    }];
    writeln!(lw, "{}", json!({ "op": "change", "events": change })).unwrap();
    let applied = next_msg(&mut link, "applied");
    assert_eq!(applied["from"], "app");
    assert_eq!(applied["applied"][0]["seq"], 1);

    // An agent's status, from its terminal: the server answers.
    let r = ctl(
        &control,
        "status.set",
        json!({ "key": "tests", "value": "42 passed", "caller": { "surface": "surface:7" } }),
    );
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["result"]["workspace"], "workspace:4");
    let m = next_msg(&mut link, "mirror");
    assert_eq!(m["mirror"]["method"], "status.set");
    assert_eq!(m["mirror"]["params"]["workspace"], "workspace:4");
    assert_eq!(m["applied"][0]["seq"], 2);
    let (model, ..) = request(&sock, json!({ "op": "model" }));
    assert_eq!(
        model["model"]["workspaces"][0]["status"][0]["value"],
        "42 passed"
    );

    // Anything else is the app's to answer.
    let c = control.clone();
    let caller = std::thread::spawn(move || ctl(&c, "window.focus", json!({})));
    serve_one(&sock, &mut link, |req| {
        assert_eq!(req["method"], "window.focus");
        json!({ "id": req["id"], "ok": true, "result": "the app's" })
    });
    assert_eq!(caller.join().unwrap()["result"], "the app's");

    // With the app away the server still owns it, and keeps the call for
    // the app to mirror when it's back.
    drop((link, lw));
    std::thread::sleep(Duration::from_millis(100));
    let r = ctl(
        &control,
        "workspace.rename",
        json!({ "title": "VPS", "workspace": "workspace:4" }),
    );
    assert_eq!(r["result"]["name"], "VPS");
    let (model, ..) = request(&sock, json!({ "op": "model" }));
    assert_eq!(model["model"]["workspaces"][0]["name"], "VPS");
    let (mut link, _lw) = app_link(&sock);
    let n = serve_one(&sock, &mut link, |req| {
        assert_eq!(req["method"], "workspace.rename");
        assert_eq!(req["params"]["workspace"], "workspace:4");
        json!({ "id": req["id"], "ok": true, "result": {} })
    });
    assert_eq!(n, 0, "the replay");
}

/// A dev server starting while the app watches is offered to it.
#[test]
fn tells_the_app_about_new_ports() {
    let (sock, _control) = server_with_control("ports");
    let (mut link, mut lw) = app_link(&sock);
    writeln!(lw, "{}", json!({ "op": "watch-ports" })).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let dev = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = dev.local_addr().unwrap().port();
    link.get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let msg = next_msg(&mut link, "ports_new");
    assert!(
        msg["ports_new"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["port"] == port),
        "{msg}"
    );
}

/// A model method that makes views: the app carries it out, and the server
/// commits the model change before the caller hears back; the caller's next
/// request waits its turn.
#[test]
fn the_server_commits_what_the_app_carries_out() {
    use abromux_model::{Event, Node, Workspace};
    let (sock, control) = server_with_control("exec");
    let (mut link, mut lw) = app_link(&sock);
    let c = control.clone();
    let caller = std::thread::spawn(move || {
        let mut conn = UnixStream::connect(&c).unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        // Two at once: the second waits for the first.
        write!(
            conn,
            "{}\n{}\n",
            json!({ "id": 1, "method": "workspace.create", "params": { "name": "new" } }),
            json!({ "id": 2, "method": "workspace.list", "params": {} })
        )
        .unwrap();
        let mut r = BufReader::new(conn);
        let mut a = String::new();
        let mut b = String::new();
        r.read_line(&mut a).unwrap();
        r.read_line(&mut b).unwrap();
        (
            serde_json::from_str::<Value>(&a).unwrap(),
            serde_json::from_str::<Value>(&b).unwrap(),
        )
    });
    let exec = next_msg(&mut link, "exec");
    assert_eq!(exec["exec"]["method"], "workspace.create");
    let made = Workspace {
        id: 9,
        name: "new".into(),
        layout: Node::default(),
        ..Default::default()
    };
    writeln!(
        lw,
        "{}",
        json!({
            "op": "done", "token": exec["exec"]["token"], "ok": true,
            "result": { "ref": "workspace:9" },
            "events": [Event::Workspace { index: 0, workspace: Box::new(made) }],
        })
    )
    .unwrap();
    let (a, b) = caller.join().unwrap();
    assert_eq!(a["id"], 1);
    assert_eq!(a["result"]["ref"], "workspace:9");
    // Committed before the answer: the server's own list has it.
    assert_eq!(b["id"], 2);
    assert_eq!(b["result"][0]["ref"], "workspace:9", "{b}");
    let echo = next_msg(&mut link, "applied");
    assert_eq!(echo["from"], "app");
}

/// Another client changes the model: the server stamps it, answers with
/// the new seq and has the app's views follow (`from: "client"`). With no
/// app to make views, it's refused.
#[test]
fn a_client_changes_the_model_and_the_app_follows() {
    use abromux_model::{Event, Node, Workspace};
    let (sock, _control) = server_with_control("client-change");
    let change = json!({
        "op": "change",
        "events": [Event::Workspace {
            index: 0,
            workspace: Box::new(Workspace { id: 7, name: "from a phone".into(), layout: Node::default(), ..Default::default() }),
        }],
    });
    let ask = |v: &Value| {
        let mut c = UnixStream::connect(&sock).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        writeln!(c, "{v}").unwrap();
        let mut line = String::new();
        BufReader::new(c).read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };
    let refused = ask(&change);
    assert_eq!(refused["code"], "app_closed", "{refused}");
    let (mut link, _lw) = app_link(&sock);
    let ok = ask(&change);
    assert_eq!(ok["ok"], true, "{ok}");
    let seq = ok["seq"].as_u64().unwrap();
    let applied = next_msg(&mut link, "applied");
    assert_eq!(applied["from"], "client");
    assert_eq!(applied["applied"][0]["seq"].as_u64(), Some(seq));
    assert_eq!(applied["applied"][0]["workspace"]["name"], "from a phone");
}

/// A phone's new tab, with no app here to make it: not in a workspace on
/// another machine (a shell here would only look like it's there), but in
/// one this server's terminals are in, whatever host an app names it.
#[test]
fn a_phone_tab_isnt_started_here_for_another_machine() {
    let (sock, control) = server_with_control("hosted");
    let phone = |method: &str, mut p: Value| {
        p["client"] = json!("phone:t");
        ctl(&control, method, p)
    };
    let (mut link, mut lw) = app_link(&sock);
    let made = phone("workspace.create", json!({ "focus": false }));
    let here = made["result"]["ref"].as_str().unwrap_or_else(|| panic!("{made}")).to_string();
    // The app names this server's host on its workspace, and has one on
    // another host in this server's model too.
    writeln!(lw, "{}", json!({ "op": "sync" })).unwrap();
    let mut m = next_msg(&mut link, "model")["model"].clone();
    m["workspaces"][0]["host"] = json!("vps");
    let mut there = m["workspaces"][0].clone();
    there["id"] = json!(50);
    there["host"] = json!("other");
    there["layout"] = json!({ "kind": "pane", "id": 50, "tabs": [{ "surface": 50, "kind": "terminal", "title": "sh", "held": "not-here" }], "active": 0 });
    m["workspaces"].as_array_mut().unwrap().push(there);
    writeln!(lw, "{}", json!({ "op": "model", "model": m })).unwrap();
    writeln!(lw, "{}", json!({ "op": "sync" })).unwrap();
    let now = next_msg(&mut link, "model");
    assert_eq!(now["model"]["workspaces"][1]["id"], 50, "{now}");

    let refused = phone("surface.create", json!({ "workspace": "workspace:50" }));
    assert!(refused["error"].as_str().is_some_and(|e| e.contains("another machine")), "{refused}");
    let ok = phone("surface.create", json!({ "workspace": here, "focus": false }));
    assert_eq!(ok["ok"], true, "{ok}");
}

/// An app that says what it followed (`acks`): a client's change it went
/// without following is the next app's, as the model has it then; once
/// one says it followed it, it's no one's.
#[test]
fn a_change_the_app_didnt_follow_goes_to_the_next_one() {
    use abromux_model::{Event, Node, Workspace};
    let (sock, _control) = server_with_control("followed");
    let attach = || {
        for _ in 0..200 {
            let (reply, mut r, w) = request(&sock, json!({ "op": "app", "acks": true }));
            if reply["ok"] == true {
                next_msg(&mut r, "model");
                return (r, w);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no app attached");
    };
    let named = |name: &str| Event::Workspace {
        index: 0,
        workspace: Box::new(Workspace {
            id: 7,
            name: name.into(),
            layout: Node::default(),
            ..Default::default()
        }),
    };

    let (mut link, mut lw) = attach();
    let (ok, ..) = request(&sock, json!({ "op": "change", "events": [named("from a phone")] }));
    assert_eq!(ok["ok"], true, "{ok}");
    let seq = next_msg(&mut link, "applied")["applied"][0]["seq"].as_u64().unwrap();
    // The app changes it too, then ends without saying it followed.
    writeln!(lw, "{}", json!({ "op": "change", "events": [named("by the app")], "base": seq })).unwrap();
    assert_eq!(next_msg(&mut link, "applied")["from"], "app");
    drop((link, lw));

    // The next app has it, as it is now.
    let (mut link, mut lw) = attach();
    let replay = next_msg(&mut link, "applied");
    assert_eq!(replay["from"], "client");
    assert_eq!(replay["applied"].as_array().unwrap().len(), 1, "{replay}");
    assert_eq!(replay["applied"][0]["seq"].as_u64(), Some(seq));
    assert_eq!(replay["applied"][0]["workspace"]["name"], "by the app");
    writeln!(lw, "{}", json!({ "op": "followed", "seq": seq })).unwrap();
    // A round trip after it, so the server has taken it.
    writeln!(lw, "{}", json!({ "op": "sync" })).unwrap();
    next_msg(&mut link, "model");
    drop((link, lw));

    // Followed: the next app has nothing to replay.
    let (mut link, _lw) = attach();
    link.get_ref().set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    let mut line = String::new();
    while matches!(link.read_line(&mut line), Ok(n) if n > 0) {
        assert!(!line.contains("\"applied\""), "replayed again: {line}");
        line.clear();
    }
}

/// The app's proposals are merged with what changed since the model they
/// were made against: another client's change to a workspace stands; what
/// the server owns (a status) is kept, with the app's layout.
#[test]
fn the_apps_stale_proposals_are_merged() {
    use abromux_model::{Event, Node, Tab, Workspace};
    let (sock, control) = server_with_control("merge");
    let (mut link, mut lw) = app_link(&sock);
    let ws = |name: &str, tabs: &[u64]| Workspace {
        id: 1,
        name: name.into(),
        layout: Node::Pane {
            id: 1,
            tabs: tabs
                .iter()
                .map(|&s| Tab {
                    surface: s,
                    kind: "terminal".into(),
                    ..Default::default()
                })
                .collect(),
            active: 0,
        },
        ..Default::default()
    };
    let propose = |lw: &mut UnixStream, w: Workspace, base: u64| {
        writeln!(lw, "{}", json!({ "op": "change", "base": base, "events": [Event::Workspace { index: 0, workspace: Box::new(w) }] })).unwrap();
    };
    let model = || {
        let mut c = UnixStream::connect(&sock).unwrap();
        writeln!(c, "{}", json!({ "op": "model" })).unwrap();
        let mut line = String::new();
        BufReader::new(c).read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["model"].clone()
    };
    // The app makes the workspace: seq 1.
    propose(&mut lw, ws("one", &[1]), 0);
    assert_eq!(next_msg(&mut link, "applied")["applied"][0]["seq"], 1);

    // Another client adds a tab (seq 2); the app, not having seen it yet,
    // proposes a version made against seq 1: the client's stands.
    let mut c = UnixStream::connect(&sock).unwrap();
    writeln!(c, "{}", json!({ "op": "change", "events": [Event::Workspace { index: 0, workspace: Box::new(ws("one", &[1, 0])) }] })).unwrap();
    let mut line = String::new();
    BufReader::new(c).read_line(&mut line).unwrap();
    assert_eq!(next_msg(&mut link, "applied")["from"], "client");
    propose(&mut lw, ws("one", &[1, 5]), 1);
    let echo = next_msg(&mut link, "applied");
    assert_eq!(echo["applied"], json!([]), "dropped: {echo}");
    let tabs = |m: &Value| {
        m["workspaces"][0]["layout"]["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["surface"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(tabs(&model()), vec![1, 0]);

    // Having followed it (base 2), the app's version goes in: seq 3.
    propose(&mut lw, ws("one", &[1, 7]), 2);
    assert_eq!(next_msg(&mut link, "applied")["applied"][0]["seq"], 3);

    // The server sets a status (an owned method: seq 4); the app's next
    // proposal, made against seq 3, keeps its tabs and the status.
    let mut c = UnixStream::connect(&control).unwrap();
    writeln!(c, "{}", json!({ "id": 1, "method": "status.set", "params": { "workspace": "workspace:1", "key": "build", "value": "ok" } })).unwrap();
    let mut line = String::new();
    BufReader::new(c).read_line(&mut line).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["ok"],
        true,
        "{line}"
    );
    next_msg(&mut link, "mirror");
    propose(&mut lw, ws("one", &[1, 7, 9]), 3);
    next_msg(&mut link, "applied");
    let m = model();
    assert_eq!(tabs(&m), vec![1, 7, 9]);
    assert_eq!(m["workspaces"][0]["status"][0]["value"], "ok", "{m}");
}

/// A program that lets go of its terminal before it ends: the server
/// doesn't wait for it on its loop (others are answered meanwhile), and
/// the stream still gets its exit code once it's reaped.
#[test]
fn an_ending_program_doesnt_hold_the_server_up() {
    let sock = server("ending");
    let (reply, mut r, _w) = request(
        &sock,
        json!({ "op": "spawn", "stream": true, "argv": ["/bin/sh", "-c", "exec >/dev/null 2>&1 </dev/null; sleep 0.25; exit 5"] }),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    // The terminal's output ends at once; the program 250 ms later.
    std::thread::sleep(Duration::from_millis(60));
    let t = std::time::Instant::now();
    let (hello, _, _) = request(&sock, json!({ "op": "hello" }));
    assert_eq!(hello["ok"], true);
    assert!(
        t.elapsed() < Duration::from_millis(100),
        "hello took {:?}",
        t.elapsed()
    );
    loop {
        let (kind, p) = read_frame(&mut r).unwrap().expect("EXIT before the end");
        if kind == wire::EXIT {
            let v: Value = serde_json::from_slice(&p).unwrap();
            assert_eq!(v["code"], 5, "{v}");
            break;
        }
    }
}

/// The palette's commands are the server's: listed for where the caller
/// is and run here, with no app; workspace folders among them (a phone's
/// New Workspace Folder and Clean Up on a host with no app).
#[test]
fn the_server_runs_the_palettes_commands() {
    let root = std::env::temp_dir().join(format!("abx-cmd-ws-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    // SAFETY: only this test reads it.
    unsafe { std::env::set_var("ABROMUX_WORKSPACES_DIR", &root) };
    let (_sock, control) = server_with_control("commands");
    let phone = |method: &str, mut p: Value| {
        p["client"] = json!("phone:t");
        ctl(&control, method, p)
    };
    let ids = |list: &Value| -> Vec<String> {
        list["result"]
            .as_array()
            .unwrap_or_else(|| panic!("{list}"))
            .iter()
            .map(|c| c["id"].as_str().unwrap().to_string())
            .collect()
    };
    let none = phone("command.list", json!({}));
    assert!(ids(&none).contains(&"workspace.new".to_string()), "{none}");
    assert!(!ids(&none).contains(&"tab.close".to_string()), "{none}");

    let made = phone(
        "command.run",
        json!({ "command": "workspace.new", "focus": false }),
    );
    let w = made["result"]["ref"]
        .as_str()
        .unwrap_or_else(|| panic!("{made}"))
        .to_string();
    let s = made["result"]["surface"].as_str().unwrap().to_string();
    let here = phone("command.list", json!({ "workspace": w, "surface": s }));
    for want in ["workspace.rename", "tab.new", "tab.close", "terminal.clear"] {
        assert!(ids(&here).contains(&want.to_string()), "{want}: {here}");
    }
    // What needs input says so, and doesn't run without it.
    let refused = phone(
        "command.run",
        json!({ "command": "workspace.rename", "workspace": w }),
    );
    assert_eq!(refused["ok"], false, "{refused}");
    let ok = phone(
        "command.run",
        json!({ "command": "workspace.rename", "workspace": w, "input": "Renamed" }),
    );
    assert_eq!(ok["ok"], true, "{ok}");
    let ok = phone(
        "command.run",
        json!({ "command": "workspace.group", "workspace": w, "input": "Mine" }),
    );
    assert_eq!(ok["ok"], true, "{ok}");
    let tree = phone("workspace.tree", json!({ "workspace": w }));
    assert_eq!(tree["result"][0]["name"], "Renamed", "{tree}");
    assert_eq!(tree["result"][0]["group"], "group:1", "{tree}");
    let unknown = phone("command.run", json!({ "command": "nope" }));
    assert_eq!(unknown["ok"], false, "{unknown}");

    // A workspace folder, made and cleaned up from the phone's calls.
    let listed = phone("action.list", json!({}));
    assert!(
        listed.to_string().contains("new_workspace_folder"),
        "{listed}"
    );
    let f = phone(
        "folder.create",
        json!({ "name": "fix login", "focus": false }),
    );
    let fw = f["result"]["ref"]
        .as_str()
        .unwrap_or_else(|| panic!("{f}"))
        .to_string();
    let tree = phone("workspace.tree", json!({ "workspace": fw }));
    let home = tree["result"][0]["home"]
        .as_str()
        .unwrap_or_else(|| panic!("{tree}"))
        .to_string();
    assert!(Path::new(&home).starts_with(&root), "{home}");
    assert!(Path::new(&home).join("AGENTS.md").is_file());
    let listed = phone("command.list", json!({ "workspace": fw }));
    assert!(
        ids(&listed).contains(&"workspace.folder.clean_up".to_string()),
        "{listed}"
    );
    let c = phone("folder.clean_up", json!({ "workspace": fw }));
    assert_eq!(c["ok"], true, "{c}");
    assert!(Path::new(&home).join(".abromux/cleanup.md").is_file());
    let tree = phone("workspace.tree", json!({ "workspace": fw }));
    let tabs = &tree["result"][0]["panes"][0]["surfaces"];
    assert_eq!(tabs.as_array().map(Vec::len), Some(2), "{tree}");

    let gone = phone(
        "command.run",
        json!({ "command": "workspace.close", "workspace": w }),
    );
    assert_eq!(gone["ok"], true, "{gone}");
    let all = phone("workspace.tree", json!({ "all": true }));
    assert!(!all.to_string().contains("Renamed"), "{all}");
    let _ = std::fs::remove_dir_all(&root);
}

/// With the app attached, a command still runs in the server, and the app
/// follows what it changed.
#[test]
fn the_app_follows_a_command() {
    let (sock, control) = server_with_control("cmd-app");
    let made = ctl(
        &control,
        "command.run",
        json!({ "command": "workspace.new", "focus": false, "client": "phone:t" }),
    );
    let w = made["result"]["ref"]
        .as_str()
        .unwrap_or_else(|| panic!("{made}"))
        .to_string();
    let (mut link, _lw) = app_link(&sock);
    let ok = ctl(
        &control,
        "command.run",
        json!({ "command": "workspace.rename", "workspace": w, "input": "From the phone" }),
    );
    assert_eq!(ok["ok"], true, "{ok}");
    // (What the server made before it attached comes first, replayed.)
    let applied = loop {
        let a = next_msg(&mut link, "applied");
        if a.to_string().contains("From the phone") {
            break a;
        }
    };
    assert_eq!(applied["from"], "client", "{applied}");
}
