use clap::{Parser, Subcommand};
use den_dash::pack::{self, Registry, install};
use den_dash::{fixture, samples, store::Store, web};
use std::io::{BufRead, IsTerminal, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

/// Den Dash: one binary serving every display in a home or a home lab.
///
/// Every setting can also come from the environment, for containers and Kubernetes. With no
/// command, Den Dash serves.
#[derive(Parser, Debug)]
#[command(version)]
struct Args {
    /// Address to listen on. The default only accepts connections from this machine; set
    /// 0.0.0.0:8080 (or a specific address) to reach Den Dash from other screens.
    #[arg(long, env = "DEN_DASH_LISTEN", default_value = "127.0.0.1:8080")]
    listen: SocketAddr,

    /// Show displays only to screens on these networks: a comma-separated list such as
    /// 192.0.2.0/24,2001:db8::/32. A display's page (where a new screen pairs), the display API and
    /// its pictures then answer only connections from them, and from this machine; the admin and
    /// agents aren't held to it. Behind a reverse proxy on this machine every screen comes from
    /// here and is allowed: limit screens at the proxy. Unset: any network. See docs/install.md.
    #[arg(long, env = "DEN_DASH_DISPLAY_NETWORKS", value_parser = den_dash::display_networks::Networks::parse)]
    display_networks: Option<den_dash::display_networks::Networks>,

    /// Directory for the database and installed packs. Created if missing.
    #[arg(
        long,
        env = "DEN_DASH_DATA_DIR",
        default_value = "den-dash-data",
        global = true
    )]
    data_dir: PathBuf,

    /// Set up a fresh install from this fixture instead of the setup page: a path to a fixture
    /// file, or the name of a built-in sample (sample-household, sample-lab). Ignored once set up:
    /// then `den-dash admin household replace FILE` replaces the household.
    #[arg(long, env = "DEN_DASH_FIXTURE")]
    fixture: Option<String>,

    /// Draw the cards as if it were this moment (RFC 3339, e.g. 2026-12-05T09:30:00Z): for
    /// screenshots and demos of a sample, whose dates are fixed. Ticks, timers and chores (and
    /// the times the event log records) follow it too, and the clock stands still there: a timer
    /// started never runs out. The real clock when unset.
    #[arg(long, env = "DEN_DASH_NOW", hide = true)]
    now: Option<jiff::Timestamp>,

    /// Write the first-run setup code to this file (created private to this user) instead of
    /// printing it, and remove the file once setup is done. For a service whose output goes to a
    /// log others may read, such as the system journal. The one-line installer sets it.
    #[arg(long, env = "DEN_DASH_SETUP_CODE_FILE")]
    setup_code_file: Option<PathBuf>,

    /// Keep the automatic updater's files (D66: the busy, settings, request and state files, and
    /// the last line forwarded) in this one directory instead of where the one-line install puts
    /// them: for development. See docs/adr/0009-automatic-updates.md.
    #[arg(long, env = "DEN_DASH_UPDATE_FILES", hide = true)]
    update_files: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Install and list packs: themes and cards. Packs are data only; nothing in a pack runs.
    #[command(subcommand)]
    Pack(PackCmd),
    /// Choose the theme every display uses.
    #[command(subcommand)]
    Theme(ThemeCmd),
    /// Reach the settings pages.
    #[command(subcommand)]
    Admin(AdminCmd),
    /// Write this install's data to one file: displays, scenes, people, bindings, grants and the
    /// installed packs. Secrets, PINs and paired screens are left out (they are entered and paired
    /// again after a restore). Safe while Den Dash is running.
    Export {
        /// The file to write; it must not exist. `-` writes it to standard output. Default:
        /// den-dash-export-<date>-<time>.db here.
        #[arg(long, conflicts_with = "readable")]
        to: Option<PathBuf>,
        /// Write a readable export into this new directory instead (D56): Markdown for the people,
        /// places, lists, chores, ledger postings and proposals, and the event log as CSV, with
        /// the same things left out. For reading, not for restoring.
        #[arg(long, value_name = "DIR")]
        readable: Option<PathBuf>,
        /// With --readable: read this export file instead of this install's data.
        #[arg(long, value_name = "EXPORT", requires = "readable")]
        from: Option<PathBuf>,
    },
    /// Restore an export into an empty data directory (stop Den Dash first). Prints what to enter
    /// or do again.
    Restore {
        /// The export file; `-` reads it from standard input.
        file: PathBuf,
    },
    /// Automatic updates (ADR 0009).
    #[command(subcommand)]
    Update(UpdateCmd),
}

