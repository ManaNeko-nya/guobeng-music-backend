<p align="center">
  <img src="assets/icon.png" alt="Guobeng Music Server" width="200">
</p>

<p align="center">
  图标原画 <a href="https://www.pixiv.net/artworks/110598995">無题</a>（pixiv）· 角色 <b>散兵</b>（《原神》）<br>
  角色版权归米哈游所有。项目名取自散兵的真名「<b>雷电国崩</b>」——<code>guobeng</code> 就是「国崩」的拼音
</p>

# Guobeng Music Server

<p align="center">
  <b>简体中文</b> · <a href="README.en.md">English</a>
</p>

---

> **AI写作警告！讨厌AI的请及时退出！**

个人音乐库的**后端服务**：一个可执行文件，一套 JSON API。

它把「艺人 → 专辑 → 歌曲」三级结构、LRC 歌词、收藏列表、评论、播放历史与账户体系整理成一份清楚的
REST 契约。前端只需要面对 JSON 与静态媒体，不需要关心数据库结构或文件存放位置。

## 产品哲学

**后端只做两件事：把数据与权限管好，把接口说清楚。**

- **库是真相，文件是附件**：元数据以数据库为准，本地音频、封面只是被引用的文件；
  既可以从头写入元数据，也可以只存外部音频地址。
- **契约是产品，实现是细节**：对外只暴露 `dto` 定义的字段，数据库结构可以自由调整；
  所有响应统一为 `{ code, message, data }`，错误也走同一套结构。
- **边界写死，不靠自觉**：私有专辑对无权限者表现为 404 而不是 403，不泄漏存在性；
  422 精确到字段，416 遵循 RFC，401 与 403 分工明确，分页上限硬性校验。
- **权限集中判定**：可见性与角色规则只在领域层写一份，所有接口复用同一套判断。
- **单二进制零依赖**：不需要 Python、Node、JVM 或外部数据库，放进目录就能运行，
  也可以直接跑在手机上。

## 功能

**曲库**

- 艺人、专辑、歌曲完整增删改查；封面、简介、发行日期、评分、标签等元数据
- 一首歌可关联多位艺人，按录入顺序展示；合作曲会自动并入专辑艺人
- 专辑公开 / 私有；私有专辑仅管理员可见，歌曲、歌词、评论、收藏、历史全部继承该规则
- 内容（艺人 / 专辑 / 歌曲 / 歌词）的上传、新增、编辑、删除、换源与排序仅管理员可操作
- 音频上传：单文件最大 1GB，支持 mp3 / flac / wav / m4a / aac / ogg / opus；
  服务端计算 SHA-256 与 MD5（MD5 已弃用），`/files/upload?kind=audio`、专辑上传与换源都按双哈希查重，
  重复返回 409 并告知已有歌曲 ID；通用上传支持 `Idempotency-Key` 幂等重试；
  上传频率（默认每 IP 每分钟 10 次）与并发（全局 2 个）限制**仅针对普通用户**，`admin` / `root` 豁免以便批量上传；
  支持媒体目录配额与磁盘最小可用空间水位（不足返回 507，对所有角色生效）
- 也可以只保存外部 `http(s)` 音频地址，不占服务器空间
- 歌曲可换专辑、改歌手、改标签、拖拽排序；顺序自动压实，不留空洞
- 专属接口更换音源：歌曲 ID、歌词、评论、收藏与播放历史全部保留
- 统一搜索 `/search`：跨歌曲 / 专辑 / 艺人，支持 `fuzzy` / `exact` / `contains`；
  模糊搜索按匹配率分层排序，标题优先，空命中就返回空列表；候选上限 `search_max_candidates` 可配置（默认 5000）
- 列表接口支持 keyset 游标分页（响应 `next_cursor` + 请求 `cursor`），保留原 `page` / `page_size` 兼容

**播放**

- `/media` 支持 `Range`（206）与 `HEAD`，拖动进度、断点续播、边下边播
- 播放进度上报与续播记录：记录进度、实际时长、是否听完（≥95% 自动标记完成）
- 媒体文件可用短期签名链接访问，不把长期登录令牌暴露在 URL 里

**歌词**

- 以 LRC 文本保存在歌曲上，写入时校验时间戳格式
- 支持一行多时间戳与 `[ti:] [ar:] [al:] [by:] [offset:]` 等标签
- 不抓取第三方歌词，只保存你提供的内容

**评论与收藏**

