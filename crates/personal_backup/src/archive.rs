use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

use anyhow::{Context as _, Result, anyhow, ensure};
use ring::{
    aead::{self, Aad, BoundKey, OpeningKey, SealingKey},
    error::Unspecified,
    hkdf,
    rand::{SecureRandom as _, SystemRandom},
};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use crate::{
    BackupPoint, Inventory, Manifest,
    snapshot::{self, Snapshot, check_name, open_regular},
    unix_time,
};

mod restore;
pub use restore::{stage_restore, stage_reviewed_restore};

const MAGIC: &[u8; 8] = b"ZEDBACK1";
const BLOCK: u64 = 256 * 1024;
const MAX_MANIFEST: usize = 128 * 1024 * 1024;
const TAG: usize = 16;

#[derive(Debug, thiserror::Error)]
#[error("Backup authentication failed. Check the recovery code and archive integrity")]
struct AuthenticationFailed;

#[derive(Clone)]
pub struct RecoveryCode(Zeroizing<[u8; 32]>);

impl RecoveryCode {
    pub fn generate() -> Result<Self> {
        let mut secret = Zeroizing::new([0; 32]);
        random_bytes(secret.as_mut())?;
        Ok(Self(secret))
    }

    pub fn expose(&self) -> String {
        let checksum = Sha256::digest(self.0.as_slice());
        let mut encoded = String::from("ZED1");
        for group in self
            .0
            .chunks_exact(4)
            .chain(checksum.chunks_exact(4).take(1))
        {
            encoded.push('-');
            encoded.push_str(&hex::encode_upper(group));
        }
        encoded
    }

    pub fn parse(text: &str) -> Result<Self> {
        let mut secret = Zeroizing::new([0; 32]);
        let text = text.trim();
        ensure!(text.len() == 85, "Invalid recovery code length");
        let mut groups = text.split('-');
        ensure!(groups.next() == Some("ZED1"), "Unsupported recovery code");
        for group in secret.chunks_exact_mut(4) {
            hex::decode_to_slice(groups.next().context("Incomplete recovery code")?, group)
                .map_err(|_| anyhow!("Invalid recovery code"))?;
        }
        let code = Self(secret);
        ensure!(
            Zeroizing::new(code.expose()).eq_ignore_ascii_case(text),
            "Check the recovery code for typing errors"
        );
        Ok(code)
    }

    fn key(&self, salt: &[u8; 32]) -> Result<aead::UnboundKey> {
        let derived = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(self.0.as_slice());
        let context = [MAGIC.as_slice()];
        Ok(derived
            .expand(&context, &aead::AES_256_GCM)
            .map_err(|_| anyhow!("Could not derive backup key"))?
            .into())
    }
}

fn random_bytes(bytes: &mut [u8]) -> Result<()> {
    SystemRandom::new()
        .fill(bytes)
        .map_err(|_| anyhow!("System randomness unavailable"))
}

// Each archive has an independent HKDF salt. Frame numbers bind the manifest,
// every payload block and the final verification time to their exact positions.
struct Frames(u64);

impl aead::NonceSequence for Frames {
    fn advance(&mut self) -> Result<aead::Nonce, Unspecified> {
        let number = self.0;
        self.0 = number.checked_add(1).ok_or(Unspecified)?;
        let mut nonce = [0; aead::NONCE_LEN];
        nonce[4..].copy_from_slice(&number.to_be_bytes());
        Ok(aead::Nonce::assume_unique_for_key(nonce))
    }
}

fn seal(file: &mut impl Write, key: &mut SealingKey<Frames>, buffer: &mut Vec<u8>) -> Result<()> {
    key.seal_in_place_append_tag(Aad::from(MAGIC), buffer)
        .map_err(|_| anyhow!("Backup encryption failed"))?;
    file.write_all(buffer)?;
    Ok(())
}

fn open<'a>(
    file: &mut File,
    key: &mut OpeningKey<Frames>,
    size: usize,
    buffer: &'a mut Vec<u8>,
) -> Result<&'a [u8]> {
    buffer.resize(size + TAG, 0);
    file.read_exact(buffer).context("Incomplete backup")?;
    key.open_in_place(Aad::from(MAGIC), buffer)
        .map(|data| &*data)
        .map_err(|_| AuthenticationFailed.into())
}

fn write_contents(
    file: &mut impl Write,
    code: &RecoveryCode,
    manifest: &Manifest,
    source: &Snapshot,
) -> Result<SealingKey<Frames>> {
    let mut salt = [0; 32];
    random_bytes(&mut salt)?;
    let mut key = SealingKey::new(code.key(&salt)?, Frames(0));
    file.write_all(MAGIC)?;
    file.write_all(&salt)?;
    let mut metadata = serde_json::to_vec(manifest)?;
    ensure!(
        metadata.len() <= MAX_MANIFEST,
        "Backup inventory is too large"
    );
    file.write_all(&u32::try_from(metadata.len())?.to_be_bytes())?;
    seal(file, &mut key, &mut metadata)?;
    drop(metadata);

    let mut buffer = Vec::new();
    for (name, info) in &manifest.inventory.files {
        let mut input = source.open(name)?;
        let mut remaining = info.bytes;
        let mut digest = Sha256::new();
        while remaining != 0 {
            let size = remaining.min(BLOCK);
            buffer.resize(size as usize, 0);
            input
                .read_exact(&mut buffer)
                .map_err(snapshot::read_error)?;
            digest.update(&buffer);
            seal(file, &mut key, &mut buffer)?;
            remaining -= size;
        }
        ensure!(
            input.read(&mut [0])? == 0 && hex::encode(digest.finalize()) == info.sha256,
            snapshot::Changed
        );
    }
    source.validate()?;
    Ok(key)
}

