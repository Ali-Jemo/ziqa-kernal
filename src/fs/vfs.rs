/// Capability-based Virtual File System (VFS) for ZiqaKernel
///
/// Every file operation is checked against the calling process's
/// capability space. Access is only granted if a valid token exists.
extern crate alloc;

use crate::abi::AbiError;
use crate::capability::ResourceKind;
use crate::fs::File;
use crate::process::Process;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::{Mutex, RwLock};

// Boot-local IDs avoid exposing kernel addresses and remain stable across rename.
static NEXT_VFS_INODE: AtomicU64 = AtomicU64::new(4);

#[cfg(test)]
mod scheme_lock_tests {
    use super::*;
    use crate::scheme::{SCHEME_REGISTRY, Scheme, SchemeResult};

    struct RegistryProbe;
    impl Scheme for RegistryProbe {
        fn open(&self, _: &str, _: usize) -> SchemeResult<usize> {
            SCHEME_REGISTRY
                .try_lock()
                .map(|_| 1)
                .ok_or(AbiError::Other("registry locked"))
        }
        fn read(&self, _: usize, _: &mut [u8]) -> SchemeResult<usize> {
            SCHEME_REGISTRY
                .try_lock()
                .map(|_| 0)
                .ok_or(AbiError::Other("registry locked"))
        }
        fn write(&self, _: usize, _: &[u8]) -> SchemeResult<usize> {
            SCHEME_REGISTRY
                .try_lock()
                .map(|_| 0)
                .ok_or(AbiError::Other("registry locked"))
        }
        fn close(&self, _: usize) -> SchemeResult<()> {
            SCHEME_REGISTRY
                .try_lock()
                .map(|_| ())
                .ok_or(AbiError::Other("registry locked"))
        }
    }

    #[test]
    fn scheme_calls_do_not_hold_registry_lock() {
        SCHEME_REGISTRY
            .lock()
            .register_test("zdp-registry-probe", alloc::sync::Arc::new(RegistryProbe));
        let vfs = Vfs::new();
        let handle = vfs.open("zdp-registry-probe:", 0).unwrap();
        assert!(vfs.read_handle(&handle, &mut [0], 0).is_ok());
        assert!(vfs.write_handle(&handle, &[0], 0).is_ok());
        assert!(vfs.close_handle(&handle).is_ok());
    }
}

/// Wall-clock seconds since the Unix epoch (CMOS RTC).
fn now_secs() -> u64 {
    crate::drivers::rtc::now_epoch_secs()
}

/// A node in the VFS tree
pub enum VfsNode {
    Directory {
        inode: u64,
        /// Permission bits (mode & 0o7777) from chmod; 0o755 default.
        mode: u32,
        /// Last modification time, Unix seconds.
        mtime: u64,
        children: BTreeMap<String, Arc<RwLock<VfsNode>>>,
    },
    File {
        inode: u64,
        /// Permission bits (mode & 0o7777) from chmod; 0o644 default.
        mode: u32,
        /// Last modification time, Unix seconds.
        mtime: u64,
        handle: Arc<Mutex<dyn File + Send>>,
    },
    /// Symbolic link: `target` is stored verbatim. Resolution follows it
    /// unless the caller asked for the link itself (lstat/readlink).
    Symlink {
        inode: u64,
        mode: u32,
        /// Last modification time, Unix seconds.
        mtime: u64,
        target: String,
    },
}

impl VfsNode {
    pub fn new_dir() -> Self {
        VfsNode::Directory {
            inode: NEXT_VFS_INODE.fetch_add(1, Ordering::Relaxed),
            mode: 0o755,
            mtime: now_secs(),
            children: BTreeMap::new(),
        }
    }

    pub fn inode(&self) -> u64 {
        match self {
            VfsNode::Directory { inode, .. }
            | VfsNode::File { inode, .. }
            | VfsNode::Symlink { inode, .. } => *inode,
        }
    }

    pub fn mtime(&self) -> u64 {
        match self {
            VfsNode::Directory { mtime, .. }
            | VfsNode::File { mtime, .. }
            | VfsNode::Symlink { mtime, .. } => *mtime,
        }
    }

    pub fn set_mtime(&mut self, t: u64) {
        match self {
            VfsNode::Directory { mtime, .. }
            | VfsNode::File { mtime, .. }
            | VfsNode::Symlink { mtime, .. } => *mtime = t,
        }
    }

    pub fn mode(&self) -> u32 {
        match self {
            VfsNode::Directory { mode, .. }
            | VfsNode::File { mode, .. }
            | VfsNode::Symlink { mode, .. } => *mode,
        }
    }

