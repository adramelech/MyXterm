---
title: MyXterm 1.0：tmux 窗口作为标签页
slug: tmux-windows-as-tabs
publish: 2026-12-27
kind: announcement
summary: MyXterm 1.0 可以把 tmux 会话的每个窗口打开为单独的标签页，正常滚动，不需要前缀键，适用于 macOS、Windows 和 Linux。
source: 148b40887808
---

连接断开时，tmux 会让你的程序在服务器上继续运行。在 [MyXterm 1.0.0](/docs/changelog#v1.0.0) 中，tmux 会话的每个窗口都可以打开为**单独的标签页**，它的窗格就是该标签页的分屏。滚动、搜索和复制与其他标签页一样，不需要前缀键。它适用于 macOS、Windows 和 Linux，并且和 MyXterm 的所有功能一样免费。

![一个 tmux 会话的各个窗口显示在 MyXterm 的标签页中，当前窗口的窗格显示为分屏。](/assets/shots1120/v1-tmux-tabs-dark.png)

## 打开会话

当前标签页为 SSH 时，在搜索框中输入“tmux”，选择 **此主机的 tmux 会话…**。每个会话在列表中出现两次：

- 选它的 **名称**，会在一个标签页中打开你熟悉的 tmux，带有它的状态行和它自己的按键。
- 选 **每个窗口一个标签页**，会为每个窗口打开一个标签页。

列表的最后几行可以新建会话。一切都通过你已有的连接进行。

![MyXterm 中一台主机的 tmux 会话：每个会话可以在一个标签页中打开，也可以让每个窗口各占一个标签页。](/assets/shots1120/v1-tmux-list-dark.png)

## 更改双向同步

- 拆分标签页，tmux 就会拆分窗格。复制标签页，tmux 就会打开一个窗口。重命名标签页，窗口也会改用新名称。
- 拖动两个窗格之间的分隔线，或双击它让大小相同。 **更改拆分布局** 和缩放同样可用。
- 同事或程序打开的窗口会成为其他标签页后面的一个标签页，绝不会抢走你的键盘焦点。
- 每个窗格都有一个显示主机名称的标识栏。在标记为 PROD 的主机上，每个窗格都是 PROD。

## 不会意外结束任何东西

关闭标签页只是把它收起来：窗口及其中的程序在服务器上继续运行。MyXterm 在结束窗格或窗口之前会先询问。连接断开后，在一个标签页中按 **重新连接** ，该会话的所有标签页都会恢复，并包含这段时间里发生的内容。

## 背后的 tmux 功能

tmux 有一个控制模式 `tmux -CC`，供以自己的方式显示其窗口的程序使用。iTerm2 在 macOS 上使用它。MyXterm 在 macOS、Windows 和 Linux 上使用它，并替你启动。

## 需要什么，以及限制

- 主机上需要 tmux 3.2 或更高版本，并使用 MyXterm 自带的 SSH 引擎。macOS 和 Linux 默认使用系统的 OpenSSH：可在“编辑会话”的“高级 SSH”中更改。
- tmux 自己的按键在这些标签页中不起作用，也没有状态行。如果需要它们，请按会话名称打开。
- 最多可将 40 个窗口打开为标签页，每个窗口最多 32 个窗格。MyXterm 不会自动重新连接这些标签页。
- 我们手动试用过：在 macOS 和 Windows 11 上使用 tmux 3.2a，在 Linux 上使用 3.2a 和 3.8，没有在慢速线路上试用。

[分步说明，附 MyXterm 与 tmux 的操作对照表](/articles/tmux-windows-as-tabs)。

MyXterm 1.0.0 可在[下载页面](/download)获取。你的 tmux 表现不一样？请在 [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) 中留言，或[提交 issue](https://github.com/adramelech/MyXterm/issues)，并注明 tmux 的版本。我们通常在几小时到几天内修复。
