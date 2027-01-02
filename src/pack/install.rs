//! Installing a pack from a Git URL pinned to a commit (D5, D6).
//!
//! A pasted link is untrusted input, so installing is deliberately narrow:
//!
//! - Only `https://` URLs, without credentials, are accepted.
//! - The commit is a full 40-character SHA-1 commit id; branch and tag names are refused, so what
//!   is installed can't change after the admin approved it. After the fetch, the commit is checked
//!   to be exactly the one asked for. Git verifies every object it receives against its id (with
//!   SHA-1 collision detection).
//! - Fetching is built in (gitoxide); no `git` program is needed, so it works in the minimal
//!   container image too. It uses a fresh bare repository that reads no user, system or environment
//!   configuration, no credentials and no prompts, a depth of one commit, no redirects, only https,
//!   no proxy and a wall-clock limit. The host name is resolved by Den Dash and every address must be
//!   public (`egress::is_public`); the connection goes to the address that was checked. Nothing is
//!   checked out: no hooks, filters, submodules or symbolic links are involved. The portal reads only
//!   the files the manifest names, as plain blobs, within size limits.
//! - Nothing from the pack runs at install time or later: packs are data, and every file is
//!   checked before it is stored.
//! - Files land under the data directory, owner-only, at `packs/<id>/<commit>/`.
//!
//! - The fetch itself is capped too: it stops once the download passes
//!   [`Options::max_download_bytes`] (32 MiB unless set), as well as at the time limit.
//!
//! Left for later: the same rules for the component tier's `.wasm` files.

use super::{Installed, MANIFEST_FILE, Pack, Source, builtin_ids, install_dir};

/// The pack id no installed pack may take: Den Dash's own providers and rules are named under it.
pub const RESERVED_ID: &str = "den-dash";
use crate::store::{Store, StoreError};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The largest file a pack may use.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// The most a pack's files may add up to.
pub const MAX_PACK_BYTES: u64 = 4 * 1024 * 1024;
/// The most entries the pack repository's tree may have.
pub const MAX_TREE_ENTRIES: usize = 10_000;
/// How long a fetch may take, all told.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
/// How much a fetch may download by default. A pack's own files are capped at
/// [`MAX_PACK_BYTES`], but the fetched commit carries the repository's whole tree.
pub const DEFAULT_MAX_DOWNLOAD_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Options {
    pub timeout: Duration,
    /// The most a fetch may download. Exceeding it stops the fetch and stores nothing.
    pub max_download_bytes: u64,
    /// Accept `file://` URLs too. For tests only, which must not use the network; the command
    /// line never sets it.
    pub allow_file_urls: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
            max_download_bytes: DEFAULT_MAX_DOWNLOAD_BYTES,
            allow_file_urls: false,
        }
    }
}

/// Check a pasted repository URL.
pub fn check_url(url: &str, allow_file_urls: bool) -> Result<(), String> {
    if url.len() > 500 || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("the URL is too long or has spaces or control characters".into());
    }
    if allow_file_urls && url.starts_with("file:///") {
        return Ok(());
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return Err("only https:// URLs are accepted".into());
    };
    let host = rest.split('/').next().unwrap_or_default();
    if host.contains('@') {
        return Err("the URL carries credentials; packs install from public URLs only".into());
    }
    let host_ok = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'));
    if !host_ok {
        return Err("the URL has no valid host".into());
    }
    if rest.contains(['?', '#']) {
        return Err("the URL has a query or fragment; give the repository's address".into());
    }
    Ok(())
}

/// Check a commit id: exactly 40 hex characters. Returns it in lower case.
pub fn check_commit(commit: &str) -> Result<String, String> {
    if commit.len() == 40 && commit.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(commit.to_ascii_lowercase())
    } else {
        Err("give the full 40-character commit id; branch and tag names are not accepted".into())
    }
}

/// A pack fetched and checked, not yet stored.
#[derive(Debug)]
pub struct Fetched {
    pub url: String,
    pub commit: String,
    pub pack: Pack,
    files: BTreeMap<String, Vec<u8>>,
}

