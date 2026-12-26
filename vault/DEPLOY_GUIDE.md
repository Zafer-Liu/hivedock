# HiveDock Cloud Memory Vault 部署指南

本指南覆盖 `vault/` 服务端（Axum + SQLite，含 **Remote MCP** `/mcp` 与 **REST 注入/检索** `/memory/*`）从常用云服务器、PaaS 平台到本地算力设备（香橙派 / 树莓派）的完整部署步骤。

> [!TIP]
> 仅需快速了解 API 契约或环境变量，请先看 [README.md](./README.md)。若计划长期 7×24 给手机/远程设备调用记忆，优先选择 **Linux VPS**、**Railway / Fly.io** 或 **香橙派/树莓派 + Tailscale / Cloudflare Tunnel**。

---

## 1. 前置准备与架构选型

### 1.1 生成访问凭据（PAT）

`VAULT_TOKENS` 用于保护所有同步、MCP 与 REST 业务接口（仅 `GET /health` 与 CORS `OPTIONS` 免认证）。请生成高熵随机串，不要使用弱口令。

Linux / macOS / Git Bash：

```bash
openssl rand -hex 24
```

Windows PowerShell：

```powershell
-join ((1..24) | ForEach-Object { '{0:x2}' -f (Get-Random -Max 256) })
```

如需为不同设备（如桌面端、手机客户端、iOS 快捷指令）分配独立凭据以便单独吊销，可用英文逗号分隔多个 PAT：

```env
VAULT_TOKENS=<desktop_pat>,<mobile_pat>,<shortcut_pat>
```

### 1.2 解密口令模式（必读）

- **服务端托管口令模式（推荐个人私有部署）**：设置环境变量 `VAULT_SYNC_PASSWORD`，值与桌面端 HiveDock「设置 → 云端同步 → 同步密码」**完全一致**。
  - `vault.sqlite3` 依然保持 **AES-256-GCM 全密文落盘**，口令仅在内存中经 `SHA-256` 派生为密钥，绝不写入数据库或日志；
  - 手机等客户端只需携带 `Authorization: Bearer <PAT>` 即可调用 `/mcp` 和 `/memory/*`。
- **零知识盲存模式（默认）**：不设置 `VAULT_SYNC_PASSWORD`。
  - 服务端完全不知道密钥，`/health` 中 `cloud_mcp_enabled` 为 `false`；
  - 客户端访问 `/mcp` 或 `/memory/*` 时需额外携带请求头 `X-Vault-Key: <同步密码>`（服务端按请求临时解密，不缓存）。

> [!CAUTION]
> 无论采用哪种模式，请务必使用 **HTTPS** 对外提供服务，避免 PAT 或 `X-Vault-Key` 在明文链路中泄露；同时确保 `.env` / `/etc/vault.env` 权限为 `600`，不要提交到 Git 仓库。

### 1.3 环境变量总表

| 变量名 | 默认值 | 必填 | 说明 |
|---|---|---|---|
| `VAULT_DB` | `vault.sqlite3` | 推荐显式指定 | SQLite 数据库路径。容器/香橙派请放在持久卷或本地 SSD，例如 `/data/vault.sqlite3` |
| `PORT` | `8787` | 否 | 监听端口，服务固定绑定 `0.0.0.0:$PORT` |
| `VAULT_TOKENS` | 空 | 推荐 | 逗号分隔的 PAT 列表；若数据库 `tokens` 表为空且未设置此变量，首次启动会生成一次随机 PAT 并打印到 stdout |
| `VAULT_SYNC_PASSWORD` | 空 | 开启云端 MCP 时必填 | 需与桌面端同步密码一致；仅用于内存派生 AES-256 密钥，不落盘、不打印 |
| `VAULT_ENVELOPE_PATH` | 空 | 否 | 配合 `VAULT_SYNC_PASSWORD` 使用，启动时从 `AMVAULT1` 信封文件（`vault.amv`）幂等导入缺失对象与墓碑，适合冷启动或 Colab 测试 |
| `VAULT_UPSTREAM_KIND` | `none` | 否 | **方案二（上游信封桥接）**：`none`（方案一直连）/ `webdav`（含本机 OpenList 百度网盘）/ `file`（本地或挂载的 `vault.amv`） |
| `VAULT_UPSTREAM_URL` | 空 | 方案二必填 | WebDAV 地址（如 `http://127.0.0.1:5244/dav/baidu` 或直指 `.../vault.amv`）；`file` 模式也可填 `VAULT_UPSTREAM_PATH` |
| `VAULT_UPSTREAM_USER` | 空 | 视 WebDAV 而定 | WebDAV 用户名（本机 OpenList 常用 `hivedock` 或管理员账号） |
| `VAULT_UPSTREAM_PASSWORD` | 空 | 视 WebDAV 而定 | WebDAV 密码 / 应用密码 |
| `VAULT_UPSTREAM_INTERVAL_SECS` | `60` | 否 | 上游信封轮询间隔（秒，自动钳制在 `15..=3600`；百度网盘 / WebDAV 推荐 `600`） |
| `VAULT_UPSTREAM_PUSH` | `true` | 否 | 设为 `false` 时仅拉取不回写（只读镜像模式）；默认为双向同步 |
| `VAULT_MCP_WRITE_POLICY` | 开启 | 否 | 设为 `disabled` / `off` / `false` / `0` 可关闭云端 MCP 写入与遗忘工具 |
| `VAULT_EMBEDDING_URL` | 空 | 否 | （Phase 2 可选）OpenAI 兼容 Embedding 服务地址（如 `https://api.openai.com/v1` 或本地 Ollama `http://127.0.0.1:11434/v1`）；留空仅用关键词检索 |
| `VAULT_EMBEDDING_MODEL` | 空 | 开启语义时必填 | Embedding 模型名（如 `text-embedding-3-small` / `bge-m3`） |
| `VAULT_EMBEDDING_API_KEY` | 空 | 视接口而定 | Embedding 接口 Bearer Key（本地无鉴权服务可留空） |
| `VAULT_EMBEDDING_BATCH_SIZE` | `64` | 否 | 单次调用 Embedding 接口的批大小（钳制 `1..=128`；边缘 NPU 如香橙派 BGE-M3 建议设 `16`） |
| `VAULT_EMBEDDING_QUERY_BUDGET` | `64` | 否 | 单次 `recall_memory` 最多即时计算的未缓存向量条数（钳制 `0..=512`）。单卡边缘 NPU 后台预热期间建议设 `0`（仅发 1 次查询向量，对所有已缓存向量即时打分 + 关键词 RRF 融合） |
| `VAULT_VECTOR_DB` | `$VAULT_DB.vectors.sqlite3` | 否 | 持久化语义向量缓存 SQLite 路径（`VAULT_DB=:memory:` 时默认纯内存）；重启直接预加载，无需重算 |
| `VAULT_OAUTH_ENABLED` | `false` | 否 | （Phase 2 可选）设为 `true` 开启单用户 OAuth 2.1，适配强制 OAuth 远程连接器的官方手机客户端 |
| `VAULT_PUBLIC_URL` | 自动推断 | 推荐 | 开启 OAuth 2.1 时建议填对外 HTTPS 地址（如 `https://memory.example.com`） |
| `VAULT_OAUTH_PASSCODE` | 空 | 否 | OAuth 授权同意页的确认口令；不填时直接使用任意有效 `VAULT_TOKENS` PAT 完成授权 |
| `VAULT_OAUTH_CLIENT_ID` | 空 | 否 | 静态机密 OAuth 客户端 ID（与 `VAULT_OAUTH_CLIENT_SECRET` 成对配置，适配要求预填 Client ID/Secret 的远程连接器） |
| `VAULT_OAUTH_CLIENT_SECRET` | 空 | 否 | 静态机密 OAuth 客户端密钥（支持 `client_secret_basic` 与 `client_secret_post`，可省略 PKCE） |

