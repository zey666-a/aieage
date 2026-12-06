# 开发状态（持续维护）

> 最后更新：2026-12-06。本文件记录**真实**进度、测试结果、未完成事项与实际限制。fixture 验证 ≠ 真实采集成功，分别标注（见 `design/05-plan-and-acceptance.md` 证据类型 `[U]/[F]/[R]`）。

## 1. 总览

| 阶段 | 状态 | 说明 |
| --- | --- | --- |
| M0 工程骨架 | 完成 | Rust workspace（core/db/llm/tools/runtime/mail/web/app/testkit）、Git、设计文档 |
| M1 数据与来源 | 完成 | SQLite WAL 迁移 0001/0002；来源注册表（300 候选幂等导入、配置版本与回滚）；运行/任务/证据/事件/线索/福利/简报/策略记忆仓储（含修复 `tasks_list` `kind IS NULL` 过滤条件） |
| M2 工具与模型 | 完成 | 计量式模型网关；SSRF 防护 HTTP；HTML/Feed/JSON 抽取；熔断；搜索；GitHub；媒体契约；出口代理 + 无头 Chrome；图片理解；工具注册表 |
| M3 运行时与监督 | 完成 | 冻结基础任务、租约/代次/心跳、独立 Agent 循环、黑板通信与派生审批/去重/环路拒绝、预算池、三级非 AI 监督、程序验收 |
| M4 验证与报告 | 完成 | 福利结构化/合并/等级/冲突/版本；确定性简报快照、统计与不可变版本；策略记忆与 L2/L3 变更 |
| M5 Web/邮件/前端 | 完成 | `radar-mail`（lettre + 队列重试 + 幂等）、`radar-web`（公开 API、SSE、Argon2 会话/CSRF/锁定、审计、静态 SPA）、Vue 3 前端补全路由/管理页/邮件设置页并通过 `vue-tsc` 与 `vite build` |
| M6 交付与部署 | 完成（基础物） | `ai-egg-radar` CLI（serve/run/validate/import-seed/hash-password/gen-session-key/check-config/doctor）、根目录 `.env.example`、`deploy/ai-egg-radar.service`、`README.md` |
| M7 验收 | 部分完成（`[U]/[F]`） | 已通过工作区单元测试与 `radar-testkit` 进程内端到端验收；真实模型/真实 SMTP/4C4G 实测待部署环境执行 |

## 2. 模块测试结果（真实，本机 `cargo test` & `npm run build`）

| crate / 模块 | 测试 | 说明 |
| --- | --- | --- |
| `radar-core` | 15 通过 | exe 同目录 `.env` 读取、脱敏、时间、ID |
| `radar-db` | 18 通过 | 活动运行唯一、租约代次守卫、证据压缩存储、线索键唯一、福利版本乐观锁、简报不可变 |
| `radar-llm` | 7 通过 | OpenAI 兼容协议、计量层（台账/重试/日限） |
| `radar-tools` | 35 通过 + 3 真实环境通过 | 出口代理与真实 Chrome 渲染已通过 |
| `radar-mail` | 1 通过 | 幂等入队与有限重试隔离 |
| `radar-runtime` | 21 通过 | 预算池、监督器三级干预、身份键、评级、提示词、Schema |
| `radar-testkit` | 3 端到端通过 | `a01_a03_a09_a21`（冻结分母/程序验收拒绝再提交/官网评级 A/简报）、`a06`（监督器三级干预终止循环）、`a11_a13_a20`（匿名拒绝/Argon2+CSRF/SMTP 故障隔离/XSS 转义） |
| `web/` | 构建通过 | `npm run typecheck`（`vue-tsc`）与 `npm run build`（`vite build`）均退出码 0 |

## 3. 实际限制与待部署者确认

| 事项 | 影响 | 说明 |
| --- | --- | --- |
| **本开发机所有域名解析到 `198.18.0.0/15`** | 默认 SSRF 策略会拒绝真实抓取 | 本机做真实冒烟需 `HTTP_ALLOW_FAKE_IP_RANGE=true`；生产服务器保持默认 |
| 根目录 `.env` 的 SMTP 配置疑似填反 | 邮件不可用 | `SMTP_HOST` 为空，`SMTP_FROM_ADDRESS` 填的是 `smtp.qq.com`。请按需修正 |
| `ADMIN_PASSWORD_HASH`、`SESSION_SIGNING_KEY` 为空 | 管理接口 fail closed | 需用 `ai-egg-radar hash-password` 与 `gen-session-key` 生成后填入 |
| 4C4G 服务器未提供 | A14/A30 的 4C4G 实测无法在本机完成 | 需在目标 Linux/Windows 环境实测 |
