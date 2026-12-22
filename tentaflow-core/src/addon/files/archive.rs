// ============ File: archive.rs - Panel-bound ZIP transfers over the addon file store ============

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use parking_lot::Mutex;
use tentaflow_sdk_spec::{FileArchiveAction, FileArchiveArgs, FileArchiveOutput, FileAvailability};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::{access, fetch, file_id, on_phone, store, FileError, FileStoreDecl};
use crate::collab::{hooks, RoomKey};

const MAX_TRANSFERS: usize = 16;
const MAX_PER_CONNECTION: usize = 3;
const MAX_ENTRIES: usize = 10_000;
const MAX_PATH_BYTES: usize = 1024;
const MAX_PATHS_BYTES: usize = 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_INLINE_BYTES: u64 = 20_000_000;
const CHUNK: usize = 512 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Owner {
    pub org: String,
    pub addon: String,
    pub user: String,
    pub connection: u64,
    pub panel: String,
    pub epoch: u64,
    pub store: String,
}

struct Transfer {
    owner: Owner,
    expires: Instant,
    scopes: HashSet<String>,
    files: HashMap<String, String>,
    work: Arc<Mutex<Work>>,
}

enum Work {
    Import(Input),
    Copy {
        source: String,
        target: String,
        staged: Vec<StagedFile>,
    },
    Export(Output),
    Download {
        file: File,
        size: u64,
        checked: Option<AccessStamp>,
    },
    Closed,
}

/// No contributor needs to keep a document open for a transfer to be
/// revoked. Subscribe before checking the source, then check the stamp
/// again before releasing bytes or committing a copied file.
pub(crate) struct AccessStamp {
    authorization_epoch: u64,
    changes: tokio::sync::watch::Receiver<()>,
    projects: tokio::sync::watch::Receiver<()>,
    checked_at: Instant,
}

impl AccessStamp {
    fn new(owner: &Owner, epoch: u64) -> Result<Self, FileError> {
        let pool = crate::addon::storage_sql::get_addon_pool(&owner.org, &owner.addon)
            .ok_or(FileError::NotFound)?;
        Ok(Self {
            authorization_epoch: epoch,
            changes: pool.file_access_changes.subscribe(),
            projects: crate::project_studio::repository::project_access_changes(),
            checked_at: Instant::now(),
        })
    }

    pub(crate) fn epoch(&self) -> Option<u64> {
        (matches!(self.changes.has_changed(), Ok(false))
            && matches!(self.projects.has_changed(), Ok(false)))
        .then_some(self.authorization_epoch)
    }
}

fn live_source(
    owner: &Owner,
    decl: &FileStoreDecl,
    scope: &str,
    id: &str,
) -> Result<store::FileRow, FileError> {
    store::load_row(&owner.org, &owner.addon, decl, id)?
        .filter(|row| {
            !row.deleted
                && row.scope_id == scope
                && super::valid_sha(&row.sha256)
                && file_id(&owner.store, scope, &row.sha256) == id
        })
        .ok_or(FileError::NotFound)
}

fn transfers() -> &'static Mutex<HashMap<String, Transfer>> {
    static TRANSFERS: OnceLock<Mutex<HashMap<String, Transfer>>> = OnceLock::new();
    TRANSFERS.get_or_init(Default::default)
}

pub(super) fn expire() {
    crate::collab::authority::archive::expire();
    let now = Instant::now();
    transfers().lock().retain(|_, t| t.expires > now);
}

pub(super) fn release_connection(connection: u64) {
    crate::collab::authority::archive::release_connection(connection);
    transfers()
        .lock()
        .retain(|_, t| t.owner.connection != connection);
}

/// Every asset stays linked to its live grant scope even inside a ZIP.
pub(super) fn revoke(
    org: &str,
    addon: &str,
    store: &str,
    user: Option<&str>,
    scope: Option<&str>,
    file: Option<&str>,
) {
    transfers().lock().retain(|_, t| {
        !(t.owner.org == org
            && t.owner.addon == addon
            && t.owner.store == store
            && user.is_none_or(|u| t.owner.user == u)
            && scope.is_none_or(|s| t.scopes.contains(s))
            && file.is_none_or(|f| t.files.contains_key(f)))
    });
}

fn start(owner: &Owner, work: Work) -> Result<String, FileError> {
    let mut map = transfers().lock();
    let now = Instant::now();
    map.retain(|_, t| t.expires > now);
    if map.len() >= MAX_TRANSFERS
        || map
            .values()
            .filter(|t| t.owner.connection == owner.connection)
            .count()
            >= MAX_PER_CONNECTION
    {
        return Err(FileError::RateLimited);
    }
    let handle = format!("az-{}", uuid::Uuid::new_v4().simple());
    map.insert(
        handle.clone(),
        Transfer {
            owner: owner.clone(),
            expires: now + access::GRANT_TTL,
            scopes: HashSet::new(),
            files: HashMap::new(),
            work: Arc::new(Mutex::new(work)),
        },
    );
    Ok(handle)
}