impl Fetched {
    /// The files that will be stored, with their sizes.
    pub fn files(&self) -> impl Iterator<Item = (&str, usize)> {
        self.files.iter().map(|(p, t)| (p.as_str(), t.len()))
    }
}

/// Fetch `commit` from `url` into a scratch directory under `work_dir`, read and check the pack,
/// and clean up. Nothing is stored.
pub fn fetch(url: &str, commit: &str, work_dir: &Path, opts: &Options) -> Result<Fetched, String> {
    check_url(url, opts.allow_file_urls)?;
    let commit = check_commit(commit)?;
    let scratch = Scratch::new(work_dir)?;
    let deadline = Instant::now() + opts.timeout;
    let repo = fetch_commit(
        url,
        &commit,
        &scratch.0.join("repo.git"),
        deadline,
        opts.max_download_bytes,
    )?;
    let id = gix::ObjectId::from_hex(commit.as_bytes()).map_err(|e| e.to_string())?;
    let tree = list_tree(&repo, id)?;
    let mut total = 0u64;
    let mut files = BTreeMap::new();
    let mut read = |path: &str| -> Result<Vec<u8>, String> {
        let entry = tree
            .get(path)
            .ok_or_else(|| format!("{path} is not in commit {commit}"))?;
        if entry.kind != "blob" || !matches!(entry.mode, "100644" | "100755") {
            return Err(format!(
                "{path} is not a regular file (symbolic links and submodules are not accepted)"
            ));
        }
        if entry.size > MAX_FILE_BYTES {
            return Err(format!("{path} is larger than {MAX_FILE_BYTES} bytes"));
        }
        total += entry.size;
        if total > MAX_PACK_BYTES {
            return Err(format!(
                "the pack's files add up to more than {MAX_PACK_BYTES} bytes"
            ));
        }
        let blob = repo
            .find_blob(entry.object)
            .map_err(|e| format!("reading {path}: {e}"))?;
        if blob.data.len() as u64 > MAX_FILE_BYTES {
            return Err(format!("{path} is larger than {MAX_FILE_BYTES} bytes"));
        }
        files.insert(path.to_string(), blob.data.clone());
        Ok(blob.data.clone())
    };
    let manifest_text = String::from_utf8(read(MANIFEST_FILE)?)
        .map_err(|_| format!("{MANIFEST_FILE} is not UTF-8 text"))?;
    let manifest =
        super::Manifest::parse(&manifest_text).map_err(|e| format!("{MANIFEST_FILE}: {e}"))?;
    for p in manifest.files().into_iter().skip(1) {
        read(p)?;
    }
    drop(read);
    if builtin_ids().contains(&manifest.id.as_str()) {
        return Err(format!(
            "{} is the id of a pack built into Den Dash; an installed pack needs its own id",
            manifest.id
        ));
    }
    // Den Dash's own things are named under it (den-dash/timers, den-dash/chores, the ledger
    // rule den-dash/chore-coins), so no pack may take it.
    if manifest.id == RESERVED_ID {
        return Err(format!(
            "{RESERVED_ID} is reserved for what Den Dash keeps itself; an installed pack needs its own id"
        ));
    }
    let pack = Pack::load(
        Source::Git {
            url: url.to_string(),
            commit: commit.clone(),
        },
        &|p| files.get(p).cloned(),
    )?;
    super::check_words(&pack, &super::builtin())?;
    Ok(Fetched {
        url: url.to_string(),
        commit,
        pack,
        files,
    })
}

