// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! Files added to an import on the Import page, kept until it finishes
//! (spec §3.9). They are stored under `storage.import_path/<batch>/<sha256>`,
//! never under the name the browser sent, so a name can't reach outside the
//! folder.

use std::path::PathBuf;

use pdms_storage::BlobHash;
use pdms_storage::spool::SpooledFile;
use uuid::Uuid;

use crate::Core;
use crate::error::{CoreError, CoreResult};

/// The folder holding a batch's files.
pub fn batch_dir(core: &Core, batch: Uuid) -> PathBuf {
    core.config().storage.import_path.join(batch.to_string())
}

/// Where a staged file with this hash lives.
pub fn file_path(core: &Core, batch: Uuid, sha256: &[u8]) -> PathBuf {
    batch_dir(core, batch).join(hex::encode(sha256))
}

/// Move a spooled upload into the batch's folder. Two names with the same
/// contents share one file.
pub async fn stage(core: &Core, batch: Uuid, file: &SpooledFile) -> CoreResult<PathBuf> {
    let io = |e: std::io::Error| CoreError::internal(format!("staging an import file: {e}"));
    let dir = batch_dir(core, batch);
    tokio::fs::create_dir_all(&dir).await.map_err(io)?;
    let dest = dir.join(file.sha256.hex());
    if tokio::fs::try_exists(&dest).await.map_err(io)? {
        return Ok(dest);
    }
    // A rename keeps it quick; the spool and the import folder can be on
    // different file systems, so fall back to a copy.
    if tokio::fs::rename(&file.path, &dest).await.is_err() {
        let tmp = dir.join(format!(".{}.part", file.sha256.hex()));
        tokio::fs::copy(&file.path, &tmp).await.map_err(io)?;
        tokio::fs::rename(&tmp, &dest).await.map_err(io)?;
    }
    Ok(dest)
}

/// Delete one staged file (when no name in the batch uses it any more).
pub async fn remove(core: &Core, batch: Uuid, sha256: &BlobHash) -> CoreResult<()> {
    match tokio::fs::remove_file(file_path(core, batch, &sha256.0)).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(CoreError::internal(format!("removing an import file: {e}"))),
    }
}

/// Delete all of a batch's files.
pub async fn purge(core: &Core, batch: Uuid) -> CoreResult<()> {
    match tokio::fs::remove_dir_all(batch_dir(core, batch)).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(CoreError::internal(format!("removing import files: {e}"))),
    }
}
