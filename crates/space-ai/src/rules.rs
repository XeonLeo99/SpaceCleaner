use serde::{Deserialize, Serialize};
use space_core::model::{Tree, Values};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum RiskTier {
    /// Unbypassable safety redline: never suggest or allow automated deletion.
    Redline,
    /// Pure caches / crash dumps / temp files.
    Tier0Safe,
    /// Low-risk items with clear side effects (must notify user).
    Tier1Caution,
    /// Requires explicit user decision (toolchains, multi-installs, app data).
    Tier2Confirm,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuleMatch {
    pub tier: RiskTier,
    pub title: &'static str,
    pub side_effect: &'static str,
    pub recommended_action: &'static str,
}

struct PatternSpec {
    needle: &'static str,
    tier: RiskTier,
    title: &'static str,
    side_effect: &'static str,
    recommended_action: &'static str,
}

const REDLINE_PATTERNS: &[(&str, &str)] = &[
    ("\\spacecleanerbackups\\", "清理备份，请从备份管理操作"),
    (
        "\\windows\\winsxs",
        "Windows 组件存储（含大量硬链接，仅能通过官方 DISM 维护）",
    ),
    ("\\windows\\system32", "Windows 系统核心目录"),
    ("\\windows\\syswow64", "Windows 32位系统兼容层"),
    ("\\windows\\installer", "已安装软件修复与卸载依赖库"),
    ("\\program files\\", "已安装应用程序主目录"),
    ("\\program files (x86)\\", "已安装 32 位应用程序主目录"),
    ("\\programdata\\microsoft\\windows\\", "系统核心运行数据"),
    ("system volume information", "系统还原点与卷影副本"),
    ("\\driverstore\\", "Windows 现役驱动仓库"),
    ("$recycle.bin", "系统回收站元数据目录"),
    (
        "package cache",
        "安装包修复缓存（删除将导致软件无法修复/卸载）",
    ),
    ("installercache", "安装器缓存（删除将影响卸载与修复）"),
    ("\\documents\\", "用户文档目录"),
    ("\\desktop\\", "用户桌面目录"),
    ("\\pictures\\", "用户图片目录"),
    ("\\videos\\", "用户视频目录"),
    ("\\onedrive", "OneDrive 同步目录"),
    ("tencent files", "QQ 接收文件与聊天数据"),
    ("xwechat_files", "微信接收文件与聊天数据"),
    ("wechat files", "微信接收文件与聊天数据"),
    (
        "jianyingpro user data",
        "剪映草稿与工程数据（绝不可手动删除）",
    ),
    ("\\.ssh\\", "SSH 密钥与配置"),
    ("\\.gnupg\\", "GPG 密钥目录"),
    ("\\.aws\\", "云服务凭据配置"),
    ("\\.kube\\", "Kubernetes 集群凭据"),
];

const CLEANABLE_SPECS: &[PatternSpec] = &[
    // Tier 0: safe caches & diagnostic dumps
    PatternSpec {
        needle: "\\livekernelreports\\",
        tier: RiskTier::Tier0Safe,
        title: "Windows 内核崩溃转储",
        side_effect: "仅移除历史蓝屏/卡死诊断快照，不影响系统运行",
        recommended_action: "直接删除或移入回收站",
    },
    PatternSpec {
        needle: "\\minidump\\",
        tier: RiskTier::Tier0Safe,
        title: "蓝屏小转储",
        side_effect: "仅移除历史诊断快照",
        recommended_action: "直接删除或移入回收站",
    },
    PatternSpec {
        needle: "\\crashdumps\\",
        tier: RiskTier::Tier0Safe,
        title: "应用程序崩溃转储",
        side_effect: "仅移除崩溃调试文件",
        recommended_action: "直接删除或移入回收站",
    },
    PatternSpec {
        needle: "\\softwaredistribution\\download\\",
        tier: RiskTier::Tier0Safe,
        title: "Windows 更新下载缓存",
        side_effect: "删除已下载的更新安装包，必要时系统会自动重下",
        recommended_action: "清理目录内容（保留目录本身）",
    },
    PatternSpec {
        needle: "\\pip\\cache\\",
        tier: RiskTier::Tier0Safe,
        title: "Python pip 缓存",
        side_effect: "下次安装 Python 包需重新下载",
        recommended_action: "优先运行 pip cache purge",
    },
    PatternSpec {
        needle: "\\npm-cache\\",
        tier: RiskTier::Tier0Safe,
        title: "npm 包缓存",
        side_effect: "下次安装依赖需重新拉取",
        recommended_action: "优先运行 npm cache clean --force",
    },
    PatternSpec {
        needle: "\\electron\\cache\\",
        tier: RiskTier::Tier0Safe,
        title: "Electron 构建缓存",
        side_effect: "下次构建 Electron 应用时重新下载",
        recommended_action: "清空缓存目录",
    },
    PatternSpec {
        needle: "\\temp\\",
        tier: RiskTier::Tier0Safe,
        title: "系统/用户临时目录",
        side_effect: "正在被程序占用的文件会自动跳过",
        recommended_action: "跳过占用文件并清理其余临时文件",
    },
    // Tier 1: low risk with explicit side effects
    PatternSpec {
        needle: "\\optguideondevicemodel\\",
        tier: RiskTier::Tier1Caution,
        title: "Chrome 端侧 AI 模型",
        side_effect: "通常占 3~4GB；删除后若未在 chrome://flags 关闭 optimization-guide-on-device-model，Chrome 会自动重下",
        recommended_action: "关闭 Chrome 后清理并提示关闭对应 Flag",
    },
    PatternSpec {
        needle: "\\$winreagent\\",
        tier: RiskTier::Tier1Caution,
        title: "Windows 更新恢复暂存",
        side_effect: "仅建议在最近一次系统更新稳定运行超过 10 天后清理",
        recommended_action: "确认系统更新稳定后清理",
    },
    PatternSpec {
        needle: "\\shadercache\\",
        tier: RiskTier::Tier1Caution,
        title: "GPU 着色器缓存",
        side_effect: "删除后首次启动游戏或图形软件会重新编译着色器，略有卡顿",
        recommended_action: "关闭相关应用后清理",
    },
    PatternSpec {
        needle: "\\gpucache\\",
        tier: RiskTier::Tier1Caution,
        title: "浏览器/应用 GPU 缓存",
        side_effect: "自动重建，无数据丢失",
        recommended_action: "关闭宿主应用后清理",
    },
    PatternSpec {
        needle: "\\code cache\\",
        tier: RiskTier::Tier1Caution,
        title: "应用脚本代码缓存",
        side_effect: "首次启动略变慢，随后自动重建",
        recommended_action: "关闭宿主应用后清理",
    },
    // Tier 2: requires explicit user decision
    PatternSpec {
        needle: "\\.gradle\\caches\\",
        tier: RiskTier::Tier2Confirm,
        title: "Gradle 构建缓存",
        side_effect: "下次编译 Java/Android 项目需重新下载依赖",
        recommended_action: "确认无 Gradle 守护进程后清理",
    },
    PatternSpec {
        needle: "\\.cargo\\registry\\",
        tier: RiskTier::Tier2Confirm,
        title: "Cargo Crate 缓存",
        side_effect: "下次编译 Rust 项目需重新拉取 crate",
        recommended_action: "用户确认后清理",
    },
    PatternSpec {
        needle: "\\.nuget\\packages\\",
        tier: RiskTier::Tier2Confirm,
        title: "NuGet 包缓存",
        side_effect: "下次还原 .NET 项目需重新下载",
        recommended_action: "用户确认后清理",
    },
    PatternSpec {
        needle: "\\ms-playwright\\",
        tier: RiskTier::Tier2Confirm,
        title: "Playwright 测试浏览器内核",
        side_effect: "可随时通过 npx playwright install 重新安装",
        recommended_action: "用户确认后清理",
    },
];

fn normalize_win_lower(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

/// Unbypassable redline check. Also rejects parent traversal (`..`) segments.
pub fn check_hard_redline(path: &Path) -> Option<&'static str> {
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Some("路径包含上级目录跳转（..），已强制拦截");
    }
    let norm = normalize_win_lower(path);
    let with_slash = if norm.ends_with('\\') {
        norm.clone()
    } else {
        format!("{norm}\\")
    };
    for &(needle, reason) in REDLINE_PATTERNS {
        if norm.contains(needle) || with_slash.contains(needle) {
            return Some(reason);
        }
    }
    None
}

