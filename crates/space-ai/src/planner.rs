//! Pure planning over scan results. No filesystem lookups, commands or wall clock.

use crate::cleaner::{CleanupActionKind, OfficialCmd};
use crate::knowledge;
use crate::rules::{RiskTier, check_hard_redline};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Candidate {
    pub index: usize,
    pub path: PathBuf,
    pub bytes: u64,
    pub tier: RiskTier,
    pub action: CleanupActionKind,
    pub modified: i64,
    pub software: String,
}

impl Default for Candidate {
    fn default() -> Self {
        Self {
            index: 0,
            path: PathBuf::new(),
            bytes: 0,
            tier: RiskTier::Redline,
            action: CleanupActionKind::RecycleBin,
            modified: 0,
            software: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Constraints {
    /// Requested net bytes. Zero means no limit.
    pub goal: u64,
    /// 0 = conservative, 1 = balanced, 2 = deep.
    pub strategy: usize,
    pub excluded: Vec<PathBuf>,
    pub keep_software: Vec<String>,
    pub keep_days: u32,
    pub keep_development: bool,
    /// Include enclosing candidates from `knowledge::model_nodes` in `excluded`.
    pub keep_models: bool,
    /// Unix seconds, like `Candidate::modified`.
    pub now: i64,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub indices: Vec<usize>,
    /// Estimated direct release, before actual free-space measurement.
    pub immediate: u64,
    pub recyclable: u64,
    pub backup: u64,
    /// Bytes affected by all actions, not net free space.
    pub total: u64,
    pub shortfall: u64,
    /// Blocked by constraints, excluding redundant paths and goal-based stops.
    pub excluded_count: usize,
}

fn key(path: &Path) -> PathBuf {
    let lower = path.to_string_lossy().replace('\\', "/").to_lowercase();
    let path = if let Some(unc) = lower.strip_prefix("//?/unc/") {
        PathBuf::from(format!("//{unc}"))
    } else {
        PathBuf::from(lower.strip_prefix("//?/").unwrap_or(&lower))
    };
    // Collapse repeated separators and internal `.` before checking redlines.
    // `..` is deliberately preserved for rejection by check_hard_redline.
    path.components().collect()
}

fn risk(tier: RiskTier) -> usize {
    match tier {
        RiskTier::Tier0Safe => 0,
        RiskTier::Tier1Caution => 1,
        RiskTier::Tier2Confirm => 2,
        RiskTier::Redline => usize::MAX,
    }
}

fn development(item: &Candidate, path: &Path) -> bool {
    if matches!(
        item.action,
        CleanupActionKind::Official(OfficialCmd::PipCachePurge | OfficialCmd::NpmCacheClean)
    ) {
        return true;
    }
    let software = item.software.trim().to_lowercase();
    const TOOLS: &[&str] = &[
        "cargo",
        "rust",
        "rustup",
        "gradle",
        "maven",
        "jdk",
        "nuget",
        "dotnet",
        ".net sdk",
        "pip",
        "python",
        "npm",
        "pnpm",
        "yarn",
        "node.js",
        "nodejs",
        "playwright",
        "electron",
        "docker",
        "jetbrains",
        "visual studio",
        "vs code",
        "vscode",
        "android studio",
        "android sdk",
        "conda",
        "hugging face",
        "huggingface",
        "ollama",
        "unity",
        "unreal engine",
        "开发",
    ];
    knowledge::development_tool(&software, path)
        || software == "go"
        || TOOLS.iter().any(|name| software.contains(name))
        || path.iter().any(|part| {
            let name = part.to_str().unwrap_or_default().trim_start_matches('.');
            TOOLS.contains(&name)
                || matches!(
                    name,
                    "npm-cache"
                        | "pnpm-store"
                        | "ms-playwright"
                        | "node_modules"
                        | "m2"
                        | "venv"
                        | "git"
                        | "go"
                        | "go-build"
                        | "android"
                        | "pub-cache"
                )
        })
}

fn eligible(item: &Candidate, path: &Path, options: &Constraints) -> bool {
    let cutoff = options
        .now
        .saturating_sub(i64::from(options.keep_days) * 86_400);
    risk(item.tier) <= options.strategy.min(2)
        && path.file_name().is_some()
        && check_hard_redline(path).is_none()
        && (options.keep_days == 0 || (item.modified > 0 && item.modified <= cutoff))
        && !options
            .keep_software
            .iter()
            .any(|s| !s.trim().is_empty() && s.trim().eq_ignore_ascii_case(item.software.trim()))
        && !(options.keep_development && development(item, path))
        && !(options.keep_models && knowledge::model_target(path, &item.software))
}

/// Excluding a child must also prevent cleaning its whole parent directory.
pub fn allows(item: &Candidate, options: &Constraints) -> bool {
    let path = key(&item.path);
    eligible(item, &path, options)
        && !options.excluded.iter().any(|p| {
            let excluded = key(p);
            !excluded.as_os_str().is_empty()
                && (path.starts_with(&excluded) || excluded.starts_with(&path))
        })
}

// Path ordering groups descendants together, so only the first successor can
// start a matching subtree. Comparing components keeps `cache2` independent.
fn overlaps(paths: &BTreeSet<PathBuf>, path: &Path) -> bool {
    path.ancestors().any(|p| paths.contains(p))
        || paths
            .range::<Path, _>((std::ops::Bound::Included(path), std::ops::Bound::Unbounded))
            .next()
            .is_some_and(|p| p.starts_with(path))
}

fn priority(item: &Candidate) -> (usize, u8, Reverse<u64>, usize) {
    let effect = match item.action {
        CleanupActionKind::Official(_) | CleanupActionKind::PurgeBuildCache => 0,
        CleanupActionKind::RecycleContents => 1,
        CleanupActionKind::RecycleBin => 2,
        CleanupActionKind::MoveAndJunction => 3,
        CleanupActionKind::BackupAndClean => 4,
    };
    (risk(item.tier), effect, Reverse(item.bytes), item.index)
}

/// With a net target, exhaust direct savings before suggesting deferred actions.
/// Within each group prefer lower risk, fewer side effects and larger savings.
pub fn plan(candidates: &[Candidate], options: &Constraints) -> Plan {
    alternative(candidates, options, &[])
}

/// Use the same constraints and ranking, but avoid repeating any previous
/// cleanup scope (including ancestors and descendants) or official command.
/// `previous` holds Candidate indices, not offsets into this slice.
pub fn alternative(candidates: &[Candidate], options: &Constraints, previous: &[usize]) -> Plan {
    let previous: BTreeSet<_> = previous.iter().copied().collect();
    let mut blocked: BTreeSet<_> = options
        .excluded
        .iter()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| key(p))
        .collect();
    // A command acts on one configured cache even if the scan found several.
    let mut commands = Vec::new();
    let mut ranked = Vec::new();
    for item in candidates {
        let path = key(&item.path);
        if previous.contains(&item.index) {
            if let CleanupActionKind::Official(cmd) = item.action
                && !commands.contains(&cmd)
            {
                commands.push(cmd);
            }
        } else if eligible(item, &path, options) {
            ranked.push((item, path));
            continue;
        }
        if !path.as_os_str().is_empty() {
            // A protected candidate may be nested inside another candidate.
            blocked.insert(path);
        }
    }
    ranked.retain(|(_, path)| !overlaps(&blocked, path));
    let excluded_count = candidates.len() - ranked.len();
    ranked.sort_by_key(|(item, _)| {
        let deferred = !matches!(
            item.action,
            CleanupActionKind::Official(_) | CleanupActionKind::PurgeBuildCache
        );
        (options.goal > 0 && deferred, priority(item))
    });

    let mut selected = BTreeSet::new();
    let mut result = Plan {
        excluded_count,
        ..Plan::default()
    };
    for (item, path) in ranked {
        // Limit the scope of fallback suggestions too: a tiny unmet goal must
        // not select every backup on the drive. Only immediate reduces shortfall.
        if options.goal > 0 && result.total >= options.goal {
            break;
        }
        if overlaps(&selected, &path) {
            continue;
        }
        if let CleanupActionKind::Official(cmd) = item.action {
            if commands.contains(&cmd) {
                continue;
            }
            commands.push(cmd);
        }
        selected.insert(path);
        result.indices.push(item.index);
        result.total = result.total.saturating_add(item.bytes);
        // Recycling holds the data; moving it to another volume is not net space.
        let bucket = match item.action {
            CleanupActionKind::Official(_) | CleanupActionKind::PurgeBuildCache => {
                &mut result.immediate
            }
            CleanupActionKind::RecycleBin | CleanupActionKind::RecycleContents => {
                &mut result.recyclable
            }
            CleanupActionKind::MoveAndJunction | CleanupActionKind::BackupAndClean => {
                &mut result.backup
            }
        };
        *bucket = bucket.saturating_add(item.bytes);
    }
    result.shortfall = options.goal.saturating_sub(result.immediate);
    result
}

/// Account for the complete manual selection without a goal or preference filters.
pub fn preview(candidates: &[Candidate]) -> Plan {
    plan(
        candidates,
        &Constraints {
            strategy: 2,
            ..Constraints::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use CleanupActionKind::*;
    use OfficialCmd::*;
    use RiskTier::*;

    fn item(
        index: usize,
        path: &str,
        bytes: u64,
        tier: RiskTier,
        action: CleanupActionKind,
    ) -> Candidate {
        Candidate {
            index,
            path: path.into(),
            bytes,
            tier,
            action,
            ..Candidate::default()
        }
    }

    #[test]
    fn goal_uses_only_direct_savings_and_preview_keeps_the_manual_selection() {
        let items = [
            item(7, "C:/cache", 400, Tier1Caution, BackupAndClean),
            item(8, "C:/temp", 800, Tier0Safe, RecycleContents),
            item(9, "C:/dump", 20, Tier0Safe, RecycleBin),
            item(5, "C:/npm-cache", 30, Tier0Safe, Official(NpmCacheClean)),
            item(4, "C:/pip/cache", 50, Tier0Safe, Official(PipCachePurge)),
        ];
        let mut options = Constraints {
            strategy: 1,
            goal: 50,
            ..Constraints::default()
        };
        let small = plan(&items, &options);
        assert_eq!(small.indices, [4]);
        assert_eq!(
            (small.total, small.shortfall, small.excluded_count),
            (50, 0, 0)
        );

        options.goal = 100;
        let fallback = plan(&items, &options);
        assert_eq!(fallback.indices, [4, 5, 8]);
        assert_eq!((fallback.immediate, fallback.shortfall), (80, 20));

        options.goal = 2000;
        let large = plan(&items, &options);
        assert_eq!((large.immediate, large.shortfall), (80, 1920));
        assert_eq!(
            (large.recyclable, large.backup, large.total),
            (820, 400, 1300)
        );
        let manual = preview(&items);
        assert_eq!(manual.indices.len(), 5);
        assert_eq!(
            (manual.immediate, manual.total, manual.shortfall),
            (80, 1300, 0)
        );
    }

    #[test]
    fn reaching_the_target_with_backup_bytes_still_leaves_the_full_net_gap() {
        let items = [
            item(1, "C:/tools", 4_000, Tier2Confirm, BackupAndClean),
            item(2, "C:/cache", 120, Tier1Caution, BackupAndClean),
        ];
        let options = Constraints {
            goal: 100,
            strategy: 2,
            ..Constraints::default()
        };
        let result = plan(&items, &options);
        assert_eq!(result.indices, [2]);
        assert_eq!(
            (result.immediate, result.backup, result.shortfall),
            (0, 120, 100)
        );
        assert_eq!(preview(&items).backup, 4_120);
    }

    #[test]
    fn risk_precedes_size_and_redlines_are_never_admitted() {
        let items = [
            item(1, "C:/large", 900, Tier2Confirm, BackupAndClean),
            item(2, "C:/medium", 80, Tier1Caution, BackupAndClean),
            item(3, "C:/small", 7, Tier0Safe, RecycleBin),
            item(4, "C:/protected", 1000, Redline, RecycleBin),
            item(5, "C:/Windows/System32/log", 50, Tier0Safe, RecycleBin),
        ];
        for strategy in 0..=2 {
            let options = Constraints {
                strategy,
                ..Constraints::default()
            };
            let result = plan(&items, &options);
            assert_eq!(result.indices, [3, 2, 1][..=strategy]);
            assert_eq!(result.excluded_count, 4 - strategy);
            for item in &items {
                assert_eq!(allows(item, &options), result.indices.contains(&item.index));
            }
        }
    }

    #[test]
    fn overlaps_respect_windows_components_in_both_directions() {
        let items = [
            item(2, r"C:\Cache\child", 40, Tier0Safe, RecycleBin),
            item(3, "c:/cache2", 30, Tier0Safe, RecycleBin),
            item(1, "c:/CACHE/", 80, Tier0Safe, RecycleBin),
            item(4, r"\\?\C:\cache", 80, Tier0Safe, RecycleBin),
        ];
        let manual = preview(&items);
        assert_eq!(manual.indices, [1, 3]);
        assert_eq!(manual.total, 110);
        let options = Constraints {
            excluded: vec!["c:/CACHE/child".into()],
            ..Constraints::default()
        };
        assert_eq!(plan(&items, &options).indices, [3]);
        assert!(!allows(&items[2], &options));
        assert!(allows(&items[1], &options));
        let options = Constraints {
            excluded: vec!["C:/cache".into()],
            ..Constraints::default()
        };
        assert!(!allows(&items[0], &options));
    }

    #[test]
    fn a_lower_risk_child_blocks_a_later_parent_without_blocking_siblings() {
        let items = [
            item(1, "C:/app", 500, Tier2Confirm, BackupAndClean),
            item(2, "C:/app/a", 30, Tier0Safe, RecycleBin),
            item(3, "C:/app/b", 20, Tier0Safe, RecycleBin),
        ];
        assert_eq!(preview(&items).indices, [2, 3]);
    }

    #[test]
    fn retention_handles_unknown_dates_and_protects_children_from_bulk_cleanup() {
        let options = Constraints {
            now: 10 * 86_400,
            keep_days: 7,
            keep_software: vec!["  Browser  ".into()],
            keep_development: true,
            ..Constraints::default()
        };
        let mut items = [
            "C:/app",
            "C:/app/new",
            "C:/app/old",
            "C:/other",
            "C:/.cargo/registry",
            "C:/tools",
            "C:/unknown",
        ]
        .into_iter()
        .enumerate()
        .map(|(i, path)| item(i, path, 50, Tier0Safe, RecycleContents))
        .collect::<Vec<_>>();
        for item in &mut items[..6] {
            item.modified = 3 * 86_400;
        }
        items[1].modified += 1;
        items[3].software = "browser".into();
        items[5].software = "Python pip".into();
        let result = plan(&items, &options);
        assert_eq!(result.indices, [2]);
        assert_eq!(result.excluded_count, 6);
    }

    #[test]
    fn model_retention_covers_products_weights_and_nested_cache_candidates() {
        let options = Constraints {
            keep_models: true,
            excluded: vec!["D:/opaque-cache".into()], // model_nodes hit outside candidates
            ..Constraints::default()
        };
        for path in [
            "C:/Temp/download/llama.GGUF",
            "C:/cache/part.Safetensors",
            "C:/cache/pytorch_model-00001-of-00002.bin",
            "C:/cache/net.onnx",
            "C:/cache/net.pth",
            "C:/cache/net.pt",
            "C:/cache/net.ckpt",
            "C:/cache/AI-Models/data",
            "C:/cache/Weights/001",
            "C:/cache/模型权重/001",
            "C:/cache/.ollama/blobs",
            "C:/cache/.lmstudio/blobs",
            "C:/cache/HuggingFace/hub",
            "C:/cache/OptGuideOnDeviceModel/1.0",
        ] {
            let candidate = item(0, path, 1, Tier0Safe, RecycleBin);
            assert!(!allows(&candidate, &options), "{path}");
            assert!(allows(&candidate, &Constraints::default()), "{path}");
        }
        let mut items = [
            "C:/Temp",
            "C:/Temp/model.gguf",
            "C:/Temp/data.bin",
            "D:/Temp",
            "D:/opaque-cache/new",
            "D:/redirected",
        ]
        .into_iter()
        .enumerate()
        .map(|(i, path)| item(i, path, 1, Tier0Safe, RecycleBin))
        .collect::<Vec<_>>();
        items[5].software = "Hugging Face".into();
        assert_eq!(plan(&items, &options).indices, [2, 3]);
    }

    #[test]
    fn alternative_respects_previous_scopes_nested_preferences_and_risk_ceiling() {
        let mut items = [
            item(40, "C:/Cache", 500, Tier0Safe, RecycleContents),
            item(15, "c:/CACHE/part", 300, Tier0Safe, RecycleBin),
            item(23, "C:/App", 200, Tier0Safe, RecycleContents),
            item(62, "C:/App/keep", 100, Tier0Safe, RecycleContents),
            item(81, "C:/App/keep/data", 80, Tier0Safe, RecycleBin),
            item(54, "C:/App/other", 30, Tier0Safe, RecycleBin),
            item(64, "C:/large", 700, Tier1Caution, BackupAndClean),
            item(
                11,
                "C:/Users/A/AppData/Roaming/Code/GPUCache",
                200,
                Tier0Safe,
                RecycleContents,
            ),
        ];
        items[3].software = "Browser".into();
        let options = Constraints {
            goal: 100,
            keep_software: vec!["browser".into()],
            keep_development: true,
            ..Constraints::default()
        };
        let first = plan(&items, &options);
        assert_eq!(first.indices, [40]);
        let next = alternative(&items, &options, &first.indices);
        assert_eq!(next.indices, [54]);
        assert_eq!((next.recyclable, next.shortfall), (30, 100));
        let empty = alternative(&items, &options, &[15, 54]);
        assert!(empty.indices.is_empty());
        assert_eq!(empty.shortfall, 100);
    }

    #[test]
    fn a_configured_cache_command_counts_once_even_across_profiles() {
        let items = [
            item(9, "C:/a/npm-cache", 40, Tier0Safe, Official(NpmCacheClean)),
            item(7, "C:/b/npm-cache", 60, Tier0Safe, Official(NpmCacheClean)),
            item(4, "C:/pip/cache", 20, Tier0Safe, Official(PipCachePurge)),
        ];
        let result = preview(&items);
        assert_eq!(result.indices, [7, 4]);
        assert_eq!(result.immediate, 80);
        let other = alternative(&items, &Constraints::default(), &[7]);
        assert_eq!(other.indices, [4]);
        assert_eq!(other.immediate, 20);
    }

    #[test]
    fn totals_do_not_wrap_when_a_scan_reaches_the_byte_limit() {
        let result = preview(&[
            item(1, "C:/one", u64::MAX, Tier0Safe, RecycleBin),
            item(2, "C:/two", 1, Tier0Safe, RecycleContents),
        ]);
        assert_eq!((result.recyclable, result.total), (u64::MAX, u64::MAX));
    }
}
