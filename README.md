# FerraSSH

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.85%2B-orange.svg)](https://www.rust-lang.org/)

跨平台纯 Rust 原生 SSH / SFTP 桌面客户端（无 WebView）。终端、文件传输、会话与凭据管理、主机监控、集群管理与 AI 助手放在同一个本地原生应用里，用来替代 Xshell + XFTP 这类组合工具。

- 主页：[https://hyrubik.com/#/products/ferrassh](https://hyrubik.com/#/products/ferrassh)
- 仓库：[https://github.com/ferra-ssh/ferrassh](https://github.com/ferra-ssh/ferrassh)
- 维护：贵州力贤网络科技有限公司
- 许可：[MIT](./LICENSE)

## 功能

- **SSH 终端**：PTY（`xterm-256color`）、DirectWrite/GPU 原生渲染、缩放、IME、括号粘贴、本地回显、UTF-8 / 中文 / emoji
- **SFTP**：双栏浏览、上传下载、冲突处理、删除、新建、流式传输、进度停靠栏、拖拽上传
- **会话**：分组与拖拽、跳板机（Jump Host / `direct-tcpip`）、四种主题与护眼终端配色
- **主机密钥**：首次连接记录 SHA-256 指纹，变更则拒绝连接
- **算法**：会话级 `modern` / `compatible` / `legacy`，方便连老设备
- **保险库**：主密码 → Argon2id → AES-256-GCM，SQLite 本地存储；锁定后密钥清零
- **监控**：当前会话的主机实时指标、网卡流量、防火墙与登录/认证日志
- **集群**：多节点项目管理、实时指标汇总与集群 AI 运维
- **AI 助手**：多模型供应商、知识库管理、危险命令拦截确认
- **更新**：`latest.json` 与安装包同级分发

## 架构

| 层 | 实现 |
|---|---|
| 桌面界面 | `crates/ferrassh`：纯 Rust 原生界面（egui / eframe + glow + DirectWrite） |
| 核心库 | `crates/ferra-core`：SSH、SFTP、VT、保险库、传输、监控 |
| SSH / SFTP | [russh](https://crates.io/crates/russh) + [russh-sftp](https://crates.io/crates/russh-sftp)，Tokio 异步，无 OpenSSL |
| 终端仿真 | [alacritty_terminal](https://crates.io/crates/alacritty_terminal) |
| 同步节点 | `crates/ferra-syncd`（只存密文 blob + revision） |

```
crates/ferrassh/      纯 Rust 原生桌面客户端
        │
        ▼
   ferra-core         协议与业务核心
      ├── russh / russh-sftp
      └── alacritty_terminal
```

## 环境

- Rust 1.85+
- Windows：MSVC，配置见 `.cargo/config.toml`
- macOS / Linux：在目标系统上本地编译，不做交叉编译

## 开发

```bash
git clone https://github.com/ferra-ssh/ferrassh.git
cd ferrassh

# 运行纯 Rust 桌面客户端
cargo run -p ferrassh

# 发布构建
cargo build --release -p ferrassh

# 测试
cargo test --workspace

# 可选：同步服务
cargo run -p ferra-syncd
# FERRASSH_SYNCD_BIND=0.0.0.0:7749
```

## 打包

打包结果按平台区分目录输出到 `dist/`，每个平台目录下包含安装包和对应的 `latest.json`（含版本号、下载地址与 SHA-256 校验值）：

```text
dist/
├── windows/
│   ├── FerraSSH-<version>-x64-Setup.exe
│   └── latest.json
├── linux/
│   ├── FerraSSH-<version>-linux-<arch>.tar.gz
│   └── latest.json
└── mac/
    ├── FerraSSH-<version>-macos-<arch>.dmg
    └── latest.json
```

```powershell
# Windows（Inno Setup）
.\scripts\pack.ps1
```

```bash
# Linux / macOS（自动识别当前系统，或传入 linux / mac）
bash ./scripts/pack.sh
```

更新通道默认地址：
- Windows：`http://39.97.184.134:9000/updates/ferrassh/win/`
- macOS：`http://39.97.184.134:9000/updates/ferrassh/mac/`
- Linux：`http://39.97.184.134:9000/updates/ferrassh/linux/`

本机保险库和用户数据不会打进安装包。

## 目录

```
crates/ferrassh/      纯 Rust 原生桌面客户端
crates/ferra-core/    SSH / SFTP / VT / 保险库 / 监控核心库
crates/ferra-syncd/   同步服务
packaging/            各平台打包脚本与配置
scripts/              更新说明与图标脚本
```

## 安全

- 主密码不写盘；解锁后的密钥只在内存里，锁定时 `zeroize`
- 默认用现代算法；`legacy` 会打开弱算法，只给老交换机 / 防火墙用，按会话显式打开
- 主机密钥变了就断开，降低中间人风险
- `ferra-syncd` 只看得到密文，解不开内容
- Issue / PR 里不要贴真实密码、私钥

发现问题请私下联系维护方，别在公开 Issue 里贴可利用细节。

## 贡献

1. Fork，开分支
2. 改动尽量小；协议相关逻辑优先放 `ferra-core`
3. 该补测试就补
4. PR 写清楚改了什么、为什么

大改动建议先开 Issue 商量。

## 版本

版本号见 Cargo workspace（当前 **0.2.11**）。  
发版说明在 `scripts/update-notes.txt`。

## 许可

MIT © 2026 贵州力贤网络科技有限公司，见 [LICENSE](./LICENSE)。

软件按现状提供。上线前请自行评估安全与备份策略；启用 `legacy` 即表示接受弱算法风险。
