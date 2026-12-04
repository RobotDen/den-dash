//! Installing a pack from a Git URL pinned to a commit (D5, D6).
//!
//! A pasted link is untrusted input, so installing is deliberately narrow:
//!
//! - Only `https://` URLs, without credentials, are accepted.
//! - The commit is a full 40-character SHA-1 commit id; branch and tag names are refused, so what
//!   is installed can't change after the admin approved it. After the fetch, the commit is checked
//!   to be exactly the one asked for. Git verifies every object it receives against its id (with
//!   `transfer.fsckObjects` on, and SHA-1 collision detection, which Git has used by default since
//!   2.13).
//! - Fetching uses the system `git` with no user or system configuration, no credential helpers or
//!   prompts, no redirects, only the https transport, a wall-clock limit and a fresh bare
//!   repository. Nothing is checked out: no hooks, filters, submodules or symbolic links are
//!   involved. The portal reads only the files the manifest names, as plain blobs, within size
//!   limits.
//! - Nothing from the pack runs at install time or later: packs are data, and every file is
//!   checked before it is stored.
//! - Files land under the data directory, owner-only, at `packs/<id>/<commit>/`.
//!
//! Left for later (milestone 0 step 6, D28-D30): refusing hosts that resolve to private
//! addresses, a cap on what the fetch itself may download, and the same rules for the component
//! tier's `.wasm` files.

use super::{Installed, MANIFEST_FILE, Pack, Source, builtin_ids, install_dir};
use crate::store::{Store, StoreError};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The largest file a pack may use.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// The most a pack's files may add up to.
pub const MAX_PACK_BYTES: u64 = 4 * 1024 * 1024;
/// The most entries the pack repository's tree may have.
pub const MAX_TREE_ENTRIES: usize = 10_000;
/// How long a fetch may take, all told.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub struct Options {
    pub timeout: Duration,
    /// Accept `file://` URLs too. For tests only, which must not use the network; the command
    /// line never sets it.
    pub allow_file_urls: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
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
    files: BTreeMap<String, String>,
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
    let repo = scratch.0.join("repo.git");
    let deadline = Instant::now() + opts.timeout;
    let git = Git {
        git_home: &scratch.0,
        deadline,
        allow_file: opts.allow_file_urls,
    };

    git.run(&scratch.0, &["init", "--bare", "--quiet", "repo.git"], 0)?;
    git.run(
        &repo,
        &[
            "fetch",
            "--quiet",
            "--depth=1",
            "--no-tags",
            "--no-recurse-submodules",
            "--no-write-fetch-head",
            "--",
            url,
            &commit,
        ],
        0,
    )
    .map_err(|e| format!("fetching {commit}: {e}"))?;
    let found = git.run(
        &repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{commit}^{{commit}}"),
        ],
        1024,
    )?;
    if String::from_utf8_lossy(&found).trim() != commit {
        return Err(format!("the repository did not give commit {commit}"));
    }

    let listing = git.run(
        &repo,
        &["ls-tree", "-r", "-z", "-l", "--full-tree", &commit],
        MAX_TREE_ENTRIES * 400,
    )?;
    let tree = parse_tree(&listing)?;
    let mut total = 0u64;
    let mut files = BTreeMap::new();
    let mut read = |path: &str| -> Result<String, String> {
        let entry = tree
            .get(path)
            .ok_or_else(|| format!("{path} is not in commit {commit}"))?;
        if entry.kind != "blob" || !matches!(entry.mode.as_str(), "100644" | "100755") {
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
        let bytes = git.run(
            &repo,
            &["cat-file", "blob", &entry.object],
            MAX_FILE_BYTES as usize,
        )?;
        let text = String::from_utf8(bytes).map_err(|_| format!("{path} is not UTF-8 text"))?;
        files.insert(path.to_string(), text.clone());
        Ok(text)
    };
    let manifest = super::Manifest::parse(&read(MANIFEST_FILE)?)
        .map_err(|e| format!("{MANIFEST_FILE}: {e}"))?;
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
    let pack = Pack::load(
        Source::Git {
            url: url.to_string(),
            commit: commit.clone(),
        },
        &|p| files.get(p).cloned(),
    )?;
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
    for (path, text) in &f.files {
        // Every path was checked by the manifest (`check_file_path`): relative, plain names.
        let dest = staging.0.join(path);
        if let Some(parent) = dest.parent() {
            make_private_dir(parent)?;
        }
        write_private(&dest, text.as_bytes())?;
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
    mode: String,
    kind: String,
    object: String,
    size: u64,
}

/// Parse `git ls-tree -r -z -l`: `<mode> <type> <object> <size>\t<path>\0` per entry.
fn parse_tree(raw: &[u8]) -> Result<BTreeMap<String, TreeEntry>, String> {
    let mut out = BTreeMap::new();
    for rec in raw.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        if out.len() >= MAX_TREE_ENTRIES {
            return Err(format!(
                "the repository has more than {MAX_TREE_ENTRIES} files"
            ));
        }
        let rec = String::from_utf8_lossy(rec);
        let (meta, path) = rec
            .split_once('\t')
            .ok_or("unexpected output from git ls-tree")?;
        let mut f = meta.split_whitespace();
        let (Some(mode), Some(kind), Some(object), Some(size)) =
            (f.next(), f.next(), f.next(), f.next())
        else {
            return Err("unexpected output from git ls-tree".into());
        };
        out.insert(
            path.to_string(),
            TreeEntry {
                mode: mode.into(),
                kind: kind.into(),
                object: object.into(),
                size: size.parse().unwrap_or(u64::MAX),
            },
        );
    }
    Ok(out)
}

