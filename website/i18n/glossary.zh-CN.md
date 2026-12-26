# Simplified Chinese glossary for myxterm.org/zh-cn/

For translators and reviewers of website/i18n/zh-CN.toml (not created yet). The reader is a network engineer, sysadmin or SRE in Mainland China who knows the English terms and uses many of them in Chinese. Write for them, not word for word: a Chinese technical writer's sentence, 简体中文 as written in Mainland China (zh-CN), informal-polite 你 (Microsoft's Simplified Chinese style guide asks for 你, not 您), facts exactly as in the English source. The app glossary this file follows is `l10n/glossary/zh-CN.md` (with its sources); the app strings are in `l10n/app/zh-CN.toml`.

## Never translated

- Product and company names: MyXterm, MobaXterm, Mobatek, PuTTY, SecureCRT, VanDyke, Termius, Royal TS / TSX,
  Remote Desktop Manager, Devolutions, Tabby, Xshell, NetSarang, OpenSSH, GitHub (GitHub Releases, GitHub Actions,
  GitHub Discussions), Homebrew, MacPorts, Remmina, FreeRDP, TigerVNC, RealVNC, TightVNC, UltraVNC, 1Password,
  Bitwarden, KeePassXC, GNOME Keyring, KWallet, Secret Service, Wine, PlayOnMac, CrossOver, Zed, GPUI, Rust,
  JetBrains Mono, Windows App (Microsoft's RDP client).
- Protocols and standards: SSH, SFTP, FTP/FTPS, Telnet, RDP, VNC, mosh, SOCKS, X11, Wayland, Vulkan, Direct3D, D-Bus,
  OSC 7, MFA, keyboard-interactive, ProxyJump, ed25519, SHA-256, DCO, CI, GPU, CLI.
- Environment tags as the app shows them: PROD, STG, LAB (in running text "staging" and "lab" may stay as in English).
- Everything in `<code>`, `<kbd>`, `<pre>`: commands, paths, file names, keys, package names, feature IDs (APP-102).
  Keys stay as printed on the site (Ctrl, Shift, Alt, Insert, Enter, Esc), with no 键 added: the app shows them so, and the Microsoft style guide says the same.
- Licence names: Apache-2.0, Apache License 2.0, MIT.
- **The app's own UI labels use exactly the app's zh-CN strings** from `l10n/app/zh-CN.toml` (the app interface is translated; the old rule "UI labels stay English" is replaced). Use the Chinese label the reader sees, in curly quotes: “主机”页面, “会话”侧边栏, “文件”面板, “Commander”, menu paths with " > " as the app writes them (“文件 > 导入 MobaXterm 会话”), “在 N 台主机上运行”. If a label is not yet in the catalog, take the nearest catalog wording (one term, one translation) and put the English label in parentheses at its first mention: 文件面板（Files）. Until the app ships zh-CN, the first mention of a label may carry the English label in parentheses.
- Third-party UI labels: give the Chinese label the reader sees on a Chinese system, then the English one in parentheses at the first step. Verified from opened Apple and Microsoft Learn pages: macOS “系统设置” (System Settings) > “隐私与安全性” (Privacy & Security) > “仍要打开” (Open Anyway); “钥匙串访问” (Keychain Access); “屏幕共享” (Screen Sharing); Windows “凭据管理器” (Credential Manager); “远程桌面连接” (Remote Desktop Connection). Not verified from an opened page, check on a Chinese system before use: Windows SmartScreen “更多信息” (More info) and “仍要运行” (Run anyway), “全部提取” (Extract All).
- Plates on the site: PREVIEW and RC1 stay (PREVIEW matches the preview-… release tags; RC1 is the release-candidate plate since 2026-12-03, replacing PRE-ALPHA).

## Established Chinese technical terms

| English | Chinese |
|---|---|
| SSH client | SSH 客户端 |
| SFTP client | SFTP 客户端 |
| connection manager | 连接管理器 (SSH connection manager: SSH 连接管理器) |
| SSH manager | SSH 管理器 |
| MobaXterm alternative | MobaXterm 替代品 (title, heading); MobaXterm 的替代品 (running text) |
| free, open-source | 免费开源 (compound: 免费开源的 SSH 客户端). Never 自由, which means libre. |
| free forever | 永久免费 |
| release candidate | 候选版本 (RC); “这是一个候选版本”, “第一个候选版本 (RC1)” |
| stable release | 稳定版 |
| preview build | 预览版 (unsigned preview build: 未签名的预览版) |
| code-signed / signed and notarized | 已代码签名 / 已签名并经 Apple 公证 (公证 not verified from an opened Apple page, see open questions) |
| unsigned | 未签名 |
| signed release | 已签名的版本 |
| build from source | 从源代码构建 |
| source code | 源代码 |
| installer (.msi) | 安装程序 |
| installation package (.deb, .rpm) | 安装包 |
| portable (.zip, .tar.gz) | 便携版 |
| package manager (Scoop, Homebrew) | 包管理器 |
| release notes | 发行说明 |
| changelog | 变更日志 |
| known limitations | 已知限制 |
| known issues | 已知问题 |
| roadmap | 路线图 |
| comparison / feature comparison | 对比 / 功能对比 |
| download | 下载 (the download page: 下载页面) |
| getting started | 快速入门 |
| how-to guide | 指南 (a question title may stay "如何…") |
| troubleshooting | 故障排除 |
| FAQ | 常见问题 |
| privacy | 隐私 |
| telemetry | 遥测 ("no telemetry": 无遥测) |
| licence key | 许可证密钥 |
| paid edition | 付费版 |
| issue (GitHub) | Issue (also 问题 in running text) |
| discussion (GitHub) | 讨论 |
| report an issue | 报告问题 |
| contributing | 参与贡献 |
| saved hosts / sessions | 已保存的主机 / 会话 |
| session | 会话 (SSH 会话, 远程会话) |
| tab / tabbed terminals | 标签页 / 标签页式终端 |
| pane / split panes | 窗格 / 拆分窗格 |
| jump host | 跳板机 |
| hop chain | 跳板链 |
| host key / fingerprint | 主机密钥 / 指纹 |
| a changed host key is a hard stop | 主机密钥变更时会直接中止连接 |
| tunnel | 隧道 (SSH 隧道) |
| serial console / port | 串口控制台 / 串口 |
| keychain (generic, OS keychain) | 系统钥匙串 |
| macOS Keychain / login keychain | macOS 钥匙串 / “登录”钥匙串 |
| Windows Credential Manager | Windows 凭据管理器 |
| credentials | 凭据 |
| secrets | 机密 |
| passphrase | 密码短语 |
| vault | 密码库 |
| identity strip | 身份栏 |
| environment tag | 环境标签 |
| production (hosts) | 生产环境, 生产主机 |
| paste guard | 粘贴保护 |
| scrollback | 回滚缓冲区 |
| command palette | 命令面板 |
| verified transfers | 已校验的传输 |
| snippets | 片段 |
| multi-input | 同步输入 |
| demo mode / synthetic demo data | 演示模式 / 虚构的演示数据 |
| partial / planned (status) | 部分完成 / 计划中 |
| workflow artifact (GitHub Actions) | 工作流产物 |
| remote desktop | 远程桌面 |

## Phrases to avoid

On the comparison pages and everywhere else (the English rules in website/README.md apply in every language):

- “免费版 MobaXterm”, “MobaXterm 免费版” (MyXterm is not a version of MobaXterm), “MobaXterm 克隆”, “MobaXterm 2”, “适用于 Mac/Linux 的 MobaXterm” as a description of MyXterm. Allowed: “适用于 Mac 的 MobaXterm 替代品”, and the question “有适用于 Mac 的 MobaXterm 吗？” answered with the sourced fact.
- “最好”, “最快”, “第一”, “顶级”, “专业级” as a claim, and any claim the English page does not make. Chinese software marketing uses these freely (and Chinese advertising rules restrict them); the site does not.
- Anything about how the text was produced.
- Needless Latin where Chinese is settled: write 下载 (not download), 登录 (not 登陆), 功能 (not feature), 点击 (not click). Settled loanwords stay: Shell, Shell 脚本, commit, push, pull request, plugin, hash.
- 您: never; 你 throughout.

The `banned` list in the language's toml (when it is created) enforces the first two groups; `keep` lists the names that must survive.

## Typography

- Full-width punctuation `，。：；？！（）、` in Chinese sentences, no space between full-width punctuation and neighbours. Complete English sentences, product names, code and URLs keep half-width punctuation.
- Quotes “…” with ‘…’ inside; not 「」. A `<q>` element gets quotes from `lang="zh-CN"`.
- One space between Han characters and Latin letters or digits (“SSH 密钥”, “共 3 个会话”), none between a number and a calendar unit.
- Numbers: 10,000 (comma thousands separator), 9.9 MB, with a space before the unit; dates 2026年12月4日 (or 2026-12-04 in tables); prices as the vendor publishes them ($10, €65). Percent without space (15%).
- Ellipsis: "…". No em dash: use a comma, a colon or a new sentence. Ranges keep the en dash.
- Lists and headings: no full stop after a heading or a single-word item.
- Register: 你 (lowercase, no honorific 您).