- 评论挂在歌曲上：主楼 + 一层回复
- 收藏必须归属于至少一个自建列表，同一首歌可属于多个列表
- 列表顺序与列表内歌曲顺序都可自定义
- 批量收藏检查，一次最多查询 200 首歌；非法 ID 或超过 200 个返回 422，不再静默截断

**账户与权限**

- 注册 / 登录 / 刷新 / 登出 / 修改密码
- access token 为 30 分钟 JWT；refresh token 有效期 7 天、每次刷新轮换，服务端只存摘要
- 修改密码立即使该账户全部 refresh token 失效
- 登录限流：同一 IP + 账号 5 分钟内失败 8 次锁定 5 分钟，锁定期内直接拒绝；同一 IP 累计失败 32 次同样锁定 5 分钟
- 角色分三级，权限边界固定：

| 角色 | 权限 |
|---|---|
| `root` | 可以做任何事；唯一可以越过 `config.json` 开关的角色，也是唯一可以管理账户的角色 |
| `admin` | 管理全部内容：上传、添加、编辑、删除艺人 / 专辑 / 歌曲 / 歌词，更换音源，清空评论，查看私有专辑；不可管理账户，受配置文件开关约束 |
| `user` | 只读公开内容与维护自身数据：个人歌单与收藏、歌单内歌曲顺序与增删、播放历史、评论、头像、昵称、密码；受配置文件开关约束 |

- `root` 专用的账户管理：分页查看/按名称查询账户、创建账户（`allow_registration=false` 时也可注册）、
  设置角色为 `admin` 或 `user`、物理删除账户（不可删除或降级 root 自身）
- 艺人、专辑、歌曲之间没有所有者关系，`is_public` 只决定是否对普通用户公开
- `allow_registration`、`allow_guest` 两个开关热加载，修改后约 1 秒内生效，无需重启
- `allow_guest=false` 时，除登录 / 注册 / 刷新外全部接口都要求登录令牌（`/health`、`/healthz` 探活始终免鉴权）
- 请求不带 `Authorization` 头时按游客处理；带了头但令牌无效或过期一律返回 401，不会静默降级为游客
- 登录 / 注册 / 改密限流状态保存在 SQLite，重启不清零，多实例共享同一数据库时也共享计数
- 密码使用 Argon2id（标准 PHC 字符串）；旧 PBKDF2-HMAC-SHA256 哈希仍可登录，并在登录成功后自动升级为 Argon2id
- 密码最小长度默认 12 位，可通过 `config.json` 的 `password_min_length` 或环境变量 `MUSIC_SERVER_PASSWORD_MIN_LENGTH` 配置（8–128）

**运维**

- 一个二进制 + `config.json` + `data/` 目录
- `config.json` 缺键时自动补写默认值，所有可配置项一目了然
- `/health` 健康检查：始终公开，只返回运行状态；仅有效管理员令牌附带版本与曲库规模（`--debug` 不再向匿名/普通用户泄漏统计）
- `/healthz` 极简探活：永久免鉴权，不读数据库、不解析令牌，适合 Docker HEALTHCHECK / K8s 探针
- 数据库结构由 `migrations/` 版本化迁移管理，启动时自动执行未应用迁移（含清理 2.13.0 遗留的 `owner_id` 死列）
- 接口文档以 Markdown 维护在 [`docs/api/`](docs/api/README.md)，按模块分篇；服务端不提供在线文档页面
- API 版本化：所有响应带 `X-API-Version: v1`，请求可带 `X-API-Version`（不支持返回 406）；破坏性变更只进入
  `/api/v2`，弃用能力通过 `Deprecation` / `Sunset` / `Link` 响应头与 CHANGELOG 提前至少 6 个月告知
  （当前弃用项：`md5` 查询参数与 `file_md5` / `md5` 字段，改用 `sha256`）
- 错误响应统一带稳定错误码 `error` 与 `request_id`（同时写入响应头 `X-Request-ID`），便于程序化判断与排障
- 结构化日志：默认写 `data/server.log`；设置 `LOG_FORMAT=json` 后每行一个 JSON 对象，便于日志系统采集
- 运行指标：后台按间隔把请求量、状态码分布、延迟直方图、数据库连接池、存储占用、上传量与密码哈希耗时写入
  `data/metrics.json`；**日志与指标只通过本地文件访问，不提供 `/metrics` 或任何 HTTP 接口**（隐私边界）
- 维护命令：`--backfill-hashes` 为历史音频补算 SHA-256/MD5；`--export-backup <DIR>` 导出数据库一致性快照 +
  媒体副本 + 带 SHA-256 校验和的 `manifest.json`；`--import-backup <DIR>` 校验后还原到空目录
