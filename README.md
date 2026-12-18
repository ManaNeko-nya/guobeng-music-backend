<p align="center">
  <img src="assets/icon.png" alt="Guobeng Music Server" width="200">
</p>

<p align="center">
  图标原画 <a href="https://www.pixiv.net/artworks/110598995">無题</a>（pixiv）· 角色 <b>散兵</b>（《原神》）<br>
  角色版权归米哈游所有。项目名取自散兵的真名「<b>雷电国崩</b>」——<code>guobeng</code> 就是「国崩」的拼音
</p>

> **AI 屑作警告！讨厌 AI 的立即退出（？）**
>
> **本项目全由 AI 管理。** 代码、文档、构建脚本与仓库配置都由 AI 代理生成并维护，人工只负责提需求与验收。

# Guobeng Music Server

<p align="center">
  <b>简体中文</b> · <a href="README.en.md">English</a>
</p>

---

个人音乐库的**后端服务**。用 Rust 写成，编译产物是一个可执行文件，跑起来就是一套 JSON API。

它把「艺人 → 专辑 → 歌曲」三级结构、LRC 歌词、收藏列表、评论、播放历史与账户体系
整理成一份干净的 REST 契约。前端（网页 / 安卓 / 桌面 / 命令行）只面对 JSON 和静态媒体，
不需要知道数据库长什么样、文件存在哪。

- **技术栈**：Rust · axum · SQLite（单文件数据库）
- **契约**：`/api/v1`，JSON 响应统一 `{ code, message, data }`
- **部署**：一个二进制 + 一个 `config.json`，不需要 Python / Node / JVM / 外部数据库

## 主要功能

**曲库管理**

- 艺人、专辑、歌曲三级 CRUD，专辑与歌曲都带封面、简介等元数据
- **多艺人**：一首歌可挂多位艺人，按录入顺序展示；合作艺人会自动并入专辑艺人页，不会出现「合作曲在原唱主页看不到」的问题
- **专辑可见性**：公开 / 私有。私有专辑对非所有者表现为 **404**（不是 403，不泄漏存在性），歌曲、歌词、评论、收藏、历史全部继承该规则
- **音频上传**：服务端计算文件 MD5，重复上传直接 409 并告知已有歌曲 ID；单文件上限 1GB，支持 mp3 / flac / wav / m4a / aac / ogg / opus
- **歌曲排序**：拖拽重排，服务端自动压实 `order_index`，不会留空洞
- **外部音频**：也可以只存一个 `http(s)` 地址，不占服务器空间
- **专辑简介与来源标记**：简介可编辑；从酷狗等平台导入时写成 `kugouid<ID>`，模糊搜索覆盖简介，导入工具据此查重，无需单独字段

**播放**

- `/media` 支持 **Range（206）** 与 HEAD，拖动进度条、断点续播、边下边播都可以
- 播放历史上报：记录进度、实际时长、是否听完（≥95% 自动标记完成），支持「继续播放这张专辑」

**歌词**

- LRC 文本存储，写入时校验时间戳格式，格式不对直接 400
- 支持一行多时间戳、`[ti:] [ar:] [al:] [by:] [offset:]` 标签
- 后端不抓第三方歌词，只存你给的那一份

**评论与收藏**

- 评论挂在歌曲上：主楼 + 一层回复，不允许多层嵌套
- 收藏必须归属自建列表，一首歌可同时属于多个列表；列表顺序、列表内歌曲顺序都能自定义
- **批量收藏检查**：一次查询最多 200 首，列表页一个请求就能把红心点亮

**账户与安全**

- 注册 / 登录 / 刷新 / 登出 / 修改密码
- access token 为 30 分钟 JWT；refresh token 7 天、**每次刷新都轮换**，服务端只存 SHA-256 摘要
- 修改密码会让该用户全部 refresh token 立刻失效
- `root` 与普通账户一样可从任意地址登录；**强烈建议另建一个 admin 账户日常使用**，不要长期使用 root
- 登录限流：同一 IP + 账号，5 分钟内失败 8 次锁定 5 分钟
- 角色分 `user` / `admin` / `root`，越权访问返回 403
- 密码用 PBKDF2-HMAC-SHA256、600,000 轮、16 字节随机盐；哈希串自带算法与轮数，改参数后旧密码仍可登录，并在下次登录成功时自动重哈希

**运维**

- `config.json` 缺键时按默认值补写回文件，用户能看到全部可配置项
- `allow_registration`、`allow_user_audio_upload`、`allow_guest` **热加载**，改完即时生效不用重启
- `allow_guest=false` 时除登录/注册/刷新外全部接口（含 `/media` 媒体、`/health`、`/docs`）都要求令牌
- 默认不信任任何跨域 Origin；需放行网页调用时用 `MUSIC_SERVER_CORS_ORIGINS` 列白名单（逗号分隔）
- `/health` 健康检查（根路径，不在 `/api/v1` 下）：公开只回 `status`，版本与统计需管理员令牌或 debug 模式；`/docs` 是契约入口，完整契约见 `docs/API.md`