#[derive(Subcommand, Debug)]
enum UpdateCmd {
    /// Check a release asset's provenance, offline, against the trust root built in: the check
    /// the updater makes before installing. Exit 0 when every check holds ("verified:"), 1 when one
    /// fails ("rejected:"), 2 when this version or its trust root can't check the bundle ("can't
    /// check:"), 3 when a file can't be read. The release workflow runs it on each new release.
    VerifyBundle {
        /// The Sigstore bundle, or a file of them one per line (as `gh attestation download`
        /// writes): one that verifies is enough.
        #[arg(long)]
        bundle: PathBuf,
        /// The asset whose SHA-256 the bundle must cover.
        #[arg(long)]
        file: PathBuf,
        /// The release's version, without the v (its tag is v<version>).
        #[arg(long)]
        version: String,
    },
    /// Check that this binary can work as the updater (ADR 0009): verify an embedded bundle, read an
    /// embedded release, and read the updater's state and settings, offline and writing nothing. The
    /// updater runs it on a new version before keeping it. Exit 0 when it passes.
    SelfTest,
    /// The updater itself (ADR 0009), as root: read the settings and any request, start the fetch
    /// unit, and install what it found and verified. Run by den-dash-update.service.
    Run,
    /// The updater's unprivileged half (ADR 0009): check for a release, download and verify it into
    /// the staging directory, and leave the outcome in its result.json for `update run`. Run by
    /// den-dash-update-fetch@<channel>.service; needs no privilege, only the network.
    Fetch {
        /// Which releases count: prerelease or stable (the unit's instance).
        #[arg(long, value_parser = ["prerelease", "stable"])]
        channel: String,
        /// The staging directory: the unit's state directory.
        #[arg(long, default_value = den_dash::update::fetch::STAGING)]
        staging: PathBuf,
        /// The root half's state file, read only.
        #[arg(long, default_value = "/var/lib/den-dash-update/state.json")]
        state: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
enum AdminCmd {
    /// Print a one-time code for the settings pages (valid for 15 minutes). Only someone who can
    /// run Den Dash on this machine, with its data directory, can get one.
    Code,
    /// The household: people, places and lists.
    #[command(subcommand)]
    Household(HouseholdCmd),
    /// A display's kiosk key (docs/adr/0003-kiosk-reattaches-by-itself.md).
    #[command(subcommand)]
    KioskKey(KioskKeyCmd),
}

#[derive(Subcommand, Debug)]
enum KioskKeyCmd {
    /// Make the display's kiosk key for one desktop user, and print it once. The display's earlier
    /// key stops working, and the screens it attached are unpaired.
    Create {
        /// The display's id.
        #[arg(long)]
        display: String,
        /// The desktop user's uid: only that user may trade the key for a ticket.
        #[arg(long)]
        uid: u32,
    },
}

#[derive(Subcommand, Debug)]
enum HouseholdCmd {
    /// Replace the people, places, lists and machines with a household file's (the fixture
    /// format, fixtures/README.md). Displays, their scenes, pairings and bindings stay. Keep the
    /// file somewhere private: it describes a real household.
    Replace {
        /// The household file; `-` reads it from standard input (so it needn't be readable by the
        /// user Den Dash runs as).
        file: PathBuf,
        /// Only say what would be replaced; change nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand, Debug)]
enum PackCmd {
    /// Install a pack from a public Git repository (https only) at one exact commit.
    Install {
        /// The repository's https:// URL.
        url: String,
        /// The full 40-character commit id to install. Branch and tag names are not accepted.
        #[arg(long)]
        commit: String,
        /// Install without asking for confirmation.
        #[arg(long)]
        yes: bool,
        /// Replace an installed pack with the same id (for example, to move it to a newer commit).
        #[arg(long)]
        replace: bool,
        /// The most the fetch may download, in MiB. A repository larger than this is refused.
        #[arg(long, env = "DEN_DASH_PACK_MAX_DOWNLOAD_MB", default_value_t = 32, value_parser = clap::value_parser!(u64).range(1..=4096))]
        max_download_mb: u64,
    },
    /// List the packs: built in and installed.
    List,
}

#[derive(Subcommand, Debug)]
enum ThemeCmd {
    /// Use the theme from this pack.
    Use {
        /// The id of a pack that provides a theme.
        pack: String,
    },
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    // `den-dash __compile-component <in.wasm> <out>`: the component host compiles each component
    // in a short-lived process of its own (D28). Not a user-facing command.
    let argv: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if argv
        .get(1)
        .is_some_and(|a| a == den_dash::component::COMPILE_COMMAND)
    {
        let [_, _, input, output] = argv.as_slice() else {
            return Err("usage: den-dash __compile-component <input.wasm> <output>".into());
        };
        den_dash::component::compile_main(input.as_ref(), output.as_ref())
            .map_err(|e| format!("{e:#}"))?;
        return Ok(());
    }
    // Logs go to stderr (coloured only on a terminal); stdout carries just the setup-code line.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("DEN_DASH_LOG")
                .unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
    let args = Args::parse();

    // Checking a bundle touches no data directory.
    if let Some(Cmd::Update(UpdateCmd::VerifyBundle {
        bundle,
        file,
        version,
    })) = &args.command
    {
        std::process::exit(verify_bundle_cmd(bundle, file, version));
    }
    #[cfg(target_os = "linux")]
    if let Some(Cmd::Update(UpdateCmd::SelfTest)) = &args.command {
        use den_dash::update::{run, selftest};
        return match selftest::run(
            std::path::Path::new(den_dash::update::state::STATE_DIR),
            std::path::Path::new(run::WEB_DIR),
        ) {
            Ok(()) => {
                println!("self-test: ok");
                Ok(())
            }
            Err(e) => Err(format!("self-test failed: {e}").into()),
        };
    }
    #[cfg(target_os = "linux")]
    if let Some(Cmd::Update(UpdateCmd::Run)) = &args.command {
        // Blocking throughout, on no async runtime: it waits for systemd and for the service.
        return run_cmd().map_err(Into::into);
    }
    if let Some(Cmd::Update(UpdateCmd::Fetch {
        channel,
        staging,
        state,
    })) = &args.command
    {
        // Its HTTP client blocks, so it runs on a thread of its own, outside the async runtime.
        let (channel, staging, state) = (channel.clone(), staging.clone(), state.clone());
        return std::thread::spawn(move || {
            fetch_cmd(&channel, &staging, &state).map_err(|e| e.to_string())
        })
        .join()
        .map_err(|_| "the fetch stopped unexpectedly")?
        .map_err(Into::into);
    }

    // Export and restore handle the data directory themselves: restore needs it empty.
    match &args.command {
        Some(Cmd::Export {
            readable: Some(dir),
            from,
            ..
        }) => return readable_cmd(&args.data_dir, dir, from.as_deref()),
        Some(Cmd::Export { to, .. }) => return export_cmd(&args.data_dir, to.clone()),
        Some(Cmd::Restore { file }) => return restore_cmd(file, &args.data_dir),
        _ => {}
    }

    let db_path = den_dash::store::prepare_data_dir(&args.data_dir)
        .map_err(|e| format!("preparing data directory {}: {e}", args.data_dir.display()))?;
    let store = Store::open(&db_path).map_err(|e| format!("opening {}: {e}", db_path.display()))?;
    let packs_dir = args.data_dir.join("packs");

    match args.command {
        Some(Cmd::Pack(cmd)) => return pack_cmd(cmd, &store, &packs_dir),
        Some(Cmd::Theme(ThemeCmd::Use { pack })) => return theme_use(&pack, &store, &packs_dir),
        Some(Cmd::Admin(AdminCmd::Code)) => {
            let code = den_dash::settings::new_token();
            store.add_admin_code(&code, den_dash::settings::CODE_TTL_SECS)?;
            println!("Admin code (works once, for 15 minutes): {code}");
            println!("Enter it at /admin on Den Dash to open the settings.");
            return Ok(());
        }
        Some(Cmd::Admin(AdminCmd::KioskKey(KioskKeyCmd::Create { display, uid }))) => {
            let key = den_dash::kiosk::make_key(&store, &display, uid)?;
            // Only the key on standard output, for kiosk-setup.sh to store; what it is goes to the
            // terminal on standard error.
            eprintln!(
                "Kiosk key for display {display} (uid {uid}); the display's earlier key no longer works:"
            );
            println!("{key}");
            return Ok(());
        }
        Some(Cmd::Admin(AdminCmd::Household(HouseholdCmd::Replace { file, dry_run }))) => {
            return household_replace(&store, &file, dry_run);
        }
        Some(Cmd::Export { .. } | Cmd::Restore { .. } | Cmd::Update(_)) => {
            unreachable!("handled above")
        }
        None => {}
    }

    // Before a fixture is installed: its chores start on the fixed day, not the real one.
    if let Some(at) = args.now {
        tracing::warn!(
            "DEN_DASH_NOW is set: Den Dash takes {at} for now (the cards, ticks, timers and chores), not the real clock. Unset it on a real install."
        );
        store.fix_clock(at)?;
    }
    let mut setup_code = None;
    if store.is_set_up()? {
        if let Some(source) = &args.fixture {
            tracing::warn!(
                "--fixture {source} is ignored: this install is already set up. To replace its household, run `den-dash admin household replace FILE --dry-run`, then without --dry-run"
            );
        }
    } else {
        match &args.fixture {
            Some(source) => {
                let text = match samples::by_id(source) {
                    Some(text) => text.to_string(),
                    None => std::fs::read_to_string(source)
                        .map_err(|e| format!("reading fixture {source}: {e}"))?,
                };
                let f = fixture::parse(&text).map_err(|e| format!("fixture {source}: {e}"))?;
                store.install_fixture(&f, "setup")?;
                if samples::by_id(source).is_some() {
                    den_dash::settings::bind_samples_for(&store, "setup", source)?;
                }
                tracing::info!("set up from fixture {} ({})", f.id, f.name);
            }
            None => {
                let code = web::new_setup_code();
                match &args.setup_code_file {
                    // Into a file only this user (and root) can read, not into the output: a
                    // service's output may land in a log that others can read.
                    Some(path) => {
                        write_private(path, &format!("{code}\n")).map_err(|e| {
                            format!("writing the setup code to {}: {e}", path.display())
                        })?;
                        println!(
                            "Den Dash is not set up yet. Open http://{}/setup and enter the setup code \
                             from {} (on the one-line install: sudo den-dash-admin setup-code)",
                            args.listen,
                            path.display()
                        );
                    }
                    // Printed, never stored: whoever can read this process's output can set it up.
                    None => println!(
                        "Den Dash is not set up yet. Open http://{}/setup and enter the setup code: {code}",
                        args.listen
                    ),
                }
                setup_code = Some(code);
            }
        }
    }

    // Component integrations (D3): compiled once into the data directory, polled in the
    // background. If the host can't start, the server still runs; those bindings read as
    // unavailable.
    let integrations = match std::env::current_exe()
        .map_err(anyhow::Error::from)
        .and_then(|exe| {
            den_dash::integration_host::Integrations::new(
                &args.data_dir.join("components"),
                &exe,
                std::sync::Arc::new(den_dash::integration_host::Egress {
                    resolver: std::sync::Arc::new(den_dash::egress::SystemResolver),
                }),
            )
        }) {
        Ok(i) => std::sync::Arc::new(i),
        Err(e) => {
            tracing::warn!("component integrations are off: {e:#}");
            std::sync::Arc::new(den_dash::integration_host::Integrations::inert())
        }
    };
    let waiting = setup_code.is_some();
    let state = web::AppState::with_integrations(
        store,
        setup_code,
        Some(packs_dir),
        Box::new(den_dash::intent::Providers::new(integrations.clone())),
        integrations,
    );
    if let Some(path) = &args.setup_code_file {
        if waiting {
            state.keep_setup_code_in(path.clone());
        } else {
            // Set up already: an old code is no use to anyone.
            let _ = std::fs::remove_file(path);
        }
    }
    {
        let state = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(5));
            loop {
                tick.tick().await;
                let (reg, bindings) = match (state.registry(), state.store.bindings()) {
                    (Ok(r), Ok(b)) => (r, b),
                    (Err(e), _) | (_, Err(e)) => {
                        tracing::warn!("integrations: {e}");
                        continue;
                    }
                };
                // The household's zone, for components whose own time zone is left empty.
                match den_dash::zone::household(&state.store) {
                    Ok(z) => state.integrations.set_household_zone(&z.name),
                    Err(e) => tracing::warn!("time zone: {e}"),
                }
                state.integrations.poll_due(&reg, &bindings);
                // Ledger rules (D16): propose what the new events earn. Off the async workers: a
                // costly pack's rules can't stall polling or requests.
                let (st, r) = (state.clone(), reg.clone());
                match tokio::task::spawn_blocking(move || {
                    if let Err(e) = st.store.tidy_notes() {
                        tracing::warn!("notes: {e}");
                    }
                    if let Err(e) = st.store.tidy_practice() {
                        tracing::warn!("practice: {e}");
                    }
                    den_dash::ledger::scan(&st.store, &r, &st.integrations)
                })
                .await
                {
                    Ok(Err(e)) => tracing::warn!("ledger: {e}"),
                    Err(e) => tracing::warn!("ledger: {e}"),
                    Ok(Ok(_)) => {}
                }
            }
        });
    }
    // Automatic updates (D66): the busy file for the updater, and its lines forwarded once.
    if let Some(dir) = &args.update_files {
        state
            .updates
            .set_paths(den_dash::updates::Paths::under(dir));
    }
    tokio::spawn(den_dash::updates::busy::keep(state.clone()));
    tokio::spawn(den_dash::updates::forward::keep(state.clone()));
    {
        // A clean-up sprint's end, and what the house does in it (D54), to the second.
        let state = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let st = state.clone();
                let done = tokio::task::spawn_blocking(move || {
                    let reg = st.registry()?;
                    den_dash::sprint::run_house(&st.store, &reg, st.executor.as_ref())
                });
                match done.await {
                    Ok(Err(e)) => tracing::warn!("sprint: {e}"),
                    Err(e) => tracing::warn!("sprint: {e}"),
                    Ok(Ok(())) => {}
                }
            }
        });
    }
    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .map_err(|e| format!("listening on {}: {e}", args.listen))?;
    tracing::info!("listening on {}", args.listen);
    if let Some(nets) = args.display_networks.clone() {
        tracing::info!("displays only for screens on the allowed networks (--display-networks)");
        state.set_display_networks(nets);
    }
    // The kiosk socket (ADR 0003), when systemd hands one over (den-dash-kiosk.socket).
    if let Some(sock) = den_dash::kiosk::activated_socket() {
        match tokio::net::UnixListener::from_std(sock) {
            Ok(l) => {
                tracing::info!("serving the kiosk socket");
                tokio::spawn(den_dash::kiosk::serve_socket(l, state.clone()));
            }
            Err(e) => tracing::warn!("kiosk socket: {e}"),
        }
    }
    web::serve(listener, state, shutdown_signal()).await?;
    tracing::info!("stopped");
    Ok(())
}

