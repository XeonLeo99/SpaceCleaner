# SpaceCleaner

Windows x64 磁盘空间分析工具。用分布图找出大目录，按软件查看占用，再预演清理方案。扫描、查重和本地规划都不需要 API Key。

[下载与版本说明](https://github.com/XeonLeo99/SpaceCleaner/releases) · [更新日志](CHANGELOG.md) · [隐私说明](PRIVACY.md)

> **v0.3.0-beta.1 预发布准备中。** 建议先在测试文件夹扫描和预演。本次验证不覆盖真实系统上的清理与恢复，操作前请独立备份重要数据。

![SpaceCleaner 空间分析界面](docs/overview.png)

## 下载与运行

发布后，从 Releases 下载 `SpaceCleaner-windows-x64.exe` 和 `SpaceCleaner-windows-x64.exe.sha256`。将两者放在同一目录，在该目录打开 PowerShell：

```powershell
$exe = 'SpaceCleaner-windows-x64.exe'
(Get-FileHash $exe -Algorithm SHA256).Hash -eq (Get-Content "$exe.sha256").Split(' ')[0]
```

结果为 `True` 后双击运行。也可从 [Windows CI](https://github.com/XeonLeo99/SpaceCleaner/actions/workflows/ci.yml) 的成功构建下载 `SpaceCleaner-windows-x64`，先解压再校验。CI 构建保留 14 天，可能包含尚未发布的改动。

## 第一次使用

1. **扫描。** 在左侧选择磁盘或「选择文件夹…」。切换磁盘再返回时可能看到缓存结果，按 `F5` 重扫。若有目录无法读取，统计可能不完整。
2. **定位占用。** 在「空间分析」中查看大色块，或输入 `>1gb;modified<7d` 筛选近 7 天修改的大文件。以相同权限重扫同一范围后，在「空间变化」查看增长情况。对比会跳过读取不完整的目录和受影响的上级汇总。
3. **核对归属。** 「软件占用」按本地知识库匹配目录。展开查看路径，区分软件数据和缓存。软件总占用不等于可清理容量。需要保留的目录可在「空间分析」中右键选择「保护此路径」。
4. **离线规划。** 在「清理中心 → 离线规划」输入目标 GB 数，选择「保守」「均衡」或「深度」。建议从保守开始，指定要保留的软件或近期文件，再预演。预演不会删除文件；回收站和备份容量单列，不计入预计直接释放量。
5. **逐项复核。** 在「清理中心 → 待清理」核对盘符、路径、风险和处理方式。若提示文件已变化，重新扫描再决定。系统维护命令可能作用于当前目录之外，无法通过回收站撤销。操作后可查看「清理记录」和「备份与恢复」。

## 可选：使用 AI 助手

在「设置」中选择服务商，核对服务地址，填写 API Key，点击「测试连接并获取模型」，选择模型并保存。建议开启「发送前预览」：默认隐藏上级目录，但文件名、问题和对话摘录可能发送给服务商。详见[隐私说明](PRIVACY.md)。

## 扩展软件知识库

内置 [JSON 规则](crates/space-ai/knowledge/README.md) 按目录组件识别软件。新增软件默认只展示归属与影响；可清理项还须通过本地规则、扫描结果和执行前复核。

## 从源码构建

Windows x64 需要 Rust stable（MSVC）、Visual Studio C++ 构建工具和 Windows SDK。在仓库根目录运行：

```powershell
cargo test --locked -p space-core -p space-ai
cargo build --locked --release -p space-app
cargo test --locked --release -p space-app
.\target\release\space-cleaner.exe
```