    pub fn is_dir(&self) -> bool {
        matches!(self, VfsNode::Directory { .. })
    }

    pub fn is_symlink(&self) -> bool {
        matches!(self, VfsNode::Symlink { .. })
    }
}

/// Global VFS state
pub struct Vfs {
    /// Root of the hierarchical tree
    root: Option<Arc<RwLock<VfsNode>>>,
}

impl Vfs {
    pub const fn new() -> Self {
        Self { root: None }
    }

    /// Ensure the VFS is initialized with a root directory.
    pub fn init(&mut self) {
        if self.root.is_none() {
            self.root = Some(Arc::new(RwLock::new(VfsNode::new_dir())));
        }
    }

    /// Check for a Redox-style scheme prefix (e.g. "debug:", "pipe:")
    /// and forward to the scheme registry if found.
    pub fn handle_scheme(&self, path: &str, flags: usize) -> Option<Result<usize, AbiError>> {
        if let Some(pos) = path.find(':') {
            let scheme_name = &path[..pos];
            let scheme = crate::scheme::SCHEME_REGISTRY.lock().get(scheme_name);
            scheme.map(|scheme| scheme.open(path, flags))
        } else {
            None
        }
    }

    fn get_root(&self) -> Arc<RwLock<VfsNode>> {
        self.root.as_ref().expect("VFS not initialized").clone()
    }

    /// Resolve a path to a specific node in the tree.
    pub fn resolve_node(&self, path: &str) -> Result<Arc<RwLock<VfsNode>>, AbiError> {
        self.resolve_node_follow(path, true)
    }

    /// Resolve without following a final symlink (lstat/readlink/unlink).
    pub fn resolve_node_no_follow(&self, path: &str) -> Result<Arc<RwLock<VfsNode>>, AbiError> {
        self.resolve_node_follow(path, false)
    }

    fn resolve_node_follow(
        &self,
        path: &str,
        follow_final: bool,
    ) -> Result<Arc<RwLock<VfsNode>>, AbiError> {
        let mut path_owned = alloc::string::String::from(path.trim_start_matches('/'));
        let root = self.get_root();
        if path_owned.is_empty() {
            return Ok(root);
        }
        // Bounded symlink expansion; ELOOP past the limit like Linux (40).
        for _ in 0..40 {
            let mut current = root.clone();
            let parts: Vec<&str> = path_owned.split('/').filter(|p| !p.is_empty()).collect();
            let mut followed: Option<alloc::string::String> = None;
            for (idx, part) in parts.iter().enumerate() {
                if *part == "." {
                    continue;
                }
                let next = {
                    let guard = current.read();
                    match &*guard {
                        // FAT LFNs preserve creator case while short names are
                        // lowercased on mount; exact BTreeMap lookup then misses
                        // "/fat/UL-TEST.CMD" vs "ul-test.cmd". Match ignore-case.
                        VfsNode::Directory { children, .. } => {
                            children.get(*part).cloned().or_else(|| {
                                children
                                    .iter()
                                    .find(|(k, _)| k.eq_ignore_ascii_case(part))
                                    .map(|(_, v)| v.clone())
                            })
                        }
                        VfsNode::Symlink { .. } => return Err(AbiError::Other("ENOTDIR")),
                        VfsNode::File { .. } => return Err(AbiError::Other("ENOTDIR")),
                    }
                };
                let Some(n) = next else {
                    return Err(AbiError::Other("ENOENT"));
                };
                let is_last = idx + 1 == parts.len();
                let target = n.read();
                if let VfsNode::Symlink { target: t, .. } = &*target {
                    if !is_last || follow_final {
                        let rest: alloc::string::String = parts[idx + 1..].join("/");
                        let mut expanded = alloc::string::String::new();
                        if t.starts_with('/') {
                            expanded.push_str(t.trim_start_matches('/'));
                        } else {
                            // Relative: keep the already-resolved prefix.
                            let prefix: Vec<&str> = parts[..idx].iter().copied().collect();
                            expanded.push_str(&prefix.join("/"));
                            if !expanded.is_empty() {
                                expanded.push('/');
                            }
                            expanded.push_str(t);
                        }
                        if !rest.is_empty() {
                            expanded.push('/');
                            expanded.push_str(&rest);
                        }
                        followed = Some(expanded);
                        break;
                    }
                }
                drop(target);
                current = n;
            }
            match followed {
                Some(p) => path_owned = p,
                None => return Ok(current),
            }
        }
        Err(AbiError::Other("ELOOP"))
    }

