# 01 总体架构与运行流程

> 本文档是《AI 鸡蛋雷达总体开发控制文档 V2.0》（下称"规范"）的实施方案说明。规范中的"必须/禁止"在这里映射为具体的程序机制；凡本文与规范冲突，以规范为准并立即修订本文。

## 1. 设计结论（一页纸）

- **一个常驻 Rust 进程**（`ai-egg-radar`）同时提供 Web/API、调度、任务队列、Agent 运行时、监督、简报与邮件队列。逻辑上的多 Agent 是运行时内的独立任务上下文，不是多个进程；Chromium 按需启动。
- **控制面（非 AI，Rust 代码）**拥有最终控制权：冻结每日基础任务分母、分配租约、校验每一次工具调用、执行预算、监测循环、纠偏/重规划/强制终止、验收任务终态、计算证据等级与报告统计。模型说的任何"我已完成"都只是建议。
- **执行面（AI）**拥有工作方式的决定权：每个到期来源一个独立 Source Agent（独立上下文、Task ID、预算、观察/行动历史），自行决定怎么读、读哪里、读不到怎么办、发现线索后追什么、如何验证。
- **数据面**（SQLite WAL）是唯一事实来源：工具调用、模型用量、原始证据、线索、福利版本、干预记录、报告快照全部先落库再通知。事件总线只做通知，丢了可从数据库恢复。
- **输出面**（Web + SMTP）只能读取已发布的报告快照，不能反向改写事实。公开阅读免登录；邮箱等敏感读写走服务端口令会话。

## 2. 分层与模块关系

```
ai-egg-radar (bin)          CLI、装配、Tokio 运行时、优雅停机
 ├─ radar-core     配置(可执行文件同目录 .env)、路径、时区时钟、秘密登记与脱敏、ID、错误、领域枚举
 ├─ radar-db       SQLite(WAL) 连接池、迁移、全部 SQL（仓储层）
 ├─ radar-llm      LlmClient trait、OpenAI 兼容客户端(原生 tool calling)、用量台账模型
 ├─ radar-tools    ToolRegistry 与受控工具：fetch_url(SSRF 防护)、read_feed、github_*、web_search、
 │                 render_page(Chromium)、analyze_image(视觉模型)、黑板工具；Adapter 健康与熔断
 ├─ radar-runtime  RunManager(每日运行)、TaskQueue(租约/代次)、AgentLoop(逐任务工具循环)、
 │                 Supervisor(非 AI 监督)、Acceptance(验收)、派生审批/去重/环路检测、
 │                 EventBus + Blackboard、Budget、Verifier(等级计算)、Offer 合并、Reporter(快照)、
 │                 Learning(策略记忆)、Scheduler
 ├─ radar-web      Axum：公开 API、SSE、管理 API(口令会话/CSRF/限速/审计)、静态文件、公开 DTO 脱敏
 └─ radar-mail     SMTP(lettre)、报告 HTML/纯文本渲染、投递状态
web/               Vue 3 + TypeScript + Vite 前端，构建为静态文件
```

依赖方向：`bin → web/runtime → db/llm/tools → core`。`radar-db` 是唯一写 SQL 的地方；`radar-web` 不直接执行 SQL，只通过 runtime/db 暴露的服务操作数据；对外响应一律使用专门的公开 DTO，绝不序列化数据库行。

```
mermaid: 控制面 / 执行面 / 数据面 / 输出面
flowchart LR
  subgraph CTRL[控制面 · 非 AI]
    SCHED[Scheduler] --> RM[RunManager]
    RM --> TQ[TaskQueue 租约/代次]
    TQ --> LOOP[AgentLoop]
    SUP[Supervisor] -.检测/干预.-> LOOP
    ACC[Acceptance] --> TQ
    DER[派生审批/去重/环路] --> TQ
    BUD[Budget] -.拒绝.-> LOOP
  end
  subgraph EXEC[执行面 · AI]
    LOOP --> LLM[LLM 调用]
    LOOP --> TOOLS[受控工具]
  end
  subgraph DATA[数据面]
    DB[(SQLite WAL)]
    BUS[EventBus 通知]
    DB --> BUS
  end
  subgraph OUT[输出面]
    REP[Reporter 快照] --> WEB[Web]
    REP --> MAIL[SMTP 队列]
  end
  LLM --> DB
  TOOLS --> DB
  DB --> REP
  SUP --> DB
```

