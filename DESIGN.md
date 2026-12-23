# SpaceCleaner 设计文档

## 1. 背景与目标

**SpaceCleaner** 是一款面向 **Windows** 的桌面磁盘空间分析与 AI 辅助安全清理工具，采用 **Rust + GPUI** 构建，融合以下三个参考项目的核心优点：

- **类 SpaceSniffer 交互与核心引擎**（参考 `Martin-ii/spacemapper`）：扁平 Arena 文件树、视图数值与元数据解耦、Squarified Treemap（单链目录折叠 + 尾部微项聚合 + 局部展开）、筛选 DSL、历史扫描增量对比、三阶段低 I/O 查重。
- **双层 AI 分析与安全清理闭环**（参考 `iziqing/-disk-cleaner`）：本地规则库快筛 + AI 逐案研判（含单个巨型文件视野）、不可绕过的安全红线、Tier 0/1/2 风险分层与副作用提示、执行前进程检查、分级备份与一键回滚、真实释放空间计量。
- **多协议 API 接入与用量统计**：支持 OpenAI 兼容、OpenAI Responses、Anthropic 和 Gemini。自定义中转站按服务地址和 API Key 连接，默认只统计 token，可按模型启用费用估算。

### 视觉目标（Apple 风格）

- 一体化无边框顶栏（驱动器切换 + 胶囊路径面包屑 + Spotlight 风格筛选框 + 视图分段控件）。
- 柔和通透的浅色/深色双主题（默认浅色画布 `#FFFFFF`、侧栏 `#F5F5F7`、Apple Blue `#007AFF`；深色 `#1C1C1E` / `#242426` / `#0A84FF`）。
- 低饱和度分层 Treemap 调色板（柔和蓝、薄荷绿、暖琥珀、淡紫、柔珊瑚、暖灰），微圆角、细腻留白、等宽数字对齐。
- 右侧可折叠 Inspector / AI 抽屉，顶部常驻紧凑额度胶囊（显示当前模型、本次使用额度与剩余额度）。

---

## 2. 约束与非目标

### 核心约束

- **仅支持 Windows（x86_64 MSVC）**：直接使用 Win32 API（如 `GetLogicalDrives`、`GetDiskFreeSpaceExW`、`GetCompressedFileSizeW`、DPAPI `CryptProtectData`、Explorer 定位、回收站、NTFS MFT）而不引入跨平台抽象冗余。
- **纯 API Key 接入**：用户自行配置供应商 Base URL、API Key 与模型；不内置代理或账号抓包。
- **安全优先**：AI 仅产出结构化清理建议（JSON），**绝不直接执行 AI 生成的任意 Shell 脚本**；所有清理路径必须经过 Rust 层的硬红线校验、路径规范化及用户显式逐条勾选确认。

### 非目标

- 不支持 macOS / Linux。
- 不做静默自动删除或无人值守后台清理。
- 不依赖外部闭源二进制（如 WizTree CLI）做中转 CSV 导出。

---

## 3. 总体架构与 Crate 划分

