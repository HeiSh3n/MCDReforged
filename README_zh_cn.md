MCDReforged-rs
--------

[![CI](https://github.com/HeiSh3n/MCDReforged/actions/workflows/ci.yml/badge.svg)](https://github.com/HeiSh3n/MCDReforged/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/rust-stable-orange.svg?logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-LGPL--3.0--only-blue.svg)](LICENSE)

![MCDR-banner](logo/images/logo_long.png)

[English](README.md) | **简中** | [繁中](README_zh_tw.md)

> 这是一个基于 Rust 的 Minecraft 服务端控制工具

MCDReforged（以下简称 MCDR）是一个可以在完全不对 Minecraft 服务端进行修改的情况下，通过可自定义的插件系统，提供对服务端的管理能力的工具

小至计算器、高亮玩家、b 站弹幕姬，大至操控计分板、管理结构文件、自助备份回档，都可以通过 MCDR 及相配套的插件实现

本项目是 [MCDReforged](https://github.com/MCDReforged/MCDReforged) v2.16.3 的 Rust 移植版，原项目由 Fallen_Breath 及其贡献者开发。非常感谢他们，也感谢 chino_desu 以及他的 [MCDaemon 1.0](https://github.com/kafuuchino-desu/MCDaemon) 提出了这样一个超棒的点子

## 优势

- 运行于服务端之上，完全不需要修改服务端，保留原汁原味的原版特性
- 可热重载的插件系统，无需重启服务端即可更新插件
- 多平台/服务端的兼容性，支持在 Linux / Windows / macOS 下运行 vanilla、paper 以及 bungeecord 等服务端
- 使用 Rust 编写的原生核心，兼容现有的 MCDR 插件

## 它是如何工作的？

MCDR 将服务端作为一个子进程启动，因此它便拥有了控制服务端标准输入/输出流的能力

Minecraft 服务器的控制台输出拥有着稳定的输出格式，并包含着大量与服务器有关的有用信息（如玩家聊天信息）。
借此，MCDR 可以解析并分析服务端输出，将他们抽象成不同的事件并派发给插件进行响应

在 Minecraft 内置命令系统的帮助下，MCDR 可以通过向服务端标准输入流发送 Minecraft 命令来与 Minecraft 服务器做出交互

就这样！如果你愿意的话，你可以将 MCDR 视为一个盯着服务端控制台看的，可以根据服务端的输出快速地做出响应并向服务端输入相关命令的，一个机器人

## 安装

构建 MCDR 需要 [Rust](https://www.rust-lang.org/tools/install) 工具链，运行插件需要 Python 3.9+（及其动态库）

```bash
cargo build --release
./target/release/mcdreforged init
./target/release/mcdreforged start
```

或使用 Docker：

```bash
docker build -f docker/Dockerfile -t mcdreforged .
```

## 插件

[这里](https://github.com/MCDReforged/PluginCatalogue) 是一个 MCDR 的插件收集仓库。插件使用 Python 编写

## 文档

想要了解更多关于 MCDR 的详情？去看文档吧 https://docs.mcdreforged.com/zh_CN/latest/ 。本移植版的差异见 [docs/rust_port.md](docs/rust_port.md)
