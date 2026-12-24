//! Embedded, read-only software inventory. See `knowledge/README.md` for the rule format.
//! An inventory hit is never a cleanup permission; callers must use `rules::classify_path`.

use crate::rules::{RiskTier, RuleMatch, checked_target};
use serde::Deserialize;
use space_core::model::{NONE, Tree, Values};
use std::collections::{BTreeSet, HashMap};
use std::{path::Path, sync::LazyLock};
pub mod locations;

const SOURCES: &[&str] = &[
    include_str!("../knowledge/windows.json"),
    include_str!("../knowledge/browsers.json"),
    include_str!("../knowledge/development.json"),
    include_str!("../knowledge/communication.json"),
    include_str!("../knowledge/games.json"),
];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Category {
    category: String,
    entries: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub software: String,
    #[serde(skip)]
    pub category: String,
    pub description: String,
    pub side_effect: String,
    pub regenerable: bool,
    pub related_processes: Vec<String>,
    paths: Vec<String>,
    cleanup: Option<Cleanup>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cleanup {
    tier: RiskTier,
    title: String,
    action: String,
    #[serde(default)]
    root_only: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SoftwareUsage {
    pub software: String,
    pub bytes: u64,
    /// Only Tier0Safe scopes, excluding protected or inaccessible subtrees.
    pub low_risk_bytes: u64,
    /// Topmost node IDs in this scan for the software, not deletion targets.
    pub roots: Vec<u32>,
}

#[derive(Default)]
struct Branch {
    children: HashMap<String, Branch>,
    entry: Option<usize>,
}

impl Branch {
    fn insert(&mut self, path: &str, entry: usize) {
        let mut node = self;
        for part in path.split('\\') {
            node = node.children.entry(part.to_owned()).or_default();
        }
        node.entry.get_or_insert(entry);
    }

    fn child(&self, name: &str) -> Option<&Self> {
        if name != "{profile}"
            && let Some(literal) = self.children.get(name)
        {
            return Some(literal);
        }
        if let Some(user) = self.children.get("{user}") {
            return Some(user);
        }
        let profile = self.children.get("{profile}")?;
        (name == "default"
            || name == "guest profile"
            || name
                .strip_prefix("profile ")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
        .then_some(profile)
    }
}

// Paths in the first trie start just after the drive. Machine-specific roots use
// the second trie. Redirected environment paths are inventory-only, even if a
// variable points to a project, a volume root, or another application's files.
#[derive(Default)]
struct Catalog {
    entries: Vec<Entry>,
    any_drive: Branch,
    system: Branch,
    redirected: Branch,
}

pub(crate) fn valid_component(part: &str) -> bool {
    !part.is_empty()
        && !part.ends_with(['.', ' '])
        && !part.contains([':', '\0', '/', '\\', '<', '>', '"', '|', '?', '*'])
}

fn drive(path: &str) -> bool {
    path.len() == 2 && path.as_bytes()[0].is_ascii_alphabetic() && path.ends_with(':')
}

fn normalize(s: &str) -> String {
    s.replace('/', "\\").to_lowercase()
}

impl Catalog {
    fn load(env: impl Fn(&str) -> Option<String>) -> Self {
        let mut catalog = Self::default();
        let system = env("SystemDrive")
            .map(|s| normalize(&s).trim_end_matches('\\').to_owned())
            .filter(|s| drive(s))
            .unwrap_or_else(|| "c:".to_owned());
        for source in SOURCES {
            let category: Category =
                serde_json::from_str(source).expect("invalid embedded catalog");
            for mut entry in category.entries {
                entry.category.clone_from(&category.category);
                let id = catalog.entries.len();
                for template in &entry.paths {
                    let (anchor, suffix) = template.split_once('/').unwrap_or((template, ""));
                    let suffix = normalize(suffix);
                    let suffix = if suffix.is_empty() {
                        suffix
                    } else {
                        format!("\\{suffix}")
                    };
                    let standard = match anchor {
                        "%USERPROFILE%" => Some(r"users\{user}"),
                        "%LOCALAPPDATA%" => Some(r"users\{user}\appdata\local"),
                        "%APPDATA%" => Some(r"users\{user}\appdata\roaming"),
                        "%DRIVE%" => {
                            catalog
                                .any_drive
                                .insert(suffix.trim_start_matches('\\'), id);
                            continue;
                        }
                        "%SystemDrive%" => {
                            catalog.system.insert(&format!("{system}{suffix}"), id);
                            continue;
                        }
                        "%SystemRoot%"
                        | "%ProgramData%"
                        | "%ProgramFiles%"
                        | "%ProgramFiles(x86)%" => {
                            let dir = match anchor {
                                "%SystemRoot%" => "windows",
                                "%ProgramData%" => "programdata",
                                "%ProgramFiles%" => "program files",
                                _ => "program files (x86)",
                            };
                            catalog
                                .system
                                .insert(&format!(r"{system}\{dir}{suffix}"), id);
                            None
                        }
                        _ => None,
                    };
                    if let Some(base) = standard {
                        catalog.any_drive.insert(&format!("{base}{suffix}"), id);
                    }
                    if let Some(value) = env(anchor.trim_matches('%')) {
                        let path = normalize(&value);
                        let path = path.trim_end_matches('\\');
                        if let Some((disk, rest)) = path.split_once('\\')
                            && drive(disk)
                            && rest.split('\\').all(valid_component)
                        {
                            catalog.redirected.insert(&format!("{path}{suffix}"), id);
                        }
                    }
                }
                catalog.entries.push(entry);
            }
        }
        catalog
    }

    fn lookup(&self, lower: &str) -> Option<Cursor<'_>> {
        let path = lower.strip_prefix(r"\\?\").unwrap_or(lower);
        let (disk, rest) = path.split_once(['\\', '/'])?;
        if !drive(disk) {
            return None;
        }
        let mut cursor = Cursor {
            catalog: self,
            any_drive: Some(&self.any_drive),
            system: self.system.child(disk),
            redirected: self.redirected.child(disk),
            entry: None,
            actionable: false,
        };
        for name in rest.split(['\\', '/']).filter(|s| !s.is_empty()) {
            if !valid_component(name) {
                return None;
            }
            cursor = cursor.child(name);
        }
        Some(cursor)
    }
}

static CATALOG: LazyLock<Catalog> =
    LazyLock::new(|| Catalog::load(|name| std::env::var(name).ok()));

/// A component-wise longest-prefix match. Tree scans carry this small state down
/// directory edges using the arena's existing lowercase names.
#[derive(Clone, Copy)]
pub(crate) struct Cursor<'a> {
    catalog: &'a Catalog,
    any_drive: Option<&'a Branch>,
    system: Option<&'a Branch>,
    redirected: Option<&'a Branch>,
    entry: Option<&'a Entry>,
    actionable: bool,
}

impl<'a> Cursor<'a> {
    pub(crate) fn child(mut self, name: &str) -> Self {
        self.any_drive = self.any_drive.and_then(|b| b.child(name));
        self.system = self.system.and_then(|b| b.child(name));
        self.redirected = self.redirected.and_then(|b| b.child(name));
        let standard = self
            .any_drive
            .and_then(|b| b.entry)
            .or_else(|| self.system.and_then(|b| b.entry));
        if let Some(id) = standard.or_else(|| self.redirected.and_then(|b| b.entry)) {
            let entry = &self.catalog.entries[id];
            self.entry = Some(entry);
            // An explicitly redirected descendant may contain another owner's
            // data. Don't offer the enclosing directory as one cleanup job.
            self.actionable = standard.is_some()
                && entry.cleanup.is_some()
                && self
                    .redirected
                    .is_none_or(|b| b.children.is_empty() && b.entry == standard);
        } else if self.actionable {
            self.actionable = !self.root_only();
        }
        self
    }

    fn has_children(&self) -> bool {
        [self.any_drive, self.system, self.redirected]
            .into_iter()
            .flatten()
            .any(|b| !b.children.is_empty())
    }

    pub(crate) fn actionable(&self) -> bool {
        self.actionable
    }

    pub(crate) fn root_only(&self) -> bool {
        self.entry
            .and_then(|e| e.cleanup.as_ref())
            .is_some_and(|c| c.root_only)
    }

    pub(crate) fn is_scope_root(&self) -> bool {
        [self.any_drive, self.system, self.redirected]
            .into_iter()
            .flatten()
            .any(|b| b.entry.is_some())
    }
}

pub(crate) fn cursor(path: &Path) -> Option<Cursor<'static>> {
    CATALOG.lookup(&path.to_str()?.to_lowercase())
}

/// Returns the most specific owner, including protected and read-only scopes.
pub fn identify(path: &Path) -> Option<&'static Entry> {
    cursor(path)?.entry
}