    /// Helper to find parent node and leaf name.
    fn resolve_parent(&self, path: &str) -> Result<(Arc<RwLock<VfsNode>>, String), AbiError> {
        let (dir_part, leaf) = match path.rfind('/') {
            Some(idx) => (&path[..idx], &path[idx + 1..]),
            None => ("/", path),
        };
        let dir_path = if dir_part.is_empty() { "/" } else { dir_part };
        Ok((self.resolve_node(dir_path)?, leaf.to_string()))
    }

    /// Register a file in the VFS, creating parent directories as needed.
    pub fn mount(&mut self, path: &str, file: Arc<Mutex<dyn File + Send>>) {
        self.init();
        let path = path.trim_start_matches('/');
        let mut current = self.get_root();
        let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

        if parts.is_empty() {
            return;
        }

        for (i, part) in parts.iter().enumerate() {
            let is_last = i == parts.len() - 1;

            let next = {
                let mut guard = current.write();
                match &mut *guard {
                    VfsNode::Directory { children, .. } => {
                        if is_last {
                            let node = Arc::new(RwLock::new(VfsNode::File {
                                inode: NEXT_VFS_INODE.fetch_add(1, Ordering::Relaxed),
                                mode: 0o644,
                                mtime: now_secs(),
                                handle: file.clone(),
                            }));
                            children.insert(part.to_string(), node.clone());
                            Some(node)
                        } else {
                            if !children.contains_key(*part) {
                                children.insert(
                                    part.to_string(),
                                    Arc::new(RwLock::new(VfsNode::new_dir())),
                                );
                            }
                            children.get(*part).cloned()
                        }
                    }
                    VfsNode::File { .. } | VfsNode::Symlink { .. } => return,
                }
            };

            if let Some(n) = next {
                current = n;
            }
        }
    }

    /// Read from a file, checking for a valid File capability
    pub fn read(
        &self,
        process: &Process,
        path: &str,
        buf: &mut [u8],
        offset: usize,
    ) -> Result<usize, AbiError> {
        if !process
            .capabilities
            .has_permission(ResourceKind::File, false, false)
        {
            return Err(AbiError::PermissionDenied);
        }

        self.read_raw(path, buf, offset)
    }

    /// Read from a file without capability checks (kernel-internal use).
    pub fn read_raw(&self, path: &str, buf: &mut [u8], offset: usize) -> Result<usize, AbiError> {
        let node = self.resolve_node(path)?;
        let guard = node.read();
        match &*guard {
            VfsNode::File { handle, .. } => handle.lock().read(buf, offset),
            VfsNode::Directory { .. } | VfsNode::Symlink { .. } => Err(AbiError::Other("EISDIR")),
        }
    }

    /// Read an entire file into memory (kernel-internal use)
    pub fn read_raw_all(&self, path: &str) -> Result<Vec<u8>, AbiError> {
        let size = self
            .file_size(path)
            .ok_or(AbiError::Other("File not found"))?;
        let mut buf = vec![0u8; size];
        let mut total_read = 0;
        while total_read < size {
            let n = self.read_raw(path, &mut buf[total_read..], total_read)?;
            if n == 0 {
                break;
            }
            total_read += n;
        }
        buf.truncate(total_read);
        Ok(buf)
    }

    /// Write to a file, checking for a valid Write-enabled File capability
    pub fn write(
        &self,
        process: &Process,
        path: &str,
        buf: &[u8],
        offset: usize,
    ) -> Result<usize, AbiError> {
        if !process
            .capabilities
            .has_permission(ResourceKind::File, true, false)
        {
            return Err(AbiError::PermissionDenied);
        }

        self.write_raw(path, buf, offset)
    }

    /// Write to a file without capability checks (kernel-internal use)
    pub fn write_raw(&self, path: &str, buf: &[u8], offset: usize) -> Result<usize, AbiError> {
        let node = self.resolve_node(path)?;
        let res = {
            let guard = node.read();
            match &*guard {
                VfsNode::File { handle, .. } => handle.lock().write(buf, offset),
                VfsNode::Directory { .. } | VfsNode::Symlink { .. } => {
                    Err(AbiError::Other("EISDIR"))
                }
            }
        };
        if res.is_ok() {
            node.write().set_mtime(now_secs());
            crate::scheme::inotify::notify(path, 0x2); // IN_MODIFY
        }
        res
    }