### 1.4 部署平台选型对比

| 平台 | 适合人群 | 持久存储 | HTTPS 方式 | 成本与限制 |
|---|---|---|---|---|
| **Linux VPS**（阿里云 / 腾讯云 / 华为云 / AWS / DigitalOcean / Hetzner） | 有域名、追求完全可控与低延迟 | 本地磁盘 `./data` 或 `/data` | Caddy 自动申请 / Nginx + Certbot | 轻量服务器低成本，7×24 稳定，推荐 |
| **Railway / Render / Fly.io** | 不想维护服务器和反代 | 平台持久卷挂载 `/data` | 平台内置 HTTPS | 上手最快，注意**必须单实例**运行防 SQLite 写锁冲突 |
| **Google Cloud Run** | 已使用 GCP 生态 | 无状态容器（需外挂存储或冷启动导入） | 平台内置 HTTPS | 按请求计费，**不适合直接把唯一 SQLite 放本地容器盘** |
| **香橙派 / 树莓派 / NAS** | 已有常开家用算力设备、偏好数据在家 | eMMC / NVMe / USB SSD（避开 TF 卡） | Tailscale / Cloudflare Tunnel / DDNS + Caddy | 零月费、隐私最强，外网穿透配置稍多 |
| **Google Colab + Cloudflare Tunnel** | 临时体验、联调验证 | `/tmp/vault.sqlite3` + `VAULT_ENVELOPE_PATH` 导入 `vault.amv` | Cloudflare Tunnel 域名 | 硬性 24 小时运行上限、无常驻保障，**仅限测试** |

---

## 2. 常用云服务器（Linux VPS）

适用于 Ubuntu 22.04 / 24.04 或 Debian 12 的阿里云、腾讯云、华为云、AWS Lightsail / EC2、DigitalOcean、Hetzner 等主机。

> [!NOTE]
> 在云厂商安全组/防火墙中，**仅放行 `22`（SSH）、`80`（HTTP）、`443`（HTTPS）**；不要把 `8787` 端口直接暴露到公网。

### 方式 A（推荐）：Docker Compose + Caddy 自动 HTTPS

在服务器上将本仓库的 `vault/` 目录上传至 `/opt/hivedock-vault`（或克隆仓库后进入 `vault/` 目录），创建以下文件：

#### 1. 创建 `.env`（保存密钥）

```bash
cd /opt/hivedock-vault
mkdir -p data
cat > .env <<'EOF'
VAULT_DOMAIN=memory.example.com
VAULT_TOKENS=请替换为_openssl_rand_-hex_24_生成的随机串
VAULT_SYNC_PASSWORD=请替换为与桌面端一致的同步密码
EOF
chmod 600 .env
```

#### 2. 创建 `Caddyfile`

```caddyfile
{$VAULT_DOMAIN} {
    # 避免大体积 l1-auto-agg 同步包触发体积限制，并关闭缓冲以兼容 Streamable HTTP
    reverse_proxy vault:8787 {
        flush_interval -1
    }
}
```

#### 3. 创建 `docker-compose.yml`

