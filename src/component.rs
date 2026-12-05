//! The component host: sandboxed WebAssembly components (D3, D27), with the limits the sandbox test
//! called for (D28 to D30). Milestone 0 proves the host; cards and integrations start using it in
//! milestone 1.
//!
//! - **D28, compile once at install, in a separate short-lived process.** [`Host::install`] writes
//!   the component's `.wasm` to the cache directory and runs `den-dash __compile-component` on it,
//!   so the compiler's memory peak never lands in the server. The compiled artifact is cached
//!   under the component's SHA-256 and the engine's compatibility hash, and is only ever produced
//!   by this host: a precompiled artifact from outside is never loaded. The cache directory must
//!   be a real directory owned by this process's user (one with group or other access is
//!   tightened, one owned by someone else refused), and every artifact must be a private regular
//!   file of that user, checked again each time one is loaded.
//! - **D29, inert system interfaces.** The standard WASI interfaces a toolchain imports are linked,
//!   with nothing real behind the sensitive ones: no files (no preopened directories), no
//!   environment, no arguments, closed standard input and output, and no network (TCP, UDP and name
//!   lookups refused). Clocks and random numbers are real; they disclose nothing. An import the
//!   host doesn't provide makes the component fail to load.
//! - **D30, limits per call.** Every call gets a fresh instance with a time limit (epoch
//!   interruption, ticked every [`TICK`]), a memory limit for all of its linear memories together,
//!   bounds on how many memories, tables and instances it creates, a stack limit, and a cap on the
//!   size of what it returns.
//!
//! A component exports `render: func(input: string) -> string`: JSON in, JSON out.

use sha2::{Digest, Sha256};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wasmtime::component::{Component, InstancePre, Linker, ResourceTable};
use wasmtime::{Config, Engine, ResourceLimiter, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

/// How often the time limit is checked.
pub const TICK: Duration = Duration::from_millis(5);
/// The hidden command that compiles a component in its own process.
pub const COMPILE_COMMAND: &str = "__compile-component";
/// How long compiling a component may take.
pub const COMPILE_TIMEOUT: Duration = Duration::from_secs(120);
/// The largest `.wasm` the host accepts.
pub const MAX_COMPONENT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Wall-clock time per call.
    pub time: Duration,
    /// Linear memory per instance, in bytes.
    pub memory: usize,
    /// The largest string a call may return, in bytes.
    pub output: usize,
    /// The WebAssembly stack, in bytes.
    pub stack: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_millis(500),
            memory: 64 * 1024 * 1024,
            output: 1024 * 1024,
            stack: 512 * 1024,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum CallError {
    /// The call ran past its time limit.
    Timeout,
    /// The component asked for more memory than its limit.
    Memory,
    /// The component returned more than the output cap.
    Output(usize),
    /// Any other trap (stack overflow, unreachable, out-of-bounds access...).
    Trap(String),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Timeout => write!(f, "the component ran past its time limit"),
            CallError::Memory => write!(f, "the component asked for more memory than its limit"),
            CallError::Output(n) => write!(f, "the component returned {n} bytes, over the cap"),
            CallError::Trap(t) => write!(f, "the component failed: {t}"),
        }
    }
}

impl std::error::Error for CallError {}

/// The engine configuration, shared by the server and the compile process so that what one
/// compiles the other can load.
fn engine(limits: &Limits) -> anyhow::Result<Engine> {
    let mut c = Config::new();
    c.wasm_component_model(true)
        .epoch_interruption(true)
        .max_wasm_stack(limits.stack);
    Engine::new(&c)
}

/// The entry point of `den-dash __compile-component <input.wasm> <output>`: compile one component
/// and write the artifact owner-only. Runs in its own process (D28).
pub fn compile_main(input: &Path, output: &Path) -> anyhow::Result<()> {
    let wasm = std::fs::read(input)?;
    let engine = engine(&Limits::default())?;
    let artifact = engine.precompile_component(&wasm)?;
    write_private(output, &artifact)?;
    Ok(())
}