pub fn classify_path(path: &Path) -> Option<RuleMatch> {
    if let Some(reason) = check_hard_redline(path) {
        return Some(RuleMatch {
            tier: RiskTier::Redline,
            title: "安全红线保护目录",
            side_effect: reason,
            recommended_action: "禁止自动清理",
        });
    }
    let norm = normalize_win_lower(path);
    let with_slash = if norm.ends_with('\\') {
        norm.clone()
    } else {
        format!("{norm}\\")
    };
    for spec in CLEANABLE_SPECS {
        if with_slash.contains(spec.needle) {
            // A user project named Temp is not a Windows temporary directory.
            if spec.needle == "\\temp\\"
                && !with_slash.contains("\\appdata\\local\\temp\\")
                && !with_slash.contains("\\windows\\temp\\")
            {
                continue;
            }
            return Some(RuleMatch {
                tier: spec.tier,
                title: spec.title,
                side_effect: spec.side_effect,
                recommended_action: spec.recommended_action,
            });
        }
    }
    None
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QuickCandidate {
    pub path: String,
    pub bytes: u64,
    pub tier: RiskTier,
    pub title: String,
    pub side_effect: String,
    pub recommended_action: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct QuickScanReport {
    pub tier0: Vec<QuickCandidate>,
    pub tier1: Vec<QuickCandidate>,
    pub tier2: Vec<QuickCandidate>,
    pub protected_redline_count: usize,
}

impl QuickScanReport {
    pub fn total_reclaimable_bytes(&self) -> u64 {
        self.tier0
            .iter()
            .chain(self.tier1.iter())
            .chain(self.tier2.iter())
            .map(|c| c.bytes)
            .sum()
    }
}

fn is_under(child: &str, parent: &str) -> bool {
    let prefix = if parent.ends_with('\\') {
        parent.to_string()
    } else {
        format!("{parent}\\")
    };
    child != parent && child.starts_with(&prefix)
}

fn push_deduped(list: &mut Vec<QuickCandidate>, cand: QuickCandidate) {
    let lower_new = cand.path.to_lowercase();
    if list
        .iter()
        .any(|existing| is_under(&lower_new, &existing.path.to_lowercase()))
    {
        return;
    }
    list.retain(|existing| !is_under(&existing.path.to_lowercase(), &lower_new));
    list.push(cand);
}

pub fn quick_scan_tree(tree: &Tree, vals: &Values, min_bytes: u64) -> QuickScanReport {
    quick_scan_subtree(tree, vals, tree.root, min_bytes)
}

pub fn quick_scan_subtree(
    tree: &Tree,
    vals: &Values,
    start: u32,
    min_bytes: u64,
) -> QuickScanReport {
    let mut report = QuickScanReport::default();
    let mut stack = vec![start];
    while let Some(id) = stack.pop() {
        let node = &tree.nodes[id as usize];
        if node.is_pseudo() {
            continue;
        }
        let bytes = vals.size[id as usize];
        if bytes < min_bytes {
            continue;
        }
        if id != start {
            let p = tree.path_of(id);
            if let Some(m) = classify_path(&p) {
                if m.tier == RiskTier::Redline {
                    report.protected_redline_count += 1;
                    // Do not descend into redline subtrees for cleanup candidates.
                    continue;
                }
                let cand = QuickCandidate {
                    path: p.to_string_lossy().into_owned(),
                    bytes,
                    tier: m.tier,
                    title: m.title.to_string(),
                    side_effect: m.side_effect.to_string(),
                    recommended_action: m.recommended_action.to_string(),
                };
                match m.tier {
                    RiskTier::Tier0Safe => push_deduped(&mut report.tier0, cand),
                    RiskTier::Tier1Caution => push_deduped(&mut report.tier1, cand),
                    RiskTier::Tier2Confirm => push_deduped(&mut report.tier2, cand),
                    RiskTier::Redline => {}
                }
                continue;
            }
        }
        if node.is_dir() {
            stack.extend_from_slice(&node.children);
        }
    }
    report.tier0.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    report.tier1.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    report.tier2.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similar_names_do_not_authorize_cleanup() {
        for path in [
            r"D:\work\Temp\project",
            r"D:\work\CrashDumpsArchive",
            r"C:\npm-cache-old",
            r"C:\MyMinidump",
        ] {
            assert!(classify_path(Path::new(path)).is_none());
        }
        assert!(
            check_hard_redline(Path::new(r"D:\SpaceCleanerBackups\backup_1\CrashDumps")).is_some()
        );
    }

    #[test]
    fn redlines_are_never_classified_as_cleanable() {
        assert_eq!(
            classify_path(Path::new(r"C:\Windows\WinSxS\Temp"))
                .unwrap()
                .tier,
            RiskTier::Redline
        );
        assert_eq!(
            classify_path(Path::new(r"C:\Users\Alice\Documents\WeChat Files\cache"))
                .unwrap()
                .tier,
            RiskTier::Redline
        );
        assert_eq!(
            classify_path(Path::new(r"C:\Windows\LiveKernelReports\WATCHDOG.dmp"))
                .unwrap()
                .tier,
            RiskTier::Tier0Safe
        );
        assert_eq!(
            classify_path(Path::new(
                r"C:\Users\Alice\AppData\Local\Google\Chrome\User Data\OptGuideOnDeviceModel"
            ))
            .unwrap()
            .tier,
            RiskTier::Tier1Caution
        );
        assert!(check_hard_redline(Path::new(r"C:\Temp\..\Windows\System32")).is_some());
    }

    #[test]
    fn quick_scan_subtree_scopes_to_focus_dir() {
        use space_core::filter::Filter;
        use space_core::model::{NodeKind, SizeMode};
        use space_core::scan::RawNode;
        use std::path::PathBuf;

        let mk_file = |name: &str, bytes: u64| RawNode {
            name: name.into(),
            kind: NodeKind::File,
            alloc: bytes,
            apparent: bytes,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children: Vec::new(),
        };
        let mk_dir = |name: &str, children: Vec<RawNode>| RawNode {
            name: name.into(),
            kind: NodeKind::Dir,
            alloc: 0,
            apparent: 0,
            mtime: 0,
            ctime: 0,
            atime: 0,
            flags: 0,
            children,
        };

        let raw = mk_dir(
            r"D:\",
            vec![
                mk_dir(
                    "AppA",
                    vec![mk_dir(
                        "Assets",
                        vec![mk_file("video.bin", 50 * 1024 * 1024)],
                    )],
                ),
                mk_dir(
                    "AppB",
                    vec![mk_dir(
                        "AppData",
                        vec![mk_dir(
                            "Local",
                            vec![mk_dir("Temp", vec![mk_file("b.tmp", 60 * 1024 * 1024)])],
                        )],
                    )],
                ),
            ],
        );
        let tree = Tree::from_scan(raw, PathBuf::from(r"D:\"));
        let vals = tree.compute_values(SizeMode::OnDisk, &Filter::default(), false, false);
        let app_a = tree
            .find_node_by_path(Path::new(r"D:\AppA"))
            .expect("AppA node");
        let app_b = tree
            .find_node_by_path(Path::new(r"D:\AppB"))
            .expect("AppB node");

        let sub_a = quick_scan_subtree(&tree, &vals, app_a, 1024);
        assert!(sub_a.tier0.is_empty());

        let sub_b = quick_scan_subtree(&tree, &vals, app_b, 1024);
        assert_eq!(sub_b.tier0.len(), 1);
        assert!(sub_b.tier0[0].path.to_lowercase().contains("appb"));
    }
}
