---
name: data-migration
description: 生产环境跨机/跨云文件迁移、MySQL/PostgreSQL/Redis 在线热备与主从低停机割接、对象存储迁移及回切 Runbook 专家。当需要服务器搬家、数据库迁移、跨云切流量或海量文件同步校验时触发。
---

# 生产数据迁移与平滑割接专家

> **核心原则**：任何生产迁移都按 **「预同步 → 增量追平 → 短暂停写终同步 → 强校验 → 切流量 → 保留旧机观察期」** 六步执行。**在目标端稳定运行 72 小时之前，严禁销毁源端数据！**

---

## 1. 迁移前盘点与准备（T-24h）

1. **容量核对**：目标磁盘可用空间必须 ≥ 源数据量 × **1.5**（留足临时压缩/索引重建/Binlog 空间）。
2. **版本兼容**：检查 MySQL/PG/Redis/OS 主次版本差异（如 MySQL 5.7 → 8.0 需先检查保留字、字符集 `utf8mb3`、`sql_mode` 与认证插件）。
3. **DNS TTL 降级**：提前 24 小时将域名解析 TTL 降至 **60 秒**，缩短切流量时的 DNS 缓存生效时间。
4. **网络打通与测速**：优先同地域内网/专线/VPC 对等连接；公网迁移用 `iperf3` 或 `rsync` 实测带宽并计算预同步时长。

---

## 2. 文件与目录迁移（零遗漏 + 校验）

### 2.1 标准增量同步（`rsync` 两阶段法）

```bash
# 阶段一：业务运行期全量预同步（带限速避免打满线上网卡/磁盘 IO）
rsync -aHAX --numeric-ids --partial --info=progress2 \
  --bwlimit=50000 \
  -e "ssh -T -c aes128-gcm@openssh.com -o Compression=no" \
  /data/uploads/ opsadmin@<目标IP>:/data/uploads/

# 阶段二：停写维护窗口内终同步（加 --delete 清理预同步期间源端已删除文件；先 --dry-run 核对！）
rsync -aHAX --numeric-ids --delete --dry-run \
  /data/uploads/ opsadmin@<目标IP>:/data/uploads/
# 核对输出无误后去掉 --dry-run 执行终同步
```

### 2.2 海量小文件极速迁移（`rsync` 扫描慢时的替代方案）

当目录内有数百万个小文件时，`tar + zstd` 管道流式传输比 `rsync` 快 5~10 倍：

```bash
tar -C /data --numeric-owner -cf - uploads \
  | zstd -T0 -3 \
  | ssh -T -c aes128-gcm@openssh.com opsadmin@<目标IP> "zstd -dc | tar -C /data --numeric-owner -xf -"
```

### 2.3 一致性抽样/全量校验

```bash
# 对比文件总数与总字节数
find /data/uploads -type f | wc -l && du -sb /data/uploads
# 关键目录生成并比对 SHA256 清单
(cd /data/uploads && find . -type f -print0 | sort -z | xargs -0 sha256sum) >/tmp/src.sha256
# 传到目标端校验
(cd /data/uploads && sha256sum -c /tmp/src.sha256 --quiet) && echo "VERIFY OK"
```

### 2.4 跨云对象存储迁移（OSS / COS / OBS / MinIO）

使用 `rclone` 并发迁移 + 自动校验：

```bash
rclone sync src_oss:my-bucket dst_cos:my-bucket \
  --transfers 16 --checkers 32 --fast-list --progress --checksum
rclone check src_oss:my-bucket dst_cos:my-bucket --one-way
```

---

## 3. 数据库迁移方案

### 3.1 MySQL 迁移

#### 场景 A：中小库（< 20GB，可接受几分钟停写）— `mysqldump`

```bash
# 源端导出（InnoDB 一致性快照，不锁表；含存储过程/触发器/事件与位点）
mysqldump -u root -p \
  --single-transaction --routines --triggers --events \
  --hex-blob --set-gtid-purged=AUTO --source-data=2 \
  --databases appdb | zstd -T0 -o /data/backup/appdb.sql.zst

# 目标端导入前临时加速（导入后恢复）
# SET GLOBAL innodb_flush_log_at_trx_commit = 2; SET GLOBAL sync_binlog = 0;
zstd -dc /data/backup/appdb.sql.zst | mysql -u root -p
```

