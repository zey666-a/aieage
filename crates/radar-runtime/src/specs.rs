//! Tool contracts offered to the model besides the collection tools of
//! [`radar_tools::tools::ToolRegistry`]: the blackboard (collaboration) tools
//! and the structured submit tools. Their schemas are typed; every argument is
//! validated by the program before anything is done with it.

use radar_llm::ToolSpec;
use serde_json::{json, Value};

pub mod tool {
    pub const PUBLISH_CLUE: &str = "publish_clue";
    pub const REQUEST_TASK: &str = "request_task";
    pub const REQUEST_VERIFICATION: &str = "request_verification";
    pub const QUERY_BLACKBOARD: &str = "query_blackboard";
    pub const SHARE_EVIDENCE: &str = "share_evidence";
    pub const PROPOSE_CONFIG_CHANGE: &str = "propose_config_change";
    pub const WAIT_FOR: &str = "wait_for";
    pub const SUBMIT_RESULT: &str = "submit_result";
    pub const SUBMIT_EXPLORATION: &str = "submit_exploration";
    pub const SUBMIT_VERIFICATION: &str = "submit_verification";
    pub const SUBMIT_RECHECK: &str = "submit_recheck";
    pub const SUBMIT_REVIEW: &str = "submit_review";
    pub const SUBMIT_VALIDATION: &str = "submit_validation";
    pub const SUBMIT_PLAN: &str = "submit_plan";
}

fn obj(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

fn s(desc: &str) -> Value {
    json!({ "type": "string", "description": desc })
}

fn sa(desc: &str, max_items: usize) -> Value {
    json!({ "type": "array", "items": { "type": "string", "maxLength": 400 }, "maxItems": max_items, "description": desc })
}

fn num(desc: &str) -> Value {
    json!({ "type": "number", "description": desc })
}

fn boolean(desc: &str) -> Value {
    json!({ "type": "boolean", "description": desc })
}

fn en(desc: &str, values: &[&str]) -> Value {
    json!({ "type": "string", "enum": values, "description": desc })
}

fn spec(name: &str, description: &str, parameters: Value) -> ToolSpec {
    ToolSpec::function(name, description, parameters)
}

fn link_schema() -> Value {
    obj(
        json!({
            "kind": en("链接分类：claim=领取直达入口；official=官方公告/规则原文；source=发现该活动的第三方页面", &["claim", "official", "source"]),
            "url": s("必须原样来自某条证据的正文或链接表（出现在工具结果里），不得自行拼接"),
            "label": s("链接的文字说明"),
            "requires_login": boolean("打开或领取是否需要登录"),
        }),
        &["kind", "url"],
    )
}

/// A benefit candidate. Unknown fields are omitted and named in
/// `unknown_fields`; the model never fills them by guessing.
pub fn candidate_schema() -> Value {
    obj(
        json!({
            "product": s("产品名称（如 Qoder、CodeBuddy）"),
            "product_version": s("适用的产品版本/套餐，如 IDE 插件版、CLI；不确定则省略"),
            "benefit_type": s("权益类型：free_tokens（赠送 tokens/积分）、free_quota（免费额度）、free_model（限时免费模型）、coupon（优惠券）、discount（折扣）、trial（试用）、redeem_code（兑换码）、event（活动）、other"),
            "category": s("福利分类，如 新用户福利 / 限时活动 / 长期免费 / 邀请奖励 / 学生权益"),
            "title": s("一句话标题（中文，≤60 字）"),
            "summary": s("简明说明：给谁、给什么、怎么领（中文，≤200 字）"),
            "trigger_excerpt": s("原文触发片段：必须逐字出现在所引用证据的正文里（≤200 字）"),
            "amount": num("数量，如 1000000；未写明则省略"),
            "unit": s("数量单位，如 tokens、次、元、美元"),
            "models": sa("适用模型列表", 20),
            "conditions": s("使用条件与限制"),
            "region": s("适用地区"),
            "eligibility": s("领取资格：新用户/老用户/学生/邀请者等"),
            "requires_card": boolean("是否需要绑定银行卡/支付方式"),
            "is_paid": boolean("是否属于付费内容（false 表示免费可领）"),
            "requires_real_name": boolean("是否需要实名认证"),
            "requires_tasks": s("需要完成的任务，如 邀请 3 名好友"),
            "claim_method": s("领取方式与入口路径（如 客户端 → 活动页 → 立即领取）"),
            "redemption_code": s("兑换码（原文明确给出时）"),
            "validity_after_claim": s("领取后额度有效期，如 30 天"),
            "standing": boolean("是否为长期有效的常驻权益（没有活动起止日期）。没有日期的限时活动不要设为 true"),
            "starts_at": s("活动开始时间，尽量用 RFC 3339（含时区）；原文只有日期时用 YYYY-MM-DD"),
            "ends_at": s("活动截止时间，尽量用 RFC 3339（含时区）；原文只有日期时用 YYYY-MM-DD；未知则省略"),
            "published_at": s("原文发布时间，尽量用 RFC 3339；未知则省略"),
            "links": { "type": "array", "items": link_schema(), "maxItems": 6, "description": "三类链接；每一类的 url 都必须出现在证据里" },
            "evidence_ids": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 12, "description": "支撑该福利的证据 ID（工具结果中返回的 evidence_id）" },
            "unknown_fields": sa("原文未说明、需要标注为未确认的字段名", 20),
        }),
        &["product", "benefit_type", "title", "summary", "trigger_excerpt", "evidence_ids"],
    )
}

