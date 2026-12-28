---
title: MyXterm 1.0.1 之后：老旧服务器上的 RSA 密钥，更短的会话列表
slug: after-1-0-1-old-servers-session-list
publish: 2026-12-28
summary: 已为 MyXterm 1.0.1 之后的版本合并：RSA 密钥可用于早于 OpenSSH 7.2 的 SSH 服务器，会话列表的分组可以折叠，另有五处修复。
source: c014c6aacaaf
---

[MyXterm 1.0.1](/news/myxterm-1-0-1) 发布一天后，下一个版本的首批改动已经合并，其中大部分来自给我们写信的用户。它们还没有进入正式版本：目前最新的仍是 1.0.1。

## 新增

**折叠会话列表的分组。** 在侧边栏点击“本地”、“收藏”或 `~/.ssh/config`，该分组就会折叠。如果 `~/.ssh/config` 很长，你自己的文件夹又能一眼看到了。会话数量仍然显示，筛选时也能找到折叠起来的会话，下次启动时会保持原样。命令面板中也有同样的命令：“折叠或展开…”。看不见的会话不再处于选中状态，因此按 Delete 不会误删它。作者：@bolausson（[#508](https://github.com/adramelech/MyXterm/pull/508)）。

## 修复

- **老旧 SSH 服务器上的 RSA 密钥**（[#501](https://github.com/adramelech/MyXterm/issues/501)）。OpenSSH 7.2 之前的服务器不会说明自己接受哪些签名。这时 MyXterm 自己的 SSH 引擎会使用 SHA-256 签名，即使已经打开“使用我的 RSA 密钥的 SHA-1 签名（ssh-rsa）”也一样，于是旧服务器拒绝了密钥。现在这个开关在这种情况下也会生效。由于 SHA-1 强度较弱，它默认关闭，并且按会话设置。密钥被拒绝时，提示信息会指出这个开关。
- **点了没有反应的更新按钮**（[#502](https://github.com/adramelech/MyXterm/issues/502)）。在 Windows 上，MyXterm 以管理员身份运行时不会安装更新；如果关闭了用户账户控制，它就始终以管理员身份运行。现在“更新”页面会说明原因，并提供在浏览器中下载的选项。
- **三个键盘问题**，由 @bolausson 发现并修复（[#489](https://github.com/adramelech/MyXterm/discussions/489)）。关闭通知列表后，输入的内容会重新进入终端。“仅查看”会保留你在“撰写文本…”中写好的内容，再按同一个快捷键即可解锁窗格。退出复制模式时 Esc 按得过久，也不会再传给程序。

## 改进

**网络扫描**在无法读取 ARP 表（电脑保存的本地网络设备列表）时，会用 ping 询问没有响应的设备。以前这些设备会被漏掉。

## 尚未测试

- 折叠分组只在 Windows 11 上手动试过。Linux 上有自动化测试，macOS 上没有试过。
- RSA 的修复用真实的 OpenSSH 6.8 试过，没有用老旧的交换机或路由器试过。
- 更新页面、网络扫描和键盘方面的修复，目前还没有手动测试结果可以报告。

## 在下一个版本之前

老旧服务器现在就拒绝你的 RSA 密钥？请编辑会话，在“高级 SSH”中关闭内置 SSH 引擎，这样会由系统的 OpenSSH 建立连接。如果错误与主机密钥有关，请看我们关于[“no matching host key type found”](/articles/ssh-no-matching-host-key-type-ssh-rsa)的文章，里面有需要的配置行。

如果更新按钮没有反应，请从[下载页面](/download)获取 1.0.1。包含最新代码的预览版在 [GitHub Releases](https://github.com/adramelech/MyXterm/releases) 上，仅供试用，不要用于生产主机。

你有 MyXterm 连不上的老设备吗？请[提交 issue](https://github.com/adramelech/MyXterm/issues)，或在 [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) 中留言。我们通常在几小时到几天内修复。