fn with_transfer<T>(
    owner: &Owner,
    handle: &str,
    f: impl FnOnce(&mut Transfer) -> T,
) -> Result<T, FileError> {
    let mut map = transfers().lock();
    let transfer = map
        .get_mut(handle)
        .filter(|t| &t.owner == owner && t.expires > Instant::now())
        .ok_or(FileError::NotFound)?;
    Ok(f(transfer))
}

fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH_BYTES
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|c| !matches!(c, "" | "." | ".."))
        && path.split('/').count() <= 64
}

enum Source {
    Zip(ZipArchive<BufReader<File>>),
    Single(File),
}

struct Input {
    source: Source,
    paths: Vec<String>,
    by_path: HashMap<String, usize>,
    by_name: HashMap<String, Option<usize>>,
    root: Option<String>,
    staged_bytes: u64,
    staged_count: usize,
    staged: HashMap<String, Vec<StagedFile>>,
}

// ZIP64 is unnecessary at the transfer limits. Bound the central directory
// before zip allocates its entry table from the archive's declared count.
fn directory_entries(file: &mut File) -> Result<usize, FileError> {
    let length = file.metadata().map_err(|_| FileError::Io)?.len();
    let offset = length.saturating_sub(65_535 + 22);
    let tail = store::read_file_range(file, offset, 65_535 + 22)?;
    let end = tail
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .ok_or(FileError::Invalid)?;
    let record = tail.get(end..end + 22).ok_or(FileError::Invalid)?;
    let entries = u16::from_le_bytes([record[10], record[11]]) as usize;
    let size = u32::from_le_bytes(record[12..16].try_into().unwrap()) as u64;
    let start = u32::from_le_bytes(record[16..20].try_into().unwrap()) as u64;
    let comment = u16::from_le_bytes([record[20], record[21]]) as usize;
    if entries > MAX_ENTRIES || size > 16 * 1024 * 1024 {
        return Err(FileError::TooLarge);
    }
    if end + 22 + comment != tail.len() || start + size != offset + end as u64 {
        return Err(FileError::Invalid);
    }
    Ok(entries)
}

impl Input {
    fn open(mut file: File, path: String, limit: u64) -> Result<Self, FileError> {
        let size = file.metadata().map_err(|_| FileError::Io)?.len();
        if size > limit {
            return Err(FileError::TooLarge);
        }
        let (source, paths) = if path.is_empty() {
            let count = directory_entries(&mut file)?;
            let mut zip = ZipArchive::new(BufReader::new(file)).map_err(|_| FileError::Invalid)?;
            if zip.len() != count {
                return Err(FileError::Invalid);
            }
            let mut paths = Vec::new();
            let mut used = HashSet::new();
            let mut total = 0u64;
            let mut names = 0usize;
            let mut ranges = Vec::with_capacity(count);
            for i in 0..count {
                let entry = zip.by_index_raw(i).map_err(|_| FileError::Invalid)?;
                let name = entry
                    .name()
                    .strip_suffix('/')
                    .unwrap_or_else(|| entry.name());
                if !safe_path(name)
                    || entry.is_symlink()
                    || entry.encrypted()
                    || entry.enclosed_name().is_none()
                    || !matches!(
                        entry.compression(),
                        CompressionMethod::Stored | CompressionMethod::Deflated
                    )
                    || !used.insert(name.to_lowercase())
                {
                    return Err(FileError::Invalid);
                }
                if entry.is_dir() {
                    continue;
                }
                total = total.checked_add(entry.size()).ok_or(FileError::TooLarge)?;
                names += name.len();
                if total > limit || names > MAX_PATHS_BYTES {
                    return Err(FileError::TooLarge);
                }
                let start = entry.data_start().ok_or(FileError::Invalid)?;
                let end = start
                    .checked_add(entry.compressed_size())
                    .ok_or(FileError::Invalid)?;
                if end > size {
                    return Err(FileError::Invalid);
                }
                if start != end {
                    ranges.push((start, end));
                }
                paths.push(name.to_owned());
            }
            ranges.sort_unstable();
            if ranges.windows(2).any(|p| p[0].1 > p[1].0) {
                return Err(FileError::Invalid);
            }
            (Source::Zip(zip), paths)
        } else {
            if !safe_path(&path) {
                return Err(FileError::Invalid);
            }
            (Source::Single(file), vec![path])
        };
        // Index once. A large import does not send its entire directory to
        // WASM on every entry, nor scan it again for every relative link.
        let mut by_path = HashMap::new();
        let mut by_name = HashMap::new();
        for (i, path) in paths.iter().enumerate() {
            let key = path.to_lowercase();
            let name = key.rsplit('/').next().unwrap_or_default().to_owned();
            by_name
                .entry(name)
                .and_modify(|v| *v = None)
                .or_insert(Some(i));
            by_path.insert(key, i);
        }
        // Finder adds a sibling __MACOSX tree to a single exported folder.
        // Keep those files addressable by exact path without letting them
        // change resolution relative to the real archive root.
        let mut contents = paths
            .iter()
            .filter(|path| !path.starts_with("__MACOSX/") && path.as_str() != ".DS_Store");
        let root = contents
            .next()
            .and_then(|path| path.split_once('/'))
            .map(|(r, _)| format!("{r}/"))
            .filter(|root| contents.all(|p| p.starts_with(root)))
            .map(|root| root.to_lowercase());
        Ok(Self {
            source,
            paths,
            by_path,
            by_name,
            root,
            staged_bytes: 0,
            staged_count: 0,
            staged: HashMap::new(),
        })
    }