const BLOCKED: &[&str] = &["captcha", "login", "forbidden", "rate_limited", "network", "timeout", "provider_cooling", "ssrf_rejected", "parse_error", "empty", "not_found", "other"];

/// Blackboard tools every agent may use.
pub fn collab_specs() -> Vec<ToolSpec> {
    vec![
        spec(
            tool::PUBLISH_CLUE,
            "向黑板发布一条结构化线索（发现了疑似福利/其他产品的活动），并申请由运行时决定是否派生探索任务或转交负责该产品的 Agent。线索必须附真实证据 ID 与原文触发片段。",
            obj(
                json!({
                    "product": s("线索涉及的产品"),
                    "benefit": s("疑似权益的一句话描述"),
                    "evidence_id": s("线索来源的证据 ID"),
                    "trigger_excerpt": s("原文触发片段：必须逐字出现在该证据正文里（≤200 字）"),
                    "next_step": s("建议的下一步（如何核实）"),
                    "reason": s("为什么值得追踪"),
                    "time_window": s("已知的时间范围，如 2026-12"),
                    "region": s("已知的地区限制"),
                }),
                &["product", "benefit", "evidence_id", "trigger_excerpt"],
            ),
        ),
        spec(
            tool::REQUEST_TASK,
            "申请一个派生任务：explore（探索某个产品/主题是否有可领福利）或 verify（对已有 offer_key 申请交叉验证）。运行时按深度、数量、去重、环路和预算审批。",
            obj(
                json!({
                    "kind": en("任务类型", &["explore", "verify"]),
                    "target": s("explore: 产品或主题；verify: 活动的 offer_key"),
                    "reason": s("申请理由（要核实什么）"),
                    "product": s("explore 时可选：明确的产品名"),
                    "benefit": s("explore 时可选：疑似权益"),
                    "evidence_id": s("可选：支持该申请的证据 ID"),
                    "offer_key": s("verify 时可选：对应的 offer_key"),
                }),
                &["kind", "target", "reason"],
            ),
        ),
        spec(
            tool::REQUEST_VERIFICATION,
            "为一个活动申请交叉验证（同一活动键复用同一验证任务；后来的申请作为订阅者并附加证据）。",
            obj(
                json!({
                    "offer_key": s("活动键（提交候选福利后由程序返回）"),
                    "evidence_ids": { "type": "array", "items": { "type": "string" }, "maxItems": 12, "description": "与该活动相关的已有证据 ID" },
                }),
                &["offer_key"],
            ),
        ),
        spec(
            tool::QUERY_BLACKBOARD,
            "按需读取与自己相关的线索、活动与结论（只返回匹配的条目）。在重复抓取或自行探索之前先查询，避免重复劳动。",
            obj(
                json!({
                    "product": s("按产品过滤"),
                    "offer_key": s("按活动键过滤"),
                    "clue_key": s("按线索键过滤"),
                    "source_id": s("按来源过滤"),
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "description": "每类最多返回条数" },
                }),
                &[],
            ),
        ),
        spec(
            tool::SHARE_EVIDENCE,
            "把已保存的证据关联到一个活动（幂等）。用于发现新证据但不需要自己验证的情况。",
            obj(
                json!({
                    "offer_key": s("活动键"),
                    "evidence_ids": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 12, "description": "证据 ID" },
                    "note": s("说明这批证据支持什么"),
                }),
                &["offer_key", "evidence_ids"],
            ),
        ),
        spec(
            tool::PROPOSE_CONFIG_CHANGE,
            "对来源配置提出 L2/L3 级修正建议（如修正抓取地址、备用策略、监控范围、检查频率）。程序会做有限测试，通过才应用；越级字段会被拒绝并仅记录为建议。",
            obj(
                json!({
                    "source_id": s("来源 ID"),
                    "field": en("要修改的字段", &["target_url", "strategies", "monitor_scope", "adapter", "check_interval_hours", "priority", "other"]),
                    "new_value": s("新值的字符串形式；strategies 用 JSON 数组 [{\"kind\":\"html|rss|json|github\",\"url\":\"...\",\"note\":\"...\"}]"),
                    "reason": s("为什么需要修正（发现了什么问题）"),
                    "evidence_id": s("可选：支持该修正的证据 ID"),
                }),
                &["source_id", "field", "new_value", "reason"],
            ),
        ),
        spec(
            tool::WAIT_FOR,
            "等待其他 Agent 的协作结果（例如负责该产品的基础任务、或某活动的验证任务）。任务会释放执行槽并进入等待，超时后自动继续；任何 Agent 都不必等待即可完成自己的基础检查。",
            obj(
                json!({
                    "what": en("等待对象", &["task", "offer", "clue"]),
                    "key": s("task: 任务 ID；offer: offer_key；clue: clue_key"),
                    "timeout_seconds": { "type": "integer", "minimum": 5, "maximum": 300, "description": "最长等待秒数" },
                }),
                &["what", "key"],
            ),
        ),
    ]
}

