//! The restore drill (D21), through the real binary: an install with the sample household, a
//! binding with a secret, a safe-mode PIN, an admin session and a paired screen is exported, wiped
//! and restored. Everything comes back but what must not leave the install, and the export file
//! holds none of that either.

use den_dash::capability::{Binding, Capability};
use den_dash::store::{self, Store};
use den_dash::{fixture, samples};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

const SECRET: &str = "invented-api-key-7f3c";
const PIN_PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$aW52ZW50ZWQ$aW52ZW50ZWQtcGluLWhhc2g";

fn den_dash(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_den-dash"))
        .args(args)
        .env("DEN_DASH_LOG", "warn")
        .output()
        .unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

/// What a restore must bring back: displays with their scenes, people, places and bindings.
fn snapshot(dir: &Path) -> Value {
    let s = Store::open(&dir.join(store::DB_FILE)).unwrap();
    let displays: Vec<Value> = s
        .displays()
        .unwrap()
        .iter()
        .map(|d| {
            let v = serde_json::to_value(d).unwrap();
            let id = v["id"].as_str().unwrap().to_string();
            json!({ "summary": v, "view": serde_json::to_value(s.display(&id).unwrap()).unwrap() })
        })
        .collect();
    json!({
        "displays": displays,
        "people": serde_json::to_value(s.people().unwrap()).unwrap(),
        "places": serde_json::to_value(s.places().unwrap()).unwrap(),
        "bindings": serde_json::to_value(s.bindings().unwrap()).unwrap(),
    })
}

fn install(dir: &Path) {
    let db = store::prepare_data_dir(dir).unwrap();
    let s = Store::open(&db).unwrap();
    s.install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    let mut settings = serde_json::Map::new();
    settings.insert("address".into(), "http://photos.example:2283".into());
    settings.insert("api_key".into(), SECRET.into());
    s.save_binding(
        &Binding {
            id: "family-photos".into(),
            capability: Capability::Photos,
            provider: "immich/photos".into(),
            label: "Family photos".into(),
            settings,
            is_default: false,
            secret_keys: vec!["api_key".into()],
        },
        "test",
    )
    .unwrap();
    // Saved before its pack declared the key secret: the manifest's secret keys count too.
    let mut settings = serde_json::Map::new();
    settings.insert("address".into(), "http://photos.example:2283".into());
    settings.insert("api_key".into(), format!("{SECRET}-2").into());
    s.save_binding(
        &Binding {
            id: "older-photos".into(),
            capability: Capability::Photos,
            provider: "immich/photos".into(),
            label: "Older photos".into(),
            settings,
            is_default: false,
            secret_keys: vec![],
        },
        "test",
    )
    .unwrap();
    assert!(
        s.set_display_pin("kitchen-panel", Some(PIN_PHC), "test")
            .unwrap()
    );
    s.add_admin_session("invented-session-token", 3600).unwrap();
    drop(s);
    // A paired screen, as pairing leaves it.
    let c = rusqlite::Connection::open(&db).unwrap();
    c.execute(
        "INSERT INTO display_devices (token_hash, display, paired_at) VALUES ('invented-device-hash', 'kitchen-panel', 1)",
        [],
    )
    .unwrap();
    // An installed pack's files.
    let pack = dir.join("packs").join("invented-pack");
    std::fs::create_dir_all(pack.join("cards")).unwrap();
    std::fs::write(pack.join("den-pack.toml"), "id = \"invented-pack\"\n").unwrap();
    std::fs::write(pack.join("cards/a.toml"), "[view]\n").unwrap();
}

#[test]
fn export_wipe_restore_brings_back_everything_but_what_must_not_leave() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    install(&dir);
    let before = snapshot(&dir);
    let file = tmp.path().join("export.db");
    let d = dir.to_str().unwrap();
    let f = file.to_str().unwrap();

    let (ok, out) = den_dash(&["--data-dir", d, "export", "--to", f]);
    assert!(ok, "{out}");
    assert!(
        out.contains("binding family-photos: enter api_key again"),
        "{out}"
    );
    assert!(
        out.contains("binding older-photos: enter api_key again"),
        "{out}"
    );
    assert!(
        out.contains("display kitchen-panel: set its safe-mode PIN again"),
        "{out}"
    );
    assert!(out.contains("1 paired screen must pair again"), "{out}");
    // Nothing secret in the file, not even in its free pages.
    let bytes = std::fs::read(&file).unwrap();
    let has = |needle: &str| bytes.windows(needle.len()).any(|w| w == needle.as_bytes());
    assert!(
        has("family-photos") && has("photos.example"),
        "the search finds what is there"
    );
    for needle in [SECRET, PIN_PHC, "invented-device-hash"] {
        assert!(
            !bytes.windows(needle.len()).any(|w| w == needle.as_bytes()),
            "{needle} is in the export"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the export is private to its owner");
    }
    // Not over an existing file.
    let (ok, out) = den_dash(&["--data-dir", d, "export", "--to", f]);
    assert!(!ok && out.contains("already exists"), "{out}");

    // Wipe, then restore, from a copy readable by everyone (as cp or scp may leave it): the
    // database still comes back private.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    std::fs::remove_dir_all(&dir).unwrap();
    let (ok, out) = den_dash(&["--data-dir", d, "restore", f]);
    assert!(ok, "{out}");
    assert!(
        out.contains("To do now:") && out.contains("api_key"),
        "{out}"
    );

    let mut want = before.clone();
    for b in want["bindings"].as_array_mut().unwrap() {
        if b["id"] == "family-photos" || b["id"] == "older-photos" {
            b["settings"].as_object_mut().unwrap().remove("api_key");
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(store::DB_FILE))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the restored database is private");
    }
    let after = snapshot(&dir);
    assert_eq!(after["people"], want["people"]);
    assert_eq!(after["places"], want["places"]);
    assert_eq!(after["bindings"], want["bindings"]);
    // Displays come back, but without the PIN and with no paired screen.
    let s = Store::open(&dir.join(store::DB_FILE)).unwrap();
    assert_eq!(s.display_pin("kitchen-panel").unwrap(), None);
    assert_eq!(s.paired_devices("kitchen-panel").unwrap(), 0);
    let strip = |v: &Value| {
        let mut v = v.clone();
        for d in v.as_array_mut().unwrap() {
            for k in ["summary", "view"] {
                if let Some(o) = d[k].as_object_mut() {
                    o.remove("paired");
                    o.remove("has_pin");
                }
            }
        }
        v
    };
    assert_eq!(strip(&after["displays"]), strip(&want["displays"]));
    // The pack files.
    let pack = dir.join("packs").join("invented-pack");
    assert_eq!(
        std::fs::read_to_string(pack.join("cards/a.toml")).unwrap(),
        "[view]\n"
    );

    // A restore never lands on an install.
    let (ok, out) = den_dash(&["--data-dir", d, "restore", f]);
    assert!(!ok && out.contains("is not empty"), "{out}");
}

#[test]
fn a_restore_refuses_a_directory_with_anything_left_in_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    install(&dir);
    let file = tmp.path().join("export.db");
    let (ok, out) = den_dash(&[
        "--data-dir",
        dir.to_str().unwrap(),
        "export",
        "--to",
        file.to_str().unwrap(),
    ]);
    assert!(ok, "{out}");
    // An admin "starts over" by removing the database, but its write-ahead log is left: SQLite
    // would apply it to the restored file and bring the old install back. So: refused.
    for leftover in ["den-dash.db-wal", "den-dash.db-shm", "notes.txt"] {
        let target = tmp.path().join(format!("t-{leftover}"));
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join(store::DB_FILE), b"").unwrap();
        std::fs::write(target.join(leftover), b"left over").unwrap();
        let (ok, out) = den_dash(&[
            "--data-dir",
            target.to_str().unwrap(),
            "restore",
            file.to_str().unwrap(),
        ]);
        assert!(
            !ok && out.contains("is not empty") && out.contains(leftover),
            "{out}"
        );
        assert_eq!(
            std::fs::metadata(target.join(store::DB_FILE))
                .unwrap()
                .len(),
            0,
            "nothing written"
        );
    }
    // What a first start leaves (an empty database and an empty packs directory) is fine.
    let fresh = tmp.path().join("fresh");
    std::fs::create_dir_all(fresh.join("packs")).unwrap();
    std::fs::write(fresh.join(store::DB_FILE), b"").unwrap();
    let (ok, out) = den_dash(&[
        "--data-dir",
        fresh.to_str().unwrap(),
        "restore",
        file.to_str().unwrap(),
    ]);
    assert!(ok, "{out}");
}

