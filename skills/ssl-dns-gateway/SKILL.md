---
name: ssl-dns-gateway
description: 中国大陆域名解析、acme.sh + 阿里云/腾讯云 DNS API 自动签发与续签泛域名 HTTPS 证书、Nginx/HAProxy + Keepalived 高可用网关、真实客户端 IP 透传与灰度/维护页切换专家。当需要申请/自动续签 SSL 证书、配置 HTTPS 最佳实践、透传 SLB/CDN 真实 IP 或搭建高可用入口网关时触发。
---

# 域名解析、HTTPS 证书与高可用网关专家

## 1. 国内自动化 HTTPS 证书（`acme.sh` + DNS-01 泛域名）

> **国内必知坑**：`acme.sh` 默认 CA 为 ZeroSSL，有时需要注册邮箱；国内服务器使用 **AliDNS / DNSPod / HuaweiDNS** 的 DNS-01 模式可一键签发 `*.example.com` 泛域名证书，且无需开放 80 端口（适合内网/非标端口站点）。

### 1.1 安装与切换 Let's Encrypt

```bash
curl https://get.acme.sh | sh -s email=ops@example.com
~/.acme.sh/acme.sh --set-default-ca --server letsencrypt
```

### 1.2 通过国内 DNS API 签发泛域名证书（ECDSA ECC 更快更安全）

#### 阿里云 DNS（创建最小权限 RAM 子账号，仅授权 `AliyunDNSFullAccess`）

```bash
export Ali_Key="<RAM_AccessKey_ID>"
export Ali_Secret="<RAM_AccessKey_Secret>"
~/.acme.sh/acme.sh --issue --dns dns_ali -d example.com -d '*.example.com' --keylength ec-256
```

#### 腾讯云 DNSPod（`dns_tencent` 新版 SecretId/SecretKey）

```bash
export Tencent_SecretId="<SecretId>"
export Tencent_SecretKey="<SecretKey>"
~/.acme.sh/acme.sh --issue --dns dns_tencent -d example.com -d '*.example.com' --keylength ec-256
```

### 1.3 安装证书到固定路径并绑定自动重载（**严禁直接引用 `~/.acme.sh/` 内部路径！**）

```bash
mkdir -p /etc/nginx/ssl/example.com
~/.acme.sh/acme.sh --install-cert -d example.com --ecc \
  --key-file       /etc/nginx/ssl/example.com/privkey.pem \
  --fullchain-file /etc/nginx/ssl/example.com/fullchain.pem \
  --reloadcmd      "nginx -t && systemctl reload nginx"
```

### 1.4 证书与自动续签验证

```bash
# 查看自动续签定时任务
crontab -l | grep acme.sh
# 查证书域名、颁发者与到期时间
openssl x509 -in /etc/nginx/ssl/example.com/fullchain.pem -noout -subject -issuer -dates
# 远程探测线上实际生效证书链
echo | openssl s_client -servername example.com -connect example.com:443 2>/dev/null \
  | openssl x509 -noout -dates -issuer
```

---

## 2. Nginx HTTPS 与网关生产配置模板

```nginx
# HTTP 全站强制跳转 HTTPS
server {
    listen 80;
    listen [::]:80;
    server_name example.com *.example.com;
    return 301 https://$host$request_uri;
}

# 兜底拒绝未知 Host / 直接 IP 扫描访问（防恶意域名解析蹭备案！）
server {
    listen 80 default_server;
    listen 443 ssl default_server;
    server_name _;
    ssl_reject_handshake on; # Nginx 1.19.4+ 直接拒绝无效 SNI 握手
    return 444;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name app.example.com;

    ssl_certificate     /etc/nginx/ssl/example.com/fullchain.pem;
    ssl_certificate_key /etc/nginx/ssl/example.com/privkey.pem;
    ssl_session_timeout 1d;
    ssl_session_cache shared:SSL:20m;
    ssl_session_tickets off;
    ssl_protocols TLSv1.2 TLSv1.3;
    ssl_ciphers ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256:ECDHE-ECDSA-AES256-GCM-SHA384:ECDHE-RSA-AES256-GCM-SHA384;
    ssl_prefer_server_ciphers off;

    # 确认全站 HTTPS 稳定后再开启 HSTS（先从短 max-age 开始测试）
    add_header Strict-Transport-Security "max-age=31536000; includeSubDomains" always;

    location / {
        proxy_pass http://app_backend;
        proxy_http_version 1.1;
        proxy_set_header Connection "";
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

> **国内合规提醒**：使用 `default_server` + `ssl_reject_handshake on` / `return 444` 可彻底防止未授权域名恶意指向你的公网 IP 引发 ICP 备案核查风险。

---

## 3. 云 SLB / CDN 后面透传真实客户端 IP

当 Nginx 前面挂了阿里云 SLB / 腾讯云 CLB / CDN 时，`$remote_addr` 默认变成负载均衡内网 IP，需开启 `ngx_http_realip_module`（**仅信任可信回源网段，严禁信任 `0.0.0.0/0` 否则客户端可伪造 `X-Forwarded-For`！**）：

```nginx
set_real_ip_from 10.0.0.0/8;
set_real_ip_from 100.64.0.0/10;   # 阿里云 SLB 常见回源网段
set_real_ip_from 172.16.0.0/12;
real_ip_header X-Forwarded-For;
real_ip_recursive on;
```

---

## 4. 高可用入口与维护/灰度切换

### 4.1 自建机房双机高可用（Nginx + Keepalived VIP）

- 主备均配置 `state BACKUP` + `nopreempt`（非抢占模式，主节点故障恢复后不会二次震荡抢回 VIP）；
- 绑定健康检查脚本 `vrrp_script chk_nginx`（`killall -0 nginx` 或本地探活 `/healthz`，连续 2 次失败降权切换）；
- 公有云 VPC 内通常不支持免费 ARP 漂移，优先用云厂商 **SLB/CLB + 多可用区后端** 或云厂商 **HAVIP**。

### 4.2 零中断维护页快速切换

在 Nginx `server` 块中预埋标志文件检测：

```nginx
set $maint 0;
if (-f /etc/nginx/flags/maintenance.on) { set $maint 1; }
# 允许运维办公网白名单绕过维护页做上线验收
if ($remote_addr = 1.2.3.4) { set $maint 0; }
if ($maint = 1) { return 503; }

error_page 503 @maintenance;
location @maintenance {
    root /opt/apps/maintenance;
    rewrite ^(.*)$ /503.html break;
}
```

开启维护：`touch /etc/nginx/flags/maintenance.on`（无需 reload Nginx，毫秒级生效）；
结束维护：`rm -f /etc/nginx/flags/maintenance.on`。
