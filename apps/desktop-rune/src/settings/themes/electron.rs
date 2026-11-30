//! The custom themes the Electron app keeps in its renderer's localStorage (`t3code:themes:v1`),
//! read straight from Chromium's LevelDB so both apps offer the same library. Read-only: Electron
//! may hold the database open, so this never takes its lock or writes.

use serde_json::Value;
use std::path::PathBuf;
use std::sync::OnceLock;

const KEY: &[u8] = b"t3code:themes:v1";

/// Electron's saved themes, read once per launch.
pub(super) fn themes() -> &'static [Value] {
    static THEMES: OnceLock<Vec<Value>> = OnceLock::new();
    THEMES.get_or_init(|| if cfg!(test) || rune::is_headless() { vec![] } else { dir().map(|d| read(&d)).unwrap_or_default() })
}

/// `<userData>/Local Storage/leveldb`, with Electron's `s5code` user data directory.
fn dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from)?
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or(home.join(".config"))
    };
    Some(base.join("s5code/Local Storage/leveldb"))
}

fn read(dir: &std::path::Path) -> Vec<Value> {
    let mut newest: Option<(u64, Option<Vec<u8>>)> = None;
    let mut found = |key: &[u8], seq: u64, value: Option<&[u8]>| {
        if is_key(key) && newest.as_ref().is_none_or(|(s, _)| seq > *s) {
            newest = Some((seq, value.map(<[u8]>::to_vec)));
        }
    };
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else { continue };
        let Ok(bytes) = std::fs::read(&path) else { continue };
        match ext {
            "ldb" | "sst" => {
                let _ = table(&bytes, &mut found);
            }
            "log" => log(&bytes, &mut found),
            _ => {}
        }
    }
    newest.and_then(|(_, v)| v).and_then(|v| parse(&v)).unwrap_or_default()
}

/// Chromium's localStorage key: `_<origin>\0` then the script key behind an encoding byte.
fn is_key(key: &[u8]) -> bool {
    if !key.starts_with(b"_") {
        return false;
    }
    let latin1 = [b"\0\x01".as_slice(), KEY].concat();
    let utf16 = [b"\0\0".as_slice(), &KEY.iter().flat_map(|b| [*b, 0]).collect::<Vec<_>>()].concat();
    key.ends_with(&latin1) || key.ends_with(&utf16)
}

/// A stored value: an encoding byte (0 UTF-16LE, 1 Latin-1), then a JSON theme array.
fn parse(value: &[u8]) -> Option<Vec<Value>> {
    let (&encoding, rest) = value.split_first()?;
    let text = match encoding {
        0 => String::from_utf16_lossy(&rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()),
        1 => rest.iter().map(|&b| b as char).collect(),
        _ => return None,
    };
    let themes = serde_json::from_str::<Value>(&text).ok()?;
    Some(themes.as_array()?.iter().filter(|t| t["id"].as_str().is_some_and(|id| !id.is_empty()) && t["colors"].is_object()).cloned().collect())
}

fn varint(b: &[u8], mut i: usize) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(i)?;
        i += 1;
        v |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some((v, i));
        }
    }
    None
}

/// Raw Snappy, the compression Chromium's LevelDB tables use.
fn snappy(input: &[u8]) -> Option<Vec<u8>> {
    let (len, mut i) = varint(input, 0)?;
    let mut out = Vec::with_capacity(len as usize);
    while i < input.len() {
        let tag = input[i];
        i += 1;
        if tag & 3 == 0 {
            let mut n = usize::from(tag >> 2);
            if n >= 60 {
                let bytes = n - 59;
                n = (0..bytes).try_fold(0usize, |v, k| Some(v | usize::from(*input.get(i + k)?) << (8 * k)))?;
                i += bytes;
            }
            out.extend_from_slice(input.get(i..i + n + 1)?);
            i += n + 1;
            continue;
        }
        let (n, offset, width) = match tag & 3 {
            1 => (usize::from((tag >> 2) & 7) + 4, (usize::from(tag >> 5) << 8) | usize::from(*input.get(i)?), 1),
            2 => (usize::from(tag >> 2) + 1, usize::from(u16::from_le_bytes(input.get(i..i + 2)?.try_into().ok()?)), 2),
            _ => (usize::from(tag >> 2) + 1, u32::from_le_bytes(input.get(i..i + 4)?.try_into().ok()?) as usize, 4),
        };
        i += width;
        let start = out.len().checked_sub(offset).filter(|_| offset > 0)?;
        for k in 0..n {
            out.push(out[start + k]);
        }
    }
    (out.len() as u64 == len).then_some(out)
}

fn block(file: &[u8], offset: u64, size: u64) -> Option<Vec<u8>> {
    let (o, s) = (usize::try_from(offset).ok()?, usize::try_from(size).ok()?);
    let data = file.get(o..o.checked_add(s)?)?;
    match *file.get(o + s)? {
        0 => Some(data.to_vec()),
        1 => snappy(data),
        _ => None,
    }
}

