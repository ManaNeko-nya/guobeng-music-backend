# Guobeng Music Server API 文档

> 版本：2.14.0 · 基础路径 `/api/v1` · 接口说明页：`http://<backend>/docs`
>
> 音乐库层级：**艺人 Artist → 专辑 Album → 歌曲 Track**；歌词以 LRC 文本保存在歌曲上。
> 前端服务只通过本文档的 JSON API 访问后端；安卓端同样直接调用这些接口。

## 1. 通用约定

| 项目 | 说明 |
|---|---|
| Base URL | `http://127.0.0.1:8000/api/v1`；`/health`、`/media`、`/docs` 在**根路径**，不带这个前缀 |
| 编码 | 请求与响应均为 UTF-8 JSON（上传为 `multipart/form-data`） |
| 认证 | `Authorization: Bearer <access_token>` |
| 时间 | ISO 8601，UTC（如 `2026-10-20T05:30:00`）；日期为 `YYYY-MM-DD` |
| 分页 | `page` 从 1 开始，`page_size` 1–100（默认 20） |
| 字段命名 | `snake_case` |

### 1.1 统一响应

所有 JSON 接口（包括错误）都返回同一结构：

```json
{ "code": 0, "message": "ok", "data": { } }
```

- `code = 0` 表示成功，`data` 为业务数据；
- `code != 0` 表示失败，`message` 可直接展示给用户，`data` 通常为 `null`（422 时携带 `data.errors`）。
- 例外：`/media/*` 成功时返回文件字节流（支持 `Range`），`/docs` 返回 HTML；它们的错误响应仍是上述信封。

### 1.2 HTTP 状态码

| 状态码 | 含义 | 典型场景 |
|---|---|---|
| 200 | 成功 | 查询、更新、删除 |
| 400 | 参数业务校验失败 | 密码强度不足、歌词格式错误、空标题 |
| 401 | 未登录 / 令牌失效 | 缺少或过期 token；`allow_guest=false` 时访问任意非登录接口 |
| 403 | 无权限 | 普通用户调用内容管理接口（艺人/专辑/歌曲/上传/歌词/媒体清理）、账户管理接口非 root 调用、媒体签名链接过期或无效 |
| 404 | 资源不存在或不可见 | 私有专辑对普通用户与游客表现为不存在 |
| 409 | 资源冲突 | 用户名/艺人名重复、专辑下仍有歌曲、艺人仍是专辑主艺人、重复收藏、列表重名、音频 MD5 重复 |
| 416 | 请求范围不可满足 | 媒体 `Range` 越界（带 `Content-Range: bytes */总长`） |
| 422 | 请求体/查询参数结构校验失败 | 缺少必填字段、`page_size=101`、路径参数格式错误（`field` 为 `path`）、非法媒体路径 |
| 429 | 频率限制 | 登录 / 注册 / 改密失败次数过多，响应带 `Retry-After` |
| 500 | 服务端异常 | 真正的未预期错误 |
| 503 | 服务繁忙 | 数据库写锁冲突、连接池耗尽；可重试，响应带 `Retry-After` |
| 504 | 请求超时 | 单请求处理超过 30 秒（上传类接口不设限） |

### 1.3 认证模型

- **access token**：JWT，有效期 30 分钟，放在 `Authorization: Bearer` 头；
- **refresh token**：不透明随机串，有效期 7 天，仅存 SHA-256 摘要，**每次刷新都会轮换**；
- 登出吊销 refresh token；`logout-all` 吊销该用户全部令牌；
- **修改密码会使该用户全部 refresh token 失效**，旧设备需要重新登录；
- **root 与普通账户一样可从任意地址登录**；建议另建 `admin` 账户日常使用，不要长期使用 root；
- **登录限流**：同一 `IP + 账号` 连续失败 8 次锁定 5 分钟；同一 IP 累计失败 32 次
  锁定 5 分钟（防止轮换账号绕过）。锁定期内直接返回 `429` 与 `Retry-After`，
  不再校验密码、也不签发令牌；
- **注册与改密限流**：同一 IP 注册请求 5 分钟内最多 8 次（含成功注册）；
  `/users/me/password` 同一 `账号 + IP` 原密码错误 5 分钟内最多 8 次；
- **密码计算并发上限**：同时最多执行 2 个 PBKDF2 计算，超出时返回 `503`（`Retry-After: 2`）；
- **密码哈希**：PBKDF2-HMAC-SHA256、600,000 轮、16 字节随机盐；哈希串自带算法与轮数，
  调整参数后旧密码仍可登录，并在下次登录成功时自动重哈希。

### 1.4 权限记号

角色分 `user`（普通用户）/ `admin`（管理员）/ `root`（超级管理员），职责边界如下：

- **root**：允许一切操作。可以管理全部内容与账户，也是唯一可以使用账户管理接口、
  并唯一可以越过 `allow_registration` 的角色。
- **admin**：只负责内容管理。可查看、新增、修改、删除任意艺人 / 专辑 / 歌曲 / 歌词 / 评论，
  可上传与更换音源、强制下架专辑（`is_public=false`）、查看私有专辑；不能访问账户管理接口，
  也不能删除或降级账户（`/users`、`/users/{uuid}` 的 PATCH/DELETE 均 403）。
- **user**：只读公开内容，并管理**自己的账户数据**：收藏、收藏歌单（列表）、播放历史、
  自己发表的评论、个人资料与头像、密码。不能上传或编辑任何歌曲 / 专辑 / 艺人，
  也不能查看普通用户不可见的私有内容。

| 记号 | 含义 |
|---|---|
| 公开 | 无需认证（仍受 `allow_guest` 门禁约束） |
| 登录 | 需要有效 access token |
| 本人 | 账户本人（仅用于自己的歌单、收藏、历史、评论、资料等账号数据） |
| 管理员 | `admin` 或 `root`；所有内容管理写操作只允许管理员 |
| root | 仅 `role=root` 的账户 |

**可见性**：`Album.is_public=true` 对所有人生效；私有专辑仅 `admin` / `root` 可见，
普通用户与游客访问时统一返回 `404`。歌曲、歌词、评论、收藏、历史都继承所属专辑的可见性。
艺人、专辑、歌曲之间没有所有者关系：普通用户不能修改它们，管理员管理所有内容。

**游客门禁（`allow_guest`）**：`config.json` 的 `allow_guest` 默认 `true`，热加载。设为 `false` 后，
除 `POST /api/v1/auth/login`、`/auth/register`、`/auth/refresh` 外的所有请求——包括下表标为
「公开」的接口、`/media/*`、`/health`、`/docs` 以及未知路径——都要求有效
`Authorization: Bearer <access_token>`，否则返回 `401`。`/media/*` 在门禁关闭时只接受短期签名链接
（`exp` + `sig`，见 §12.2），不再接受仅凭 Bearer 直连；签名过期或无效返回 `403`，缺少签名返回 `401`。

