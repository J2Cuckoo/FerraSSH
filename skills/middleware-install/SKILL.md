---
name: middleware-install
description: 生产级 Linux 中间件（Nginx/OpenResty、MySQL 8、PostgreSQL 16/17、Redis 7、Docker、RabbitMQ、Kafka KRaft、Elasticsearch 8、MinIO）安装、数据盘分离、安全初始化与按硬件规格调优专家。当需要安装、配置或调优任何常用后端中间件时触发。
---

# 主流中间件生产级安装与调优专家

## 0. 安装前通用检查（所有中间件必做）

```bash
nproc && free -h && lsblk -f && df -h
```

- **数据盘分离**：有独立数据盘（如 `/dev/vdb` 挂载到 `/data`）时，MySQL/PG/Redis/Docker/ES/MinIO 的数据目录**一律放 `/data/<service>`**，严禁放系统盘 `/` 导致系统盘写满宕机。
- **监听地址最小化**：无跨机访问需求监听 `127.0.0.1`；需集群/应用机访问仅监听私网 IP，并配合防火墙白名单。

---

## 1. Nginx（官方稳定源 + 生产调优）

### 安装（Ubuntu/Debian 或 Rocky/Alma 使用官方源）

```bash
# Ubuntu/Debian 快速安装稳定版
apt-get update && apt-get install -y nginx
# Rocky/Alma
# dnf install -y nginx
systemctl enable --now nginx
```

### `/etc/nginx/nginx.conf` 生产基线

```nginx
user www-data; # RHEL 系为 nginx
worker_processes auto;
worker_rlimit_nofile 65535;
pid /run/nginx.pid;

events {
    use epoll;
    worker_connections 16384;
    multi_accept on;
}

http {
    include       /etc/nginx/mime.types;
    default_type  application/octet-stream;
    server_tokens off;

    sendfile on;
    tcp_nopush on;
    tcp_nodelay on;
    keepalive_timeout 65;
    keepalive_requests 1000;
    client_max_body_size 100m;

    gzip on;
    gzip_min_length 1024;
    gzip_comp_level 5;
    gzip_vary on;
    gzip_types text/plain text/css application/json application/javascript application/xml image/svg+xml;

    log_format main '$remote_addr - $remote_user [$time_local] "$request" '
                    '$status $body_bytes_sent "$http_referer" '
                    '"$http_user_agent" rt=$request_time uct=$upstream_connect_time urt=$upstream_response_time';

    access_log /var/log/nginx/access.log main;
    error_log  /var/log/nginx/error.log warn;

    include /etc/nginx/conf.d/*.conf;
}
```

每次修改后必执行：`nginx -t && systemctl reload nginx`。

---

## 2. MySQL 8.0（生产 `my.cnf` 与安全初始化）

### 关键参数计算公式

- `innodb_buffer_pool_size`：独立数据库机取物理内存的 **60%~70%**；与应用混部取 **25%~35%**（如 16G 独享机设 `10G`）。
- `innodb_buffer_pool_instances`：buffer pool ≥ 4G 时设为 `4` 或 `8`。
- `innodb_flush_log_at_trx_commit`：金融/核心业务用 `1`（严格 ACID 不丢数据）；高写非核心业务可评估 `2`。
- `sync_binlog`：核心业务用 `1`。

### 生产 `/etc/mysql/conf.d/99-prod.cnf` 模板（以 8C16G 独享机为例）

```ini
[mysqld]
bind-address = 127.0.0.1        # 跨机访问改为私网 IP
port = 3306
datadir = /data/mysql
character-set-server = utf8mb4
collation-server = utf8mb4_0900_ai_ci
default-time-zone = '+08:00'

max_connections = 1000
max_connect_errors = 10000
wait_timeout = 600
interactive_timeout = 600
max_allowed_packet = 64M

# InnoDB 核心
innodb_buffer_pool_size = 10G
innodb_buffer_pool_instances = 8
innodb_redo_log_capacity = 2G
innodb_flush_method = O_DIRECT
innodb_flush_log_at_trx_commit = 1
innodb_io_capacity = 2000
innodb_io_capacity_max = 4000
innodb_file_per_table = 1

# Binlog 与 GTID（便于主从复制与 PITR 恢复）
server-id = 101
log_bin = /data/mysql/mysql-bin
binlog_format = ROW
binlog_expire_logs_seconds = 604800
sync_binlog = 1
gtid_mode = ON
enforce_gtid_consistency = ON

# 慢查询日志
slow_query_log = 1
slow_query_log_file = /var/log/mysql/slow.log
long_query_time = 1
log_queries_not_using_indexes = 0
```

### 安全初始化要点

- 禁止业务使用 `root` 账号；为每个业务库创建独立账号并按需授权（`GRANT SELECT,INSERT,UPDATE,DELETE ON appdb.* TO 'app'@'10.0.%'`）；
- 删除匿名用户与 `test` 库。

---

## 3. PostgreSQL 16 / 17

