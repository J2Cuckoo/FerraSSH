---
name: linux-troubleshooting
description: Linux 生产服务器高并发故障排查与根因定位专家。当服务器出现 CPU 飙高、负载异常、内存泄漏/OOM、磁盘空间或 inode 耗尽、IO 阻塞、网络丢包/连接超时、502/504 报错或服务卡死时触发。
---

# 高并发故障排查与根因定位专家

> **方法论**：先用 60 秒全局画像锁定瓶颈维度（CPU / 内存 / 磁盘 IO / 网络 / 应用自身），**先止血保现场再根治**，禁止没看日志就盲目重启导致现场丢失。

---

## 1. 黄金 60 秒全局诊断流（一键先跑）

```bash
uptime                          # 1/5/15 分钟平均负载（对比 nproc）
dmesg -T | tail -n 30           # 内核级报错：OOM Killer、磁盘坏道、conntrack 满、网卡丢包
vmstat 1 5                      # r(运行队列)、b(不可中断IO)、si/so(swap抖动)、us/sy/wa/st
mpstat -P ALL 1 3 2>/dev/null   # 单核打满还是全核打满？软中断 %soft 是否异常？
free -h                         # 重点看 available 而非 free（buff/cache 可回收）
df -h && df -i                  # 磁盘空间与 inode 双查
iostat -xz 1 3 2>/dev/null      # %util、await、aqu-sz 判断磁盘是否打满
ss -s                           # TCP 连接总数与各状态分布
```

---

## 2. 分维度根因定位

### 2.1 CPU 飙高 / 负载高

1. **区分用户态 (`us`)、内核态 (`sy`)、IO 等待 (`wa`)、虚拟化抢占 (`st`)**：
   - `us` 高 → 应用代码死循环、频繁 Full GC、正则回溯、加解密；
   - `sy` 高 → 大量系统调用、锁竞争、频繁上下文切换（`vmstat` 中 `cs` 极高）；
   - `wa` 高 + 负载高 → 进程处于 `D` 状态（不可中断 IO 睡眠），转向 **2.3 磁盘 IO**；
   - `st` 高 → 云主机宿主机超售被邻居抢占 CPU，需工单迁移宿主机或升配独享型。

2. **定位到具体线程与代码栈**：
   ```bash
   # 找最耗 CPU 的进程
   ps -eo pid,ppid,%cpu,%mem,stat,cmd --sort=-%cpu | head -n 15
   # 找该进程内最耗 CPU 的线程 TID
   top -H -b -n 1 -p <PID> | head -n 20
   # Java 线程映射：将 TID 转为十六进制并在 jstack 中定位
   printf "%x\n" <TID>
   jstack <PID> | grep -A 30 "nid=0x<hex_tid>"
   # 通用原生/C++/Go/Rust 热点采样（10 秒）
   perf top -p <PID>
   ```

### 2.2 内存飙高与 OOM

```bash
# 1. 确认是否刚发生过 OOM Killer
dmesg -T | grep -iE 'killed process|out of memory|oom-killer' | tail -n 20

# 2. 按真实物理占用 RSS 排序进程
ps -eo pid,ppid,%mem,rss,vsz,cmd --sort=-rss | head -n 15

# 3. 排查内核 Slab 泄漏（dentry / inode cache 暴涨）
slabtop -o -s c | head -n 20

# 4. Java 堆内存与 GC 状态
jstat -gcutil <PID> 1000 5
# 留存现场（会触发短暂停顿，先摘除流量再做）
# jmap -dump:live,format=b,file=/tmp/heap-$(date +%H%M).hprof <PID>
```

> **注意**：`free` 低但 `available` 充足属于正常的 Linux PageCache，**不是内存泄漏**；切勿在生产环境定时写 `drop_caches`，会导致磁盘读 IO 瞬时暴涨。

### 2.3 磁盘满（空间满 / inode 满 / 已删未释放）

```bash
# 1. 快速定位单文件系统大目录（-x 不跨挂载点）
du -xh --max-depth=2 / | sort -rh | head -n 20

# 2. 经典坑：df 显示 100% 但 du 统计很少 → 文件被 rm 删除但进程仍持有句柄！
lsof +L1 | sort -k7 -rn | head -n 20
# 优雅释放：向持有日志句柄的进程发 reload/USR1，或清空截断 `: > /proc/<PID>/fd/<FD>`，严禁直接 rm 正在写的日志！

# 3. 经典坑：空间还剩很多但报 "No space left on device" → inode 耗尽（海量小文件/session/队列）
df -i
find / -xdev -printf '%h\n' 2>/dev/null | sort | uniq -c | sort -rn | head -n 15

# 4. 常见膨胀大户检查
journalctl --disk-usage
docker system df 2>/dev/null || true
```

### 2.4 网络故障、连接超时与 502 / 504

```bash
# 1. TCP 各状态统计（排查 TIME_WAIT 端口耗尽 / CLOSE_WAIT 连接泄漏 / SYN_RECV 洪泛）
ss -tan | awk 'NR>1 {++s[$1]} END {for(k in s) print k, s[k]}' | sort -k2 -rn

# 2. 查谁在大量制造 CLOSE_WAIT（通常是本机应用未关闭上游/HTTP 响应体）
ss -tanp state close-wait | head -n 30

# 3. 检查内核连接跟踪表是否满（满后会静默丢包！）
sysctl net.netfilter.nf_conntrack_count net.netfilter.nf_conntrack_max 2>/dev/null

# 4. 检查 listen 队列溢出（Recv-Q 接近 Send-Q 即全连接队列打满！）
ss -lnt
netstat -s 2>/dev/null | grep -iE 'overflow|drop|retrans|listen' | head -n 15

# 5. 链路与 DNS 诊断
mtr -rn -c 20 <目标IP或域名>
dig +stats <域名>

# 6. 精准抓包（-nn 禁解析，-c 限包数防打满磁盘）
tcpdump -i any -nn -c 200 'host <对端IP> and port <端口>' -w /tmp/cap.pcap
```

### 2.5 Nginx 502 / 504 快速定位表

| 现象 | 常见根因 | 首查命令 |
|---|---|---|
| `502 Bad Gateway`（`Connection refused`） | 后端进程挂了 / 端口不对 / SELinux 拦截 | `tail -n 30 /var/log/nginx/error.log`、`ss -lntp` |
| `502`（`upstream prematurely closed`） | 后端 OOM 被杀 / keepalive 超时竞态 / PHP-FPM max_children 满 | `dmesg -T \| grep -i oom`、应用 stderr |
| `504 Gateway Time-out` | 后端慢 SQL / 死锁 / 外部 API 阻塞 / `proxy_read_timeout` 过小 | 对比 Nginx `urt=` 与数据库慢日志/锁等待 |
| `413 Request Entity Too Large` | 上传文件超出 `client_max_body_size` | 调大对应 `server/location` 的 `client_max_body_size` |

---

## 3. 故障处理后的标准收尾

1. **保存根因证据**：记录触发时间、关键指标截图/命令输出、故障日志片段；
2. **临时止血转永久修复**：重启/扩容止血后，必须落到代码修复、参数调优、限流或告警规则补齐；
3. **验证恢复**：连续观察核心指标（错误率、P99 耗时、CPU/内存/连接数）稳定 15 分钟以上。
