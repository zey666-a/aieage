# 03 数据关系、状态流转、证据链与异常处理

> 对应规范第 07、09、10.1、10.7 章。表名可调整，关联 ID 与不变量不可省略。

## 1. 逻辑数据模型（表与职责）

| 领域 | 表 | 关键字段 / 不变量 |
| --- | --- | --- |
| 来源 | `sources`, `source_versions`, `products` | 稳定 `id`；配置状态 `lifecycle` 与运行健康 `health` 分离；每次变更生成版本（原值、新值、原因、执行者、测试结果） |
| 运行 | `runs` | `id, report_date, type(daily/validate/manual), phase, status, base_total(冻结), 计数器, 预算池, started_at, collect_deadline, finished_at, config_snapshot`；活动 run 唯一 |
| 任务 | `tasks` | `id, run_id, kind, root_task_id, parent_task_id, depth, source_id, clue_key, offer_key, status, lease_generation, counters, blocked_fingerprints, result, acceptance, terminal_reason` |
| 观测 | `tool_calls`, `llm_calls`, `interventions`, `recovery_attempts` | 每次工具/模型调用一行；`llm_calls` 记录 provider/model/请求 ID/状态/usage（输入、输出、缓存、推理子集）/耗时 |
| 原始材料 | `evidence` | `id, run_id, task_id, source_id, url(实际), final_url, fetch_method, fetched_at, http_status, title, author, published_at, content(压缩存储), content_hash, excerpt, kind, is_fulltext, readable_items, has_images, images, links, restricted, discovered_from, link_grounded` |
| 线索 | `clues` | `id, clue_key(规范化唯一), product, suspected_benefit, origin_evidence_id, trigger_excerpt, proposed_next_step, reason, status, root_task_id, depth, run_id` |
| 福利 | `offers`, `offer_versions`, `offer_evidence`, `field_conflicts` | `offer_key` 稳定；版本号递增；证据关系记录支持/冲突字段、官方性依据、独立性分组、一致性结论、核验时间 |
| 通信 | `events` | 追加写，`idempotency_key` 唯一 |
| 学习/修正 | `strategy_memory`, `config_changes` | 状态：有效/失败/过期待复测；变更：Proposal/Testing/Applied/RolledBack/Rejected |
| 报告 | `reports` | `(report_date, version)` 唯一；`snapshot_json + html + text`；发布后不可修改，修订产生新版本 |
| 邮件 | `recipients`, `settings`, `deliveries` | `(report_id, recipient_email)` 唯一；状态 Pending/Sending/Sent/Failed/Uncertain/Skipped |
| 认证审计 | `admin_sessions`, `login_attempts`, `audit_log` | 会话令牌只存哈希；审计含操作者/动作/目标/时间/IP |
| 运维 | `adapter_health`, `schedule_fires`, `daily_usage` | 触发键唯一；每日用量按配置时区自然日累计 |

数据库不保存 API Key 或 SMTP 密码副本。收件邮箱等敏感业务数据独立成表，仅经授权服务访问；公开 DTO 永不触及这些表。

```
erDiagram
    runs ||--o{ tasks : "1:N 冻结基础任务"
    tasks ||--o{ tool_calls : "每次工具调用"
    tasks ||--o{ llm_calls : "每次模型调用+usage"
    tasks ||--o{ evidence : "原始材料"
    tasks ||--o{ interventions : "纠偏/重规划/终止"
    tasks ||--o{ recovery_attempts : "恢复尝试"
    evidence ||--o{ clues : "触发片段"
    clues ||--o{ tasks : "派生(父子/根)"
    offers ||--o{ offer_versions : "修订历史"
    offers ||--o{ offer_evidence : "证据关系"
    evidence ||--o{ offer_evidence : ""
    offers ||--o{ field_conflicts : "关键字段冲突"
    tasks ||--o{ events : "发送/接收"
    runs ||--o| reports : "报告快照"
    reports ||--o{ deliveries : "逐收件人投递"
    sources ||--o{ source_versions : "配置版本"
    sources ||--o{ config_changes : "自主修正"
    sources ||--o{ strategy_memory : "策略记忆"
```

**追溯保证**：任一报告福利 → `offer_evidence` → `evidence`(实际 URL、抓取方式、时间、内容哈希) → `tool_calls` → `tasks` → `runs` → `llm_calls`；任一失败来源 → `tool_calls`/`recovery_attempts`/`interventions` → 终态原因与覆盖缺口。

## 2. 证据链（规范 7.4，顺序不可颠倒）

```
flowchart LR
  T[工具实际获取原始材料] --> S[保存 URL/方式/时间/状态/哈希/所属来源]
  S --> X[AI 提取候选福利 + 触发片段]
  X --> M[按活动身份查找已有记录]
  M --> V[验证关键声明: 官方/独立/冲突]
  V --> U[合并或建立活动版本]
  U --> C[程序校验: 字段有证据支撑/链接有出处]
  C --> R[进入报告候选]
```