/// Fetch, confirm and store a pack. `confirm` sees the checked pack before anything is written
/// (D6: a pack installs after one confirmation). Installing an id that is already installed needs
/// `replace`; a pack never changes silently (D5).
#[allow(clippy::too_many_arguments)]
pub fn install(
    store: &Store,
    packs_dir: &Path,
    url: &str,
    commit: &str,
    replace: bool,
    opts: &Options,
    actor: &str,
    confirm: &mut dyn FnMut(&Fetched, Option<&Installed>) -> bool,
) -> Result<Installed, String> {
    make_private_dir(packs_dir)?;
    let fetched = fetch(url, commit, packs_dir, opts)?;
    let id = fetched.pack.manifest.id.clone();
    let previous = store.installed_pack(&id).map_err(|e| e.to_string())?;
    if let Some(old) = &previous
        && !replace
    {
        return Err(format!(
            "pack {id} is already installed (commit {}); pass --replace to change it",
            old.commit
        ));
    }
    if !confirm(&fetched, previous.as_ref()) {
        return Err("not installed".into());
    }
    let dir = write_files(packs_dir, &fetched)?;
    let manifest = serde_json::to_string(&fetched.pack.manifest).map_err(|e| e.to_string())?;
    let record = store.record_pack(
        &id,
        &fetched.pack.manifest.name,
        &fetched.pack.manifest.version,
        &fetched.url,
        &fetched.commit,
        &manifest,
        actor,
    );
    let installed = match record {
        Ok(i) => i,
        Err(e) => {
            if previous.as_ref().is_none_or(|p| p.commit != fetched.commit) {
                let _ = std::fs::remove_dir_all(&dir);
            }
            return Err(match e {
                StoreError::Invalid(m) => m,
                other => other.to_string(),
            });
        }
    };
    if let Some(old) = previous
        && old.commit != fetched.commit
    {
        let _ = std::fs::remove_dir_all(install_dir(packs_dir, &id, &old.commit));
    }
    Ok(installed)
}

fn write_files(packs_dir: &Path, f: &Fetched) -> Result<PathBuf, String> {
    let id = &f.pack.manifest.id;
    let pack_dir = packs_dir.join(id);
    make_private_dir(&pack_dir)?;
    let staging = Scratch::new(&pack_dir)?;
    for (path, bytes) in &f.files {
        // Every path was checked by the manifest (`check_file_path`): relative, plain names.
        let dest = staging.0.join(path);
        if let Some(parent) = dest.parent() {
            make_private_dir(parent)?;
        }
        write_private(&dest, bytes)?;
    }
    let dest = install_dir(packs_dir, id, &f.commit);
    if dest.exists() {
        std::fs::remove_dir_all(&dest).map_err(|e| format!("replacing {}: {e}", dest.display()))?;
    }
    std::fs::rename(&staging.0, &dest).map_err(|e| format!("storing the pack: {e}"))?;
    std::mem::forget(staging);
    Ok(dest)
}

fn make_private_dir(dir: &Path) -> Result<(), String> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
        .map_err(|e| format!("creating {}: {e}", dir.display()))
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| format!("writing {}: {e}", path.display()))
}

/// A private scratch directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(under: &Path) -> Result<Self, String> {
        let mut r = [0u8; 8];
        getrandom::fill(&mut r).map_err(|e| e.to_string())?;
        let name: String = r.iter().map(|b| format!("{b:02x}")).collect();
        let dir = under.join(format!(".incoming-{name}"));
        make_private_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct TreeEntry {
    /// As `git ls-tree` shows it: 100644, 100755, 120000 (symbolic link) or 160000 (submodule).
    mode: &'static str,
    /// `blob` or `commit` (a submodule).
    kind: &'static str,
    object: gix::ObjectId,
    size: u64,
}