**跨域（CORS）**：默认不返回 `Access-Control-Allow-Origin`，浏览器跨域请求会被拒绝；只有
`MUSIC_SERVER_CORS_ORIGINS`（逗号分隔）列出的 Origin 放行（`*` 表示全部放行）。

---

## 2. 账户 `/auth`、`/users`

账户接口：

| 接口 | 方法 | 权限 | 说明 |
|---|---|---|---|
| `/auth/register` | POST | 公开 | `{username, password, nickname?}`；用户名为 3–32 位字母/数字/`_.-`；`allow_registration=false` 时返回 403，除非带 `root` 令牌（此时绕过开关） |
| `/auth/login` | POST | 公开 | `{account, password}` |
| `/auth/refresh` | POST | 公开 | `{refresh_token}`，返回新的令牌对 |
| `/auth/logout` | POST | 登录 | `{refresh_token?}`；不传吊销全部 |
| `/auth/logout-all` | POST | 登录 | 吊销全部刷新令牌 |
| `/users` | GET | root | 分页列出账户；`page`、`page_size`、`q`（按用户名/昵称模糊查询）；按注册顺序升序 |
| `/users/{uuid}` | GET | 公开 | 用户公开资料 |
| `/users/{uuid}` | PATCH | root | `{role}`，仅可为 `user` 或 `admin`；目标为 root 账户返回 403 |
| `/users/{uuid}` | DELETE | root | 物理删除账户；目标为 root 账户返回 403 |
| `/users/me` | GET | 登录 | 本人资料 |
| `/users/me` | PATCH | 登录 | `{nickname?, bio?, avatar_url?}`；显式传 `null` 可清空 bio/avatar |
| `/users/me/password` | POST | 登录 | `{old_password, new_password}` |

登录/注册返回：

```json
{
  "user": { "id": "<uuid>", "username": "alice", "nickname": "爱丽丝",
            "avatar_url": null, "bio": null, "role": "user", "created_at": "..." },
  "tokens": { "access_token": "eyJ...", "refresh_token": "3Qk...", "token_type": "bearer",
              "expires_in": 1800, "refresh_expires_in": 604800 }
}
```

`GET /users/me` 返回 `UserPublic` 字段并额外带 `last_login_at`（可为 `null`）。
`POST /auth/logout` / `logout-all` 返回 `{revoked}`（吊销数量），`POST /users/me/password` 返回 `{changed: true}`。

### 2.1 账户管理（仅 root）

root 用于管理全部账户；`admin` 与 `user` 调用下列接口一律返回 `403`。

**列出 / 查询账户**

```
GET /api/v1/users?page=1&page_size=20&q=alice
```

- `q` 可省略；非空时按 `username` 或 `nickname` 模糊匹配（不区分 ASCII 大小写）；
- 结果按注册顺序（`id` 升序）分页，`data` 为 `Page<UserAdminOut>`。

```json
{
  "id": "<uuid>", "username": "alice", "nickname": "爱丽丝",
  "avatar_url": null, "bio": null, "role": "user",
  "created_at": "2026-10-20T05:30:00",
  "active": true, "last_login_at": "2026-12-22T03:00:00"
}
```

`UserAdminOut` 在 `UserPublic` 字段基础上额外带 `active`（账号是否启用）与 `last_login_at`。

**设置角色**

```
PATCH /api/v1/users/{uuid}
Content-Type: application/json

{ "role": "admin" }
```

- `role` 仅接受 `user` / `admin`，其它值返回 `422`（`body.role`）；
- 不能修改 root 账户的角色（`403`）；目标不存在返回 `404`；
- 返回更新后的 `UserAdminOut`。角色变更立即生效（每次请求都会按令牌里的 uuid 读取最新账户行），
  无需目标重新登录。

**删除账户**

```
DELETE /api/v1/users/{uuid}
```

- 物理删除，成功后返回 `{ "deleted": "<uuid>" }`；
- 不能删除 root 账户（`403`）；目标不存在返回 `404`；
- 删除后：该账户的刷新令牌、收藏、收藏列表、播放历史随外键级联删除；其发表的评论保留但作者显示为
  「已注销用户」；上传的媒体文件保留；
- 已签发的 access token 在过期前仍能通过签名校验，但 `load_user` 查不到用户后会按未登录处理（返回 `401`）。

**创建账户**

root 创建账户直接使用 `POST /api/v1/auth/register` 并带上 root 的 `Authorization: Bearer`：
即使 `allow_registration=false` 也会放行；新账户默认 `role=user`，需要管理员权限时再调用
`PATCH /api/v1/users/{uuid}` 设置为 `admin`。
匿名或非 root 令牌调用 `/auth/register` 时仍严格受 `allow_registration` 约束。

---

## 3. 艺人 `/artists`

### 3.1 艺人对象

```json
{
  "id": 1, "name": "星野结衣", "cover_url": "/media/covers/x.png",
  "bio": "独立流行唱作人", "album_count": 2, "track_count": 18,
  "created_at": "2026-10-20T05:30:00", "updated_at": "2026-10-20T05:30:00"
}
```

`album_count` 按 `album_artists` 关系统计该艺人参与的全部专辑，`track_count` 按 `track_artists`
关系统计其参与的歌曲（含合作曲）。
艺人详情额外包含 `albums`（当前查看者可见的专辑数组，同样含合作专辑）；不再有 `owner_id`。

### 3.2 接口

| 接口 | 方法 | 权限 | 说明 |
|---|---|---|---|
| `/artists` | GET | 公开 | 参数：`page`、`page_size`、`q`、`field=name\|bio`、`match=fuzzy\|exact\|contains`、`sort=name\|created_at\|albums` |
| `/artists/{id}` | GET | 公开 | 详情 + 可见专辑（含合作专辑） |
| `/artists/{id}/tracks` | GET | 公开 | 该艺人参与的歌曲，分页 `page`/`page_size`，`sort=release|title`（默认 `release`）；含合作曲 |
| `/artists` | POST | 管理员 | `{name, cover_url?, bio?}`；名称唯一，重名 409 |
| `/artists/{id}` | PATCH | 管理员 | 可改 `name` / `cover_url` / `bio`；显式 `null` 清空封面或简介 |
| `/artists/{id}` | DELETE | 管理员 | 仍有专辑以该艺人为主艺人时返回 409；仅合作关联会被解除，不删除专辑 |