pub(super) fn publish(
    destination: &Path,
    code: &RecoveryCode,
    manifest: &Manifest,
    source: &Snapshot,
) -> Result<BackupPoint> {
    let path = destination.join(format!("{}.zedbackup", manifest.id));
    let mut temporary =
        NamedTempFile::new_in(destination).context("Cannot create temporary backup")?;
    let file = temporary.as_file_mut();
    let mut key = write_contents(file, code, manifest, source)?;
    file.sync_all().context("Could not flush backup to disk")?;
    let mut check = Reader::start(temporary.path(), code, false)?;
    check.payload(None)?;
    ensure!(
        check.manifest.id == manifest.id && check.manifest.inventory == manifest.inventory,
        "Backup inventory verification failed"
    );
    drop(check);

    let file = temporary.as_file_mut();
    seal(file, &mut key, &mut unix_time()?.to_be_bytes().to_vec())?;
    file.sync_all()
        .context("Could not save backup verification time")?;
    let mut point = point(temporary.path(), code, false)?;
    temporary
        .persist_noclobber(&path)
        .map_err(|error| error.error)
        .context("Could not publish verified backup")?;
    #[cfg(unix)]
    File::open(destination)?.sync_all()?;
    point.path = path;
    Ok(point)
}

struct Reader {
    file: File,
    key: OpeningKey<Frames>,
    manifest: Manifest,
    verified_at: Option<u64>,
}

impl Reader {
    fn start(path: &Path, code: &RecoveryCode, published: bool) -> Result<Self> {
        let mut file = open_regular(path)?;
        let mut magic = [0; 8];
        file.read_exact(&mut magic)?;
        ensure!(&magic == MAGIC, "Unsupported backup format");
        let mut salt = [0; 32];
        file.read_exact(&mut salt)?;
        let mut length = [0; 4];
        file.read_exact(&mut length)?;
        let length = u32::from_be_bytes(length) as usize;
        ensure!(
            length <= MAX_MANIFEST && length as u64 <= file.metadata()?.len(),
            "Invalid inventory size"
        );
        let mut key = OpeningKey::new(code.key(&salt)?, Frames(0));
        let manifest: Manifest =
            serde_json::from_slice(open(&mut file, &mut key, length, &mut Vec::new())?)?;
        let start = file.stream_position()?;
        let mut end = start;
        let mut frame = 1u64;
        for name in manifest
            .inventory
            .directories
            .iter()
            .chain(manifest.inventory.projects.values())
        {
            check_name(name)?;
        }
        for (name, info) in &manifest.inventory.files {
            check_name(name)?;
            let blocks = info.bytes.div_ceil(BLOCK);
            frame = frame
                .checked_add(blocks)
                .context("Too many backup frames")?;
            end = end
                .checked_add(info.bytes)
                .and_then(|size| size.checked_add(blocks * TAG as u64))
                .context("Invalid backup size")?;
        }
        let verified_at = if published {
            file.seek(SeekFrom::Start(end))?;
            let mut verification = OpeningKey::new(code.key(&salt)?, Frames(frame));
            let timestamp = u64::from_be_bytes(
                open(&mut file, &mut verification, 8, &mut Vec::new())?.try_into()?,
            );
            ensure!(
                file.stream_position()? == file.metadata()?.len(),
                "Unexpected trailing backup data"
            );
            file.seek(SeekFrom::Start(start))?;
            Some(timestamp)
        } else {
            ensure!(end == file.metadata()?.len(), "Incomplete temporary backup");
            None
        };
        Ok(Self {
            file,
            key,
            manifest,
            verified_at,
        })
    }

    fn payload(&mut self, directory: Option<&Path>) -> Result<()> {
        let mut buffer = Vec::new();
        if let Some(directory) = directory {
            for name in &self.manifest.inventory.directories {
                create_directory(directory, name)?;
            }
        }
        for (name, info) in &self.manifest.inventory.files {
            let mapped;
            let name = if name == "state/agent_writes.json"
                && let Some(directory) = directory
            {
                let root = directory.join("second_brain");
                snapshot::check_directory(&root)?;
                mapped = format!("state/{}", crate::agent_writes_name(&root)?);
                &mapped
            } else {
                name
            };
            let mut output = directory
                .map(|directory| create_output(directory, name))
                .transpose()?;
            let mut remaining = info.bytes;
            let mut digest = Sha256::new();
            while remaining != 0 {
                let size = remaining.min(BLOCK);
                let data = open(&mut self.file, &mut self.key, size as usize, &mut buffer)?;
                digest.update(data);
                if let Some(output) = &mut output {
                    output.write_all(data)?;
                }
                remaining -= size;
            }
            ensure!(
                hex::encode(digest.finalize()) == info.sha256,
                "Backup file digest mismatch"
            );
            if let Some(output) = output {
                output.sync_all()?;
            }
            if let Some(directory) = directory {
                snapshot::verify_output(&directory.join(name), info)?;
            }
        }
        Ok(())
    }
}

