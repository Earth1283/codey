//! Ephemeral snapshots of tracked regular files. Git only supplies the file list.
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;

use axum::Json;
use axum::extract::State;
use cap_std::ambient_authority;
use cap_std::fs::Dir;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;

use super::ServerContext;

const LIMIT: usize = 128 * 1024 * 1024;
type Files = BTreeMap<PathBuf, Vec<u8>>;

#[derive(Default)]
pub(super) struct Store {
    snapshots: BTreeMap<String, (PathBuf, Files)>,
}

#[derive(Deserialize)]
pub(super) struct Request {
    cwd: PathBuf,
    #[serde(flatten)]
    operation: Operation,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum Operation {
    List,
    Save,
    Discard { id: String },
    Compare { id: String },
    Recover { id: String },
}

pub(super) async fn handle(
    State(ctx): State<ServerContext>,
    Json(req): Json<Request>,
) -> Json<Value> {
    let allowed = ctx.pairing.is_some()
        && ctx.state.read().is_ok_and(|s| {
            s.local_workspace
                && s.cwd == req.cwd
                && (!s.running || !matches!(req.operation, Operation::Save))
        });
    if !allowed {
        return Json(
            json!({"error":"Use a paired local workspace and wait for the turn to finish."}),
        );
    }
    let Ok(mut store) = ctx.checkpoints.clone().try_lock_owned() else {
        return Json(json!({"error":"Another checkpoint operation is running."}));
    };
    let result = tokio::task::spawn_blocking(move || store.run(req)).await;
    Json(match result {
        Ok(Ok(value)) => value,
        Ok(Err(err)) => json!({"error":err.to_string()}),
        Err(_) => json!({"error":"Checkpoint worker stopped."}),
    })
}

fn capture(root: &Path, mut budget: usize) -> std::io::Result<Files> {
    let dir = Dir::open_ambient_dir(root, ambient_authority())?;
    let output = std::process::Command::new("git")
        .current_dir(root)
        .args([
            "--no-optional-locks",
            "ls-files",
            "-z",
            "--cached",
            "--deduplicate",
            "--",
            ".",
        ])
        .output()?;
    if !output.status.success() {
        return Err(std::io::Error::other("A local Git repository is required."));
    }
    let mut files = Files::new();
    for raw in output.stdout.split(|b| *b == 0).filter(|v| !v.is_empty()) {
        let path = Path::new(std::str::from_utf8(raw).map_err(std::io::Error::other)?);
        if !path.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(std::io::Error::other("Invalid tracked path."));
        }
        let meta = match dir.symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            result => result?,
        };
        if !meta.is_file() {
            continue;
        }
        let mut bytes = Vec::new();
        dir.open(path)?
            .take(budget as u64 + 1)
            .read_to_end(&mut bytes)?;
        budget = budget.checked_sub(bytes.len()).ok_or_else(|| {
            std::io::Error::other("128 MiB checkpoint limit reached. Discard older snapshots or use a smaller workspace.")
        })?;
        files.insert(path.to_owned(), bytes);
    }
    Ok(files)
}

impl Store {
    fn files(&self, cwd: &Path, id: &str) -> std::io::Result<&Files> {
        self.snapshots
            .get(id)
            .filter(|(root, _)| root == cwd)
            .map(|(_, files)| files)
            .ok_or_else(|| std::io::Error::other("Checkpoint unavailable."))
    }

    fn run(&mut self, Request { cwd, operation }: Request) -> std::io::Result<Value> {
        match operation {
            Operation::List => Ok(
                json!({"ids":self.snapshots.iter().rev().filter(|(_, (root,_))| root == &cwd).map(|(id,_)| id).collect::<Vec<_>>()}),
            ),
            Operation::Save => {
                if self.snapshots.len() >= 8 {
                    return Err(std::io::Error::other(
                        "Discard a checkpoint first (8 maximum).",
                    ));
                }
                let used: usize = self
                    .snapshots
                    .values()
                    .flat_map(|(_, files)| files.values())
                    .map(Vec::len)
                    .sum();
                let files = capture(&cwd, LIMIT - used)?;
                let id = super::now_millis().to_string();
                if self.snapshots.contains_key(&id) {
                    return Err(std::io::Error::other("Retry in a moment."));
                }
                self.snapshots.insert(id.clone(), (cwd, files));
                Ok(json!({"id":id}))
            }
            Operation::Discard { id } => {
                self.files(&cwd, &id)?;
                self.snapshots.remove(&id);
                Ok(json!({}))
            }
            Operation::Compare { id } => {
                let files = self.files(&cwd, &id)?;
                let mut current = capture(&cwd, LIMIT)?;
                let mut changes = Vec::new();
                for (path, bytes) in files {
                    match current.remove(path) {
                        None => changes.push(format!("Deleted  {}", path.display())),
                        Some(data) if data != *bytes => {
                            changes.push(format!("Modified  {}", path.display()))
                        }
                        _ => {}
                    }
                }
                changes.extend(
                    current
                        .keys()
                        .map(|path| format!("Added  {}", path.display())),
                );
                Ok(json!({"stat":changes.join("\n")}))
            }
            Operation::Recover { id } => {
                let files = self.files(&cwd, &id)?;
                let base = std::env::temp_dir().canonicalize()?;
                if base.starts_with(cwd.canonicalize()?)
                    || base.ancestors().any(|p| p.join(".git").exists())
                {
                    return Err(std::io::Error::other(
                        "Temporary directory is inside this workspace.",
                    ));
                }
                let mut builder = tempfile::Builder::new();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    builder.permissions(std::fs::Permissions::from_mode(0o700));
                }
                let temp = builder.prefix("codey-recovery-").tempdir_in(base)?;
                for (path, bytes) in files {
                    let dest = temp.path().join(path);
                    if let Some(parent) = dest.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(dest, bytes)?;
                }
                Ok(json!({"path":temp.keep()}))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_keeps_index_and_later_edits_intact() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_owned();
        let file = cwd.join("file");
        std::fs::write(&file, "original").unwrap();
        for args in [vec!["init"], vec!["add", "file"]] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&cwd)
                    .args(args)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }
        let index = std::fs::read(cwd.join(".git/index")).unwrap();
        let mut store = Store::default();
        let mut run = |operation| {
            store
                .run(Request {
                    cwd: cwd.clone(),
                    operation,
                })
                .unwrap()
        };
        std::fs::write(&file, "saved").unwrap();
        let id = run(Operation::Save)["id"].as_str().unwrap().to_owned();
        std::fs::write(&file, "later").unwrap();
        assert_eq!(
            run(Operation::Compare { id: id.clone() })["stat"],
            "Modified  file"
        );
        let result = run(Operation::Recover { id });
        let path = Path::new(result["path"].as_str().unwrap());
        assert_eq!(std::fs::read_to_string(path.join("file")).unwrap(), "saved");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "later");
        assert_eq!(std::fs::read(cwd.join(".git/index")).unwrap(), index);
        std::fs::remove_dir_all(path).unwrap();
    }
}
