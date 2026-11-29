pub(super) fn version(output: &str) -> Option<&str> {
    let output = output.trim();
    let version = output.strip_prefix("t3 v").unwrap_or(output);
    crate::env::ssh::exact_version(version).then_some(version)
}

pub(super) fn architecture(machine: &str) -> Option<&'static str> {
    match machine.trim() {
        "x86_64" => Some("x64"),
        "aarch64" | "arm64" => Some("arm64"),
        _ => None,
    }
}

pub(super) fn checksum<'a>(manifest: &'a str, name: &str) -> Option<&'a str> {
    let mut matching = manifest.lines().filter_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        let file = file.trim_start().strip_prefix('*').unwrap_or(file.trim_start());
        (file == name).then_some(hash)
    });
    let hash = matching.next()?;
    (matching.next().is_none() && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_and_architecture_must_match_a_versioned_server_asset() {
        assert_eq!(version("0.2.73\r\n"), Some("0.2.73"));
        assert_eq!(version("0.2.73-preview.1"), Some("0.2.73-preview.1"));
        assert_eq!(version("t3 v0.2.73"), Some("0.2.73"));
        assert_eq!(version("t3 0.2.73"), None);
        assert_eq!(version("0.2.73/../"), None);
        assert_eq!(architecture("aarch64\n"), Some("arm64"));
        assert_eq!(architecture("x86_64"), Some("x64"));
        assert_eq!(architecture("i686"), None);
    }

    #[test]
    fn checksum_requires_one_exact_asset_name() {
        let hash = "ba".repeat(32);
        let name = "s5code-server-0.2.73-linux-x64";
        let entry = format!("{hash} *{name}");
        assert_eq!(checksum(&format!("{hash}  {name}.old\n{entry}\n"), name), Some(hash.as_str()));
        assert_eq!(checksum(&format!("{entry}\n{entry}"), name), None);
        assert_eq!(checksum(&format!("xyz  {name}"), name), None);
    }
}
