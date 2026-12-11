use super::ZiqaFs;
use super::file::read_dir;
use super::inode::read_inode;
use super::types::*;
use crate::abi::AbiError;
/// VFS adapter and mount integration for ZiqaFS.
use crate::capability::{CapabilityId, CapabilityToken, Permissions, ResourceKind};
use crate::fs::{File, FileType};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use lazy_static::lazy_static;
use spin::Mutex;

pub struct ZiqaFsFile {
    pub fs: Arc<spin::Mutex<ZiqaFs>>,
    pub inode_id: u32,
    pub inode: Inode,
    pub cap: CapabilityToken,
}

impl File for ZiqaFsFile {
    fn read(&self, buf: &mut [u8], offset: usize) -> Result<usize, AbiError> {
        let fs = self.fs.lock();
        super::file::read_file(&*fs.device, self.inode_id, offset, buf)
    }

    fn write(&mut self, buf: &[u8], offset: usize) -> Result<usize, AbiError> {
        let mut fs = self.fs.lock();
        let dev = fs.device.clone();
        let result = super::file::write_file(&*dev, &mut fs.sb, self.inode_id, offset, buf);
        if result.is_ok() {
            if let Ok(inode) = read_inode(&*fs.device, self.inode_id) {
                self.inode = inode;
            }
        }
        result
    }

    fn truncate(&mut self, new_size: usize) -> Result<(), AbiError> {
        let mut fs = self.fs.lock();
        let dev = fs.device.clone();
        super::file::truncate(&*dev, &mut fs.sb, self.inode_id, new_size)?;
        self.inode = read_inode(&*dev, self.inode_id)?;
        Ok(())
    }

    fn file_type(&self) -> FileType {
        if self.inode.mode == INODE_MODE_DIR {
            FileType::Directory
        } else {
            FileType::Regular
        }
    }

    fn size(&self) -> usize {
        let fs = self.fs.lock();
        read_inode(&*fs.device, self.inode_id)
            .map(|i| i.size as usize)
            .unwrap_or(self.inode.size as usize)
    }
}

fn enumerate_dir(
    fs: &Arc<spin::Mutex<ZiqaFs>>,
    inode_id: u32,
    prefix: &str,
    entries: &mut Vec<(String, u32, u16)>,
) {
    let dir_entries = {
        let fs_lock = fs.lock();
        read_dir(&*fs_lock.device, inode_id).unwrap_or_default()
    };
    for (name, child_id) in dir_entries {
        let path = if prefix.is_empty() || prefix == "/" {
            alloc::format!("/{}", name)
        } else {
            alloc::format!("{}/{}", prefix, name)
        };
        let mode = {
            let fs_lock = fs.lock();
            read_inode(&*fs_lock.device, child_id)
                .map(|i| i.mode)
                .unwrap_or(0)
        };
        entries.push((path.clone(), child_id, mode));
        if mode == INODE_MODE_DIR {
            enumerate_dir(fs, child_id, &path, entries);
        }
    }
}

pub fn mount_into_vfs(fs: &Arc<spin::Mutex<ZiqaFs>>) {
    use crate::fs::vfs::VFS;

    let mut entries = Vec::new();
    enumerate_dir(fs, ROOT_INODE, "/disk", &mut entries);

    let mut vfs = VFS.write();
    vfs.mount_dir("/disk");
    for (path, inode_id, mode) in &entries {
        if *mode == INODE_MODE_DIR {
            vfs.mount_dir(path);
            continue;
        }
        let inode = {
            let fs_lock = fs.lock();
            read_inode(&*fs_lock.device, *inode_id)
        };
        if let Ok(inode) = inode {
            let file = ZiqaFsFile {
                fs: fs.clone(),
                inode_id: *inode_id,
                inode,
                cap: CapabilityToken::new(
                    CapabilityId(0),
                    None,
                    ResourceKind::ZiqaFsMount,
                    Permissions::full(),
                    0,
                ),
            };
            vfs.mount(path, Arc::new(Mutex::new(file)));
        }
    }
    *ZIQAFS.lock() = Some(fs.clone());
}

