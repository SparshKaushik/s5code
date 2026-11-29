use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};
use std::os::windows::process::CommandExt;

use crate::host::Event;
use super::{Settings, release, windows};

static GENERATION: AtomicU64 = AtomicU64::new(0);
static SUPERVISOR: Mutex<()> = Mutex::new(());
static BACKEND: Mutex<Option<Backend>> = Mutex::new(None);
static HOME: Mutex<Option<(String, String)>> = Mutex::new(None);

const CREATE_NO_WINDOW: u32 = 0x08000000;
const POLL: Duration = Duration::from_millis(100);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(90);

const CHECK: &str = r#"
set -eu
binary="$HOME/.s5code/runtime/wsl/$1/s5code-server"
[ -x "$binary" ] && [ "$(sha256sum "$binary" | cut -d ' ' -f 1)" = "$2" ]
[ "$("$binary" --version)" = "t3 v$1" ]
"#;

const INSTALL: &str = r#"
set -eu
umask 077
dir="$HOME/.s5code/runtime/wsl/$1"
mkdir -p "$dir"
part=$(mktemp "$dir/.server.XXXXXX")
trap 'rm -f "$part"' EXIT
cat > "$part"
[ "$(sha256sum "$part" | cut -d ' ' -f 1)" = "$2" ]
chmod 700 "$part"
[ "$("$part" --version)" = "t3 v$1" ]
mv -f "$part" "$dir/s5code-server"
"#;

const RUN: &str = r#"
set -eu
unset T3CODE_HOME T3CODE_PORT T3CODE_HOST T3CODE_MODE T3CODE_BOOTSTRAP_FD T3CODE_TAILSCALE_SERVE T3CODE_TAILSCALE_SERVE_PORT
cd "$HOME"
IFS= read -r bootstrap
exec 3<&0
"$HOME/.s5code/runtime/wsl/$1/s5code-server" --bootstrap-fd 0 3<&- <<EOF &
$bootstrap
EOF
server=$!
trap 'kill "$server" 2>/dev/null || true' EXIT HUP INT TERM
(
  while IFS= read -r ignored; do :; done <&3
  kill "$server" 2>/dev/null || true
) &
watcher=$!
code=0
wait "$server" || code=$?
trap - EXIT HUP INT TERM
kill "$watcher" 2>/dev/null || true
exit "$code"
"#;

struct Backend {
    generation: u64,
    child: Child,
    control: Option<ChildStdin>,
}

impl Backend {
    fn stop(mut self) {
        drop(self.control.take());
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(POLL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn current(generation: u64) -> bool {
    GENERATION.load(Ordering::SeqCst) == generation
}

pub fn reconcile(native_binary: PathBuf, tx: Sender<Event>, wake: crate::Waker) {
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let _guard = SUPERVISOR.lock().unwrap();
        if !current(generation) { return; }
        stop_backend();
        if !current(generation) { return; }
        let send = |event| {
            if current(generation) {
                let _ = tx.send(event);
                wake();
            }
        };
        let result = windows::document().map(|doc| Settings::from_document(&doc));
        match result {
            Ok(config) if config.enabled => {
                if let Some(failure) = supervise(generation, &native_binary, config, &send) {
                    stop_backend();
                    let (error, fatal) = match failure {
                        Failure::Fatal(reason) => (reason, true),
                        Failure::Owned => (STATE_DIR_OWNED.into(), false),
                        Failure::Retry(reason) => (reason, false),
                    };
                    send(Event::WslOffline { generation, error: Some(error), fatal });
                }
            }
            Ok(_) => send(Event::WslOffline { generation, error: None, fatal: false }),
            Err(error) => send(Event::WslOffline { generation, error: Some(error), fatal: false }),
        }
    });
}

/// The distro user's `$HOME`, known once the WSL backend has started there.
pub fn user_home(distro: &str) -> Option<String> {
    HOME.lock().unwrap().as_ref().filter(|(owner, _)| owner == distro).map(|(_, home)| home.clone())
}

pub fn shutdown() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    stop_backend();
}

fn stop_backend() {
    let backend = BACKEND.lock().unwrap().take();
    if let Some(backend) = backend { backend.stop(); }
}

fn wsl(distro: &str) -> Command {
    let mut command = Command::new("wsl.exe");
    command.args(["-d", distro, "--exec"]).creation_flags(CREATE_NO_WINDOW);
    command
}