/// The structured submit tool of one task kind.
pub fn submit_spec(kind: &str) -> ToolSpec {
    use radar_db::repo::runs::task_kind as k;
    match kind {
        k::SOURCE_BASE | k::RECOVERY => spec(
            tool::SUBMIT_RESULT,
            "提交本次来源检查的最终结果（唯一的结束方式）。候选福利必须引用真实证据 ID 与逐字触发片段；没有福利也要如实提交覆盖情况与依据。",
            obj(
                json!({
                    "covered": boolean("责任来源是否被真实读取（受限页面不算）"),
                    "via_alternative": boolean("原始目标不可用时，是否通过替代渠道（官网/官方账号/订阅源等）完成了同一目的"),
                    "checked_urls": sa("已检查的证据 ID 列表", 40),
                    "coverage_gaps": sa("未覆盖的部分及原因", 20),
                    "no_benefit_basis": s("无福利时的依据：看了什么、时间窗内没有发现什么"),
                    "blocked_reason": en("无法完成时的主要原因类别", BLOCKED),
                    "candidates": { "type": "array", "items": candidate_schema(), "maxItems": 15, "description": "候选福利（可为空数组）" },
                    "notes": s("其他需要说明的情况"),
                }),
                &["covered", "checked_urls", "coverage_gaps", "candidates"],
            ),
        ),
        k::EXPLORE => spec(
            tool::SUBMIT_EXPLORATION,
            "提交探索任务的结论：线索是否指向真实可领福利。找到就必须附证据与候选福利；没有找到要如实说明搜索了什么。",
            obj(
                json!({
                    "clue_id": s("本任务对应的线索 ID"),
                    "outcome": en("结论", &["found", "nothing", "blocked"]),
                    "summary": s("结论说明（搜索了哪些范围、看到了什么）"),
                    "evidence_ids": { "type": "array", "items": { "type": "string" }, "maxItems": 20, "description": "本任务取得的证据 ID" },
                    "gaps": sa("未能覆盖的范围", 20),
                    "blocked_reason": en("受阻时的原因类别", BLOCKED),
                    "candidates": { "type": "array", "items": candidate_schema(), "maxItems": 10, "description": "找到的候选福利" },
                }),
                &["clue_id", "outcome", "summary", "evidence_ids"],
            ),
        ),
        k::VERIFY => spec(
            tool::SUBMIT_VERIFICATION,
            "提交交叉验证结论。每条证据说明它对哪些关键字段给出什么值、是否转载、引用了谁；最终等级由程序按规则计算。找不到官方证据时如实记录已尝试的范围与缺口。",
            obj(
                json!({
                    "offer_key": s("要验证的活动键"),
                    "official_search": obj(
                        json!({
                            "scope_tried": { "type": "array", "items": { "type": "string", "maxLength": 200 }, "minItems": 1, "maxItems": 12, "description": "已尝试的官方范围（官网哪些页面、哪些官方账号、哪些搜索词）" },
                            "found": boolean("是否找到官方证据"),
                            "note": s("说明"),
                        }),
                        &["scope_tried", "found"],
                    ),
                    "evidence": {
                        "type": "array",
                        "maxItems": 20,
                        "description": "每条证据的声明",
                        "items": obj(
                            json!({
                                "evidence_id": s("证据 ID"),
                                "is_reprint_of": s("若是转载：原出处的证据 ID 或 URL"),
                                "cites": sa("页面显式引用/链接的其他证据 URL", 10),
                                "claims": { "type": "array", "maxItems": 20, "items": obj(json!({ "field": s("字段：amount/ends_at/claim_method/eligibility/models/requires_card/region/starts_at/redemption_code"), "value": s("该证据给出的值，原文表述") }), &["field", "value"]) },
                                "supports": sa("该证据支持的字段名", 20),
                                "conflicts": sa("该证据与已有说法不一致的字段名", 20),
                                "note": s("备注（如：官方公告页、第三方转载、用户发帖）"),
                            }),
                            &["evidence_id"],
                        ),
                    },
                    "conclusion": s("结论说明（验证到什么程度、缺口是什么）"),
                }),
                &["offer_key", "official_search", "evidence", "conclusion"],
            ),
        ),
        k::RECHECK => spec(
            tool::SUBMIT_RECHECK,
            "提交复查结论：活动当前是否仍有效、已结束或发生了变更（必须附本次取得的证据）。",
            obj(
                json!({
                    "offer_key": s("复查的活动键"),
                    "activity": en("当前活动状态", &["active", "ended", "changed", "unknown"]),
                    "evidence_ids": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 12, "description": "本次取得的证据 ID" },
                    "note": s("依据说明"),
                    "candidates": { "type": "array", "items": candidate_schema(), "maxItems": 3, "description": "活动发生变更时：变更后的完整福利信息" },
                }),
                &["offer_key", "activity", "evidence_ids", "note"],
            ),
        ),
        k::REVIEW => spec(
            tool::SUBMIT_REVIEW,
            "提交审查结论：检查本轮结果、覆盖缺口与福利/证据一致性；可在保留池预算内申请有限的复查任务。",
            obj(
                json!({
                    "summary": s("总体结论"),
                    "findings": {
                        "type": "array",
                        "maxItems": 30,
                        "items": obj(json!({ "severity": en("级别", &["info", "warning", "error"]), "message": s("发现的问题"), "ref": s("相关对象：offer_key / source_id / clue_id") }), &["severity", "message"]),
                    },
                    "rechecks": { "type": "array", "maxItems": 5, "items": obj(json!({ "offer_key": s("需要复查的活动键"), "reason": s("复查理由") }), &["offer_key", "reason"]) },
                }),
                &["summary", "findings"],
            ),
        ),
        k::SOURCE_VALIDATE => spec(
            tool::SUBMIT_VALIDATION,
            "提交对候选来源的识别结论：它是什么、是否可读、是否与 AI 编程工具福利相关、应如何监控。",
            obj(
                json!({
                    "readable": boolean("目标是否可被程序读取（受限页面、空页为 false）"),
                    "source_kind": en("来源类型", &["official_site", "official_blog", "vendor_docs", "changelog", "pricing", "aggregator", "community", "media", "account", "docs", "other"]),
                    "is_relevant": boolean("是否可能发布 AI 编程工具的可领福利/额度/活动信息"),
                    "product": s("若属于某个产品：产品名"),
                    "official_account": obj(json!({ "platform": s("平台，如 微信公众号 / 小红书 / GitHub / X"), "handle": s("账号名或 handle") }), &["platform", "handle"]),
                    "entry_url": s("建议监控的入口 URL：必须出现在本次抓取结果的链接或正文中"),
                    "adapter": en("建议的读取方式", &["html", "rss", "json", "github", "browser", "media", "auto"]),
                    "monitor_scope": s("建议监控范围（如 活动页、定价页、更新日志）"),
                    "restriction": en("不可读时的限制类型", &["captcha", "login", "forbidden", "rate_limited", "empty", "network", "timeout", "other"]),
                    "note": s("依据说明"),
                }),
                &["readable", "source_kind", "is_relevant", "note"],
            ),
        ),
        _ => spec(
            tool::SUBMIT_PLAN,
            "提交编排建议：本轮探索的优先级、希望优先追踪的线索、对发现类来源的建议查询词。程序只在自己的权限内采纳建议，不会删除强制任务或扩大权限。",
            obj(
                json!({
                    "priorities": { "type": "array", "maxItems": 20, "items": obj(json!({ "product": s("产品或主题"), "reason": s("为什么优先") }), &["product", "reason"]) },
                    "clues": sa("希望优先追踪的线索键或描述", 20),
                    "suggested_queries": { "type": "array", "maxItems": 10, "items": obj(json!({ "product": s("产品"), "query": s("建议的搜索词") }), &["product", "query"]) },
                    "notes": s("其他建议"),
                }),
                &["priorities"],
            ),
        ),
    }
}

