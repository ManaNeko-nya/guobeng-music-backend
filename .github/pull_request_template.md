## 变更说明

<!-- 这个 PR 解决什么问题？关联的 issue：Fixes # -->

## 变更类型

- [ ] 缺陷修复
- [ ] 兼容性新增（不破坏 `/api/v1` 契约）
- [ ] 破坏性变更（正式 1.x 前直接改 `/api/v1` 并同步文档与客户端）
- [ ] 文档 / 配置 / 构建调整
- [ ] 重构（无行为变化）

## 验证方式

<!-- 列出执行的命令与结果，例如 cargo build --locked / cargo test --locked / 手动冒烟场景 -->

- [ ] `cargo build --locked` 通过
- [ ] `cargo test --locked` 通过

## 文档同步

- [ ] 接口行为 / 参数 / 状态码变化已同步 `docs/api/` 对应文件与客户端
- [ ] 配置项或环境变量变化已同步 `README.md`、`README.en.md` 与 `docs/api/14-实现与配置.md`
- [ ] `CHANGELOG.md` 已更新（Added / Changed / Deprecated / Removed / Fixed）

## 安全与隐私检查

- [ ] 未提交 `data/`、密钥、真实用户数据或日志
- [ ] 未新增暴露日志或指标的 HTTP 接口
- [ ] 新增错误码为稳定值，未改变已有 `error` 含义
- [ ] 新增迁移文件未修改已发布的旧迁移

## 其他说明

<!-- 迁移影响、升级注意事项、性能权衡等 -->