## 3. 启动序列（规范 2.4 的实现）

1. `std::env::current_exe()` → 取父目录 → 读取该目录下的 `.env`。**不读进程工作目录，不回退项目根目录，不读环境变量覆盖**。解析不做变量插值（保护含 `$` 的 Argon2id 哈希）。校验必需项与合法性；诊断信息只输出键名和原因，不输出值。
2. 初始化带脱敏的日志（把已加载的秘密值登记进过滤器，任何日志行出现秘密即替换为 `[REDACTED]`）；打开数据库并执行迁移；加载来源/策略注册表、模型客户端、工具注册表；生成**能力状态**（`llm / smtp / admin_auth / search / vision / wechat / xiaohongshu / github` 各自为 `ok | not_configured | invalid(reason)`）。模型密钥缺失 → 采集明确不可用，公开历史照常可读。
3. 首次启动或显式 `import-sources` 时导入候选清单：按稳定 ID 幂等 upsert，**不覆盖** `user_modified=1` 或版本高于种子版本的来源；不在每次启动重置数据。
4. 恢复遗留运行：未终态的 run 若仍在截止时间内则沿用原 run ID、任务 ID、预算和干预计数继续调度；否则结算未执行/中断任务并保留历史证据，不无限补跑。
5. 启动 Web 服务、调度器、邮件重试循环、健康查询。SMTP 缺失或某搜索服务不可用不影响公开阅读。
6. 调度器按配置时区计算下一次触发，触发键 `(job, 计划时刻)` 持久化且唯一，重启后同一时间窗口不会重复触发；运行互斥由数据库唯一约束保证（同一时刻至多一个活动 run）。

## 4. 每日运行主流程（规范 2.5 的实现）

| 阶段 | 实现要点 | 进入下一阶段的条件 |
| --- | --- | --- |
| 0 准备 | `RunManager::start_run`：读取上次水位、历史福利、未决线索、有效策略记忆、配置快照；写入 `runs` 行、预算池、采集截止时间 | run 行创建成功 |
| 1 冻结 | 一个事务内枚举"已启用 + 已验证 + 到期"来源，逐个插入 `SourceBase` 任务，并写入 `base_total=N`（冻结分母）；同时记录候选/禁用/待验证/未到期数量 | N 个基础任务入队 |
| 2 独立采集 | Worker 按优先级和公平规则领取租约，每个任务独立 `AgentLoop`；程序可先做轻量预取，Agent 仍需独立判断是否充分；每次工具调用落库 | 各任务进入终态或派生事件 |
| 3 延伸探索与协作 | `publish_clue / request_task / request_verification / share_evidence` 工具 → 运行时审批（深度、去重、环路、预算）→ 派生任务入独立池；事件写入总线与黑板 | 派生任务各自完成，不阻塞父任务 |
| 4 异常恢复 | 工具错误结构化返回给 Agent，由 Agent 选择替代路径；程序负责错误归类、次数/时长上限、Adapter 熔断共享、记录每次尝试 | 原来源成功 / 替代覆盖 / 部分失败 / 放弃 / 强制终止 |
| 5 提取与验证 | Agent 以 `submit_result` 结构化提交候选福利 → 写入 offer 候选与证据关系 → 每个 offer 键一个 `Verify` 任务（去重复用）→ Verifier 提交证据声明 → **程序计算等级** | 带证据和状态的 offer 版本 |
| 6 质量审查 | 程序核对基础清单与任务证据；Reviewer（AI）检查遗漏与摘要一致性，可在保留预算内发起有限 `Recheck`；不重置任务上限 | 各任务终态确定、覆盖缺口明确 |
| 7 结算与简报 | 停止接受新派生任务，取消未完成任务（取消令牌传递到 HTTP/模型/浏览器），持久化计数；冻结福利、证据、统计 → 生成报告快照 v1 | 唯一报告版本 |
| 8 Web 与投递 | 快照写入即原子发布到 Web；邮件投递按报告时间创建独立投递记录并有限重试 | 可阅读日报 + 独立投递状态 |
| 9 复盘学习 | 写入每个来源的命中、恢复效果、独立证据贡献与成本；生成有效/失败/过期策略记忆；L2/L3 修正作为变更记录待校验应用或交由管理员审批 | 下一轮可读取的策略记忆 |