/// Schema of one local tool's arguments.
pub fn args_schema(spec: &ToolSpec) -> Value {
    spec.function.parameters.clone()
}

/// Validates arguments against a schema; the message names the offending field.
pub fn validate(schema: &Value, args: &Value) -> Result<(), String> {
    radar_tools::tools::validate_schema(schema, args, "arguments")
}

/// Normalises a date given by the model: RFC 3339 passes through (converted
/// to UTC), `YYYY-MM-DD` becomes midnight UTC, anything else is `None`.
pub fn parse_date_arg(v: Option<&str>) -> Option<String> {
    let s = v?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(radar_core::clock::fmt_sql(&d.with_timezone(&chrono::Utc)));
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Some(radar_core::clock::fmt_sql(&d.and_hms_opt(0, 0, 0)?.and_utc()));
    }
    chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").ok().map(|d| radar_core::clock::fmt_sql(&d.and_utc()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_are_valid_objects_and_validation_names_the_field() {
        for t in collab_specs() {
            assert_eq!(t.function.parameters["type"], "object");
            assert_eq!(t.function.parameters["additionalProperties"], false);
        }
        let submit = submit_spec(radar_db::repo::runs::task_kind::SOURCE_BASE);
        assert_eq!(submit.function.name, tool::SUBMIT_RESULT);
        let schema = args_schema(&submit);
        assert!(validate(&schema, &json!({ "covered": true, "checked_urls": [], "coverage_gaps": [], "candidates": [] })).is_ok());
        let err = validate(&schema, &json!({ "covered": true, "checked_urls": [], "coverage_gaps": [], "candidates": [], "bogus": 1 })).unwrap_err();
        assert!(err.contains("bogus"), "{err}");
        let bad = validate(&schema, &json!({ "covered": "yes", "checked_urls": [], "coverage_gaps": [], "candidates": [] })).unwrap_err();
        assert!(bad.contains("covered"), "{bad}");
        let nested = validate(&schema, &json!({ "covered": true, "checked_urls": [], "coverage_gaps": [], "candidates": [{ "product": "Qoder" }] })).unwrap_err();
        assert!(nested.contains("candidates[0]") && nested.contains("benefit_type"), "{nested}");
    }

    #[test]
    fn date_arguments_are_normalised_or_rejected() {
        assert_eq!(parse_date_arg(Some("2026-12-31T23:59:59+08:00")).as_deref(), Some("2026-12-31T15:59:59.000Z"));
        assert_eq!(parse_date_arg(Some("2026-12-01")).as_deref(), Some("2026-12-01T00:00:00.000Z"));
        assert_eq!(parse_date_arg(Some("end of year")), None);
        assert_eq!(parse_date_arg(None), None);
    }
}