艺人名全局唯一，重复创建返回 409。艺人没有所有者，任何管理员都可以维护；普通用户只读。

---

## 4. 专辑 `/albums`

### 4.1 专辑对象

```json
{
  "id": 1, "artist_id": 1, "title": "潮汐来信",
  "cover_url": "/media/covers/x.png", "description": "……",
  "album_type": "album", "release_year": 2025, "release_date": "2025-04-18",
  "score": 8.8, "tags": ["流行", "独立"], "track_count": 6,
  "view_count": 1200, "is_public": true,
  "created_at": "...", "updated_at": "...",
  "artist": { "id": 1, "name": "星野结衣", "...": "..." },
  "artists": [{ "id": 1, "name": "星野结衣", "...": "..." },
              { "id": 4, "name": "费玉清", "...": "..." }]
}
```

`artist_id` / `artist` 是专辑的主艺人（唯一外键），`artists` 是参与这张专辑的全部艺人
（按顺序，首位即主艺人）。合作专辑两个字段会同时返回，展示用 `artists`。
`album_type`：`album` 专辑 / `ep` EP / `single` 单曲 / `compilation` 合辑 / `ost` 原声。
`score`：0–10。标签是唯一分类维度，客户端内置流派列表，后端不提供全表标签聚合接口。

专辑详情额外包含 `tracks`（歌曲数组）；`is_public` 已在专辑对象中；不再有 `owner_id`。

### 4.2 列表与搜索

| 接口 | 方法 | 权限 | 参数 |
|---|---|---|---|
| `/albums` | GET | 公开 | `page` `page_size` `q` `field=title\|description\|tag` `match=fuzzy\|exact\|contains` `sort` `artist_id` `tag` `year` `album_type`；管理员令牌包含私有专辑 |
| `/albums/search` | GET | 公开 | 同上（与 `/albums` 等价） |
| `/albums/recommendations` | GET | 公开 | `limit` 1–50（默认 12）`seed` `exclude`（逗号分隔 ID） |

`sort`：默认 `updated_at`；可选 `created_at` / `views` / `score` / `release` / `title`。
`q` 默认按匹配率分层检索，覆盖专辑标题、简介、主艺人名、标签；标题达标优先，
其余按标签等字段的匹配率排序，最高匹配率低于 10% 的直接丢弃（见 §6 统一搜索）。
`field` 把 `q` 限定到单个字段，`match` 决定比较方式（`exact`/`contains` 仍严格匹配）。
`artist_id` 按 `album_artists` 过滤（主艺人与合作艺人都命中）；`tag`、`year`、`album_type` 为精确过滤。
列表/搜索默认只返回公开专辑；带 `admin` / `root` 令牌时同时返回私有专辑（用于管理）。
私有专辑详情仅管理员可读，普通用户与游客返回 `404`。

```json
{ "items": [], "total": 9, "page": 1, "page_size": 20, "total_pages": 1 }
```

### 4.3 详情与维护

| 接口 | 方法 | 权限 | 说明 |
|---|---|---|---|
| `/albums/{id}` | GET | 公开（私有仅管理员） | `count_view=false` 不增加浏览量；同一 IP 对同一专辑 10 分钟内只计一次 |
| `/albums` | POST | 管理员 | `{artist_id, title, cover_url?, description?, album_type?, release_date?, release_year?, score?, tags?, is_public?, artist_ids?}`；主艺人与合作艺人均可选择任意已存在艺人 |
| `/albums/{id}` | PATCH | 管理员 | 字段均可选；显式传 `null` 可清空简介/封面/评分/发行日期/标签；`artist_ids` 第一位为主艺人 |
| `/albums/{id}` | DELETE | 管理员 | 专辑下仍有歌曲时返回 409，需先删除歌曲；无歌曲时删除专辑及其标签、关联与本地封面 |

`release_date` 存在时 `release_year` 自动取日期年份；显式传 `release_date: null` 且未传 `release_year` 时年份也清空。

`description` 是专辑简介，同时承担外部来源标识：酷狗导入的专辑默认写 `kugouid<酷狗专辑ID>`
（例如 `kugouid965291`），不再单独存一列 `external_id`。`q` 模糊搜索已覆盖简介，导入工具
用 `GET /albums?q=kugouid965291` 判断「新建还是复用」，命中后再比对返回项即可。
其它平台沿用同样形式（如 `neteaseid123`），不需要改表结构。
2.2.0 起 `external_id` 字段与 `/albums/by-external/{id}` 接口已移除；2.2.x 升级旧库时会把原有
`external_id` 写进空简介，再清理引用该列的所有遗留索引后删列。
**2.3.0 已移除这段迁移程序**：数据库若还停留在 2.2.0 之前，请先运行一次 2.2.1 完成迁移，
再升级到 2.3.0。

艺人、专辑、歌曲是公共内容，没有所有者：普通用户只读，新增 / 修改 / 删除与上传均由
`admin` / `root` 管理。歌曲、专辑、艺人之间的关联不要求由同一创建者建立，
创建专辑、修改主艺人、添加或修改歌曲时可以选择任意已存在的艺人；艺人名称全局唯一，重名返回 409。

`artist_ids` 是专辑的完整艺人列表（可选）：`artist_id` 仍是主艺人，传了 `artist_ids` 时会
一并建立 `album_artists` 关联（主艺人固定在首位）。上传歌曲时，歌曲的艺人会自动并入专辑艺人，
所以合作曲的歌手也会出现在这张专辑的艺人列表里。

`artist_ids` 采用**整体替换**语义：列表第一位写回 `artist_id`（主艺人），
其余按顺序写入 `album_artists`；不在列表里的旧关联会被移除（包括此前由合作曲自动并入的艺人），
需要保留时请一并传上。`artist_ids: []` 返回 `422`。

---

## 5. 歌曲 `/albums/{id}/tracks`、`/tracks`

### 5.1 歌曲对象

```json
{
  "id": 10, "album_id": 1, "title": "潮汐来信", "order_index": 0,
  "audio_url": "/media/audio/x.wav", "file_size": 264644,
  "file_md5": "d83a7748ec0557d843d1903a36b6cc06",
  "duration_sec": 6.0, "has_lyrics": true, "comment_count": 2,
  "tags": ["摇滚", "现场"],
  "artists": [{ "id": 3, "name": "周杰伦", "cover_url": null, "album_count": 12 }],
  "created_at": "...", "updated_at": "..."
}
```

`tags` 是歌曲自己的标签（`track_tags`），与专辑标签在存储上相互独立；
搜索歌曲的 `tag` 字段时，所属专辑的标签会作为继承标签一并匹配（见 §6）。