struct State {
    wasi: WasiCtx,
    table: ResourceTable,
    limiter: Limiter,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Holds a call to its budget: the memory of all of its linear memories together (initial sizes
/// included, since wasmtime asks before creating each one), a bound on how many memories, tables
/// and instances it may create, and on table elements in total. Remembers a refused memory request.
struct Limiter {
    memory: usize,
    memory_used: usize,
    table_elements: usize,
    hit_memory: bool,
}

/// Table elements one call may hold in total.
const MAX_TABLE_ELEMENTS: usize = 100_000;

impl Limiter {
    fn new(memory: usize) -> Self {
        Self {
            memory,
            memory_used: 0,
            table_elements: 0,
            hit_memory: false,
        }
    }
}

impl ResourceLimiter for Limiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> anyhow::Result<bool> {
        let more = desired.saturating_sub(current);
        match self.memory_used.checked_add(more) {
            Some(total) if total <= self.memory => {
                self.memory_used = total;
                Ok(true)
            }
            _ => {
                self.hit_memory = true;
                anyhow::bail!("memory limit reached");
            }
        }
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> anyhow::Result<bool> {
        let more = desired.saturating_sub(current);
        match self.table_elements.checked_add(more) {
            Some(total) if total <= MAX_TABLE_ELEMENTS => {
                self.table_elements = total;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn instances(&self) -> usize {
        64
    }

    fn tables(&self) -> usize {
        64
    }

    fn memories(&self) -> usize {
        16
    }
}

/// A component ready to call.
pub struct Loaded {
    pre: InstancePre<State>,
}

/// What [`Host::install`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// The cache key: the component's SHA-256 and the engine's compatibility hash.
    pub key: String,
    /// Whether this install compiled it (false: it was already in the cache).
    pub compiled: bool,
}

pub struct Host {
    engine: Engine,
    linker: Linker<State>,
    limits: Limits,
    cache_dir: PathBuf,
    /// The user that owns the cache (this process's user), checked at start.
    owner: Owner,
    compiler: PathBuf,
    stop: Arc<AtomicBool>,
}

impl Host {
    /// A host that caches compiled components in `cache_dir` and compiles them by running
    /// `compiler` (the `den-dash` binary) with [`COMPILE_COMMAND`].
    pub fn new(cache_dir: &Path, compiler: &Path, limits: Limits) -> anyhow::Result<Self> {
        make_private_dir(cache_dir)?;
        let owner = trust_dir(cache_dir)?;
        let engine = engine(&limits)?;
        let mut linker = Linker::new(&engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
        let stop = Arc::new(AtomicBool::new(false));
        {
            let engine = engine.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("component-epoch".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(TICK);
                        engine.increment_epoch();
                    }
                })?;
        }
        Ok(Self {
            engine,
            linker,
            limits,
            cache_dir: cache_dir.to_path_buf(),
            owner,
            compiler: compiler.to_path_buf(),
            stop,
        })
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// The engine the host loads with: for tests and diagnostics that load an artifact as the
    /// host does.
    #[doc(hidden)]
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    fn key(&self, wasm: &[u8]) -> String {
        let digest = Sha256::digest(wasm);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.engine.precompile_compatibility_hash().hash(&mut h);
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        format!("{hex}-{:016x}", h.finish())
    }

    fn artifact(&self, key: &str) -> PathBuf {
        self.cache_dir.join(format!("{key}.cwasm"))
    }

    /// Compile a component once, in a separate process, and cache the result (D28). Installing
    /// the same component again uses the cache.
    pub fn install(&self, wasm: &[u8]) -> anyhow::Result<Installed> {
        if wasm.len() > MAX_COMPONENT_BYTES {
            anyhow::bail!("the component is larger than {MAX_COMPONENT_BYTES} bytes");
        }
        let key = self.key(wasm);
        let artifact = self.artifact(&key);
        if artifact.exists() {
            return Ok(Installed {
                key,
                compiled: false,
            });
        }
        let tmp_in = self.cache_dir.join(format!(".incoming-{key}.wasm"));
        let tmp_out = self.cache_dir.join(format!(".incoming-{key}.cwasm"));
        let _ = std::fs::remove_file(&tmp_in);
        let _ = std::fs::remove_file(&tmp_out);
        write_private(&tmp_in, wasm)?;
        let result = run_compiler(&self.compiler, &tmp_in, &tmp_out);
        let _ = std::fs::remove_file(&tmp_in);
        if let Err(e) = result {
            let _ = std::fs::remove_file(&tmp_out);
            return Err(e);
        }
        std::fs::rename(&tmp_out, &artifact)?;
        Ok(Installed {
            key,
            compiled: true,
        })
    }

    /// Load a cached component and check that the host provides everything it imports.
    pub fn load(&self, key: &str) -> anyhow::Result<Loaded> {
        if !key.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            anyhow::bail!("not a component key");
        }
        let path = self.artifact(key);
        check_private(&self.cache_dir, self.owner, true)?;
        check_private(&path, self.owner, false)?;
        // Read into memory, not mapped from the file: wasmtime then makes its own anonymous copy
        // executable. Mapping the file (deserialize_file) needs the file's mount to allow
        // executable mappings, and a hardened service's state directory may not (a noexec mount),
        // which left every component unloadable there. The cache stays a cache of data files.
        let bytes = read_artifact(&path)?;
        // Safety: the artifact was produced by this host's own compile process from a component
        // it was given. It sits, owner-only, in a cache directory that this process's user owns
        // and nobody else can write (both checked just above, and the directory at start), and an
        // artifact is never accepted from outside. Wasmtime also checks that it was compiled by
        // this version with this configuration.
        let component = unsafe { Component::deserialize(&self.engine, &bytes)? };
        let pre = self.linker.instantiate_pre(&component)?;
        Ok(Loaded { pre })
    }

    /// Call the component's `render` with the limits, in a fresh instance.
    pub fn render(&self, c: &Loaded, input: &str) -> Result<String, CallError> {
        let mut wasi = WasiCtxBuilder::new();
        wasi.allow_tcp(false)
            .allow_udp(false)
            .allow_ip_name_lookup(false);
        let mut store = Store::new(
            &self.engine,
            State {
                wasi: wasi.build(),
                table: ResourceTable::new(),
                limiter: Limiter::new(self.limits.memory),
            },
        );
        store.limiter(|s| &mut s.limiter);
        // The deadline counts ticks from the current epoch, and the ticker is part-way through an
        // interval when the call starts, so the first tick can come at once. One extra tick makes
        // sure a call always gets at least its full time limit (and at most one tick more).
        let ticks = self.limits.time.as_nanos().div_ceil(TICK.as_nanos()) as u64;
        store.set_epoch_deadline(ticks.max(1) + 1);
        store.epoch_deadline_trap();

        let result = (|| {
            let instance = c.pre.instantiate(&mut store)?;
            let render = instance.get_typed_func::<(&str,), (String,)>(&mut store, "render")?;
            let (out,) = render.call(&mut store, (input,))?;
            render.post_return(&mut store)?;
            Ok::<_, anyhow::Error>(out)
        })();
        match result {
            Ok(out) if out.len() > self.limits.output => Err(CallError::Output(out.len())),
            Ok(out) => Ok(out),
            Err(_) if store.data().limiter.hit_memory => Err(CallError::Memory),
            Err(e) => match e.downcast_ref::<wasmtime::Trap>() {
                Some(wasmtime::Trap::Interrupt) => Err(CallError::Timeout),
                Some(t) => Err(CallError::Trap(t.to_string())),
                None => Err(CallError::Trap(format!("{e:#}"))),
            },
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The largest compiled artifact read back from the cache. A compiled component is a few times its
/// source's size at most; anything larger is not one of ours.
const MAX_ARTIFACT_BYTES: u64 = 4 * MAX_COMPONENT_BYTES as u64;

/// A cached artifact's bytes, read whole (see `Host::load`), refusing one past the size cap.
fn read_artifact(path: &Path) -> anyhow::Result<Vec<u8>> {
    use std::io::Read;
    let f = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    f.take(MAX_ARTIFACT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_ARTIFACT_BYTES {
        anyhow::bail!("the compiled component is larger than {MAX_ARTIFACT_BYTES} bytes");
    }
    Ok(bytes)
}

fn run_compiler(exe: &Path, input: &Path, output: &Path) -> anyhow::Result<()> {
    let mut child = Command::new(exe)
        .arg(COMPILE_COMMAND)
        .arg(input)
        .arg(output)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + COMPILE_TIMEOUT;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("compiling the component took too long");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if !status.success() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            use std::io::Read;
            let _ = (&mut e).take(4096).read_to_string(&mut err);
        }
        anyhow::bail!(
            "the component did not compile: {}",
            err.lines().last().unwrap_or("").trim()
        );
    }
    Ok(())
}

#[cfg(unix)]
type Owner = u32;
#[cfg(not(unix))]
type Owner = ();

/// Make sure the cache directory can be trusted before anything in it is: a real directory (not a
/// symbolic link), owned by this process's user, and private to it. A directory that has group or
/// other access is tightened; one owned by someone else is refused. Returns the owner.
#[cfg(unix)]
fn trust_dir(dir: &Path) -> anyhow::Result<Owner> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        anyhow::bail!("{} is not a directory", dir.display());
    }
    // This process's user: the owner of a file it creates.
    let probe = dir.join(format!(".owner-{}", std::process::id()));
    let _ = std::fs::remove_file(&probe);
    write_private(&probe, b"")?;
    let me = std::fs::symlink_metadata(&probe)?.uid();
    std::fs::remove_file(&probe)?;
    if meta.uid() != me {
        anyhow::bail!(
            "{} belongs to another user; refusing to use it",
            dir.display()
        );
    }
    if meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        tracing::warn!(
            "made {} private ({:o} -> 700)",
            dir.display(),
            meta.mode() & 0o777
        );
    }
    check_private(dir, me, true)?;
    Ok(me)
}

#[cfg(not(unix))]
fn trust_dir(_dir: &Path) -> anyhow::Result<Owner> {
    Ok(())
}

/// Check that a path is a real directory or file (not a symbolic link), owned by `owner` and
/// private to it.
#[cfg(unix)]
fn check_private(path: &Path, owner: Owner, dir: bool) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path)?;
    let kind_ok = if dir { meta.is_dir() } else { meta.is_file() };
    if !kind_ok || meta.uid() != owner || meta.mode() & 0o077 != 0 {
        anyhow::bail!(
            "{} is not a private {} of this user; refusing to trust it",
            path.display(),
            if dir { "directory" } else { "file" }
        );
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_private(_path: &Path, _owner: Owner, _dir: bool) -> anyhow::Result<()> {
    Ok(())
}

fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)?.write_all(bytes)
}