### 核心调优参数（以 8C16G 独享机为例，写入 `postgresql.auto.conf` 或 `conf.d/99-prod.conf`）

```ini
listen_addresses = 'localhost'  # 跨机改为私网 IP
port = 5432
max_connections = 300           # 高并发务必在前面加 PgBouncer，不要盲目开几千连接
shared_buffers = 4GB            # 物理内存 25%
effective_cache_size = 12GB     # 物理内存 75%
work_mem = 16MB                 # 按 max_connections 谨慎设置，防 OOM
maintenance_work_mem = 1GB
wal_level = replica
max_wal_size = 4GB
min_wal_size = 1GB
checkpoint_completion_target = 0.9
random_page_cost = 1.1          # SSD/NVMe 必调（默认 4.0 针对机械盘）
effective_io_concurrency = 200
log_min_duration_statement = 1000
timezone = 'Asia/Shanghai'
```

- `pg_hba.conf` 强制使用 `scram-sha-256`，禁止 `trust` 与 `0.0.0.0/0` 开放。

---

## 4. Redis 7.x（安全与稳定性必配）

### 系统前置（消除 Redis 启动警告与延迟抖动）

```bash
cat <<'EOF' >/etc/sysctl.d/99-redis.conf
vm.overcommit_memory = 1
net.core.somaxconn = 65535
EOF
sysctl --system
# 禁用透明大页（THP）防 fork 延迟毛刺
echo never >/sys/kernel/mm/transparent_hugepage/enabled 2>/dev/null || true
```

### `/etc/redis/redis.conf` 生产必改项

```text
bind 127.0.0.1                  # 跨机只填私网 IP，严禁公网裸奔
protected-mode yes
port 6379
requirepass <32位以上高强度随机密码>
dir /data/redis

# 内存上限（必设！不设会被 OOM Killer 干掉）
maxmemory 4gb
maxmemory-policy allkeys-lru    # 纯缓存用 allkeys-lru；做队列/状态存储用 noeviction

# 持久化（混合持久化兼顾恢复速度与数据安全）
appendonly yes
appendfsync everysec
aof-use-rdb-preamble yes
save 900 1
save 300 10
save 60 10000

# 禁用高危命令防误操作或注入提权
rename-command FLUSHALL ""
rename-command FLUSHDB ""
rename-command CONFIG ""
rename-command DEBUG ""
```

---

## 5. Docker Engine + Compose（国内源安装 + 数据盘迁移）

```bash
# Ubuntu/Debian 使用阿里云 Docker CE 源
apt-get update && apt-get install -y ca-certificates curl gnupg
install -m 0755 -d /etc/apt/keyrings
curl -fsSL https://mirrors.aliyun.com/docker-ce/linux/ubuntu/gpg | gpg --dearmor -o /etc/apt/keyrings/docker.gpg
echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.gpg] https://mirrors.aliyun.com/docker-ce/linux/ubuntu $(. /etc/os-release && echo "$VERSION_CODENAME") stable" \
  >/etc/apt/sources.list.d/docker.list
apt-get update && apt-get install -y docker-ce docker-ce-cli containerd.io docker-compose-plugin
```

若宿主机有 `/data` 数据盘，在 `/etc/docker/daemon.json` 指定 `"data-root": "/data/docker"` 并配置 `json-file` 日志限额（`max-size: 100m`, `max-file: 3`）。

---

## 6. 消息队列、搜索与对象存储要点

### Elasticsearch 8.x
- 前置内核：`sysctl -w vm.max_map_count=262144` 并持久化到 `/etc/sysctl.d/99-es.conf`；
- JVM 堆内存：`-Xms` = `-Xmx`，不超过物理内存 50% 且**绝对不超过 31GB**（超过 32GB 指针压缩失效反而性能下降）；
- `bootstrap.memory_lock: true` 配合 systemd `LimitMEMLOCK=infinity`；
- 数据目录 `path.data: /data/elasticsearch` 属主为 `elasticsearch:elasticsearch`。

### Kafka（3.7+ KRaft 无 ZooKeeper 模式）
- 数据目录 `log.dirs=/data/kafka-logs`；
- 生产必配 `log.retention.hours=168`、`log.retention.bytes` 上限防打满磁盘；
- `default.replication.factor=3`、`min.insync.replicas=2`（3 节点集群防丢消息）。

### RabbitMQ
- 安装后立即删除默认 `guest` 用户或新建管理员账号，启用 `rabbitmq_management`（15672 仅限内网/SSH 隧道访问）；
- 设置内存水位 `vm_memory_high_watermark.relative = 0.6` 与磁盘余量告警 `disk_free_limit.absolute = 5GB`。

### MinIO
- 数据盘 `/data/minio`，环境变量强制自定义 `MINIO_ROOT_USER` 与高强度 `MINIO_ROOT_PASSWORD`；
- Console 端口（`:9001`）仅限内网，API（`:9000`）经 Nginx 反向代理并配 `client_max_body_size 0;`、`proxy_buffering off;`、`proxy_request_buffering off;`。
