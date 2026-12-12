---
name: china-mirrors
description: 中国大陆 Linux 服务器镜像源配置、云厂商免流量内网源识别、容器与开发语言包管理器加速，以及政企/纯离线内网仓库搭建专家。当需要更换 APT/YUM/DNF/APK 源、解决 Docker/GitHub/pip/npm/Cargo/Go/Maven 拉取慢或超时、或构建离线部署环境时触发。
---

# 国内镜像源与离线加速专家

## 1. 先探测环境（决定走内网源还是公网源）

在换源之前先确认 OS 版本、架构与云厂商（阿里云/腾讯云/华为云内网源免公网流量费且速度可达百 MB/s）：

```bash
cat /etc/os-release && uname -m
# 探测云厂商元数据（2 秒超时，避免卡住）
curl -fsS --connect-timeout 2 http://100.100.100.200/latest/meta-data/ >/dev/null 2>&1 && echo "CLOUD=aliyun"
curl -fsS --connect-timeout 2 http://metadata.tencentyun.com/latest/meta-data/ >/dev/null 2>&1 && echo "CLOUD=tencent"
curl -fsS --connect-timeout 2 http://169.254.169.254/openstack/latest/meta_data.json >/dev/null 2>&1 && echo "CLOUD=huawei"
```

### 云厂商内网源速查

| 云厂商 | 内网镜像域名（免公网流量） | 公网镜像域名（自建机房/混合云） |
|---|---|---|
| 阿里云 | `mirrors.cloud.aliyuncs.com` | `mirrors.aliyun.com` |
| 腾讯云 | `mirrors.tencentyun.com` | `mirrors.cloud.tencent.com` |
| 华为云 | `mirrors.myhuaweicloud.com`（内网同域自动解析内网 IP） | `mirrors.huaweicloud.com` |
| 高校公共源 | — | 清华 `mirrors.tuna.tsinghua.edu.cn` / 中科大 `mirrors.ustc.edu.cn` |

---

## 2. 操作系统包管理器换源（先备份再替换）

### 2.1 Ubuntu 24.04+（DEB822 格式 `/etc/apt/sources.list.d/ubuntu.sources`）

```bash
TS=$(date +%Y%m%d%H%M%S)
MIRROR="mirrors.aliyun.com" # 阿里云内网改为 mirrors.cloud.aliyuncs.com
if [ -f /etc/apt/sources.list.d/ubuntu.sources ]; then
  cp -a /etc/apt/sources.list.d/ubuntu.sources /etc/apt/sources.list.d/ubuntu.sources.bak.$TS
  sed -i -E "s#https?://(archive|security|ports)\.ubuntu\.com#${MIRROR:+https://$MIRROR}#g" /etc/apt/sources.list.d/ubuntu.sources
else
  cp -a /etc/apt/sources.list /etc/apt/sources.list.bak.$TS
  sed -i -E "s#https?://(archive|security|ports)\.ubuntu\.com#https://$MIRROR#g" /etc/apt/sources.list
fi
apt-get update
```

### 2.2 Debian 11 / 12 / 13

```bash
TS=$(date +%Y%m%d%H%M%S)
MIRROR="mirrors.tuna.tsinghua.edu.cn"
if [ -f /etc/apt/sources.list.d/debian.sources ]; then
  cp -a /etc/apt/sources.list.d/debian.sources /etc/apt/sources.list.d/debian.sources.bak.$TS
  sed -i -E "s#https?://(deb|security)\.debian\.org#https://$MIRROR#g" /etc/apt/sources.list.d/debian.sources
else
  cp -a /etc/apt/sources.list /etc/apt/sources.list.bak.$TS
  sed -i -E "s#https?://(deb|security)\.debian\.org#https://$MIRROR#g" /etc/apt/sources.list
fi
apt-get update
```

### 2.3 Rocky Linux / AlmaLinux / Anolis / openEuler（DNF）

```bash
TS=$(date +%Y%m%d%H%M%S)
mkdir -p /etc/yum.repos.d/bak-$TS
cp -a /etc/yum.repos.d/*.repo /etc/yum.repos.d/bak-$TS/

# Rocky Linux 9 示例（替换为阿里云源）
sed -e 's|^mirrorlist=|#mirrorlist=|g' \
    -e 's|^#baseurl=http://dl.rockylinux.org/\$contentdir|baseurl=https://mirrors.aliyun.com/rockylinux|g' \
    -i.bak /etc/yum.repos.d/rocky*.repo

# AlmaLinux 9 示例
# sed -e 's|^mirrorlist=|#mirrorlist=|g' \
#     -e 's|^# baseurl=https://repo.almalinux.org|baseurl=https://mirrors.aliyun.com|g' \
#     -i.bak /etc/yum.repos.d/almalinux*.repo

dnf clean all && dnf makecache
```

> **注意**：CentOS 7 已 EOL，必须切到 `https://mirrors.aliyun.com/centos-vault/7.9.2009/`（原 `mirrorlist.centos.org` 已下线）。

### 2.4 Alpine Linux（容器构建常用）

```bash
cp -a /etc/apk/repositories /etc/apk/repositories.bak.$(date +%Y%m%d%H%M%S)
sed -i 's#dl-cdn.alpinelinux.org#mirrors.aliyun.com#g' /etc/apk/repositories
apk update
```

---

## 3. 容器镜像加速（Docker / containerd）

### 3.1 Docker Daemon 镜像加速与日志限额

```bash
mkdir -p /etc/docker
[ -f /etc/docker/daemon.json ] && cp -a /etc/docker/daemon.json /etc/docker/daemon.json.bak.$(date +%Y%m%d%H%M%S)
```

