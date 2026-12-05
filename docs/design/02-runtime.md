# 02 多 Agent 运行时、调度、通信、监督与自主修正

> 对应规范第 04、05、06 章。本文定义"程序强制"如何落地，以及 AI 在其中拥有哪些真实自主权。

## 1. 什么算"独立 Agent"（规范 4.3 判定标准的实现）

对每个到期来源存在：**独立的模型决策上下文**（自己的会话消息、系统提示、工具结果）、**独立 Task ID**、**独立的观察/行动历史**（`tool_calls` 表按任务查询）、**独立预算与计数**（步数、Token、时间、恢复与干预计数）、**独立状态机与验收记录**。可单独暂停（Waiting）、恢复、验收、统计。物理 Worker、模型并发槽和浏览器在 Agent 之间复用，不维持 300 份常驻会话。

**禁止的做法（并且代码上做不到）**：把来源清单整体交给一个模型；用循环遍历 URL + 一次摘要冒充 Agent；基础任务因别的 Agent 找到同一福利而自动成功。

## 2. 任务模型

```rust
enum TaskKind   { SourceBase, Recovery, Explore, Verify, Recheck, Review, SourceValidate }
enum TaskStatus { Queued, Running, Waiting, Recovering, Verifying, Reviewing,
                  CompletedWithOffers, CompletedWithoutOffers, CompletedViaAlternative,
                  Partial, Failed, Terminated, Deferred }
```

- `Completed*` 三种是规范中的"Completed"总类的细分：原来源完成（有/无福利）、替代渠道完成。
- 终态：`Completed* | Partial | Failed | Terminated | Deferred`。运行结束时**每个基础任务必有一个终态**；因截止未执行 → `Deferred(reason=deadline)`，仍计入基础分母与覆盖缺口。
- 任务终态与福利验证状态相互独立。

每个任务记录：`run_id, kind, root_task_id, parent_task_id, depth, source_id, clue_key, priority, status, lease_owner, lease_generation(执行代次), lease_expires_at, heartbeat_at, 预算与计数, 屏蔽指纹集合, result, acceptance, terminal_reason, 时间戳`。根任务行上累计**整棵派生树**的步数/Token/时间/干预计数（派生、重启、转交、换模型都挂在同一根上，不会清零）。

```
stateDiagram-v2
    [*] --> Queued
    Queued --> Running: Worker 取得租约(代次+1)
    Running --> Waiting: 等待共享工具或协作证据(有超时)
    Waiting --> Running: 结果返回或超时
    Running --> Recovering: 采集异常
    Recovering --> Running: 新策略取得证据
    Recovering --> Failed: 方案耗尽
    Running --> Reviewing: 提交结果
    Reviewing --> Running: 验收不通过且有预算的补查
    Reviewing --> CompletedWithOffers: 程序验收通过
    Reviewing --> CompletedWithoutOffers: 程序验收通过
    Reviewing --> CompletedViaAlternative: 程序验收通过
    Reviewing --> Partial: 仅部分覆盖
    Running --> Terminated: 强制取消
    Waiting --> Terminated: 截止或取消
    Recovering --> Terminated: 干预无效
    Reviewing --> Terminated: 硬截止
    Queued --> Deferred: 未执行且预算/时间不足
```

## 3. 调度、租约与公平性

**派发**：单一调度循环（事件唤醒 + 250ms 轮询）。候选 = `Queued` 且到点且所属预算池有余额；排序 = 基础任务优先（P0 → P1，带等待时间老化防止饥饿），派生任务按价值/时效排序。领取用一条 CAS 更新（`WHERE id=? AND status='Queued'`），同时 `lease_generation+1`。

**资源类别分离**（避免浏览器占满导致轻量任务无法推进）：
- 活跃 Worker 槽 = `MAX_AGENT_WORKERS`（默认 4）；派生任务在仍有基础任务未终态时最多占用 `MAX_AGENT_WORKERS − 2` 个槽。
- LLM 并发 = 全局信号量 `MAX_LLM_CONCURRENCY`（默认 2），按调用获取、用完即还，不随 Worker 占用。
- HTTP 并发 = 全局信号量 `MAX_HTTP_CONCURRENCY`（默认 5）+ 同主机 1 并发（礼貌限速）。
- 浏览器 = 信号量 `MAX_BROWSER_CONCURRENCY`（默认 1），每次调用有超时；等待浏览器不让无关 HTTP Worker 停摆。
- 任务进入 `Waiting` 时释放 Worker 槽，事件到达或超时后重新入队。

