# 第三方依赖与许可声明

本项目以 **MIT** 协议发布（见 `LICENSE`）。程序在构建时链接以下直接依赖；完整的传递依赖清单与精确版本见
`Cargo.lock` 与 CI 生成的 CycloneDX SBOM（`sbom.cdx.json` 构建产物）。
依赖许可证由 `deny.toml` 在 CI 中通过 `cargo deny check` 校验。

## 直接依赖

| 依赖 | 用途 | 许可证 |
|---|---|---|
| `axum` | HTTP 框架与路由 | MIT |
| `tokio` | 异步运行时 | MIT |
| `tokio-util` | 异步 IO 适配 | MIT |
| `tower` | 中间件抽象（测试使用） | MIT |
| `tower-http` | CORS | MIT |
| `sqlx` | SQLite 访问与迁移 | MIT OR Apache-2.0 |
| `serde` / `serde_json` | 序列化 | MIT OR Apache-2.0 |
| `chrono` | 时间处理 | MIT OR Apache-2.0 |
| `jsonwebtoken` | JWT 签发与验签 | MIT |
| `argon2` | Argon2id 密码哈希 | MIT OR Apache-2.0 |
| `pbkdf2` | 旧版 PBKDF2 哈希兼容校验 | MIT OR Apache-2.0 |
| `hmac` | 媒体签名与旧版哈希 | MIT OR Apache-2.0 |
| `sha2` | SHA-256 | MIT OR Apache-2.0 |
| `md-5` | MD5（兼容旧字段，已弃用） | MIT OR Apache-2.0 |
| `rand` | 随机数 | MIT OR Apache-2.0 |
| `uuid` | UUID 生成 | MIT OR Apache-2.0 |
| `base64` | 编码 | MIT OR Apache-2.0 |
| `mime_guess` | 媒体类型推断 | MIT |
| `tracing` | 日志门面 | MIT |
| `tracing-subscriber` | 日志格式化 | MIT |
| `tracing-appender` | 非阻塞文件日志 | MIT |
| `clap` | 命令行参数 | MIT OR Apache-2.0 |
| `socket2` | 监听套接字配置 | MIT OR Apache-2.0 |
| `libc`（Unix） | 读取磁盘可用空间 | MIT OR Apache-2.0 |
| `windows-sys`（Windows） | 控制台编码与磁盘可用空间 | MIT OR Apache-2.0 |

## 间接依赖与许可证集合

传递依赖主要来自上面的 crate（其中 `ring`、`libsqlite3-sys` 等包含 C 代码）。`deny.toml` 当前允许的许可证集合为：

`MIT`、`Apache-2.0`、`Apache-2.0 WITH LLVM-exception`、`BSD-2-Clause`、`BSD-3-Clause`、`ISC`、
`Unicode-3.0`、`Unlicense`、`BSL-1.0`、`Zlib`。

内置的 SQLite 属于公有领域（SQLite Public Domain）。如新增依赖引入其它许可证，必须更新 `deny.toml`
并在此文件说明。

## 非代码资产

- 项目图标 `assets/icon.png` **不在 MIT 授权范围内**：原画作者为 無题（pixiv），角色「散兵」版权归米哈游
  （HoYoverse）所有；仅作项目标识与文档展示，详见 `README.md` 的「图标版权」一节。
