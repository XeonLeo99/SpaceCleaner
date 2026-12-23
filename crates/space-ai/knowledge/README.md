# Windows 软件目录知识库

每个 JSON 文件对应一个 `category`。修改已有分类只需增加 `entries`；新增分类时还要在 `src/knowledge.rs` 的 `SOURCES` 中加入 `include_str!`。规则随应用编译，进程首次查询时解析并建立索引。匹配和统计不访问磁盘或网络。

```json
{
  "software": "示例软件",
  "paths": ["%LOCALAPPDATA%/Example/App", "%EXAMPLE_HOME%"],
  "description": "客户端配置、项目和本地工作文件。",
  "side_effect": "移除可能导致未同步内容丢失。",
  "regenerable": false,
  "related_processes": ["example.exe"]
}
```

- `paths` 是绝对目录模板，按组件匹配，忽略大小写。不同位置的同一软件使用相同的 `software` 名称。更具体的条目覆盖父级说明。`regenerable` 是内容属性，不授予清理权限。
- `%USERPROFILE%`、`%LOCALAPPDATA%`、`%APPDATA%` 匹配任意盘根下 `Users/<单个用户名>` 及其标准 AppData 子目录。`{profile}` 限定为 Chromium 的 `Default`、`Guest Profile` 或 `Profile <数字>`。不支持跨目录通配符。
- `%SystemDrive%` 锚定系统盘，`%SystemRoot%`、`%ProgramData%`、`%ProgramFiles%`、`%ProgramFiles(x86)%` 使用对应的标准目录。`%DRIVE%` 锚定任意本地盘根，只适合结构明确的路径，例如 `SteamLibrary/steamapps`。
- 软件环境变量（如 `%CARGO_HOME%`）和重定向的用户目录只补充归属，未设置、相对路径、盘根和包含跳转的值不生效。环境变量在首次建索引时读取。
- 默认只识别归属。只有经过审核的特定子目录才写 `cleanup`，由 `rules::classify_path` 先检查安全红线再返回风险等级。`action` 是说明文字，不可执行。pip、npm 的 `root_only` 限制仅缓存根目录匹配官方命令；目录内文件不继承该授权。
- 树中的手动和 AI 候选使用 `rules::eligible_node` 复核。未知普通文件可以手动确认；候选目录必须有规则。`knowledge::summarize` 的 `roots` 用于定位，`bytes` 包含不可清理数据，`low_risk_bytes` 仅计入通过复核的 Tier0 容量，不应用总容量直接发起清理。

修改规则后运行 `cargo test --locked -p space-ai --lib knowledge` 和 `cargo test --locked -p space-ai --lib rules`，检查正例、同名反例、红线、归属与分级是否一致。