lazy_static! {
    pub static ref ZIQAFS: Mutex<Option<Arc<spin::Mutex<ZiqaFs>>>> = Mutex::new(None);
}

/// Resolve a VFS "/disk/..." path to (parent_inode, leaf_name) inside ZiqaFS.
/// "/disk" itself maps to ROOT_INODE; "/disk/a/b" → parent "a", leaf "b".
fn resolve_parent(
    fs: &mut spin::MutexGuard<ZiqaFs>,
    vfs_path: &str,
) -> Result<(u32, String), AbiError> {
    let rel = vfs_path
        .trim_start_matches("/disk")
        .trim_start_matches('/')
        .trim_end_matches('/');
    if rel.is_empty() {
        return Err(AbiError::Other("EINVAL"));
    }
    match rel.rfind('/') {
        Some(idx) => {
            let dir = &rel[..idx];
            let leaf = &rel[idx + 1..];
            let pid = if dir.is_empty() {
                ROOT_INODE
            } else {
                ZiqaFs::root_lookup(fs, dir)?
            };
            Ok((pid, String::from(leaf)))
        }
        None => Ok((ROOT_INODE, String::from(rel))),
    }
}

fn ziqafs() -> Result<Arc<spin::Mutex<ZiqaFs>>, AbiError> {
    ZIQAFS
        .lock()
        .clone()
        .ok_or(AbiError::Other("ZiqaFS not mounted"))
}

/// Create `path` on the mounted ZiqaFS and return a VFS-ready file handle.
/// The caller mounts the returned handle into the VFS tree.
pub fn create_handle(path: &str) -> Result<Arc<Mutex<ZiqaFsFile>>, AbiError> {
    let fs = ziqafs()?;
    let mut fs_lock = fs.lock();
    let (parent_id, leaf) = resolve_parent(&mut fs_lock, path)?;
    let id = ZiqaFs::create_file(&mut fs_lock, parent_id, &leaf)?;
    let inode = ZiqaFs::get_inode(&mut fs_lock, id)?;
    drop(fs_lock);
    Ok(Arc::new(Mutex::new(ZiqaFsFile {
        fs: fs.clone(),
        inode_id: id,
        inode,
        cap: CapabilityToken::new(
            CapabilityId(0),
            None,
            ResourceKind::ZiqaFsMount,
            Permissions::full(),
            0,
        ),
    })))
}

/// Create a directory on the mounted ZiqaFS (VFS side mounts the dir node).
pub fn create_dir_path(path: &str) -> Result<(), AbiError> {
    let fs = ziqafs()?;
    let mut fs_lock = fs.lock();
    let (parent_id, leaf) = resolve_parent(&mut fs_lock, path)?;
    ZiqaFs::create_dir(&mut fs_lock, parent_id, &leaf)?;
    Ok(())
}

/// Remove a file on the mounted ZiqaFS (empty directories: see rmdir_path).
pub fn remove_path(path: &str) -> Result<(), AbiError> {
    let fs = ziqafs()?;
    let mut fs_lock = fs.lock();
    let (parent_id, leaf) = resolve_parent(&mut fs_lock, path)?;
    ZiqaFs::unlink(&mut fs_lock, parent_id, &leaf)
}

/// Remove an empty directory on the mounted ZiqaFS.
pub fn rmdir_path(path: &str) -> Result<(), AbiError> {
    let fs = ziqafs()?;
    let mut fs_lock = fs.lock();
    let (parent_id, leaf) = resolve_parent(&mut fs_lock, path)?;
    ZiqaFs::rmdir(&mut fs_lock, parent_id, &leaf)
}

/// Rename within the mounted ZiqaFS (both paths must be "/disk/...").
pub fn rename_path(old: &str, new: &str) -> Result<(), AbiError> {
    let fs = ziqafs()?;
    let mut fs_lock = fs.lock();
    let (src_parent, src_leaf) = resolve_parent(&mut fs_lock, old)?;
    let (dst_parent, dst_leaf) = resolve_parent(&mut fs_lock, new)?;
    ZiqaFs::rename(&mut fs_lock, src_parent, &src_leaf, dst_parent, &dst_leaf)
}