type CliResult = Result<(), Box<dyn std::error::Error>>;

/// Write `text` to a new file only this user can read (replacing one that is there).
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)?.write_all(text.as_bytes())
}

/// A private scratch file for a stream (`-`), in the temporary directory.
fn scratch_file(what: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!("den-dash-{what}-{}-{nanos}.db", std::process::id()))
}

/// A readable export (D56) into `dir`: from export file `from`, or from an export of this install
/// made for it (in a private scratch file, removed after).
fn readable_cmd(data_dir: &Path, dir: &Path, from: Option<&Path>) -> CliResult {
    let tmp;
    let export = match from {
        Some(f) => f,
        None => {
            tmp = scratch_file("export");
            if let Err(e) = den_dash::ops::export(data_dir, &tmp) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e.into());
            }
            tmp.as_path()
        }
    };
    let result = den_dash::readable::write(export, dir);
    if from.is_none() {
        let _ = std::fs::remove_file(export);
    }
    let w = result?;
    println!("Wrote a readable export to {}:", dir.display());
    for f in &w.files {
        println!("  {}", f.name);
    }
    left_out(
        &w.left_out,
        "Left out, as from every export (enter or do again after a restore):",
    );
    Ok(())
}

fn export_cmd(data_dir: &Path, to: Option<PathBuf>) -> CliResult {
    if to.as_deref() == Some(Path::new("-")) {
        // To standard output: written to a private scratch file first, then copied out, so
        // the stream is a whole export or nothing. What it says goes to standard error.
        let tmp = scratch_file("export");
        let result = den_dash::ops::export(data_dir, &tmp).and_then(|e| {
            let mut f = std::fs::File::open(&tmp).map_err(|e| e.to_string())?;
            let mut out = std::io::stdout().lock();
            std::io::copy(&mut f, &mut out)
                .and_then(|_| out.flush())
                .map_err(|e| format!("writing the export: {e}"))?;
            Ok(e)
        });
        let _ = std::fs::remove_file(&tmp);
        let e = result?;
        eprintln!(
            "Exported (data version {}, {} pack file{}).",
            e.schema,
            e.pack_files,
            if e.pack_files == 1 { "" } else { "s" }
        );
        for l in e.left_out.to_do() {
            eprintln!("  left out: {l}");
        }
        return Ok(());
    }
    let to = to.unwrap_or_else(|| {
        let now = time::OffsetDateTime::now_utc();
        let stamp = now
            .format(time::macros::format_description!(
                "[year][month][day]-[hour][minute][second]"
            ))
            .unwrap_or_default();
        PathBuf::from(format!("den-dash-export-{stamp}.db"))
    });
    let e = den_dash::ops::export(data_dir, &to)?;
    println!(
        "Exported to {} (data version {}, {} pack file{}).",
        to.display(),
        e.schema,
        e.pack_files,
        if e.pack_files == 1 { "" } else { "s" }
    );
    left_out(
        &e.left_out.to_do(),
        "Left out of the export, to do again after a restore:",
    );
    Ok(())
}

