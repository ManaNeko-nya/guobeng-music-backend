# Changelog

本项目遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 的结构，
版本号使用 [语义化版本](https://semver.org/lang/zh-CN/)。

## [Unreleased]

### Added

- 新增 `allow_guest` 运行时开关（默认 `true`，热加载）。设为 `false` 后，除登录/注册/刷新外
  的所有请求（含 `/media/*`、`/health`、`/docs`）都要求有效 access token，否则返回 401。
- 新增短期签名媒体链接：`POST /api/v1/tracks/{id}/audio-link`（有效期=时长+5 分钟）与
  `POST /api/v1/media/link`（图片 10 分钟）返回带 `exp`/`sig` 的 `/media/*` 链接；
  `allow_guest=false` 时媒体只认签名链接，长期 access token 不再出现在 URL 中。

### Changed

- CORS 默认不再放行所有 Origin：未设置 `MUSIC_SERVER_CORS_ORIGINS` 时不返回
  `Access-Control-Allow-Origin`，浏览器跨域调用被拒绝；需要网页调用时显式配置白名单。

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
