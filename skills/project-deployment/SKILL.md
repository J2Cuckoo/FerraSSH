---
name: project-deployment
description: 中国大陆生产环境全栈项目部署、systemd 托管、Nginx 反向代理、原子发布、健康检查与一键零停机回滚专家。当需要部署 Java/Spring Boot、Node.js/Next.js、Vue/React 前端、Python、Go/Rust、PHP 或 Docker Compose 项目到 Linux 服务器时触发。
---

# 全栈项目上线与零停机部署专家

## 1. 生产目录与权限标准（禁止直接丢 `/root` 或用 `root` 跑业务进程）

```text
/opt/apps/<app>/
├── releases/
│   ├── 20261212-100000/     # 不可变版本目录
│   └── 20261212-143000/
├── current -> releases/20261212-143000   # 原子切换软链
├── shared/
│   ├── .env                 # 权限 0600，仅属主可读，禁止进 Git
│   ├── uploads/             # 持久化上传目录
│   └── config/              # 外部覆盖配置
└── scripts/
/var/log/<app>/              # 独立日志目录，配合 logrotate
```

初始化专用低权限运行用户与目录：

```bash
APP="myapi"
id -u "$APP" >/dev/null 2>&1 || useradd -r -s /usr/sbin/nologin -M "$APP"
mkdir -p /opt/apps/$APP/{releases,shared/uploads,shared/config} /var/log/$APP
chown -R "$APP:$APP" /opt/apps/$APP /var/log/$APP
chmod 750 /opt/apps/$APP /var/log/$APP
```

---

## 2. 上线前探测清单（必查 5 项）

```bash
# 1. 目标端口是否冲突
ss -lntup | grep -E ':(80|443|8080|3000)\b' || true
# 2. 磁盘空间与 inode（低于 15% 严禁发布）
df -h / /opt /var/log && df -i /opt
# 3. 内存余量
free -h
# 4. 运行时版本确认
java -version 2>&1 | head -n 1; node -v 2>/dev/null; python3 -V 2>/dev/null; docker -v 2>/dev/null
# 5. SELinux 状态（RHEL/Rocky 系需注意 Nginx 代理权限 `setsebool -P httpd_can_network_connect 1`）
command -v getenforce >/dev/null && getenforce || true
```

---

## 3. 各技术栈生产托管模板

### 3.1 Java / Spring Boot（systemd + 生产 JVM 参数）

`/etc/systemd/system/myapi.service`：

```ini
[Unit]
Description=MyAPI Spring Boot Service
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=myapi
Group=myapi
WorkingDirectory=/opt/apps/myapi/current
EnvironmentFile=/opt/apps/myapi/shared/.env
ExecStart=/usr/bin/java \
  -Xms2g -Xmx2g \
  -XX:+UseG1GC -XX:MaxGCPauseMillis=200 \
  -XX:+HeapDumpOnOutOfMemoryError -XX:HeapDumpPath=/var/log/myapi/heapdump.hprof \
  -XX:+ExitOnOutOfMemoryError \
  -Xlog:gc*:file=/var/log/myapi/gc.log:time,uptime:filecount=5,filesize=50M \
  -Djava.security.egd=file:/dev/./urandom \
  -Dfile.encoding=UTF-8 -Duser.timezone=Asia/Shanghai \
  -jar /opt/apps/myapi/current/app.jar --spring.profiles.active=prod
Restart=on-failure
RestartSec=5
TimeoutStopSec=30
LimitNOFILE=65535
StandardOutput=append:/var/log/myapi/stdout.log
StandardError=append:/var/log/myapi/stderr.log

[Install]
WantedBy=multi-user.target
```

> **JVM 堆内存红线**：`-Xms` 与 `-Xmx` 设为一致避免运行期抖动；宿主机上不超过物理内存的 **50%~60%**（容器内改用 `-XX:MaxRAMPercentage=70.0`），预留 Metaspace、DirectBuffer 与 OS PageCache。

### 3.2 Go / Rust 单二进制（最简洁可靠）

与 Java 同理用 `systemd` 托管，额外加上最小权限沙箱：

```ini
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ReadWritePaths=/opt/apps/myapi/shared /var/log/myapi
```

### 3.3 Node.js / Next.js / NestJS

优先直接用 `systemd`（单机多核可在 Nginx upstream 跑多端口模板服务 `myweb@.service`）或 `PM2` 集群模式（必须配置 `pm2 startup systemd` + `pm2 save` + `pm2-logrotate` 防日志打满盘）。

`ecosystem.config.cjs` 关键项：