    /// Check if a path exists: VFS tree, or a path the proc scheme serves
    /// (/proc is a scheme-backed namespace, not a VFS subtree).
    pub fn exists(&self, path: &str) -> bool {
        if self.resolve_node(path).is_ok() {
            return true;
        }
        crate::scheme::proc_path_exists(path)
    }

    /// List all registered file paths (Recursive traversal)
    pub fn list(&self) -> Vec<alloc::string::String> {
        let mut all = Vec::new();
        self.list_recursive(&self.get_root(), "/", &mut all);
        all
    }

    fn list_recursive(&self, node: &Arc<RwLock<VfsNode>>, prefix: &str, out: &mut Vec<String>) {
        let guard = node.read();
        match &*guard {
            VfsNode::Directory { children, .. } => {
                for (name, child) in children {
                    let path = if prefix == "/" {
                        alloc::format!("/{}", name)
                    } else {
                        alloc::format!("{}/{}", prefix.trim_end_matches('/'), name)
                    };
                    out.push(path.clone());
                    self.list_recursive(child, &path, out);
                }
            }
            VfsNode::File { .. } | VfsNode::Symlink { .. } => {}
        }
    }

    /// Create a new empty file at the given path (kernel-internal)
    pub fn create(&mut self, path: &str) -> Result<(), AbiError> {
        if self.exists(path) {
            return Err(AbiError::Other("EEXIST"));
        }
        let (parent, leaf) = self.resolve_parent(path)?;
        if leaf.is_empty() || leaf == "." || leaf == ".." {
            return Err(AbiError::Other("EINVAL"));
        }
        if !parent.read().is_dir() {
            return Err(AbiError::Other("ENOTDIR"));
        }

        if path.starts_with("/disk/") {
            #[cfg(feature = "ziqafs")]
            {
                let handle = crate::fs::ziqafs::create_handle(path)?;
                self.mount(path, handle);
                return Ok(());
            }
            #[cfg(not(feature = "ziqafs"))]
            return Err(AbiError::Other("ZiqaFS unavailable"));
        }
        if path.starts_with("/fat/") {
            #[cfg(feature = "fat32")]
            {
                let file = crate::fs::fat32::create_file_on_disk(path).map_err(AbiError::Other)?;
                self.mount(path, Arc::new(Mutex::new(file)));
                return Ok(());
            }
            #[cfg(not(feature = "fat32"))]
            return Err(AbiError::Other("FAT32 unavailable"));
        }

        use crate::fs::ramfs::RamFile;
        self.mount(path, Arc::new(Mutex::new(RamFile::new())));
        crate::scheme::inotify::notify(path, 0x100); // IN_CREATE
        Ok(())
    }

    /// Get the type of a file
    pub fn file_type(&self, path: &str) -> Option<crate::fs::FileType> {
        let node = self.resolve_node(path).ok()?;
        let guard = node.read();
        match &*guard {
            VfsNode::Directory { .. } => Some(crate::fs::FileType::Directory),
            VfsNode::File { handle, .. } => Some(handle.lock().file_type()),
            VfsNode::Symlink { .. } => Some(crate::fs::FileType::Symlink),
        }
    }

    /// Get the size of a file
    pub fn file_size(&self, path: &str) -> Option<usize> {
        let node = self.resolve_node(path).ok()?;
        let guard = node.read();
        match &*guard {
            VfsNode::File { handle, .. } => Some(handle.lock().size()),
            VfsNode::Symlink { target, .. } => Some(target.len()),
            VfsNode::Directory { .. } => None,
        }
    }

    /// Inode number and file type for stat(2), following symlinks.
    pub fn inode_and_kind(&self, path: &str) -> Option<(u64, u32)> {
        let node = self.resolve_node(path).ok()?;
        let guard = node.read();
        let kind = match &*guard {
            VfsNode::Directory { .. } => 0o040000,
            VfsNode::Symlink { .. } => 0o120000,
            VfsNode::File { .. } => 0o100000,
        };
        Some((guard.inode(), kind))
    }

    /// Inode number and file type without following the final symlink (lstat).
    pub fn inode_and_kind_no_follow(&self, path: &str) -> Option<(u64, u32)> {
        let node = self.resolve_node_no_follow(path).ok()?;
        let guard = node.read();
        let kind = match &*guard {
            VfsNode::Directory { .. } => 0o040000,
            VfsNode::Symlink { .. } => 0o120000,
            VfsNode::File { .. } => 0o100000,
        };
        Some((guard.inode(), kind))
    }

    /// Check if a path is a directory
    pub fn is_dir(&self, path: &str) -> bool {
        match self.resolve_node(path) {
            Ok(node) => node.read().is_dir(),
            Err(_) => crate::scheme::proc_is_dir(path),
        }
    }