`artists` 是歌曲的参与艺人（按录入顺序），合作曲会有多项；老数据没有关联时为空数组，
此时展示层回退到 `album.artist`。写入时用 `artist_ids` 指定，服务端按顺序建立关联。

`/tracks` 列表与 `/tracks/{id}` 返回 `TrackWithAlbum`：在歌曲对象上增加 `album`（含 `artist`）。
`audio_url` 可以是 `/media/...` 或外部 `http(s)` 地址；创建后可通过
`POST /tracks/{id}/audio` 更换音源，`PATCH` 不接受该字段。
`duration_sec` 可为空；上传/换源时可由客户端提供，管理员上报播放历史时才会用实际时长补齐（见 §10）。
`file_md5` 是服务器在保存音频时计算的文件指纹；用于跨歌单/重复导入去重。

### 5.2 接口

| 接口 | 方法 | 权限 | 说明 |
|---|---|---|---|
| `/albums/{album_id}/tracks` | GET | 公开 | 按 `order_index` 升序返回 `TrackOut[]` |
| `/albums/{album_id}/tracks` | POST | 管理员 | `{title, audio_url?, duration_sec?, order_index?, artist_ids, tags?}`；`artist_ids` 至少一位 |
| `/albums/{album_id}/tracks/upload` | POST | 管理员 | multipart：`file`、`title?`、`duration_sec?`、`order_index?`、`artist_ids`（必填，可重复）、`tags?`（顿号/逗号分隔） |
| `/albums/{album_id}/tracks/reorder` | POST | 管理员 | `{track_ids: [...]}`，必须包含该专辑全部歌曲 ID |
| `/tracks` | GET | 公开 | `q` `field=title\|tag` `match=fuzzy\|exact\|contains` `album_id` `artist_id` `md5` `sort=created_at\|title\|release`（默认 `created_at` 倒序）；管理员令牌包含私有专辑歌曲 |
| `/tracks/{id}` | GET | 公开 | 含专辑与艺人；私有专辑歌曲仅管理员可见 |
| `/tracks/{id}` | PATCH | 管理员 | `title`、`artist_ids`、`album_id`、`order_index`、`duration_sec`、`tags`；改歌手/换专辑一次完成，不删歌不重传 |
| `/tracks/{id}/audio` | POST | 管理员 | multipart：`file`、`duration_sec?`；只换音频文件，歌曲 ID 与歌词等不变 |
| `/tracks/{id}` | DELETE | 管理员 | 级联删除评论/收藏/历史与本地音频文件，并压实顺序 |

**上传歌曲表单**：`/albums/{album_id}/tracks/upload` 的 `artist_ids` 必填（至少一位；重复字段或逗号分隔均可）；
`title` 缺省取上传文件名（去扩展名），`duration_sec` 缺省为空；未知字段忽略。

**无损修改歌曲**：`PATCH /tracks/{id}` 支持 `title`、`artist_ids`、`album_id`、`order_index`、
`duration_sec`、`tags`，全部可选，一次请求完成，**不需要删歌重传音频**，评论、收藏、播放历史、歌词
和歌曲 ID 都保持不变。语义如下：

- `artist_ids`：整体替换该曲的参与艺人（至少一位，重复自动去重，任一项不存在返回 `400`）。
- `tags`：整体替换该曲的标签；显式 `null` 或空数组清空。分隔符规则与专辑标签一致
  （`,` `，` `、` 空白均可，最多 20 个、每项 64 字符）。
- `album_id`：换专辑。仅管理员可操作；目标专辑不存在返回 `404`，私有专辑也可被管理员操作。
  换专辑后原专辑顺序自动压实，空专辑保留不删。
- `order_index`：在目标专辑内的新位置（0 起）。不传时，换专辑追加到末尾，不换则保持原位。
- `duration_sec`：手动修正时长，显式 `null` 清空。
- 只换专辑而不传 `artist_ids` 时，该曲原有艺人会并入新专辑的艺人集合，避免合作艺人丢失。
- 不传的字段一律不动；响应返回更新后的 `TrackWithAlbum`（含新专辑信息）。

**更换音源**：`POST /tracks/{id}/audio` 用 `multipart/form-data` 上传新音频（`file` 必填，
`duration_sec` 可选），只替换 `audio_url`、`file_size`、`file_md5`、`duration_sec`，
歌曲 ID、标题、艺人、顺序、歌词、评论、收藏与播放历史全部保持不变，响应同样是 `TrackWithAlbum`。

- 权限与新建上传一致：仅 `admin` / `root` 可以更换音源。
- 格式、大小、文件头校验和 MD5 查重沿用上传接口；新音频与其它可见歌曲重复返回 `409`，
  与本曲当前文件相同则允许重传。
- 不传 `duration_sec` 时清空时长（由播放历史上报补写）；传入时按新音频时长写入。
- 事务提交成功后，旧 `/media/...` 音频在**没有其它歌曲引用**、且归属校验通过时被删除；
  外部 `http(s)` 链接与仍被共享的文件不动。任一步失败都会删掉本次刚落盘的新文件，不会留下半换状态。

**参与艺人**：`artist_ids` 是必填的艺人 ID 列表（至少一位），顺序即展示顺序，重复 ID 自动去重；
任一项不存在返回 `400`。上传接口通过重复表单字段传值（`artist_ids=1&artist_ids=2`），
JSON 接口直接传数组。歌曲与艺人是独立关联表（`track_artists`），不占用专辑的 `artist_id`：
专辑的主艺人仍由 `albums.artist_id` 表示，歌曲的其余艺人只挂在歌曲上，
同时会自动并入专辑艺人（`album_artists`），确保合作艺人主页能看到这张专辑。

**按艺人筛选**：`GET /tracks?artist_id=X` 只命中 `track_artists` 中关联了艺人 X 的歌曲
（`t.id IN (SELECT track_id FROM track_artists WHERE artist_id = X)`），不按专辑主艺人推导。
`q` 默认按匹配率分层检索，覆盖歌曲名、专辑名、专辑标签、歌曲标签与歌曲关联的艺人名
（`exact` / `contains` 模式还会匹配专辑主艺人）；标题达标优先，其余按标签等字段的
匹配率排序，最高匹配率低于 10% 的直接丢弃。
显式传 `field=tag` 时匹配「歌曲自身标签 ∪ 所属专辑标签」。

**上传限制**：音频 `mp3/flac/wav/m4a/aac/ogg/opus`，单个最大 **1GB**。
`order_index` 缺省追加到末尾；显式指定时在该位置插入，其余歌曲顺序自动后移/压实。

