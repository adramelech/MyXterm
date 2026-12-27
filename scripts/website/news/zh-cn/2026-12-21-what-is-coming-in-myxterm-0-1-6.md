---
title: MyXterm 0.1.6 将带来什么
slug: what-is-coming-in-myxterm-0-1-6
publish: 2026-12-21
kind: announcement
summary: MyXterm 0.1.6 的计划：连同密码导入 MobaXterm、服务器监视器、一次性验证码、传输队列、远程文件预览等。以上全部仍在计划中。
source: af5229f90db6
---

*该版本已于 2026 年 12 月 27 日以 [MyXterm 1.0.0](/docs/changelog#v1.0.0) 的名称发布。以下计划保留原文。*

这是 MyXterm 0.1.6 的计划，0.1.6 是 0.1.5 之后的版本。**以下内容全部是计划，尚未完成。**顺序可能调整，较小的事项可能推迟到 0.1.7。

## 已合并到 0.1.6 的修复

- Windows 便携版又可以自行更新了（[#435](https://github.com/adramelech/MyXterm/issues/435)）。应用内更新程序已修复。
- 网站现在提供更新元数据的签名副本，因此即使 GitHub 很慢或无法访问，检查更新仍然可用。

## 0.1.6 计划内容

1. **导入 MobaXterm 时带上已保存的密码和密钥路径。**需要您主动启用。您输入 MobaXterm 主密码，密码会直接存入系统钥匙串，解密后的内容不会写入磁盘。
2. SSH 会话的**服务器监视器**：CPU、内存、磁盘、网络和占用最高的进程。只读；仅在面板打开时才轮询。
3. **一次性验证码（TOTP 和 HOTP）**保存在系统钥匙串中，支持二维码导入。验证码只会填入与其绑定的主机。
4. **传输队列**，支持暂停、继续和重试。
5. **无需下载即可预览远程文件**：文本、JSON、CSV 和图片。
6. 终端行旁的**时间戳**；点击 IP 地址或 host:port 即可打开会话。
7. 终端的**背景图片和半透明效果**。默认关闭。主机身份条和 PROD 标记始终保持不透明。
8. **从 Xshell 和 WindTerm 导入。**
9. **将全部设置加密导出**到一个文件。除非勾选“包含机密”，否则不包含密码；勾选后，密码会存放在加密文件内。
10. **会话侧边栏：**拖动调整宽度（会记住宽度）、手动排列文件夹顺序，以及自定义分区标题（[#448](https://github.com/adramelech/MyXterm/issues/448)）。
11. **Windows ARM64 版本**，以及面向较旧系统的 Linux 版本（glibc 2.31，Ubuntu 20.04）。
12. 针对 TurboVNC 的 VNC 修复（[#445](https://github.com/adramelech/MyXterm/issues/445)、[#422](https://github.com/adramelech/MyXterm/issues/422)），以及 GitHub 上反馈的一些较小修复。

## 稍后，0.1.7

Docker 面板、加密同步到您自己的 WebDAV 或 S3、应用锁、托盘图标，以及每个会话的备注。

[路线图](/roadmap#planned-0-1-6)中有同样的清单。缺少什么，或发现了 bug？请在 [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) 发起讨论，或[提交 issue](https://github.com/adramelech/MyXterm/issues)。我们通常在数小时内修复，最晚几天。