```yaml
services:
  vault:
    build:
      context: .
      dockerfile: Dockerfile
    container_name: hivedock-vault
    restart: unless-stopped
    environment:
      VAULT_DB: /data/vault.sqlite3
      PORT: "8787"
      VAULT_TOKENS: ${VAULT_TOKENS}
      VAULT_SYNC_PASSWORD: ${VAULT_SYNC_PASSWORD:-}
    volumes:
      - ./data:/data
    expose:
      - "8787"
    # 注：vault/Dockerfile 运行镜像未预装 curl/python3，如需容器内健康检查，
    # 请先在 Dockerfile 中安装 curl，再取消下方注释：
    # healthcheck:
    #   test: ["CMD-SHELL", "curl -fsS http://127.0.0.1:8787/health || exit 1"]
    #   interval: 30s
    #   timeout: 5s
    #   retries: 3

  caddy:
    image: caddy:2-alpine
    container_name: hivedock-caddy
    restart: unless-stopped
    depends_on:
      - vault
    ports:
      - "80:80"
      - "443:443"
      - "443:443/udp"
    environment:
      VAULT_DOMAIN: ${VAULT_DOMAIN}
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - caddy-data:/data
      - caddy-config:/config

volumes:
  caddy-data:
  caddy-config:
```

> [!NOTE]
> 部署完成后请使用第 5 节的外部 `curl` 命令验证 `/health`、`/mcp` 与 `/memory/context`。

#### 4. 启动服务

```bash
docker compose up -d --build
docker compose logs -f vault
```

看到 `agent-manager-vault listening on http://0.0.0.0:8787 (cloud_mcp=true)` 且域名已解析到服务器 IP，Caddy 会自动完成 TLS 证书签发与续期。

---

### 方式 B：Nginx 反向代理 + Certbot HTTPS

适合服务器上已有 Nginx 的场景（后端 `vault` 可用方式 A 去掉 Caddy、仅将 `ports: ["127.0.0.1:8787:8787"]` 映射至本机，或用方式 C `systemd` 运行）。

> [!IMPORTANT]
> 必须配置 **`client_max_body_size 0;`**（Nginx 默认 `1m` 会导致桌面端全量 `l1-auto-agg:*` 同步包报 `413 Request Entity Too Large`），以及 **`proxy_buffering off;`**（兼容 Remote MCP Streamable HTTP 响应）。

新建 `/etc/nginx/sites-available/hivedock-vault`：

```nginx
server {
    listen 80;
    server_name memory.example.com;

    # 允许任意大小的 E2EE 同步包（如 l1-auto-agg:*）
    client_max_body_size 0;

    location / {
        proxy_pass http://127.0.0.1:8787;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;

        # Streamable HTTP MCP 必需
        proxy_buffering off;
        proxy_cache off;
        proxy_read_timeout 300s;
        proxy_send_timeout 300s;
    }
}
```

启用站点并签发 Let's Encrypt 证书：

```bash
sudo ln -s /etc/nginx/sites-available/hivedock-vault /etc/nginx/sites-enabled/
sudo nginx -t && sudo systemctl reload nginx
sudo certbot --nginx -d memory.example.com
```

---

### 方式 C：原生二进制 + `systemd`

适合不想装 Docker、追求极低内存占用的小规格 VPS（512MB 内存即可稳定运行）。

#### 1. 编译或上传二进制

在 VPS 上有 Rust 环境时（需 ≥ 1GB 内存或开启 swap）：

```bash
cd /opt/hivedock-vault
cargo build --release
sudo install -m 0755 target/release/agent-manager-vault /usr/local/bin/agent-manager-vault
```

（若在开发机编译，直接 `scp` 上传对应架构二进制到 `/usr/local/bin/agent-manager-vault` 并 `chmod +x`。）

#### 2. 创建低权限用户与数据目录

```bash
sudo useradd --system --home /nonexistent --shell /usr/sbin/nologin vault
sudo mkdir -p /data
sudo chown vault:vault /data
sudo chmod 0750 /data
```

#### 3. 创建环境变量文件（权限 `600`）

```bash
sudo tee /etc/vault.env > /dev/null <<'EOF'
VAULT_DB=/data/vault.sqlite3
PORT=8787
VAULT_TOKENS=请替换为_openssl_rand_-hex_24_生成的随机串
VAULT_SYNC_PASSWORD=请替换为与桌面端一致的同步密码
EOF
sudo chown root:vault /etc/vault.env
sudo chmod 0640 /etc/vault.env
```

#### 4. 安装并启动 `systemd` 服务

复用仓库内置的 [vault.service](./deploy/vault.service)，取消 `EnvironmentFile=-/etc/vault.env` 行首注释：

```bash
sudo cp deploy/vault.service /etc/systemd/system/vault.service
sudo sed -i 's|^# EnvironmentFile=-/etc/vault.env|EnvironmentFile=-/etc/vault.env|' /etc/systemd/system/vault.service
sudo systemctl daemon-reload
sudo systemctl enable --now vault
sudo systemctl status vault
```

查看实时日志：

```bash
sudo journalctl -u vault -f
```

---

## 3. 主流 PaaS / 容器平台

> [!WARNING]
> `vault/` 使用本地 SQLite（WAL 模式），**所有 PaaS 平台必须保持单实例（Replica = 1）**，多实例并发挂载同一数据库会导致写锁冲突或数据损坏。

### 3.1 Railway（最推荐省心云平台）