fn output(command: &mut Command) -> Result<String, String> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().map_err(|error| error.to_string())?;
    let mut pipe = child.stdout.take().expect("piped WSL command output");
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes).map(|_| bytes)
    });
    wait(&mut child, Duration::from_secs(30))?;
    let bytes = reader.join().map_err(|_| "Couldn't read the WSL command result.")?
        .map_err(|error| error.to_string())?;
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

fn wait(child: &mut Child, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("The command exited with {status}.")),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(result.err().map_or_else(|| "The command timed out.".into(), |error| error.to_string()));
            }
        }
    }
}

struct Download(PathBuf);

impl Drop for Download {
    fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); }
}

fn install(distro: &str, version: &str, arch: &str) -> Result<(), Failure> {
    let name = format!("s5code-server-{version}-linux-{arch}");
    let url = format!("{}/v{version}", crate::env::ssh::release_base_url());
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60)).user_agent("s5code-rune-wsl").build();
    let manifest = agent.get(&format!("{url}/SHA256SUMS")).call().map_err(|error| error.to_string())
        .and_then(|response| response.into_string().map_err(|error| error.to_string())).map_err(Failure::Retry)?;
    let sha = release::checksum(&manifest, &name)
        .ok_or_else(|| Failure::Fatal(format!("Release v{version} doesn't publish a checksum for {name}.")))?.to_ascii_lowercase();
    if output(wsl(distro).args(["sh", "-c", CHECK, "sh", version, &sha])).is_ok() { return Ok(()); }
    download(distro, version, &agent, &url, &name, &sha).map_err(Failure::Retry)
}

fn download(distro: &str, version: &str, agent: &ureq::Agent, url: &str, name: &str, sha: &str) -> Result<(), String> {
    let response = agent.get(&format!("{url}/{name}")).call().map_err(|error| error.to_string())?;
    let length = response.header("Content-Length").and_then(|s| s.parse::<u64>().ok());
    let path = std::env::temp_dir().join(format!("s5code-wsl-{}.part", s5_net::uuid()));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&path).map_err(|error| error.to_string())?;
    let download = Download(path);
    let copied = super::super::updates::copy_hashed(
        &mut response.into_reader(), &mut file, length.unwrap_or(0), &|_| {},
    );
    drop(file);
    let (actual, size) = copied.map_err(|error| error.to_string())?;
    if actual != sha || length.is_some_and(|expected| size != expected) {
        return Err(format!("The downloaded {name} didn't match its release's checksum, so it was discarded."));
    }
    let file = File::open(&download.0).map_err(|error| error.to_string())?;
    let mut child = wsl(distro).args(["sh", "-c", INSTALL, "sh", version, sha])
        .stdin(file).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|error| error.to_string())?;
    wait(&mut child, Duration::from_secs(120))
}

fn start_backend(generation: u64, distro: &str, version: &str, ip: Ipv4Addr, port: u16, credential: &str) -> Result<(), String> {
    let log = crate::host::t3_home().join("userdata/logs/desktop-rune-wsl.log");
    let _ = std::fs::create_dir_all(log.parent().unwrap());
    // Electron's rotating backend logs: restarts append until the log passes the size cap.
    if std::fs::metadata(&log).is_ok_and(|m| m.len() > crate::host::LOG_MAX_BYTES) {
        crate::host::rotate_log(&log, crate::host::LOG_MAX_FILES);
    }
    let log = OpenOptions::new().create(true).append(true).open(log).map_err(|error| error.to_string())?;
    let stdout = log.try_clone().map_err(|error| error.to_string())?;
    let bootstrap = serde_json::json!({
        "mode": "desktop",
        "noBrowser": true,
        "port": port,
        "host": ip,
        "desktopBootstrapToken": credential,
        "tailscaleServeEnabled": false,
        "tailscaleServePort": 443,
    });
    let mut child = wsl(distro).args(["sh", "-c", RUN, "sh", version])
        .stdin(Stdio::piped()).stdout(stdout).stderr(log).spawn().map_err(|error| error.to_string())?;
    let control = child.stdin.take();
    let mut backend = Backend { generation, child, control };
    let result = writeln!(backend.control.as_mut().expect("piped WSL bootstrap"), "{bootstrap}");
    let mut slot = BACKEND.lock().unwrap();
    if current(generation) && result.is_ok() {
        *slot = Some(backend);
        Ok(())
    } else {
        drop(slot);
        backend.stop();
        result.map_err(|error| error.to_string())
    }
}

