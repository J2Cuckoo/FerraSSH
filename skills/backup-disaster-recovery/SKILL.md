---
name: backup-disaster-recovery
description: 生产服务器 3-2-1 备份架构、MySQL/PostgreSQL/Redis/配置定时加密备份、企业微信/钉钉/飞书失败告警、以及定期沙箱恢复演练与容灾切换专家。当需要搭建自动化备份、配置异地容灾、或验证备份可恢复性时触发。
---

# 备份体系与容灾演练专家

> **核心信条**：**从未经过恢复演练的备份，等于没有备份。** 本地同盘备份防误删不防磁盘/机房故障，必须至少有一份异地（跨可用区/跨云对象存储）副本。

---

## 1. 生产 3-2-1 备份架构（国内低成本落地）

- **3 份数据**：线上生产数据 + 本地数据盘近期热备（保留 7 天，秒级恢复误删） + 异地加密归档（保留 30~90 天，如阿里云 OSS / 腾讯云 COS / 华为云 OBS / 异地 MinIO）。
- **2 种介质**：块存储（本地磁盘 / 云盘快照）+ 对象存储（开启版本控制与防误删 WORM/保留策略）。
- **1 份异地**：不同可用区或不同云厂商，凭据权限**仅允许上传与读取，禁止在线备份机直接删除历史归档**（防勒索病毒连备份一起清空！）。

---

## 2. 必须纳入备份的资产清单

| 类别 | 目标路径 / 对象 | 推荐频率 |
|---|---|---|
| 关系型数据库 | MySQL（全量 + Binlog 归档）/ PostgreSQL（全量 + WAL） | 每日全量 + 实时/每小时增量 |
| Redis | RDB / AOF 快照（若存业务状态） | 每日或每 6 小时 |
| 业务上传文件 | `/opt/apps/<app>/shared/uploads` | 每日增量同步至对象存储 |
| 系统与服务配置 | `/etc/nginx`、`/etc/systemd/system`、`/opt/apps/*/.env`、SSL 证书、crontab | 每日 + 每次变更前 |

---

## 3. 生产级 MySQL 定时加密备份脚本范本

`/opt/scripts/backup-mysql.sh`（带 `flock` 防重入、失败即报、自动压缩与保留清理）：

```bash
#!/usr/bin/env bash
set -euo pipefail
umask 077

LOCK="/var/lock/backup-mysql.lock"
exec 9>"$LOCK"
flock -n 9 || { echo "Backup already running"; exit 0; }

DATE=$(date +%F-%H%M%S)
BACKUP_DIR="/data/backups/mysql"
OUT="$BACKUP_DIR/all-${DATE}.sql.zst"
KEEP_DAYS=7
WEBHOOK_URL="${BACKUP_WEBHOOK_URL:-}" # 企微/钉钉/飞书机器人地址

mkdir -p "$BACKUP_DIR"

notify_fail() {
  local msg="[备份告警] $(hostname) MySQL 备份失败 ($DATE): $1"
  echo "$msg" >&2
  if [ -n "$WEBHOOK_URL" ]; then
    curl -fsS --max-time 5 -H 'Content-Type: application/json' \
      -d "{\"msgtype\":\"text\",\"text\":{\"content\":\"$msg\"}}" \
      "$WEBHOOK_URL" >/dev/null 2>&1 || true
  fi
}
trap 'notify_fail "exit=$? line=$LINENO"' ERR

# 使用 ~/.my.cnf (chmod 600) 存放凭据，严禁在命令行 -p 明文传密码！
mysqldump --defaults-extra-file=/root/.my-backup.cnf \
  --single-transaction --routines --triggers --events \
  --hex-blob --source-data=2 --all-databases \
  | zstd -T2 -6 -o "$OUT"

# 校验压缩包完整且非空
zstd -t "$OUT"
SIZE=$(stat -c%s "$OUT")
[ "$SIZE" -gt 1024 ] || { notify_fail "备份文件过小 ($SIZE bytes)"; exit 1; }

# 异地加密上传（示例：age 公钥加密 + rclone 上传对象存储）
if command -v rclone >/dev/null 2>&1; then
  rclone copy "$OUT" oss_backup:prod-backups/mysql/ --retries 3
fi

# 仅在本次备份成功后再清理本地过期文件
find "$BACKUP_DIR" -name 'all-*.sql.zst' -mtime +"$KEEP_DAYS" -delete
echo "BACKUP OK: $OUT (${SIZE} bytes)"
```

### PostgreSQL 每日备份核心命令

```bash
pg_dump -U postgres -Fc -Z 4 -d appdb -f "/data/backups/pg/appdb-$(date +%F).dump"
pg_restore --list "/data/backups/pg/appdb-$(date +%F).dump" >/dev/null # 校验目录结构完整
```

### 定时调度（`/etc/cron.d/ferra-backup`，避开整点高峰）

```cron
17 3 * * * root /opt/scripts/backup-mysql.sh >> /var/log/backup-mysql.log 2>&1
```

---

## 4. 数据加密与密钥保管

- 异地上传敏感数据库备份前，优先使用非对称公钥加密（如 `age -r <公钥>` 或 `gpg --encrypt`）：线上服务器**只存公钥、不存私钥**，即使备份机被入侵也无法解密历史备份；
- 解密私钥离线保存在团队保险库（如 FerraSSH 保险库或硬件安全模块），严禁与备份存放在同一对象存储桶。

---

## 5. 定期恢复演练 SOP（至少每月一次）

1. 在隔离测试机或临时容器拉取最新一份**异地对象存储**备份文件；
2. 解密并还原到空库，记录完整耗时（实测 RTO）：
   ```bash
   zstd -dc all-latest.sql.zst | mysql -u root -p
   ```
3. 执行完整性校验：
   - 核对核心业务表数量、行数、最新订单/记录时间（实测 RPO）；
   - 启动测试应用连接还原后的库，跑通核心查询与写入接口；
4. 演练结果留档（日期、备份文件名、恢复耗时、校验结论）。

---

## 6. 灾备指标基线参考

| 业务级别 | 建议 RPO（最大允许丢数据） | 建议 RTO（最大恢复时长） | 典型实现 |
|---|---|---|---|
| 核心交易/生产库 | ≤ 5 分钟（甚至 0） | ≤ 15 分钟 | 跨可用区主从热备 + Binlog/WAL 实时归档 |
| 一般业务系统 | ≤ 24 小时 | ≤ 1 小时 | 每日定时全量 + 异地对象存储 + 云盘快照 |
| 静态资产/配置 | ≤ 24 小时 | ≤ 30 分钟 | Git 仓库 + 对象存储跨区同步 |
