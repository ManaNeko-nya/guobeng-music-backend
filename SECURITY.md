# 安全策略

## 支持的版本

| 版本 | 是否接收安全修复 |
|---|---|
| 2.15.x | 是 |
| < 2.15.0 | 否，请先升级到最新版本（升级前可用 `--export-backup` 备份） |

## 报告漏洞

**请不要在公开 issue 中披露安全漏洞细节。**

请通过 GitHub 仓库的 **Security → Advisories → Report a vulnerability** 私下提交报告，并尽量包含：

- 受影响的版本、部署方式（原生二进制 / Docker / 是否置于反向代理后）；
- 漏洞类型与影响范围（例如未授权读取私有专辑、令牌伪造、路径穿越、上传绕过、签名链接绕过）；
- 可复现的最小步骤或请求示例（请使用测试数据，不要附带真实用户数据或密钥）；
- 如有可能，附上修复建议。

我们会在确认后尽快回复，并在修复版本发布后于 CHANGELOG 中说明（在漏洞已修复前不会公开细节）。

## 安全模型与边界

- **认证**：access token 为 HS256 JWT（30 分钟），refresh token 为不透明随机串（7 天，服务端只存 SHA-256
  摘要并在每次刷新时轮换）。只要请求携带了 `Authorization` 头但令牌无效/过期/用户停用，一律返回 401，
  不会静默降级为游客。
- **权限**：`user` / `admin` / `root` 三级；内容管理仅 `admin` / `root`，账户管理仅 `root`；
  私有专辑对无权限者表现为 404，不泄漏存在性。
- **密码**：Argon2id（标准 PHC 字符串），旧 PBKDF2 哈希登录后自动升级；密码最小长度默认 12（可配置 8–128）。
- **限流**：登录 / 注册 / 改密限流状态存 SQLite（重启不清零）；密码哈希并发上限 2；
  上传全局并发上限 2、按 IP 每分钟默认 10 次仅针对普通用户（`admin` / `root` 豁免以便批量上传）；
  所有角色上传前都检查磁盘水位与媒体目录配额。
- **媒体**：上传按扩展名白名单 + 文件头校验，随机 UUID 文件名，大小受限；`/media/*` 路径穿越一律拒绝；
  `allow_guest=false` 时仅接受带 `exp` / `sig` 的短期 HMAC 签名链接。
- **隐私边界**：`data/server.log` 与 `data/metrics.json` 只存在于本地文件，
  **服务不提供 `/metrics`、日志查询或任何 HTTP 接口暴露它们**。这是有意的设计，不是遗漏；
  如发现可通过 HTTP 读取日志/指标/密钥文件的途径，请按漏洞报告。
- **密钥与凭据**：`data/secret.key`、`data/secret.previous.key`、`data/root_password*.txt` 不会随备份导出，
  请通过文件系统权限保护 `data/` 目录，并定期轮换 `SECRET_KEY`（见 `docs/api/14-实现与配置.md`）。

## 部署加固建议

1. 公网部署前设置 `allow_guest=false`，不要将 `MUSIC_SERVER_CORS_ORIGINS` 配成 `*`；
2. 默认只监听本机，通过反向代理暴露，并配置 HTTPS；
3. 首次登录后立即修改 root 密码、删除 `data/root_password*.txt`，日常使用单独的 `admin` 账户；
4. 限制 `data/` 目录权限，仅运行服务的系统账号可读写；
5. 升级前执行 `--export-backup <DIR>`，确认备份校验和后再升级；
6. 定期关注 GitHub Security 公告、`cargo audit` / `cargo deny` 与 Dependabot 更新。

## 供应链

仓库包含 `deny.toml`、Dependabot 配置与 `.github/workflows/security.yml`，定期执行 `cargo audit`、
`cargo deny check` 并生成 CycloneDX SBOM。依赖许可证清单见 `THIRD_PARTY_NOTICES.md`。