fn restore_cmd(file: &Path, data_dir: &Path) -> CliResult {
    if file == Path::new("-") {
        // From standard input: kept in a private scratch file, then restored like a file.
        let tmp = scratch_file("restore");
        let result = write_private(&tmp, "")
            .and_then(|_| {
                let mut out = std::fs::OpenOptions::new().write(true).open(&tmp)?;
                std::io::copy(&mut std::io::stdin().lock(), &mut out)?;
                out.sync_all()
            })
            .map_err(|e| format!("reading the export from standard input: {e}"))
            .and_then(|_| den_dash::ops::restore(&tmp, data_dir));
        let _ = std::fs::remove_file(&tmp);
        let r = result?;
        println!(
            "Restored the export (from Den Dash {}) into {}.",
            r.from,
            data_dir.display()
        );
        dropped(&r);
        left_out(&r.left_out.to_do(), "To do now:");
        return Ok(());
    }
    let r = den_dash::ops::restore(file, data_dir)?;
    println!(
        "Restored {} (exported by Den Dash {}) into {}.",
        file.display(),
        r.from,
        data_dir.display()
    );
    dropped(&r);
    left_out(&r.left_out.to_do(), "To do now:");
    Ok(())
}

/// Say what of the export was left out because it failed its checks.
fn dropped(r: &den_dash::ops::Restored) {
    if r.dropped_sketches + r.dropped_notes + r.dropped_practice > 0 {
        println!(
            "Left out, as they failed their checks: {} sketches, {} notes and {} rows of practice.",
            r.dropped_sketches, r.dropped_notes, r.dropped_practice
        );
    }
}

