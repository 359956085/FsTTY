//! Local modal state; Confirm merges into a parent permission draft, never into the database.
use crate::{
    mcp_command_policy::{normalize_policy, MAX_RULES_PER_LIST},
    mcp_permissions::{permission, Status},
    models::{
        AppError, McpCommandMatchType, McpCommandPolicy, McpCommandPolicyMode, McpCommandRule,
    },
};
#[derive(Clone, Debug)]
pub struct Draft {
    pub group: String,
    pub revision: u64,
    pub value: McpCommandPolicy,
}
impl Draft {
    pub fn open(status: &Status, group: &str) -> Result<Self, AppError> {
        if status.busy
            || status.stale
            || !status
                .snapshot
                .as_ref()
                .is_some_and(|s| s.groups.iter().any(|g| g == group))
        {
            return Err(AppError::Busy(
                "Load permission groups first / 请先读取权限分组".into(),
            ));
        }
        Ok(Self {
            group: group.into(),
            revision: status.revision,
            value: permission(&status.draft, group).command_policy,
        })
    }
    pub fn rules(&self) -> &[McpCommandRule] {
        match self.value.mode {
            McpCommandPolicyMode::Allow => &self.value.allow_rules,
            McpCommandPolicyMode::Exclude => &self.value.exclude_rules,
        }
    }
    fn rules_mut(&mut self) -> &mut Vec<McpCommandRule> {
        match self.value.mode {
            McpCommandPolicyMode::Allow => &mut self.value.allow_rules,
            McpCommandPolicyMode::Exclude => &mut self.value.exclude_rules,
        }
    }
    pub fn mode(&mut self, index: i32) -> Result<(), AppError> {
        self.value.mode = match index {
            0 => McpCommandPolicyMode::Allow,
            1 => McpCommandPolicyMode::Exclude,
            _ => {
                return Err(AppError::Validation(
                    "Invalid policy mode / 策略模式无效".into(),
                ))
            }
        };
        Ok(())
    }
    pub fn add(&mut self) -> Result<usize, AppError> {
        let rules = self.rules_mut();
        if rules.len() >= MAX_RULES_PER_LIST {
            return Err(AppError::Validation(
                "Maximum 1000 rules per list / 每个列表最多 1000 条规则".into(),
            ));
        }
        rules.push(McpCommandRule {
            match_type: McpCommandMatchType::Exact,
            pattern: String::new(),
        });
        Ok(rules.len() - 1)
    }
    pub fn edit(
        &mut self,
        index: usize,
        kind: Option<i32>,
        text: Option<String>,
    ) -> Result<(), AppError> {
        let r = self
            .rules_mut()
            .get_mut(index)
            .ok_or_else(|| AppError::Validation("Rule no longer exists / 规则已不存在".into()))?;
        if let Some(k) = kind {
            r.match_type = match k {
                0 => McpCommandMatchType::Exact,
                1 => McpCommandMatchType::Glob,
                _ => {
                    return Err(AppError::Validation(
                        "Invalid match type / 匹配类型无效".into(),
                    ))
                }
            };
        }
        if let Some(t) = text {
            r.pattern = t;
        }
        Ok(())
    }
    pub fn remove(&mut self, index: usize) -> Result<(), AppError> {
        let r = self.rules_mut();
        if index >= r.len() {
            return Err(AppError::Validation(
                "Rule no longer exists / 规则已不存在".into(),
            ));
        }
        r.remove(index);
        Ok(())
    }
    pub fn normalized(&self) -> Result<McpCommandPolicy, AppError> {
        normalize_policy(self.value.clone())
    }
    pub fn import(&mut self, policy: McpCommandPolicy) -> Result<(), AppError> {
        self.value = normalize_policy(policy)?;
        Ok(())
    }
}
#[cfg(test)]
mod tests;