    fn resolve(&self, index: usize, path: &str) -> Option<usize> {
        if path.is_empty() || path.len() > MAX_PATH_BYTES || path.starts_with('/') {
            return None;
        }
        let path = path.to_lowercase();
        let mut relative = self.paths.get(index)?.split('/').collect::<Vec<_>>();
        relative.pop();
        for part in path.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    relative.pop()?;
                }
                _ => relative.push(part),
            }
        }
        self.by_path
            .get(&relative.join("/").to_lowercase())
            .copied()
            .or_else(|| self.by_path.get(&path).copied())
            .or_else(|| {
                self.root
                    .as_ref()
                    .and_then(|r| self.by_path.get(&format!("{r}{path}")).copied())
            })
            .or_else(|| self.by_name.get(&path).copied().flatten())
    }

    fn read_entry<T>(
        &mut self,
        index: usize,
        f: impl FnOnce(&mut dyn Read, u64) -> Result<T, FileError>,
    ) -> Result<T, FileError> {
        let name = self.paths.get(index).ok_or(FileError::Invalid)?;
        match &mut self.source {
            Source::Zip(zip) => {
                let mut entry = zip.by_name(name).map_err(|_| FileError::Invalid)?;
                let size = entry.size();
                f(&mut entry, size)
            }
            Source::Single(file) => {
                file.rewind().map_err(|_| FileError::Io)?;
                let size = file.metadata().map_err(|_| FileError::Io)?.len();
                f(file, size)
            }
        }
    }

    fn read(&mut self, index: usize) -> Result<Vec<u8>, FileError> {
        self.read_entry(index, |reader, size| {
            if size > MAX_INLINE_BYTES {
                return Err(FileError::TooLarge);
            }
            let mut bytes = Vec::with_capacity(size as usize);
            reader
                .take(size + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| FileError::Invalid)?;
            if bytes.len() as u64 != size {
                return Err(FileError::Invalid);
            }
            Ok(bytes)
        })
    }

    fn stage(
        &mut self,
        owner: &Owner,
        decl: &FileStoreDecl,
        args: &FileArchiveArgs,
    ) -> Result<StagedFile, FileError> {
        let remaining = MAX_ARCHIVE_BYTES.saturating_sub(self.staged_bytes);
        if self.staged_count >= MAX_ENTRIES || args.scope_id.is_empty() || args.scope_id.len() > 256
        {
            return Err(FileError::Invalid);
        }
        let stager = store::Stager::Browser {
            user_id: owner.user.clone(),
            connection_id: owner.connection,
        };
        let id = uuid::Uuid::new_v4().simple().to_string();
        let outcome = self.read_entry(args.index as usize, |reader, size| {
            if size > remaining || size > decl.max_bytes(on_phone()) {
                return Err(FileError::TooLarge);
            }
            let count = size.div_ceil(CHUNK as u64).max(1) as u32;
            let mut buf = vec![0u8; CHUNK.min(size as usize)];
            for seq in 0..count {
                let len = (size as usize - seq as usize * CHUNK).min(CHUNK);
                reader
                    .read_exact(&mut buf[..len])
                    .map_err(|_| FileError::Invalid)?;
                // Check the CRC and the actual byte limit before publishing a
                // staged reference, even if the directory lied about size.
                if seq + 1 == count && reader.read(&mut [0]).map_err(|_| FileError::Invalid)? != 0 {
                    return Err(FileError::Invalid);
                }
                let outcome = store::stage_chunk(
                    &owner.org,
                    &owner.addon,
                    decl,
                    &stager,
                    &id,
                    seq,
                    count,
                    &args.mime,
                    &buf[..len],
                    on_phone(),
                )?;
                if let store::StageOutcome::Staged {
                    staged_ref, sha256, ..
                } = outcome
                {
                    return Ok((staged_ref, sha256, size));
                }
            }
            Err(FileError::Io)
        });
        let (handle, sha, size) = outcome.inspect_err(|_| {
            store::abort_upload(&owner.org, &owner.addon, &stager, &id);
        })?;
        self.staged_bytes += size;
        self.staged_count += 1;
        Ok(StagedFile {
            reference: handle,
            source_id: None,
            file_id: file_id(&owner.store, &args.scope_id, &sha),
            name: self.paths[args.index as usize]
                .rsplit('/')
                .next()
                .ok_or(FileError::Invalid)?
                .into(),
        })
    }
}

struct StagedFile {
    reference: String,
    file_id: String,
    source_id: Option<String>,
    name: String,
}