1. 在 Railway 新建 Project，连接你的仓库并将 **Root Directory** 设为 `vault`（或直接从 `vault/Dockerfile` 构建）。
2. 在服务 **Volumes** 中添加一个持久卷，挂载路径填 **`/data`**。
3. 在 **Variables** 中配置：
   - `VAULT_DB=/data/vault.sqlite3`
   - `VAULT_TOKENS=<随机 PAT>`
   - `VAULT_SYNC_PASSWORD=<与桌面端一致的同步密码>`
   - （`PORT` 由 Railway 自动注入，无需手填）
4. 在 **Settings → Deploy → Healthcheck Path** 中填入 **`/health`**。
5. 确保 **Replicas = 1**，生成公开 HTTPS 域名（`https://xxx.up.railway.app`）即可。

### 3.2 Render / Fly.io

- **Render**：创建 Web Service（Docker），挂载 **Persistent Disk** 至 `/data`，配置同样的环境变量与 Health Check Path `/health`，保持 1 个实例（注意 Render 免费版无持久盘，需使用支持 Disk 的方案）。
- **Fly.io**：
  1. 在 `vault/` 目录执行 `fly launch --no-deploy`，选择离你最近的区域。
  2. 创建持久卷：`fly volumes create vault_data --size 1 --region <region>`。
  3. 在 `fly.toml` 中配置挂载与单机约束：
     ```toml
     [mounts]
       source = "vault_data"
       destination = "/data"

     [env]
       VAULT_DB = "/data/vault.sqlite3"
       PORT = "8787"

     [http_service]
       internal_port = 8787
       force_https = true
       auto_stop_machines = "off"
       min_machines_running = 1
     ```
  4. 注入密钥并部署：
     ```bash
     fly secrets set VAULT_TOKENS="<随机 PAT>" VAULT_SYNC_PASSWORD="<同步密码>"
     fly deploy --ha=false
     ```
     （`--ha=false` 确保只创建 1 台机器，避免 SQLite 多写冲突。）

### 3.3 Google Cloud Run

使用 `vault/Dockerfile` 可直接部署至 Cloud Run（服务自动监听平台注入的 `$PORT`）：

```bash
gcloud run deploy hivedock-vault \
  --source ./vault \
  --region asia-east1 \
  --allow-unauthenticated \
  --max-instances=1 \
  --set-env-vars="VAULT_TOKENS=<随机 PAT>,VAULT_SYNC_PASSWORD=<同步密码>,VAULT_DB=/data/vault.sqlite3"
```

> [!CAUTION]
> Cloud Run 默认容器文件系统是**无状态临时存储**，实例缩容至 0 或重建后数据会丢失！若生产使用 Cloud Run，务必挂载持久卷或配合启动种子/外部存储，并设置 `--max-instances=1`（防止多实例并发写入）。如无特殊 GCP 需求，更推荐 **Railway / Fly.io / Linux VPS**。

---

## 4. 本地算力设备（香橙派 Orange Pi / 树莓派 Raspberry Pi）

`vault/` 是纯 Rust + SQLite 的轻量单二进制，常驻内存仅数十 MB，非常适合部署在常开的香橙派（Orange Pi 5 / 3B / Zero 3 等）或树莓派（Raspberry Pi 4 / 5 / Zero 2 W 等）上，实现“数据留在家、手机随时连”。

### 4.1 系统与硬件避坑

1. **优先使用 64 位系统（`aarch64`）**：如 Armbian 64-bit 或 Raspberry Pi OS (64-bit)，用 `uname -m` 确认输出为 `aarch64`。
2. **避免把 WAL SQLite 直接放在 TF / SD 卡上**：长期频繁同步写入会加速 TF 卡磨损甚至触发只读保护。**强烈建议**将 `VAULT_DB` 放到 **eMMC / NVMe SSD / USB 3.0 SSD** 上（例如 `/mnt/ssd/vault/vault.sqlite3`）。如果暂时只有 TF 卡，请务必配置下方自动热备。
3. **安全热备（严禁直接 `cp` 正在写入的 WAL 数据库）**：直接拷贝 `vault.sqlite3` 可能漏掉 `.sqlite3-wal` 中的最新事务导致损坏。请使用 SQLite 自带的在线备份命令，加入 `crontab -e` 每日备份：

```bash
# 安装 sqlite3 工具
sudo apt-get update && sudo apt-get install -y sqlite3

# 每日凌晨 3:30 在线热备，并只保留最近 14 份
30 3 * * * /usr/bin/sqlite3 /data/vault.sqlite3 ".backup '/backup/vault-$(date +\%F).sqlite3'" && find /backup -name 'vault-*.sqlite3' -mtime +14 -delete
```

### 4.2 构建与安装

#### 方案一（推荐）：开发机交叉编译静态 musl 二进制

项目内置了 [build-aarch64.ps1](./deploy/build-aarch64.ps1)（适合在 Windows 上构建静态链接二进制，上传即可运行，无需在开发板装编译器）：

```powershell
# 前置工具（只需装一次）：
# 1) rustup target add aarch64-unknown-linux-musl
# 2) 安装 aarch64-linux-musl-gcc 交叉链接器（或使用 cargo-zigbuild）

cd vault\deploy
.\build-aarch64.ps1

# 上传产物到香橙派 / 树莓派
scp ..\target\aarch64-unknown-linux-musl\release\agent-manager-vault pi@192.168.1.100:/tmp/
```

使用 `cargo-zigbuild`（跨平台更省心，无需手工配 gcc 工具链）：

