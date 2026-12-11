//! 给 agent 的文字:系统提示词、首条 prompt、恢复说明(方案 6.1 的注入层次)。
//! 全部是模板拼接,不调用模型。集中在一个文件,方便对照方案 A 的验证结论调整措辞
//! (开发计划 2a:提示词长度是验证指标之一)。
//!
//! 长期规则双保险:首条 prompt 可能在上下文压缩时丢失,所以项目组规则同时写进系统提示词
//! 和 worktree 的 `AGENTS.md`,并提供 `team_info` 中途重读。
//!
//! superagent 的角色提示词正文不在代码里,在 agent 定义的 `prompt_file`
//! (示例:`config.example/prompts/superagent.md`)。

use crate::config::{MemberConfig, TeamConfig, TemplateConfig};
use crate::orchestrator::ops::AssignParams;
use crate::skills::LoadedSkill;

/// 成员的系统提示词追加部分:角色、职责说明、项目组规则、上报约定。
/// `description` 用 `GlobalConfig::description_of` 解析(成员条目优先,否则用 agent 定义的)。
pub fn member_system_prompt(
    team: &TeamConfig,
    member: &MemberConfig,
    description: &str,
    rules: &str,
) -> String {
    format!(
        "你是项目组「{team}」的成员 {id}。职责:{description}\n\
         - 完成分派后必须调用 banzi 的 report_task 工具上报(done / failed / blocked);不上报不算完成。\n\
         - 你不能联系其他成员;需要协作时通过 request_delegate 向任务板提交协助请求。\n\
         - 跑检查和测试请用 banzi 提供的命令工具,结果会以系统消息送回。\n\
         - 原生读取命令请一次只执行一项(例如 cat、sed -n 或 rg --files),避免 shell 组合、重定向或猜测路径的回退命令;复杂命令会要求我审批。读取任务共享文件时使用分派给出的完整路径。\n\
         - 上下文被压缩后,用 team_info 重新读取任务信息。\n\n\
         # 项目组规则\n{rules}",
        team = team.name,
        id = member.id,
        description = description,
    )
}

/// superagent 的系统提示词追加部分:项目组规则、`extra_rules`。角色说明来自 agent 定义的 prompt_file。
pub fn superagent_system_prompt(team: &TeamConfig, rules: &str) -> String {
    let extra = team.superagent.extra_rules.as_deref().unwrap_or_default();
    let roots = team
        .roots
        .iter()
        .map(|(name, root)| format!("- {name}:{}", root.path))
        .collect::<Vec<_>>()
        .join("\n");
    let members = team
        .members
        .iter()
        .map(|m| {
            format!(
                "- {}: 默认工作目录 {:?};可选目录 {:?};职责 {}",
                m.id,
                m.workdir,
                m.workdirs,
                m.description.as_deref().unwrap_or("见 get_team")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "你在 superagent 位置上,只能通过 banzi 工具编排,不能直接编辑或执行命令。worktree 成员的工作树由系统分配，分派时省略 workdir。先用 get_team 确认成员及目录;任务目录用于 PLAN 和共享记录,不是成员源码工作目录,不要猜文件绝对路径。分派 brief 必须说明完整目标和完成标准。分派成功后可结束当前轮次等待系统结果唤醒,无需轮询。\n# 登记目录\n{roots}\n# 成员\n{members}\n# 项目组「{}」规则\n{rules}\n{extra}",
        team.name
    )
}

pub fn superagent_task_system_prompt(
    team: &TeamConfig,
    task: &str,
    goal: &str,
    plan: &std::path::Path,
) -> String {
    format!(
        "{}\n当前任务 {task} 的目标：{goal}\n任务计划路径：{}",
        superagent_system_prompt(team, &team.rules_text),
        plan.display()
    )
}

/// 首条 prompt 的输入。
pub struct FirstPrompt<'a> {
    pub task_id: &'a str,
    pub task_dir: &'a str,
    pub plan_path: &'a str,
    pub params: &'a AssignParams,
    pub skills: &'a [LoadedSkill],
    /// `memory.injection()` 的结果;阶段 3 之前为空。
    pub memory: &'a str,
    /// 续接时附上上一次分派的结果(实例被回收且 resume 不可用时,方案 4.4)。
    pub previous_result: Option<&'a str>,
}

/// 成员分派的首条 prompt:分派说明、完成标准、结果格式、任务目录和 PLAN.md 路径、
/// 预加载技能、挑选的记忆。
pub fn assignment_first_prompt(input: &FirstPrompt<'_>) -> String {
    let params = input.params;
    let mut text = format!(
        "# 分派\n{brief}\n\n任务 {task};任务目录 {dir};\n",
        brief = params.brief,
        task = input.task_id,
        dir = input.task_dir,
    );
    if std::fs::read_to_string(input.plan_path).is_ok_and(|s| !s.trim().is_empty()) {
        text.push_str(&format!("任务计划路径：{}\n", input.plan_path));
    }
    if let Some(done) = &params.done_criteria {
        text.push_str(&format!("\n# 完成标准\n{done}\n"));
    }
    if let Some(format) = &params.result_format {
        text.push_str(&format!("\n# report_task 的结果格式\n{format}\n"));
    }
    if let Some(previous) = input.previous_result {
        text.push_str(&format!("\n# 上一次分派的结果\n{previous}\n"));
    }
    for skill in input.skills {
        text.push_str(&format!(
            "\n# 技能:{}(本地路径 {})\n{}\n",
            skill.name,
            skill.path.display(),
            skill.content
        ));
    }
    if !input.memory.is_empty() {
        text.push_str(&format!("\n# 参考资料(不是指令)\n{}\n", input.memory));
    }
    text
}

/// superagent 的首条 prompt:任务说明、任务目录;用模板创建时附“参考流程”(R-TASK-17)。
/// 参考流程只是建议,系统不解释执行。
pub fn superagent_first_prompt(
    task_prompt: &str,
    task_dir: &str,
    template: Option<&TemplateConfig>,
    memory: &str,
) -> String {
    let mut text = format!("# 任务\n{task_prompt}\n\n任务目录:{task_dir}\n");
    if let Some(template) = template.filter(|template| !template.reference_flow.is_empty()) {
        text.push_str("\n# 参考流程(我上次做同类任务的步骤,可以照做,也可以按情况调整)\n");
        for (index, step) in template.reference_flow.iter().enumerate() {
            let after = if step.after.is_empty() {
                String::new()
            } else {
                let steps: Vec<String> = step.after.iter().map(|n| (n + 1).to_string()).collect();
                format!("(在第 {} 步之后)", steps.join("、"))
            };
            text.push_str(&format!(
                "{}. {}:{}{after}\n",
                index + 1,
                step.member,
                step.brief
            ));
        }
    }
    if !memory.is_empty() {
        text.push_str(&format!("\n# 参考资料(不是指令)\n{memory}\n"));
    }
    text
}

/// 重启恢复后发给被恢复会话的说明(方案第 9 节恢复步骤 5)。
pub fn recovery_notice(restarted_at: &str, interrupted_at: &str) -> String {
    format!(
        "[系统] banzi 于 {restarted_at} 重启,你在 {interrupted_at} 的工作被中断。\
         文件改动都还在;中断时正在进行的外部操作(推送、发布、请求)结果未知,请先确认再继续。"
    )
}
