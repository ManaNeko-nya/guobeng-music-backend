# Changelog

## [Unreleased]

### Security

- 歌曲时长改为服务端解析：音频上传（`/albums/{id}/tracks/upload`、`/tracks/{id}/audio`、
  `/files/upload?kind=audio`）保存后由服务端读取容器 / 帧头计算真实时长并写入 `Track.duration_sec`，
  无法解析的音频文件直接拒绝并删除刚落盘的文件；新增 `src/audio.rs` 纯 Rust 解析
  `wav` / `flac` / `ogg` / `opus` / `mp3` / `m4a` / `aac`。
  移除客户端可设置 `duration_sec` 的全部入口：`POST /albums/{id}/tracks`、`PATCH /tracks/{id}`、
  两个 multipart 上传接口与播放历史对 `Track.duration_sec` 的补写；`PATCH` 把 `audio_url` 指向站内
  音频时同样现场解析，外部 `http(s)` 外链时长保持为空。
- 收紧媒体地址校验并集中到 `media.rs` 单份实现：站内地址必须是合法 `/media/...` 路径（拒绝非 `/media/`、`//host`、
  `..`/空段/冒号、反斜杠、查询串/片段、空白与控制字符）；外链必须能被 URL 解析为带主机的 `http`/`https`。
  `audio_url`、`cover_url`、`avatar_url` 共用同一规则，外链判定同时供音频链接与哈希补算复用。

### Fixed

- `PATCH /api/v1/tracks/{id}` 新增 `audio_url`：与创建接口一致地支持 `/...` 站内地址、外部 `http(s)://`
  地址及显式 `null` / 空串清空。地址变化时清空 `file_size`、`file_sha256` 并重算 `duration_sec`
  （站内音频由服务端解析，外链为空），提交成功后清理不再被引用的旧本地音频；传相同地址不改动元数据。