/// The backend's exit code, once it has exited.
fn exit_code(generation: u64) -> Option<i32> {
    let mut slot = BACKEND.lock().unwrap();
    let backend = slot.as_mut().filter(|backend| backend.generation == generation)?;
    backend.child.try_wait().ok().flatten()?.code()
}

/// Electron's `onStateDirOwned` reason for the WSL backend.
const STATE_DIR_OWNED: &str = "Another S5 Code server is using this distro's T3 home, or an older background service is set up for it. Stop that server or pair with it, or try `t3 update` in the distro. If the older launcher cannot update, run `t3 service uninstall` and optionally reinstall with `t3 service install` from a current CLI in the distro. Use `npx t3@latest` if `t3` is missing or outdated, and pass `--base-dir` with the service's T3 home to each command.";

fn running(generation: u64) -> bool {
    BACKEND.lock().unwrap().as_mut().is_some_and(|backend| {
        backend.generation == generation && matches!(backend.child.try_wait(), Ok(None))
    })
}

const POLICY: &str = "Your organization's policy refused to start the WSL backend.";

/// How starting the WSL backend failed, after Electron's preflight `fatal` flag.
#[derive(Debug, PartialEq)]
enum Failure {
    /// A blip, such as a transport error, a download or a crash: retried with backoff.
    Retry(String),
    /// Another server owns the distro's T3 home: idle until the next reconcile, preference kept.
    Owned,
    /// The distro or this build can't run the backend: idle, and WSL-only falls back to Windows.
    Fatal(String),
}

struct Prepared {
    distro: String,
    version: String,
    instance_id: String,
}

/// Runs the backend until a newer reconcile supersedes it (`None`) or it fails in a way a retry
/// can't fix. Like Electron's backend manager, blips restart for as long as WSL stays on.
fn supervise(generation: u64, native_binary: &Path, config: Settings, send: &dyn Fn(Event)) -> Option<Failure> {
    let mut prepared = None;
    retry(
        |failures| {
            if prepared.is_none() { prepared = Some(prepare(native_binary, &config)?); }
            if !current(generation) { return Ok(()); }
            run(generation, prepared.as_ref().expect("prepared WSL backend"), config.only, send, failures)
        },
        |error| send(Event::WslOffline { generation, error, fatal: false }),
        |delay| {
            let deadline = Instant::now() + delay;
            while current(generation) && Instant::now() < deadline { std::thread::sleep(POLL); }
            current(generation)
        },
    )
}

/// Electron's restart policy: 0.5 s doubling to 10 s between attempts, reporting the failure from
/// the third in a row (`STARTUP_FAILURE_RESTART_ATTEMPTS`). `attempt` zeroes `failures` once ready;
/// `wait` is false once superseded.
fn retry(
    mut attempt: impl FnMut(&mut u32) -> Result<(), Failure>,
    mut offline: impl FnMut(Option<String>),
    mut wait: impl FnMut(Duration) -> bool,
) -> Option<Failure> {
    let mut failures = 0;
    loop {
        let reason = match attempt(&mut failures) {
            Ok(()) => return None,
            Err(Failure::Retry(reason)) => reason,
            Err(failure) => return Some(failure),
        };
        failures += 1;
        offline((failures >= 3).then_some(reason));
        let delay = Duration::from_millis(500 << (failures - 1).min(5)).min(Duration::from_secs(10));
        if !wait(delay) { return None; }
    }
}