fn left_out(lines: &[String], heading: &str) {
    if !lines.is_empty() {
        println!("{heading}");
        for l in lines {
            println!("  - {l}");
        }
    }
}

fn pack_cmd(cmd: PackCmd, store: &Store, packs_dir: &Path) -> CliResult {
    match cmd {
        PackCmd::List => {
            let reg = Registry::load(
                &store.installed_packs()?,
                packs_dir,
                store.active_theme()?.as_deref(),
            );
            for p in reg.packs() {
                let m = &p.manifest;
                let source = match &p.source {
                    pack::Source::Builtin => "built in".to_string(),
                    pack::Source::Git { url, commit } => format!("{url} at {commit}"),
                };
                let mut provides = Vec::new();
                if p.theme.is_some() {
                    provides.push(if m.id == reg.theme_id() {
                        "theme (in use)".to_string()
                    } else {
                        "theme".to_string()
                    });
                }
                if !p.cards.is_empty() {
                    provides.push(format!(
                        "cards: {}",
                        p.cards.keys().cloned().collect::<Vec<_>>().join(", ")
                    ));
                }
                println!(
                    "{} {} ({}): {}\n    {source}",
                    m.id,
                    m.version,
                    m.name,
                    provides.join("; ")
                );
            }
            let listed: Vec<String> = reg.packs().map(|p| p.manifest.id.clone()).collect();
            for i in store.installed_packs()? {
                if !listed.contains(&i.id) {
                    println!(
                        "{} {}: installed but does not load; see the log",
                        i.id, i.version
                    );
                }
            }
            Ok(())
        }
        PackCmd::Install {
            url,
            commit,
            yes,
            replace,
            max_download_mb,
        } => {
            let mut confirm = |f: &install::Fetched, previous: Option<&pack::Installed>| {
                let m = &f.pack.manifest;
                println!(
                    "Pack {} ({}), version {}, licence {}",
                    m.name, m.id, m.version, m.license
                );
                println!("  {}", m.description);
                println!("  from {} at commit {}", f.url, f.commit);
                if f.pack.theme.is_some() {
                    println!("  provides a theme");
                }
                for c in f.pack.cards.values() {
                    println!("  provides card {} ({})", c.entry.id, c.entry.name);
                }
                for (path, size) in f.files() {
                    println!("  file {path} ({size} bytes)");
                }
                if let Some(old) = previous {
                    println!(
                        "  replaces version {} at commit {}",
                        old.version, old.commit
                    );
                }
                println!("Packs are data only: nothing in this pack runs.");
                if yes {
                    return true;
                }
                if !std::io::stdin().is_terminal() {
                    eprintln!("Not installed: pass --yes to install without a terminal.");
                    return false;
                }
                print!("Install it? [y/N] ");
                let _ = std::io::stdout().flush();
                let mut answer = String::new();
                let _ = std::io::stdin().lock().read_line(&mut answer);
                matches!(answer.trim(), "y" | "Y" | "yes")
            };
            let installed = install::install(
                store,
                packs_dir,
                &url,
                &commit,
                replace,
                &install::Options {
                    max_download_bytes: max_download_mb * 1024 * 1024,
                    ..install::Options::default()
                },
                "cli",
                &mut confirm,
            )?;
            println!(
                "Installed {} at {}. Running displays pick it up on their next refresh.",
                installed.id, installed.commit
            );
            let reg = Registry::load(&store.installed_packs()?, packs_dir, None);
            if reg.pack(&installed.id).is_some_and(|p| p.theme.is_some()) {
                println!("To use its theme: den-dash theme use {}", installed.id);
            }
            Ok(())
        }
    }
}

