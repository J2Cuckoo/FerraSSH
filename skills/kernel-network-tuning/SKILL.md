---
name: kernel-network-tuning
description: Linux 生产服务器内核参数（sysctl）、高并发 TCP/IP 协议栈、BBR 拥塞控制、文件描述符三处同步、conntrack 与磁盘/内存调优专家。当需要支撑高并发 Web/网关/代理/数据库流量、解决 "Too many open files" 或连接队列溢出、或做新机性能优化时触发。
---

# Linux 内核参数与高并发网络调优专家

> **原则**：**先留基线快照，再按角色（网关 / 应用 / 数据库）精准调优，绝不盲抄网上过时参数**（例如 `net.ipv4.tcp_tw_recycle` 在 Linux 4.12+ 已彻底移除，NAT 环境下会导致大量客户端丢包！）。

---

## 1. 调优前留存当前内核快照（便于一键回滚）

```bash
mkdir -p /root/sysctl-bak
sysctl -a > /root/sysctl-bak/sysctl-$(date +%F-%H%M%S).bak 2>/dev/null
uname -r && nproc && free -h
```

---

## 2. 文件描述符（FD）限制三处同步（只改一处一定踩坑！）

Linux 进程的最大打开文件数受三层限制，**必须同时配置**：

1. **内核全局上限**（`/etc/sysctl.d/99-tuning.conf`）：
   ```ini
   fs.file-max = 2097152
   fs.nr_open = 1048576
   ```
2. **PAM / Shell 登录限制**（`/etc/security/limits.d/99-nofile.conf`）：
   ```text
   * soft nofile 65535
   * hard nofile 131072
   * soft nproc  65535
   * hard nproc  65535
   root soft nofile 65535
   root hard nofile 131072
   ```
3. **systemd 托管服务限制**（最容易遗漏！systemd 服务不读 `limits.conf`）：
   - 全局默认：`/etc/systemd/system.conf.d/99-limits.conf`：
     ```ini
     [Manager]
     DefaultLimitNOFILE=65535:131072
     DefaultLimitNPROC=65535
     ```
   - 或在具体服务的 `.service` 中显式设置 `LimitNOFILE=65535`。

**生效后验证（必须查真实运行进程的 `/proc/<PID>/limits`）**：

```bash
grep "Max open files" /proc/<PID>/limits
```

---

## 3. 高并发 TCP/IP 与通用生产内核模板

写入 `/etc/sysctl.d/99-prod-tuning.conf`：

```ini
# ===== 文件与队列 =====
fs.file-max = 2097152
fs.inotify.max_user_watches = 524288
fs.inotify.max_user_instances = 1024

# ===== 连接队列（防高并发 SYN / Accept 队列溢出）=====
net.core.somaxconn = 65535
net.core.netdev_max_backlog = 32768
net.ipv4.tcp_max_syn_backlog = 32768
net.ipv4.tcp_syncookies = 1
net.ipv4.tcp_abort_on_overflow = 0

# ===== 端口范围与 TIME_WAIT 复用（安全方案，禁止 tcp_tw_recycle）=====
net.ipv4.ip_local_port_range = 10240 65500
net.ipv4.tcp_tw_reuse = 1
net.ipv4.tcp_max_tw_buckets = 262144
net.ipv4.tcp_fin_timeout = 15

# ===== Keepalive（快速清理死连接）=====
net.ipv4.tcp_keepalive_time = 600
net.ipv4.tcp_keepalive_intvl = 30
net.ipv4.tcp_keepalive_probes = 3

# ===== 缓冲区与吞吐（按需适配千兆/万兆网卡）=====
net.core.rmem_max = 16777216
net.core.wmem_max = 16777216
net.ipv4.tcp_rmem = 4096 87380 16777216
net.ipv4.tcp_wmem = 4096 65536 16777216
net.ipv4.tcp_slow_start_after_idle = 0
net.ipv4.tcp_mtu_probing = 1

# ===== BBR 拥塞控制（Linux 4.9+ 公网/弱网延迟与吞吐提升显著）=====
net.core.default_qdisc = fq
net.ipv4.tcp_congestion_control = bbr

# ===== 内存策略 =====
vm.swappiness = 10
vm.dirty_background_ratio = 5
vm.dirty_ratio = 15
vm.overcommit_memory = 1
```

加载并验证：

```bash
sysctl --system
sysctl net.ipv4.tcp_congestion_control net.core.somaxconn net.ipv4.ip_local_port_range
```

> 若提示 `bbr` 不可用，先检查内核模块：`modprobe tcp_bbr && lsmod | grep bbr`。

---

## 4. 防火墙/NAT/Docker 节点的 `nf_conntrack` 调优

高并发代理或 Docker 宿主机极易因 `nf_conntrack: table full, dropping packet` 静默丢包：

```bash
# 查看模块是否已加载
lsmod | grep nf_conntrack || true
# 写入 /etc/sysctl.d/99-conntrack.conf（按内存配置：每条 conntrack 约占 300B，262144 条约 80MB）
cat <<'EOF' >/etc/sysctl.d/99-conntrack.conf
net.netfilter.nf_conntrack_max = 524288
net.netfilter.nf_conntrack_tcp_timeout_established = 1800
net.netfilter.nf_conntrack_tcp_timeout_time_wait = 30
EOF
sysctl --system
```

---

## 5. 磁盘与内存按角色微调

- **数据盘挂载优化**（`/etc/fstab`）：
  - `ext4` / `xfs` 均建议加上 `noatime`（避免每次读文件写元数据），使用 `UUID=...` 挂载防止重启盘符漂移；
  - 每次改 `/etc/fstab` 后必须执行 `mount -a` 验证无语法报错，否则重启会进 emergency mode！
- **I/O 调度器检查**：
  ```bash
  for d in /sys/block/*/queue/scheduler; do echo "$d: $(cat "$d")"; done
  ```
  NVMe 盘保持 `none`，云盘/SSD 保持 `mq-deadline` 或 `none`。
- **数据库/Redis 节点禁用透明大页（THP）**：避免后台内存整理导致毫秒至秒级延迟毛刺（通过 systemd unit 在开机写 `never` 到 `/sys/kernel/mm/transparent_hugepage/enabled` 与 `defrag`）。

---

## 6. 回滚

移走 `/etc/sysctl.d/99-prod-tuning.conf` 后执行 `sysctl --system` 恢复系统默认（或从 `/root/sysctl-bak/` 对照恢复指定键）。
