MCDReforged-rs
--------

[![CI](https://github.com/HeiSh3n/MCDReforged/actions/workflows/ci.yml/badge.svg)](https://github.com/HeiSh3n/MCDReforged/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/rust-stable-orange.svg?logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-LGPL--3.0--only-blue.svg)](LICENSE)

![MCDR-banner](logo/images/logo_long.png)

**English** | [简中](README_zh_cn.md) | [繁中](README_zh_tw.md)

> This is a Rust based Minecraft server control tool

MCDReforged (abbreviated as MCDR) is a tool which provides the management ability of the Minecraft server using custom plugin system. It doesn't need to modify or mod the original Minecraft server at all

From in-game calculator, player high-light, to manipulate scoreboard, manage structure file and backup / load backup, you can implement these by using MCDR and related plugins

This is a Rust port of [MCDReforged](https://github.com/MCDReforged/MCDReforged) v2.16.3 by Fallen_Breath and its contributors. Greatly thanks to them, and to chino_desu and his [MCDaemon 1.0](https://github.com/kafuuchino-desu/MCDaemon) for the idea of such a cool Minecraft control tool

## Advantage

- It's running above the server. It doesn't need to modify the server at all which keep everything vanilla
- Hot-reloadable plugin system. You don't need to shut down the server to update the plugins
- Multi-platform / server compatibility. Supports vanilla, paper, bungeecord etc. on Linux / Windows / macOS
- Native core written in Rust, compatible with the existing MCDR plugins

## How it works?

MCDR starts the server as a sub-process, then it has the ability to control the standard input / out stream of the server

Since the console output of a Minecraft server has a stable format and contains a large amount of useful information about the server,
e.g. player chat messages, MCDR is able to parse and analyze the server output, abstract them into different events and dispatch them towards plugins for responding

With the help of Minecraft command system, MCDR can send Minecraft commands via the standard input stream to affect the actual Minecraft server

That's it, you can even think of MCDR as a robot that stares at the server console and can quickly respond to server output and input related commands if you like

## Installation

You need a [Rust](https://www.rust-lang.org/tools/install) toolchain to build MCDR, and Python 3.9+ (with its shared library) for the plugins

```bash
cargo build --release
./target/release/mcdreforged init
./target/release/mcdreforged start
```

Or with Docker:

```bash
docker build -f docker/Dockerfile -t mcdreforged .
```

## Plugin

[Here](https://github.com/MCDReforged/PluginCatalogue) is a MCDR plugin collection repository. Plugins are written in Python

## Document

Check https://docs.mcdreforged.com/ for more details of MCDR, and [docs/rust_port.md](docs/rust_port.md) for how this port differs