    /// List entries in a directory
    pub fn list_dir(&self, path: &str) -> Vec<alloc::string::String> {
        let node = match self.resolve_node(path) {
            Ok(n) => n,
            Err(_) => return Vec::new(),
        };

        let guard = node.read();
        match &*guard {
            VfsNode::Directory { children, .. } => {
                let prefix = if path == "/" || path.is_empty() {
                    ""
                } else {
                    path.trim_end_matches('/')
                };
                children
                    .keys()
                    .map(|name| alloc::format!("{}/{}", prefix, name))
                    .collect()
            }
            VfsNode::File { .. } | VfsNode::Symlink { .. } => Vec::new(),
        }
    }

    /// Remove a file from VFS
    pub fn remove(&mut self, path: &str) -> Result<(), AbiError> {
        let node = self.resolve_node(path)?;
        if node.read().is_dir() {
            return Err(AbiError::Other("EISDIR"));
        }
        if path.starts_with("/disk/") {
            #[cfg(feature = "ziqafs")]
            crate::fs::ziqafs::remove_path(path)?;
            #[cfg(not(feature = "ziqafs"))]
            return Err(AbiError::Other("ZiqaFS unavailable"));
        }
        if path.starts_with("/fat/") {
            #[cfg(feature = "fat32")]
            {
                use crate::fs::fat32;
                if let Err(e) = fat32::unlink_on_disk(path) {
                    return Err(AbiError::Other(e));
                }
            }
        }

        let (parent_node, leaf) = self.resolve_parent(path)?;
        let mut guard = parent_node.write();
        match &mut *guard {
            VfsNode::Directory { children, .. } => {
                if children.remove(&leaf).is_some() {
                    crate::scheme::inotify::notify(path, 0x200); // IN_DELETE
                    Ok(())
                } else {
                    Err(AbiError::Other("File not found"))
                }
            }
            VfsNode::File { .. } | VfsNode::Symlink { .. } => Err(AbiError::Other("Parent is not a directory")),
        }
    }

    /// Create a hard link: `new_path` names the same node as `old_path`.
    pub fn link(&mut self, old: &str, new: &str) -> Result<(), AbiError> {
        if self.exists(new) {
            return Err(AbiError::Other("EEXIST"));
        }
        if old.starts_with("/fat/") || new.starts_with("/fat/")
            || old.starts_with("/disk/") || new.starts_with("/disk/")
        {
            // On-disk filesystems have no shared-inode link path here; a VFS
            // alias would vanish on reboot and diverge from the disk.
            return Err(AbiError::Other("EXDEV"));
        }
        let node = self.resolve_node(old)?;
        if node.read().is_dir() {
            return Err(AbiError::Other("EPERM"));
        }
        let (parent, leaf) = self.resolve_parent(new)?;
        if leaf.is_empty() || leaf == "." || leaf == ".." {
            return Err(AbiError::Other("EINVAL"));
        }
        let mut guard = parent.write();
        if let VfsNode::Directory { children, .. } = &mut *guard {
            children.insert(leaf, node);
            Ok(())
        } else {
            Err(AbiError::Other("ENOTDIR"))
        }
    }