/// Fetch exactly `commit` (depth 1) from `url` into a new bare repository at `dir`.
fn fetch_commit(
    url: &str,
    commit: &str,
    dir: &Path,
    deadline: Instant,
    max_bytes: u64,
) -> Result<gix::Repository, String> {
    use gix::remote::Direction;
    // Isolated: no system, user or environment configuration, so nothing on the machine (URL
    // rewrites, credential helpers, proxies, hooks) changes what is fetched or from where.
    let repo = gix::ThreadSafeRepository::init_opts(
        dir,
        gix::create::Kind::Bare,
        gix::create::Options::default(),
        // The cap holds for what objects inflate to as well: a tiny download can expand to a huge
        // object in memory when the pack is indexed (a compression bomb), which the on-disk check
        // below never sees.
        gix::open::Options::isolated()
            .config_overrides([format!("gitoxide.objects.allocLimit={max_bytes}")]),
    )
    .map_err(|e| format!("preparing a scratch repository: {e}"))?
    .to_thread_local();
    let remaining = deadline.saturating_duration_since(Instant::now());
    let spec = format!("+{commit}:refs/pinned");
    let remote = repo
        .remote_at_without_url_rewrite(url)
        .map_err(|e| format!("{url}: {e}"))?
        .with_refspecs([spec.as_str()], Direction::Fetch)
        .map_err(|e| e.to_string())?;

    // Give up at the deadline or once the download passes `max_bytes`: the fetch checks this flag
    // as it reads, and every HTTP request has the same time limit. The pack streams into the
    // scratch repository as it arrives, so its size on disk is what has been downloaded.
    let interrupt = Arc::new(AtomicBool::new(false));
    let too_big = Arc::new(AtomicBool::new(false));
    let timer = {
        let (interrupt, too_big, dir) = (interrupt.clone(), too_big.clone(), dir.to_path_buf());
        std::thread::spawn(move || {
            let step = Duration::from_millis(50);
            while !interrupt.load(Ordering::Relaxed) {
                if size_on_disk(&dir) > max_bytes {
                    too_big.store(true, Ordering::Relaxed);
                    interrupt.store(true, Ordering::Relaxed);
                    break;
                }
                if Instant::now() >= deadline {
                    interrupt.store(true, Ordering::Relaxed);
                    break;
                }
                std::thread::sleep(step);
            }
        })
    };
    let result = (|| {
        if url.starts_with("https://") {
            check_address_literal(url)?;
        }
        let mut connection = remote
            .connect(Direction::Fetch)
            .map_err(|e| chain(&e))?
            // Public packs only: never look up or send credentials.
            .with_credentials(|_| Ok(None));
        if url.starts_with("https://") {
            connection = connection.with_transport_options(Box::new(https_options(remaining)?));
        }
        connection
            .prepare_fetch(gix::progress::Discard, Default::default())
            .map_err(|e| chain(&e))?
            .with_shallow(gix::remote::fetch::Shallow::DepthAtRemote(
                std::num::NonZeroU32::MIN,
            ))
            .receive(gix::progress::Discard, &interrupt)
            .map(drop)
            .map_err(|e| chain(&e))
    })();
    let stopped = interrupt.swap(true, Ordering::Relaxed);
    let _ = timer.join();
    // Checked again after the fetch, so a fast one that finished between two looks is held to the
    // same limit.
    let inflated_too_big = result
        .as_ref()
        .is_err_and(|e| e.contains("too large to fit in memory"));
    if inflated_too_big || too_big.load(Ordering::Relaxed) || size_on_disk(dir) > max_bytes {
        return Err(format!(
            "the repository download is larger than {max_bytes} bytes; nothing was installed"
        ));
    }
    if let Err(e) = result {
        return Err(if stopped {
            "the fetch took too long".into()
        } else {
            format!("fetching {commit}: {e}")
        });
    }
    // The pack's objects were checked against their ids as it was indexed. Now make sure the commit
    // asked for is the one that arrived.
    let id = gix::ObjectId::from_hex(commit.as_bytes()).map_err(|e| e.to_string())?;
    if repo.find_commit(id).is_err() {
        return Err(format!("the repository did not give commit {commit}"));
    }
    Ok(repo)
}

/// The total size of the files under `dir` (the scratch repository), without following links.
fn size_on_disk(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => {
                    total = total.saturating_add(e.metadata().map(|m| m.len()).unwrap_or(0))
                }
                _ => {}
            }
        }
    }
    total
}

/// HTTP settings for an https fetch: no redirects, no proxy, https only, a time limit, rustls with
/// the system's certificates, and a resolver that refuses any address that isn't public.
fn https_options(
    timeout: Duration,
) -> Result<gix::protocol::transport::client::blocking_io::http::Options, String> {
    use gix::protocol::transport::client::blocking_io::http;
    let tls = crate::egress::client_config()?;
    let configure: Box<http::reqwest::ConfigureClientFn> = Box::new(move |builder| {
        Ok(builder
            .dns_resolver(Arc::new(PublicOnly))
            .tls_backend_preconfigured((*tls).clone())
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout))
    });
    let mut options = http::Options {
        follow_redirects: http::options::FollowRedirects::None,
        connect_timeout: Some(timeout),
        ..Default::default()
    };
    options.backend = Some(Arc::new(std::sync::Mutex::new(http::reqwest::Options {
        configure_client: Some(configure),
        configure_request: None,
    })));
    Ok(options)
}