**MD5 去重**：上传接口会在服务端计算文件 MD5 并写入 `Track.file_md5`。
如果同一 MD5 已存在，上传返回 `409`（消息包含已有歌曲 ID）；导入工具应先用
`GET /tracks?md5=<md5>` 查询并复用已有歌曲。`/tracks` 的 `md5` 参数为精确匹配。
历史歌曲若没有 `file_md5`，可运行一次 `python run.py --backfill-md5 --init-only` 补算。
更换音源时同样按 MD5 查重，但排除该曲自身，因此重传同一个文件不会报 `409`。

**上传权限**：`/albums/{id}/tracks/upload`、`/tracks/{id}/audio` 与 `/files/upload?kind=audio|cover`
仅 `admin` / `root` 可调用；普通用户只能上传自己的头像（`kind=avatar`）。外部音频地址同样只允许管理员添加。

---

## 6. 统一搜索 `/search`

一个入口跨对象搜索，`scope` 决定返回哪种对象；各参数都可以留空，留空即走对应默认。
该接口只接收下表的查询参数，不接受 `/tracks`、`/albums` 的 `album_id`、`artist_id`、`md5`、`tag` 等列表过滤参数。

| 参数 | 取值 | 留空时 |
|---|---|---|
| `q` | 任意关键词 | 不做关键字过滤，按排序返回全部 |
| `scope` | `track` / `album` / `artist` | `track` |
| `field` | 见下表 | 该对象的默认字段集合 |
| `match` | `fuzzy` / `exact` / `contains` | `fuzzy` |
| `sort` | 与对应列表接口一致 | 各对象的默认排序 |
| `page` `page_size` | 同通用约定 | `1` / `20` |

`field` 允许值按 `scope` 区分，传错返回 `422`（`query.field`）：

| scope | field | 实际比较的列 |
|---|---|---|
| `track` | `title` | `tracks.title` |
| `track` | `tag` | `track_tags.name` ∪ 所属专辑的 `album_tags.name` |
| `album` | `title` | `albums.title` |
| `album` | `description` | `albums.description` |
| `album` | `tag` | `album_tags.name` |
| `artist` | `name` | `artists.name` |
| `artist` | `bio` | `artists.bio` |

`match` 的三种语义：

- `exact`：字段值必须**完全等于**关键字（`COLLATE NOCASE`，不区分大小写）。
- `contains`：字段值必须**包含**关键字，纯子串比较，不分词、不做同义词扩展；
  `%` 与 `_` 按字面量处理（服务端转义）。
- `fuzzy`：默认。**按匹配率分层**，不是单一子串比较：
  - 查询先切词：空格/标点分段，汉字与拉丁字母交界再切；中文段拆二元组，
    拉丁词只保留整词（`comic girls` → `comic` / `girls`，不拆成字母对）。
  - 匹配率 = 命中字符数 ÷ 查询有效字符数。只有整词出现在字段里，该词的字符才计入命中，
    长文本不能靠散落字母凑满。标题单独算「标题率」，其余字段（标签、简介、
    专辑名、艺人名）合并算「次要率」。标签 `comic` + `girls` 对 `comic girls`
    的次要率为 100%；标题 `Genshin Impact - The Shimmering Voyage...` 的标题率为 0。
  - 分层：标题率 ≥ **60%** 进第一梯队；否则次要率 ≥ **50%** 进第二梯队；
    两项都没达标但最高率 ≥ **10%** 进第三梯队（低匹配，排最后）；
    最高率 < 10% 或一个字符都没命中 → 丢弃。
  - 结果按「梯队 → 匹配率降序 → id 倒序」返回，`sort` 在 fuzzy 下不生效。
  - 全部被丢弃时返回**空页**，不会退回默认列表。

`exact` / `contains` 都不区分大小写（ASCII；中文本身无大小写），与 SQLite `LIKE` 的默认行为一致。
这两者不受上述宽松逻辑影响，仍然严格匹配、零命中就是零条。

**歌曲标签继承专辑标签**：`scope=track` 的 `field=tag` 不是只看 `track_tags`，
而是「歌曲自身标签 ∪ 所属专辑标签」。三种 `match` 都生效，给专辑打标签后立即能被歌曲搜到，
不需要给每首歌重复写一遍；fuzzy 的次要率把这部分标签一并计入，与歌曲自身标签同权。

`field` 留空时的默认字段集合（第一个是标题，其余合并为次要字段）：

- `track`：歌曲名（标题）、专辑名、专辑标签、歌曲标签、歌曲艺人；严格模式（`exact` / `contains`）额外匹配专辑主艺人；
- `album`：专辑标题（标题）、简介、专辑主艺人、专辑标签；
- `artist`：艺人名（标题）、简介。

返回体与对应列表接口一致，`data` 是分页对象：

- `scope=track` → `{ items: TrackWithAlbum[], total, page, page_size, total_pages }`
- `scope=album` → 同上，`items` 为专辑对象
- `scope=artist` → 同上，`items` 为艺人对象

```
GET /api/v1/search?q=周杰伦
GET /api/v1/search?q=潮汐来信&scope=track&field=title&match=exact
GET /api/v1/search?q=流行&scope=album&field=tag&match=contains
GET /api/v1/search?q=独立&scope=artist&field=bio
GET /api/v1/search?q=番剧第2季          # 标签集合覆盖全部字符，次要率 100%
GET /api/v1/search?q=番剧 OP 第2季     # 空格分隔的多词查询，字符集合同样覆盖
GET /api/v1/search?q=番剧&scope=track&field=tag&match=contains   # 歌曲标签 ∪ 专辑继承标签
```

`/tracks`、`/albums`、`/artists` 也接受同样的 `field` 与 `match`，与 `/search` 共用同一份
条件构造，语义完全一致；区别只是对象类型固定，并保留各自的额外过滤参数。

---

## 7. 歌词 `/tracks/{id}/lyrics`

歌词以 **LRC 文本**保存，仅接受带时间戳的格式：

```lrc
[ti:潮汐来信]
[ar:星野结衣]
[offset:+500]
[00:01.00][00:02.00]同一句歌词
[00:03.50]下一句
```

| 接口 | 方法 | 权限 | 说明 |
|---|---|---|---|
| `/tracks/{id}/lyrics` | GET | 公开 | `{track_id, lyrics, updated_at}`；无歌词时 `lyrics` 为空串（`updated_at` 为歌曲更新时间） |
| `/tracks/{id}/lyrics` | PUT | 管理员 | `{lyrics}`，非空且最多 200000 字符 / 10000 行；返回 `LyricsOut` |
| `/tracks/{id}/lyrics` | DELETE | 管理员 | 清空歌词，返回 `{deleted: true}` |