```bash
cd vault
cargo zigbuild --release --target aarch64-unknown-linux-musl
scp target/aarch64-unknown-linux-musl/release/agent-manager-vault pi@192.168.1.100:/tmp/
```

#### 方案二：在板子上直接编译或使用 Docker

- **Docker（内存 ≥ 2GB 推荐）**：直接在板上 `vault/` 目录执行 `docker build -t agent-manager-vault -f Dockerfile .`，按第 2 节方式 A 运行（不启用 Caddy 时仅映射 `127.0.0.1:8787:8787` 配合穿透工具）。
- **板载 `cargo build`（≤ 1GB 内存设备避坑）**：内存较小的香橙派/树莓派并发编译 Rust 容易 OOM，请先添加 2GB swap 并限制单线程编译 `-j 1`：

```bash
sudo fallocate -l 2G /swapfile && sudo chmod 600 /swapfile
sudo mkswap /swapfile && sudo swapon /swapfile
cd /opt/hivedock-vault
cargo build --release -j 1
```

### 4.3 `systemd` 常驻与运维

SSH 登录香橙派 / 树莓派后执行（若数据库放在 SSD，请将 `/data` 改为实际 SSD 目录并同步修改 `vault.service` 的 `ReadWritePaths=`）：

```bash
sudo install -m 0755 /tmp/agent-manager-vault /usr/local/bin/agent-manager-vault
sudo useradd --system --home /nonexistent --shell /usr/sbin/nologin vault
sudo mkdir -p /data
sudo chown vault:vault /data && sudo chmod 0750 /data

sudo tee /etc/vault.env > /dev/null <<'EOF'
VAULT_DB=/data/vault.sqlite3
PORT=8787
VAULT_TOKENS=请替换为_openssl_rand_-hex_24_生成的随机串
VAULT_SYNC_PASSWORD=请替换为与桌面端一致的同步密码
EOF
sudo chown root:vault /etc/vault.env && sudo chmod 0640 /etc/vault.env

# 将仓库中的 vault/deploy/vault.service 复制到 /etc/systemd/system/vault.service
sudo sed -i 's|^# EnvironmentFile=-/etc/vault.env|EnvironmentFile=-/etc/vault.env|' /etc/systemd/system/vault.service
sudo systemctl daemon-reload
sudo systemctl enable --now vault

# 查看状态与日志
sudo systemctl status vault
sudo journalctl -u vault -f
```

### 4.4 边缘算力板进阶：共用反代、NPU 向量调优与持久化日志

#### 共用反向代理（保留原有 Embedding 服务 `/health`）

若板上已用 Caddy 将某个 HTTPS 域名反代到本地 Embedding 服务（如 `127.0.0.1:8100`），可用路径匹配器复用同一域名，不影响原有 `/health` 与 `/v1/embeddings`：

```caddyfile
:8000 {
    bind 127.0.0.1
    @vault path /mcp /mcp/* /.well-known/* /oauth/* /memory/* /objects /objects/* /tombstones /vault/health
    handle @vault {
        reverse_proxy 127.0.0.1:8787 {
            flush_interval -1
        }
    }
    handle {
        reverse_proxy 127.0.0.1:8100
    }
}
```

> [!TIP]
> 桌面端 HiveDock 会优先探测 `GET /vault/health`，若返回非 2xx（含旧服务端的 `401`/`403`/`404`/`405`）或响应签名不匹配，会自动回退至 `GET /health`。

#### 单卡 NPU / 低算力板语义向量调优

万级历史记忆首次全量向量化在单张边缘 NPU 上耗时较长，建议在 `/etc/vault.env` 中配置：

```env
VAULT_EMBEDDING_URL=http://127.0.0.1:8100/v1
VAULT_EMBEDDING_MODEL=bge-m3
VAULT_EMBEDDING_BATCH_SIZE=16
VAULT_EMBEDDING_QUERY_BUDGET=0
```

- 向量自动持久化到 `$VAULT_DB.vectors.sqlite3`（可用 `VAULT_VECTOR_DB` 覆盖），重启秒级加载、不重算。
- 后台预热按优先级（置顶 / 用户写入 / `constraint` / `preference` / `decision` / 最新）分批落盘，每批间休眠 `150ms`。
- `VAULT_EMBEDDING_QUERY_BUDGET=0` 可确保前台 `recall_memory` 仅发起 1 次查询向量请求，避免与后台预热抢占 NPU 队列导致超时。

#### 持久化结构化日志与轮转（避开 `tmpfs` `/var/log`）

许多香橙派/树莓派镜像会把 `/var/log` 挂载为 `tmpfs`（重启即清空）。如需重启后回溯日志，建议先用 `df -h /var/log` 确认，并改将日志落盘到持久化分区（如 `/var/lib/hivedock-logs/`）：

```bash
sudo mkdir -p /var/lib/hivedock-logs
sudo chown root:adm /var/lib/hivedock-logs
sudo chmod 0755 /var/lib/hivedock-logs
sudo touch /var/lib/hivedock-logs/vault.log /var/lib/hivedock-logs/openlist.log
sudo chown vault:adm /var/lib/hivedock-logs/vault.log
sudo chmod 0640 /var/lib/hivedock-logs/vault.log
```

在 `vault.service` 的 `[Service]` 段加入（`hivedock-openlist.service` 同理指向 `openlist.log`）：

```ini
StandardOutput=append:/var/lib/hivedock-logs/vault.log
StandardError=append:/var/lib/hivedock-logs/vault.log
```

配置 `/etc/logrotate.d/hivedock` 控制磁盘占用：