**租约与代次**：Worker 每次工具/模型调用完成及每 5 秒更新心跳；心跳超过租约期 3 倍未更新 → 由收割器判定失联，按剩余预算/截止决定重新入队（代次再 +1）或 `Terminated(lease_lost)`。任务的一切写入都携带 `(task_id, generation)`，代次失效或取消令牌已触发后的写入一律拒绝；此前已提交的证据保留。

**互斥**：数据库对"活动 run"建唯一约束，同一时刻至多一轮运行；调度触发键唯一，重启不重复触发。

## 4. 单个 Source Agent 的执行契约（规范 4.3）

1. **建立上下文**：运行 ID、固定来源 ID 与配置版本、责任范围、检查时间窗（`LOOKBACK_HOURS` 与上次成功水位）、已知福利、来源历史与策略记忆、可用工具、强制目标与扩展目标、预算、黑板相关摘要、适配器健康（哪些渠道在冷却）。
2. **程序预取**（轻量来源）：运行时先抓取来源目标页/订阅并完成 HTML 抽取，结果作为第一条"工具结果"进入上下文并照常记入 `tool_calls`/`evidence`。Agent 仍独立判断材料是否充分、是否需要补充搜索和验证。未做任何"批量文本 → 主模型一次性摘要"。
3. **工具循环**：模型以 tool calling 选择动作；每个调用经校验 → 受控执行（超时、限流、取消）→ 落库 → 结果回填。步数、指纹、进展由监督层记录。
4. **受阻**：工具返回结构化错误（类别、脱敏信息、已试策略、可用替代、剩余预算），任务进入 `Recovering`，由 Agent 选择下一条路径；恢复成功回到 `Running`，原来源失败事实保留。
5. **提交**：必须调用结构化提交工具（`submit_result`），包含检查范围、已读条目、覆盖缺口、候选福利（附证据 ID 与触发片段）、线索、无福利依据。
6. **验收**：`Acceptance`（非 AI）读取工具调用与证据记录判定终态；不通过则在剩余预算内要求补查（`Reviewing → Running`），否则 `Partial`。
7. **收尾**：写终态、资源使用、后续线索；释放租约、并发槽、浏览器。派生任务独立完成，父任务不阻塞等待后代。

## 5. 工具契约（Tool Registry）

所有工具由 Rust 做参数校验、权限校验、SSRF/体积/时间限制、记录与进展评估；网页内容作为**不可信数据**包装在工具结果中，永不提升为系统指令。

| 工具 | 用途 | 关键约束 |
| --- | --- | --- |
| `fetch_url(url \| link_ref)` | 抓取网页并抽取正文/条目/链接/图片 | 仅 http/https；DNS 解析后校验 IP 并钉住已校验地址连接；逐跳校验重定向(≤5)；体积上限；超时；robots.txt；`link_ref` 指向已保存证据中的链接，用于建立"来自官方页面的链接链" |
| `read_feed(url \| autodiscover)` | RSS/Atom/JSON Feed → 条目 | 同上策略 |
| `github_query(repo, kind)` | README/提交/Issue/Release | 官方 API，令牌可选，遵守限流 |
| `web_search(query, …)` | 搜索 | 需要已配置的搜索提供商；结果记为"搜索摘要"类证据，不计为全文 |
| `render_page(url)` | 无头浏览器渲染动态页 | 浏览器信号量、超时、标签页上限、空闲回收 |
| `analyze_image(evidence_id, index)` | 海报/图片文字识别 | 视觉模型；结果标注为 AI 推断，不单独形成领取链接 |
| `publish_clue(clue)` | 向黑板发布结构化线索并申请派生任务 | 需含产品、疑似权益、原始出处、触发片段、下一步与理由 |
| `request_task(kind, target, reason)` | 申请探索/验证任务 | 深度、数量、去重、环路、预算审批 |
| `request_verification(offer_key, evidence_ids)` | 申请交叉验证 | 同一活动键复用同一验证任务 |
| `query_blackboard(filter)` | 读取与自己相关的线索/证据/结论 | 只返回匹配产品/线索/来源/根任务的条目 |
| `share_evidence(offer_key, evidence_ids, note)` | 把已有证据关联到活动 | 幂等 |
| `propose_config_change(...)` | 提出 L2/L3 修正 | 见第 9 节；L4 直接拒绝并记录 |
| `submit_result` / `submit_exploration` / `submit_verification` / `submit_review` / `submit_validation` | 结构化提交 | 类型化参数校验；终态由验收决定 |