/// The resolver below never sees a host the HTTP client reads as an address, so such a host must be
/// public itself. The host is parsed exactly as the client parses it (the WHATWG URL rules of the
/// `url` crate, which reqwest uses), so every spelling of an address is seen as that address:
/// `127.1`, `2130706433`, `0x7f.0.0.1`, `0177.0.0.1`, IPv4-mapped IPv6 and the rest. A host that
/// parses as a name goes to the resolver, which checks every address it resolves to.
fn check_address_literal(url: &str) -> Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|e| format!("not a usable URL: {e}"))?;
    let ip = match parsed.host() {
        Some(url::Host::Ipv4(v4)) => std::net::IpAddr::V4(v4),
        Some(url::Host::Ipv6(v6)) => std::net::IpAddr::V6(v6),
        Some(url::Host::Domain(_)) => return Ok(()),
        None => return Err("the URL has no host".into()),
    };
    if crate::egress::is_public(ip) {
        Ok(())
    } else {
        Err(format!("{ip} is not a public address"))
    }
}

/// An error with its causes, so a refusal deep in the transport (a private address) is visible.
pub(crate) fn chain_error(e: &dyn std::error::Error) -> String {
    chain(e)
}

fn chain(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        let text = s.to_string();
        if !out.contains(&text) {
            out.push_str(": ");
            out.push_str(&text);
        }
        source = s.source();
    }
    out
}

/// Resolves a pack host's name and refuses the whole answer if any address isn't public, so a
/// pasted link can't reach this machine or the home network. The connection then goes to an
/// address from this answer, not to a fresh lookup.
pub(crate) struct PublicOnly;

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs = public_addresses(&host)?;
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

fn public_addresses(
    host: &str,
) -> Result<Vec<std::net::SocketAddr>, Box<dyn std::error::Error + Send + Sync>> {
    use std::net::ToSocketAddrs;
    let addrs: Vec<_> = (host, 0).to_socket_addrs()?.collect();
    if addrs.is_empty() {
        return Err(format!("{host} has no addresses").into());
    }
    if let Some(a) = addrs.iter().find(|a| !crate::egress::is_public(a.ip())) {
        return Err(format!(
            "{host} resolves to {}, which is not a public address",
            a.ip()
        )
        .into());
    }
    Ok(addrs)
}

