use crate::filter::{FileProbe, Filter};
use crate::scan::RawNode;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const NONE: u32 = u32::MAX;

pub const F_DENIED: u8 = 1 << 0;
pub const F_REPARSE: u8 = 1 << 1;
pub const F_CLOUD_PLACEHOLDER: u8 = 1 << 2;
pub const F_HIDDEN: u8 = 1 << 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum NodeKind {
    Dir,
    File,
    Link,
    Other,
    Free,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DateKind {
    Modified,
    Added,
    Opened,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SizeMode {
    OnDisk,
    Apparent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsSpace {
    pub total: u64,
    pub used: u64,
    pub avail: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriveInfo {
    pub letter: char,
    pub root: PathBuf,
    pub label: String,
    pub fs_name: String,
    pub total: u64,
    pub used: u64,
    pub avail: u64,
}

#[derive(Clone)]
pub struct Node {
    // Original UTF-8 followed by the folded spelling only when it differs.
    // Windows component lengths (and even extended paths) fit in u32.
    names: Box<str>,
    original_len: u32,
    pub parent: u32,
    pub children: Box<[u32]>,
    end: u32,
    pub kind: NodeKind,
    pub flags: u8,
    pub alloc: u64,
    pub apparent: u64,
    pub mtime: i64,
    pub ctime: i64,
    pub atime: i64,
}

impl Node {
    pub fn name(&self) -> &str {
        &self.names[..self.original_len as usize]
    }
    pub fn lname(&self) -> &str {
        let tail = &self.names[self.original_len as usize..];
        if tail.is_empty() { &self.names } else { tail }
    }
    fn pack_name(name: Box<str>) -> Box<str> {
        if name.is_ascii() {
            if !name.bytes().any(|b| b.is_ascii_uppercase()) {
                return name;
            }
            let mut both = String::with_capacity(name.len() * 2);
            both.push_str(&name);
            both.push_str(&name);
            both[name.len()..].make_ascii_lowercase();
            return both.into_boxed_str();
        }
        let lower = name.to_lowercase();
        if lower == name.as_ref() {
            name
        } else {
            format!("{name}{lower}").into()
        }
    }
    pub fn is_dir(&self) -> bool {
        self.kind == NodeKind::Dir
    }

    pub fn is_pseudo(&self) -> bool {
        matches!(self.kind, NodeKind::Free | NodeKind::Unknown)
    }

    pub fn is_hidden(&self) -> bool {
        self.flags & F_HIDDEN != 0
    }

    pub fn added(&self) -> i64 {
        self.mtime.max(self.ctime)
    }

    pub fn date(&self, kind: DateKind) -> i64 {
        match kind {
            DateKind::Modified => self.mtime,
            DateKind::Added => self.added(),
            DateKind::Opened => self.atime.max(self.mtime),
        }
    }

    pub fn own_size(&self, mode: SizeMode) -> u64 {
        match mode {
            SizeMode::OnDisk => self.alloc,
            SizeMode::Apparent => self.apparent,
        }
    }
}

#[derive(Clone)]
pub struct Values {
    pub size: Vec<u64>,
    // There cannot be more files than addressable arena nodes.
    pub files: std::sync::Arc<Vec<u32>>,
}

#[derive(Clone)]
pub struct Tree {
    pub nodes: Vec<Node>,
    pub(crate) directories: Vec<u32>,
    pub root: u32,
    pub root_path: PathBuf,
    pub free_id: u32,
    pub unknown_id: u32,
    pub space: Option<FsSpace>,
    pub is_drive_root: bool,
}

impl Tree {
    pub fn from_scan(raw: RawNode, root_path: PathBuf) -> Self {
        Self::from_scan_with_hint(raw, root_path, 4096)
    }

    pub fn from_scan_with_hint(raw: RawNode, root_path: PathBuf, estimated_nodes: usize) -> Self {
        let is_drive_root = is_windows_drive_root(&root_path);
        let space = query_fs_space(&root_path);
        let mut tree = Self {
            nodes: Vec::with_capacity(estimated_nodes.saturating_add(2)),
            directories: Vec::new(),
            root: 0,
            root_path,
            free_id: NONE,
            unknown_id: NONE,
            space,
            is_drive_root,
        };
        let scanned = tree.insert_raw(raw);
        tree.attach_pseudo_nodes(scanned);
        tree.nodes[0].end = tree.nodes.len() as u32;
        if tree.nodes.capacity() - tree.nodes.len() > tree.nodes.len() / 8 {
            tree.nodes.shrink_to_fit();
        }
        tree
    }

    fn insert_raw(&mut self, raw: RawNode) -> u64 {
        // Keep iterators over the existing buffers rather than copying every
        // sibling into a second stack. Preorder makes each subtree contiguous.
        let mut stack = vec![(NONE, vec![raw].into_iter().enumerate())];
        let mut scanned = 0u64;
        while let Some((parent, children)) = stack.last_mut() {
            let parent = *parent;
            let Some((index, cur)) = children.next() else {
                if parent != NONE {
                    self.nodes[parent as usize].end = self.nodes.len() as u32;
                }
                stack.pop();
                continue;
            };
            let id = self.nodes.len() as u32;
            if cur.kind == NodeKind::Dir {
                self.directories.push(id);
            }
            scanned = scanned.saturating_add(cur.alloc);
            self.nodes.push(Node {
                original_len: cur.name.len() as u32,
                names: Node::pack_name(cur.name),
                parent,
                children: vec![0; cur.children.len()].into_boxed_slice(),
                end: id + 1,
                kind: cur.kind,
                flags: cur.flags,
                alloc: cur.alloc,
                apparent: cur.apparent,
                mtime: cur.mtime,
                ctime: cur.ctime,
                atime: cur.atime,
            });
            if parent != NONE {
                self.nodes[parent as usize].children[index] = id;
            }
            if !cur.children.is_empty() {
                stack.push((id, cur.children.into_iter().enumerate()));
            }
        }
        scanned
    }

    fn attach_pseudo_nodes(&mut self, scanned: u64) {
        if !self.is_drive_root {
            return;
        }
        let Some(space) = self.space else { return };
        let unknown = space.used.saturating_sub(scanned);
        let root = self.root;
        self.free_id = self.push_pseudo(root, "<可用空间>", NodeKind::Free, space.avail);
        self.unknown_id = self.push_pseudo(root, "<未知 / 无权限空间>", NodeKind::Unknown, unknown);
        let mut children = std::mem::take(&mut self.nodes[root as usize].children).into_vec();
        children.extend([self.free_id, self.unknown_id]);
        self.nodes[root as usize].children = children.into_boxed_slice();
    }

    fn push_pseudo(&mut self, parent: u32, name: &str, kind: NodeKind, bytes: u64) -> u32 {
        let id = self.nodes.len() as u32;
        self.nodes.push(Node {
            original_len: name.len() as u32,
            names: Node::pack_name(name.into()),
            parent,
            children: Default::default(),
            end: id + 1,
            kind,
            flags: 0,
            alloc: bytes,
            apparent: bytes,
            mtime: 0,
            ctime: 0,
            atime: 0,
        });
        id
    }

    pub fn subtree(&self, start: u32) -> std::ops::Range<u32> {
        start..self.nodes[start as usize].end
    }

    pub fn path_of(&self, id: u32) -> PathBuf {
        if id == self.root {
            return self.root_path.clone();
        }
        let mut parts: Vec<&str> = Vec::new();
        let mut cur = id;
        while cur != NONE && cur != self.root {
            let n = &self.nodes[cur as usize];
            parts.push(n.name());
            cur = n.parent;
        }
        let mut out = self.root_path.clone();
        for seg in parts.into_iter().rev() {
            out.push(seg);
        }
        out
    }

    pub fn chain_label(&self, start: u32, end: u32) -> String {
        if start == end {
            return self.nodes[end as usize].name().to_string();
        }
        let mut parts: Vec<&str> = Vec::new();
        let mut cur = end;
        while cur != NONE {
            parts.push(self.nodes[cur as usize].name());
            if cur == start {
                break;
            }
            cur = self.nodes[cur as usize].parent;
        }
        parts.reverse();
        parts.join(" / ")
    }

    pub fn breadcrumbs(&self, id: u32) -> Vec<(u32, String)> {
        let mut out = Vec::new();
        let mut cur = id;
        while cur != NONE {
            let n = &self.nodes[cur as usize];
            out.push((cur, n.name().to_string()));
            if cur == self.root {
                break;
            }
            cur = n.parent;
        }
        out.reverse();
        out
    }

    pub fn compute_values(
        &self,
        mode: SizeMode,
        filter: &Filter,
        include_free: bool,
        include_unknown: bool,
    ) -> Values {
        let len = self.nodes.len();
        let mut size = vec![0u64; len];
        let mut files = vec![0u32; len];
        let active = filter.is_active();
        // Only path/hidden queries need a forward pass. Each directory frame
        // expires at its exclusive end; no per-file paths or traversal order.
        let contextual = active && (filter.needs_path || filter.needs_hidden);
        let matches = |node: &Node, path: Option<&str>, hidden: bool| {
            filter.matches(&FileProbe {
                lname: node.lname(),
                rel_path: path,
                size: node.own_size(mode),
                mtime: node.mtime,
                ctime: node.ctime,
                atime: node.atime,
                hidden,
            })
        };
        if contextual {
            let mut path = String::new();
            let mut frames = vec![(len, 0, false)];
            for (id, node) in self.nodes.iter().enumerate() {
                while frames.last().unwrap().0 <= id {
                    frames.pop();
                }
                let (_, prefix, parent_hidden) = *frames.last().unwrap();
                let hidden = parent_hidden || node.is_hidden();
                if filter.needs_path && node.parent != NONE {
                    path.truncate(prefix);
                    path.push('/');
                    path.push_str(node.lname());
                }
                if node.is_dir() {
                    frames.push((node.end as usize, path.len(), hidden));
                } else if !node.is_pseudo()
                    && matches(node, filter.needs_path.then_some(path.as_str()), hidden)
                {
                    files[id] = 1;
                    size[id] = node.own_size(mode);
                }
            }
        }
        for (id, node) in self.nodes.iter().enumerate().rev() {
            if !contextual && !node.is_dir() {
                if node.is_pseudo() {
                    if !active
                        && (if node.kind == NodeKind::Free {
                            include_free
                        } else {
                            include_unknown
                        })
                    {
                        size[id] = node.own_size(mode);
                    }
                } else if !active || matches(node, None, node.is_hidden()) {
                    files[id] = 1;
                    size[id] = node.own_size(mode);
                }
            }
            if node.parent != NONE {
                let parent = node.parent as usize;
                size[parent] = size[parent].saturating_add(size[id]);
                files[parent] += files[id];
            }
        }
        Values {
            size,
            files: std::sync::Arc::new(files),
        }
    }

    pub fn zero_out_subtree(&mut self, start: u32) {
        let mut stack = vec![start];
        while let Some(id) = stack.pop() {
            let n = &mut self.nodes[id as usize];
            n.alloc = 0;
            n.apparent = 0;
            stack.extend_from_slice(&n.children);
        }
    }

    /// Finds a node in the arena matching `target` (case-insensitive on Windows).
    pub fn find_node_by_path(&self, target: &Path) -> Option<u32> {
        let norm_target = target
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase();
        let norm_root = self
            .root_path
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase();
        if norm_target == norm_root {
            return Some(self.root);
        }
        let rel = norm_target.strip_prefix(&format!("{norm_root}\\"))?;
        let mut cur = self.root;
        for seg in rel.split('\\').filter(|s| !s.is_empty()) {
            let next = self.nodes[cur as usize]
                .children
                .iter()
                .copied()
                .find(|&c| self.nodes[c as usize].lname() == seg)?;
            cur = next;
        }
        Some(cur)
    }

    pub fn top_largest_files(&self, start: u32, mode: SizeMode, limit: usize) -> Vec<(u32, u64)> {
        self.ranked(start, limit, true, |_, node| {
            (node.kind == NodeKind::File && node.own_size(mode) > 0).then(|| node.own_size(mode))
        })
        .1
    }
    pub fn top_largest_dirs(
        &self,
        start: u32,
        vals: &Values,
        min_bytes: u64,
        limit: usize,
    ) -> Vec<(u32, u64)> {
        self.ranked(start, limit, true, |id, node| {
            let size = vals.size[id as usize];
            (node.is_dir() && id != start && size >= min_bytes).then_some(size)
        })
        .1
    }
    pub fn ranked_files(
        &self,
        start: u32,
        vals: &Values,
        limit: usize,
        descending: bool,
    ) -> (usize, Vec<(u32, u64)>) {
        self.ranked(start, limit, descending, |id, node| {
            let size = vals.size[id as usize];
            (size > 0 && !node.is_dir() && !node.is_pseudo()).then_some(size)
        })
    }

    // O(limit) temporary space even when the scope is an entire drive.
    fn ranked(
        &self,
        start: u32,
        limit: usize,
        descending: bool,
        mut value: impl FnMut(u32, &Node) -> Option<u64>,
    ) -> (usize, Vec<(u32, u64)>) {
        let mut heap = std::collections::BinaryHeap::new();
        let mut count = 0;
        let key = |n: u64| if descending { !n } else { n };
        for id in self.subtree(start) {
            let Some(bytes) = value(id, &self.nodes[id as usize]) else {
                continue;
            };
            count += 1;
            let entry = (key(bytes), id);
            if heap.len() < limit {
                heap.push(entry);
            } else if heap.peek().is_some_and(|worst| entry < *worst) {
                *heap.peek_mut().unwrap() = entry;
            }
        }
        (
            count,
            heap.into_sorted_vec()
                .into_iter()
                .map(|(n, id)| (id, key(n)))
                .collect(),
        )
    }
}

pub fn is_windows_drive_root(path: &Path) -> bool {
    let s = path.to_string_lossy();
    let bytes = s.as_bytes();
    (bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || (bytes.len() == 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/'))
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const TB: f64 = 1024.0 * 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(windows)]
pub fn query_fs_space(path: &Path) -> Option<FsSpace> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free_avail = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    let ok =
        unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free_avail, &mut total, &mut total_free) };
    if ok == 0 || total == 0 {
        return None;
    }
    Some(FsSpace {
        total,
        used: total.saturating_sub(total_free),
        avail: free_avail,
    })
}

#[cfg(not(windows))]
pub fn query_fs_space(_path: &Path) -> Option<FsSpace> {
    None
}

#[cfg(windows)]
pub fn list_windows_drives() -> Vec<DriveInfo> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };

    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_REMOTE: u32 = 4;

    let mask = unsafe { GetLogicalDrives() };
    let mut drives = Vec::new();
    for bit in 0..26u32 {
        if mask & (1 << bit) == 0 {
            continue;
        }
        let letter = (b'A' + bit as u8) as char;
        let root_str = format!("{letter}:\\");
        let root = PathBuf::from(&root_str);
        let wide: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
        let dtype = unsafe { GetDriveTypeW(wide.as_ptr()) };
        if !matches!(dtype, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_REMOTE) {
            continue;
        }
        let Some(space) = query_fs_space(&root) else {
            continue;
        };

        let mut vol_name = [0u16; 261];
        let mut fs_name = [0u16; 64];
        let mut serial = 0u32;
        let mut max_comp = 0u32;
        let mut flags = 0u32;
        let ok = unsafe {
            GetVolumeInformationW(
                wide.as_ptr(),
                vol_name.as_mut_ptr(),
                vol_name.len() as u32,
                &mut serial,
                &mut max_comp,
                &mut flags,
                fs_name.as_mut_ptr(),
                fs_name.len() as u32,
            )
        };
        let label = if ok != 0 {
            let end = vol_name.iter().position(|&c| c == 0).unwrap_or(0);
            String::from_utf16_lossy(&vol_name[..end])
        } else {
            String::new()
        };
        let fs = if ok != 0 {
            let end = fs_name.iter().position(|&c| c == 0).unwrap_or(0);
            String::from_utf16_lossy(&fs_name[..end])
        } else {
            String::new()
        };

        drives.push(DriveInfo {
            letter,
            root,
            label,
            fs_name: fs,
            total: space.total,
            used: space.used,
            avail: space.avail,
        });
    }
    drives
}

#[cfg(not(windows))]
pub fn list_windows_drives() -> Vec<DriveInfo> {
    Vec::new()
}

#[cfg(windows)]
pub fn open_in_explorer(path: &Path) -> std::io::Result<()> {
    let target = path.to_path_buf();
    std::thread::Builder::new()
        .name("spacecleaner-explorer".into())
        .spawn(move || {
            use std::process::Command;
            if target.is_dir() {
                let _ = Command::new("explorer.exe").arg(&target).spawn();
            } else {
                let _ = Command::new("explorer.exe")
                    .arg(format!("/select,{}", target.display()))
                    .spawn();
            }
        })
        .map(|_| ())
}

#[cfg(not(windows))]
pub fn open_in_explorer(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(windows)]
pub fn open_file_default(path: &Path) -> std::io::Result<()> {
    let target = path.to_path_buf();
    std::thread::Builder::new()
        .name("spacecleaner-open".into())
        .spawn(move || {
            use std::os::windows::ffi::OsStrExt;
            use std::ptr::{null, null_mut};
            use windows_sys::Win32::System::Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            };
            use windows_sys::Win32::UI::Shell::ShellExecuteW;
            use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

            let hr = unsafe {
                CoInitializeEx(
                    null(),
                    (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
                )
            };
            let com_inited = hr >= 0;

            let verb: Vec<u16> = "open\0".encode_utf16().collect();
            let file: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
            unsafe {
                ShellExecuteW(
                    null_mut(),
                    verb.as_ptr(),
                    file.as_ptr(),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                );
            }

            if com_inited {
                unsafe { CoUninitialize() };
            }
        })
        .map(|_| ())
}

#[cfg(not(windows))]
pub fn open_file_default(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(windows)]
pub fn show_file_properties(path: &Path) -> std::io::Result<()> {
    let target = path.to_path_buf();
    std::thread::Builder::new()
        .name("spacecleaner-props".into())
        .spawn(move || {
            use std::mem::{size_of, zeroed};
            use std::os::windows::ffi::OsStrExt;
            use std::ptr::{null, null_mut};
            use std::time::{Duration, Instant};
            use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
            use windows_sys::Win32::System::Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            };
            use windows_sys::Win32::System::Threading::GetCurrentThreadId;
            use windows_sys::Win32::UI::Shell::{
                SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW,
            };
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, EnumThreadWindows, IsWindowVisible, MSG, PM_REMOVE, PeekMessageW,
                SW_SHOWNORMAL, TranslateMessage,
            };

            const WM_QUIT: u32 = 0x0012;

            unsafe extern "system" fn check_visible_wnd(hwnd: HWND, lparam: LPARAM) -> BOOL {
                let found = unsafe { &mut *(lparam as *mut bool) };
                if unsafe { IsWindowVisible(hwnd) } != 0 {
                    *found = true;
                    return 0;
                }
                1
            }

            let hr = unsafe {
                CoInitializeEx(
                    null(),
                    (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
                )
            };
            let com_inited = hr >= 0;

            let verb: Vec<u16> = "properties\0".encode_utf16().collect();
            let file: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
            let mut info: SHELLEXECUTEINFOW = unsafe { zeroed() };
            info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_INVOKEIDLIST;
            info.hwnd = null_mut();
            info.lpVerb = verb.as_ptr();
            info.lpFile = file.as_ptr();
            info.lpParameters = null();
            info.lpDirectory = null();
            info.nShow = SW_SHOWNORMAL;

            let ok = unsafe { ShellExecuteExW(&mut info) };
            if ok != 0 {
                // Pump Win32 messages on this isolated COM STA thread while any
                // thread-owned property dialog window remains open, preventing WndProc
                // re-entrancy crashes on GPUI's main thread.
                let tid = unsafe { GetCurrentThreadId() };
                let started = Instant::now();
                let mut seen_visible = false;
                let mut msg: MSG = unsafe { zeroed() };
                loop {
                    let mut quit = false;
                    while unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                        if msg.message == WM_QUIT {
                            quit = true;
                            break;
                        }
                        unsafe {
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                    if quit {
                        break;
                    }
                    let mut has_visible = false;
                    unsafe {
                        EnumThreadWindows(
                            tid,
                            Some(check_visible_wnd),
                            (&mut has_visible as *mut bool) as LPARAM,
                        );
                    }
                    if has_visible {
                        seen_visible = true;
                    } else if seen_visible || started.elapsed() > Duration::from_secs(3) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }

            if com_inited {
                unsafe { CoUninitialize() };
            }
        })
        .map(|_| ())
}

#[cfg(not(windows))]
pub fn show_file_properties(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_file(name: &str, alloc: u64, mtime: i64) -> RawNode {
        RawNode {
            name: name.into(),
            kind: NodeKind::File,
            alloc,
            apparent: alloc,
            mtime,
            ctime: mtime,
            atime: mtime,
            flags: 0,
            children: Vec::new(),
        }
    }

    #[test]
    fn contextual_filter_restores_siblings_and_preserves_utf8_and_rank_order() {
        let folder = |name: &str, flags, children| RawNode {
            kind: NodeKind::Dir,
            flags,
            children,
            ..mk_file(name, 0, 0)
        };
        let raw = folder(
            "root",
            0,
            vec![
                folder(
                    "隐藏",
                    F_HIDDEN,
                    vec![folder(
                        "CaChe",
                        0,
                        vec![
                            mk_file("İ.TXT", 9, 1),
                            mk_file("日志.txt", 9, 1),
                            mk_file("empty", 0, 1),
                        ],
                    )],
                ),
                folder("Cache", 0, vec![mk_file("normal.txt", 99, 1)]),
                mk_file("outside", 5, 1),
            ],
        );
        let tree = Tree::from_scan(raw, r"D:\nonexistent_example".into());
        assert_eq!(tree.subtree(1), 1..6);
        assert_eq!(tree.subtree(6), 6..8);
        assert_eq!(tree.nodes[3].name(), "İ.TXT");
        assert_eq!(tree.nodes[3].lname(), "i\u{307}.txt");
        let hidden = tree.compute_values(
            SizeMode::OnDisk,
            &Filter::parse("hidden;*/cache/*.txt", 0),
            false,
            false,
        );
        assert_eq!((hidden.files[0], hidden.size[0]), (2, 18));
        assert_eq!(hidden.files[6], 0);
        let all = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        assert_eq!(
            tree.ranked_files(0, &all, 2, true),
            (4, vec![(7, 99), (3, 9)])
        );
        assert_eq!(
            tree.ranked_files(0, &all, 2, false),
            (4, vec![(8, 5), (3, 9)])
        );
        assert_eq!(tree.ranked_files(1, &all, 0, true), (2, vec![]));
        assert_eq!(
            tree.top_largest_files(1, SizeMode::OnDisk, 4),
            [(3, 9), (4, 9)]
        );
    }

    #[test]
    fn tree_aggregation_and_filter() {
        let raw = RawNode {
            name: "root".into(),
            kind: NodeKind::Dir,
            alloc: 0,
            apparent: 0,
            mtime: 100,
            ctime: 100,
            atime: 100,
            flags: 0,
            children: vec![
                mk_file("big.dmp", 500 * 1024 * 1024, 200),
                RawNode {
                    name: "cache".into(),
                    kind: NodeKind::Dir,
                    alloc: 0,
                    apparent: 0,
                    mtime: 150,
                    ctime: 150,
                    atime: 150,
                    flags: 0,
                    children: vec![mk_file("a.log", 20 * 1024 * 1024, 150)],
                },
            ],
        };
        let tree = Tree::from_scan(raw, PathBuf::from(r"D:\test_virtual_nonexistent"));
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        assert_eq!(vals.size[tree.root as usize], 520 * 1024 * 1024);
        assert_eq!(vals.files[tree.root as usize], 2);

        let f = Filter::parse("*.dmp;>100mb", 1000);
        assert!(f.error.is_none());
        let fvals = tree.compute_values(SizeMode::OnDisk, &f, false, false);
        assert_eq!(fvals.size[tree.root as usize], 500 * 1024 * 1024);
        assert_eq!(fvals.files[tree.root as usize], 1);
    }

    #[test]
    fn windows_drive_root_detection() {
        assert!(is_windows_drive_root(Path::new(r"C:\")));
        assert!(is_windows_drive_root(Path::new("D:")));
        assert!(!is_windows_drive_root(Path::new(r"C:\Users")));
    }

    #[test]
    fn find_node_by_path_case_insensitive() {
        let raw = RawNode {
            name: r"D:\".into(),
            kind: NodeKind::Dir,
            alloc: 0,
            apparent: 0,
            mtime: 100,
            ctime: 100,
            atime: 100,
            flags: 0,
            children: vec![RawNode {
                name: "Cache".into(),
                kind: NodeKind::Dir,
                alloc: 0,
                apparent: 0,
                mtime: 100,
                ctime: 100,
                atime: 100,
                flags: 0,
                children: vec![mk_file("Temp.log", 1024, 100)],
            }],
        };
        let tree = Tree::from_scan(raw, PathBuf::from(r"D:\"));
        assert_eq!(tree.find_node_by_path(Path::new(r"d:\")), Some(tree.root));
        let found = tree.find_node_by_path(Path::new(r"d:\cache\temp.log"));
        assert!(found.is_some());
        assert_eq!(tree.nodes[found.unwrap() as usize].name(), "Temp.log");
        assert!(tree.find_node_by_path(Path::new(r"C:\other")).is_none());
    }
}