/// A table block's entries, keys rebuilt from their shared prefixes.
fn entries(block: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut out = vec![];
    let Some(restarts) = block.len().checked_sub(4).map(|e| u32::from_le_bytes(block[e..].try_into().unwrap()) as usize) else { return out };
    let Some(end) = restarts.checked_mul(4).and_then(|r| block.len().checked_sub(4 + r)) else { return out };
    let (mut i, mut key) = (0, Vec::new());
    while i < end {
        let Some((shared, j)) = varint(block, i) else { break };
        let Some((unshared, j)) = varint(block, j) else { break };
        let Some((len, j)) = varint(block, j) else { break };
        let (shared, unshared, len) = (shared as usize, unshared as usize, len as usize);
        let (Some(delta), Some(value)) = (block.get(j..j + unshared), block.get(j + unshared..j + unshared + len)) else { break };
        key.truncate(shared);
        key.extend_from_slice(delta);
        out.push((key.clone(), value.to_vec()));
        i = j + unshared + len;
    }
    out
}

/// An SSTable: the footer's index block names each data block.
fn table(file: &[u8], found: &mut impl FnMut(&[u8], u64, Option<&[u8]>)) -> Option<()> {
    let footer = file.get(file.len().checked_sub(48)?..)?;
    if footer[40..] != 0xdb4775248b80fb57u64.to_le_bytes() {
        return None;
    }
    let (_, i) = varint(footer, 0)?;
    let (_, i) = varint(footer, i)?;
    let (offset, i) = varint(footer, i)?;
    let (size, _) = varint(footer, i)?;
    for (_, handle) in entries(&block(file, offset, size)?) {
        let (o, j) = varint(&handle, 0)?;
        let (s, _) = varint(&handle, j)?;
        for (key, value) in entries(&block(file, o, s)?) {
            let Some(split) = key.len().checked_sub(8) else { continue };
            let (user, tail) = key.split_at(split);
            let tag = u64::from_le_bytes(tail.try_into().ok()?);
            found(user, tag >> 8, (tag & 0xff == 1).then_some(&value[..]));
        }
    }
    Some(())
}

/// The write-ahead log: 32 KiB blocks of records, each a write batch or a fragment of one.
fn log(file: &[u8], found: &mut impl FnMut(&[u8], u64, Option<&[u8]>)) {
    let mut record = Vec::new();
    for chunk in file.chunks(32768) {
        let mut i = 0;
        while i + 7 <= chunk.len() {
            let len = usize::from(u16::from_le_bytes([chunk[i + 4], chunk[i + 5]]));
            let kind = chunk[i + 6];
            let Some(data) = chunk.get(i + 7..i + 7 + len) else { break };
            i += 7 + len;
            match kind {
                1 => {
                    let _ = batch(data, found);
                }
                2 => record = data.to_vec(),
                3 => record.extend_from_slice(data),
                4 => {
                    record.extend_from_slice(data);
                    let _ = batch(&record, found);
                    record.clear();
                }
                _ => break,
            }
        }
    }
}

fn batch(b: &[u8], found: &mut impl FnMut(&[u8], u64, Option<&[u8]>)) -> Option<()> {
    let seq = u64::from_le_bytes(b.get(0..8)?.try_into().ok()?);
    let count = u32::from_le_bytes(b.get(8..12)?.try_into().ok()?);
    fn field<'a>(b: &'a [u8], i: &mut usize) -> Option<&'a [u8]> {
        let (len, j) = varint(b, *i)?;
        let out = b.get(j..j + len as usize)?;
        *i = j + len as usize;
        Some(out)
    }
    let mut i = 12;
    for n in 0..u64::from(count) {
        let tag = *b.get(i)?;
        i += 1;
        let key = field(b, &mut i)?;
        let value = if tag == 1 { Some(field(b, &mut i)?) } else { None };
        found(key, seq + n, value);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(key: &[u8], value: &[u8], out: &mut Vec<u8>) {
        out.push(1);
        for part in [key, value] {
            out.push(part.len() as u8);
            out.extend_from_slice(part);
        }
    }

    #[test]
    fn the_newest_write_of_the_theme_key_wins_across_origins() {
        let key = |origin: &str| [format!("_{origin}\0\x01").as_bytes(), KEY].concat();
        let theme = |label: &str| [&[1u8][..], format!(r#"[{{"id":"mine","label":"{label}","colors":{{}}}},{{"id":"","colors":{{}}}}]"#).as_bytes()].concat();
        let mut batch = 1u64.to_le_bytes().to_vec();
        batch.extend_from_slice(&3u32.to_le_bytes());
        put(&key("s5code://app"), &theme("old"), &mut batch);
        put(b"_s5code://app\0\x01other", b"\x01[]", &mut batch);
        put(&key("http://localhost:5733"), &theme("new"), &mut batch);
        let mut file = vec![0, 0, 0, 0];
        file.extend_from_slice(&(batch.len() as u16).to_le_bytes());
        file.push(1);
        file.extend_from_slice(&batch);
        let dir = std::env::temp_dir().join(format!("rune-electron-themes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("000003.log"), &file).unwrap();
        let themes = read(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(themes.len(), 1, "a theme without an id is dropped");
        assert_eq!(themes[0]["label"], "new");
    }

    #[test]
    fn snappy_expands_literals_and_copies() {
        // "abcabcabcd": a 3-byte literal, a 6-byte copy 3 back, then a literal "d".
        assert_eq!(snappy(&[10, 0b1000, b'a', b'b', b'c', 0b0000_1001, 3, 0, b'd']).as_deref(), Some(&b"abcabcabcd"[..]));
        assert_eq!(snappy(&[4, 0b1000, b'a', b'b', b'c']), None, "a short body is refused");
    }

    #[test]
    fn utf16_values_decode() {
        let text: Vec<u8> = r#"[{"id":"é","colors":{}}]"#.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(parse(&[&[0u8][..], &text].concat()).unwrap()[0]["id"], "é");
    }
}