fn theme_use(id: &str, store: &Store, packs_dir: &Path) -> CliResult {
    let reg = Registry::load(&store.installed_packs()?, packs_dir, None);
    match reg.pack(id) {
        Some(p) if p.theme.is_some() => {
            store.set_active_theme(id, "cli")?;
            println!("Displays now use the theme from {id}.");
            Ok(())
        }
        Some(_) => Err(format!("pack {id} has no theme").into()),
        None => Err(format!("there is no pack {id}; see den-dash pack list").into()),
    }
}

/// Stop on Ctrl-C, or on SIGTERM as sent by systemd and Kubernetes.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = term => {},
    }
}

/// `den-dash admin household replace`: say what would change, then (unless a dry run) do it.
fn household_replace(
    store: &Store,
    file: &std::path::Path,
    dry_run: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let text = if file == std::path::Path::new("-") {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin().lock(), &mut s)
            .map_err(|e| format!("reading the household file from standard input: {e}"))?;
        s
    } else {
        std::fs::read_to_string(file).map_err(|e| format!("reading {}: {e}", file.display()))?
    };
    let f = den_dash::store::household::read_file(&text)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    if !store.is_set_up()? {
        return Err(
            "this install isn't set up yet: start Den Dash with --fixture FILE instead".into(),
        );
    }
    let plan = store.plan_household(&f)?;
    print!("{}", plan.describe());
    if !plan.blockers.is_empty() {
        return Err("nothing was changed".into());
    }
    if dry_run {
        println!("Dry run: nothing was changed. Run again without --dry-run to replace.");
        return Ok(());
    }
    store.replace_household(&f, "admin-cli")?;
    println!("Replaced the household with {} ({}).", f.name, f.id);
    Ok(())
}