本项目遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 的结构，
版本号使用 [语义化版本](https://semver.org/lang/zh-CN/)。

## [0.2.15] - 2026-12-25

### Changed

- 版本号改为测试期编号 `0.2.15`；README 标明项目处于测试阶段、API 随时可能变动、不做任何向后兼容适配。
- API 版本策略调整为正式 1.x 前的单版本开发：所有接口增删改直接落在 `/api/v1`，不保留旧接口副本、
  不做弃用缓冲；`X-API-Version` 协商机制保留，`/api/v2` 并行与弃用过渡推迟到首个 1.x 正式版之后。
  同步更新 README、CONTRIBUTING、PR/Issue 模板与文档引用；`docs/api/15-版本与弃用策略.md` 重写并改名为
  `docs/api/15-版本策略.md`。
- 精简源码注释：去掉实现日记、历史原因与重复说明，只保留接口约束和不易看出的语义。
- 删除 `docs/rust-and-repo-notes.md` 历史笔记，并清理 README / API 文档中关于已移除文档页面的说明。

### Removed

- 移除全部 MD5 客户端兼容：`?md5=` 查询参数、歌曲对象 `file_md5`、上传响应 `md5`、上传 / 查重 / 幂等 / 补算中的
  MD5 计算与 `md-5` 依赖，以及 `tracks.file_md5`、`upload_idempotency.md5` 列（迁移 `0007_drop_md5.sql`）；
  `--backfill-hashes` 改为只补算 SHA-256。
- 移除 `Deprecation` / `Sunset` / `Link` 响应头与 6 个月弃用承诺，不保留弃用期缓冲。
- 删除检查已移除文档路径返回 404 的残留测试、对应文档 404 说明与测试用例计数中的相关项。

### Security

- 依赖安全升级（修复 `cargo audit` 报告的漏洞）：
  - `sqlx` 0.8.6 → 0.9.1，`libsqlite3-sys` 0.30.1 → 0.40.0（修复 RUSTSEC-2026-0459）；
  - `jsonwebtoken` 9.3.1 → 12.0.0，启用 `rust_crypto` 特性；`rsa` 0.9.10 → 0.10.0（修复 RUSTSEC-2023-0071）；
  - `serde_json` 1.0.154 → 1.0.157（修复 RUSTSEC-2026-0649 / 0650 / 0659）；
  - `url` 2.5.8 → 2.5.9（修复 RUSTSEC-2026-0592）；
  - 移除 yanked 版本：`serde` / `serde_core` / `serde_derive` 升至 1.0.230、`pin-project-lite` 升至 0.2.19。
- 适配 sqlx 0.9 的动态 SQL 安全接口：内部拼接的 SQL 统一以 `AssertSqlSafe` 包裹，所有值仍通过绑定参数传递。
- `deny.toml` 显式忽略 `chrono` 的 unmaintained 公告 RUSTSEC-2026-0543（无修复版本，仅用于受控时间处理，
  后续评估迁移），使 `cargo deny check` 与 `cargo audit` 均可通过。

### Fixed

- 迁移 `0002_drop_owner_id` 改为在关闭外键下重建 `artists` / `albums` 表以移除 `owner_id`：
  旧库的 `owner_id` 参与表级外键并带有多套历史索引，`ALTER TABLE ... DROP COLUMN` 会报
  `unknown column "owner_id" in foreign key definition`；重建后保留全部数据与其余外键关系，
  并清除旧库遗留的重复索引。新增遗留库迁移回归测试。

### Changed

- 上传频率限制（每 IP 每分钟）与全局并发闸门（2 个）改为**仅针对普通用户**，`admin` / `root` 豁免
  （便于批量上传歌曲、封面与音源）；专辑音频上传与换源本身仅管理员可调用，不再设频率与并发限制；
  磁盘水位、媒体目录配额与文件大小/格式校验仍对所有角色生效。
- `rust-version` 由 1.85 提升到 1.94（`sqlx 0.9.1` 的 MSRV），同步更新 `CONTRIBUTING.md`。
- 其他依赖更新：`clap` 4.6.10、`tracing` 0.1.45、`socket2` 0.6.5。
- GitHub Actions 更新：`actions/checkout` v7、`softprops/action-gh-release` v3；Docker 相关 Actions 保持当前版本。
- Dependabot 配置：`open-pull-requests-limit: 0` 暂时暂停版本更新 PR（恢复时将两处改为 5），
  忽略 `docker/build-push-action`、`docker/login-action`、`docker/setup-buildx-action`，并移除不存在的 labels 配置。

## [2.15.0] - 2026-12-24

### Added

- API 版本化与弃用策略：所有响应带 `X-API-Version: v1`；请求可带 `X-API-Version`，不支持返回 `406`
  （`error=unsupported_api_version`）；使用已弃用的 `md5` 查询参数时返回 `Deprecation` / `Sunset` / `Link` 头；
  破坏性变更只进入 `/api/v2`，提前至少 6 个月在 CHANGELOG 声明；新增 `docs/api/15-版本策略.md`。
- 错误响应新增稳定机器可读错误码 `error` 与 `request_id`（与响应头 `X-Request-ID` 一致，也会写入日志）；
  细分错误码覆盖 `db_busy`、`db_pool_timeout`、`upload_busy`、`upload_rate_limited`、
  `storage_quota_exceeded`、`insufficient_storage`、`media_link_*` 等；新增 `docs/api/16-错误码字典.md`。
- 音频去重升级为 SHA-256（迁移 `0005_track_sha256.sql` 新增 `tracks.file_sha256` 与索引、
  `upload_idempotency.sha256`）：上传同时计算 SHA-256 与 MD5，查重与 `GET /tracks?sha256=` 优先使用 SHA-256，
  同时兼容旧 `file_md5`；上传响应新增 `sha256`，歌曲对象新增 `file_sha256`；新增
  `--backfill-hashes` 维护命令为历史本地音频补算两个哈希。
- 上传防护：同一 IP 每分钟上传次数限制（默认 10，0 关闭，事件持久化到 `upload_rate_events`，超过返回 429）、
  媒体目录总容量配额 `media_quota_mb` 与磁盘最小可用空间水位 `disk_min_free_mb`（不足或超出返回 507）。
- 模糊搜索候选上限 `search_max_candidates` 可配置（默认 5000，范围 100–100000）。
- 列表接口新增 keyset 游标分页：`Page<T>` 响应带 `next_cursor`，请求可传 `cursor`（`/tracks`、`/albums`、
  `/artists` 非 fuzzy 搜索、`/favorites`、`/history`、`/users`、`/tracks/{id}/comments?sort=time`），
  原 `page` / `page_size` 完全兼容；`fuzzy` 与随机排序不支持 `cursor` 并返回 422。
- 备份维护命令：`--export-backup <DIR>` 用 `VACUUM INTO` 导出数据库一致性快照、媒体副本与带 SHA-256 校验和的
  `manifest.json`；`--import-backup <DIR>` 校验路径安全与全部校验和后还原到空目录并执行迁移。
- 可观测性（仅本地文件，不提供任何 HTTP 接口）：`LOG_FORMAT=json` 输出 JSON Lines 日志到 `data/server.log`；
  后台按 `metrics_interval_seconds`（默认 60，0 关闭）把请求量、状态码分布、延迟直方图、数据库连接池、
  存储占用、上传量与密码哈希耗时写入 `data/metrics.json`。
- 治理与供应链：新增 `SECURITY.md`、`CONTRIBUTING.md`、issue / PR 模板、`CODEOWNERS`、
  `THIRD_PARTY_NOTICES.md`、`deny.toml`、Dependabot 配置与 `security.yml`（`cargo audit`、`cargo deny`、
  CycloneDX SBOM）。
- 版本化数据库迁移：引入 `sqlx::migrate!` 与 `migrations/` 目录，启动时自动执行未应用迁移；
  0002 迁移清理 2.13.0 遗留的 `artists.owner_id`、`albums.owner_id` 死列与 `ix_artists_owner` 索引。
- 通用上传支持 `Idempotency-Key` 请求头（同一用户同一 key 重试返回首次结果，不重复落盘）；
  新增 `upload_idempotency` 表。
- access token 的 JWT header 带 `kid`；支持通过 `MUSIC_SERVER_SECRET_KEY_PREVIOUS` 或
  `data/secret.previous.key` 配置轮换过渡期的旧密钥（旧密钥只验签，不签发新令牌）。
- 集成测试（24 个用例）覆盖：游客门禁与探活、无效令牌 401、分页边界 422、登录/刷新轮换/限流 429
  及重启后限流保持、权限矩阵、Range 206/416 与路径穿越、批量收藏严格校验、上传幂等、
  上传 SHA-256 与按 IP 限流、媒体配额与磁盘水位 507、迁移结果、旧 PBKDF2 登录自动升级 Argon2id、
  默认密码最小长度 12、已移除的文档路由返回 404、API 版本头与错误码 / request_id、MD5 弃用头与 SHA-256 查询、
  keyset 游标分页（歌曲 / 艺人 / 专辑）、备份导出/导入与校验和拒绝、历史音频哈希补算、指标文件写出且无 HTTP 暴露、
  管理员/root 豁免上传限流。
- GitHub Actions 新增 `cargo test` 与 macOS（arm64 / x64）构建，Release 附带 `SHA256SUMS.txt`。
- 密码哈希新增 Argon2id（标准 PHC 字符串）：新用户与 root 初始密码使用 Argon2id，旧 PBKDF2 哈希
  仍可登录并在成功后自动 rehash 升级。
- 密码最小长度 `password_min_length` 可配置（8–128，默认 12），支持 `config.json` 与
  `MUSIC_SERVER_PASSWORD_MIN_LENGTH`（环境变量优先）。
- 文档重构：原单文件 `docs/API.md` 拆分为 `docs/api/` 下按模块划分的 14 篇详细文档与索引，
  补充三个媒体接口的完整入参速查表与 curl 示例、并订正重复上传 409 的触发入口说明。

### Deprecated

- `GET /api/v1/tracks?md5=` 查询参数，以及歌曲对象的 `file_md5`、上传响应的 `md5` 字段：请改用 `sha256`
  （歌曲对象为 `file_sha256`）；弃用响应头 `Sunset` 为 2027-06-30，将在下一个主版本移除。
  历史数据可运行 `--backfill-hashes` 补算。

### Removed

- 移除服务端文档页面与 OpenAPI 功能：删除 `/docs`、`/api-docs/openapi.json`、`--no-docs`、
  `--export-openapi`、`MUSIC_SERVER_ENABLE_DOCS` 及相关依赖；文档只以 `docs/api/` 下的 Markdown 维护。
  同时将构建产物目录 `dist/` 加入 `.gitignore`。

### Changed

- 版本号提升到 `2.15.0`。
- 写事务锁冲突重试由 3 次等距改为最多 5 次指数退避（约 20ms 起、上限 500ms）并叠加随机抖动，
  降低高并发写持续撞锁导致的 503。
- 文档同步：`docs/api/01-通用约定.md` 增加版本头、错误结构、术语映射、游标分页与日志/指标隐私边界；
  新增版本与弃用策略、错误码字典两篇；歌曲 / 文件媒体 / 探活 / 数据模型 / 实现与配置等篇同步更新；
  中英文 README 更新配置项、维护命令、可观测性与版本策略说明。

- 配置热加载：轮询间隔由 100ms 放宽到 1s，改为比较文件内容 SHA-256 哈希，不再依赖 mtime 精度；
  同时间戳刻度内的修改也会生效。
- naive 时间输入（如收藏 `collected_at`）按服务所在系统本地时区换算为 UTC，不再直接当 UTC 存储。
- 登录 / 注册 / 改密限流状态从进程内内存迁移到 SQLite（`rate_limit_failures` / `rate_limit_locks`）：
  重启不清零，多实例共享同一数据库时共享计数与锁定。
- 全局上传并发闸门：同时最多处理 2 个上传请求（通用上传、专辑音频上传、换源），超出返回 503 + `Retry-After`。
- `data/root_password.txt` 改为只写纯密码，用户名、时间与注意事项拆分到
  `data/root_password.notice.txt`。
- `/health` 的版本号与曲库规模统计仅对有效管理员令牌返回，`--debug` 不再向匿名/普通用户泄漏。
- `Cargo.toml` 的 `rust-version` 由不成立的 1.80 修正为 1.85。
- 文档同步补充公网部署默认值警示、密钥轮换流程与上传幂等 / 并发限制。

### Fixed

- 无效或过期令牌不再静默降级为游客：仅完全不带 `Authorization` 头时按游客处理；带了头但令牌无效、
  过期或用户已停用一律返回 401。
- 分页增加页码上限（10000）与 OFFSET 上界：`page` 溢出或超大取值返回 422，不再触发数据库报错 500
  或深分页扫描拖垮 SQLite。
- 健康检查不再被 `allow_guest=false` 拦截：`/health` 始终免鉴权；新增永久免鉴权的极简探活 `/healthz`。
- 批量收藏检查不再静默截断或丢弃非法 ID：非正整数或超过 200 个返回 422（`field=track_ids`）。
- 通用音频上传先按 MD5 查重，已有相同音频时删除本次文件并返回 409，避免在建设歌曲阶段才发现重复而留下孤儿文件。
- 修正 `src/hydrate.rs` 中把标签关联列误称为用户 owner 的注释。

## [2.14.0] - 2026-12-23

### Added

- 新增媒体空引用清理接口（仅 `admin` / `root`）：
  - `GET /api/v1/media/orphans`：扫描磁盘与 `media_files` 表，列出无内容引用的媒体资源
    （含 `url`、`kind`、`size`、`exists`、`registered`）及被引用但文件缺失的 `dangling` 路径；
  - `DELETE /api/v1/media/orphans`：清理前一步列出的资源，删除磁盘文件与 `media_files` 登记行，
    返回 `deleted_files`、`deleted_records`、`freed_bytes` 与失败项 `failed`。

### Changed

- 删除媒体文件前检查是否仍被用户头像、艺人/专辑封面或歌曲音频引用：仍被引用的共享文件保留，
  替换封面、头像或音源时不再误删其它内容正在使用的文件。
- 删除账户时一并清理其头像文件。
- 启动时不再从 `config.json` 删除旧键 `allow_user_audio_upload`、`admin_only_create`：
  程序只忽略它们，不改写用户配置文件中的既有内容。

## [2.13.0] - 2026-12-22

### Changed

- 权限模型简化：普通用户不再创建或编辑任何内容（艺人、专辑、歌曲、歌词、换源、清空评论），
  只保留自身账户数据——个人歌单与收藏、歌单内歌曲顺序与增删、播放历史、评论、头像、昵称、密码。
- 所有内容管理统一归 `admin` 与 `root`：上传、添加、编辑、删除艺人/专辑/歌曲/歌词，
  更换音源，强制下架，清空评论。`root` 仍可越过运行时配置并管理账户。
- 艺人、专辑、歌曲之间不再有所有者关系：移除艺人/专辑的 `owner_id` 字段与所有 `mine` 接口
  （`GET /artists/mine`、`GET /albums/mine`）。`is_public` 仅表示是否对普通用户公开。
- 可见性统一为「公开，或查看者是管理员」：私有专辑及其歌曲对普通用户与游客一律表现为 404；
  `GET /albums`、`GET /tracks`、搜索对管理员返回包含私有内容在内的全部结果。
- `POST /files/upload` 普通用户仅可上传 `kind=avatar`；`cover` 与 `audio` 仅管理员。

### Removed

- 移除 `allow_user_audio_upload` 配置项；移除 `--admin-only-create`、`MUSIC_SERVER_ADMIN_ONLY_CREATE`
  及对应配置。旧 `config.json` 中残留的这两个键不再读取，也不必手工删除。
- 移除 `allow_user_audio_upload` 与 `admin_only_create` 相关的返回字段与环境变量说明。

## [2.12.0] - 2026-12-22

### Added

- 新增 root 专用账户管理接口：
  - `GET /api/v1/users`：分页列出账户，`q` 按用户名/昵称模糊查询；
  - `PATCH /api/v1/users/{uuid}`：设置角色为 `admin` 或 `user`；
  - `DELETE /api/v1/users/{uuid}`：物理删除账户（收藏/历史/令牌随之删除，创建的内容保留但归属置空）。
- root 携带令牌调用 `POST /api/v1/auth/register` 时无视 `allow_registration=false`，可继续注册账户。
- 新增 `allow_guest` 运行时开关（默认 `true`，热加载）。设为 `false` 后，除登录/注册/刷新外
  的所有请求（含 `/media/*`、`/health`、`/docs`）都要求有效 access token，否则返回 401。
- 新增短期签名媒体链接：`POST /api/v1/tracks/{id}/audio-link`（有效期=时长+5 分钟）与
  `POST /api/v1/media/link`（图片 10 分钟）返回带 `exp`/`sig` 的 `/media/*` 链接；
  `allow_guest=false` 时媒体只认签名链接，长期 access token 不再出现在 URL 中。
- `POST /api/v1/tracks/{id}/audio-link` 校验歌曲及所属专辑可见性：私有专辑中的歌曲对无权限者
  返回 404，不再泄露音频地址或外链。

### Changed

- 角色权限收紧：仅 root 可越过运行时配置（`allow_registration`、`allow_guest`）；
  admin 与普通用户一样受配置限制，admin 只负责内容管理，不可访问账户管理接口、不可删除用户。
- 其余内容管理能力保持不变：admin 仍可管理任意艺人/专辑/歌曲（含私有内容）、
  强制下架、删除内容与更换音源。
- 艺人作为公共目录：创建专辑不再要求调用者是主艺人的所有者；专辑的主艺人、合作艺人以及歌曲的
  参与艺人可以选择任意已存在的艺人，不再有归属限制。艺人名仍全局唯一（重名 409）。
  （2.13.0 起内容创建与编辑仅限管理员，此条仅作历史记录。）
- 删除保护：`DELETE /artists/{id}` 在仍有专辑以其为主艺人时返回 409，需先把这些专辑改挂其他主艺人；
  仅合作关联会被解除，不再级联删除专辑与歌曲。`DELETE /albums/{id}` 在专辑下仍有歌曲时返回 409，
  需先删除歌曲；无歌曲时才删除专辑及其标签、关联与封面。
- CORS 默认不再放行所有 Origin：未设置 `MUSIC_SERVER_CORS_ORIGINS` 时不返回
  `Access-Control-Allow-Origin`，浏览器跨域调用被拒绝；需要网页调用时显式配置白名单。

### Security

- 媒体资源按可见性授权：`/media/*` 在 `allow_guest=true` 时仍校验资源可见性，`/media/link`
  只能为当前用户可见的路径签发链接；`allow_guest=false` 时移除“有效 Bearer 直接访问 `/media/*`”，
  只接受短期签名链接。
- 登录限流锁定期间直接返回 429，不再校验密码或签发令牌；新增按 IP 的登录失败限流、
  注册按 IP 限流、修改密码原密码校验限流；PBKDF2 计算全局最多 2 个并发，超出返回 503。
- 上传表单文本字段限制 64 KB，超限返回 400 并清理本次已落盘的音频文件。
- 私有内容 404 统一：隐藏专辑内歌曲与不存在歌曲返回同一文案；修改/删除他人私有专辑返回 404；
  删除隐藏歌曲下的评论返回“评论不存在”。

## [2.11.0] - 2026-12-16

### Added

- 新增 `host_ipv6` 监听地址，配合原有 `host` 同时监听 IPv4 与 IPv6，默认分别为
  `127.0.0.1` 与 `::1`。支持 `--host-ipv6`、`MUSIC_SERVER_HOST_IPV6` 和 `config.json` 三种配置方式。
- 两个地址分别绑定独立 socket，IPv6 socket 强制 `IPV6_V6ONLY`，不再依赖系统双栈默认策略。

### Changed

- 对外双栈需设置 `host=0.0.0.0`、`host_ipv6=::`；任一地址为空字符串可关闭对应地址族，
  但不能两个都空。Docker 镜像默认按对外双栈配置。

## [2.10.0] - 2026-12-15

### Added

- CI 在每次构建时额外产出 `linux/amd64` Docker 镜像，推送到 GHCR，并导出 `docker save` 归档。
- 推送 `v*` 标签时创建 GitHub Release，附件包含三平台可执行文件、镜像归档与摘要文件。
- 新增 `Dockerfile` 与 `.dockerignore`；镜像只含静态二进制和最小 Alpine 运行环境，
  不携带配置、数据库或密钥。

## [2.9.1] - 2026-12-09

### Fixed

- 日志改为**非阻塞**写入 `data/server.log`：请求线程只把日志事件投递到有界队列，队列满直接丢弃，
  不会因为 stdout 或磁盘被阻塞而卡住业务。此前手动启动时 stdout 可能指向已经断开的终端或 socket，
  写日志一阻塞就把请求线程卡死（登录永远无响应、`health` 和列表正常、只有重启能恢复）。
- `security.rs` 的限流日志移到锁外，不再持有锁写日志。
- `--debug` 的过滤规则里 crate 名从 `music_server` 修正为 `guobeng_music_server`。

## [2.9.0] - 2026-12-09

### Fixed

- 写事务改用 `BEGIN IMMEDIATE`：默认 `BEGIN` 在「先读后写」时遇到并发提交会立即返回
  `SQLITE_BUSY`，被当成 500；现在事务开始即取写锁，冲突走 `busy_timeout`，最多重试 3 次。
- 数据库错误分级：连接池耗尽 / 写锁冲突 → `503` + `Retry-After`；唯一约束冲突 → `409`；
  不再一律 500。
- 连接池获取超时 15 秒 → 5 秒，池满时快速失败并让客户端退避。
- 登录限流：锁定期内**密码正确仍然放行**，只拒绝错误密码；避免同账号在一台设备上的
  错误重试把其他设备的正确密码一起锁死。

### Added

- 请求处理超时 30 秒（上传类接口豁免），慢请求不会无限占用连接。
- 模糊搜索的候选查询 5 秒超时，超时返回空页并记录日志。
- 监听 socket 开启 TCP keepalive（60s / 15s / 4 次），半开连接会被内核回收，
  避免文件描述符随运行时间累积。

## [2.8.0] - 2026-12-07

### Changed

- `config.json` 与 `data/` 的默认位置从「启动时的工作目录」改为**可执行文件所在目录**。
  从任意目录启动都读写同一份配置和数据库，不会意外生成第二份空库；
  `--base-dir` / `--data-dir` 与 `MUSIC_SERVER_DATA_DIR` 仍可覆盖。

## [2.7.1] - 2026-11-30

### Fixed

- 多词英文查询（如 `comic girls`）原先按「字符散落在文本中」算匹配率：长英文标题
  凑齐全部字母拿到 100%，把标签完全匹配的专辑挤到第 78 位，一页 20 条根本看不见。
  现在只有**整词命中**才计入字符，拉丁词不再拆成字母二元组；这类专辑回到前几名。
- 修复对所有 `fuzzy` 查询生效，梯队划分与排序规则不变。

## [2.7.0] - 2026-11-30

### Changed

- `fuzzy` 搜索改为**匹配率分层**，不再「有词命中就返回」：
  - 匹配率 = 命中字符数 ÷ 查询有效字符数（去空白标点、去重、忽略大小写）。
  - 标题率 ≥ 60% 进第一梯队；否则次要率（标签、简介、专辑名、艺人名合并）≥ 50%
    进第二梯队；两项都没达标但最高率 ≥ 10% 排第三梯队；低于 10% 直接丢弃。
  - 排序固定为「梯队 → 匹配率降序 → id 倒序」，`sort` 在 fuzzy 下不生效。
- `fuzzy` 零命中原先退回默认列表，现在返回**空页**：八竿子打不着的结果不再出现。
- `exact` / `contains` 不变，仍是严格匹配、零命中零条。

### Added

- `field` 指定单个字段时，该字段按同一套阈值判定：`title` / `name` 用 60%，
  其余字段用 50%，低于 10% 丢弃。

## [2.6.0] - 2026-11-30

### Added

- 歌曲标签继承所属专辑标签：`field=tag` 搜索歌曲时，`exact` / `contains` / `fuzzy`
  都会把专辑标签算作歌曲的标签字段；专辑标签变更后歌曲搜索立即生效，无需重写歌曲。
- fuzzy 评分中专辑标签权重 45（歌曲自身 50），整串等于关键词 +120（歌曲自身 +150），
  保证「标签相同」时歌曲自身标签优先于专辑继承标签。

### Changed

- 默认模糊搜索的专辑标签计分从「跨字段分支」移入「标签字段」，与 `field=tag` 使用同一套权重；
  默认搜索的命中范围不变。

## [2.5.0] - 2026-11-30

### Changed

- 默认 `fuzzy` 搜索改为**分词加权**：按空格/标点切词，中文拆二元组；标题、标签、艺人名等
  分字段计分，结果按相关度从高到低返回。fuzzy 命中时 `sort` 不再生效。
- 标签按「任一命中」参与评分，多个标签可被拼接查询命中：
  `番剧第2季`、`番剧 OP 第2季`、`番剧 第二集` 都能召回同一首歌。
- 一个词都没命中时忽略 `q`、退回默认列表，不再返回空页。
- `exact` / `contains` 语义不变，仍然严格匹配、零命中就是零条。
- `/tracks`、`/albums`、`/artists` 与 `/search` 共用这套评分。

## [2.4.0] - 2026-11-30

### Added

- 歌曲标签：新增 `track_tags` 表，`TrackOut` 返回 `tags`；
  `POST /albums/{id}/tracks`、`POST /albums/{id}/tracks/upload`、`PATCH /tracks/{id}`
  均可写入，分隔符与数量上限同专辑标签。
- 统一搜索 `GET /search`：`scope=track|album|artist`、`field` 按对象限定、
  `match=fuzzy|exact|contains`；参数留空时回落到原有默认行为。
- `/tracks`、`/albums`、`/artists` 同步接受 `field` 与 `match`，与 `/search` 共用同一份条件构造。

### Changed

- 歌曲的默认模糊搜索新增「歌曲标签」字段，原有字段集合不变。

## [2.3.0] - 2026-11-17

### Changed

- `/health` 公开响应只返回 `{ "status": "running" }`；`version`、`debug`、`stats`
  仅在携带 `admin` / `root` 令牌或服务以 `--debug` 启动时返回。
- `root` 账户不再限制登录来源，与普通账户一样可从任意地址登录、刷新令牌；
  README 与 API 文档明确建议另建 `admin` 账户日常使用。

### Removed

- 移除 2.2.0 引入的 `albums.external_id` 启动迁移程序（原计划在下一版本删除）。
  仍停留在 2.2.0 之前的数据库，请先运行一次 2.2.1 完成迁移，再升级到 2.3.0。

## [2.2.1] - 2026-11-14

### Fixed

- 修复旧库迁移 `albums.external_id` 时只删除唯一索引、仍被普通索引引用而失败的问题；
  现在从 `sqlite_master` 查出所有引用该列的索引后逐个删除，再执行 `DROP COLUMN`。

## [2.2.0] - 2026-11-14

### Added

- 专辑封面与简介可编辑；客户端可从酷狗搜索专辑封面。
- 专辑简介支持写入 `kugouid<ID>` 形式的外部来源标记，导入工具据此查重。

### Removed

- 移除 `albums.external_id` 列、`/albums/by-external/{id}` 接口与相关 DTO 字段；
  旧库启动时自动把该列写入空简介后删列。

## [2.1.0] - 2026-11-14

### Added

- 新增 `POST /tracks/{id}/audio` 更换音源：上传新音频并原子替换 URL、大小、MD5 与时长。

## 更早版本

2.1.0 之前未维护 CHANGELOG。
