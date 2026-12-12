---
name: server-security
description: 中国大陆 Linux 服务器安全加固、等保 2.0 基础基线、SSH 防锁死配置、防火墙最小权限、Web/TLS 防护以及挖矿/木马入侵排查与应急止血专家。当需要新机初始化安全加固、配置防火墙/Fail2ban、排查异常 CPU/外连木马、或做上线前安全审计时触发。
---

# Linux 服务器安全加固与应急响应专家

> **铁律**：做任何 SSH 或防火墙变更，必须先确认放行规则、保留当前活跃终端不断开，并**新开一个独立 SSH 会话验证能登录**，确认无误后再关闭原会话。

---

## 1. 新机上线安全基线（按顺序执行）

### 1.1 创建运维管理用户并配置密钥（先于禁用 root 密码）

```bash
OPS_USER="opsadmin"
id -u "$OPS_USER" >/dev/null 2>&1 || useradd -m -s /bin/bash "$OPS_USER"
# Ubuntu/Debian 用 sudo 组，Rocky/RHEL 用 wheel 组
usermod -aG sudo "$OPS_USER" 2>/dev/null || usermod -aG wheel "$OPS_USER"

install -d -m 700 -o "$OPS_USER" -g "$OPS_USER" /home/$OPS_USER/.ssh
# 将运维公钥写入 authorized_keys 并设为 0600
chmod 600 /home/$OPS_USER/.ssh/authorized_keys
chown "$OPS_USER:$OPS_USER" /home/$OPS_USER/.ssh/authorized_keys
```

### 1.2 SSH 安全加固（Drop-in 配置，不直接改乱主文件）

```bash
cp -a /etc/ssh/sshd_config /etc/ssh/sshd_config.bak.$(date +%Y%m%d%H%M%S)
```

写入 `/etc/ssh/sshd_config.d/99-hardening.conf`（确认主配置含 `Include /etc/ssh/sshd_config.d/*.conf`）：

```text
# 确认新端口已在云安全组与本机防火墙放行后再修改 Port
# Port 22222
PermitRootLogin prohibit-password
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
MaxAuthTries 4
LoginGraceTime 30
ClientAliveInterval 300
ClientAliveCountMax 2
X11Forwarding no
AllowTcpForwarding local
PermitEmptyPasswords no
```

**强制校验后重载**：

```bash
sshd -t && (systemctl reload sshd 2>/dev/null || systemctl reload ssh)
```

> 若系统启用 SELinux 且更改了 SSH 端口，必须先执行：`semanage port -a -t ssh_port_t -p tcp 22222`。

### 1.3 主机防火墙最小权限（配合云安全组双层防护）

#### Ubuntu / Debian（UFW）

```bash
SSH_PORT=22 # 若已改端口务必同步修改
ufw default deny incoming
ufw default allow outgoing
ufw allow ${SSH_PORT}/tcp comment 'SSH'
ufw allow 80/tcp comment 'HTTP'
ufw allow 443/tcp comment 'HTTPS'
# 数据库/Redis 仅放行内网网段，绝不对 0.0.0.0/0 放行
# ufw allow from 10.0.0.0/8 to any port 3306 proto tcp
ufw --force enable
ufw status verbose
```

#### Rocky / Alma / RHEL / Anolis（firewalld）

```bash
systemctl enable --now firewalld
firewall-cmd --permanent --add-port=22/tcp
firewall-cmd --permanent --add-service=http
firewall-cmd --permanent --add-service=https
# 仅放行内网访问数据库
# firewall-cmd --permanent --add-rich-rule='rule family="ipv4" source address="10.0.0.0/8" port port="3306" protocol="tcp" accept'
firewall-cmd --reload
firewall-cmd --list-all
```

> **Docker 绕过防火墙陷阱**：Docker 默认直接写 `iptables` `DOCKER` 链，会绕过 UFW/firewalld！因此所有不需要公网访问的容器端口**必须**写成 `127.0.0.1:3306:3306` 或内网网卡 IP，严禁写 `3306:3306`。

### 1.4 防暴力破解（Fail2ban）

`/etc/fail2ban/jail.local`：

```ini
[DEFAULT]
bantime  = 1h
findtime = 10m
maxretry = 5
ignoreip = 127.0.0.1/8 ::1

[sshd]
enabled = true
backend = systemd
```

```bash
systemctl enable --now fail2ban
fail2ban-client status sshd
```

### 1.5 账户与操作审计基线（等保 2.0 常用项）