```text
/var/lib/hivedock-logs/*.log {
    su root adm
    daily
    rotate 14
    maxsize 20M
    missingok
    notifempty
    compress
    delaycompress
    copytruncate
}
```

校验与常用排查命令（日志采用结构化 UTC 格式，不含任何令牌、同步密码或记忆正文）：

```bash
sudo /usr/sbin/logrotate -d /etc/logrotate.d/hivedock
sudo tail -f /var/lib/hivedock-logs/vault.log
sudo grep '\[WARN\]' /var/lib/hivedock-logs/vault.log | tail -n 50
sudo grep '\[upstream\]' /var/lib/hivedock-logs/vault.log | tail -n 30
sudo grep '\[mcp\]' /var/lib/hivedock-logs/vault.log | tail -n 30
```

### 4.5 手机外网穿透三方案

在家中局域网内，手机直接访问 `http://<设备IP>:8787`；如需出门在外通过 4G/5G 访问，选择以下任一方案：

#### 方案 1（最安全、零域名）：Tailscale

适合个人手机、平板、笔记本之间组网，无需公网 IP，也无需买域名。

```bash
# 在香橙派 / 树莓派安装 Tailscale
curl -fsSL https://tailscale.com/install.sh | sh
sudo tailscale up

# 查看设备 Tailnet IP（例如 100.x.y.z）
tailscale ip -4
```

- 手机安装 Tailscale App 并登录同一账号后，可直接访问 `http://<tailnet-ip>:8787`。
- **推荐开启 MagicDNS + HTTPS**（兼容要求 HTTPS 的手机客户端与 iOS 快捷指令）：
  ```bash
  sudo tailscale serve --bg 8787
  ```
  执行后会打印类似 `https://<host>.<tailnet>.ts.net` 的专属 HTTPS 地址，客户端直接填写该地址即可。

#### 方案 2（最推荐公网 HTTPS、无需开端口）：Cloudflare Tunnel

适合希望**手机不装 VPN / Tailscale App**、随时随地直接通过自己域名访问的用户（需在 Cloudflare 托管一个域名）。

```bash
# 1. 下载 ARM64 版 cloudflared
curl -L https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-arm64 -o /tmp/cloudflared
sudo install -m 0755 /tmp/cloudflared /usr/local/bin/cloudflared

# 2. 登录授权（按终端提示在浏览器打开 URL 选择域名）
cloudflared tunnel login

# 3. 创建 Named Tunnel（名称示例：hivedock-vault）
cloudflared tunnel create hivedock-vault

# 4. 将子域名路由到该 Tunnel
cloudflared tunnel route dns hivedock-vault memory.yourdomain.com
```

创建 `~/.cloudflared/config.yml`（将 `<TUNNEL_ID>` 替换为上一步输出）：

```yaml
tunnel: <TUNNEL_ID>
credentials-file: /root/.cloudflared/<TUNNEL_ID>.json

ingress:
  - hostname: memory.yourdomain.com
    service: http://127.0.0.1:8787
  - service: http_status:404
```

安装为系统服务开机自启：

```bash
sudo cloudflared --config /root/.cloudflared/config.yml service install
sudo systemctl enable --now cloudflared
```

完成后即可通过 `https://memory.yourdomain.com` 安全访问本地香橙派 / 树莓派上的 Vault 与 Remote MCP。

#### 方案 3：公网 IPv6 / IPv4 + DDNS + Caddy

适合宽带提供公网 IPv6（或公网 IPv4 + 路由器端口转发 `80/443`）且希望直连的用户。

1. 使用 `ddns-go` 等工具将 `memory.yourdomain.com` 的 AAAA/A 记录自动同步为家庭公网地址。
2. 路由器放行到香橙派/树莓派 `443`（与申请证书所需的 `80`）端口，**不要放行 `8787`**。
3. 在板上运行 Caddy 反代至 `127.0.0.1:8787`（配置与第 2 节方式 A 的 `Caddyfile` 相同）。
4. **安全前提**：公网直连必须强制开启 HTTPS，并确保 `VAULT_TOKENS` 使用高熵随机串（如 `openssl rand -hex 24`）。

---

## 5. 联调验证、客户端接入与排错

### 5.1 三条 `curl` 端到端验证命令

将下方 `VAULT_URL` 替换为你的实际域名（如 `https://memory.example.com`），`PAT` 替换为 `VAULT_TOKENS` 中的任一令牌：

```bash
export VAULT_URL="https://memory.example.com"
export PAT="你的_PAT"

# 1. 健康检查（免认证，确认 cloud_mcp_enabled 为 true）
curl -sS "$VAULT_URL/health" | cat
echo

# 2. Remote MCP initialize 握手（确认返回 Mcp-Session-Id 与 instructions）
curl -i -sS -X POST "$VAULT_URL/mcp" \
  -H "Authorization: Bearer $PAT" \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"curl-check","version":"1.0"}}}'

# 3. REST 注入接口（获取 Markdown 格式长期画像与工作记忆）
curl -sS -H "Authorization: Bearer $PAT" \
  "$VAULT_URL/memory/context?format=markdown"
```

> [!TIP]
> 如果服务端采用零知识模式（未配置 `VAULT_SYNC_PASSWORD`），在第 2、3 条命令中额外加上 `-H "X-Vault-Key: <同步密码>"`。

### 5.2 桌面端 HiveDock 配置与首次同步

