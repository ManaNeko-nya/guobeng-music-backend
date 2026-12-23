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
  服务端计算 MD5，重复上传返回 409 并告知已有歌曲 ID
- 也可以只保存外部 `http(s)` 音频地址，不占服务器空间
- 歌曲可换专辑、改歌手、改标签、拖拽排序；顺序自动压实，不留空洞
- 专属接口更换音源：歌曲 ID、歌词、评论、收藏与播放历史全部保留
- 统一搜索 `/search`：跨歌曲 / 专辑 / 艺人，支持 `fuzzy` / `exact` / `contains`；
  模糊搜索按匹配率分层排序，标题优先，空命中就返回空列表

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
- 批量收藏检查，一次最多查询 200 首歌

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
- `allow_registration`、`allow_guest` 两个开关热加载，无需重启
- `allow_guest=false` 时，除登录 / 注册 / 刷新外全部接口都要求登录令牌
- 密码使用 PBKDF2-HMAC-SHA256、600,000 轮、随机盐；哈希自带算法与轮数，便于平滑升级参数

**运维**

- 一个二进制 + `config.json` + `data/` 目录
- `config.json` 缺键时自动补写默认值，所有可配置项一目了然
- `/health` 健康检查：公开只返回运行状态；管理员或调试模式下附带版本与曲库规模
- `/docs` 提供契约入口；完整接口契约见 [`docs/API.md`](docs/API.md)
- 浏览器跨域默认拒绝，通过 `MUSIC_SERVER_CORS_ORIGINS` 配置白名单
- 媒体资源一致性：管理员可通过 `/api/v1/media/orphans` 检测并清理无内容引用的媒体文件

## 使用

### 运行

准备一个可执行文件，直接运行即可：

```bash
./guobeng-music-server
```

- 首次启动会在程序所在目录生成 `config.json`、`data/` 与 root 账户；
  root 的随机密码写入 `data/root_password.txt` 并打印到终端
- 默认监听 `127.0.0.1:8000` 与 `[::1]:8000`
- 对外双栈监听：`--host 0.0.0.0 --host-ipv6 ::`
- 只监听 IPv4：`--host-ipv6 ""`
- 其它参数：`--port`、`--base-dir`、`--data-dir`、`--debug`、`--no-docs`、`--init-only`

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
  "backend_port": 8000,
  "host": "127.0.0.1",
  "host_ipv6": "::1"
}
```

- `allow_registration`：是否允许注册。关闭后匿名注册返回 403，但 root 仍可携带令牌调用注册接口创建账户
- `allow_guest`：是否允许游客访问。关闭后除登录 / 注册 / 刷新外全部接口要求令牌
- 旧配置中遗留的 `allow_user_audio_upload`、`admin_only_create` 已不再生效，程序只忽略它们，不会删除配置文件里的既有键
- 两个开关修改后立即生效；`backend_port`、`host`、`host_ipv6` 仅在启动时读取，改完需要重启
- `host` 只接受 IPv4 地址，`host_ipv6` 只接受 IPv6 地址；任一为空字符串可关闭对应地址族，但不能同时为空

环境变量：`MUSIC_SERVER_HOST`、`MUSIC_SERVER_HOST_IPV6`、`MUSIC_SERVER_PORT`、`MUSIC_SERVER_SECRET_KEY`、
`MUSIC_SERVER_CORS_ORIGINS`、`MUSIC_SERVER_DEBUG`、
`MUSIC_SERVER_DATA_DIR`、`MUSIC_SERVER_ENABLE_DOCS`。

### 快速上手

所有业务接口都在 `/api/v1` 下，统一响应结构：

```json
{ "code": 0, "message": "ok", "data": { } }
```

登录获取令牌：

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

完整接口、字段与错误码见 [`docs/API.md`](docs/API.md)，服务运行后也可访问 `http://<backend>/docs`。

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