#[test]
fn an_export_from_a_newer_den_dash_is_refused_and_nothing_is_written() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    install(&dir);
    let file = tmp.path().join("export.db");
    let (ok, out) = den_dash(&[
        "--data-dir",
        dir.to_str().unwrap(),
        "export",
        "--to",
        file.to_str().unwrap(),
    ]);
    assert!(ok, "{out}");
    let c = rusqlite::Connection::open(&file).unwrap();
    c.pragma_update(None, "user_version", store::schema_version() + 1)
        .unwrap();
    drop(c);

    let empty = tmp.path().join("empty");
    let (ok, out) = den_dash(&[
        "--data-dir",
        empty.to_str().unwrap(),
        "restore",
        file.to_str().unwrap(),
    ]);
    assert!(!ok && out.contains("newer than this build"), "{out}");
    assert!(!empty.join(store::DB_FILE).exists());

    // And a file that isn't an export at all.
    let junk = tmp.path().join("junk.db");
    std::fs::write(&junk, b"not a database").unwrap();
    let (ok, out) = den_dash(&[
        "--data-dir",
        empty.to_str().unwrap(),
        "restore",
        junk.to_str().unwrap(),
    ]);
    assert!(!ok && out.contains("not a Den Dash export"), "{out}");
}

/// Export to standard output and restore from standard input, as the root-only admin wrapper of the
/// one-line install does through `systemd-run --pipe`.
#[test]
fn export_and_restore_stream_through_standard_output_and_input() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    install(&dir);
    let out = Command::new(env!("CARGO_BIN_EXE_den-dash"))
        .args(["--data-dir", dir.to_str().unwrap(), "export", "--to", "-"])
        .env("DEN_DASH_LOG", "warn")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout.starts_with(b"SQLite format 3\0"),
        "the export itself, on stdout"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("left out: binding family-photos"),
        "what it says goes to stderr"
    );
    let fresh = tmp.path().join("fresh");
    let mut child = Command::new(env!("CARGO_BIN_EXE_den-dash"))
        .args(["--data-dir", fresh.to_str().unwrap(), "restore", "-"])
        .env("DEN_DASH_LOG", "warn")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child.stdin.take().unwrap().write_all(&out.stdout).unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success());
    assert!(String::from_utf8_lossy(&done.stdout).contains("To do now:"));
    let s = Store::open(&fresh.join(store::DB_FILE)).unwrap();
    assert!(s.display("kitchen-panel").unwrap().is_some());
}