`link_ref` 机制让"官方性"可被程序判定：从官方证据页面出发、经其页面内链接抓到的文档，记为官方链接链；Agent 手输的 URL 标记为 `typed`，不能仅凭声明算作官网已核验。

## 6. 通信：Event Bus + Blackboard + Task Delegation（规范 5.2/5.5）

- **事实在数据库**：`events`（追加写，幂等键唯一）、`clues`、`offers`、`offer_evidence`、`strategy_memory`。`tokio::sync::broadcast` 只做唤醒通知；通知丢失或重启后从表状态恢复。
- **事件**：`id, kind, sender_task, target_task/topic, ref ids(clue/offer/evidence/task), root_task, ts, idempotency_key, payload`。类型：`ClueDiscovered, EvidenceFound, VerificationRequested, VerificationCompleted, ConflictDetected, TaskDelegated, TaskRejected, StrategyCorrected, RecoverySucceeded, RecoveryFailed, TaskTerminated, TaskCompleted`。
- **按需读取**：`query_blackboard` 只返回与查询相关的条目，不把 300 个上下文合并成超长聊天记录；定向事件进入目标任务**收件箱**，在其下一次模型调用前以"黑板更新"注入。
- **典型时序**（规范 5.5）：FreeEgg Agent 发布 Qoder/WorkBuddy 两条线索并申请验证 → 运行时发现 Qoder 的基础任务正在运行且键相同 → 把线索附上 FreeEgg 的证据投递到 Qoder 任务的收件箱（订阅其验证结果），不新建重复任务；WorkBuddy 同理；未知产品进入探索队列 → 验证结果回写黑板 → 所有相关 Agent 可复用 → 程序按版本原子合并福利。
- **非阻塞**：任何 Agent 不需要等待其他 Agent 的回复才能结束基础检查；等待协作证据的任务进入 `Waiting`（有超时）并释放 Worker。
- **并发写同一福利**：稳定 ID + 事务 + 版本检查；新增证据以关联表追加，不允许后写覆盖先写；关键字段冲突显式记录。

### 去重的三类（规范 5.5）
1. 同一来源同一时间范围的采集 → 可复用（同 run 内同来源只一个基础任务）。
2. 同一活动的同一关键字段验证 → 可复用（`Verify` 任务按 `offer_key` 唯一；后到请求成为订阅者并附加证据）。
3. 不同来源对同一活动的独立证据获取 → **不去重**，否则丧失交叉验证。

### 环路与爆炸的拒绝
- **祖先链检测**：申请的任务键若已出现在自己的祖先链（含自身）上 → 拒绝 `delegation_cycle`。
- **全局委派边图**：run 内维护 `from_task → to_key` 边；新增边若成环 → 拒绝。A 委派 B、B 再委派 A 两次即被拒。
- **规范键去重**：`clue_key = hash(规范化产品 + 规范化权益 + 时间窗 + 地区)`；重复线索不产生重复任务。
- **上限**：`MAX_EXPLORATION_DEPTH`（3）、`MAX_DERIVED_TASKS_PER_ROOT`（6）、`MAX_DERIVED_TASKS_PER_RUN`（100）、每个 offer 的验证任务 ≤ 1 + 有限补查；同一福利无新独立信息时停止扩张。
- **禁止重建 Agent 重置深度/预算**：深度取父链，预算挂根任务。

新发现来源创建为候选，**不改变本次冻结的基础任务分母**；验证通过后在授权范围内才可启用（默认 `AUTO_ENABLE_DISCOVERED=false`，由管理员启用）。

## 7. 非 AI 监督与三级干预（规范 6.2/6.4）

**观测对象**（每次工具调用）：规范化指纹 = `(工具, 规范化目标 URL, 语义参数)`；结果类别（成功/空/错误/受阻/重复内容）；内容哈希；进展量。有效进展的**唯一**标准是可观测变化：新独立证据（新内容哈希）、可读条目增加、真实覆盖扩大（责任范围内新 URL 成功读取）、关键字段确认、线索/候选新增、任务终态。相同转载、相同失败、无关页面、重复的自然语言解释不算进展。

**检测项**：同指纹重复 ≥ `MAX_REPEAT_ACTIONS`；A/B 往返（2–3 循环）且无进展；连续无进展 ≥ `MAX_NO_PROGRESS_STEPS`；委派环路；递归层数/数量；同活动无止境验证；心跳丢失；工具挂起；资源超限。合法分页与限流后的有限重试依据"动作与状态变化"区分（例如分页 URL 不同且每次有新内容），但仍受总预算约束。

