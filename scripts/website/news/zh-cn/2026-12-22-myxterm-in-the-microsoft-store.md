---
title: MyXterm 已上架 Microsoft Store
slug: myxterm-in-the-microsoft-store
publish: 2026-12-22
kind: announcement
summary: MyXterm 现已在 Microsoft Store 上架，免费。目前提供 0.1.2；0.1.5 正在认证中，之后会以更新的形式推送。
source: 569b0ef6ef58
---

**2027 年 1 月 1 日更新：** Store 现在提供 1.0.0 版本。

MyXterm 现已在 Microsoft Store 上架：[从 Microsoft Store 获取 MyXterm](https://apps.microsoft.com/detail/9P17PJMVCL8P)。和其他任何获取方式一样，它是免费的，发布者是 Pavel Stegnii。如果你习惯在 Windows 上从应用商店安装工具，从今天起就可以这样安装 MyXterm。Store 版本需要 Windows 11；在 Windows 10 上请使用 .zip 或 .msi。

## 现在能拿到哪个版本

Store 目前提供的是 **0.1.2**。这是我们第一次提交的软件包，因为声明了受限功能（restricted capabilities），从 12 月 12 日起一直在等待认证。它不是最新版本。

我们已于 12 月 22 日提交 **0.1.5**，目前正在认证中。Microsoft 批准后，Store 会自动更新应用，你什么都不用做。这通常需要几天时间，但我们无法承诺具体日期。如果现在就想用 0.1.5，请选择下面的其他安装包。

## Store 版本有什么不同

- **没有 SmartScreen 警告。** Store 版本由 Microsoft 签名，因此 Windows 不会显示“未知发布者”警告；我们未签名的 .zip 和 .msi 文件则会触发它。
- **更新来自 Store。** 内置更新程序不适用于 Store 版本，由 Store 负责保持最新。
- **同一个应用，同样免费。** 就是同一个免费的 MyXterm，没有付费版，也没有许可证密钥。

## 其他安装方式照旧

没有任何东西被取消。你仍然可以使用：

- 便携版 .zip，数据保存在程序旁边，可以从 U 盘运行；
- .msi 安装程序；
- Scoop；
- Chocolatey，使用 `choco install myxterm`。

每种方式的步骤见 [Windows 下载页面](/download-windows)。winget 软件包在计划中，但目前还没有。直接从我们这里下载的 Windows 文件仍然没有代码签名，所以 SmartScreen 会对它们发出警告。运行前请校验下载文件的 SHA-256。

## 告诉我们

如果你从 Store 安装了 MyXterm，我们很想知道使用情况，尤其是如果有什么地方和你以前用的 .zip 或 .msi 版本表现不同。欢迎在 [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) 发起讨论，或[提交 issue](https://github.com/adramelech/MyXterm/issues)。修复通常在几小时到几天内完成。