校验规则：
- 每一条非空行必须包含 `[mm:ss]` / `[mm:ss.x]` / `[mm:ss.xx]` / `[mm:ss.xxx]` 时间戳（也接受毫秒用 `:` 分隔），
  或属于元数据标签 `[ti:] [ar:] [al:] [by:] [offset:] [re:] [ve:] [au:] [length:] [tool:]`；
- 至少一行带时间戳；秒数 00–59，分钟最多 3 位，毫秒最多 3 位；
- 空歌词或超限返回 400；客户端可用 `DELETE` 清除。
- 一行可带多个时间戳，表示同一句在多个时间点出现。

App 可直接解析原始 LRC；歌词面板按时间高亮。后端不提供第三方歌词抓取。

---

## 8. 评论 `/tracks/{id}/comments`

评论挂在**歌曲**上，`parent_id` 为空是主楼，否则是一层回复；回复不能嵌套到第二层。
`GET /tracks/{id}/comments` 返回 `Page<CommentOut>`（`items` 为主楼，楼中楼在各自 `replies` 中）；`POST` 返回单个 `CommentOut`。

```json
{
  "id": 7, "track_id": 10, "parent_id": null, "content": "好听",
  "created_at": "2026-10-21T10:00:00", "author": "小明", "author_id": "uuid",
  "author_avatar": "/media/avatars/x.jpg", "source": null,
  "replies": [ { "id": 8, "track_id": 10, "parent_id": 7, "content": "同意", "replies": [] } ]
}
```

| 接口 | 方法 | 权限 | 说明 |
|---|---|---|---|
| `/tracks/{id}/comments` | GET | 公开 | `page` `page_size` `sort=recommended|time` `seed`；回复随主楼返回 |
| `/tracks/{id}/comments` | POST | 登录 | `{content, parent_id?}`；回复统一挂到主楼 |
| `/comments/{id}` | DELETE | 作者 / 管理员 | 删主楼会级联删除回复 |
| `/tracks/{id}/comments` | DELETE | 管理员 | 清空该歌曲全部评论，返回 `{deleted: n}` |

`recommended` 没有推荐算法：主楼 ID 按 `seed` 随机打乱后分页；同一次刷新翻页需复用同一个 `seed`。
`content` 去首尾空白后 1–1000 字符（超限 422）；`DELETE /comments/{id}` 返回 `{deleted: id}`，
`DELETE /tracks/{id}/comments` 返回 `{deleted: 数量}`。

---

## 9. 收藏 `/favorites` 与列表 `/favorite-lists`

收藏针对**歌曲**，且必须归属至少一个用户自建列表；同一首歌可属于多个列表。

### 9.1 收藏列表

| 接口 | 方法 | 说明 |
|---|---|---|
| `/favorite-lists` | GET | 我的列表，含每个列表可见收藏数 `count`；按 `position` 升序（用户自定义顺序） |
| `/favorite-lists` | POST | `{name}`，同名 409；新列表排在最后 |
| `/favorite-lists/order` | PUT | `{list_ids:[...]}` 调整列表顺序；必须包含当前账号全部列表 id，按下标写入 `position` |
| `/favorite-lists/{id}` | PATCH | `{name}` 重命名 |
| `/favorite-lists/{id}` | DELETE | 删除列表；不再属于任何列表的收藏随之删除 |
| `/favorite-lists/{id}/order` | PUT | `{track_ids:[...]}` 调整列表内歌曲顺序；必须包含该列表当前全部可见歌曲 id |

### 9.2 收藏

| 接口 | 方法 | 说明 |
|---|---|---|
| `/favorites` | GET | `page` `page_size` `list_id?`；不传 `list_id` 时按 `collected_at`（空则创建时间）倒序；传 `list_id` 时按 `favorite_items.position` 升序（新加入的歌曲取 `min-1`，始终排第 1 项） |
| `/favorites` | POST | `{track_id, list_ids:[...], collected_at?}`；`list_ids` 至少一个；新加入的歌曲排在该列表第 1 项 |
| `/favorites/{track_id}` | PATCH | `{list_ids?, collected_at?}`；`list_ids` 整体替换；只补列表时不传 `collected_at`，不会改变原列表顺序 |
| `/favorites/{track_id}` | DELETE | 取消收藏 |
| `/favorites/check/{track_id}` | GET | 单曲是否已收藏 |
| `/favorites/check-batch` | GET | `track_ids=1,2,3`（最多 200 个），返回 `FavoriteCheck[]` |

收藏对象：

```json
{ "id": 1, "track_id": 10, "created_at": "...", "collected_at": "...",
  "list_ids": [1, 2], "track": { "id": 10, "title": "...", "album": { "artist": { } } } }
```

`check-batch` 返回：

```json
[ { "track_id": 10, "favorited": true, "list_ids": [1], "collected_at": "..." } ]
```

私有专辑中的歌曲不会出现在其他人的收藏列表/计数/批量检查中。

---

## 10. 播放历史 `/history`

按 `(用户, 歌曲)` 记录进度；本节接口全部需要登录。

| 接口 | 方法 | 说明 |
|---|---|---|
| `/history` | GET | `page` `page_size`；按 `updated_at` 倒序；每条含 `track`（专辑/艺人） |
| `/history/track/{track_id}` | GET | 某首歌的播放记录，无记录时 `data: null` |
| `/history/album/{album_id}/last` | GET | 该专辑最近一条记录，用于“继续播放” |
| `/history` | POST | `{track_id, progress_sec?, duration_sec?, completed?}`；同一用户+歌曲更新 |
| `/history/{history_id}` | DELETE | 删除一条 |
| `/history/album/{album_id}` | DELETE | 清除某专辑下的历史 |
| `/history` | DELETE | 清空全部历史 |

`completed` 不传时，时长 >0 且进度 ≥95% 自动标记完成；`duration_sec` 取本次与历史记录中的较大值。
只有管理员上报且歌曲时长为空时，才会把本次 `duration_sec`（上限 24 小时）补写进
`Track.duration_sec`。私有专辑中的历史不会出现在其他人的历史列表。

---

## 11. 文件 `/files`

### 11.1 上传

`POST /files/upload` · 登录（`avatar`）/ 管理员（`cover`、`audio`）· `multipart/form-data`

| 参数 | 位置 | 说明 |
|---|---|---|
| kind | query | `cover`（默认）/ `avatar` / `audio` |
| file | form | 文件本体 |

限制：
- 图片 `jpg/jpeg/png/webp/gif/bmp`，≤10MB；
- 音频 `mp3/flac/wav/m4a/aac/ogg/opus`，≤1GB；
- 随机 UUID 文件名，按类型分目录存储；
- `kind=avatar` 所有登录用户可上传（用于自己的头像）；`kind=cover`（默认）与 `kind=audio` 仅 `admin` / `root` 可上传。