- 浏览器跨域默认拒绝，通过 `MUSIC_SERVER_CORS_ORIGINS` 配置白名单
- 媒体资源一致性：管理员可通过 `/api/v1/media/orphans` 检测并清理无内容引用的媒体文件
- **公网部署警示**：默认 `allow_guest=true` 允许匿名读取全部公开曲库、默认只监听本机；改为对外监听前请设
  `allow_guest=false`，并避免把 `MUSIC_SERVER_CORS_ORIGINS` 配成 `*`（任意网页可读取公开曲库）

## 使用

### 运行

准备一个可执行文件，直接运行即可：

```bash
./guobeng-music-server
```

- 首次启动会在程序所在目录生成 `config.json`、`data/` 与 root 账户；
  root 的随机密码写入 `data/root_password.txt`（纯密码，可直接 `cat`），用户名与注意事项写入
  `data/root_password.notice.txt`，同时打印到终端
- 默认监听 `127.0.0.1:8000` 与 `[::1]:8000`
- 对外双栈监听：`--host 0.0.0.0 --host-ipv6 ::`
- 只监听 IPv4：`--host-ipv6 ""`
- 其它参数：`--port`、`--base-dir`、`--data-dir`、`--debug`、`--init-only`、`--backfill-hashes`、
  `--export-backup <DIR>`、`--import-backup <DIR>`（三个维护命令执行完即退出，不启动 HTTP 服务）
- 升级前建议备份：`./guobeng-music-server --base-dir <目录> --export-backup /path/to/empty-dir`；
  还原时用 `--base-dir <新目录> --import-backup /path/to/backup-dir`，目标必须为空且校验和全部通过

从源码构建：

```bash
cargo build --release
```

也可以使用 Docker：

```bash
docker run -d --name guobeng-music \
  -p 8000:8000 \
  -v guobeng-music-data:/app/data \
  -v /path/to/config.json:/app/config.json:ro \
  ghcr.io/mananeko-nya/guobeng-music-backend:latest
```

镜像默认监听 `0.0.0.0:8000` 与 `[::]:8000`，配置与数据都在 `/app` 下。

### 配置

`config.json` 与 `data/` 默认位于程序所在目录，首次启动自动生成：

```json
{
  "allow_registration": true,
  "allow_guest": true,
  "password_min_length": 12,
  "log_format": "text",
  "search_max_candidates": 5000,
  "upload_rate_limit_per_minute": 10,
  "media_quota_mb": 0,
  "disk_min_free_mb": 256,
  "metrics_interval_seconds": 60,
  "backend_port": 8000,
  "host": "127.0.0.1",
  "host_ipv6": "::1"
}
```

- `allow_registration`：是否允许注册。关闭后匿名注册返回 403，但 root 仍可携带令牌调用注册接口创建账户
- `allow_guest`：是否允许游客访问。关闭后除登录 / 注册 / 刷新外全部接口要求令牌（`/health`、`/healthz` 探活始终免鉴权）
- `password_min_length`：密码最小长度（8–128，默认 12）；也可用 `MUSIC_SERVER_PASSWORD_MIN_LENGTH` 覆盖，环境变量优先
- `log_format`：日志格式 `text`（默认）/ `json`；环境变量 `LOG_FORMAT` 优先；日志只写 `data/server.log`
- `search_max_candidates`：模糊搜索候选上限（100–100000，默认 5000）；`MUSIC_SERVER_SEARCH_MAX_CANDIDATES` 优先
- `upload_rate_limit_per_minute`：普通用户单 IP 每分钟上传上限（0–600，0 关闭，默认 10；`admin`/`root` 豁免）；`MUSIC_SERVER_UPLOAD_RATE_LIMIT` 优先
- `media_quota_mb`：媒体目录容量配额 MB（0 不限制）；`MUSIC_SERVER_MEDIA_QUOTA_MB` 优先
- `disk_min_free_mb`：上传要求的最小磁盘可用空间 MB（0 关闭，默认 256）；`MUSIC_SERVER_DISK_MIN_FREE_MB` 优先
- `metrics_interval_seconds`：`data/metrics.json` 写出间隔秒（0 关闭，默认 60，范围 0 或 5–3600）；
  `MUSIC_SERVER_METRICS_INTERVAL_SECONDS` 优先
