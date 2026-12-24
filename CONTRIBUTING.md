# 参与贡献

感谢愿意改进 Guobeng Music Server！提交前请先阅读本文件与 `SECURITY.md`。

## 开发环境

- Rust 1.94 或更新（`rust-version = "1.94"`，edition 2021）；
- 无需外部数据库或 Python，SQLite 与迁移都随程序内置；
- 仅修改本仓库内文件；不要提交 `data/`、`dist/`、`target/`、密钥或任何真实用户数据。

```bash
cargo build --locked
cargo test --locked
```

后端是单二进制项目，集成测试在 `src/tests.rs`（使用 `tower::ServiceExt::oneshot` 打真实路由与临时 SQLite）。
修改行为时请同步补充或调整测试。

## 代码与文档约定

- 遵循现有模块划分：`routes/` 只做参数与响应，`services.rs` 放领域规则，`repo.rs` 放公共查询片段，
  `extract.rs` 放统一提取器与错误信封；不要绕过领域层在路由里重复实现权限/可见性判断。
- 所有错误通过 `AppError` 返回，统一信封 `{code, error, message, data}`；新增细分场景请复用或新增稳定的
  `with_error_code(...)`，不要改变已有错误码含义。
- 破坏性接口变更只能进入新的 URL 主版本（当前 `/api/v1`），并按 `docs/api/15-版本与弃用策略.md` 提供弃用期与
  迁移说明；兼容性新增可直接在 `/api/v1` 发布。
- 接口行为 / 参数 / 状态码 / 配置项变化时，必须在同一次改动中同步：
  - `docs/api/` 下对应模块文档（必要时更新 `01-通用约定.md`、`15-版本与弃用策略.md`、`16-错误码字典.md`）；
  - `README.md`、`README.en.md` 中受影响的描述；
  - `CHANGELOG.md`（`### Added / Changed / Deprecated / Removed / Fixed`）。
- 数据库结构只能通过新增 `migrations/000N_*.sql` 变更，不要修改已发布的迁移文件；新迁移需能在旧库上平滑执行。
- 日志与指标只能写入本地文件，**不要为它们新增 HTTP 接口**（隐私边界）。
- 文档以中文为主，术语遵循 `docs/api/01-通用约定.md` 的术语映射；新增配置项需在 `settings.rs` 中同时支持
  环境变量与 `config.json`，并在 `ensure_config` 中写出默认值。

## 提交 Pull Request

1. 先开 issue 描述问题或需求（安全漏洞请走私密渠道，见 `SECURITY.md`）；
2. 从默认分支创建分支，保持改动聚焦，一个 PR 解决一件事；
3. 确保 `cargo build --locked` 与 `cargo test --locked` 通过；
4. 按 `.github/pull_request_template.md` 填写变更说明、验证方式与文档同步情况；
5. 涉及 API 文档的改动请附上对应的 `docs/api/` 文件变更。

## 发布流程（维护者）

1. 更新版本号：`Cargo.toml`、`Cargo.lock`、`src/settings.rs` 的 `API_VERSION`、`docs/api/README.md`、
   `README*.md` 中涉及版本号的示例；
2. 在 `CHANGELOG.md` 中把 `[Unreleased]` 整理为对应版本与日期；
3. 执行 `cargo build --release --locked` 与 `cargo test --locked`；
4. 打 tag 并推送（如 `git tag v2.15.0 && git push origin v2.15.0`）；
   `.github/workflows/build.yml` 会跑测试、构建 Linux / Windows / macOS / Termux 产物并发布 Release 与
   `SHA256SUMS.txt`，`security.yml` 会跑 `cargo audit`、`cargo deny` 与 SBOM 生成。
