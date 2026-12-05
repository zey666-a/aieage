# 开发状态（持续维护）

> 最后更新：2026-12-05。本文件记录**真实**进度、测试结果、未完成事项与实际限制。fixture 验证 ≠ 真实采集成功，分别标注（见 `design/05-plan-and-acceptance.md` 证据类型 `[U]/[F]/[R]`）。

## 1. 总览

| 阶段 | 状态 | 说明 |
| --- | --- | --- |
| M0 工程骨架 | 完成 | Rust workspace（core/db/llm/tools/runtime/mail/web/app/testkit）、Git、设计文档 |
| M1 数据与来源 | 完成（代码） | SQLite WAL 迁移 0001/0002；来源注册表（300 候选幂等导入、配置版本与回滚）；运行/任务/证据/事件/线索/福利/简报/策略记忆仓储 |
| M2 工具与模型 | 完成（代码） | 计量式模型网关；SSRF 防护 HTTP；HTML/Feed/JSON 抽取；熔断；搜索；GitHub；媒体契约；出口代理 + 无头 Chrome；图片理解；工具注册表 |
| M3 运行时与监督 | 未开始 | — |
| M4 验证与报告 | 未开始 | — |
| M5 Web/邮件/前端 | 部分完成 | 前端 47 个文件已提交但缺入口/路由/管理页（子代理两次因"模型繁忙"中断）；后端未开始 |
| M6 交付与部署 | 未开始 | — |
| M7 验收 | 未开始 | — |

## 2. 模块测试结果（真实，本机 `cargo test`）

| crate | 测试 | 说明 |
| --- | --- | --- |
| radar-core | 15 通过 | exe 同目录 `.env` 读取（无环境变量覆盖）、脱敏、时间、ID |
| radar-db | 18 通过 | 活动运行唯一、租约代次守卫、证据压缩存储与保留期、线索键唯一（迁移 0002）、福利版本乐观锁、简报不可变 |
| radar-llm | 7 通过 | OpenAI 兼容协议、计量层（台账/重试/日限） |
| radar-tools | 35 通过，3 需外部条件 | 另有 3 个默认忽略的真实环境测试，已在本机显式执行并通过（见下） |

真实环境测试（`AIEGG_BROWSER_TEST=1 AIEGG_FAKE_IP=1 cargo test -p radar-tools -- --ignored`，2026-12-05 通过）：

| 测试 | 验证内容 |
| --- | --- |
| `proxy_carries_real_https_to_public_hosts` | 出口代理承载真实 HTTPS CONNECT 到 example.com |
| `browser_renders_scripted_pages_and_refuses_private_subresources` | **真实 Chrome** 渲染脚本生成的内容；页面请求 `127.0.0.1` 图片被出口代理拒绝；空闲关闭 |
| `browser_renders_a_public_https_page` | 真实 Chrome 渲染 `https://example.com`；回环地址在启动浏览器前即被拒绝 |

`radar-tools` 的搜索/GitHub/媒体/抓取测试使用进程内真实 HTTP 服务器（回环）作为对端，属于 `[F]`（fixture）证据；Bing RSS 解析器使用当天真实响应裁剪的样例。

## 3. 30 项验收状态

| ID | 场景 | 状态 | 证据 |
| --- | --- | --- | --- |
| A01–A30 | — | 未测试 | 运行时尚未实现，无法进行端到端验收 |

## 4. 未完成事项（按顺序）

1. `radar-runtime`：任务队列/租约/代次、Agent 循环、派生审批/去重/环路、预算池、事件总线/黑板、三级干预、程序验收。
2. `radar-runtime`：福利结构化/合并/等级/冲突/版本、简报快照与统计、策略记忆、配置变更。
3. 来源验证流程（程序检查 + AI 识别 + 策略测试）。
4. `radar-mail`、`radar-web`（公开 API、SSE、口令会话/CSRF/限速、审计、静态文件）。
5. `radar-app` + CLI（serve/run/validate/hash-password/gen-session-key/check-config/doctor）。
6. 前端补全（入口、路由、管理页）并与真实后端联调。
7. `radar-testkit` + 30 项验收；真实冒烟（真实模型 + 真实来源）。
8. Linux 构建（WSL）、部署物、README/手册、根目录 `.env.example`。

## 5. 实际限制与待部署者确认

| 事项 | 影响 | 说明 |
| --- | --- | --- |
| **本开发机所有域名解析到 `198.18.0.0/15`**（本机 TUN 代理的 fake-ip 模式） | 默认 SSRF 策略会拒绝这台机器上的**全部**真实抓取 | 已新增默认关闭的开关 `HTTP_ALLOW_FAKE_IP_RANGE=true`：仅放行该网段，回环/内网/链路本地/云元数据地址仍拦截。本机做真实冒烟时需要它；生产服务器若不经此类代理则保持默认。**我没有改动你的 `.env`** |
| Bing RSS 的授权条款 | 商用部署不应依赖它 | Bing RSS 输出自带版权声明：仅限个人非商业的 RSS 聚合使用。它是无密钥环境的内置兜底；正式部署应配置已授权的搜索 API（Tavily/Serper/Brave） |
| 根目录 `.env` 的 SMTP 配置疑似填反 | 邮件不可用 | `SMTP_HOST` 为空，`SMTP_FROM_ADDRESS` 填的是 `smtp.qq.com`（这是主机名而非发件地址）。应为 `SMTP_HOST=smtp.qq.com`、`SMTP_FROM_ADDRESS=<你的邮箱>`。我没有改动该文件，请在确认后修正 |
| `ADMIN_PASSWORD_HASH`、`SESSION_SIGNING_KEY` 为空 | 管理接口 fail closed | 需用 `ai-egg-radar hash-password` 与 `gen-session-key` 生成后填入 |
| 搜索/媒体提供商未配置 | 主动发现能力受限、公众号/小红书不可用 | 可选 `SEARCH_PROVIDER=bing_rss`（免密，注意上面的条款）；授权媒体接口需部署者提供，本项目已实现通用 JSON 契约（`WECHAT_*`/`XIAOHONGSHU_*` + 可选映射文件） |
| 无 Docker（按要求） | Linux 构建用 WSL2 Ubuntu 原生完成 | 4C4G 实测需真实服务器或等价环境 |
| 4C4G 服务器未提供 | A14/A30 的"4C4G 实测"部分无法在本机完成 | 本机只能提供资源占用参考值，不冒充 4C4G 实测 |
