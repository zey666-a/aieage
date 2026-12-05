# 开发状态（持续维护）

> 最后更新：2026-12-05。本文件记录**真实**进度、测试结果、未完成事项与实际限制。fixture 验证 ≠ 真实采集成功，分别标注（见 `design/05-plan-and-acceptance.md` 证据类型）。

## 1. 总览

| 阶段 | 状态 | 说明 |
| --- | --- | --- |
| M0 工程骨架 | 进行中 | — |
| M1 数据与来源 | 未开始 | — |
| M2 工具与模型 | 未开始 | — |
| M3 运行时与监督 | 未开始 | — |
| M4 验证与报告 | 未开始 | — |
| M5 Web/邮件/前端 | 未开始 | — |
| M6 交付与部署 | 未开始 | — |
| M7 验收 | 未开始 | — |

## 2. 已完成的可行性验证（真实）

| 项 | 结果 |
| --- | --- |
| Git | `main` 已推送到 `github.com/zey666-a/aieage`（**公开仓库**）；`.gitignore` 先于首次提交生效，`.env` 未被跟踪 |
| Rust 工具链 | Rust 1.98.1 `x86_64-pc-windows-gnu`；整棵依赖树编译 + 运行时冒烟通过（SQLite、HTTPS/rustls-ring、HTML/Feed、Argon2id、cron、Axum、Lettre、无头 Chrome） |
| 真实模型 | `sensenova-6.8-flash`：原生 tool calling 正常；`usage` 含 `reasoning_tokens`/`cached_tokens`（均为子集）；视觉可用；自由文本生成的推理 token 波动极大（7s→30s）→ 设计上以工具调用结构化输出为主 |
| 候选源可达性 | 230 条带 URL 候选中 192 条直连 2xx（详见 `design/04-sources-feasibility.md`）；70 条公众号/小红书账号类无授权渠道不可用 |
| 免密发现渠道 | Bing 搜索 RSS、GitHub API、HN Algolia 实测可用 |

## 3. 30 项验收状态

| ID | 场景 | 状态 | 证据 |
| --- | --- | --- | --- |
| A01–A30 | — | 未测试 | — |

## 4. 未完成事项

- 工程开发全部阶段。

## 5. 实际限制与待部署者确认

| 事项 | 影响 | 说明 |
| --- | --- | --- |
| 根目录 `.env` 的 SMTP 配置疑似填反 | 邮件不可用 | `SMTP_HOST` 为空，`SMTP_FROM_ADDRESS` 填的是 `smtp.qq.com`（这是主机名而非发件地址）。应为 `SMTP_HOST=smtp.qq.com`、`SMTP_FROM_ADDRESS=<你的邮箱>`。我没有改动该文件，请在确认后修正 |
| `ADMIN_PASSWORD_HASH`、`SESSION_SIGNING_KEY` 为空 | 管理接口 fail closed | 需用 `ai-egg-radar hash-password` 与 `gen-session-key` 生成后填入 |
| 搜索/媒体提供商未配置 | 主动发现能力受限、公众号/小红书不可用 | 可选 `SEARCH_PROVIDER=bing_rss`（免密）；授权媒体接口需部署者提供 |
| 无 Docker（按要求） | Linux 构建用 WSL2 Ubuntu 原生完成 | 4C4G 实测需真实服务器或等价环境 |
| 4C4G 服务器未提供 | A14/A30 的"4C4G 实测"部分无法在本机完成 | 本机只能提供资源占用参考值，不冒充 4C4G 实测 |
