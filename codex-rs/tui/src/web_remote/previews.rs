//! Published screenshots for the paired browser. A sandbox URL is a logical name,
//! never a host path supplied by a client or a transcript.
use std::io::Read;
use std::path::Path;

use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use cap_fs_ext::DirExt;
use cap_fs_ext::FollowSymlinks;
use cap_fs_ext::OpenOptionsFollowExt;
use cap_std::ambient_authority;
use cap_std::fs::Dir;
use cap_std::fs::OpenOptions;

use super::ServerContext;

const MAX_BYTES: u64 = 16 * 1024 * 1024;

fn read(home: &Path, name: &str) -> Option<(&'static str, Vec<u8>)> {
    if name.len() > 255
        || !name.as_bytes().first()?.is_ascii_alphanumeric()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return None;
    }
    let dir = Dir::open_ambient_dir(home, ambient_authority())
        .ok()?
        .open_dir_nofollow("tmp")
        .ok()?
        .open_dir_nofollow("codey-previews")
        .ok()?;
    let metadata = dir.symlink_metadata(name).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return None;
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    let file = dir.open_with(name, &options).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    let mime = super::uploads::image_mime(&bytes)?;
    Some((mime, bytes))
}

pub(super) async fn serve(
    State(ctx): State<ServerContext>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Result<Response, StatusCode> {
    if ctx.pairing.is_none() {
        return Err(StatusCode::FORBIDDEN);
    }
    let home = ctx
        .state
        .read()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .codex_home
        .clone();
    let (mime, bytes) = tokio::task::spawn_blocking(move || read(&home, &name))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox",
            ),
            (
                header::HeaderName::from_static("cross-origin-resource-policy"),
                "same-origin",
            ),
        ],
        bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_published_raster_files_are_visible() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("tmp/codey-previews");
        std::fs::create_dir_all(&dir).unwrap();
        let image = b"\x89PNG\r\n\x1a\n";
        std::fs::write(dir.join("ok.png"), image).unwrap();
        std::fs::write(dir.join("bad.png"), "<svg/>").unwrap();
        std::fs::write(home.path().join("tmp/other.png"), image).unwrap();
        assert_eq!(read(home.path(), "ok.png").unwrap().0, "image/png");
        for name in [
            "bad.png",
            "../other.png",
            "other.png",
            "/ok.png",
            "..\\other.png",
        ] {
            assert!(read(home.path(), name).is_none());
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("../other.png", dir.join("link.png")).unwrap();
            assert!(read(home.path(), "link.png").is_none());
        }
    }
}
