# Changelog

本项目遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 的结构，
版本号使用 [语义化版本](https://semver.org/lang/zh-CN/)。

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