fn prepare(native_binary: &Path, config: &Settings) -> Result<Prepared, Failure> {
    use Failure::{Fatal, Retry};
    if !matches!(super::super::policy::current(), super::super::policy::Policy::None) {
        return Err(Fatal(POLICY.into()));
    }
    let instance_id = super::instance_id(config.distro.as_deref()).ok_or_else(|| Fatal("Invalid WSL distro name.".into()))?;
    let distros = windows::list_distros().map_err(Retry)?;
    let distro = config.effective_distro(&distros).ok_or_else(|| Fatal("No WSL distro is available.".into()))?;
    if !distros.iter().any(|d| d.name == distro) {
        return Err(Fatal(format!("WSL distro {distro} is unavailable.")));
    }
    let version_output = output(Command::new(native_binary).creation_flags(CREATE_NO_WINDOW).arg("--version")).map_err(Retry)?;
    let version = release::version(&version_output).ok_or_else(|| Fatal("Couldn't determine the matching server release.".into()))?;
    let machine = output(wsl(distro).args(["uname", "-m"])).map_err(Retry)?;
    let arch = release::architecture(&machine).ok_or_else(|| Fatal("The WSL distro has an unsupported architecture.".into()))?;
    if let Ok(home) = output(wsl(distro).args(["sh", "-c", r#"printf %s "$HOME""#]))
        && home.starts_with('/')
    {
        *HOME.lock().unwrap() = Some((distro.to_owned(), home));
    }
    install(distro, version, arch)?;
    Ok(Prepared { distro: distro.to_owned(), version: version.to_owned(), instance_id })
}

fn run(generation: u64, prepared: &Prepared, only: bool, send: &dyn Fn(Event), failures: &mut u32) -> Result<(), Failure> {
    use Failure::Retry;
    let Prepared { distro, version, instance_id } = prepared;
    let ips = output(wsl(distro).args(["hostname", "-I"])).map_err(Retry)?;
    let ip = ips.split_whitespace().filter_map(|ip| ip.parse::<Ipv4Addr>().ok())
        .find(|addr| !addr.is_loopback() && !addr.is_unspecified()).ok_or_else(|| Retry("The WSL distro has no IPv4 address.".into()))?;
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|socket| socket.local_addr())
        .map_err(|error| Retry(format!("No free port for the WSL backend: {error}")))?.port();
    let url = format!("http://{ip}:{port}");
    let credential = format!("{}{}", s5_net::uuid(), s5_net::uuid()).replace('-', "");
    start_backend(generation, distro, version, ip, port, &credential).map_err(Retry)?;
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let mut ready = false;
    let mut authentication_error = None;
    while current(generation) && running(generation) {
        if !ready {
            if crate::host::probe(&url) {
                let token = match crate::host::exchange(&url, &credential) {
                    Ok(token) => token,
                    Err(error) => {
                        authentication_error = Some(error);
                        break;
                    }
                };
                send(Event::WslReady { generation, distro: distro.clone(), instance_id: instance_id.clone(), url: url.clone(), token, only });
                ready = true;
                *failures = 0;
            } else if Instant::now() >= deadline {
                break;
            }
        }
        std::thread::sleep(POLL);
    }
    let code = exit_code(generation);
    stop_backend();
    if !current(generation) { return Ok(()); }
    // The server refuses for good: another one owns its T3 home, or policy forbids it.
    match code {
        Some(crate::host::EXIT_STATE_DIR_OWNED) => Err(Failure::Owned),
        Some(crate::host::EXIT_MANAGED_POLICY) => Err(Failure::Fatal(POLICY.into())),
        _ => Err(Retry(authentication_error.map_or_else(
            || "The WSL backend did not stay running. See desktop-rune-wsl.log.".into(),
            |error| format!("The WSL backend refused its desktop credential: {error}"),
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blips_retry_with_backoff_and_only_a_streak_is_reported() {
        let mut results = vec![
            Err(Failure::Fatal("distro removed".into())),
            Err(Failure::Retry("crash".into())),
            Err(Failure::Retry("crash".into())),
            Err(Failure::Retry("crash".into())),
            Err(Failure::Retry("crash".into())),
            Err(Failure::Retry("crash".into())),
            Err(Failure::Retry("crash".into())),
            Err(Failure::Retry("crash".into())),
            Err(Failure::Retry("crash".into())),
            Err(Failure::Retry("blip".into())),
        ];
        let (mut reports, mut delays, mut calls) = (Vec::new(), Vec::new(), 0);
        let failure = retry(
            |failures| {
                calls += 1;
                // The third attempt got ready before it crashed, which starts a new streak.
                if calls == 3 { *failures = 0; }
                results.pop().unwrap()
            },
            |error| reports.push(error),
            |delay| { delays.push(delay.as_millis()); true },
        );
        assert_eq!(failure, Some(Failure::Fatal("distro removed".into())), "a fatal failure stops the retries");
        assert_eq!(delays, [500, 1000, 500, 1000, 2000, 4000, 8000, 10000, 10000]);
        let reported: Vec<_> = reports.iter().map(Option::is_some).collect();
        assert_eq!(reported, [false, false, false, false, true, true, true, true, true], "the third failure in a row is reported, and every one after it");

        assert_eq!(retry(|_| Err(Failure::Owned), |_| {}, |_| true), Some(Failure::Owned), "an owned T3 home waits for the next reconcile");
        let mut waits = 0;
        assert_eq!(retry(|_| Err(Failure::Retry("crash".into())), |_| {}, |_| { waits += 1; waits < 2 }), None, "a newer reconcile ends the retries");
        assert_eq!(waits, 2);
    }
}