/// `den-dash update verify-bundle`: 0 verified, 1 rejected (or unreadable input), 2 can't check.
fn verify_bundle_cmd(bundle: &std::path::Path, file: &std::path::Path, version: &str) -> i32 {
    use den_dash::update::{trust::TrustedRoot, verify};
    use sha2::{Digest, Sha256};
    let read = |p: &std::path::Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let (bundles, asset) = match (read(bundle), read(file)) {
        (Ok(b), Ok(a)) => (b, a),
        (Err(e), _) | (_, Err(e)) => {
            // Not a verdict: 3, which the updater reads as "can't check", never as "rejected".
            eprintln!("error: {e}");
            return 3;
        }
    };
    let digest: [u8; 32] = Sha256::digest(&asset).into();
    let trust = match TrustedRoot::parse(&den_dash::update::fetch::pinned_trusted_root()) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: the trust root built in: {e}");
            return 3;
        }
    };
    let mut rejected = None;
    let mut unsupported = None;
    for line in bundles
        .split(|b| *b == b'\n')
        .filter(|l| !l.iter().all(u8::is_ascii_whitespace))
    {
        match verify::verify(&trust, line, &digest, version) {
            Ok(at) => {
                println!("verified: signed at {at} by the v{version} release workflow");
                return 0;
            }
            Err(f @ (verify::Fail::Unsupported(_) | verify::Fail::Unknown(_))) => {
                unsupported = unsupported.or(Some(f))
            }
            Err(f) => rejected = rejected.or(Some(f)),
        }
    }
    match (rejected, unsupported) {
        (Some(f), _) => {
            println!("rejected: {f}");
            1
        }
        (None, Some(f)) => {
            println!("can't check: {f}");
            2
        }
        (None, None) => {
            println!("rejected: no bundle in {}", bundle.display());
            1
        }
    }
}