1. 打开桌面端 HiveDock → **设置 → 云端同步**。
2. 目标选择 **自建服务端**，填写：
   - **服务端地址**：`https://memory.example.com`（末尾无需带 `/mcp`）
   - **访问凭据（PAT）**：`VAULT_TOKENS` 中的令牌
   - **同步密码**：与服务端 `VAULT_SYNC_PASSWORD` 完全一致
3. 点击 **测试连接**，确认版本探测与 PAT 验证通过后点击 **保存**。
4. 前往 **记忆中心** → 点击云端同步卡片的 **立即同步**，将本地 L3/L2/L1 与领域目录首次加密上传到云端；之后可开启定时自动同步。

### 5.3 移动端客户端与 iOS 快捷指令接入

#### 强制 OAuth 2.1 的官方手机客户端（静态客户端模式）

对于要求填写 `OAuth Client ID` 与 `OAuth Client Secret` 的移动端连接器，在服务端配置：

```env
VAULT_OAUTH_ENABLED=true
VAULT_PUBLIC_URL=https://memory.example.com
VAULT_OAUTH_CLIENT_ID=your-client-id
VAULT_OAUTH_CLIENT_SECRET=your-long-random-secret
```

- **MCP 服务器网址**：`https://<你的域名>/mcp`
- **客户端 ID / 密钥**：与 `VAULT_OAUTH_CLIENT_ID` / `VAULT_OAUTH_CLIENT_SECRET` 一致
- 浏览器授权同意页输入 `VAULT_OAUTH_PASSCODE`（未设置时直接输入任意有效 `VAULT_TOKENS` PAT）完成授权；OAuth access token 仅允许访问 `/mcp` 与 `/memory/*`，**不可**访问 `/objects`、`/tombstones` 或 `/vault/upstream/sync`。

#### 支持 Streamable HTTP MCP 的 AI 客户端（Cherry Studio / RikkaHub / OpenWebUI 等）

- **传输方式**：Streamable HTTP
- **MCP URL**：`https://<你的域名>/mcp`
- **请求头**：
  - `Authorization`: `Bearer <PAT>`
  - （仅零知识模式需加）`X-Vault-Key`: `<同步密码>`
- **可用工具**：`get_session_context`、`get_user_profile`、`list_memory_domains`、`recall_memory`（支持 `domains`、`memory_types`、`date_from`/`date_to`；省略或留空 `query` 可按时间倒序浏览 `recent_browse` / `date_only_browse`）、`save_memory`、`forget_memory`
- **推荐全局 System Prompt**：
  > 新对话开始时先调用 `get_session_context` 获取用户背景与近期工作记忆；涉及过往偏好、决定或某个日期发生的事情时调用 `recall_memory`（可传 `date_from`/`date_to`、`domains` 或 `memory_types`）；用户要求记住新信息时调用 `save_memory`，明确要求忘记特定条目时先查出精确 ID 再调用 `forget_memory`。

#### 不支持 MCP 的 App / iOS 快捷指令

1. 新建快捷指令，添加 **获取 URL 内容**：
   - **URL**：`https://<你的域名>/memory/context?format=markdown`
   - **方法**：`GET`
   - **请求头**：`Authorization` = `Bearer <PAT>`
2. 将返回的文本复制到剪贴板或直接拼接为发送给 AI App 的系统上下文。
3. 需要检索某段历史记忆时，也可 `POST https://<你的域名>/memory/recall`，请求体 JSON 如：
   ```json
   { "query": "", "date_from": "2026-12-01", "date_to": "2026-12-07", "limit": 6 }
   ```

### 5.4 常见故障排查表

| 现象 / 错误 | 常见原因 | 解决方案 |
|---|---|---|
| **HTTP `401`**（`missing bearer token` / `invalid token`） | 请求头缺少 `Authorization: Bearer ` 前缀，或 PAT 与 `VAULT_TOKENS` 不一致（注意改了 env 但 SQLite `tokens` 表已有旧记录） | 检查 Bearer 格式（含空格）与两端 PAT；如需重新注入，重启前确认 `VAULT_TOKENS` 包含该令牌 |
| **HTTP `403` 解密失败**（或 MCP `initialize` 返回 `-32002`） | `VAULT_SYNC_PASSWORD` 或 `X-Vault-Key` 与桌面端加密数据时使用的同步密码不一致 | 核对桌面端与服务端同步密码（注意首尾空格）；修改服务端 env 后重启 `vault` |
| **HTTP `503` 未配置密钥**（或 MCP 返回 `-32001`） | 服务端未设 `VAULT_SYNC_PASSWORD`，且客户端未带 `X-Vault-Key` | 在服务端配置 `VAULT_SYNC_PASSWORD` 并重启，或在客户端请求头补传 `X-Vault-Key` |
| **HTTP `413 Request Entity Too Large`** | 外层 Nginx 未关闭请求体大小限制（默认 `1m`），全量 `l1-auto-agg:*` 同步包被拦截 | 在 Nginx `server` 或 `location` 块中添加 `client_max_body_size 0;`，然后 `nginx -t && systemctl reload nginx` |
| **`database is locked`** | 多实例/多个进程同时挂载写入同一 `vault.sqlite3`，或把 WAL SQLite 放在网络盘 / Google Drive FUSE 上 | 确保仅 1 个进程/实例访问数据库；把 `VAULT_DB` 迁回本地磁盘/SSD（Colab 用 `/tmp/vault.sqlite3`） |
| **TF / SD 卡变为只读或 SQLite 报错 `disk I/O error`** | 香橙派/树莓派长期在 TF 卡上写 WAL 导致坏块或掉电损坏 | 改用 eMMC / NVMe / USB SSD 存放 `VAULT_DB`，从 `sqlite3 .backup` 热备文件恢复数据库 |
| **`/health` 中 `cloud_mcp_enabled` 为 `false`** | 环境变量 `VAULT_SYNC_PASSWORD` 未生效或为空 | 检查 `.env` / `/etc/vault.env` 是否被 `docker-compose.yml` 或 `vault.service` 正确加载（如 `EnvironmentFile=-/etc/vault.env` 注释是否去掉） |