fn local_assets<'a>(
    owner: &Owner,
    decl: &FileStoreDecl,
    args: &'a FileArchiveArgs,
    source: &str,
    may_read: impl FnOnce(&str) -> bool,
) -> Result<Option<Vec<(&'a str, store::FileRow)>>, FileError> {
    // Subscribe first so a revocation racing the ACL check also cancels
    // a partly written archive and the final download.
    with_transfer(owner, &args.handle, |t| {
        t.scopes.insert(source.into());
        t.scopes.insert(args.scope_id.clone());
        t.files.extend(
            args.assets
                .iter()
                .map(|a| (a.file_id.clone(), source.to_owned())),
        );
    })?;
    if !may_read(source) {
        return Err(FileError::NotFound);
    }
    let dir = store::files_dir(&owner.org, &owner.addon)?;
    let mut local = Vec::with_capacity(args.assets.len());
    let mut pending = false;
    for asset in &args.assets {
        let row = live_source(owner, decl, source, &asset.file_id)?;
        let file = fetch::FileRef {
            org_id: &owner.org,
            addon_id: &owner.addon,
            decl,
            dir: &dir,
            row: &row,
        };
        match fetch::observe(&file, Some(&owner.user)).availability {
            FileAvailability::Local => local.push((asset.path.as_str(), row)),
            FileAvailability::Fetching => pending = true,
            _ => return Err(FileError::NotFound),
        }
    }
    if pending {
        return Ok(None);
    }
    Ok(Some(local))
}

fn prepare_copy(
    owner: &Owner,
    decl: &FileStoreDecl,
    mut args: FileArchiveArgs,
    may_read: impl FnOnce(&str) -> bool,
) -> Result<FileArchiveOutput, FileError> {
    if args.scope_id.is_empty()
        || args.scope_id.len() > 256
        || args.source_scope_id.is_empty()
        || args.source_scope_id.len() > 256
        || args.scope_id == args.source_scope_id
        || args.assets.is_empty()
        || args.assets.len() > store::COMMITS_PER_MINUTE
        || args
            .assets
            .iter()
            .any(|a| !safe_path(&a.path) || a.path.contains('/') || a.file_id.len() > 256)
    {
        return Err(FileError::Invalid);
    }
    if args.assets.len() > store::commit_budget(&owner.org, &owner.addon, &owner.user, false) {
        return Err(FileError::RateLimited);
    }
    args.handle = start(owner, Work::Closed)?;
    let prepare = || {
        let Some(files) = local_assets(owner, decl, &args, &args.source_scope_id, may_read)? else {
            return Ok(FileArchiveOutput {
                pending: true,
                ..Default::default()
            });
        };
        let dir = store::files_dir(&owner.org, &owner.addon)?;
        let mut staged = Vec::with_capacity(files.len());
        let mut remaining = MAX_ARCHIVE_BYTES;
        for (name, row) in files {
            with_transfer(owner, &args.handle, |_| ())?;
            let file =
                File::open(store::blob_path(&dir, &row.sha256)).map_err(|_| FileError::Io)?;
            let mut input = Input::open(file, name.into(), remaining)?;
            remaining = remaining.checked_sub(row.size).ok_or(FileError::TooLarge)?;
            let mut item = input.stage(
                owner,
                decl,
                &FileArchiveArgs {
                    scope_id: args.scope_id.clone(),
                    mime: row.mime,
                    ..Default::default()
                },
            )?;
            if item.file_id != file_id(&owner.store, &args.scope_id, &row.sha256) {
                return Err(FileError::Invalid);
            }
            item.source_id = Some(row.id);
            staged.push(item);
        }
        let target_ids = staged.iter().map(|f| f.file_id.clone()).collect();
        let work = with_transfer(owner, &args.handle, |t| t.work.clone())?;
        *work.lock() = Work::Copy {
            source: args.source_scope_id.clone(),
            target: args.scope_id.clone(),
            staged,
        };
        Ok(FileArchiveOutput {
            handle: args.handle.clone(),
            target_ids,
            ..Default::default()
        })
    };
    let answer = prepare();
    if !matches!(&answer,Ok(out) if !out.pending) {
        transfers().lock().remove(&args.handle);
    }
    answer
}