- 旧配置中遗留的 `allow_user_audio_upload`、`admin_only_create` 已不再生效，程序只忽略它们，不会删除配置文件里的既有键
- 两个开关热加载，修改后约 1 秒内生效；其余配置项仅在启动时读取，改完需要重启
- `host` 只接受 IPv4 地址，`host_ipv6` 只接受 IPv6 地址；任一为空字符串可关闭对应地址族，但不能同时为空

环境变量：`MUSIC_SERVER_HOST`、`MUSIC_SERVER_HOST_IPV6`、`MUSIC_SERVER_PORT`、`MUSIC_SERVER_SECRET_KEY`、
`MUSIC_SERVER_SECRET_KEY_PREVIOUS`、`MUSIC_SERVER_PASSWORD_MIN_LENGTH`、`MUSIC_SERVER_CORS_ORIGINS`、
`MUSIC_SERVER_DEBUG`、`MUSIC_SERVER_DATA_DIR`、`LOG_FORMAT`、`MUSIC_SERVER_SEARCH_MAX_CANDIDATES`、
`MUSIC_SERVER_UPLOAD_RATE_LIMIT`、`MUSIC_SERVER_MEDIA_QUOTA_MB`、`MUSIC_SERVER_DISK_MIN_FREE_MB`、
`MUSIC_SERVER_METRICS_INTERVAL_SECONDS`。

密钥轮换：JWT header 带 `kid`（密钥指纹前 16 位）。轮换时把旧密钥放进
`MUSIC_SERVER_SECRET_KEY_PREVIOUS`（逗号分隔）或 `data/secret.previous.key`，过渡期内新旧密钥都可验签，
旧密钥不用于签发新令牌。

### 快速上手

所有业务接口都在 `/api/v1` 下，统一响应结构：

```json
{ "code": 0, "message": "ok", "data": { } }
```

错误响应额外带稳定错误码 `error` 与 `request_id`；所有响应带 `X-API-Version: v1`。完整约定见
[`docs/api/`](docs/api/README.md)（含错误码字典与版本/弃用策略）。

root 初始密码直接读取 `cat data/root_password.txt`（纯密码；说明见 `data/root_password.notice.txt`）。登录获取令牌：

```bash
curl -X POST http://127.0.0.1:8000/api/v1/auth/login \
  -H "Content-Type: application/json" \
  -d '{"account":"root","password":"<root_password.txt 里的密码>"}'
```

之后在请求头携带 `Authorization: Bearer <access_token>`。access token 30 分钟过期，用 `refresh_token`
换新的一对；旧 refresh token 会立即作废，刷新失败请直接跳转登录。

root 管理账户示例：

```bash
# 查看 / 搜索账户
curl "http://127.0.0.1:8000/api/v1/users?page=1&page_size=20&q=alice" \
  -H "Authorization: Bearer <root_access_token>"

# 关闭注册时，root 仍可创建账户（新账户默认角色 user）
curl -X POST http://127.0.0.1:8000/api/v1/auth/register \
  -H "Authorization: Bearer <root_access_token>" \
  -H "Content-Type: application/json" \
  -d '{"username":"alice","password":"<password>"}'

# 设置角色为 admin 或 user
curl -X PATCH http://127.0.0.1:8000/api/v1/users/<uuid> \
  -H "Authorization: Bearer <root_access_token>" \
  -H "Content-Type: application/json" \
  -d '{"role":"admin"}'

# 物理删除账户
curl -X DELETE http://127.0.0.1:8000/api/v1/users/<uuid> \
  -H "Authorization: Bearer <root_access_token>"
```

完整接口、字段与错误码见 [`docs/api/`](docs/api/README.md)，按模块分篇阅读。

## 图标版权

项目图标 `assets/icon.png` **版权归原作者 無题 所有**。

- 原图链接：<https://www.pixiv.net/artworks/110598995>
- 图中角色为《原神》的**散兵**，角色版权归米哈游（HoYoverse）所有
- 使用范围：仅作本项目标识与文档展示，不用于商业用途，未对画面作二次修改
- 本项目与该图片不主张任何权利，图片权利完全属于原作者

**如有侵权，请联系我们删除**：在仓库提交 issue 并注明「图标版权」，
说明权利人身份与诉求即可；核实后会立即移除 `assets/icon.png` 及全部引用。

## 许可

以 **MIT** 协议发布，全文见 [LICENSE](LICENSE)。任何人都可以自由使用、修改、分发、商用，
无需申请授权；唯一要求是保留版权声明与许可声明，作者不承担任何担保责任。

项目图标 `assets/icon.png` **不在 MIT 授权范围内**，版权归属原作者，见上一节。
