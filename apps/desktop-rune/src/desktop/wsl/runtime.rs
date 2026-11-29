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
                if let Err(error) = supervise(generation, &native_binary, config, &send) {
                    stop_backend();
                    send(Event::WslOffline { generation, error: Some(error) });
                }
            }
            Ok(_) => send(Event::WslOffline { generation, error: None }),
            Err(error) => send(Event::WslOffline { generation, error: Some(error) }),
        }
    });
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

fn install(distro: &str, version: &str, arch: &str) -> Result<(), String> {
    let name = format!("s5code-server-{version}-linux-{arch}");
    let url = format!("{}/v{version}", crate::env::ssh::release_base_url());
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60)).user_agent("s5code-rune-wsl").build();
    let manifest = agent.get(&format!("{url}/SHA256SUMS")).call().map_err(|error| error.to_string())?
        .into_string().map_err(|error| error.to_string())?;
    let sha = release::checksum(&manifest, &name)
        .ok_or_else(|| format!("Release v{version} doesn't publish a checksum for {name}."))?.to_ascii_lowercase();
    if output(wsl(distro).args(["sh", "-c", CHECK, "sh", version, &sha])).is_ok() { return Ok(()); }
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
    let mut child = wsl(distro).args(["sh", "-c", INSTALL, "sh", version, &sha])
        .stdin(file).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|error| error.to_string())?;
    wait(&mut child, Duration::from_secs(120))
}

fn start_backend(generation: u64, distro: &str, version: &str, ip: Ipv4Addr, port: u16, credential: &str) -> Result<(), String> {
    let log = crate::host::t3_home().join("userdata/logs/desktop-rune-wsl.log");
    let _ = std::fs::create_dir_all(log.parent().unwrap());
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

fn supervise(generation: u64, native_binary: &Path, config: Settings, send: &dyn Fn(Event)) -> Result<(), String> {
    if !matches!(super::super::policy::current(), super::super::policy::Policy::None) {
        return Err("Your organization's policy refused to start the WSL backend.".into());
    }
    let instance_id = super::instance_id(config.distro.as_deref()).ok_or("Invalid WSL distro name.")?;
    let distros = windows::list_distros()?;
    let distro = config.effective_distro(&distros).ok_or("No WSL distro is available.")?;
    if !distros.iter().any(|d| d.name == distro) {
        return Err(format!("WSL distro {distro} is unavailable."));
    }
    let version_output = output(Command::new(native_binary).creation_flags(CREATE_NO_WINDOW).arg("--version"))?;
    let version = release::version(&version_output).ok_or("Couldn't determine the matching server release.")?;
    let machine = output(wsl(distro).args(["uname", "-m"]))?;
    let arch = release::architecture(&machine).ok_or("The WSL distro has an unsupported architecture.")?;
    if !current(generation) { return Ok(()); }
    install(distro, version, arch)?;
    let mut failures = 0;
    while current(generation) {
        let ips = output(wsl(distro).args(["hostname", "-I"]))?;
        let ip = ips.split_whitespace().filter_map(|ip| ip.parse::<Ipv4Addr>().ok())
            .find(|addr| !addr.is_loopback() && !addr.is_unspecified()).ok_or("The WSL distro has no IPv4 address.")?;
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|socket| socket.local_addr())
            .map_err(|error| format!("No free port for the WSL backend: {error}"))?.port();
        let url = format!("http://{ip}:{port}");
        let credential = format!("{}{}", s5_net::uuid(), s5_net::uuid()).replace('-', "");
        start_backend(generation, distro, version, ip, port, &credential)?;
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
                    send(Event::WslReady { generation, distro: distro.into(), instance_id: instance_id.clone(), url: url.clone(), token, only: config.only });
                    ready = true;
                    failures = 0;
                } else if Instant::now() >= deadline {
                    break;
                }
            }
            std::thread::sleep(POLL);
        }
        let code = exit_code(generation);
        stop_backend();
        if !current(generation) { break; }
        // The server refuses for good: another one owns its T3 home, or policy forbids it.
        match code {
            Some(crate::host::EXIT_STATE_DIR_OWNED) => return Err(STATE_DIR_OWNED.into()),
            Some(crate::host::EXIT_MANAGED_POLICY) => return Err("Your organization's policy refused to start the WSL backend.".into()),
            _ => {}
        }
        failures += 1;
        if failures >= 3 {
            return Err(authentication_error.map_or_else(
                || "The WSL backend did not stay running. See desktop-rune-wsl.log.".into(),
                |error| format!("The WSL backend refused its desktop credential: {error}"),
            ));
        }
        send(Event::WslOffline { generation, error: None });
        std::thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}