/// Stable, distinct names, including software with no cleanup rules or scan hits.
pub fn software_names() -> Vec<String> {
    CATALOG
        .entries
        .iter()
        .map(|entry| entry.software.as_str())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(str::to_owned)
        .collect()
}

pub(crate) fn development_tool(software: &str, path: &Path) -> bool {
    CATALOG
        .entries
        .iter()
        .any(|entry| entry.category == "开发工具" && entry.software.eq_ignore_ascii_case(software))
        || identify(path).is_some_and(|entry| entry.category == "开发工具")
}

// Both the arena and planner supply lowercase names. Match whole components or
// delimited words (e.g. models--owner--repo), not ordinary cache names.
fn model_directory(name: &str) -> bool {
    let name = name.trim_start_matches('.');
    matches!(
        name,
        "optguideondevicemodel"
            | "hugging face"
            | "hugging-face"
            | "huggingface"
            | "ollama"
            | "lm studio"
            | "lm-studio"
            | "lmstudio"
            | "modelscope"
            | "comfyui"
            | "stable diffusion"
            | "gpt4all"
            | "llama.cpp"
            | "whisper"
            | "diffusers"
            | "transformers"
    ) || name.starts_with("stable-diffusion")
        || name.starts_with("comfyui_")
        || name.contains("模型")
        || name.contains("权重")
        || name.split([' ', '-', '_', '.']).any(|word| {
            matches!(
                word,
                "model" | "models" | "weight" | "weights" | "checkpoint" | "checkpoints"
            )
        })
}

