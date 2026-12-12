---
name: monitoring-logging
description: Linux 服务器监控告警栈（Prometheus、node_exporter、Grafana、Alertmanager 企微/钉钉/飞书告警）、核心告警阈值基线以及 journald/logrotate/Docker/Nginx 日志防打满治理专家。当需要搭建监控告警、清理或规范服务器日志、或排查磁盘日志膨胀时触发。
---

# 监控告警、日志治理与可观测性专家

## 1. 轻量生产监控栈架构

推荐组合（资源占用低，单机/中小集群通用）：

- **主机采集**：`node_exporter`（`:9100`，仅监听内网 IP 或 `127.0.0.1`）
- **容器采集**：`cAdvisor`（或 Docker 内置 metrics）
- **站点/端口/SSL 拨测**：`blackbox_exporter`（探活 HTTP 状态码、响应耗时、TLS 证书剩余天数）
- **时序存储与规则计算**：`Prometheus`（必配 `--storage.tsdb.retention.time=30d` 与 `--storage.tsdb.retention.size=20GB` 防打满盘）
- **可视化**：`Grafana`（导入社区标准 Dashboard：`Node Exporter Full #1860`、`Blackbox #7587`）
- **告警路由**：`Alertmanager`（按级别分组、抑制与静默，通过 webhook 转发至**企业微信 / 钉钉 / 飞书**）

---

## 2. 生产核心告警规则基线（Prometheus Rules）

> **告警收敛原则**：只对**需要人工介入的可行动问题**发告警，避免告警疲劳；短时毛刺必须配 `for: 3m~5m` 持续时间窗口。

```yaml
groups:
  - name: host-baseline
    rules:
      - alert: HostDown
        expr: up == 0
        for: 1m
        labels: { severity: critical }
        annotations:
          summary: "节点失联: {{ $labels.instance }}"

      - alert: HostCpuHigh
        expr: 100 - (avg by(instance) (irate(node_cpu_seconds_total{mode="idle"}[5m])) * 100) > 85
        for: 5m
        labels: { severity: warning }
        annotations:
          summary: "CPU 持续高于 85%: {{ $labels.instance }} ({{ $value | printf \"%.1f\" }}%)"

      - alert: HostMemLow
        expr: (node_memory_MemAvailable_bytes / node_memory_MemTotal_bytes) * 100 < 10
        for: 5m
        labels: { severity: critical }
        annotations:
          summary: "可用内存低于 10%: {{ $labels.instance }}"

      - alert: HostDiskSpaceLow
        expr: (node_filesystem_avail_bytes{fstype!~"tmpfs|overlay|squashfs"} / node_filesystem_size_bytes) * 100 < 15
        for: 5m
        labels: { severity: critical }
        annotations:
          summary: "磁盘可用空间低于 15%: {{ $labels.instance }} {{ $labels.mountpoint }}"

      - alert: HostDiskWillFillIn4Hours
        expr: predict_linear(node_filesystem_free_bytes{fstype!~"tmpfs|overlay|squashfs"}[1h], 4*3600) < 0
        for: 10m
        labels: { severity: warning }
        annotations:
          summary: "磁盘预计 4 小时内写满: {{ $labels.instance }} {{ $labels.mountpoint }}"

      - alert: HostInodeLow
        expr: (node_filesystem_files_free{fstype!~"tmpfs|overlay|squashfs"} / node_filesystem_files) * 100 < 15
        for: 5m
        labels: { severity: critical }
        annotations:
          summary: "Inode 剩余低于 15%: {{ $labels.instance }} {{ $labels.mountpoint }}"

      - alert: SslCertExpiringSoon
        expr: (probe_ssl_earliest_cert_expiry - time()) / 86400 < 14
        for: 1h
        labels: { severity: warning }
        annotations:
          summary: "HTTPS 证书剩余不足 14 天: {{ $labels.instance }} ({{ $value | printf \"%.0f\" }}天)"
```

---

## 3. 日志防打满全链路治理（四道防线）

### 防线 1：systemd `journald` 容量封顶

写入 `/etc/systemd/journald.conf.d/99-limit.conf`：

```ini
[Journal]
SystemMaxUse=1G
SystemKeepFree=2G
MaxRetentionSec=14day
Compress=yes
```

```bash
systemctl restart systemd-journald
# 立即回收旧日志
journalctl --vacuum-size=500M
```

### 防线 2：应用与 Nginx 日志 `logrotate`

`/etc/logrotate.d/myapi`：

```text
/var/log/myapi/*.log {
    daily
    rotate 14
    maxsize 200M
    missingok
    notifempty
    compress
    delaycompress
    copytruncate
    dateext
}
```

> **说明**：支持 `USR1` 信号重载的 Nginx 用 `create` + `postrotate kill -USR1 $(cat /run/nginx.pid)`（零丢日志）；不支持重载信号的 Java/Go 追加日志用 `copytruncate`。配置后必用 `logrotate -d /etc/logrotate.d/myapi` 干跑检查。

### 防线 3：Docker 容器日志限额

`/etc/docker/daemon.json` 必须配置：

```json
{
  "log-driver": "json-file",
  "log-opts": {
    "max-size": "100m",
    "max-file": "3"
  }
}
```

检查当前线上容器超大日志：

```bash
find /var/lib/docker/containers/ /data/docker/containers/ -name '*-json.log' -size +500M -exec ls -lh {} + 2>/dev/null || true
```

### 防线 4：Nginx 结构化访问日志分析（秒查慢接口与异常流量）

```bash
# 按响应时间 rt= 查 Top 20 慢请求
awk '{for(i=1;i<=NF;i++) if($i~/^rt=/) {sub("rt=","",$i); print $i, $7, $9}}' /var/log/nginx/access.log | sort -rn | head -n 20
# 查状态码分布
awk '{print $9}' /var/log/nginx/access.log | sort | uniq -c | sort -rn
# 查高频来源 IP Top 20（排查爬虫/CC 攻击）
awk '{print $1}' /var/log/nginx/access.log | sort | uniq -c | sort -rn | head -n 20
```

---

## 4. 集中式日志轻量化选型建议

- **1~10 台主机**：`Promtail/Alloy + Grafana Loki`（只索引标签不全文倒排，内存占用不到 ELK 的 1/5，与 Grafana 原生打通）；
- **复杂全文检索/审计合规**：`Filebeat + Elasticsearch + Kibana`（配合 ILM 生命周期自动按天滚动删除 30 天前索引）。