    /// Rename/move a file
    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), AbiError> {
        let node = self.resolve_node(old)?;
        if old == new {
            return Ok(());
        }
        let (old_parent, old_leaf) = self.resolve_parent(old)?;
        let (new_parent, new_leaf) = self.resolve_parent(new)?;
        if old_leaf.is_empty()
            || new_leaf.is_empty()
            || old_leaf == "."
            || old_leaf == ".."
            || new_leaf == "."
            || new_leaf == ".."
        {
            return Err(AbiError::Other("EINVAL"));
        }
        if !new_parent.read().is_dir() {
            return Err(AbiError::Other("ENOTDIR"));
        }
        if self.exists(new) {
            return Err(AbiError::Other("EEXIST"));
        }
        if node.read().is_dir()
            && (new.starts_with(old) && new.as_bytes().get(old.len()) == Some(&b'/'))
        {
            return Err(AbiError::Other("EINVAL"));
        }
        if old.starts_with("/disk/") || new.starts_with("/disk/") {
            if !old.starts_with("/disk/") || !new.starts_with("/disk/") {
                return Err(AbiError::Other("EXDEV"));
            }
            #[cfg(feature = "ziqafs")]
            crate::fs::ziqafs::rename_path(old, new)?;
            #[cfg(not(feature = "ziqafs"))]
            return Err(AbiError::Other("ZiqaFS unavailable"));
        }
        if old.starts_with("/fat/") || new.starts_with("/fat/") {
            if !old.starts_with("/fat/") || !new.starts_with("/fat/") {
                return Err(AbiError::Other("EXDEV"));
            }
            #[cfg(feature = "fat32")]
            crate::fs::fat32::rename_on_disk(old, new).map_err(AbiError::Other)?;
            #[cfg(not(feature = "fat32"))]
            return Err(AbiError::Other("FAT32 unavailable"));
        }
        {
            let mut guard = old_parent.write();
            match &mut *guard {
                VfsNode::Directory { children, .. } => {
                    children
                        .remove(&old_leaf)
                        .ok_or(AbiError::Other("ENOENT"))?;
                }
                VfsNode::File { .. } | VfsNode::Symlink { .. } => return Err(AbiError::Other("ENOTDIR")),
            }
        }
        let mut guard = new_parent.write();
        if let VfsNode::Directory { children, .. } = &mut *guard {
            children.insert(new_leaf, node);
            crate::scheme::inotify::notify(old, 0x40); // IN_MOVED_FROM
            crate::scheme::inotify::notify(new, 0x80); // IN_MOVED_TO
            Ok(())
        } else {
            Err(AbiError::Other("ENOTDIR"))
        }
    }

    /// Truncate a file to `new_size` bytes.
    pub fn truncate(&self, path: &str, new_size: usize) -> Result<(), AbiError> {
        let node = self.resolve_node(path)?;
        let guard = node.read();
        match &*guard {
            VfsNode::File { handle, .. } => handle.lock().truncate(new_size),
            VfsNode::Directory { .. } | VfsNode::Symlink { .. } => {
                Err(AbiError::Other("Is a directory"))
            }
        }
    }

    /// Remove a directory
    pub fn rmdir(&mut self, path: &str) -> Result<(), AbiError> {
        let p = path.trim_end_matches('/');
        if p.is_empty() || p == "/fat" || p == "/disk" {
            return Err(AbiError::Other("EBUSY"));
        }
        let node = self.resolve_node(p)?;
        {
            let guard = node.read();
            match &*guard {
                VfsNode::Directory { children, .. } if children.is_empty() => {}
                VfsNode::Directory { .. } => return Err(AbiError::Other("ENOTEMPTY")),
                VfsNode::File { .. } | VfsNode::Symlink { .. } => return Err(AbiError::Other("ENOTDIR")),
            }
        }
        if p.starts_with("/disk/") {
            #[cfg(feature = "ziqafs")]
            crate::fs::ziqafs::rmdir_path(p)?;
            #[cfg(not(feature = "ziqafs"))]
            return Err(AbiError::Other("ZiqaFS unavailable"));
        }
        let (parent, leaf) = self.resolve_parent(p)?;
        if p.starts_with("/fat/") {
            #[cfg(feature = "fat32")]
            crate::fs::fat32::rmdir_on_disk(p).map_err(AbiError::Other)?;
            #[cfg(not(feature = "fat32"))]
            return Err(AbiError::Other("FAT32 unavailable"));
        }
        let mut guard = parent.write();
        match &mut *guard {
            VfsNode::Directory { children, .. } => {
                children.remove(&leaf).ok_or(AbiError::Other("ENOENT"))?;
                Ok(())
            }
            VfsNode::File { .. } | VfsNode::Symlink { .. } => Err(AbiError::Other("ENOTDIR")),
        }
    }

    /// Create a directory marker in VFS
    pub fn mkdir(&mut self, path: &str) -> Result<(), AbiError> {
        let p = path.trim_end_matches('/');
        if p.is_empty() || self.exists(p) {
            return Err(AbiError::Other("EEXIST"));
        }
        let (parent, leaf) = self.resolve_parent(p)?;
        if leaf.is_empty() || leaf == "." || leaf == ".." {
            return Err(AbiError::Other("EINVAL"));
        }
        if !parent.read().is_dir() {
            return Err(AbiError::Other("ENOTDIR"));
        }

        if p.starts_with("/disk/") {
            #[cfg(feature = "ziqafs")]
            crate::fs::ziqafs::create_dir_path(p)?;
            #[cfg(not(feature = "ziqafs"))]
            return Err(AbiError::Other("ZiqaFS unavailable"));
        }
        if p.starts_with("/fat/") {
            #[cfg(feature = "fat32")]
            crate::fs::fat32::mkdir_on_disk(p).map_err(AbiError::Other)?;
            #[cfg(not(feature = "fat32"))]
            return Err(AbiError::Other("FAT32 unavailable"));
        }

        self.mount_dir(p);
        crate::scheme::inotify::notify(p, 0x4000_0100); // IN_CREATE|IN_ISDIR
        Ok(())
    }

    pub(crate) fn mount_dir(&mut self, path: &str) {
        self.init();
        let path = path.trim_start_matches('/');
        let mut current = self.get_root();
        for part in path.split('/').filter(|s| !s.is_empty()) {
            let next = {
                let mut guard = current.write();
                match &mut *guard {
                    VfsNode::Directory { children, .. } => {
                        if !children.contains_key(part) {
                            children.insert(
                                part.to_string(),
                                Arc::new(RwLock::new(VfsNode::new_dir())),
                            );
                        }
                        children.get(part).cloned()
                    }
                    VfsNode::File { .. } | VfsNode::Symlink { .. } => return,
                }
            };
            if let Some(n) = next {
                current = n;
            }
        }
    }

    /// Open a path (either file or scheme) and return a unified VfsHandle.

    /// Permission bits of the node at `path` (0o644/0o755 if never chmod'ed).
    pub fn mode(&self, path: &str) -> Option<u32> {
        self.resolve_node(path).ok().map(|n| n.read().mode())
    }

    /// Change permission bits; -ENOENT style error when the path is absent.
    pub fn set_mode(&self, path: &str, mode: u32) -> Result<(), AbiError> {
        let node = self.resolve_node(path)?;
        let mut guard = node.write();
        match &mut *guard {
            VfsNode::Directory { mode: m, .. }
            | VfsNode::File { mode: m, .. }
            | VfsNode::Symlink { mode: m, .. } => {
                *m = mode & 0o7777;
                Ok(())
            }
        }
    }

    /// Last modification time of `path`, Unix seconds.
    pub fn mtime(&self, path: &str) -> Option<u64> {
        let node = self.resolve_node(path).ok()?;
        Some(node.read().mtime())
    }

    /// Set the modification time of `path` (utimensat/utimes).
    pub fn set_mtime(&self, path: &str, t: u64) -> Result<(), AbiError> {
        let node = self.resolve_node(path)?;
        node.write().set_mtime(t);
        Ok(())
    }

    /// Flush every open file (sync/2). The File trait has no flush hook yet,
    /// so this is a no-op until a block-backed filesystem needs one.
    pub fn sync(&self) {
        // ponytail: nothing to flush while every mount is in-memory.
    }

    /// Create a symlink at `path` pointing at `target`.
    pub fn symlink(&mut self, target: &str, path: &str) -> Result<(), AbiError> {
        if self.exists(path) {
            return Err(AbiError::Other("EEXIST"));
        }
        let (parent, leaf) = self.resolve_parent(path)?;
        if leaf.is_empty() || leaf == "." || leaf == ".." {
            return Err(AbiError::Other("EINVAL"));
        }
        if !parent.read().is_dir() {
            return Err(AbiError::Other("ENOTDIR"));
        }
        let node = Arc::new(RwLock::new(VfsNode::Symlink {
            inode: NEXT_VFS_INODE.fetch_add(1, Ordering::Relaxed),
            mode: 0o777,
            mtime: now_secs(),
            target: alloc::string::String::from(target),
        }));
        let mut guard = parent.write();
        if let VfsNode::Directory { children, .. } = &mut *guard {
            children.insert(leaf, node);
            Ok(())
        } else {
            Err(AbiError::Other("ENOTDIR"))
        }
    }

    /// Target of the symlink at `path` (no follow).
    pub fn read_link(&self, path: &str) -> Result<alloc::string::String, AbiError> {
        let node = self.resolve_node_no_follow(path)?;
        let guard = node.read();
        match &*guard {
            VfsNode::Symlink { target, .. } => Ok(target.clone()),
            _ => Err(AbiError::Other("EINVAL")),
        }
    }

    /// Open a path (either file or scheme) and return a unified VfsHandle.
    pub fn open(&self, path: &str, flags: usize) -> Result<VfsHandle, AbiError> {
        if let Some(pos) = path.find(':') {
            let scheme_name = &path[..pos];
            let scheme = crate::scheme::SCHEME_REGISTRY.lock().get(scheme_name);
            if let Some(scheme) = scheme {
                let handle_id = scheme.open(path, flags)?;
                return Ok(VfsHandle::Scheme {
                    scheme: scheme_name.to_string(),
                    handle_id,
                });
            }
        }

        let node = self.resolve_node(path)?;
        let guard = node.read();
        match &*guard {
            VfsNode::File { handle, .. } => Ok(VfsHandle::File(handle.clone())),
            VfsNode::Directory { .. } | VfsNode::Symlink { .. } => Err(AbiError::Other("EISDIR")),
        }
    }

    /// Read from a unified VfsHandle.
    pub fn read_handle(
        &self,
        handle: &VfsHandle,
        buf: &mut [u8],
        offset: usize,
    ) -> Result<usize, AbiError> {
        match handle {
            VfsHandle::File(file) => file.lock().read(buf, offset),
            VfsHandle::Scheme { scheme, handle_id } => drop_scheme_read(scheme, *handle_id, buf),
        }
    }

    /// Write to a unified VfsHandle.
    pub fn write_handle(
        &self,
        handle: &VfsHandle,
        buf: &[u8],
        offset: usize,
    ) -> Result<usize, AbiError> {
        match handle {
            VfsHandle::File(file) => file.lock().write(buf, offset),
            VfsHandle::Scheme { scheme, handle_id } => {
                let scheme = crate::scheme::SCHEME_REGISTRY.lock().get(scheme);
                if let Some(s) = scheme {
                    s.write(*handle_id, buf)
                } else {
                    Err(AbiError::Other("Scheme not found"))
                }
            }
        }
    }

    /// Close a unified VfsHandle.
    pub fn close_handle(&self, handle: &VfsHandle) -> Result<(), AbiError> {
        match handle {
            VfsHandle::File(_) => Ok(()),
            VfsHandle::Scheme { scheme, handle_id } => {
                let scheme = crate::scheme::SCHEME_REGISTRY.lock().get(scheme);
                if let Some(s) = scheme {
                    s.close(*handle_id)
                } else {
                    Err(AbiError::Other("Scheme not found"))
                }
            }
        }
    }
}

