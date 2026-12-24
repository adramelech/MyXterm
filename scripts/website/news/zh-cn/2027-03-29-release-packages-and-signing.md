---
title: 面向各操作系统的发布包，以及哪些已经签名
slug: release-packages-and-signing
publish: 2027-03-29
summary: 一次发布运行即可为 macOS、Windows 和 Linux 构建安装包。Mac 版应用已签名并经 Apple 公证；Windows 和 Linux 尚未签名。这意味着什么，以及后续计划。
source: 0a95ac7cd203
---

自 2026年11月28日起，MyXterm 的发布工作流会生成真正可安装的软件包，而不再只是 zip 文件（[503740a](https://github.com/adramelech/MyXterm/commit/503740a)）。首个候选版本 [v0.1.0-rc.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.1) 就是由它在 2026年12月3日产出的。本文描述的是那一天的状态。

## 构建哪些内容

一次 `release-build.yml` 运行，使用 `release` 配置并启用完整的链接时优化：

| 操作系统 | 文件 |
|---|---|
| Linux x86_64 | `.tar.gz`、`.deb`、`.rpm`、AppImage |
| macOS Apple 芯片 | `.zip` 和 `.dmg`（MyXterm.app 并附带“应用程序”链接） |
| Windows x86_64 | `.zip`、`.msi`（按机器安装，带开始菜单项），以及用于 Microsoft Store 的 `.msix` |

一个 `SHA256SUMS` 文件涵盖以上全部文件。在 Linux 上有桌面入口和 AppStream 元数据，窗口会报告 ID `org.myxterm.MyXterm`，让程序坞或任务栏把它和对应的启动器归为一组（[d2ab4b7](https://github.com/adramelech/MyXterm/commit/d2ab4b7)）。打包工具固定在确切的版本，AppImage 工具及其运行时在使用前会对照已记录的 SHA-256 校验和进行检查。

工作流会测试自己构建出来的内容：软件包元数据、AppImage、挂载后的 `.dmg`，以及 MSI 的安装、启动和卸载。自 12 月 3 日起，每个 Linux 软件包还会被启动一次，起因是便携版软件包在候选版本测试中启动即崩溃（[#107](https://github.com/adramelech/MyXterm/pull/107)）。

推送 `v*` 标签后，最终会得到一个**草稿**预发布版本，在人工审核并发布之前一直保持私有。每次合并到主分支也会生成一个预览构建，并标注为测试构建。

## 哪些已签名

- **macOS：已签名并经公证。**自 2026年12月3日的构建 0bbbf8d 起，应用和 `.dmg` 都已用项目的 Developer ID 签名并经 Apple 公证，公证票据已装订（[#98](https://github.com/adramelech/MyXterm/pull/98)，[新闻](/news/mac-signed-and-notarized)）。双击即可打开应用。
- **Windows：尚未签名。**SignPath Foundation 为开源项目免费签名，但拒绝了 2026年11月28日提交的申请：项目当时的公开知名度还不够。我们会再次申请。在此期间，SmartScreen 会显示“未知发布者”。MyXterm 已上架 [Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P)：Store 分发的内容由 Microsoft 签名，因此通过 Store 安装不会有警告。
- **Linux：尚未签名。**软件包没有 GPG 签名。已签名的 apt 和 dnf 仓库以及 Flathub 将来都有可能提供。
- **更新通知：已签名。**应用用来获知新版本的文件 `latest.json` 已用项目的发布密钥签名，应用会校验该签名（[#94](https://github.com/adramelech/MyXterm/pull/94)）。RC1 是首个带有此功能的发布版本。

计划及其进展见 [SIGNING.md](https://github.com/adramelech/MyXterm/blob/main/docs/release/SIGNING.md)。

## 在此之前

请对照 `SHA256SUMS` 检查每一个下载文件。在 Windows 上，对于校验和已核对过的文件，选择“更多信息 > 仍要运行”是可以的。不要为了运行 MyXterm 而关闭 SmartScreen 或 Gatekeeper。