---

## 6. 双模式切换：方案一（直连）vs 方案二（百度网盘 / WebDAV 桥接）

`agent-manager-vault` 同时兼容两种架构，可随时按需切换：

- **方案一（`direct` / 桌面端「自建服务端」）**：桌面端直接与 `agent-manager-vault`（`/objects` CAS）双向同步；手机端走同一服务的 `/mcp`。延迟最低、支持细粒度对象冲突裁决。
- **方案二（`baidu` / `webdav` + 上游信封桥接）**：桌面端继续将加密信封 `vault.amv`（`AMVAULT1`）同步到百度网盘 / WebDAV / S3；云端/边缘设备上的 `vault` 通过 `VAULT_UPSTREAM_KIND=webdav` 定时双向合并该信封（ETag 跳过未变更拉取、`If-Match` 防覆盖、写入后 1 秒防抖回写），并可在桌面端「设置 → 云端记忆库」可选关联该云端 MCP 地址（推送后自动调用 `POST /vault/upstream/sync` 触发拉取，并在记忆中心显示 `/mcp` 状态）。
  - **探活频率说明**：桌面端方案一每 60 秒（窗口可见时）轻量探活一次；方案二默认不做 60 秒定时轮询（避免触发网盘限流），仅在启动首屏、保存设置及手动测试/同步时探测外部云端 MCP。

### 健康检查与手动同步接口

- `GET /vault/health`（与 `GET /health` 等价，免认证）：方便共用反向代理（保留 `/health` 给 Embedding 服务）探测 `agent-manager-vault`，返回中含 `upstream` 与 `semantic` 状态对象（绝不回传上游 URL 或凭据）。
- `POST /vault/upstream/sync`（仅限 **PAT**，拒绝 OAuth token）：立即触发一次上游信封拉取+合并+回写。

### 一键切换脚本（`/usr/local/sbin/hivedock-switch-mode.sh`）

```bash
# 查看用法
sudo /usr/local/sbin/hivedock-switch-mode.sh --help

# 切回方案一（直连模式，关闭上游信封桥接）
sudo /usr/local/sbin/hivedock-switch-mode.sh direct

# 切换到方案二：WebDAV（如坚果云，默认 600s）
sudo /usr/local/sbin/hivedock-switch-mode.sh webdav \
  --url https://dav.example.com/dav/HiveDock \
  --user you@example.com \
  --password <应用密码> \
  --interval 600

# 切换到方案二：百度网盘（自动校验 OpenList v4.2.9 arm64，仅监听 127.0.0.1:5244，默认 600s）
sudo /usr/local/sbin/hivedock-switch-mode.sh baidu \
  --refresh-token <百度_Refresh_Token> \
  --sync-password <与桌面端一致的同步密码> \
  --interval 600
```

> [!IMPORTANT]
> **百度网盘多设备部署注意事项**：
> 1. **独立授权**：OpenList 续期时会原地轮换 `refresh_token`。桌面端与云端/边缘节点务必使用同一百度账号**各自独立申请**的 `refresh_token`，不要共用同一条。
> 2. **OpenList `v4.2.9` 初始化与权限加固**：首次初始化需用无子参数的 `openlist admin` 配合 `OPENLIST_ADMIN_PASSWORD` 创建管理员记录（而非 `admin set`）；启动前应离线执行 `UPDATE x_users SET disabled=0, permission=permission | 768 WHERE role=2`（赋予 WebDAV 读+写权限）及禁用 guest 账户，并在 `config.json` 中设置 `"force": true` 且仅绑定 `127.0.0.1:5244`。
> 3. **已知偶发现象**：OpenList `v4.2.9` 百度驱动在并发/冷启动拉取时偶发一次 `singleflight` panic（HTTP 500），会被 Gin 恢复，下一轮 600s 周期同步自动重试。
> 4. `baidu` 与 `webdav` 模式要求 `VAULT_SYNC_PASSWORD` 与桌面端「同步密码」完全一致；仅想让云端作为只读 MCP 查询节点时，在命令后加 `--readonly`（或设 `VAULT_UPSTREAM_PUSH=false`）。

---

## 7. 附录：Google Colab 测试说明

Google Colab 存在 24 小时运行上限与无常驻保障，且不能直接把 WAL 模式 SQLite 放到 Google Drive 挂载目录，**仅推荐用于临时测试验证**：

1. 将桌面端导出的加密信封 `vault.amv` 放到临时路径 `/tmp/vault.amv`（或从 Drive 复制到 `/tmp/`）。
2. 启动服务时设置：
   - `VAULT_DB=/tmp/vault.sqlite3`
   - `VAULT_ENVELOPE_PATH=/tmp/vault.amv`
   - `VAULT_SYNC_PASSWORD=<同步密码>`
   - `VAULT_TOKENS=<随机 PAT>`
3. 使用 `cloudflared tunnel --url http://127.0.0.1:8787` 临时暴露 HTTPS 地址用于联调测试。