#[derive(Clone)]
pub enum VfsHandle {
    File(Arc<Mutex<dyn File + Send>>),
    Scheme { scheme: String, handle_id: usize },
}

/// Global VFS instance
pub static VFS: RwLock<Vfs> = RwLock::new(Vfs::new());

#[derive(Clone)]
pub struct MountInfo {
    pub source: String,
    pub target: String,
    pub fstype: String,
}

pub static MOUNT_REGISTRY: Mutex<Vec<MountInfo>> = Mutex::new(Vec::new());

pub fn register_mount(source: &str, target: &str, fstype: &str) {
    let mut mounts = MOUNT_REGISTRY.lock();
    mounts.push(MountInfo {
        source: source.to_string(),
        target: target.to_string(),
        fstype: fstype.to_string(),
    });
}

/// Route a path with a scheme prefix to the scheme registry, holding no VFS
/// guard. Scheme opens may block, so they must never run under the VFS lock.
pub fn handle_scheme_unlocked(path: &str, flags: usize) -> Option<Result<usize, AbiError>> {
    let pos = path.find(':')?;
    let scheme_name = &path[..pos];
    let scheme = crate::scheme::SCHEME_REGISTRY.lock().get(scheme_name);
    scheme.map(|s| s.open(path, flags))
}

/// Perform a scheme read with no VFS guard held. Scheme reads may block
/// (`irq:` waits for an interrupt); holding the VFS lock across that blocked
/// task is what starved every writer.
pub fn drop_scheme_read(name: &str, handle_id: usize, buf: &mut [u8]) -> Result<usize, AbiError> {
    let scheme = crate::scheme::SCHEME_REGISTRY.lock().get(name);
    match scheme {
        Some(s) => s.read(handle_id, buf),
        None => Err(AbiError::Other("Scheme not found")),
    }
}

#[cfg(test)]
mod link_test {
    use super::*;
    use crate::fs::ramfs::RamFile;

    #[test]
    fn hard_link_shares_node_and_rejects_duplicates() {
        let mut vfs = Vfs::new();
        vfs.init();
        vfs.mount("/tmp/a", Arc::new(Mutex::new(RamFile::new())));
        vfs.link("/tmp/a", "/tmp/b").unwrap();
        assert!(vfs.exists("/tmp/b"));
        assert_eq!(vfs.inode_and_kind("/tmp/b").unwrap(), vfs.inode_and_kind("/tmp/a").unwrap());
        assert!(vfs.link("/tmp/a", "/tmp/b").is_err()); // EEXIST
        assert!(vfs.link("/tmp/a", "/nope/dir/c").is_err()); // ENOENT parent
    }
}