| 阶段 | 程序强制行为 | 记录 |
| --- | --- | --- |
| 检测 | 触发阈值，冻结本次异常决策上下文，已保存证据不受影响 | `interventions(level=1)` |
| 一级纠偏 | 注入"重复调用清单、已排除方法、未完成目标、剩余预算"，要求新策略 | `level=1` |
| 二级重规划 | 再次循环：取消当前计划，把无效指纹加入**屏蔽集合**（后续同指纹调用直接拒绝），保留上下文与预算 | `level=2` |
| 强制终止 | 干预达 `MAX_SUPERVISOR_INTERVENTIONS` 仍循环，或硬截止/硬预算/安全规则触发 → 取消令牌触发，回收浏览器/租约/并发槽，保存部分成果 | `level=3` |

硬截止、超预算、安全违规**直接终止**，不走完纠偏。取消真实传递到 HTTP 请求、模型请求、浏览器操作和子任务；若服务商已接收模型请求无法撤销，记录"可能已产生费用"，不假设取消即未消耗。程序可以使用 AI 辅助判断语义重复，但阈值与最终干预由代码决定。

## 8. 异常恢复是 AI 决策，不是重试脚本（规范 6.1/6.3）

```
flowchart TD
  A[工具/模型失败] --> B[程序归类: 网络/超时/HTTP/限流/验证码/登录墙/解析/SSRF拒绝/预算拒绝/提供商故障]
  B --> H[更新 Adapter 健康: 失败计数→熔断打开→冷却→半开探测]
  H --> C[结构化错误 + 已试策略 + 可用替代 + 剩余预算 返回给 Agent]
  C --> D{Agent 选择下一步}
  D --> E{程序允许且预算足够?}
  E -->|否| F[记录剩余缺口并结束/部分完成]
  E -->|是| G[受控工具执行]
  G --> I{取得新证据?}
  I -->|是| J[保存证据与恢复结果, 恢复成功事件, 回到 Running]
  I -->|否| D
```

- 运行时不无脑重复同一请求：仅对网络瞬时故障/超时/5xx/带 Retry-After 的 429 做**一次**带退避的同请求重试；其余由 Agent 换策略。相同失败指纹受 `MAX_REPEAT_ACTIONS` 限制。
- 上限：`MAX_RECOVERY_ATTEMPTS`（5）、`MAX_RECOVERY_SECONDS`（300）；全部继承根任务预算与截止。
- **共享健康**：同一 Adapter/提供商故障写入 `adapter_health` 并熔断；冷却期内其他 Agent 的同类调用立即得到 `provider_cooling(retry_after)` 而不再打接口。各来源仍各自记录真实覆盖缺口，共享健康绝不把受影响来源标记为成功。
- **独立 Recovery 任务**：基础任务因提供商冷却/瞬时故障快速失败且运行仍有时间与保留预算时，运行时为同一来源创建 `Recovery` 任务，冷却后重试或改用替代渠道；其证据计入该来源的验收。
- 遇到登录、人机验证、明确访问控制：允许经其他已授权接口、官网公告、公开索引获取同一线索，**不得绕过**；全部方法失败则退出并记录，不等待人工。若确实需要新增授权，仅在报告末尾提示。
- 每次异常记录来源、脱敏后的实际 URL、时间、错误类别、尝试方法与结果、替代渠道、是否恢复、剩余缺口、建议。异常明细置于邮件与简报末尾。

## 9. 自主修正权限（规范 5.3/5.6）

| 层级 | 允许 | 实现 |
| --- | --- | --- |
| L1 任务级 | 调整关键词、工具选择、查询路径、计划、补查 | 任务内即时生效，受权限与预算约束 |
| L2 策略级 | 修正页面解析配置、备用来源、提取与验证判断 | `propose_config_change` → `config_changes(Testing)` → 程序有限测试（按新策略抓取并检查可读性）→ 通过则作为新配置版本发布（备份原版本），失败回滚并保留记录 |
| L3 配置级 | 在批准边界内新增/启用已验证来源、调整频率与优先级、修复迁移入口 | 同上；频率限制在 [1, 30] 天且不得用于关闭困难来源；未验证修正只能用于限定试验或候选配置，不覆盖稳定配置 |
| L4 系统级 | 核心源码、监督规则、权限、预算上限、密钥、收件人、安全策略 | 只能提出建议（记录到 `config_changes(Proposal)` 供维护者查看），**不得自主修改**；工具调用越级直接拒绝并记录 |