```json
{ "url": "/media/audio/9f2c....wav", "filename": "9f2c....wav",
  "size": 264644, "content_type": "audio/wav", "kind": "audio",
  "md5": "d83a7748ec0557d843d1903a36b6cc06" }
```

所有上传都会返回 `md5`；歌曲上传接口会用它做重复检测（409）。

---

## 12. 系统

### 12.1 健康检查

`GET /health` · 公开（`allow_guest=false` 时需登录）· **根路径，不在 `/api/v1` 下**

进程存活探针。公开响应只返回 `status`；携带管理员令牌或以 `--debug` 启动时，
才附带版本与曲库规模。`allow_guest=false` 时未带有效令牌返回 `401`。

公开响应：

```json
{ "code": 0, "message": "ok", "data": { "status": "running" } }
```

管理员 / debug 响应：

```json
{ "code": 0, "message": "ok",
  "data": { "status": "running", "version": "2.14.0", "debug": false,
            "stats": { "artists": 6, "albums": 8, "tracks": 39, "users": 1 } } }
```

| 字段 | 类型 | 说明 |
|---|---|---|
| `status` | string | 固定 `"running"`。请求能被处理就是这个值，不代表数据库之外的东西也正常 |
| `version` | string | 服务端版本，仅管理员 / debug 可见 |
| `debug` | bool | 是否以 `--debug` 启动，仅管理员 / debug 可见 |
| `stats` | object | `artists` / `albums` / `tracks` / `users` 四张表的行数，仅管理员 / debug 可见 |

以下行为此前文档没有写清，容易误判：

- **认证随 `allow_guest` 变化**：`allow_guest=true` 时不带 `Authorization` 也能访问；
  `allow_guest=false` 时所有非登录接口（包括本接口）都要求 Bearer 令牌，否则返回 `401`；
- **`/api/v1/health` 返回 404**（`allow_guest=false` 且未带令牌时先被门禁拦下返回 `401`）：
  它和业务接口不是同一个前缀，客户端不要拼 Base URL；
- **数据库读不出来时不报 5xx**：管理员 / debug 模式下任一统计查询失败，`stats` 退化成 `{}`，
  `status` 仍是 `"running"`，HTTP 仍是 200。监控要以 `stats` 是否为空来判断，不能只看状态码；
- 只证明「进程能响应 + 数据库可读」，不检查磁盘空间、媒体目录与外部依赖；
- 管理员 / debug 模式每次都实时执行四条 `COUNT(*)`，曲库很大时会有额外开销，探针间隔不要太短。

### 12.2 静态媒体与签名链接

`GET /media/{path}?exp=<unix>&sig=<hmac>` · **根路径**

封面、头像、音频文件。支持 `Range` 请求（`206 Partial Content`），音频可拖动/断点续传。
越界 `Range` 返回 `416`，带 `Content-Range: bytes */总长` 和统一信封的 JSON body。

- `allow_guest=true` 时媒体仍需通过资源可见性校验：音频与专辑封面跟随所属专辑（私有专辑
  对无权限者返回 `404`），艺人封面与用户头像公开，尚未挂到内容上的上传文件仅上传者与管理员可见。
- `allow_guest=false` 时媒体只接受带 `exp` / `sig` 的短期签名链接：`exp` 过期返回 `403`，
  签名不匹配返回 `403`；不再接受仅凭 `Authorization: Bearer` 直连，缺少 `exp` / `sig` 返回 `401`。
- `sig` 是对「路径 + 过期时间」的 HMAC-SHA256（密钥来自 `MUSIC_SERVER_SECRET_KEY` 或 `data/secret.key`），
  绑定路径与 `exp`，不能跨文件复用。

**换取签名链接**（两个接口都在 `/api/v1` 下，响应里的 `url` 为相对后端根路径的地址）

| 接口 | 方法 | 权限 | body | 有效期 |
|---|---|---|---|---|
| `/tracks/{id}/audio-link` | POST | 按全局门禁 + 歌曲可见性（遵循所属专辑公开/私有规则） | 无 | 歌曲 `duration_sec` 向上取整 + 5 分钟；时长缺失或 ≤0 时为 600 秒 |
| `/media/link` | POST | 按全局门禁 + 媒体资源可见性 | `{"path": "/media/..."}` | 固定 600 秒（10 分钟） |

- `audio-link`：歌曲不存在、所属专辑不可见或 `audio_url` 为空返回 `404`；`audio_url` 为外部 `http(s)`
  地址时原样返回（`expires_in: 0`），不经过本服务签名。私有专辑中的歌曲对无权限者与不存在一致。
- `media/link`：`path` 必须是以 `/media/` 开头的相对路径，且不得包含 `..`、`?`、`#`，否则返回 `422`（`body.path`）；
  路径对应资源不可见或不存在返回 `404`。
- 两者成功响应：

```json
{ "code": 0, "message": "ok", "data": { "url": "/media/...?exp=1766000000&sig=...", "expires_in": 600 } }
```

链接过期后客户端需重新调用对应接口换取；`allow_guest=false` 时这两个接口本身也要 Bearer 令牌。

### 12.3 媒体资源清理（仅管理员）

`/media/orphans` 检测并清理没有内容引用的媒体资源（磁盘文件与 `media_files` 登记行）。
被内容引用的媒体指被以下任一字段使用的 `/media/...` 路径：`users.avatar_url`、`artists.cover_url`、
`albums.cover_url`、`tracks.audio_url`。

| 接口 | 方法 | 权限 | 说明 |
|---|---|---|---|
| `/media/orphans` | GET | 管理员 | 扫描并返回空引用资源列表，不修改任何文件 |
| `/media/orphans` | DELETE | 管理员 | 删除全部空引用资源，返回清理结果 |

`GET /media/orphans` 响应：

```json
{
  "items": [
    { "url": "/media/covers/ab12.jpg", "kind": "cover", "size": 12345, "exists": true, "registered": true },
    { "url": "/media/avatars/cd34.png", "kind": "avatar", "size": 0, "exists": false, "registered": true }
  ],
  "total": 2,
  "total_size": 12345,
  "dangling": ["/media/audio/missing.mp3"]
}
```

- `exists`：磁盘上是否存在该文件；`registered`：`media_files` 表中是否有登记行；
- 磁盘存在但无任何内容引用，或登记行指向无引用 / 缺失文件，都归入 `items`；
- `total_size` 为 `items` 中实际存在文件的大小总和；
- `dangling` 为被内容引用但磁盘文件缺失的路径，仅报告，不参与清理。

