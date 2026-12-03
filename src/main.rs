use clap::Parser;
use den_dash::{fixture, samples, store::Store, web};
use std::net::SocketAddr;
use std::path::PathBuf;

/// Den Dash: one binary serving every display in a home or a home lab.
///
/// Every setting can also come from the environment, for containers and Kubernetes.
#[derive(Parser, Debug)]
#[command(version)]
struct Args {
    /// Address to listen on. The default only accepts connections from this machine; set
    /// 0.0.0.0:8080 (or a specific address) to reach Den Dash from other screens.
    #[arg(long, env = "DEN_DASH_LISTEN", default_value = "127.0.0.1:8080")]
    listen: SocketAddr,

    /// Directory for the database. Created if missing.
    #[arg(long, env = "DEN_DASH_DATA_DIR", default_value = "den-dash-data")]
    data_dir: PathBuf,

    /// Set up a fresh install from this fixture instead of the setup page: a path to a fixture
    /// file, or the name of a built-in sample (sample-household, sample-lab). Ignored once set up.
    #[arg(long, env = "DEN_DASH_FIXTURE")]
    fixture: Option<String>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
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

    create_private_dir(&args.data_dir)?;
    let db_path = args.data_dir.join("den-dash.db");
    let store = Store::open(&db_path).map_err(|e| format!("opening {}: {e}", db_path.display()))?;

    let mut setup_code = None;
    if !store.is_set_up()? {
        match &args.fixture {
            Some(source) => {
                let text = match samples::by_id(source) {
                    Some(text) => text.to_string(),
                    None => std::fs::read_to_string(source)
                        .map_err(|e| format!("reading fixture {source}: {e}"))?,
                };
                let f = fixture::parse(&text).map_err(|e| format!("fixture {source}: {e}"))?;
                store.install_fixture(&f, "setup")?;
                tracing::info!("set up from fixture {} ({})", f.id, f.name);
            }
            None => {
                let code = web::new_setup_code();
                // Printed, never stored: whoever can read this process's output can set it up.
                println!(
                    "Den Dash is not set up yet. Open http://{}/setup and enter the setup code: {code}",
                    args.listen
                );
                setup_code = Some(code);
            }
        }
    }

    let state = web::AppState::new(store, setup_code);
    let app = web::router(state);
    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .map_err(|e| format!("listening on {}: {e}", args.listen))?;
    tracing::info!("listening on {}", args.listen);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    tracing::info!("stopped");
    Ok(())
}

/// The data directory holds every person's details, so only its owner may read it.
fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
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