修正流程：识别问题 → 提出修正 → 程序校验权限 → 备份原版本 → 有限测试 → 通过后应用 / 失败回滚 → 记录证据与经验。网页解析规则为受控的声明式配置，Agent 不能执行生成的脚本、任意代码或服务器命令。修正不得修改原始证据、历史报告、密钥、收件人、安全策略、强制覆盖清单、预算硬上限、干预次数上限。所有自动策略调整可在管理后台查看、撤回。

## 10. 预算（规范 6.5）

| 层级 | 约束 |
| --- | --- |
| 单次工具调用 | 超时、返回体积、重定向次数、并发、平台限流、robots |
| 单任务 | `MAX_AGENT_STEPS`、按类型时长（Source 120s / Explore 120s / Verify 300s / Recheck 120s / Review 600s）、模型调用数、Token、恢复与干预次数 |
| 根任务及派生树 | 深度、每根派生数、全部后代累计预算 ≤ `ROOT_BUDGET_FACTOR × MAX_AGENT_STEPS`、线索与消息数 |
| 来源/平台/提供商 | 共享并发、速率、失败冷却、每日配额 |
| 每日运行 | 时间窗（`MAX_RUN_MINUTES`，钳制不晚于报告预留）、派生上限、预算池划分、每日 Token/费用/搜索/媒体上限 |
| 服务器 | Worker、LLM 并发、HTTP 并发、浏览器实例与标签页、磁盘与日志保留 |

**预算池以"模型调用槽"计量**（每次真实模型调用计 1 槽，Token 另行记账）：`基础池 = N × MAX_AGENT_STEPS`；`探索池 = 基础池 × EXPLORATION_BUDGET_PERCENT / BASE_TASK_BUDGET_PERCENT`；`保留池 = 基础池 × (100 − BASE − EXPLORATION) / BASE_TASK_BUDGET_PERCENT`，供验证、恢复、补查、审查与报告使用。探索任务只能消耗探索池，**不可能**挤占基础任务预算；池耗尽时对应任务 `Deferred(budget_exhausted)`，优质线索持久化留待下次优先处理。

**每日硬上限**：`DAILY_LLM_TOKEN_LIMIT / DAILY_LLM_COST_LIMIT / DAILY_SEARCH_REQUEST_LIMIT / DAILY_MEDIA_REQUEST_LIMIT`，按配置时区自然日结算，数据库累计。留空表示未设置；**付费搜索/媒体能力必须配置对应的每日请求上限才启用**；模型调用本身始终受步数/时长/并发等可执行预算约束，Token/费用上限为其上的可选硬帽。超限时对应调用被拒绝，任务如实结算，报告照常生成。Agent 只能申请或选择用法，不能抬高任何硬上限。

## 11. 鼓励超额完成而不是刷数量（规范 5.7）

每个 Agent 的提示包含两层目标：**强制目标**（检查责任来源、证据质量、真实状态）与**扩展目标**（发现隐含福利、未知产品、更可靠的官方入口与证据补强）。质量评价仅在硬性验收通过后计算，依据独立、准确、可用的结果（新增且验证的福利、官方入口、独立证据贡献、首次发现延迟），大量重复活动、无法验证的消息或无效搜索不加分；基础任务未完成时额外探索成绩单列，不能补偿源覆盖。

复盘阶段按来源计算命中率、恢复成功率、独立证据贡献与成本：高命中/高贡献来源在预授权范围内获得更多探索资源；长期无产出来源仅可降频且保留周期性复查，Agent 不能永久关闭困难来源。

## 12. Orchestrator 与 Reviewer（AI 角色，权限受限）

- **Orchestrator**：运行开始后读取计划摘要、上轮未决线索与策略记忆，提交"编排建议"（探索优先级、希望优先追踪的线索、Discovery 来源的建议查询词）。程序只在其权限内采纳（排序提示、探索池内的分配建议），**不能删除强制任务或扩大权限**；编排失败则退回默认启发式排序。
- **Reviewer**：阶段 6 读取基础清单与结果、覆盖缺口、候选福利与证据一致性样本，提交"审查结论"；可在保留池预算内创建有限 `Recheck`，不能重置任务上限；审查失败不影响确定性报告生成。