```text
space/
├── Cargo.toml
├── DESIGN.md
└── crates/
    ├── space-core/       # 纯业务逻辑（无 UI 依赖，可独立单测）
    │   ├── model.rs      # Arena 树（Tree/Node/Values）、伪节点（<Free>/<Unknown>）、盘符信息
    │   ├── scan.rs       # Windows 并行目录扫描（阶段 1）；阶段 2 扩展 NTFS MFT 直读与硬链接去重
    │   ├── layout.rs     # Squarified Treemap 布局（单链折叠、微项 Group 聚合、按需展开）
    │   ├── filter.rs     # SpaceSniffer 风格筛选 DSL（名/路径/排除/大小/时间/空/隐藏）
    │   ├── history.rs    # 轻量级目录快照与增量对比（阶段 2）
    │   └── dupes.rs      # 三阶段 xxh3 查重（阶段 2）
    ├── space-ai/         # AI 供应商、额度追踪、红线规则与安全清理层
    │   ├── provider.rs   # 四协议定义（OpenAI/Responses/Anthropic/Gemini）、URL/Key 校验与脱敏
    │   ├── quota.rs      # 本次使用额度（Token/缓存命中/费用）与剩余额度（远端查询 + 本地预算扣减）
    │   ├── rules.rs      # Windows 安全红线（强制拦截）与 Tier 0/1/2 本地快筛规则
    │   ├── knowledge.rs  # 内嵌 JSON 知识库、路径组件索引、按软件聚合
    │   ├── planner.rs    # 纯本地约束过滤、风险排序、容量缺口与清理预演
    │   ├── secrets.rs    # Windows DPAPI（CryptProtectData/UnprotectData）加密凭据读写
    │   ├── context.rs    # 从 Arena 树按 Token 预算导出紧凑 JSON 摘要（含巨型单文件）
    │   ├── client.rs     # 流式 HTTP 调用与远端余额查询（阶段 3）
    │   └── cleaner.rs    # 进程检查、回收站/跨盘备份（manifest.json）、官方命令与回滚（阶段 4）
    └── space-app/        # GPUI 桌面客户端
        ├── theme.rs      # Apple 风格浅色/深色语义色板与 Treemap 柔和配色
        ├── treemap.rs    # 自定义 GPUI Element 画布（缓存布局与文字排版、60fps+ 命中测试）
        └── app.rs        # 主窗口（一体化顶栏、侧栏、Treemap、右侧 Inspector 与额度胶囊）
```

---

## 4. 关键数据流与核心不变量

### 4.1 扫描与视图解耦

1. 扫描器在工作线程构建扁平 `Tree { nodes: Vec<Node>, root: u32, ... }`、统计和本地规则候选。节点索引只在这次扫描中有效。
2. 整盘扫描时自动附加两个伪节点：
   - `<Free space>`：文件系统可用字节数，仅在磁盘卡片展示，不参与分布图面积；
   - `<Unknown / not accessible>`：`文件系统已用字节 - 已扫描真实占用`，直觉呈现无权限系统目录与卷影空间。
3. 文件大小同时记录 `alloc`（实际磁盘占用：识别 OneDrive 云占位符为 `0`，普通文件按压缩/簇分配）与 `apparent`（逻辑长度）；时间同时记录 `mtime`、`ctime`（Windows 创建/落盘时间）、`atime`，其中 `added = mtime.max(ctime)`。
4. 过滤或切换大小口径时仅重算 `Values { size: Vec<u64>, files: Vec<u64> }`，不改动 `Tree`。
5. 在本次运行内复用已完成的扫描结果，保留浏览位置、选中项和变化数据。除当前视图外最多保留四个最近的扫描范围，按 300 万节点预算淘汰较旧项，至少保留刚离开的范围。可在后台继续一个未完成的扫描。读取失败按拒绝访问、路径已消失、文件被占用和其他原因分类，不影响浏览缓存；取消的扫描不写入缓存。缓存用于浏览，执行清理前按 F5 或 ↻ 刷新并复核。

### 4.2 Treemap 渲染性能策略

- **核心不变量**：不将 Treemap 中的数千个矩形构造为 GPUI `div()` 节点树。
- `TreemapElement` 作为单个自定义 GPUI `Element`，在 `prepaint` 阶段按 `LayoutCacheKey`（`view_root`、画布尺寸、深度、细节度、配色模式、过滤版本、展开集合版本）缓存布局结果；在 `paint` 阶段直接调用 `window.paint_quad` 绘制圆角矩形并按阈值绘制缓存的文本行，鼠标悬浮仅叠画高亮描边与浮层 Tooltip。

### 4.3 额度与用量追踪机制（借鉴 `agy-powertools`）

针对 API Key 接入的实际约束，采用**双轨额度模型**：

| 指标 | 数据来源 | 展示位置 |
|---|---|---|
| **本次用量**（Session Usage） | 总输入（含缓存读取和写入）+ 总输出；已包含在输出内的推理 token 不再重复相加。缺少用量时标注为估算。 | AI 助手底部及用量详情 |
| **本次请求明细** | 单次 Token、缓存命中率、耗时、估算费用 | AI 面板明细抽屉 |
| **剩余额度** | DeepSeek `/user/balance` 和 OpenRouter `/api/v1/credits` 展示上次查询余额，本地估价不扣减远程余额。自定义中转站不假设余额接口。 | 点击助手底部的用量查看 |

