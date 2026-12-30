---
title: MyXterm 下一版：RDP 连接 Windows Server 2012 R2，SSH 会话可只打开文件
slug: rdp-old-windows-files-only-ssh
publish: 2026-12-30
kind: announcement
summary: MyXterm 1.0.1 之后已合并：用远程桌面连接旧版 Windows 服务器、只打开文件的 SSH 会话，以及替换已变更的证书。
source: a622c86232ef
---

[MyXterm 1.0.1](/news/myxterm-1-0-1) 发布三天后，下一个版本的改动清单又变长了，其中很多由 @bolausson 编写。这些改动还没有进入正式版本：目前最新的仍是 1.0.1，而最近一次预览版（12 月 28 日）也早于这些改动。

## 新增

- **只打开文件的 SSH 会话**（[#516](https://github.com/adramelech/MyXterm/pull/516)）。有些账户只允许传输文件，不提供终端。以前 MyXterm 会先请求终端，结果会话报错结束。现在在会话编辑器中选择“打开为：仅文件”，就会直接打开双栏文件界面。如果服务器立即关闭终端，标签页会提供打开文件的选项。
- **替换已变更的证书**（[#530](https://github.com/adramelech/MyXterm/pull/530)）。Windows 大约每六个月会更新一次远程桌面证书。这时 MyXterm 会停止连接，这是应该的，但以前必须手动编辑文件才能继续。现在提示中有“替换证书…”：它会显示新旧两个指纹，并再次确认。对于 PROD 主机，需要输入新指纹的末尾几位。适用于 RDP、RD 网关、FTPS 和 S3。
- **窗口空间更充裕**，作者 @bolausson。会话列表和文件面板有了拖动手柄，可以隐藏面板或调整宽度（[#522](https://github.com/adramelech/MyXterm/pull/522)）；传输列表可以单独调整高度（[#531](https://github.com/adramelech/MyXterm/pull/531)）；紧凑的会话列表能显示更多行（[#533](https://github.com/adramelech/MyXterm/pull/533)）。
- **更容易找到**，作者 @bolausson。会话的文件夹和已保存的登录信息可以从带搜索的列表中选择（[#518](https://github.com/adramelech/MyXterm/pull/518)），所有导入方式都集中在一个子菜单里（[#519](https://github.com/adramelech/MyXterm/pull/519)）。
- **复制消息中的文字**，作者 @bolausson：错误信息或指纹可以直接从提示中复制（[#532](https://github.com/adramelech/MyXterm/pull/532)）。

## 修复

- **用远程桌面连接 Windows Server 2012 R2 和 2008 R2**（[#534](https://github.com/adramelech/MyXterm/pull/534)）。使用 Windows 自己生成的证书时，这些服务器只提供较旧的加密套件，连接会在 TLS 握手时中断。现在 MyXterm 会把其中一种作为最后的选择，因此较新的服务器仍会使用更好的套件。这时标签页会显示“旧加密套件”。Windows Server 2008 R2 还需要安装微软的更新 KB3080079。
- **关闭标签页可能中断复制**（[#527](https://github.com/adramelech/MyXterm/pull/527)），由 @bolausson 修复。如果 shell 已经结束而文件仍在复制，标签页会不加询问直接关闭。现在会先询问。
- **颜色清晰可读**（[#530](https://github.com/adramelech/MyXterm/pull/530)）。彩色背景上的文字，例如 Midnight Commander 或 htop 中的文字，在每种配色方案下都能看清。

## 尚未测试

- RDP 的修复是用一台只保留 2012 R2 加密套件的 Windows Server 2022 试过的，没有用真正的 2012 R2 或 2008 R2 试过。
- 替换证书用 FTPS 和远程桌面手动试过，没有用 RD 网关或 S3 试过。
- 传输列表的高度、紧凑列表、从消息中复制文字以及关闭前的询问，只在 Windows 11 上手动试过。

## 在下一个版本之前

旧版 Windows 服务器现在就会断开连接？请在远程桌面标签页中点击“在系统客户端中打开”，这样会由系统自带的程序建立连接。如果证书变了，请先核对指纹。提示中会指出需要从 `cert_pins.txt` 中删除哪一行。

第一次在 MyXterm 中使用远程桌面？可以阅读[在 Mac 上使用 RDP](/articles/free-rdp-client-mac)或[通过 RD 网关连接](/articles/rd-gateway-client-mac-windows-linux)。关于文件，请看[终端旁边的 SFTP](/articles/sftp-side-panel-ssh-terminal)。

你还在使用真正的 Windows Server 2012 R2 吗？请在 [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) 告诉我们效果如何，或者[提交 issue](https://github.com/adramelech/MyXterm/issues)。我们通常在几小时到几天内修复。