fn model_file(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    match ext {
        "gguf" | "ggml" | "safetensors" | "ckpt" | "pt" | "pth" | "onnx" | "onnx_data"
        | "tflite" | "keras" | "h5" | "mlmodel" | "caffemodel" | "pdparams" | "weights"
        | "model" | "ort" | "rknn" => true,
        // Generic binary caches are common. Require a model-specific basename.
        "bin" | "pb" => model_directory(stem) || stem.starts_with("ggml"),
        _ => false,
    }
}

pub(crate) fn model_target(path: &Path, software: &str) -> bool {
    model_directory(&software.trim().to_lowercase())
        || path
            .iter()
            .filter_map(|part| part.to_str())
            .any(model_directory)
        || path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(model_file)
}

/// Mark model files/directories and their enclosing cleanup scopes, even when
/// the model itself is too small or otherwise ineligible to be a candidate.
pub fn model_nodes(tree: &Tree) -> Vec<bool> {
    let mut marked = vec![false; tree.nodes.len()];
    // Parents precede children in the arena. Propagate once per edge without
    // constructing a full path or walking up the tree for each model file.
    for (id, node) in tree.nodes.iter().enumerate().rev() {
        if node.is_pseudo() {
            continue;
        }
        if !marked[id] {
            marked[id] = if node.is_dir() {
                model_directory(node.lname())
            } else {
                model_file(node.lname())
            };
        }
        if marked[id] && node.parent != NONE {
            marked[node.parent as usize] = true;
        }
    }
    marked
}

pub(crate) fn related_processes() -> impl Iterator<Item = &'static str> {
    CATALOG
        .entries
        .iter()
        .flat_map(|entry| entry.related_processes.iter().map(String::as_str))
}

/// Only `rules::classify_path` applies the mandatory redline check.
pub(crate) fn cleanup_rule(lower: &str) -> Option<RuleMatch> {
    let hit = CATALOG.lookup(lower)?;
    if !hit.actionable {
        return None;
    }
    let entry = hit.entry?;
    let cleanup = entry.cleanup.as_ref()?;
    Some(RuleMatch {
        tier: cleanup.tier,
        title: &cleanup.title,
        side_effect: &entry.side_effect,
        recommended_action: &cleanup.action,
    })
}