## 优势与定位

**它的竞争力不是「功能比 Navidrome 多」——事实是更少；而是把一套自托管音乐服务需要的全部能力，
压进了一个静态二进制和一份说得清楚的契约里。**

### 一个文件、零依赖、手机可跑

| 维度 | Guobeng Music Server | Navidrome |
|---|---|---|
| 交付物 | **一个可执行文件** | 二进制 + 前端静态资源 + ffmpeg |
| 外部依赖 | **无**（不要 Python / Node / JVM / 外部数据库 / 容器） | ffmpeg 子进程（转码） |
| 部署形态 | 放进目录就能跑，Android + Termux 直接可用 | 惯例是 Docker；Android 上需 proot / root |
| 静态链接 | Linux 产物 musl 全静态，目标机不用装库 | 依赖目标机的 glibc 生态 |
| 冷启动 | 只建库、连 SQLite，没有扫描阶段 | 启动与增量扫描目录，库越大越慢 |
| 转码 | 不提供，原文件直出 | ffmpeg 实时转码 |

这在手机上不是「优化」，是「可行性」：一台手机同时跑音乐服和别的服务时，容器运行时是常驻开销，
ffmpeg 一旦触发就是 CPU 峰值与发热的主要来源。这套库 99% 是 mp3、平均码率约 128 kbps，
原文件直出本来就是最优解——省下的不是性能，是运维面。

### 契约和权限的硬边界

- **422 精确到字段**：`data.errors: [{ field, message }]` 可直接映射表单项
- **404 不泄漏存在性**：私有专辑对非所有者等于不存在，歌曲、歌词、评论、收藏、历史全链路继承
- **416 按 RFC**：越界 Range 返回 `Content-Range: bytes */总长`，客户端不用猜
- **401 与 403 分工**：401 才是掉线，403 是权限问题，客户端不会因为一次 403 就清登录态
- **分页契约固定**：`page_size` 1–100，越界直接 422，不静默截断

### 在手机上的实测

部署在 Android + Termux，库规模 752 专辑 / 2,615 首歌：

```
8 并发 × 4 轮共 32 请求：32/32 成功，p50 44 ms / p90 56 ms / max 64 ms，178.7 req/s
深分页第 250 页 29 ms（无退化） · 100 首歌联表 119 ms · 搜索 44 ms
音频 Range 返回 206 + Content-Range · 全量下载的字节 MD5 与库内 file_md5 一致
```

结论很明确：万级曲库、单用户、手机硬件，SQLite + 单进程 axum 够用，不需要缓存层或外部依赖。
**目标规模就定在万级曲库以内**；再往上，模糊搜索与深分页需要换实现。

### 与 Navidrome：不是更好，是更薄

| 维度 | Guobeng Music Server | Navidrome |
|---|---|---|
| 产品形态 | **只有后端契约**，前端完全自控 | 完整产品，自带 Web UI |
| 协议 | 自有 REST `/api/v1` | Subsonic / OpenSubsonic |
| 客户端生态 | 只服务自写客户端（简音已同时支持两种后端） | 现成几十个 App 直接可用 |
| 数据真相 | **库是真相，文件是附件** | 文件是真相，库是索引 |
| 入库方式 | HTTP API 写入，元数据走 API | 扫描目录，读内嵌标签 |

这两个不是竞品，是两种取向。Navidrome 追求「装完就能用」，本项目追求「每个字节和每条规则都在你手里」。
选择它的代价是失去现成生态，红利是零依赖、零运维、零妥协；而这个代价已经由客户端侧消化——
简音同时实现自有契约与 Subsonic 两种后端，用「一个 App 支持两种后端」把「没有生态」变成「不需要生态」。

### 刻意不做的事，以及代价

| 取舍 | 代价 |
|---|---|
| 不转码 | 移动网络下的流量与首播延迟由客户端承担；库内 99% 是 mp3 128 kbps，直出更省 |
| 不做 Subsonic 兼容 | 失去现成 App 生态，由自写客户端补上 |
| 无 scrobble / 分享链接 / 多曲库 | 属于产品层能力，与「后端只管数据与权限」的定位一致 |
| 无内置播放器 | 与客户端完全解耦，播放体验由客户端定义 |
| 扫描目录 | 入库走 HTTP API，元数据由调用方负责，换来「库是真相」 |

这些不是没做完，是边界：每多一项，前端能拿到的自由度就少一分。
项目本身只做两件事：**把数据与权限管好，把接口说清楚**。

## 设计思路

