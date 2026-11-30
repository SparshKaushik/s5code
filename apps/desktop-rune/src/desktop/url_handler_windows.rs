//! Per-user protocol registration for the unpackaged Windows desktop app.

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

const OWNER: &str = "S5CodeRuneHandler";

fn reg(args: &[&str]) -> bool {
    Command::new("reg.exe").args(args).creation_flags(0x0800_0000)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .status().is_ok_and(|status| status.success())
}

fn open_command(exe: &Path) -> String {
    format!(r#""{}" "%1""#, exe.display())
}

pub(super) fn register() {
    if rune::is_headless() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    std::thread::spawn(move || {
        let command = open_command(&exe);
        for scheme in ["s5code", "t3code", s5_net::cloud::clerk::SCHEME] {
            let visible = format!(r"HKCR\{scheme}");
            let key = format!(r"HKCU\Software\Classes\{scheme}");
            if scheme == "t3code" && reg(&["query", &visible]) && !reg(&["query", &key, "/v", OWNER]) {
                continue;
            }
            let handler = format!(r"{key}\shell\open\command");
            if reg(&["add", &handler, "/ve", "/t", "REG_SZ", "/d", &command, "/f"]) {
                reg(&["add", &key, "/ve", "/t", "REG_SZ", "/d", "URL:S5 Code", "/f"]);
                reg(&["add", &key, "/v", "URL Protocol", "/t", "REG_SZ", "/d", "", "/f"]);
                reg(&["add", &key, "/v", OWNER, "/t", "REG_SZ", "/d", "", "/f"]);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_a_link_as_one_argument_to_the_installed_binary() {
        assert_eq!(
            open_command(Path::new(r"C:\Program Files\S5 Code\s5code-rune.exe")),
            r#""C:\Program Files\S5 Code\s5code-rune.exe" "%1""#,
        );
    }
}