fn commit_files(
    owner: &Owner,
    decl: &FileStoreDecl,
    args: &FileArchiveArgs,
    source: Option<&str>,
    files: Vec<StagedFile>,
    may_access: impl Fn(&str, bool) -> bool,
) -> Result<(), FileError> {
    use tentaflow_sdk_spec::{CollabAccess, CollabAccessInput, CollabAccessQuery};
    let collab = hooks::decl_of(&owner.org, &owner.addon)
        .filter(|c| c.file_store.as_deref() == Some(owner.store.as_str()))
        .ok_or(FileError::NotDeclared)?;
    let exports = hooks::exports().ok_or(FileError::NotFound)?;
    let key = RoomKey {
        org_id: owner.org.clone(),
        addon_id: owner.addon.clone(),
        doc_id: args.scope_id.clone(),
    };
    let query = CollabAccessInput {
        store: collab.name.clone(),
        queries: vec![CollabAccessQuery {
            doc_id: key.doc_id.clone(),
            user_id: owner.user.clone(),
        }],
    };
    // A grant can be revoked while the application creates the parent,
    // or between two files. No guest gets a bearer token for staged bytes.
    for file in &files {
        let epoch = exports
            .storage_epoch(&owner.org)
            .ok_or(FileError::NotFound)?;
        let stamp = AccessStamp::new(owner, epoch)?;
        if !exports
            .permitted(
                &owner.addon,
                &owner.org,
                &owner.user,
                &["file.read", "file.write"],
            )
            .unwrap_or(false)
        {
            return Err(FileError::NotFound);
        }
        if let Some(scope) = source {
            let id = file.source_id.as_deref().ok_or(FileError::NotFound)?;
            live_source(owner, decl, scope, id)?;
        }
        let hold = || -> Option<store::WriterLease<'_>> {
            let map = transfers().lock();
            let t = map.get(&args.handle)?;
            if &t.owner != owner
                || t.expires <= Instant::now()
                || !t.scopes.contains(&key.doc_id)
                || source.is_some_and(|s| !t.scopes.contains(s))
            {
                return None;
            }
            Some(Box::new(map))
        };
        let guard = store::CommitGuard {
            authorization: Some(crate::collab::store::WriteGuard::Archive(&stamp)),
            key: &key,
            decl: &collab,
            hold: &hold,
            create_row: None,
            parent_written: std::cell::Cell::new(false),
        };
        if !may_access(&key.doc_id, true)
            || source.is_some_and(|s| !may_access(s, false))
            || !exports
                .access(&owner.addon, &owner.org, &query)
                .is_ok_and(|output| {
                    output.answers.iter().any(|a| {
                        a.doc_id == key.doc_id
                            && a.user_id == owner.user
                            && a.access == Some(CollabAccess::Write)
                    })
                })
        {
            return Err(FileError::NotFound);
        }
        let committed = store::commit(&store::CommitRequest {
            org_id: &owner.org,
            addon_id: &owner.addon,
            decl,
            staged_ref: &file.reference,
            scope_id: &key.doc_id,
            name: &file.name,
            mode: None,
            user_id: Some(&owner.user),
            quota_bytes: exports.file_quota(&owner.addon),
            phone: on_phone(),
            guard: Some(&guard),
        })?;
        if committed.file_id != file.file_id {
            return Err(FileError::Invalid);
        }
    }
    Ok(())
}

struct Output {
    zip: ZipWriter<File>,
    names: HashSet<String>,
    names_size: usize,
    bytes: u64,
}

impl Output {
    fn new() -> Result<Self, FileError> {
        Ok(Self {
            zip: ZipWriter::new(tempfile::tempfile().map_err(|_| FileError::Io)?),
            names: HashSet::new(),
            names_size: 0,
            bytes: 0,
        })
    }