/// `den-dash update run`: one run of the updater, as root (ADR 0009).
#[cfg(target_os = "linux")]
fn run_cmd() -> Result<(), String> {
    use den_dash::update::{run, state::Version};
    let running = Version::parse(env!("CARGO_PKG_VERSION")).ok_or("this build's version")?;
    let bin = std::env::current_exe().map_err(|e| format!("where this binary is: {e}"))?;
    let sys = run::System::for_bin(&bin);
    let updater = run::Updater {
        paths: run::Paths::system(bin),
        sys: &sys,
        running,
        schema: u32::try_from(den_dash::store::schema_version()).unwrap_or(u32::MAX),
    };
    let done = updater.run()?;
    println!("{done}");
    Ok(())
}

/// `den-dash update fetch`: one run of the unprivileged half; its outcome is in the staging
/// directory's result.json (also printed).
fn fetch_cmd(
    channel: &str,
    staging: &std::path::Path,
    state: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    use den_dash::update::{fetch, net, state::Channel, state::Version};
    let running = Version::parse(env!("CARGO_PKG_VERSION"))
        .ok_or("this build's version isn't a release version")?;
    let source = net::Https::new()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let free = |d: &std::path::Path| fetch::free_bytes(d);
    let out = fetch::Fetcher {
        staging: staging.to_path_buf(),
        state: state.to_path_buf(),
        source: &source,
        running,
        channel: if channel == "stable" {
            Channel::Stable
        } else {
            Channel::Prerelease
        },
        now,
        free: &free,
    }
    .run();
    println!("{}", serde_json::to_string(&out)?);
    Ok(())
}