**契约是产品，代码是实现。**
对外只暴露 `dto.rs` 定义的形状，数据库行长什么样（`models.rs`）不对外泄漏。
改表结构不该让前端跟着改，这是分层的意义。

**错误也走同一套结构。**
业务接口使用 `{ code, message, data }`；`code` 直接用 HTTP 状态码，成功为 0。
结构校验失败（缺字段、`page_size=101`）返回 422，并给出 `data.errors: [{field, message}]`，
前端可以直接把 `field` 映射到表单项，不用猜是哪一项错了。

**权限集中判定，不散落在 handler 里。**
「私有专辑对非所有者等于不存在」这条规则写在 `services.rs` 一处，
歌曲、歌词、评论、收藏、历史都复用它。规则只有一份，就不会出现某个接口忘了加过滤。

**事务边界在路由层。**
`services.rs` 只负责改对象，不 commit；什么时候提交由路由决定。这样一次请求要么整体成功，
要么整体回滚，不会留下半条数据。

**查询拼装在仓库层。**
`repo.rs` 提供统一的 SELECT 片段，`sqlutil.rs` 统一占位符生成，
避免同一个联表查询在十几个地方各写一遍、改字段时漏改一处。

## 代码结构

```
guobeng-music-server/
├── Cargo.toml
├── src/
│   ├── main.rs            # 启动、root 引导、中间件、路由装配
│   ├── settings.rs        # 进程级配置：命令行 / 环境变量 / config.json
│   ├── runtime_config.rs  # allow_* 开关热加载
│   ├── db.rs              # SQLite 连接池与建表
│   ├── models.rs          # 数据库行（内部）
│   ├── dto.rs             # 对外序列化结构（契约）
│   ├── payload.rs         # 请求体与字段校验
│   ├── extract.rs         # 鉴权提取器、分页、JSON 错误信封
│   ├── services.rs        # 可见性、权限、顺序、艺人关联
│   ├── hydrate.rs         # 批量装配嵌套 DTO（避免 N+1）
│   ├── repo.rs            # 统一 SELECT 片段
│   ├── sqlutil.rs         # IN 占位符生成
│   ├── security.rs        # PBKDF2、JWT、refresh token、登录限流
│   ├── media.rs           # 上传校验与落盘
│   ├── lyrics.rs          # LRC 校验
│   ├── timeutil.rs        # 时间格式
│   ├── error.rs           # 错误类型到信封的映射
│   ├── state.rs           # 跨请求共享状态
│   └── routes/            # 11 个路由模块 + mod.rs
│       ├── auth.rs  users.rs  artists.rs  albums.rs  tracks.rs
│       ├── comments.rs  favorites.rs  history.rs
│       └── files.rs  media.rs  health.rs  mod.rs
├── assets/icon.png        # 项目图标（版权归原作者，见文末）
├── docs/API.md            # 接口契约（前端必读）
└── .github/workflows/     # 云端构建：Windows x64 / Linux x64 / Linux arm64
```

## 构建与运行

需要 Rust 工具链（1.80+）。

```bash
cargo build --release

./target/release/guobeng-music-server                    # 默认 127.0.0.1 + [::1]:8000，数据存 ./data
./target/release/guobeng-music-server --host 0.0.0.0 --host-ipv6 ::  # 对外监听双栈
./target/release/guobeng-music-server --host-ipv6 ""     # 只监听 IPv4
./target/release/guobeng-music-server --port 9000
./target/release/guobeng-music-server --base-dir D:/music --data-dir D:/music/data
./target/release/guobeng-music-server --init-only        # 只建库、创建 root 后退出
```

也可以双击 `build_user.bat`，它会询问目标平台（Windows / Linux / macOS）与架构（x86_64 / arm64），
缺交叉工具链时会直接告诉你缺什么。

首次启动会创建 `data/music.db` 与 root 账户，随机密码写入 `data/root_password.txt` 并打印到终端。
root 不受登录来源限制；建议另建 admin 账户，不要长期使用 root。

**云端构建**：`.github/workflows/build.yml` 在 GitHub 的机器上产出三个平台的可执行文件，
本地不需要装任何交叉工具链。触发方式：Actions → build → Run workflow，或推一个 `v*` 标签。

| 产物 | 平台 | 说明 |
|---|---|---|
| `guobeng-music-server-windows-x86_64.exe` | Windows x64 | 静态链接 C 运行库，不需要装 VCRUNTIME |
| `guobeng-music-server-linux-x86_64` | Linux x64 | musl 完全静态，不依赖目标机 glibc |
| `guobeng-music-server-linux-arm64` | Linux arm64 | 同上，交叉编译产出 |

两个 Linux 产物是完全静态的：CentOS 7、Ubuntu 18.04、Alpine、Android 的 Termux 都不需要额外装库。
代价是不走系统的 glibc 安全更新，libc 有漏洞时需要重新编译一次。
在 Android 上把二进制放在 `$HOME` 这类可执行目录下运行（`/sdcard` 是 noexec 挂载）。