/// With --setup-code-file, the first-run setup code is written to a private file, not printed
/// (a service's output may go to a journal others can read), and the file goes once setup is done.
#[test]
fn the_setup_code_goes_to_a_private_file_not_the_output() {
    use std::io::{Read, Write};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let code_file = tmp.path().join("setup-code");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_den-dash"))
        .args([
            "--data-dir",
            dir.to_str().unwrap(),
            "--listen",
            &format!("127.0.0.1:{port}"),
            "--setup-code-file",
            code_file.to_str().unwrap(),
        ])
        .env("DEN_DASH_LOG", "warn")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut said = Vec::new();
    // The one line it prints, then wait for the server.
    let mut b = [0u8; 1];
    while stdout.read(&mut b).unwrap() == 1 && b[0] != b'\n' {
        said.push(b[0]);
    }
    let said = String::from_utf8_lossy(&said).to_string();
    let code = std::fs::read_to_string(&code_file)
        .unwrap()
        .trim()
        .to_string();
    assert_eq!(code.len(), 11, "{code}");
    assert!(!said.contains(&code), "the code is not printed: {said}");
    assert!(said.contains("sudo den-dash-admin setup-code"), "{said}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&code_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    // Set it up with the code from the file: then the file is gone.
    let body = format!(
        "code={}&start=empty&install_name=Test&first_adult=Alex",
        code.replace('!', "%21")
    );
    let mut answered = String::new();
    for _ in 0..100 {
        if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            write!(
                s,
                "POST /setup HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            s.read_to_string(&mut answered).unwrap();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        answered.starts_with("HTTP/1.1 303") || answered.starts_with("HTTP/1.1 200"),
        "{answered}"
    );
    assert!(
        !code_file.exists(),
        "the setup code file is removed once set up"
    );
}

#[test]
fn an_export_carries_the_household_time_zone() {
    let from = tempfile::tempdir().unwrap();
    install(from.path());
    {
        let s = Store::open(&from.path().join(store::DB_FILE)).unwrap();
        s.set_time_zone(Some("Pacific/Auckland"), "test").unwrap();
    }
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("export.db");
    den_dash::ops::export(from.path(), &file).unwrap();
    let to = tempfile::tempdir().unwrap();
    let data = to.path().join("data");
    den_dash::ops::restore(&file, &data).unwrap();
    let s = Store::open(&data.join(store::DB_FILE)).unwrap();
    assert_eq!(s.time_zone().unwrap().as_deref(), Some("Pacific/Auckland"));
    assert_eq!(
        den_dash::zone::household(&s).unwrap().name,
        "Pacific/Auckland"
    );
}

/// D56: a readable export holds what the export holds, as Markdown and CSV, row for row and id
/// for id, and none of what an export leaves out.
#[test]
fn a_readable_export_matches_the_export_and_leaves_out_what_it_does() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    install(&dir);
    {
        let c = rusqlite::Connection::open(dir.join(store::DB_FILE)).unwrap();
        // A posting and a proposal, with a bar and a line break that must not break a table.
        c.execute(
            "INSERT INTO ledger_entries (person, unit, amount, memo, approved_by) \
             VALUES ('juniper', 'ledger/coins', 4, 'Tidy | room\nand desk', 'admin')",
            [],
        )
        .unwrap();
        drop(c);
        let s = Store::open(&dir.join(store::DB_FILE)).unwrap();
        let mut p = serde_json::Map::new();
        p.insert("list".into(), "shopping".into());
        s.add_proposal(
            "invented-proposal",
            "tasks.remove_item",
            None,
            &p,
            "person:pip",
            3600,
        )
        .unwrap();
        // A refused intent's made-up name is logged as it was asked for: a formula, to a spreadsheet.
        s.log(
            "person:helper",
            "intent.denied",
            "=HYPERLINK(\"http://evil.example\")",
            &json!({ "reason": "no such intent" }),
        )
        .unwrap();
    }
    let d = dir.to_str().unwrap();
    let file = tmp.path().join("export.db");
    let (ok, out) = den_dash(&["--data-dir", d, "export", "--to", file.to_str().unwrap()]);
    assert!(ok, "{out}");

    // From the export file, and straight from the install: the same files.
    let from_file = tmp.path().join("readable");
    let (ok, out) = den_dash(&[
        "export",
        "--readable",
        from_file.to_str().unwrap(),
        "--from",
        file.to_str().unwrap(),
    ]);
    assert!(ok, "{out}");
    assert!(
        out.contains("people.md") && out.contains("events.csv"),
        "{out}"
    );
    assert!(out.contains("set its safe-mode PIN again"), "{out}");
    let from_install = tmp.path().join("readable-2");
    let (ok, out) = den_dash(&[
        "--data-dir",
        d,
        "export",
        "--readable",
        from_install.to_str().unwrap(),
    ]);
    assert!(ok, "{out}");
    let names = |p: &Path| {
        let mut n: Vec<String> = std::fs::read_dir(p)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        n.sort();
        n
    };
    assert_eq!(
        names(&from_file),
        [
            "README.md",
            "chores.md",
            "events.csv",
            "ledger.md",
            "lists.md",
            "notes.md",
            "people.md",
            "places.md",
            "practice.md",
            "proposals.md"
        ]
    );
    assert_eq!(names(&from_file), names(&from_install));
    // Not over an existing directory.
    let (ok, out) = den_dash(&[
        "export",
        "--readable",
        from_file.to_str().unwrap(),
        "--from",
        file.to_str().unwrap(),
    ]);
    assert!(!ok && out.contains("already exists"), "{out}");

    // Each file against the export: its rows, and every id.
    let db = rusqlite::Connection::open(&file).unwrap();
    let ids = |sql: &str| -> Vec<String> {
        let mut q = db.prepare(sql).unwrap();
        q.query_map([], |r| r.get::<_, rusqlite::types::Value>(0))
            .unwrap()
            .map(|v| match v.unwrap() {
                rusqlite::types::Value::Integer(i) => i.to_string(),
                rusqlite::types::Value::Text(t) => t,
                other => panic!("{other:?}"),
            })
            .collect()
    };
    let read = |name: &str| std::fs::read_to_string(from_file.join(name)).unwrap();
    // A Markdown table's rows: lines of cells, less its header.
    let first_cells = |text: &str| -> Vec<String> {
        text.lines()
            .skip_while(|l| !l.starts_with("| "))
            .take_while(|l| l.starts_with('|'))
            .filter(|l| !l.starts_with("|---"))
            .skip(1)
            .map(|l| {
                l.trim_start_matches("| ")
                    .split(" | ")
                    .next()
                    .unwrap()
                    .to_string()
            })
            .collect()
    };
    for (file_name, sql) in [
        ("people.md", "SELECT id FROM people ORDER BY rowid"),
        ("places.md", "SELECT id FROM places ORDER BY rowid"),
        ("chores.md", "SELECT id FROM chores ORDER BY rowid"),
        ("ledger.md", "SELECT seq FROM ledger_entries ORDER BY seq"),
        (
            "proposals.md",
            "SELECT id FROM proposals ORDER BY created_at, id",
        ),
    ] {
        let want = ids(sql);
        assert!(!want.is_empty(), "{file_name}: the sample has some");
        assert_eq!(first_cells(&read(file_name)), want, "{file_name}");
    }
    let lists = read("lists.md");
    let list_ids = ids("SELECT id FROM lists ORDER BY rowid");
    assert_eq!(lists.matches("\n## ").count(), list_ids.len(), "{lists}");
    for id in &list_ids {
        assert!(lists.contains(&format!("(`{id}`)")), "{id}: {lists}");
    }
    let events = read("events.csv");
    let seqs: Vec<String> = events
        .split("\r\n")
        .skip(1)
        .filter(|l| !l.is_empty() && l.chars().next().unwrap().is_ascii_digit())
        .map(|l| l.split(',').next().unwrap().to_string())
        .collect();
    assert_eq!(seqs, ids("SELECT seq FROM events ORDER BY seq"));
    assert!(
        events.starts_with("seq,at,actor,action,subject,detail\r\n"),
        "{events}"
    );
    // A formula stays text in a spreadsheet; numbers stay numbers.
    assert!(
        events.contains(",\"'=HYPERLINK(\"\"http://evil.example\"\")\","),
        "{events}"
    );
    assert!(!events.contains(",=HYPERLINK"), "{events}");
    // The memo's bar and line break stay inside its cell.
    assert!(
        read("ledger.md").contains("Tidy \\| room and desk"),
        "{}",
        read("ledger.md")
    );
    // The README counts what each file holds.
    let readme = read("README.md");
    assert!(
        readme.contains(&format!("| people.md | the household's people: adults, children, guests, agents and robots | {} |", ids("SELECT id FROM people").len())),
        "{readme}"
    );

    // None of what an export leaves out, and no bindings or displays at all.
    for p in [&from_file, &from_install] {
        for name in names(p) {
            let text = std::fs::read_to_string(p.join(&name)).unwrap();
            for needle in [
                SECRET,
                PIN_PHC,
                "$argon2",
                "invented-device-hash",
                "invented-session-token",
                "photos.example",
            ] {
                assert!(!text.contains(needle), "{needle} is in {name}");
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(p.join(&name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(mode, 0o600, "{name}");
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
    }
    // Not from a file that isn't an export.
    let junk = tmp.path().join("junk.db");
    std::fs::write(&junk, "not an export").unwrap();
    let (ok, out) = den_dash(&[
        "export",
        "--readable",
        tmp.path().join("r3").to_str().unwrap(),
        "--from",
        junk.to_str().unwrap(),
    ]);
    assert!(!ok, "{out}");
    assert!(!tmp.path().join("r3").exists(), "nothing is left behind");
}
