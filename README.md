# AI 鸡蛋雷达（AI Egg Radar）

面向 AI 编程工具免费福利（tokens/额度/限时免费模型/兑换码/活动）的多 Agent 自动采集、交叉验证、简报生成与邮件推送系统。

## 目录结构

- `crates/radar-core`：可执行文件同目录 `.env` 配置加载、脱敏、时间与 ID
- `crates/radar-db`：SQLite WAL 迁移、来源注册表（内置 300 候选）、运行/任务/证据/事件/福利/简报/策略记忆仓储
- `crates/radar-llm`：计量式 OpenAI 兼容模型网关与用量台账
- `crates/radar-tools`：SSRF 防护 HTTP、HTML/Feed/JSON 抽取、熔断、搜索、GitHub、无头 Chrome 出口代理、视觉理解
- `crates/radar-runtime`：冻结基础任务、租约/代次/心跳、独立 Agent 循环、黑板与派生审批、三级非 AI 监督、证据评级、简报与来源验证
- `crates/radar-mail`：SMTP 投递队列（`lettre`）、限次退避重试与幂等保护
- `crates/radar-web`：Axum HTTP API、SSE 实时进度、Argon2 口令会话与 CSRF 防护、静态 SPA 托管
- `crates/radar-app` & `apps/ai-egg-radar`：CLI 与主程序入口
- `crates/radar-testkit`：进程内测试工具与端到端验收测试
- `web/`：Vue 3 + TypeScript + Vite 前端

## 构建与运行

### 1. 构建前端

```bash
cd web
npm ci
npm run typecheck
npm run build
```

### 2. 构建后端

```bash
cargo build --release --bin ai-egg-radar
```

### 3. 配置 `.env`

将 `.env.example` 复制为可执行文件同目录下的 `.env`，并使用以下命令生成管理口令哈希与会话密钥：

```bash
ai-egg-radar hash-password
ai-egg-radar gen-session-key
ai-egg-radar check-config
ai-egg-radar doctor
```

### 4. 启动服务

```bash
ai-egg-radar serve
```

其他常用命令：

- `ai-egg-radar run [--send-mail]`：立即执行一次采集并生成简报
- `ai-egg-radar validate [--enable-valid]`：批量验证候选来源
- `ai-egg-radar import-seed`：幂等导入内置 300 候选来源

## 测试

```bash
cargo test --workspace
```