Reporter 只能读取已保存的 offer 版本与证据；不得从模型记忆或未保存的搜索结果创建福利。报告中的每个事实都能追溯到证据，或被明确标注为推断/未知。

**原始材料类型**（`evidence.kind`）：`Page`(全文/列表)、`Feed`、`ApiJson`、`SearchSnippet`(仅搜索摘要，`is_fulltext=false`)、`BrowserRender`、`ImageAnalysis`(AI 推断)、`GithubReadme/Commit/Issue`。受限页面（验证码、登录墙、空响应、403）记为 `restricted`，不计入"已检查"。

**正文保存**：保存抽取后的文本（压缩）与必要短摘录，不保存无界原始 HTML/截图；设置保留期（到期仅删正文，保留元数据、哈希与摘录，因为历史简报仍引用它们）。

## 3. 福利结构化与去重（规范 7.1/7.6）

每条 offer 记录：产品及版本、权益类型、标题、简明说明、数量/单位、适用模型、领取条件、地区/新老用户限制、是否绑卡/付费/实名/任务、领取方式与入口路径、兑换码、活动开始/截止、领取后有效期、首次发现时间、原文发布时间、最近验证时间、活动状态（有效/将过期/已结束/未知）、证据等级、三类链接（官方领取入口 / 官方公告原文 / 各原始线索来源）、已知未知项。**未知字段明确为"未确认"，不以模型猜测填充**；时间统一存带时区的 UTC，展示用配置时区；活动日期与采集日期分开。

- **活动身份键**：`offer_key = 规范化产品 | 权益类型 | 活动期(开始日或月份) | 限定(模型/人群/地区)`。身份要素不全时 `identity_confidence=low`，只建立"待核实关联"，不自动合并，避免把不同版本/人群/日期的活动错并。
- **同一活动多平台传播** → 一条 offer + 多条证据关系；不同说法 → 证据上的字段冲突记录。
- **实质变更**（额度、截止延长、资格变化、官方验证补齐、失效）→ 新版本 + `is_changed`；长期免费额度不每日当成新增；只有新增、变更、即将过期、新获官方确认值得进入日报。
- **链接三分类互不冒充**：每类可缺失；只知产品首页时标注"官网"，不标成领取直达；只知客户端内入口时写明路径，不生成网页链接；链接必须来自真实采集结果（出现在某条证据的正文或链接表中），并记录跳转/访问状态与是否需登录。

## 4. 交叉验证与等级计算（规范 7.2/7.5，程序决定）

Verifier Agent 负责找证据并提交"声明"：每条证据对哪些关键字段给出什么值（支持/冲突）、独立性判断线索（是否转载、引用了谁）、官方性依据。**最终等级由程序按规则计算**，模型置信度不是等级。

**官方性**：证据 URL 的主机属于该产品的官方域名集合（`products.official_domains`，来源注册表维护），**或**经 `link_ref` 从官方证据页面的链接链到达。聚合站/社区 URL 永远不是官方证据，即使内容与官网一字不差。

**独立性分组**：以下任一成立视为同一组（同一公告的传播不算多个独立来源）：① 内容指纹近似重复（标题+正文归一化后：SimHash 海明距离 ≤ 18 且长度可比作为预筛，再用字符 n-gram 集合的包含率 ≥ 0.8 确认——单纯的"海明距离 ≤ 3"对短文本和带附加框架的转载会大量漏判，实现时以实测校准）；② 页面显式引用/链接另一条证据 URL；③ 同一发布域名/账号；④ Verifier 声明为转载并给出原出处。官方证据之间不互为"独立来源"。

| 条件 | 等级 |
| --- | --- |
| 有官方证据，且有 ≥1 个**独立**非官方组支持关键字段且无未解决冲突 | **S** |
| 有官方证据（无独立支持） | **A** |
| 无官方证据，≥2 个相互独立的非官方组关键字段一致 | **B** |
| 仅 1 个非官方来源组，或关键证据不足 | **C** |
| 关键字段存在未解决冲突 | **D** |

**冲突处理**：有官方证据时以"适用版本与时效匹配"的官方说明为准并记录冲突；若独立来源**晚于**官方证据发布且与之冲突、又没有更晚的官方确认 → 未解决 → D；两份官方证据互相矛盾 → D。过期/取消的活动按活动状态归档，与等级分开。链接能打开 ≠ 福利真实可领：报告注明"仅验证公告，未实际领取"。

**验证预算内的诚实结论**：每个活动都主动检索官网及官方账号；未找到时记录"已尝试的官方范围、结论与缺口"，而不是硬找一个看似官方的链接。

## 5. 时效与跨日（规范 7.6）