`DELETE /media/orphans` 响应：

```json
{ "deleted_files": 1, "deleted_records": 1, "freed_bytes": 12345, "failed": [] }
```

- 只删除无内容引用的文件与登记行；`failed` 中为清理失败的 `{ "url", "message" }`；
- 替换封面 / 头像 / 音源或删除内容时，旧文件也仅在没有任何内容引用时才会被删除（共享资源保留）。

### 12.4 接口说明页

`GET /docs` · **根路径** · `text/html; charset=utf-8`

默认开启的简单说明页；启动时传 `--no-docs` 或设置 `MUSIC_SERVER_ENABLE_DOCS=false` 则关闭（返回 `404`）。
`allow_guest=false` 时访问 `/docs` 也需要有效 Bearer 令牌，否则返回 `401`。

---

## 13. 数据模型速查

| 模型 | 关键字段 |
|---|---|
| User | `id`（内部自增主键）`uuid`（对外 API 的 `id`）`username` `nickname` `avatar_url` `bio` `role`(user/admin/root) `is_active` `last_login_at` `last_login_ip` |
| Artist | `id` `name`(唯一) `cover_url` `bio` |
| Album | `id` `artist_id` `title` `cover_url` `description`(简介，酷狗导入默认 `kugouid<ID>`) `album_type` `release_date` `release_year` `score` `view_count` `is_public`；标签在 `album_tags` |
| Track | `id` `album_id` `title` `order_index` `audio_url` `file_size` `file_md5` `duration_sec` `lyrics`(LRC)；标签在 `track_tags` |
| TrackArtist | `id` `track_id` `artist_id` `position`（`track_id + artist_id` 唯一）；歌曲的参与艺人 |
| AlbumArtist | `id` `album_id` `artist_id` `position`（`album_id + artist_id` 唯一）；专辑的参与艺人 |
| AlbumTag | `id` `album_id` `name`（`album_id + name` 唯一） |
| TrackTag | `id` `track_id` `name`（`track_id + name` 唯一） |
| Comment | `id` `track_id` `user_id` `parent_id` `content` `author_name` `author_avatar` `source` `source_id` |
| Favorite | `id` `user_id` `track_id`（`user_id + track_id` 唯一）`collected_at` |
| FavoriteList | `id` `user_id` `name`（`user_id + name` 唯一）`position` |
| FavoriteItem | `id` `list_id` `favorite_id` `position`（`list_id + favorite_id` 唯一） |
| ListenHistory | `id` `user_id` `track_id`（`user_id + track_id` 唯一）`progress_sec` `duration_sec` `completed` |
| MediaFile | `id` `url`(唯一) `kind` `size` `uploader_id` |
| RefreshToken | `id` `user_id` `token_hash`(唯一) `expires_at` `revoked_at` `replaced_by` `user_agent` `ip` |

---

## 14. 实现说明（Rust 版）

- 单二进制部署：`guobeng-music-server`（Windows 为 `.exe`）+ `config.json` + `data/` 即可运行，
  不依赖 Python；后两者默认位于二进制所在目录，与工作目录无关。
- 数据库为全新 SQLite（`data/music.db`），不读取旧 Python 库；媒体目录仍为
  `data/media/{covers,avatars,audio}`。
- 首次启动创建 root 超级管理员，随机密码写入 `data/root_password.txt` 并打印到终端；
  root 不受登录来源限制，建议另建 `admin` 账户日常使用；账户管理接口仅 root 可用，
  管理员只负责内容管理并同样受配置文件开关约束。
- 多艺人：`track_artists` / `album_artists` 是唯一事实来源；新建专辑会把主艺人写入
  `album_artists`，上传歌曲时合作艺人会自动并入专辑艺人。
- 配置文件 `config.json`（二进制所在目录，可用 `--base-dir` 覆盖）：
  ```json
  {
    "allow_registration": true,
    "allow_guest": true,
    "backend_port": 8000,
    "host": "127.0.0.1",
    "host_ipv6": "::1"
  }
  ```
  - 业务开关（`allow_registration`、`allow_guest`）修改后立即生效；`admin` 与 `user` 一样受
    `allow_registration` 约束，只有 `root`（带 root 令牌调用 `/auth/register`）可越过；
    旧版配置中的 `allow_user_audio_upload`、`admin_only_create` 已废弃，程序不读取也不修改这两项；
  - 内容管理（艺人 / 专辑 / 歌曲 / 上传 / 换源 / 歌词）固定只允许 `admin` 与 `root`，不再有
    “普通用户上传音频”开关；
  - `allow_guest` 没有角色豁免：`root` 也需要携带有效令牌，区别只是 root 本身就拥有可用令牌；
  - `allow_guest=false`：除 `/api/v1/auth/login`、`/register`、`/refresh` 外全部请求要求
    `Authorization: Bearer <token>`，包括 `/media/*`、`/health`、`/docs`；未带令牌返回 401。
    `/media/*` 只接受带 `exp`/`sig` 的短期签名链接，由 `POST /api/v1/tracks/{id}/audio-link`
    与 `POST /api/v1/media/link` 换取（详见 12.2）。
  - 跨域默认拒绝所有 Origin；仅 `MUSIC_SERVER_CORS_ORIGINS`（逗号分隔）列出的 Origin 会被放行，
    填 `*` 表示全部放行。
  - `/docs` 默认开启；`--no-docs` 强制关闭，`MUSIC_SERVER_ENABLE_DOCS=false` 也可关闭（仅在未传 `--no-docs` 时读取该环境变量）。
  - 端口与监听地址只在启动时读取；
    端口优先级：`--port` > `MUSIC_SERVER_PORT` > 本文件 > 8000；
    IPv4 地址优先级：`--host` > `MUSIC_SERVER_HOST` > 本文件 > `127.0.0.1`；
    IPv6 地址优先级：`--host-ipv6` > `MUSIC_SERVER_HOST_IPV6` > 本文件 > `::1`；
  - `host` 与 `host_ipv6` 同时监听。对外双栈填 `0.0.0.0` 与 `::`；
    任一地址为空字符串则关闭对应地址族，但不能两个都空；
  - 缺键时按默认值补写回文件，已有值不动。
- 环境变量：`MUSIC_SERVER_HOST`、`MUSIC_SERVER_HOST_IPV6`、`MUSIC_SERVER_PORT`、`MUSIC_SERVER_SECRET_KEY`、
  `MUSIC_SERVER_CORS_ORIGINS`、`MUSIC_SERVER_DEBUG`、
  `MUSIC_SERVER_DATA_DIR`、`MUSIC_SERVER_ENABLE_DOCS`。