/// Every file in `commit`'s tree, as `git ls-tree -r` would list it (directories left out).
fn list_tree(
    repo: &gix::Repository,
    commit: gix::ObjectId,
) -> Result<BTreeMap<String, TreeEntry>, String> {
    let tree = repo
        .find_commit(commit)
        .and_then(|c| c.tree())
        .map_err(|e| format!("reading commit {commit}: {e}"))?;
    let mut recorder = gix::traverse::tree::Recorder::default();
    tree.traverse()
        .breadthfirst(&mut recorder)
        .map_err(|e| format!("reading the tree of {commit}: {e}"))?;
    let mut out = BTreeMap::new();
    for e in recorder.records {
        use gix::object::tree::EntryKind;
        let (mode, kind) = match e.mode.kind() {
            EntryKind::Tree => continue,
            EntryKind::Blob => ("100644", "blob"),
            EntryKind::BlobExecutable => ("100755", "blob"),
            EntryKind::Link => ("120000", "blob"),
            EntryKind::Commit => ("160000", "commit"),
        };
        if out.len() >= MAX_TREE_ENTRIES {
            return Err(format!(
                "the repository has more than {MAX_TREE_ENTRIES} files"
            ));
        }
        let size = if kind == "blob" {
            repo.find_header(e.oid)
                .map(|h| h.size())
                .map_err(|err| format!("reading {}: {err}", e.filepath))?
        } else {
            0
        };
        out.insert(
            e.filepath.to_string(),
            TreeEntry {
                mode,
                kind,
                object: e.oid,
                size,
            },
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_urls_without_credentials() {
        assert!(check_url("https://example.com/den/pack", false).is_ok());
        assert!(check_url("https://git.example:8443/den/pack.git", false).is_ok());
        for bad in [
            "http://example.com/den/pack",
            "git://example.com/den/pack",
            "ssh://git@example.com/den/pack",
            "git@example.com:den/pack",
            "file:///tmp/pack",
            "ext::sh -c x",
            "https://user:pass@example.com/den/pack",
            "https://token@example.com/den/pack",
            "https:///den/pack",
            "https://example.com/den/pack?x=1",
            "https://example.com/den pack",
            "-uhttps://example.com/x",
        ] {
            assert!(check_url(bad, false).is_err(), "{bad} must be refused");
        }
        assert!(check_url("file:///tmp/pack", true).is_ok());
        assert!(check_url("file://example.com/tmp/pack", true).is_err());
    }

    #[test]
    fn only_full_commit_ids() {
        let sha = "0123456789abcdef0123456789ABCDEF01234567";
        assert_eq!(check_commit(sha).unwrap(), sha.to_ascii_lowercase());
        for bad in [
            "main",
            "v1.0.0",
            "0123456",
            "HEAD",
            &format!("{sha}0"),
            "g123456789abcdef0123456789abcdef01234567",
        ] {
            assert!(check_commit(bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn refuses_private_address_literals() {
        for url in [
            "https://127.0.0.1/den/pack",
            "https://10.1.2.3:8443/den/pack", // privacy-scan: allow-private-ip
            "https://[::1]/den/pack",
            "https://[fd00::1]:443/den/pack", // privacy-scan: allow-private-ip
            "https://169.254.169.254/latest",
        ] {
            assert!(check_address_literal(url).is_err(), "{url} must be refused");
        }
    }

    #[test]
    fn every_spelling_of_a_private_address_is_refused() {
        // The HTTP client reads all of these as an address (WHATWG URL rules) and would connect to
        // it without asking the resolver.
        for (url, means) in [
            ("https://127.1/den/pack", "127.0.0.1"),
            ("https://127.0.1/den/pack", "127.0.0.1"),
            ("https://2130706433/den/pack", "127.0.0.1"),
            ("https://0x7f000001/den/pack", "127.0.0.1"),
            ("https://0x7f.0.0.1/den/pack", "127.0.0.1"),
            ("https://0177.0.0.1/den/pack", "127.0.0.1"),
            ("https://0x7F.1/den/pack", "127.0.0.1"),
            ("https://10.1/den/pack", "10.0.0.1"), // privacy-scan: allow-private-ip
            ("https://167772161/den/pack", "10.0.0.1"), // privacy-scan: allow-private-ip
            ("https://0xa9fea9fe/latest", "169.254.169.254"),
            ("https://127.0.0.1./den/pack", "127.0.0.1"),
            ("https://[::ffff:127.0.0.1]/den/pack", "::ffff:127.0.0.1"),
            ("https://[::ffff:7f00:1]/den/pack", "::ffff:127.0.0.1"),
            ("https://[::ffff:a00:1]/den/pack", "::ffff:10.0.0.1"), // privacy-scan: allow-private-ip
            (
                "https://[0:0:0:0:0:ffff:7f00:1]/den/pack",
                "::ffff:127.0.0.1",
            ),
            ("https://[::127.0.0.1]/den/pack", "::7f00:1"),
        ] {
            let err = check_address_literal(url).expect_err(url);
            assert_eq!(err, format!("{means} is not a public address"), "{url}");
        }
        for url in ["https://example.com/den/pack", "https://example.com:8443/x"] {
            // A name is left to the resolver, which is tested below.
            assert!(check_address_literal(url).is_ok(), "{url} is fine here");
        }
    }

    #[test]
    fn refuses_names_that_resolve_to_private_addresses() {
        for host in [
            "localhost",
            "127.0.0.1",
            "10.0.0.1",    // privacy-scan: allow-private-ip
            "192.168.1.1", // privacy-scan: allow-private-ip
            "169.254.169.254",
            "::1",
        ] {
            let err = public_addresses(host).unwrap_err().to_string();
            assert!(err.contains("not a public address"), "{host}: {err}");
        }
    }
}