选择「设置 → 服务商预设 → 自定义」，默认使用 OpenAI 兼容协议。填写 `https://relay.example/v1` 和 API Key 后点击「测试连接并获取模型」。只填主机名（含 `https://`）时补 `/v1`（Gemini 为 `/v1beta`），有自定义前缀时填写完整基础路径。模型列表不可用时可手输模型 ID，选择模型后保存。

### 4.4 安全红线不变量

- `space-ai/src/rules.rs` 中的 `check_hard_redline` 是**不可配置、不可由 AI 覆盖**的强制拦截层，涵盖：
  - 系统核心：`Windows\WinSxS`、`Windows\System32`、`Windows\SysWOW64`、`Windows\Installer`、`System Volume Information`、`DriverStore`、`$Recycle.Bin`；
  - 软件修复依赖：`Package Cache`、`InstallerCache`；
  - 个人高频高价值数据：`Documents`、`Desktop`、`Pictures`、`Videos`、`OneDrive`、`Tencent Files`、`WeChat Files`、`xwechat_files`、剪映 `User Data` 草稿；
  - 密钥凭据：`.ssh`、`.gnupg`、`.aws`、`.kube`。
- 任何清理目标在执行前必须做路径规范化（拒绝 `..` 与指向红线目录的符号链接/Junction）。
- 加入待清理或进入单项复核时记录卷序列号及 128 位文件 ID。刷新时对比路径、风险、动作、时间、大小和身份，失效项取消勾选。执行前重新打开目标复核；回收只请求 Windows Shell `ITransferSource::RecycleItem`，失败不改用永久删除。

### 4.5 空间助手与本地核验

- **分析范围**：选中项、当前浏览目录、扫描根目录和报告的原始对象分别保存。普通问答只发送精简的目标摘要及最近两轮对话摘录，不附带清理模板。需要操作时点击「生成清理建议」。诊断与规划对候选、目录、文件和增长记录去重并限制自动上下文大小。批量分析最多 20 个选中项。重复诊断可复用同一次扫描、目标、模型、思考强度及问题一致的报告。重新扫描、换盘或重启后，旧报告只读。
- **发送内容**：默认发送编号、末级名称、大小、规则提示和近期变化等摘要，隐藏上级目录；问题以及对话文本仍会随请求发送。设置可开启发送前预览，或允许发送完整路径。本机服务商配置由用户主动检测。流式输出结束前不创建清理操作。
- **执行边界**：模型返回的路径必须能映射到本次实际发送的摘要，再按扫描范围、本地规则、保护目录、风险等级、动作类型和重叠路径核验。用户逐项选择；换盘后清单按扫描根路径暂存，重新扫描复核后分别处理。回收站和备份占用不计入规划的预计直接释放量。
- **可选费用估算**：按服务商、地址、币种和模型匹配用户确认的费率。估算费用 =（未命中缓存的输入 × 输入费率 + 缓存命中 × 缓存读取费率 + 输出 × 输出费率）/ 1,000,000。缓存读取费率留空时按输入费率计算。无费率、用量不完整或有额外缓存写入时仅统计用量，不计入估算金额。金额预算按服务商、地址和币种累计，启用后需要确认模型费率。实际扣费以服务商账单为准。
- **恢复**：备份清理只处理已有备份且内容仍相同的文件，恢复同名文件默认保留两个版本。最近 30 条分析、20 条清理记录和未完成操作清单分别经当前 Windows 用户的 DPAPI 加密保存在应用数据目录。异常退出后可检查备份和重扫，不自动重放清理任务。

### 4.6 本地规划与软件归属

