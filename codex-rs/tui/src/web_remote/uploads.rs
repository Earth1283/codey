use std::collections::HashMap;
use std::collections::HashSet;
use std::io::Write;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use axum::Json;
use axum::body::Bytes;
use axum::extract::Path;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use uuid::Uuid;

use super::ServerContext;
use crate::chatwidget::UserMessage;

pub(super) const MAX_UPLOAD_BYTES: usize = 10 * 1024 * 1024;
const MAX_PENDING_BYTES: usize = 64 * 1024 * 1024;
const MAX_PENDING_FILES: usize = 32;
const UPLOAD_LIFETIME: Duration = Duration::from_secs(30 * 60);

#[derive(Default)]
pub(super) struct Uploads {
    pending: Mutex<HashMap<Uuid, Upload>>,
}

struct Upload {
    created: Instant,
    size: usize,
    name: String,
    content: UploadContent,
}

enum UploadContent {
    Image(Arc<str>),
    File(tempfile::TempPath),
}

impl Uploads {
    pub(super) fn prepare_message(
        &self,
        text: String,
        ids: &[Uuid],
        images_supported: bool,
        local_files_supported: bool,
    ) -> Result<(UserMessage, Vec<String>), &'static str> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| "Uploads are unavailable.")?;
        pending.retain(|_, upload| upload.created.elapsed() < UPLOAD_LIFETIME);
        let mut unique = HashSet::new();
        for id in ids {
            let Some(upload) = pending.get(id).filter(|_| unique.insert(id)) else {
                return Err("An upload expired or was removed. Attach it again.");
            };
            match upload.content {
                UploadContent::Image(_) if !images_supported => {
                    return Err("The selected model cannot accept images.");
                }
                UploadContent::File(_) if !local_files_supported => {
                    return Err("File attachments require a local Codey backend.");
                }
                _ => {}
            }
        }
        let uploads: Vec<_> = ids.iter().filter_map(|id| pending.remove(id)).collect();
        drop(pending);

        let mut message = UserMessage::from(text);
        let mut names = Vec::new();
        let mut paths = Vec::new();
        for upload in uploads {
            names.push(upload.name);
            match upload.content {
                UploadContent::Image(url) => message.remote_image_urls.push(url),
                UploadContent::File(file) => {
                    let path = file
                        .keep()
                        .map_err(|_| "Could not keep the uploaded file.")?;
                    paths.push(path.display().to_string());
                }
            }
        }
        if !paths.is_empty() {
            if !message.text.is_empty() {
                message.text.push_str("\n\n");
            }
            message.text.push_str("Attached files:\n");
            message.text.push_str(
                &paths
                    .into_iter()
                    .map(|path| format!("- {path}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        Ok((message, names))
    }
}

pub(super) async fn upload(
    State(ctx): State<ServerContext>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Json<Uuid>, (StatusCode, &'static str)> {
    let name = headers
        .get("x-codey-file-name")
        .and_then(|header| header.to_str().ok())
        .and_then(|name| urlencoding::decode(name).ok())
        .map(|name| clean_name(&name))
        .ok_or((StatusCode::BAD_REQUEST, "Choose a file to upload."))?;
    let directory = ctx
        .state
        .read()
        .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "Uploads are unavailable."))?
        .codex_home
        .join("attachments")
        .join("web-uploads");
    let entry = tokio::task::spawn_blocking(move || create_upload(name, bytes, directory))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not save the upload.",
        ))?;
    let mut pending = ctx
        .uploads
        .pending
        .lock()
        .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "Uploads are unavailable."))?;
    pending.retain(|_, upload| upload.created.elapsed() < UPLOAD_LIFETIME);
    let total: usize = pending.values().map(|upload| upload.size).sum();
    if pending.len() >= MAX_PENDING_FILES || total.saturating_add(entry.size) > MAX_PENDING_BYTES {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            "Send or remove pending attachments first.",
        ));
    }
    let id = Uuid::new_v4();
    pending.insert(id, entry);
    Ok(Json(id))
}

pub(super) async fn remove(State(ctx): State<ServerContext>, Path(id): Path<Uuid>) -> StatusCode {
    if let Ok(mut pending) = ctx.uploads.pending.lock() {
        pending.remove(&id);
    }
    StatusCode::NO_CONTENT
}

pub(super) fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok() {
        Some(image::ImageFormat::Png) => Some("image/png"),
        Some(image::ImageFormat::Jpeg) => Some("image/jpeg"),
        Some(image::ImageFormat::Gif) => Some("image/gif"),
        Some(image::ImageFormat::WebP) => Some("image/webp"),
        _ => None,
    }
}

fn create_upload(
    name: String,
    bytes: Bytes,
    directory: std::path::PathBuf,
) -> std::io::Result<Upload> {
    let mime = image_mime(&bytes);
    let size = bytes.len();
    let content = if let Some(mime) = mime {
        UploadContent::Image(format!("data:{mime};base64,{}", STANDARD.encode(bytes)).into())
    } else {
        std::fs::create_dir_all(&directory)?;
        let mut file = tempfile::Builder::new()
            .prefix("upload-")
            .suffix(&format!("-{name}"))
            .tempfile_in(directory)?;
        file.write_all(&bytes)?;
        UploadContent::File(file.into_temp_path())
    };
    Ok(Upload {
        created: Instant::now(),
        size,
        name,
        content,
    })
}

fn clean_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = base
        .chars()
        .take(120)
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | ' ') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let name = name.trim_matches(['.', ' ']);
    if name.is_empty() {
        "attachment".to_string()
    } else {
        name.to_string()
    }
}