采集结束条件：全部基础任务终态 **且** 派生队列排空或探索预算耗尽；或到达采集截止（`开始 + MAX_RUN_MINUTES`，并被钳制为不晚于 `报告时刻 − REPORT_RESERVE_MINUTES`，保证报告不因采集推迟）。到达截止时优先结算与交付。

`run.phase ∈ Preparing | Collecting | Reviewing | Reporting | Delivering | Completed | Failed | Cancelled`，与任务状态、福利验证状态、邮件状态是五个独立对象。

## 5. 程序强制控制与 AI 自主决策的边界

| 关注点 | 程序强制（Rust，不可被模型改变） | AI 自主（在授权与预算内） |
| --- | --- | --- |
| 任务范围 | 冻结 N 个基础任务；模型不能删除、缩减或替换；分母不因派生任务变化 | 决定本来源内查哪些页面、翻多深、是否补查 |
| 工具权限 | 每次调用按任务类型校验工具、参数、URL 策略；拒绝越权 | 选择工具、查询词、调用顺序 |
| 预算 | 步数/时间/Token/调用/派生深度与数量全部由代码计数并在超限时拒绝 | 申请派生任务、选择预算用法 |
| 监督 | 指纹与进展检测、纠偏、重规划、终止；取消真实传递到在途操作 | 根据纠偏信息改变策略 |
| 验收 | 终态由程序依据工具调用记录判定；"仅访问首页/只有搜索摘要/验证码页"不算完成 | 提交结论与依据（建议） |
| 证据等级 | 由程序按官方性、独立性、一致性、冲突规则计算 | 提交每条证据支持/冲突的字段声明（输入） |
| 报告 | 事实、计数、链接、排序规则由程序生成；LLM 仅可撰写可选的短评 | 撰写候选标题/摘要、短评（经长度与转义处理） |
| 配置修正 | 校验权限层级、版本化、测试通过才应用、失败回滚；L4 只能提建议 | 提出 L1–L3 修正并给出理由与证据 |
| 安全 | 秘密不出后端；管理操作需口令会话；所有外部文本转义 | 无 |
| 邮件 | 收件人快照、幂等投递记录、重试策略、状态不确定不自动重发 | 无（Agent 不接触收件人与 SMTP） |

## 6. 技术选型与偏离说明

规范 2.2 的选型为建议。实际采用与偏离：