**Docker**：每次构建都会产出 `linux/amd64` 镜像，推送到
`ghcr.io/mananeko-nya/guobeng-music-backend`，Release 同时提供可离线导入的 `docker save` 归档。

```bash
docker run -d --name guobeng-music \
  -p 8000:8000 \
  -v guobeng-music-data:/app/data \
  -v /path/to/config.json:/app/config.json:ro \
  ghcr.io/mananeko-nya/guobeng-music-backend:latest
```

镜像默认监听 `0.0.0.0:8000` 与 `[::]:8000`，配置和数据都在 `/app` 下；
不挂载 `config.json` 时首次启动会自动生成。

### 配置

`config.json` 与 `data/` 默认位于**二进制所在目录**，与启动时的工作目录无关
（可用 `--base-dir` / `--data-dir` 指定），首次启动自动生成：

```json
{
  "allow_registration": true,
  "allow_user_audio_upload": true,
  "allow_guest": true,
  "backend_port": 8000,
  "host": "127.0.0.1",
  "host_ipv6": "::1"
}
```

- 三个 `allow_*` 开关**立即生效**，无需重启；root / admin 不受上传开关限制
- `allow_guest=false` 时，除 `/api/v1/auth/login`、`/register`、`/refresh` 外一律要令牌；
  `/media/*` 只接受短期签名链接（`exp`+`sig`），由带令牌的
  `POST /api/v1/tracks/{id}/audio-link`（时长 + 5 分钟）与 `POST /api/v1/media/link`（图片 10 分钟）换取
- 浏览器跨域默认被拒绝；只放行 `MUSIC_SERVER_CORS_ORIGINS` 里列出的 Origin
- `backend_port`、`host`、`host_ipv6` 只在启动时读取，改完必须重启
- `host` 负责 IPv4，`host_ipv6` 负责 IPv6；两者同时监听，默认都是本机回环
- 对外监听双栈：`host` 填 `0.0.0.0`，`host_ipv6` 填 `::`
- 任一地址填空字符串可关闭对应地址族，但不能两个都空
- 端口优先级：`--port` > `MUSIC_SERVER_PORT` > `config.json` > 8000
- IPv4 地址优先级：`--host` > `MUSIC_SERVER_HOST` > `config.json` > `127.0.0.1`
- IPv6 地址优先级：`--host-ipv6` > `MUSIC_SERVER_HOST_IPV6` > `config.json` > `::1`
- 缺键时按默认值补写回文件；已有值不会被覆盖，`--port 9000` 跑一次不会把默认端口固化

其他环境变量：`MUSIC_SERVER_SECRET_KEY`、`MUSIC_SERVER_ADMIN_ONLY_CREATE`、
`MUSIC_SERVER_CORS_ORIGINS`、`MUSIC_SERVER_DEBUG`、`MUSIC_SERVER_DATA_DIR`、
`MUSIC_SERVER_ENABLE_DOCS`、`MUSIC_SERVER_HOST_IPV6`。

## 前端对接

**完整契约：[`docs/API.md`](docs/API.md)** —— 每个接口的入参、出参、权限、错误码都在里面。
后端跑起来后，`http://127.0.0.1:8000/docs` 提供契约入口，完整契约见仓库 `docs/API.md`。

开始写之前，三件事先记住：

**1. JSON 响应同一个信封**

```json
{ "code": 0, "message": "ok", "data": { } }
```

`code` 是 HTTP 状态码，成功为 0。数据永远在 `data` 里，不要在响应根上找字段。

**2. 认证走 Bearer，刷新会轮换**

```bash
# 登录拿一对令牌
curl -X POST http://127.0.0.1:8000/api/v1/auth/login \
  -H "Content-Type: application/json" \
  -d '{"account":"root","password":"..."}'

# 之后每个请求带上 access token
curl http://127.0.0.1:8000/api/v1/albums \
  -H "Authorization: Bearer <access_token>"
```

access token 30 分钟过期，用 refresh token 换新的；**旧的 refresh token 会立即作废**，
所以刷新失败时不要拿旧的重试，直接跳登录。401 才算掉线，403 是权限问题、不要清登录态。

**3. 422 会告诉你是哪个字段**

```json
{
  "code": 422,
  "message": "请求参数校验失败",
  "data": { "errors": [{ "field": "account", "message": "缺少必填字段" }] }
}
```

`field` 直接对应表单字段名，可以逐项标红。

**播放器接入**：音视频走 `/media/*`，支持 Range，`<audio>` / `AVPlayer` / ExoPlayer 给 URL 就能播，
不需要自己做分片。播放进度调 `POST /history` 上报，下次进专辑页用
`GET /history/album/{id}/last` 恢复现场。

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