区分：原文发布时间、首次发现时间、活动有效期、领取后额度有效期、最近验证时间、日报归属日期。默认回看 `LOOKBACK_HOURS`(72h) 并结合各来源最后成功水位。迟发现的仍有效活动标注原始发布时间与首次发现时间。运行开始时为到期的高价值/临近结束历史 offer 创建 `Recheck` 任务（`OFFER_RECHECK_DAYS`）更新状态；历史简报不删除、不改写。

## 6. 简报（规范 09）

邮件与 Web 使用**同一持久化快照**，顺序固定：① 今日重点可领福利（S/A 且有效，按时效与价值排序）② 其他新增/变更 ③ 即将过期 ④ 待验证/冲突但有价值的情报（明确标注）⑤ 采集与 Agent 统计 ⑥ 异常、恢复、强制干预、中断、延期和未覆盖说明。无新福利也生成简报，并区分"未发现"与"采集覆盖不足"。

- 事实、计数、链接、排序规则由程序从数据库生成；LLM 可选撰写简短中文短评（默认关闭；开启时长度受限、纯文本转义、失败自动跳过）。报告模型失败或 SMTP 不可用不影响已有福利与统计的确定性发布。
- 统计口径：来源按唯一 Source ID 计数（候选/启用/到期/尝试/原始成功/替代/部分/失败/延期）；覆盖率 = 原始成功 ÷ 到期；基础逻辑 Agent 数、派生/专业任务数、执行实例数、Worker 峰值分别统计；Token 取自服务端 usage（缓存与推理为子集，不重复相加；缺失标"未知"并给出缺失调用数）；成本估算注明计价来源、币种与时间。
- 历史快照不可被后续修订静默覆盖；活动当前状态另行计算并单独提示。

## 7. 邮件与投递（规范 9.3/9.4/9.6）

```
flowchart TD
  A[到达结算点] --> B[停止新增派生并结算]
  B --> C[冻结福利/证据/指标]
  C --> D[Reviewer 检查内容与缺口]
  D --> E[生成简报 HTML/纯文本]
  E --> F[持久化报告版本并发布 Web]
  F --> G{邮件启用 且 有收件人 且 SMTP 可用?}
  G -->|是| H[按收件人快照创建独立投递记录]
  G -->|否| I[记录未发送原因]
  H --> J[SMTP 投递 + 有限退避重试]
  J --> K[记录状态]
```

- 发件配置只在 `.env`，仅后端邮件模块使用；不传入 Agent 或浏览器。收件人在受保护的 SQLite 表，首次可由 `.env` 预置且不覆盖后续修改。
- 每个收件人单独发送（不相互暴露）；`(report_id, recipient_email)` 唯一，重启不会重复创建；修改收件人只影响之后创建的投递。
- SMTP 无法保证严格 exactly-once：连接被拒/认证失败/TLS 失败 → `Failed`（可重试）；数据已开始发送后的 I/O 异常 → `Uncertain`，**不自动重发**，由管理员确认后手动重发。
- SMTP 未配置、认证失败、限流不影响公开页面与已生成报告；后端只暴露脱敏状态。
- 邮件第一屏给出高价值福利、额度、条件、时间与直达链接；每条证据显示来源名、是否官方、是否参与验证、一致性和原文链接；不含收件列表、内部凭据、完整提示词或敏感原始日志。

## 8. 异常处理矩阵

| 异常 | 处理 | 用户可见结果 |
| --- | --- | --- |
| 单来源失败 | 任务进入恢复；其他来源不受影响 | 报告末尾异常明细 + 覆盖缺口 |
| Adapter/提供商故障 | 熔断 + 共享冷却；各来源分别记录缺口，可按故障域聚合展示 | "N 个来源因同一接口故障未覆盖" |
| 验证码/登录墙/访问控制 | 不绕过；改走其他授权渠道；全败则退出 | 记录受限页面与尝试方法 |
| Agent 循环/无进展 | 纠偏 → 重规划 → 终止；部分成果保留 | 干预记录（级别、原因、依据） |
| 模型请求失败/截断 | 记录已发生用量；有限重试；失败计入任务 | Token 统计含失败调用 |
| 硬截止 | 取消未完成任务，`Terminated(deadline)`/`Deferred` | 部分报告，明确缺口 |
| 数据库/磁盘全局故障 | 进入明确失败状态，停止不安全写入 | 不发送伪造"正常日报"；健康接口报错 |
| 进程重启 | 恢复未完成租约（沿用 run/任务 ID/预算）或结算 | 不重复创建基础任务/报告 |
| SMTP 故障 | 有限重试，状态不确定不自动重发 | Web 报告照常可读 |
| 管理认证未配置 | 全部管理接口 fail closed | 公开阅读不受影响 |
| 恶意网页指令/XSS/SSRF | 内容按不可信数据处理；URL 策略拒绝；输出全转义 | 拒绝记录（脱敏） |