/// Attribute `Values` totals once at each ownership boundary. Unrelated branches
/// (including whole project and game trees) stop as soon as the trie runs out.
pub fn summarize(tree: &Tree, vals: &Values, root: u32) -> Vec<SoftwareUsage> {
    if root as usize >= tree.nodes.len() || vals.size.len() != tree.nodes.len() {
        return Vec::new();
    }
    let Some(start) = cursor(&tree.path_of(root)) else {
        return Vec::new();
    };
    let mut usage: HashMap<&str, SoftwareUsage> = HashMap::new();
    let mut stack = vec![(root, start, None)];
    while let Some((id, hit, parent)) = stack.pop() {
        let node = &tree.nodes[id as usize];
        let bytes = vals.size[id as usize];
        if bytes == 0 || node.is_pseudo() {
            continue;
        }
        let owner = hit.entry.map(|e| e.software.as_str());
        if let Some(name) = owner {
            if parent != owner
                && let Some(previous) = parent
            {
                let outer = usage.get_mut(previous).unwrap();
                outer.bytes = outer.bytes.saturating_sub(bytes);
            }
            let item = usage.entry(name).or_insert_with(|| SoftwareUsage {
                software: name.to_owned(),
                ..Default::default()
            });
            if parent != owner {
                item.bytes = item.bytes.saturating_add(bytes);
                item.roots.push(id);
            }
            if hit.actionable
                && hit
                    .entry
                    .and_then(|e| e.cleanup.as_ref())
                    .is_some_and(|c| c.tier == RiskTier::Tier0Safe)
                && checked_target(tree, id).is_some()
            {
                item.low_risk_bytes = item.low_risk_bytes.saturating_add(bytes);
                continue;
            }
        }
        if hit.has_children() {
            for &child in &node.children {
                let n = &tree.nodes[child as usize];
                if n.is_dir() && valid_component(n.lname()) {
                    let next = hit.child(n.lname());
                    if next.entry.is_some() || next.has_children() {
                        stack.push((child, next, owner));
                    }
                }
            }
        }
    }
    let mut result: Vec<_> = usage.into_values().filter(|u| u.bytes > 0).collect();
    result.sort_unstable_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then_with(|| a.software.cmp(&b.software))
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{check_hard_redline, classify_path, quick_scan_tree};
    use space_core::{
        filter::Filter,
        model::{NodeKind, SizeMode},
        scan::RawNode,
    };
    use std::collections::HashSet;

    const CHROMIUM_BROWSERS: &[&str] = &[
        "Google/Chrome",
        "Microsoft/Edge",
        "BraveSoftware/Brave-Browser",
        "Chromium",
        "Vivaldi",
    ];
    const PREVIEW_BROWSERS: &[&str] = &[
        "Google/Chrome Beta",
        "Google/Chrome Dev",
        "Google/Chrome SxS",
        "Microsoft/Edge Beta",
        "Microsoft/Edge Dev",
        "Microsoft/Edge SxS",
    ];
    const EDITORS: &[&str] = &["Code", "Code - Insiders", "Cursor", "Windsurf"];
    const RENDER_CACHES: &[&str] = &[
        "GPUCache",
        "Code Cache",
        "DawnGraphiteCache",
        "DawnWebGPUCache",
    ];

    // Review the full template, not just a leaf like GPUCache. The browser's
    // global GPU caches and each profile's rendering caches have different roots.
    fn reviewed_web_caches() -> HashMap<String, RiskTier> {
        use RiskTier::{Tier0Safe, Tier1Caution};
        let mut reviewed = HashMap::new();
        for browser in CHROMIUM_BROWSERS.iter().chain(PREVIEW_BROWSERS) {
            let root = format!("%LOCALAPPDATA%/{browser}/User Data");
            reviewed.insert(format!("{root}/{{profile}}/Cache/Cache_Data"), Tier0Safe);
        }
        for browser in CHROMIUM_BROWSERS {
            let root = format!("%LOCALAPPDATA%/{browser}/User Data");
            for leaf in ["ShaderCache", "GrShaderCache", "GraphiteDawnCache"] {
                reviewed.insert(format!("{root}/{leaf}"), Tier1Caution);
            }
            for leaf in RENDER_CACHES {
                reviewed.insert(format!("{root}/{{profile}}/{leaf}"), Tier1Caution);
            }
        }
        for app in EDITORS {
            reviewed.insert(format!("%APPDATA%/{app}/Cache/Cache_Data"), Tier0Safe);
            reviewed.insert(format!("%APPDATA%/{app}/CachedData"), Tier1Caution);
        }
        for app in EDITORS.iter().copied().chain(["discord", "Slack"]) {
            for leaf in RENDER_CACHES {
                reviewed.insert(format!("%APPDATA%/{app}/{leaf}"), Tier1Caution);
            }
        }
        reviewed
    }

    #[test]
    fn catalog_has_unique_paths_and_no_new_cleanup_permissions() {
        let mut paths = HashSet::new();
        let mut web_caches = reviewed_web_caches();
        for entry in &CATALOG.entries {
            assert!(!entry.paths.is_empty());
            assert!(!entry.software.is_empty() && !entry.category.is_empty());
            assert!(!entry.side_effect.is_empty() && !entry.description.is_empty());
            for path in &entry.paths {
                assert!(paths.insert(path.to_lowercase()), "duplicate: {path}");
                let mut components = path.split('/');
                let anchor = components.next().unwrap();
                assert!(anchor.starts_with('%') && anchor.ends_with('%'));
                assert!(components.all(valid_component), "{path}");
                let Some(cleanup) = &entry.cleanup else {
                    continue;
                };
                // A new class of deletion targets needs explicit review, even
                // when its data is considered regenerable by the author.
                let expected = match path.as_str() {
                    "%SystemRoot%/LiveKernelReports"
                    | "%SystemRoot%/Minidump"
                    | "%SystemRoot%/SoftwareDistribution/Download"
                    | "%SystemRoot%/Temp"
                    | "%LOCALAPPDATA%/CrashDumps"
                    | "%LOCALAPPDATA%/D3DSCache"
                    | "%LOCALAPPDATA%/NVIDIA/DXCache"
                    | "%LOCALAPPDATA%/NVIDIA/GLCache"
                    | "%USERPROFILE%/AppData/LocalLow/NVIDIA/DXCache"
                    | "%USERPROFILE%/AppData/LocalLow/NVIDIA/PerDriverVersion/DXCache"
                    | "%APPDATA%/NVIDIA/ComputeCache"
                    | "%LOCALAPPDATA%/AMD/DxCache"
                    | "%LOCALAPPDATA%/AMD/DxcCache"
                    | "%LOCALAPPDATA%/AMD/GLCache"
                    | "%LOCALAPPDATA%/AMD/VkCache"
                    | "%USERPROFILE%/AppData/LocalLow/AMD/DxCache"
                    | "%USERPROFILE%/AppData/LocalLow/Intel/ShaderCache"
                    | "%LOCALAPPDATA%/Mozilla/sccache/cache"
                    | "%LOCALAPPDATA%/Opera Software/Opera Stable/Cache/Cache_Data"
                    | "%LOCALAPPDATA%/Opera Software/Opera Stable/Default/Cache/Cache_Data"
                    | "%LOCALAPPDATA%/Opera Software/Opera GX Stable/Cache/Cache_Data"
                    | "%LOCALAPPDATA%/Opera Software/Opera GX Stable/Default/Cache/Cache_Data"
                    | "%LOCALAPPDATA%/Steam/htmlcache/Cache/Cache_Data"
                    | "%LOCALAPPDATA%/Temp"
                    | "%LOCALAPPDATA%/pip/Cache"
                    | "%LOCALAPPDATA%/npm-cache"
                    | "%APPDATA%/npm-cache"
                    | "%LOCALAPPDATA%/electron/Cache" => RiskTier::Tier0Safe,
                    "%USERPROFILE%/.gradle/caches"
                    | "%USERPROFILE%/.cargo/registry"
                    | "%USERPROFILE%/.nuget/packages"
                    | "%LOCALAPPDATA%/ms-playwright" => RiskTier::Tier2Confirm,
                    "%SystemDrive%/$WinREAgent"
                    | "%DRIVE%/SteamLibrary/steamapps/shadercache"
                    | "%DRIVE%/Steam/steamapps/shadercache"
                    | "%ProgramFiles(x86)%/Steam/steamapps/shadercache"
                    | "%ProgramFiles%/Steam/steamapps/shadercache"
                    | "%LOCALAPPDATA%/Steam/htmlcache/GPUCache"
                    | "%LOCALAPPDATA%/Steam/htmlcache/Code Cache"
                    | "%LOCALAPPDATA%/UnrealEngine/Common/DerivedDataCache"
                    | "%APPDATA%/Microsoft/Teams/GPUCache"
                    | "%APPDATA%/Microsoft/Teams/Code Cache"
                    | "%LOCALAPPDATA%/Google/Chrome/User Data/OptGuideOnDeviceModel" => {
                        RiskTier::Tier1Caution
                    }
                    "%GRADLE_USER_HOME%/caches"
                    | "%CARGO_HOME%/registry"
                    | "%PIP_CACHE_DIR%"
                    | "%NPM_CONFIG_CACHE%"
                    | "%ELECTRON_CACHE%"
                    | "%NUGET_PACKAGES%"
                    | "%PLAYWRIGHT_BROWSERS_PATH%" => continue, // inventory only
                    _ => web_caches
                        .remove(path)
                        .unwrap_or_else(|| panic!("unreviewed cleanup scope: {path}")),
                };
                assert_eq!(cleanup.tier, expected, "{path}");
            }
        }
        assert!(web_caches.is_empty(), "missing web caches: {web_caches:?}");
    }

    #[test]
    fn web_cache_authority_stops_at_exact_profile_data_boundaries() {
        for browser in CHROMIUM_BROWSERS.iter().chain(PREVIEW_BROWSERS) {
            let root = format!("D:/Users/Ann/AppData/Local/{browser}/User Data");
            assert_eq!(
                classify_path(Path::new(&format!("{root}/Profile 3/Cache/Cache_Data")))
                    .unwrap()
                    .tier,
                RiskTier::Tier0Safe
            );
            for tail in [
                "Default/Cache",
                "Default/Cache/Cache_Data_old",
                "Profile abc/Cache/Cache_Data",
                "Default/Cache/Downloads",
                "Default/Downloads/Cache/Cache_Data",
                "Default/Extensions/id/Code Cache",
                "Default/IndexedDB",
                "Default/Local Storage",
                "Default/GraphiteDawnCache",
                "DawnGraphiteCache",
                "Default/Network/Cookies",
                "Default/Service Worker/CacheStorage",
            ] {
                assert!(classify_path(Path::new(&format!("{root}/{tail}"))).is_none());
            }
        }
        for path in [r"D:\cash", r"D:\cache\Cache_Data", r"D:\games\D3DSCache"] {
            assert!(classify_path(Path::new(path)).is_none());
        }
    }

    #[test]
    fn electron_cache_rules_exclude_user_content_and_chat_resources() {
        for app in EDITORS
            .iter()
            .copied()
            .chain(["discord", "Slack", "Microsoft/Teams"])
        {
            let root = format!("D:/Users/Ann/AppData/Roaming/{app}");
            let http = format!("{root}/Cache/Cache_Data/data_1");
            assert_eq!(
                classify_path(Path::new(&http)).map(|m| m.tier),
                EDITORS.contains(&app).then_some(RiskTier::Tier0Safe),
                "{http}"
            );
            for tail in [
                "Cache",
                "Cache/Cache_Data.old",
                "CachedExtensions",
                "CachedExtensionVSIXs",
                "Backups",
                "User/History",
                "User/workspaceStorage",
                "User/globalStorage/Code Cache",
                "Local Storage/leveldb",
                "Service Worker/CacheStorage",
                "Partitions/team/GPUCache",
                "IndexedDB",
                "Network/Cookies",
                "Downloads",
            ] {
                let path = format!("{root}/{tail}");
                assert!(classify_path(Path::new(&path)).is_none(), "{path}");
            }
        }
    }

    #[test]
    fn gpu_and_build_cache_rules_require_specific_user_directories() {
        use RiskTier::{Tier0Safe, Tier1Caution};
        for (tail, owner, tier) in [
            ("Local/NVIDIA/GLCache", "NVIDIA", Tier0Safe),
            (
                "LocalLow/NVIDIA/PerDriverVersion/DXCache",
                "NVIDIA",
                Tier0Safe,
            ),
            ("Roaming/NVIDIA/ComputeCache", "NVIDIA", Tier0Safe),
            ("Local/AMD/VkCache", "AMD", Tier0Safe),
            ("LocalLow/Intel/ShaderCache", "Intel Graphics", Tier0Safe),
            ("Local/Mozilla/sccache/cache", "sccache", Tier0Safe),
            (
                "Local/UnrealEngine/Common/DerivedDataCache",
                "Unreal Engine",
                Tier1Caution,
            ),
        ] {
            let path = format!("E:/Users/张三/AppData/{tail}/ab/file.bin");
            let entry = identify(Path::new(&path)).unwrap();
            assert_eq!(entry.software, owner);
            assert!(entry.regenerable);
            assert_eq!(classify_path(Path::new(&path)).unwrap().tier, tier);
        }
        for path in [
            "C:/ProgramData/NVIDIA Corporation/NV_Cache",
            "D:/Users/Ann/AppData/Local/NVIDIA",
            "D:/Users/Ann/AppData/Local/NVIDIA/DXCache.old",
            "D:/Users/Ann/AppData/LocalLow/NVIDIA/PerDriverVersion",
            "D:/Users/Ann/AppData/Local/AMD/InstallCache",
            "D:/Users/Ann/AppData/Local/Intel/ShaderCache",
            "D:/Users/Ann/AppData/Local/Mozilla/sccache/config",
            "D:/Users/Ann/AppData/Local/Steam/htmlcache/Local Storage",
            "D:/Users/Ann/AppData/Local/Steam/htmlcache/Service Worker/CacheStorage",
            "D:/Users/Ann/AppData/Local/UnrealEngine/Common/Zen/Data",
            "D:/Users/Ann/AppData/Local/go-build/fuzz",
            "D:/Users/Ann/go/pkg/mod",
            "D:/Users/Ann/Projects/UnrealEngine/Common/DerivedDataCache",
            "D:/Backup/Users/Ann/AppData/Local/NVIDIA/DXCache",
        ] {
            assert!(classify_path(Path::new(path)).is_none(), "{path}");
        }
    }

    #[test]
    fn multiple_users_and_profiles_are_component_bounded() {
        for (user, profile) in [
            ("张三", "Default"),
            ("alice", "Profile 12"),
            ("BOB", "Guest Profile"),
        ] {
            let path = format!(
                "E:/Users/{user}/AppData/LOCAL/Google/Chrome/User Data/{profile}/Code Cache/js"
            );
            let entry = identify(Path::new(&path)).unwrap();
            assert_eq!(entry.software, "Google Chrome");
            let rule = classify_path(Path::new(&path)).unwrap();
            assert_eq!(rule.tier, RiskTier::Tier1Caution);
            assert_eq!(rule.side_effect, entry.side_effect);
        }
        for tail in [
            "Profile X/GPUCache",
            "Default-old/GPUCache",
            "{profile}/GPUCache",
            "Default/Cookies",
            "Profile 1/History",
            "Default/Cache",
            "Default/Extensions/id/Code Cache",
            "Default/GPUCache.old",
        ] {
            let path = format!("C:/Users/test/AppData/Local/Microsoft/Edge/User Data/{tail}");
            assert_eq!(
                identify(Path::new(&path)).unwrap().software,
                "Microsoft Edge"
            );
            assert!(classify_path(Path::new(&path)).is_none(), "{path}");
        }
        assert!(identify(Path::new(r"D:\Backup\Users\Ada\AppData\Local\CrashDumps")).is_none());
        assert!(identify(Path::new(r"C:\Users\Ada\AppData\Local\Google\ChromeBeta")).is_none());
    }

    #[test]
    fn ownership_is_independent_of_permission() {
        for (path, software) in [
            (r"D:\Users\Jane\Documents\xwechat_files\Alice\msg", "微信"),
            (r"C:\Users\Jane\Documents\Tencent Files\123", "QQ"),
            (
                r"C:\Users\Jane\AppData\Roaming\Code\User\settings.json",
                "Visual Studio Code",
            ),
            (
                r"C:\Users\Jane\AppData\Roaming\Mozilla\Firefox\Profiles\abc.default-release\logins.json",
                "Mozilla Firefox",
            ),
            (
                r"C:\Users\Jane\AppData\Roaming\.minecraft\saves\New World",
                "Minecraft",
            ),
            (
                r"D:\SteamLibrary\steamapps\common\MyGame\CrashDumps",
                "Steam",
            ),
            (r"C:\Users\Jane\.cargo\credentials.toml", "Cargo"),
        ] {
            let path = Path::new(path);
            let entry = identify(path).unwrap();
            assert_eq!(entry.software, software);
            assert!(!entry.regenerable);
            assert!(classify_path(path).is_none_or(|rule| rule.tier == RiskTier::Redline));
        }
        let path = Path::new(r"C:\Program Files (x86)\Steam\steamapps\shadercache\101");
        assert!(identify(path).unwrap().regenerable);
        assert!(check_hard_redline(path).is_some());
        assert_eq!(classify_path(path).unwrap().tier, RiskTier::Redline);
    }

    #[test]
    fn redirected_paths_are_attribution_only_and_system_drive_is_respected() {
        let catalog = Catalog::load(|name| {
            Some(
                match name {
                    "SystemDrive" => "E:",
                    "LOCALAPPDATA" => r"D:\Profiles\test\Local",
                    "CARGO_HOME" => r"D:\SDK\Rust",
                    "NPM_CONFIG_CACHE" => r"D:\Project\Assets",
                    "PIP_CACHE_DIR" => r"D:\",
                    _ => return None,
                }
                .to_owned(),
            )
        });
        for (path, software) in [
            (r"d:\profiles\test\local\crashdumps", "Windows"),
            (r"d:\profiles\test\local\nvidia\dxcache", "NVIDIA"),
            (r"d:\profiles\test\local\mozilla\sccache\cache", "sccache"),
            (r"d:\sdk\rust\registry", "Cargo"),
            (r"d:\project\assets", "npm"),
        ] {
            let hit = catalog.lookup(path).unwrap();
            assert_eq!(hit.entry.unwrap().software, software);
            assert!(!hit.actionable());
        }
        assert!(catalog.lookup(r"d:\other").unwrap().entry.is_none());
        assert!(!catalog.lookup(r"c:\windows\temp").unwrap().actionable());
        assert!(catalog.lookup(r"e:\windows\temp").unwrap().actionable());
        assert!(catalog.lookup(r"e:\$winreagent").unwrap().actionable());
    }

    fn node(name: &str, bytes: u64, children: Vec<RawNode>) -> RawNode {
        RawNode {
            name: name.into(),
            kind: if children.is_empty() {
                NodeKind::File
            } else {
                NodeKind::Dir
            },
            alloc: bytes,
            apparent: bytes,
            flags: 0,
            mtime: 0,
            ctime: 0,
            atime: 0,
            children,
        }
    }

    fn dir(path: &str, children: Vec<RawNode>) -> RawNode {
        if let Some((first, rest)) = path.split_once('/') {
            node(first, 0, vec![dir(rest, children)])
        } else {
            node(path, 0, children)
        }
    }

    #[test]
    fn planner_software_names_include_all_catalog_tools_once() {
        let names = software_names();
        assert!(names.windows(2).all(|pair| pair[0] < pair[1]));
        for entry in &CATALOG.entries {
            assert!(names.contains(&entry.software));
            if entry.category == "开发工具" {
                assert!(development_tool(&entry.software, Path::new("D:/cache")));
            }
        }
    }

    #[test]
    fn planner_model_nodes_reach_bulk_targets_but_not_unrelated_siblings() {
        let raw = dir(
            "Local",
            vec![
                dir(
                    "Temp/downloads",
                    vec![
                        node("part.SAFETENSORS", 1, vec![]),
                        node("data.bin", 1, vec![]),
                    ],
                ),
                dir("Other/Temp", vec![node("ordinary.tmp", 1, vec![])]),
                dir(".ollama", vec![node("config", 1, vec![])]),
            ],
        );
        let tree = Tree::from_scan(raw, r"E:\Local".into());
        let marked = model_nodes(&tree);
        let names: Vec<_> = tree
            .nodes
            .iter()
            .zip(marked)
            .filter_map(|(node, marked)| marked.then_some(node.name()))
            .collect();
        assert_eq!(
            names,
            ["Local", "Temp", "downloads", "part.SAFETENSORS", ".ollama"]
        );
    }

    #[test]
    fn quick_scan_counts_only_eligible_cache_subtrees() {
        let raw = dir(
            "AppData",
            vec![
                dir(
                    "Roaming/Code",
                    vec![
                        dir("Cache/Cache_Data", vec![node("data_0", 100, vec![])]),
                        dir("CachedData", vec![node("bytecode", 50, vec![])]),
                        dir("User/History", vec![node("unsaved", 500, vec![])]),
                    ],
                ),
                dir(
                    "Local/NVIDIA",
                    vec![
                        dir("DXCache", vec![node("shader", 200, vec![])]),
                        dir("GLCache/Documents", vec![node("protected", 300, vec![])]),
                    ],
                ),
            ],
        );
        let tree = Tree::from_scan(raw, r"E:\Users\Ann\AppData".into());
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let report = quick_scan_tree(&tree, &vals, 1);
        assert_eq!(report.tier0.len(), 2);
        assert_eq!(report.tier1.len(), 1);
        assert_eq!(report.total_reclaimable_bytes(), 350);
        let summary = summarize(&tree, &vals, tree.root);
        let low: HashMap<_, _> = summary
            .iter()
            .map(|s| (s.software.as_str(), s.low_risk_bytes))
            .collect();
        assert_eq!(low["Visual Studio Code"], 100);
        assert_eq!(low["NVIDIA"], 200);
    }

    #[test]
    fn usage_counts_topmost_owners_and_only_tier_zero_once() {
        let user = |name| {
            dir(
                name,
                vec![
                    dir(".gradle/caches", vec![node("build.bin", 41, vec![])]),
                    dir(
                        "AppData/Local",
                        vec![
                            dir(
                                "pip",
                                vec![
                                    node("config", 7, vec![]),
                                    dir("Cache/wheels", vec![node("pkg", 100, vec![])]),
                                ],
                            ),
                            dir(
                                "Google/Chrome/User Data",
                                vec![
                                    dir("Default/GPUCache", vec![node("gpu", 10, vec![])]),
                                    dir(
                                        "Profile 2",
                                        vec![
                                            node("History", 30, vec![]),
                                            dir("Code Cache", vec![node("js", 5, vec![])]),
                                        ],
                                    ),
                                ],
                            ),
                        ],
                    ),
                    dir(
                        "Projects/MyGame/CrashDumps",
                        vec![node("my-data", 999, vec![])],
                    ),
                ],
            )
        };
        let raw = dir("Users", vec![user("Alice"), user("Bob")]);
        let tree = Tree::from_scan(raw, r"E:\Users".into());
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let summary = summarize(&tree, &vals, tree.root);
        let totals: Vec<_> = summary
            .iter()
            .map(|s| {
                (
                    s.software.as_str(),
                    s.bytes,
                    s.low_risk_bytes,
                    s.roots.len(),
                )
            })
            .collect();
        assert_eq!(
            totals,
            [
                ("Python pip", 214, 200, 2),
                ("Google Chrome", 90, 0, 2),
                ("Gradle", 82, 0, 2)
            ]
        );
        let report = quick_scan_tree(&tree, &vals, 1);
        assert_eq!(
            (report.tier0.len(), report.tier1.len(), report.tier2.len()),
            (2, 4, 2)
        );
        assert_eq!(
            report.tier0.iter().map(|c| c.bytes).sum::<u64>(),
            summary[0].low_risk_bytes
        );
        for candidate in report
            .tier0
            .iter()
            .chain(&report.tier1)
            .chain(&report.tier2)
        {
            let rule = classify_path(Path::new(&candidate.path)).unwrap();
            assert_eq!(rule.title, candidate.title);
            assert_eq!(rule.tier, candidate.tier);
        }
        let focus = summary[0].roots[0];
        let scoped = summarize(&tree, &vals, focus);
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].roots, [focus]);
        assert_eq!((scoped[0].bytes, scoped[0].low_risk_bytes), (107, 100));
    }
}