fn create_directory(root: &Path, name: &str) -> Result<()> {
    let mut directory = root.to_path_buf();
    for component in name.split('/') {
        directory.push(component);
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                snapshot::check_directory(&directory)?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn create_output(root: &Path, name: &str) -> Result<File> {
    if let Some((parent, _)) = name.rsplit_once('/') {
        create_directory(root, parent)?;
    }
    File::create_new(root.join(name)).context("Staging file already exists or could not be created")
}

pub(super) fn point(path: &Path, code: &RecoveryCode, check_contents: bool) -> Result<BackupPoint> {
    let mut reader = Reader::start(path, code, true)?;
    if check_contents {
        reader.payload(None)?;
    }
    Ok(BackupPoint {
        path: path.to_path_buf(),
        created_at: reader.manifest.created_at,
        verified_at: reader.verified_at.context("Unverified backup")?,
        bytes: reader.file.metadata()?.len(),
        reason: reader.manifest.reason,
        files: reader.manifest.inventory.files.len(),
    })
}

pub(super) fn verify_replica(
    path: &Path,
    code: &RecoveryCode,
    original: &BackupPoint,
) -> Result<()> {
    let mut reader = Reader::start(path, code, true)?;
    let name = format!("{}.zedbackup", reader.manifest.id);
    ensure!(
        original
            .path
            .file_name()
            .is_some_and(|file| file == name.as_str())
            && reader.file.metadata()?.len() == original.bytes
            && reader.verified_at == Some(original.verified_at),
        "The second copy does not match the selected recovery point"
    );
    reader.payload(None)
}

pub(super) fn owns(path: &Path, code: &RecoveryCode) -> Result<bool> {
    let reader = Reader::start(path, code, true)?;
    let filename = format!("{}.zedbackup", reader.manifest.id);
    Ok(path
        .file_name()
        .is_some_and(|name| name == filename.as_str()))
}

pub(super) fn unchanged(path: &Path, code: &RecoveryCode, current: &Inventory) -> Result<bool> {
    let mut reader = Reader::start(path, code, true)?;
    if reader.manifest.inventory != *current {
        return Ok(false);
    }
    match reader.payload(None) {
        Ok(()) => Ok(true),
        // A damaged payload must not suppress a fresh backup of unchanged files.
        Err(error) if error.is::<AuthenticationFailed>() => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn verify(path: &Path, code: &RecoveryCode) -> Result<Inventory> {
    let mut reader = Reader::start(path, code, true)?;
    reader.payload(None)?;
    Ok(reader.manifest.inventory)
}

#[test]
fn disk_full_does_not_replace_a_verified_archive() -> Result<()> {
    struct Quota<'a> {
        file: &'a mut File,
        remaining: usize,
    }

    impl Write for Quota<'_> {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            if self.remaining == 0 {
                return Err(std::io::ErrorKind::StorageFull.into());
            }
            let size = self.remaining.min(data.len());
            let written = self.file.write(&data[..size])?;
            self.remaining -= written;
            Ok(written)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.file.flush()
        }
    }

    let (area, plan, code) = crate::tests::fixture()?;
    let old = plan.create(&code, crate::BackupReason::Manual)?;
    fs::write(area.path().join("project/new.bin"), vec![22; 100_000])?;
    snapshot::capture(&plan, |source| {
        let manifest = Manifest {
            id: uuid::Uuid::new_v4(),
            created_at: unix_time()?,
            reason: crate::BackupReason::Hourly,
            inventory: source.inventory.clone(),
        };
        let mut temporary = NamedTempFile::new_in(&plan.destination)?;
        let mut limited = Quota {
            file: temporary.as_file_mut(),
            remaining: 4096,
        };
        let result = write_contents(&mut limited, &code, &manifest, source);
        let error = result.err().context("Expected storage failure")?;
        assert_eq!(
            error
                .downcast_ref::<std::io::Error>()
                .map(|error| error.kind()),
            Some(std::io::ErrorKind::StorageFull)
        );
        assert!(verify(temporary.path(), &code).is_err());
        assert_eq!(plan.checked_index(&code)?.points, vec![old.clone()]);
        Ok(())
    })?;
    verify(&old.path, &code)?;
    plan.create(&code, crate::BackupReason::BeforeRestore)?;
    assert_eq!(plan.checked_index(&code)?.points.len(), 2);
    Ok(())
}
