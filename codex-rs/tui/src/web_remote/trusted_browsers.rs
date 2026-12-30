//! Remember only hashes of browser credentials, separately from live session cookies.
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;
use sha2::Sha256;

pub(super) const LIFETIME: u64 = 30 * 24 * 60 * 60;
const MAX_BROWSERS: usize = 32;
static WRITES: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize)]
struct Browser {
    digest: String,
    expires: u64,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn digest(origin: &str, token: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(format!("{origin}\n{token}")))
}

fn path(home: &Path, port: u16) -> io::Result<PathBuf> {
    if !home.is_absolute() {
        return Err(io::Error::other("Codey home unavailable"));
    }
    Ok(home.join(format!("web-trust-{port}.json")))
}

fn load(path: &Path) -> io::Result<Vec<Browser>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

pub(super) fn remember(
    home: &Path,
    port: u16,
    origin: &str,
    shutdown: &tokio_util::sync::CancellationToken,
) -> io::Result<String> {
    let _guard = WRITES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if shutdown.is_cancelled() {
        return Err(io::Error::other("Web listener stopped"));
    }
    let path = path(home, port)?;
    let mut entries = load(&path)?;
    let now = now();
    entries.retain(|entry| entry.expires > now);
    let token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
    entries.insert(
        0,
        Browser {
            digest: digest(origin, &token),
            expires: now + LIFETIME,
        },
    );
    entries.truncate(MAX_BROWSERS);
    let file = tempfile::NamedTempFile::new_in(home)?;
    serde_json::to_writer(&file, &entries)?;
    file.persist(path)?;
    Ok(token)
}

pub(super) fn valid(home: &Path, port: u16, origin: &str, token: &str) -> bool {
    if token.len() != 43 {
        return false;
    }
    let expected = digest(origin, token);
    let now = now();
    path(home, port)
        .and_then(|path| load(&path))
        .is_ok_and(|entries| {
            entries
                .iter()
                .any(|entry| entry.expires > now && entry.digest == expected)
        })
}

pub(super) fn forget(home: &Path, port: u16) -> io::Result<()> {
    let _guard = WRITES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match std::fs::remove_file(path(home, port)?) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_scoped_expire_and_can_be_revoked() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        let origin = "http://localhost:9000";
        let stop = tokio_util::sync::CancellationToken::new();
        let a = remember(root, 9000, origin, &stop)?;
        let b = remember(root, 9000, origin, &stop)?;
        let file = path(root, 9000)?;
        assert!(!std::fs::read_to_string(&file)?.contains(&a));
        assert!(valid(root, 9000, origin, &a));
        assert!(!valid(root, 9001, origin, &a));
        assert!(!valid(root, 9000, "http://other:9000", &a));
        let mut entries = load(&file)?;
        entries[0].expires = 0;
        std::fs::write(file, serde_json::to_vec(&entries)?)?;
        assert!(!valid(root, 9000, origin, &b));
        assert!(valid(root, 9000, origin, &a));
        stop.cancel();
        forget(root, 9000)?;
        assert!(!valid(root, 9000, origin, &a));
        assert!(remember(root, 9000, origin, &stop).is_err());
        Ok(())
    }
}
