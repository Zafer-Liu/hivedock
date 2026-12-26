# Cloud Memory Vault 服务端（含 Remote MCP）

> 完整部署步骤（Linux VPS / Railway / Fly.io / Cloud Run / 香橙派 / 树莓派 / 外网穿透与排错）见 **[DEPLOY_GUIDE.md](./DEPLOY_GUIDE.md)**。

HiveDock 云端记忆库的独立服务（设计见 `../docs/16-cloud-memory-vault-design.md` 与 `../docs/38-cloud-remote-mcp-and-date-retrieval-design.md`）。Axum + SQLite 单文件部署：

- 默认（未设置 `VAULT_SYNC_PASSWORD`）保持零知识 E2EE 盲存密文模式；
- 可选配置 `VAULT_SYNC_PASSWORD`（或在单次请求中携带 `X-Vault-Key`）后，开启 **Remote MCP（Streamable HTTP `/mcp`）** 与 **REST 记忆注入/检索（`/memory/*`）**，供手机或其他远程设备在桌面端关机时直接读写记忆。

## API

### 同步接口（Bearer PAT）

| 方法 | 路径 | 说明 |
|---|---|---|
| `GET` | `/health`、`/vault/health` | 存活探测、`cloud_mcp_enabled` / `semantic_search_enabled` / `oauth_enabled`、`semantic` 向量预热状态与 `upstream` 桥接状态（无需认证） |
| `POST` | `/vault/upstream/sync` | 手动触发一次上游信封双向同步（仅限 PAT，拒绝 OAuth token） |
| `GET` | `/objects?since_rev=N` | 增量拉取 `revision > N` 的对象 + 墓碑 |
| `GET` | `/objects/{key}` | 单对象读取 |
| `PUT` | `/objects/{key}` | CAS 写入，请求头 `If-Match: <base_revision>`，冲突返回 409 |
| `DELETE` | `/objects/{key}` | 删除并写墓碑 |
| `POST` | `/tombstones` | 批量幂等写入墓碑（`{ "keys": [...], "device_id": "..." }`） |

### Remote MCP 与 REST 注入/检索接口（Bearer PAT）

| 方法 | 路径 | 说明 |
|---|---|---|
| `POST` | `/mcp` | Streamable HTTP JSON-RPC 2.0 MCP 端点（`initialize`、`ping`、`tools/list`、`tools/call`） |
| `GET` | `/mcp` | 返回 `405 Method Not Allowed` |
| `DELETE` | `/mcp` | 返回 `204 No Content` |
| `GET` | `/memory/context?scope=full&format=markdown` | 获取拼接好的 L3/L2 注入文本（支持 `scope=full\|session_start\|prompt`、`format=markdown\|json`） |
| `GET` | `/memory/profile` | 返回已发布 L3 Profile |
| `GET` | `/memory/domains` | 列出领域目录与实时 L1 数量 |
| `POST` | `/memory/recall` | 关键词 + 语义 RRF + `domains` × `memory_types` + 日期过滤（`date_from`/`date_to`）；空 `query` 按时间倒序浏览（`recent_browse` / `date_only_browse`） |
| `POST` | `/memory/save` | 写入记忆（`constraint`/`preference` 默认 `l3` + `pinned=true`；支持 `replaces_id` 更新），写入后触发上游防抖回写 |
| `POST` | `/memory/user` | 兼容别名：加密写入一条 `l1-user:local-user-{scope}:<24hex>` |
| `POST` | `/memory/forget` | 删除指定 `memory_id` 并写墓碑，触发上游防抖回写 |

MCP 工具列表：`get_session_context`、`get_user_profile`、`list_memory_domains`、`recall_memory`、`save_memory`（兼容 `save_user_memory`）、`forget_memory`。

认证：`Authorization: Bearer <PAT>`；可选 `X-Device-Id` 头用于设备活跃统计；未设置 `VAULT_SYNC_PASSWORD` 时，访问 `/mcp` 或 `/memory/*` 需附加 `X-Vault-Key: <同步密码>`。

## 环境变量