    fn entry(&mut self, path: &str, size: u64, mut source: impl Read) -> Result<(), FileError> {
        if !safe_path(path) || !self.names.insert(path.to_lowercase()) {
            return Err(FileError::Invalid);
        }
        self.names_size += path.len();
        self.bytes = self.bytes.checked_add(size).ok_or(FileError::TooLarge)?;
        if self.names.len() > MAX_ENTRIES
            || self.names_size > MAX_PATHS_BYTES
            || self.bytes > MAX_ARCHIVE_BYTES
        {
            return Err(FileError::TooLarge);
        }
        self.zip
            .start_file(
                path,
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .map_err(|_| FileError::Io)?;
        let written = std::io::copy(&mut source.by_ref().take(size + 1), &mut self.zip)
            .map_err(|_| FileError::Io)?;
        if written != size {
            return Err(FileError::Io);
        }
        Ok(())
    }

    fn append(
        &mut self,
        owner: &Owner,
        decl: &FileStoreDecl,
        args: &FileArchiveArgs,
        may_read: impl FnOnce(&str) -> bool,
    ) -> Result<bool, FileError> {
        if args.content.len() as u64 > MAX_INLINE_BYTES
            || self.names.len() + 1 + args.assets.len() > MAX_ENTRIES
        {
            return Err(FileError::TooLarge);
        }
        if !safe_path(&args.path)
            || args.scope_id.is_empty()
            || args.scope_id.len() > 256
            || args
                .assets
                .iter()
                .any(|a| !safe_path(&a.path) || a.file_id.len() > 256)
        {
            return Err(FileError::Invalid);
        }
        let Some(local) = local_assets(owner, decl, args, &args.scope_id, may_read)? else {
            return Ok(true);
        };
        let dir = store::files_dir(&owner.org, &owner.addon)?;
        // Two documents may share a title. Keep both of them
        // without changing their directory or any asset's relative path.
        let mut path = args.path.clone();
        let (stem, extension) = args
            .path
            .rfind('.')
            .filter(|&i| !args.path[i..].contains('/'))
            .map_or((args.path.as_str(), ""), |i| args.path.split_at(i));
        let mut suffix = 2;
        while self.names.contains(&path.to_lowercase()) {
            path = format!("{stem} ({suffix}){extension}");
            suffix += 1;
        }
        self.entry(&path, args.content.len() as u64, args.content.as_slice())?;
        for (path, row) in local {
            let file =
                File::open(store::blob_path(&dir, &row.sha256)).map_err(|_| FileError::Io)?;
            self.entry(path, row.size, file)?;
            store::touch(&dir, &row.sha256);
        }
        Ok(false)
    }

    fn finish(self) -> Result<Work, FileError> {
        let file = self.zip.finish().map_err(|_| FileError::Io)?;
        let size = file.metadata().map_err(|_| FileError::Io)?.len();
        if size > MAX_ARCHIVE_BYTES {
            return Err(FileError::TooLarge);
        }
        Ok(Work::Download {
            file,
            size,
            checked: None,
        })
    }
}

pub(crate) fn needs_write(action: FileArchiveAction) -> bool {
    use FileArchiveAction::*;
    matches!(action, Open | Stage | Copy | Commit)
}

pub(crate) fn execute(
    owner: &Owner,
    decl: &FileStoreDecl,
    action: FileArchiveAction,
    args: FileArchiveArgs,
    may_access: impl Fn(&str, bool) -> bool,
) -> Result<FileArchiveOutput, FileError> {
    use FileArchiveAction::*;
    let may_read = |scope: &str| may_access(scope, false);
    let mut reply = FileArchiveOutput::default();
    match action {
        Open => {
            let file = store::take_upload(
                &owner.org,
                &owner.addon,
                &owner.store,
                &args.handle,
                &owner.user,
                owner.connection,
            )?;
            let input = Input::open(
                file,
                args.path,
                decl.max_bytes(on_phone()).min(MAX_ARCHIVE_BYTES),
            )?;
            reply.paths = input.paths.clone();
            reply.handle = start(owner, Work::Import(input))?;
        }
        Copy => return prepare_copy(owner, decl, args, may_read),
        Create => reply.handle = start(owner, Work::Export(Output::new()?))?,
        Close => {
            with_transfer(owner, &args.handle, |_| ())?;
            transfers().lock().remove(&args.handle);
        }
        _ => {
            let work = with_transfer(owner, &args.handle, |t| t.work.clone())?;
            let mut work = work.lock();
            match (action, &mut *work) {
                (Read, Work::Import(input)) => {
                    reply.content = input.read(args.index as usize)?;
                    reply.paths.push(input.paths[args.index as usize].clone());
                    reply.available_commits =
                        store::commit_budget(&owner.org, &owner.addon, &owner.user, false) as u32;
                    reply.max_commits = store::COMMITS_PER_MINUTE as u32;
                }
                (Resolve, Work::Import(input)) => {
                    if let Some(i) = input.resolve(args.index as usize, &args.path) {
                        reply.paths.push(input.paths[i].clone());
                        reply.index = Some(i as u32);
                    }
                }
                (Stage, Work::Import(input)) => {
                    let staged = input.stage(owner, decl, &args)?;
                    with_transfer(owner, &args.handle, |t| {
                        t.scopes.insert(args.scope_id.clone())
                    })?;
                    reply.file_id = staged.file_id.clone();
                    input
                        .staged
                        .entry(args.scope_id.clone())
                        .or_default()
                        .push(staged);
                }
                (Commit, Work::Import(input)) => {
                    let staged = input
                        .staged
                        .remove(&args.scope_id)
                        .ok_or(FileError::NotFound)?;
                    commit_files(owner, decl, &args, None, staged, may_access)?;
                    with_transfer(owner, &args.handle, |t| t.scopes.remove(&args.scope_id))?;
                }
                (
                    Commit,
                    Work::Copy {
                        source,
                        target,
                        staged,
                    },
                ) => {
                    if *target != args.scope_id || staged.is_empty() {
                        return Err(FileError::NotFound);
                    }
                    commit_files(
                        owner,
                        decl,
                        &args,
                        Some(source),
                        std::mem::take(staged),
                        may_access,
                    )?;
                }
                (Append | Finish, Work::Export(_)) => {
                    // After an I/O or authorization failure the partially
                    // written ZIP can never turn into a download grant.
                    let Work::Export(mut output) = std::mem::replace(&mut *work, Work::Closed)
                    else {
                        return Err(FileError::Invalid);
                    };
                    if action == Append {
                        reply.pending = output.append(owner, decl, &args, may_read)?;
                        *work = Work::Export(output);
                    } else {
                        *work = output.finish()?;
                        reply.handle = args.handle.clone();
                    }
                }
                _ => return Err(FileError::Invalid),
            }
            with_transfer(owner, &args.handle, |t| {
                t.expires = Instant::now() + access::GRANT_TTL
            })?;
        }
    }
    Ok(reply)
}

pub(crate) fn download(
    request: &tentaflow_protocol::AddonFileReadRequest,
    org: &str,
    user: &str,
    connection: u64,
    epoch: impl Fn() -> Option<u64>,
    may_read: impl Fn(&Owner, &[&str]) -> bool,
) -> Result<(u64, Vec<u8>), FileError> {
    let grant = &request.grant;
    let (offset, len) = (request.offset, request.len);
    let (owner, work) = {
        let map = transfers().lock();
        let t = map
            .get(grant)
            .filter(|t| {
                t.owner.org == org
                    && t.owner.user == user
                    && t.owner.connection == connection
                    && t.expires > Instant::now()
            })
            .ok_or(FileError::NotFound)?;
        (t.owner.clone(), t.work.clone())
    };
    let mut work = work.lock();
    let Work::Download {
        file,
        size,
        checked,
    } = &mut *work
    else {
        return Err(FileError::NotFound);
    };
    if offset >= *size {
        return Err(FileError::Invalid);
    }
    let bytes = store::read_file_range(file, offset, len)?;
    // A project membership can expire without a write. Reuse an answer for
    // adjacent chunks only while every source of invalidation is quiet.
    let mut authorized = false;
    for _ in 0..2 {
        let current = epoch().ok_or(FileError::NotFound)?;
        if checked.as_ref().is_some_and(|s| {
            s.epoch() == Some(current) && s.checked_at.elapsed() < std::time::Duration::from_secs(5)
        }) {
            authorized = true;
            break;
        }
        let stamp = AccessStamp::new(&owner, current)?;
        let (scopes, files) =
            with_transfer(&owner, grant, |t| (t.scopes.clone(), t.files.clone()))?;
        let scopes = scopes.iter().map(String::as_str).collect::<Vec<_>>();
        let decl = crate::addon::storage_sql::get_addon_pool(org, &owner.addon)
            .and_then(|pool| pool.file_store(&owner.store))
            .ok_or(FileError::NotFound)?;
        if !may_read(&owner, &scopes)
            || files
                .iter()
                .any(|(id, scope)| live_source(&owner, &decl, scope, id).is_err())
        {
            break;
        }
        if stamp.epoch() == Some(current) && epoch() == Some(current) {
            *checked = Some(stamp);
            authorized = true;
            break;
        }
    }
    if !authorized {
        transfers().lock().remove(grant);
        return Err(FileError::NotFound);
    }
    with_transfer(&owner, grant, |_| ())?;
    if offset + bytes.len() as u64 == *size {
        transfers().lock().remove(grant);
    }
    Ok((*size, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addon::files::testing::{self, ORG};
    use std::io::{Cursor, Write};
    use tentaflow_sdk_spec::FileArchiveAsset;

    fn package(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (path, data) in entries {
            writer
                .start_file(
                    path,
                    SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
                )
                .unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn rejects_traversal_case_collisions_and_excess_expansion_before_extraction() {
        for (archive, error) in [
            (package(&[("../outside.md", b"x")]), FileError::Invalid),
            (
                package(&[("a/x", b"one"), ("A/X", b"two")]),
                FileError::Invalid,
            ),
            (package(&[("huge", &[0u8; 8192])]), FileError::TooLarge),
        ] {
            let mut file = tempfile::tempfile().unwrap();
            file.write_all(&archive).unwrap();
            assert!(matches!(Input::open(file, String::new(), 4096), Err(e) if e == error));
        }
    }

    #[test]
    fn staged_archive_is_private_and_an_export_loses_access_with_the_source() {
        use FileArchiveAction::*;
        testing::with_home(|_| {
            let owner = Owner {
                org: ORG.into(),
                addon: testing::instance("archives"),
                user: "author".into(),
                connection: 1,
                panel: "panel".into(),
                epoch: 5,
                store: "attachments".into(),
            };
            let decl = testing::decl();
            let bytes = package(&[
                ("Vault/Notes/A.md", b"![a](../images/a.png)"),
                ("Vault/images/a.png", b"private"),
                ("__MACOSX/Vault/images/._a.png", b"metadata"),
                (".DS_Store", b"finder"),
            ]);
            let staged = testing::stage(&owner.addon, &owner.user, "vault-input", &bytes);
            let session = |handle: &str| FileArchiveArgs {
                handle: handle.into(),
                ..Default::default()
            };
            for other in [
                Owner {
                    user: "reader".into(),
                    ..owner.clone()
                },
                Owner {
                    connection: 2,
                    ..owner.clone()
                },
            ] {
                assert_eq!(
                    execute(&other, &decl, Open, session(&staged), |_, _| true),
                    Err(FileError::NotFound)
                );
            }
            let run = |op, args| execute(&owner, &decl, op, args, |scope, _| scope == "A").unwrap();
            let input = run(Open, session(&staged)).handle;
            assert_eq!(
                execute(
                    &Owner {
                        epoch: 6,
                        ..owner.clone()
                    },
                    &decl,
                    Read,
                    session(&input),
                    |_, _| true
                ),
                Err(FileError::NotFound)
            );
            let resolve = |path: &str| {
                run(
                    Resolve,
                    FileArchiveArgs {
                        path: path.into(),
                        ..session(&input)
                    },
                )
                .index
            };
            assert_eq!(resolve("../images/a.png"), Some(1));
            assert_eq!(resolve("images/a.png"), Some(1));
            assert_eq!(resolve("../../../images/a.png"), None);
            let staged = run(
                Stage,
                FileArchiveArgs {
                    index: 1,
                    mime: "image/png".into(),
                    scope_id: "A".into(),
                    ..session(&input)
                },
            );
            assert!(staged.handle.is_empty());
            assert_eq!(
                execute(
                    &owner,
                    &decl,
                    Commit,
                    FileArchiveArgs {
                        scope_id: "B".into(),
                        ..session(&input)
                    },
                    |_, _| true
                ),
                Err(FileError::NotFound)
            );
            let work = with_transfer(&owner, &input, |t| t.work.clone()).unwrap();
            let reference = match &*work.lock() {
                Work::Import(i) => i.staged["A"][0].reference.clone(),
                _ => unreachable!(),
            };
            let id = testing::commit_as(&owner.addon, &reference, "A", &owner.user).unwrap();
            assert_eq!(id, staged.file_id);
            let content = run(Read, session(&input)).content;
            run(Close, session(&input));
            let output = run(Create, FileArchiveArgs::default()).handle;
            let args = FileArchiveArgs {
                scope_id: "A".into(),
                path: "Notes/A.md".into(),
                content,
                assets: vec![FileArchiveAsset {
                    file_id: id,
                    path: "images/a.png".into(),
                }],
                ..session(&output)
            };
            let copy = FileArchiveArgs {
                source_scope_id: "A".into(),
                scope_id: "B".into(),
                assets: vec![FileArchiveAsset {
                    path: "image.png".into(),
                    file_id: args.assets[0].file_id.clone(),
                }],
                ..Default::default()
            };
            assert_eq!(
                execute(&owner, &decl, Copy, copy.clone(), |_, _| false),
                Err(FileError::NotFound)
            );
            assert_eq!(
                execute(
                    &owner,
                    &decl,
                    Copy,
                    FileArchiveArgs {
                        source_scope_id: "wrong".into(),
                        ..copy.clone()
                    },
                    |_, _| true
                ),
                Err(FileError::NotFound)
            );
            let prepared = run(Copy, copy);
            assert_ne!(prepared.target_ids[0], args.assets[0].file_id);
            assert_eq!(
                execute(
                    &owner,
                    &decl,
                    Commit,
                    FileArchiveArgs {
                        scope_id: "other".into(),
                        ..session(&prepared.handle)
                    },
                    |_, _| true
                ),
                Err(FileError::NotFound)
            );
            access::revoke_scope(ORG, &owner.addon, "attachments", "B", Some("author"));
            assert_eq!(
                execute(
                    &owner,
                    &decl,
                    Commit,
                    FileArchiveArgs {
                        scope_id: "B".into(),
                        ..session(&prepared.handle)
                    },
                    |_, _| true
                ),
                Err(FileError::NotFound)
            );
            let denied = run(Create, FileArchiveArgs::default()).handle;
            assert_eq!(
                execute(
                    &owner,
                    &decl,
                    Append,
                    FileArchiveArgs {
                        handle: denied.clone(),
                        ..args.clone()
                    },
                    |_, _| false
                ),
                Err(FileError::NotFound)
            );
            run(Close, session(&denied));
            run(Append, args.clone());
            let grant = run(Finish, session(&output)).handle;
            let epoch = std::cell::Cell::new(1);
            let read = |grant: &str, user, connection| {
                download(
                    &tentaflow_protocol::AddonFileReadRequest {
                        grant: grant.into(),
                        offset: 0,
                        len: 4,
                    },
                    ORG,
                    user,
                    connection,
                    || Some(epoch.get()),
                    |_, scopes| epoch.get() == 1 && scopes == ["A"],
                )
            };
            assert_eq!(read(&grant, "reader", 1), Err(FileError::NotFound));
            assert_eq!(read(&grant, "author", 2), Err(FileError::NotFound));
            assert_eq!(read(&grant, "author", 1).unwrap().1, b"PK\x03\x04");
            access::revoke_scope(ORG, &owner.addon, "attachments", "A", Some("author"));
            assert_eq!(read(&grant, "author", 1), Err(FileError::NotFound));

            let prepare = || {
                let handle = run(Create, FileArchiveArgs::default()).handle;
                run(
                    Append,
                    FileArchiveArgs {
                        handle: handle.clone(),
                        ..args.clone()
                    },
                );
                run(Finish, session(&handle)).handle
            };
            let grant = prepare();
            assert!(read(&grant, "author", 1).is_ok());
            epoch.set(2);
            assert_eq!(read(&grant, "author", 1), Err(FileError::NotFound));
            epoch.set(1);
            assert_eq!(read(&grant, "author", 1), Err(FileError::NotFound));
            let grant = prepare();
            assert!(read(&grant, "author", 1).is_ok());
            let capture = crate::sync::runtime::SqlWriteCapture {
                capture_id: "remote-tombstone".into(),
                org_id: ORG.into(),
                addon_id: owner.addon.clone(),
                table_name: decl.table.clone(),
                action: crate::sync::runtime::SqlWriteAction::Update,
                resource_type: decl.table.clone(),
                resource_id: "A".into(),
                query: "UPDATE attachments SET deleted_at=?1 WHERE note_id=?2".into(),
                params: vec![5.into(), "A".into()],
                rows_affected: 1,
                last_insert_id: 0,
                actor_user_id: Some(owner.user.clone()),
                created_at_ms: crate::sync::runtime::now_ms(),
            };
            let op = crate::sync::ledger::OperationId::from_hash([5; 32]);
            assert_eq!(
                crate::addon::storage_sql_exec::apply_replicated_write(&capture, op).unwrap(),
                1
            );
            assert_eq!(read(&grant, "author", 1), Err(FileError::NotFound));
        });
    }
}
