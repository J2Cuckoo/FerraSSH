# FerraSSH 生产运维专家技能库（`skills/`）

本目录遵循标准 Agent Skills 目录结构（每个技能为独立子目录 `<skill-name>/SKILL.md`，包含标准 YAML Frontmatter 元数据与可落地执行的专家 SOP），面向**中国大陆生产环境 Linux 服务器运维**（阿里云 / 腾讯云 / 华为云 / 自建机房，覆盖 Ubuntu / Debian / Rocky / Alma / CentOS / Anolis / OpenCloudOS / openEuler）。

## 技能索引

| 技能目录 | 名称 | 核心覆盖场景 |
|---|---|---|
| [`china-mirrors/`](./china-mirrors/SKILL.md) | 国内镜像源与离线加速专家 | 云厂商免流量内网源优先、APT/DNF/APK 换源、Docker/containerd、pip/npm/Cargo/Go/Maven 加速、纯离线内网仓库 |
| [`project-deployment/`](./project-deployment/SKILL.md) | 全栈项目上线与零停机部署专家 | Java/Node/前端/Python/Go/Rust/PHP/Docker Compose 生产规范、原子软链切换、优雅停机、健康检查与一键回滚 |
| [`server-security/`](./server-security/SKILL.md) | Linux 服务器安全加固与等保基线专家 | SSH 防锁死加固、UFW/firewalld/nftables 最小权限、账户审计、Nginx 安全头与限流、挖矿/木马入侵排查与止血 |
| [`middleware-install/`](./middleware-install/SKILL.md) | 主流中间件生产级安装与调优专家 | Nginx/OpenResty、MySQL 8、PostgreSQL 16/17、Redis 7、Docker、RabbitMQ/Kafka/ES/MinIO 生产参数与持久化规范 |
| [`data-migration/`](./data-migration/SKILL.md) | 生产数据迁移与平滑割接专家 | rsync 增量预同步+校验、MySQL/PG/Redis 在线热备与主从追平低停机割接、对象存储迁移、DNS 切换与回切 Runbook |
| [`linux-troubleshooting/`](./linux-troubleshooting/SKILL.md) | 高并发故障排查与根因定位专家 | 黄金 60 秒诊断流、CPU/内存 OOM/磁盘句柄与 inode/TCP 连接与抓包/链路抖动快速根因定位 |
| [`backup-disaster-recovery/`](./backup-disaster-recovery/SKILL.md) | 备份体系与容灾演练专家 | 3-2-1 备份架构、数据库与配置定时加密备份、企微/钉钉/飞书告警、沙箱定时恢复演练与 RPO/RTO 清单 |
| [`kernel-network-tuning/`](./kernel-network-tuning/SKILL.md) | Linux 内核参数与高并发网络调优专家 | limits + systemd + sysctl 三处同步、高并发 TCP 栈与 BBR、conntrack、数据盘挂载与内存/THP 调优 |
| [`monitoring-logging/`](./monitoring-logging/SKILL.md) | 监控告警、日志治理与可观测性专家 | Prometheus + Grafana + Alertmanager 企微/钉钉/飞书告警基线、journald/logrotate/Docker 日志限额防打满磁盘 |
| [`ssl-dns-gateway/`](./ssl-dns-gateway/SKILL.md) | 域名解析、HTTPS 证书与高可用网关专家 | acme.sh + AliDNS/DNSPod 泛域名自动续签、Nginx/HAProxy + Keepalived 高可用、真实 IP 透传与灰度/维护页切换 |

## 通用安全红线（所有技能共同遵守）

1. **先备份再变更**：修改任何系统配置、防火墙规则、数据库参数前，必须保留带时间戳的备份文件并明确回滚命令。
2. **严禁锁死当前 SSH 会话**：调整 `sshd_config` 或防火墙规则时，先放行 SSH 端口、执行配置校验（`sshd -t`）、新开独立终端验证登录成功后再关闭旧会话。
3. **探测优先于盲操作**：执行任何安装、迁移或调优前，先探测发行版、内核、CPU/内存/磁盘空间与现有进程监听端口。
4. **先 Dry-Run 与语法检查**：`nginx -t`、`rsync --dry-run`、`sysctl -p` 前先核对现有值；删除与覆盖类操作必须精确限定路径与条件。
5. **国内云环境优先走内网源**：阿里云 / 腾讯云 / 华为云主机优先使用同厂商内网镜像源（速度更快、免公网出流量费）。