> **重要**：公用第三方 Docker Hub 加速域名经常变更或限流。**生产环境强烈建议**：
> 1. 使用云厂商企业镜像仓库（阿里云 ACR / 腾讯云 TCR / 华为云 SWR）提供的**专属加速地址**或私有镜像同步；
> 2. 内网集群自建 **Harbor Proxy Cache**，由单台具备出口代理的节点统一缓存。

```json
{
  "registry-mirrors": [
    "https://<你的专属ACR或自建Harbor加速地址>",
    "https://docker.m.daocloud.io"
  ],
  "log-driver": "json-file",
  "log-opts": {
    "max-size": "100m",
    "max-file": "3"
  },
  "storage-driver": "overlay2"
}
```

校验 JSON 后平滑重载（注意修改 `registry-mirrors` 需 `restart`，会重启容器，非维护窗口慎用）：

```bash
python3 -m json.tool /etc/docker/daemon.json >/dev/null 2>&1 || jq . /etc/docker/daemon.json >/dev/null
systemctl daemon-reload && systemctl reload docker || systemctl restart docker
docker info | grep -A 5 "Registry Mirrors"
```

### 3.2 Kubernetes / containerd 镜像映射

- `registry.k8s.io` → `registry.aliyuncs.com/google_containers`
- `kubeadm init --image-repository=registry.aliyuncs.com/google_containers`
- containerd 使用 `/etc/containerd/certs.d/<upstream>/hosts.toml` 独立配置每个上游仓库的 mirror，**避免直接改旧版 `config.toml` mirrors 字段**。

---

## 4. 开发语言与依赖生态国内源

### 4.1 Python（pip / uv）

```bash
# pip 全局配置（清华源 + 阿里云备用）
pip config set global.index-url https://pypi.tuna.tsinghua.edu.cn/simple
pip config set global.extra-index-url https://mirrors.aliyun.com/pypi/simple/
pip config set global.timeout 60

# uv
export UV_INDEX_URL="https://pypi.tuna.tsinghua.edu.cn/simple"
```

### 4.2 Node.js（npm / pnpm / yarn / Corepack）

```bash
npm config set registry https://registry.npmmirror.com
pnpm config set registry https://registry.npmmirror.com
# 二进制下载镜像（Electron / Sharp / Node-gyp / Playwright）
export ELECTRON_MIRROR="https://npmmirror.com/mirrors/electron/"
export SASS_BINARY_SITE="https://npmmirror.com/mirrors/node-sass/"
```

### 4.3 Go

```bash
go env -w GO111MODULE=on
go env -w GOPROXY=https://goproxy.cn,https://mirrors.aliyun.com/goproxy/,direct
go env -w GOSUMDB=sum.golang.google.cn
```

### 4.4 Rust（rustup / Cargo）

```bash
# rustup 安装与工具链更新
export RUSTUP_DIST_SERVER="https://rsproxy.cn"
export RUSTUP_UPDATE_ROOT="https://rsproxy.cn/rustup"
```

`~/.cargo/config.toml`（Rust 1.68+ 必须用 `sparse` 协议，速度比 git 索引快 10 倍）：

```toml
[source.crates-io]
replace-with = "rsproxy-sparse"

[source.rsproxy-sparse]
registry = "sparse+https://rsproxy.cn/index/"

[net]
git-fetch-with-cli = true
```

### 4.5 Java（Maven `~/.m2/settings.xml`）

```xml
<mirrors>
  <mirror>
    <id>aliyunmaven</id>
    <mirrorOf>central,jcenter</mirrorOf>
    <name>Aliyun Public</name>
    <url>https://maven.aliyun.com/repository/public</url>
  </mirror>
</mirrors>
```

---

## 5. 政企 / 纯离线内网环境方案

当生产主机完全无外网出口时：

1. **OS 离线包**：
   - Debian/Ubuntu：同版本联网机执行 `apt-get install --download-only -y <pkg>`，拷贝 `/var/cache/apt/archives/*.deb`，离线机 `dpkg -i *.deb`；批量构建本地源用 `dpkg-scanpackages . /dev/null | gzip -9c > Packages.gz`。
   - Rocky/RHEL：联网机 `dnf download --resolve --destdir=/tmp/rpms <pkg>`，离线机 `dnf localinstall --disablerepo='*' /tmp/rpms/*.rpm` 或 `createrepo_c` 建本地 HTTP 源。
2. **容器离线导入导出**：
   ```bash
   # 联网构建机（指定平台避免 ARM/AMD64 错配）
   docker pull --platform linux/amd64 nginx:1.27-alpine
   docker save nginx:1.27-alpine | zstd -T0 -o nginx-1.27-amd64.tar.zst
   # 离线目标机
   zstd -dc nginx-1.27-amd64.tar.zst | docker load
   ```
3. **应用依赖离线化**：
   - Python：`pip download -r requirements.txt -d ./wheelhouse` → `pip install --no-index --find-links=./wheelhouse -r requirements.txt`
   - Rust：`cargo vendor` 打包 `vendor/`
   - Go：`go mod vendor`

---

## 6. 验证与回滚

- **验证**：执行一次更新与元数据校验（`apt-get update` / `dnf makecache` / `curl -I <mirror>`），确认 HTTP 200 且无 GPG 签名错误（**禁止**长期使用 `--allow-unauthenticated` 或 `gpgcheck=0` 绕过签名）。
- **回滚**：将 `.bak.<TS>` 原文件 `mv` 还原后重新 `apt-get update` / `dnf clean all && dnf makecache`。