- `VAULT_DB`：SQLite 路径（默认 `vault.sqlite3`；容器/香橙派请放持久卷，如 `/data/vault.sqlite3`）
- `PORT`：监听端口（默认 `8787`，绑定 `0.0.0.0`）
- `VAULT_TOKENS`：逗号分隔的预置 PAT（tokens 表为空时若未设置，会生成一次随机 PAT 打印到 stdout）
- `VAULT_SYNC_PASSWORD`：可选。设置后在内存中派生 AES-256 密钥开启服务端 Remote MCP（口令永不落盘、永不打印）
- `VAULT_ENVELOPE_PATH`：可选。配合 `VAULT_SYNC_PASSWORD`，启动时从 `AMVAULT1` 信封文件（`vault.amv`）导入缺失对象与墓碑（适合 Colab 或冷启动种子导入）
- `VAULT_EMBEDDING_URL` / `VAULT_EMBEDDING_MODEL` / `VAULT_EMBEDDING_API_KEY`：可选。配置 OpenAI 兼容 Embedding 接口后，云端 `recall_memory` 与 `POST /memory/recall` 自动启用「关键词 + 语义向量 RRF 融合」（向量接口失败自动降级回关键词检索）。
- `VAULT_EMBEDDING_BATCH_SIZE` / `VAULT_EMBEDDING_QUERY_BUDGET` / `VAULT_VECTOR_DB`：可选。批大小（默认 `64`，边缘 NPU 建议 `16`）、单次查询即时嵌入未缓存条数预算（默认 `64`，后台预热期间单卡 NPU 建议 `0`）、SQLite 持久化向量缓存路径（默认 `$VAULT_DB.vectors.sqlite3`）。
- `VAULT_UPSTREAM_KIND` / `VAULT_UPSTREAM_URL` / `VAULT_UPSTREAM_USER` / `VAULT_UPSTREAM_PASSWORD` / `VAULT_UPSTREAM_INTERVAL_SECS` / `VAULT_UPSTREAM_PUSH`：可选（方案二）。设为 `webdav` 或 `file` 后，与上游 `vault.amv` 加密信封双向同步（默认间隔 `60`s，推荐 `600`s；写入 1s 防抖回写）。
- `VAULT_MCP_WRITE_POLICY`：可选。设为 `disabled` / `off` / `false` / `0` 关闭云端 MCP 写入与遗忘。
- `VAULT_OAUTH_ENABLED`：可选（设为 `true` 开启）。启用单用户 OAuth 2.1（RFC 9728 / RFC 8414 元数据发现、RFC 7591 动态客户端注册、Authorization Code + PKCE `S256`、Refresh Token 轮换与吊销）。OAuth Token 仅限访问 `/mcp` 与 `/memory/*`，无法访问 `/objects*`、`/tombstones` 或 `/vault/upstream/sync`。
- `VAULT_OAUTH_CLIENT_ID` / `VAULT_OAUTH_CLIENT_SECRET`：可选。静态机密 OAuth 客户端凭据（支持 `client_secret_basic` / `client_secret_post`，适配要求预填 Client ID/Secret 的移动端连接器）。
- `VAULT_PUBLIC_URL`：可选。显式指定对外 HTTPS 地址（如 `https://memory.example.com`），用于 OAuth 2.1 元数据与 `WWW-Authenticate` 响应头；留空时自动从 `X-Forwarded-Proto` 与 `Host` 推断。
- `VAULT_OAUTH_PASSCODE`：可选。单用户 OAuth 授权页确认口令；未设置时可直接使用任意有效 `VAULT_TOKENS` PAT 完成授权确认。

## 移动端接入

### 支持 Streamable HTTP MCP 的客户端（Cherry Studio / RikkaHub / OpenWebUI 等）

- MCP URL：`https://<your-domain>/mcp`
- 请求头：`Authorization: Bearer <PAT>`（如服务端未配置 `VAULT_SYNC_PASSWORD`，再加 `X-Vault-Key: <同步密码>`）
- 推荐全局 System Prompt：
  > 新对话开始时先调用 `get_session_context` 获取用户背景与近期工作记忆；涉及过往偏好、决定或某个日期发生的事情时调用 `recall_memory`（可传 `date_from`/`date_to`）；用户要求记住新信息时调用 `save_user_memory`。

### 不支持 MCP 的 App / iOS 快捷指令

请求 `GET https://<your-domain>/memory/context?format=markdown`，带上 `Authorization: Bearer <PAT>`，即可直接得到 Markdown 格式的长期画像与工作记忆。

## 部署

### Docker / Railway

```bash
docker build -t agent-manager-vault -f deploy/Dockerfile .
docker run -v vault-data:/data -p 8787:8787 \
  -e VAULT_TOKENS=your-pat \
  -e VAULT_SYNC_PASSWORD=your-sync-password \
  agent-manager-vault
```

Railway：连接 Volume 到 `/data`，配置 `VAULT_TOKENS` 与 `VAULT_SYNC_PASSWORD`，healthcheck path 填 `/health`。

### Google Cloud Run

使用 `Dockerfile` 直接部署，监听平台注入的 `$PORT`，并配置 `VAULT_TOKENS` / `VAULT_SYNC_PASSWORD`。

### 香橙派 / VPS（systemd）

```powershell
cd deploy; .\build-aarch64.ps1
```

上传二进制到 `/usr/local/bin/agent-manager-vault`，复制 `deploy/vault.service` 到 `/etc/systemd/system/`，按需填入 `VAULT_SYNC_PASSWORD`（或通过 `EnvironmentFile` 管理），`systemctl enable --now vault`。

### Google Colab + Cloudflare Tunnel（仅测试验证）

可把只读 `vault.amv` 放到云盘或下载到 `/tmp/vault.amv`，设置 `VAULT_DB=/tmp/vault.sqlite3`（勿把 WAL SQLite 直接放进 Google Drive 挂载目录）、`VAULT_ENVELOPE_PATH=/tmp/vault.amv`、`VAULT_SYNC_PASSWORD`、`VAULT_TOKENS`，再启动 `cloudflared` 映射 `8787` 端口。注意 Colab 有 24 小时生命周期上限，长期 7×24 使用请选 Railway / Cloud Run / VPS。

## 测试

```bash
cargo test
```