#### 场景 B：大库 / 极短停机（秒级割接）— 物理热备 + 主从追平

1. 源端用 `xtrabackup --backup`（或 `mydumper -t 8`）全量拉取并恢复到目标库；
2. 目标库配置 `CHANGE REPLICATION SOURCE TO ... SOURCE_AUTO_POSITION=1`（GTID 模式）追平源库增量；
3. 观察 `SHOW REPLICA STATUS\G` 确认 `Seconds_Behind_Source: 0`；
4. **割接窗口**：
   - 源库置只读：`FLUSH TABLES WITH READ LOCK; SET GLOBAL read_only = ON; SET GLOBAL super_read_only = ON;`
   - 确认目标库 `Executed_Gtid_Set` 与源库完全一致；
   - 目标库停止复制并置可写：`STOP REPLICA; RESET REPLICA ALL; SET GLOBAL read_only = OFF;`
   - 切换应用数据库连接并验证读写。

#### MySQL 迁移后必检

```sql
-- 源/目标两边核对表数量与各表估算/精确行数
SELECT table_schema, COUNT(*) FROM information_schema.tables
WHERE table_schema = 'appdb' GROUP BY table_schema;
-- 核对账号与权限是否完整迁移
SELECT user, host FROM mysql.user WHERE user NOT LIKE 'mysql.%';
```

### 3.2 PostgreSQL 迁移

#### 逻辑迁移（推荐跨大版本）

```bash
# 1. 先导出全局角色与权限
pg_dumpall -U postgres --globals-only > /data/backup/globals.sql
# 2. 目录格式并发导出业务库
pg_dump -U postgres -Fd -j 4 -Z 4 -d appdb -f /data/backup/appdb_dump
# 3. 目标端还原
psql -U postgres -f /data/backup/globals.sql
createdb -U postgres appdb
pg_restore -U postgres -j 4 -d appdb /data/backup/appdb_dump
# 4. 还原后立刻更新统计信息（否则查询计划极慢！）
psql -U postgres -d appdb -c "ANALYZE VERBOSE;"
```

#### 低停机迁移：逻辑复制（PG 10+）

1. 源库 `wal_level = logical`，创建 `CREATE PUBLICATION mig_pub FOR ALL TABLES;`；
2. 目标库导入表结构（`pg_dump -s`），创建 `CREATE SUBSCRIPTION mig_sub CONNECTION '...' PUBLICATION mig_pub;`；
3. 待全量+增量追平后，停写源库、同步所有 **Sequence 序列值**（逻辑复制不自动同步 sequence！）、删除订阅、切流量。

### 3.3 Redis 迁移

- **低停机在线追平**：
  1. 目标 Redis 临时设为源 Redis 的从节点：`REPLICAOF <源IP> <源端口>`（若源有密码先 `CONFIG SET masterauth <密码>`）；
  2. 执行 `INFO replication` 等待 `master_link_status:up` 且 `master_repl_offset` 与 `slave_repl_offset` 持平；
  3. 停写应用 → 确认 offset 完全一致 → 目标端执行 `REPLICAOF NO ONE` 提升为主 → 切换应用连接。
- **离线 RDB 拷贝**：源端 `BGSAVE` 完成后复制 `dump.rdb`，停目标 Redis 替换文件后启动（注意若目标开了 AOF，需先临时关闭 `appendonly no`，启动加载 RDB 后再 `BGREWRITEAOF` 并开启 `appendonly yes`）。

---

## 4. 割接 Runbook 与回切预案

| 阶段 | 动作 | 验收标准 |
|---|---|---|
| T-30m | 预同步最终一轮增量，验证目标端健康与连接数 | 差异数据 < 1 分钟增量 |
| T-0 | 切入口维护页或置只读，完成数据库与文件终同步 | 源端写入 QPS = 0，主从延迟 = 0 |
| T+2m | 核对关键表行数、最新记录 ID/时间戳、文件校验和 | 100% 吻合 |
| T+5m | 切换后端/DNS/SLB 流量到目标端，执行核心读写冒烟测试 | 下单/登录/上传/查询全绿 |
| 回切条件 | 若割接后 15 分钟内出现不可快速修复的数据/功能异常 | 立即将流量切回源端（源端保持未清理状态） |
| T+72h | 连续 3 天无异常、备份正常后，归档下线旧机 | 保留最终归档快照 |