- [知识库](crates/space-ai/knowledge/README.md) 只用完整路径组件匹配，按最具体的条目解释目录。软件统计在归属边界聚合，子树归属变化时扣除父级重复容量。识别软件不等于授予清理权限。
- `app/insights.rs` 将当前浏览目录下的本地候选交给规划器，排除受保护、忽略、保留软件和近期变动项。时间取子树内最新的修改或创建时间。保守、均衡、深度分别允许至 Tier 0、1、2；父子路径不同时入选。结果不自动勾选。只有主动点击 AI 解读才发送方案摘要和至多 20 项；解释使用纯问答模式。
- `SCHIS2` 快照保存不完整的范围，兼容 `SCHIS1`。基准选择近期同权限、根可读的快照，跳过两次扫描不完整的子树及受影响的上级汇总。增长问答优先附带互不重叠的增量，普通追问仅附精简上下文。

### 4.7 工作区操作

在“空间分析”切换分布图、混合、列表，拖动混合视图分界条调整比例。点击聚合块可查看其中的小项目。Ctrl 多选、Shift 连选列表项、Ctrl+C 复制路径、Alt+Enter 查看属性。点击助手建议定位项目；右键可保护路径或忽略建议。在设置中选择紧凑、标准、舒适三档信息密度。扫描根目录的详情提供 JSON 摘要导出，导出文件包含本机路径。

---

## 5. 被考虑但未采用的方案与取舍

1. **直接依赖 `gpui-component` 还是纯 `gpui 0.3.0` 起步**：
   - `gpui-component 1.1.0` 功能丰富但引入大量传递依赖（如 tree-sitter、图表与编辑器子系统），首次编译重且主题偏 shadcn 风格。
   - **取舍**：阶段 1 直接基于官方独立版 `gpui = "0.3.0"` + `gpui_platform = "0.3.0"` 构建轻量 Apple 风格控件与自定义 Treemap 画布，编译快、视觉 100% 可控；后续若需要富 Markdown 表格再按需引入最小解析器（如 `pulldown-cmark`）。
2. **是否调用外部 WizTree64.exe 扫描**：
   - 外部闭源二进制无法随开源项目分发且依赖巨型 CSV 中转。
   - **取舍**：阶段 1 实现纯 Rust Win32 多线程扫描，阶段 2 原生接入管理员模式 NTFS MFT 读取，内存树直接供 Treemap 与 AI 复用。
3. **API Key 存储方式**：
   - 明文 JSON 存在泄露风险。
   - **取舍**：在 Windows 上直接使用 `CryptProtectData`（DPAPI 当前用户密钥）加密后落盘，日志与错误信息强制执行 Key 脱敏。

---

## 6. 分阶段演进与验证策略

| 阶段 | 交付范围 | 验收标准 |
|---|---|---|
| **阶段 1（当前）** | Workspace 骨架、`space-core`（Win32 并行扫描 + Arena 树 + Squarified Treemap + 筛选 DSL）、`space-ai`（四协议配置模型 + DPAPI 凭据 + 本次/剩余额度追踪 + 红线与快筛规则 + 树摘要生成器）、`space-app`（Apple 风格 GPUI 窗口、自定义 Treemap 画布、Inspector 与额度胶囊） | `cargo test` 全量通过；`space-app` 编译无警告并可实际启动扫描任意 Windows 目录/磁盘 |
| **阶段 2** | 管理员模式 NTFS MFT 极速扫描 + 硬链接 FRN 去重、UAC 提权重扫、历史扫描快照与增长对比、三阶段 xxh3 查重视图 | C 盘管理员扫描秒级完成；硬链接不重复计数；可展示相对上次扫描的增量排行 |
| **阶段 3** | 真实 HTTP 流式 AI 对话（含自定义中转站）、右键方块“问 AI”、全盘双层智能诊断报告与用量持久化 | 验证模型拉取、流式返回和用量统计，错误日志不泄露 Key |
| **阶段 4** | 安全清理闭环（进程占用检测、回收站、Tier 1/2 跨盘备份与 `manifest.json`、官方命令、`GetDiskFreeSpaceExW` 真实释放计量、7 天观察期一键回滚） | 隔离目录实测“勾选清理 → 空间差值校验 → 一键回滚完整恢复” |