```bash
# 1. 检查除 root 外的 UID=0 异常特权账号
awk -F: '($3 == 0 && $1 != "root") {print "ALERT UID=0:", $1}' /etc/passwd
# 2. 检查空密码账号
awk -F: '($2 == "" ) {print "ALERT EMPTY PW:", $1}' /etc/shadow
# 3. 审计 sudo 权限
grep -rnE '^[^#].*NOPASSWD' /etc/sudoers /etc/sudoers.d/ 2>/dev/null || true
# 4. 为交互式 Shell 记录带时间戳的历史命令（/etc/profile.d/audit-history.sh）
cat <<'EOF' >/etc/profile.d/audit-history.sh
export HISTTIMEFORMAT="%F %T $(whoami) "
export HISTSIZE=10000
export HISTFILESIZE=20000
EOF
```

### 1.6 Nginx 基础安全配置片段

```nginx
server_tokens off;
ssl_protocols TLSv1.2 TLSv1.3;
ssl_ciphers ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256:ECDHE-ECDSA-AES256-GCM-SHA384:ECDHE-RSA-AES256-GCM-SHA384;
ssl_prefer_server_ciphers off;

add_header X-Frame-Options "SAMEORIGIN" always;
add_header X-Content-Type-Options "nosniff" always;
add_header Referrer-Policy "strict-origin-when-cross-origin" always;

# 防扫描器与基础 CC 限流（http 块定义）
# limit_req_zone $binary_remote_addr zone=api_limit:20m rate=20r/s;
# location /api/ { limit_req zone=api_limit burst=40 nodelay; }
```

---

## 2. 入侵排查与应急止血 SOP（怀疑中挖矿/木马时）

> **原则**：先取证再清理；若确认已被 root 级入侵，**禁止仅杀进程了事**——止血后必须用干净镜像重装系统并轮换所有凭据与密钥。

### 第一步：快速止血（不关机，保留现场证据）

1. 在云控制台安全组**封禁出站异常 IP/矿池端口**，或仅保留当前排查 IP 的入站 SSH；
2. 抓取当前易失性证据保存到 `/tmp/ir-$(date +%F-%H%M)/`。

### 第二步：八大持久化点全量排查

```bash
# 1. 异常高 CPU / 伪装进程与可执行文件路径（deleted 文件重点关注）
ps -ef --sort=-%cpu | head -n 25
ls -la /proc/[0-9]*/exe 2>/dev/null | grep -E 'deleted|/tmp|/dev/shm|/var/tmp' || true

# 2. 异常外连（矿池、C2 反弹 shell）
ss -antup | grep -E 'ESTAB|SYN-SENT'

# 3. 定时任务（系统 + 所有用户）
ls -la /etc/cron* /var/spool/cron/ /var/spool/cron/crontabs/ 2>/dev/null
for u in $(cut -d: -f1 /etc/passwd); do crontab -u "$u" -l 2>/dev/null | sed "s/^/[$u] /"; done

# 4. systemd 异常服务与近期修改的 unit
find /etc/systemd/system /usr/lib/systemd/system -mtime -14 -type f 2>/dev/null
systemctl list-unit-files --state=enabled

# 5. SSH 公钥后门
find /root /home -name authorized_keys -exec ls -la {} \; -exec cat {} \; 2>/dev/null

# 6. 动态链接库劫持（隐身进程常用手段）
cat /etc/ld.so.preload 2>/dev/null || echo "no ld.so.preload"
env | grep -i LD_

# 7. 启动脚本与 rc.local / profile 注入
grep -rnE 'curl|wget|base64|bash -i|/dev/tcp' /etc/rc.local /etc/profile /etc/profile.d /root/.bashrc /home/*/.bashrc 2>/dev/null || true

# 8. 最近登录与爆破记录
last -n 20
lastb -n 20 2>/dev/null | head -n 20
```

### 第三步：根除与复盘

- 若发现 `/etc/ld.so.preload` 或系统二进制（`ps`/`top`/`ss`/`ls`）被替换（用 `rpm -Va` 或 `debsums -c` 校验）：**直接判定宿主机不可信，迁出业务数据（校验非可执行文件）、重装系统、轮换 SSH 密钥/DB 密码/API Key**。
- 查清入侵入口（常见：弱口令 SSH、公网暴露未设密 Redis 写 crontab/authorized_keys、公网暴露 Docker 2375 端口、老版本中间件/Web 框架 RCE 漏洞）。