```js
module.exports = {
  apps: [{
    name: "myweb",
    cwd: "/opt/apps/myweb/current",
    script: "dist/main.js",
    instances: "max",
    exec_mode: "cluster",
    max_memory_restart: "1G",
    kill_timeout: 15000,
    listen_timeout: 10000,
    wait_ready: true,
    env_production: { NODE_ENV: "production", TZ: "Asia/Shanghai" }
  }]
};
```

### 3.4 Python（FastAPI / Django — Uvicorn + Gunicorn）

```ini
ExecStart=/opt/apps/myapi/shared/venv/bin/gunicorn app.main:app \
  -k uvicorn.workers.UvicornWorker \
  -w 4 --bind 127.0.0.1:8000 \
  --max-requests 2000 --max-requests-jitter 200 \
  --graceful-timeout 30 --timeout 60 \
  --access-logfile /var/log/myapi/access.log \
  --error-logfile /var/log/myapi/error.log
```

### 3.5 前端 SPA 静态站点（Vue / React / Vite + Nginx）

```nginx
server {
    listen 443 ssl http2;
    server_name app.example.com;

    root /opt/apps/web/current;
    index index.html;

    # HTML 禁止强缓存，保证发版立即生效
    location = /index.html {
        add_header Cache-Control "no-cache, no-store, must-revalidate";
        expires -1;
    }

    # 带 hash 的静态资源强缓存 1 年
    location /assets/ {
        add_header Cache-Control "public, max-age=31536000, immutable";
        access_log off;
    }

    # SPA 路由回退
    location / {
        try_files $uri $uri/ /index.html;
    }

    # API 反向代理（含 SSE / WebSocket 兼容）
    location /api/ {
        proxy_pass http://127.0.0.1:8080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_connect_timeout 5s;
        proxy_read_timeout 120s;
    }
}
```

### 3.6 Docker Compose 生产编排规范

- **固定镜像 tag 或 digest**，禁止在生产用 `:latest`；
- 每个服务必须配置 `restart: unless-stopped`、`healthcheck`、`deploy.resources.limits`（memory 限制）与 `logging` 限额；
- 仅暴露 `127.0.0.1:<port>:<port>` 给宿主机 Nginx，禁止把 DB/Redis 直接 `0.0.0.0` 暴露公网；
- 更新命令：`docker compose pull && docker compose up -d --remove-orphans`。

---

## 4. 原子发布、健康检查与秒级回滚流程

### 发布（带自动回滚保护）

```bash
set -euo pipefail
APP="myapi"
REL=$(date +%Y%m%d-%H%M%S)
NEW_DIR="/opt/apps/$APP/releases/$REL"
PREV=$(readlink -f "/opt/apps/$APP/current" || true)

# 1. 解压构建产物到新目录（不覆盖正在运行的旧版本）
mkdir -p "$NEW_DIR"
tar -xzf "/tmp/${APP}-release.tar.gz" -C "$NEW_DIR"
chown -R "$APP:$APP" "$NEW_DIR"

# 2. 原子切换软链并重启服务
ln -sfn "$NEW_DIR" "/opt/apps/$APP/current"
systemctl restart "$APP"

# 3. 健康探针（最多等 30 秒，失败自动回滚）
OK=0
for i in $(seq 1 30); do
  if curl -fsS --max-time 2 http://127.0.0.1:8080/health >/dev/null 2>&1; then
    OK=1; break
  fi
  sleep 1
done

if [ "$OK" -ne 1 ]; then
  echo "HEALTH CHECK FAILED! Rolling back to $PREV" >&2
  [ -n "$PREV" ] && ln -sfn "$PREV" "/opt/apps/$APP/current" && systemctl restart "$APP"
  journalctl -u "$APP" -n 50 --no-pager >&2
  exit 1
fi

# 4. 清理旧版本（保留最近 5 个）
ls -1dt /opt/apps/$APP/releases/* | tail -n +6 | xargs -r rm -rf
echo "DEPLOY OK: $REL"
```

### 手动秒级回滚

```bash
ls -lt /opt/apps/myapi/releases/
ln -sfn /opt/apps/myapi/releases/<目标旧版本> /opt/apps/myapi/current
systemctl restart myapi && curl -fsS http://127.0.0.1:8080/health
```

---

## 5. 发布后必验项

1. `systemctl is-active <app>` 为 `active` 且重启计数未持续增长；
2. 业务健康接口与核心页面通过域名（走完整 HTTPS → Nginx → 后端链路）返回预期状态码；
3. 观察错误日志 2 分钟（`tail -n 100 /var/log/<app>/stderr.log`），确认无启动异常、连接池报错或 OOM；
4. 确认 `/etc/logrotate.d/<app>` 已配置日志轮转。