/// The environment variables passed through to `git`: the path, certificate locations and proxy
/// settings. Everything else, including any Git configuration, is left out.
const PASS_ENV: &[&str] = &[
    "PATH",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "HTTPS_PROXY",
    "https_proxy",
    "NO_PROXY",
    "no_proxy",
    "LANG",
    "LC_ALL",
];

struct Git<'a> {
    git_home: &'a Path,
    deadline: Instant,
    allow_file: bool,
}

impl Git<'_> {
    /// Run git in `dir` with a locked-down configuration and return its standard output, up to
    /// `max_out` bytes (0: discard it).
    fn run(&self, dir: &Path, args: &[&str], max_out: usize) -> Result<Vec<u8>, String> {
        let mut cmd = Command::new("git");
        cmd.env_clear();
        for k in PASS_ENV {
            if let Some(v) = std::env::var_os(k) {
                cmd.env(k, v);
            }
        }
        cmd.env("HOME", self.git_home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PROTOCOL_FROM_USER", "0");
        let mut config = vec![
            "protocol.allow=never",
            "protocol.https.allow=always",
            "http.followRedirects=false",
            "credential.helper=",
            "core.askPass=",
            "core.hooksPath=/dev/null",
            "core.fsmonitor=false",
            "transfer.fsckObjects=true",
            "fetch.fsckObjects=true",
            "http.lowSpeedLimit=1024",
            "http.lowSpeedTime=30",
            "gc.auto=0",
            "maintenance.auto=false",
            "submodule.recurse=false",
        ];
        if self.allow_file {
            config.push("protocol.file.allow=always");
        }
        for c in config {
            cmd.arg("-c").arg(c);
        }
        cmd.args(args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "installing from a Git URL needs git on this machine".to_string()
            } else {
                format!("running git: {e}")
            }
        })?;
        let out = reader(child.stdout.take(), max_out);
        let err = reader(child.stderr.take(), 16 * 1024);
        let status = loop {
            match child.try_wait().map_err(|e| e.to_string())? {
                Some(s) => break s,
                None if Instant::now() >= self.deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("git took too long; giving up".into());
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        let out = out.join().unwrap_or_default();
        let err = err.join().unwrap_or_default();
        if !status.success() {
            let msg = String::from_utf8_lossy(&err);
            let last = msg
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("");
            return Err(format!("git {} failed: {}", args[0], last.trim()));
        }
        if max_out > 0 && out.len() > max_out {
            return Err(format!("git {} returned more than expected", args[0]));
        }
        Ok(out)
    }
}

/// Read a pipe on its own thread, keeping at most `max + 1` bytes and draining the rest.
fn reader<R: Read + Send + 'static>(
    pipe: Option<R>,
    max: usize,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let Some(mut pipe) = pipe else { return kept };
        let mut buf = [0u8; 8192];
        while let Ok(n) = pipe.read(&mut buf) {
            if n == 0 {
                break;
            }
            let room = (max + 1).saturating_sub(kept.len());
            kept.extend_from_slice(&buf[..n.min(room)]);
        }
        kept
    })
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
    fn parses_a_tree_listing() {
        let raw = b"100644 blob 1111111111111111111111111111111111111111      42\tden-pack.toml\x00120000 blob 2222222222222222222222222222222222222222      9\tlink.toml\0";
        let t = parse_tree(raw).unwrap();
        assert_eq!(t["den-pack.toml"].size, 42);
        assert_eq!(t["link.toml"].mode, "120000");
    }
}