| 项 | 采用 | 说明 |
| --- | --- | --- |
| 语言/运行时 | Rust 2021 + Tokio | 同规范 |
| Web | Axum 0.8 + tower-http | 同规范 |
| 持久化 | SQLx 0.9 + SQLite（bundled，WAL） | 同规范；不用编译期 `query!` 宏，避免编译依赖数据库 |
| **LLM 封装** | **自研 `radar-llm`**（OpenAI 兼容 Chat Completions + 原生 tool calling），**未使用 rig-core** | 原因：① 规范 9.5/11.3 要求每次真实调用的 usage（含缓存、推理字段）可追溯到任务并正确处理失败/重试/未知用量，自研客户端能原样记录服务端返回；② 取消必须真实中断在途请求；③ 本机为 Windows GNU + 低内存，减少重型依赖降低构建风险。规范允许开发者选择具体 crate，且明确"Rig 不代替监督/任务图/调度"。LLM 调用能力契约（`LlmClient` trait）保留，后续可替换实现。 |
| 调度 | 自研轻量调度器（`cron` crate 解析六字段表达式 + 持久化触发键） | 等价可靠调度机制；重启幂等由数据库唯一约束保证 |
| 采集 | Reqwest 0.13（`rustls-no-provider` + **ring** + webpki-roots）、Scraper、feed-rs | 规范建议 Reqwest/Rustls；reqwest 0.13 默认加密后端为 aws-lc-rs，在 Windows GNU 上构建不可靠，故显式使用 ring。 |
| 浏览器 | chromiumoxide 0.9 + 本机 Chromium/Chrome | 同规范；按需启动、空闲回收、并发 1 |
| 邮件 | Lettre 0.11（`tokio1-rustls-tls`，webpki-roots 校验证书） | 同规范 |
| 口令 | Argon2id（argon2 crate） | 同规范 |
| 前端 | Vue 3 + TypeScript + Vite，自写组件与样式（未用 Naive UI） | 规范标注可选；减少构建体积与依赖 |
| 前端托管 | `WEB_DIR`（默认可执行文件旁 `web/`）静态文件；目录缺失时返回内置说明页，API 不受影响 | 生产无需 Node.js |

实测环境（Windows 11，Rust 1.98.1 `x86_64-pc-windows-gnu`，Node 24）：整棵依赖树在该工具链上编译并通过运行时冒烟（SQLite、HTTPS、HTML/Feed 解析、Argon2id、cron、Axum、Lettre、无头 Chrome 启动/取内容/截图/退出）。注意点：① 系统 gcc 8.1 过旧，编译 SQLite 需补 `_WIN32_WINNT`（已写入仓库 `.cargo/config.toml` 的 `[env]`，不覆盖用户已有设置）；rustup 自带的 gcc 只用于链接，不能编译 C。② `reqwest 0.13 + rustls-no-provider` 必须在启动时安装进程级加密提供方（ring），否则任何内部 `Client::new()` 会 panic；本程序在启动序列最前面安装。

## 7. 配置与秘密管理（规范 10.4/10.5）

- **唯一来源**：可执行文件同目录 `.env`。不提供环境变量覆盖，避免静默混用。
- **配置分类**：密钥/SMTP/认证/硬预算在 `.env`；收件人、邮件启停、来源启停、策略版本等动态设置在受保护的 SQLite 表；Git 内只有空值模板 `.env.example`。
- **首次初始化**：`INITIAL_REPORT_RECIPIENTS` 与 `INITIAL_EMAIL_ENABLED` 仅在收件设置从未初始化时导入一次，之后以数据库为准，重启不覆盖。
- **缺失处理**：管理认证缺失/非法 → 全部管理接口 503（fail closed）；模型未配置 → 采集不可用、历史可读；SMTP 未配置 → 只发布 Web 报告并记录"未发送原因"；可选媒体接口缺失 → 仅禁用对应渠道。
- **Git/构建防泄露**：`.gitignore`/`.dockerignore` 合并模板规则；`scripts/secret-scan.(sh|ps1)` 在提交前扫描；`.env` 永不进入镜像、Release 包、前端产物或测试 fixture。测试使用临时目录内随机生成的密钥与口令。
- **日志**：只输出脱敏信息；错误响应不含秘密、收件人或带凭据的 URL。

## 8. 部署形态

```
<部署目录>/                # 不是 Git 必须提交的目录
├── ai-egg-radar[.exe]
├── .env                   # 部署者填写，绝不提交
├── web/                   # 前端构建产物（可选；缺失时使用内置说明页）
├── data/                  # SQLite、必要文件
└── logs/
```

Linux 以 systemd 托管（低权限用户、`WorkingDirectory` 任意、自动重启）；Docker 为可选方案：`.env` 只读挂载到容器内可执行文件所在目录。两种方式业务逻辑与配置规则完全一致。
