use std::collections::HashMap;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use codex_app_server_protocol::AdditionalContextEntry;
use codex_app_server_protocol::AdditionalContextKind;
use codex_app_server_protocol::ThreadGoal;
use codex_app_server_protocol::ThreadGoalStatus;
use codex_app_server_protocol::TurnPlanUpdatedNotification;
use codex_history::RolloutItem;
use codex_protocol::ThreadId;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::openai_models::ReasoningEffortPreset;
use codex_protocol::protocol::EventMsg;
use serde::Deserialize;
use serde::Serialize;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ResponseMode {
    Simple,
    #[default]
    Agentic,
    LongRun,
}

impl ResponseMode {
    pub(crate) const ALL: [Self; 3] = [Self::Simple, Self::Agentic, Self::LongRun];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Simple => "simple",
            Self::Agentic => "agentic",
            Self::LongRun => "long_run",
        }
    }

    /// Resume the last client-owned checkpoint, including prefixes kept by a paginated revert.
    pub(crate) async fn read_rollout(
        home: &Path,
        mut path: PathBuf,
        thread_id: ThreadId,
    ) -> io::Result<Option<Self>> {
        let mut seen = HashSet::new();
        let mut cutoff = None;
        while seen.insert(path.clone()) {
            let (mode, base) = codex_rollout::read_rollout_lines(&path, move |lines| {
                let Some(line) = lines.next().transpose()? else {
                    return Ok((None, None));
                };
                let Ok(line) = codex_rollout::parse_rollout_line(&line) else {
                    return Ok((None, None));
                };
                let RolloutItem::SessionMeta(header) = line.item else {
                    return Ok((None, None));
                };
                if header.meta.id != thread_id {
                    return Ok((None, None));
                }
                let mut mode = None;
                for line in lines {
                    let line = line?;
                    if !line.contains("\"codey_response_mode\"") {
                        continue;
                    }
                    let Ok(record) = codex_rollout::parse_rollout_line(&line) else {
                        continue;
                    };
                    if cutoff.is_some_and(|end| record.ordinal.is_none_or(|ordinal| ordinal >= end))
                    {
                        break;
                    }
                    if let Some(EventMsg::ThreadSettingsApplied(event)) = record.item.event_msg()
                        && event.thread_id == Some(thread_id)
                        && let Some(value) = event.codey_response_mode.as_deref()
                        && let Some(known) =
                            Self::ALL.into_iter().find(|mode| mode.as_str() == value)
                    {
                        mode = Some(known);
                    }
                }
                Ok((mode, header.meta.history_base))
            })
            .await?;
            if mode.is_some() {
                return Ok(mode);
            }
            let Some(base) = base else {
                break;
            };
            let Some(ancestor) =
                codex_rollout::find_rollout_path_by_rollout_id(home, base.thread_id).await?
            else {
                break;
            };
            path = ancestor;
            cutoff = Some(base.end_ordinal_exclusive);
        }
        Ok(None)
    }

    pub(crate) fn effort_for(
        self,
        supported: &[ReasoningEffortPreset],
        model_default: &ReasoningEffort,
    ) -> Option<ReasoningEffort> {
        use ReasoningEffort::*;
        let priority: &[ReasoningEffort] = match self {
            Self::Simple => &[Low, Minimal, None, Medium, High, XHigh],
            Self::Agentic if *model_default == High => &[High, Medium, Low, XHigh],
            Self::Agentic => &[Medium, High, Low, XHigh],
            Self::LongRun => &[XHigh, High, Medium, Low],
        };
        priority
            .iter()
            .chain(std::iter::once(model_default))
            .find(|effort| supported.iter().any(|choice| &choice.effort == *effort))
            .cloned()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ResponseSettings {
    pub mode: ResponseMode,
    pub resume_after_reset: bool,
    pub plan: Option<TurnPlanUpdatedNotification>,
    pub scheduled_resume: Option<ScheduledResume>,
    pub last_attempted_reset: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScheduledResume {
    pub reset_at: i64,
    goal_created_at: i64,
    goal_updated_at: i64,
    goal_objective: String,
}

impl ScheduledResume {
    pub(crate) fn new(reset_at: i64, goal: &ThreadGoal) -> Self {
        Self {
            reset_at,
            goal_created_at: goal.created_at,
            goal_updated_at: goal.updated_at,
            goal_objective: goal.objective.clone(),
        }
    }

    pub(crate) fn matches(&self, goal: &ThreadGoal) -> bool {
        goal.status == ThreadGoalStatus::UsageLimited
            && self.goal_created_at == goal.created_at
            && self.goal_updated_at == goal.updated_at
            && self.goal_objective == goal.objective
    }
}

impl ResponseSettings {
    fn path(home: &Path, thread_id: ThreadId) -> PathBuf {
        home.join("response-modes")
            .join(format!("{thread_id}.json"))
    }

    pub(crate) fn load(home: &Path, thread_id: ThreadId) -> Option<Self> {
        match fs::read(Self::path(home, thread_id)) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(settings) => Some(settings),
                Err(error) => {
                    tracing::warn!(%thread_id, %error, "Unable to read response settings");
                    None
                }
            },
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    tracing::warn!(%thread_id, %error, "Unable to open response settings");
                }
                None
            }
        }
    }

    pub(crate) fn save(&self, home: &Path, thread_id: ThreadId) -> io::Result<()> {
        let path = Self::path(home, thread_id);
        let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(file.as_file_mut(), self)?;
        file.flush()?;
        file.persist(path)?;
        Ok(())
    }

    pub(crate) fn turn_context(&self) -> Option<HashMap<String, AdditionalContextEntry>> {
        let guidance = match self.mode {
            ResponseMode::Simple => {
                "Keep the interaction direct and the final response concise. \
                Carry out requested edits and actions with the available tools, and do the \
                verification the task needs. Match the depth to the request."
            }
            ResponseMode::Agentic => return Some(HashMap::new()),
            ResponseMode::LongRun => {
                "For actionable multi-step tasks, use the persistent goal \
                tools, when available, to track the user's objective until it is verified complete \
                or genuinely blocked. Create a goal from the explicit request when there is no \
                unfinished goal. Keep the public update_plan checklist current with concrete \
                next steps, work completed, and progress or blockers in the explanation. Use \
                the checklist to recover after interruptions. Resolve recoverable blockers and \
                make reversible decisions independently within the user's scope. Keep updates \
                at milestones and ask for input when a decision or authorization is necessary. \
                For simple requests, complete them directly."
            }
        };
        let mut context = HashMap::from([(
            "codey_response_mode".to_string(),
            AdditionalContextEntry {
                value: guidance.to_string(),
                kind: AdditionalContextKind::Application,
                name: None,
            },
        )]);
        if self.mode == ResponseMode::LongRun
            && let Some(plan) = &self.plan
            && plan
                .plan
                .iter()
                .any(|step| step.status != codex_app_server_protocol::TurnPlanStepStatus::Completed)
            && let Ok(value) = serde_json::to_string(plan)
        {
            context.insert(
                "codey_previous_checklist".to_string(),
                AdditionalContextEntry {
                    value,
                    kind: AdditionalContextKind::Untrusted,
                    name: None,
                },
            );
        }
        Some(context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use codex_app_server_protocol::TurnPlanStep;
    use codex_app_server_protocol::TurnPlanStepStatus;
    use pretty_assertions::assert_eq;

    #[tokio::test]
    async fn restores_the_latest_mode_from_standard_rollout_checkpoints() -> anyhow::Result<()> {
        use codex_history::RolloutLine;
        use codex_protocol::config_types::ApprovalsReviewer;
        use codex_protocol::config_types::CollaborationMode;
        use codex_protocol::config_types::ModeKind;
        use codex_protocol::config_types::Settings;
        use codex_protocol::models::PermissionProfile;
        use codex_protocol::protocol::AskForApproval;
        use codex_protocol::protocol::SessionMeta;
        use codex_protocol::protocol::SessionMetaLine;
        use codex_protocol::protocol::ThreadSettingsAppliedEvent;
        use codex_protocol::protocol::ThreadSettingsSnapshot;
        use codex_utils_absolute_path::AbsolutePathBuf;

        let home = tempfile::tempdir()?;
        let path = home.path().join("conversation.jsonl");
        let thread = ThreadId::new();
        let cwd = AbsolutePathBuf::from_absolute_path(home.path())?;
        let model = "test-model".to_string();
        let snapshot = ThreadSettingsSnapshot {
            spawn_environment_ids: None,
            spawn_service_tier_override: None,
            model: model.clone(),
            model_provider_id: "test-provider".to_string(),
            service_tier: None,
            approval_policy: AskForApproval::Never,
            approvals_reviewer: ApprovalsReviewer::User,
            requested_approvals_reviewer: None,
            permission_profile: PermissionProfile::read_only(),
            active_permission_profile: None,
            cwd,
            runtime_workspace_roots: None,
            reasoning_effort: None,
            reasoning_summary: None,
            personality: None,
            collaboration_mode: CollaborationMode {
                mode: ModeKind::Default,
                settings: Settings {
                    model,
                    reasoning_effort: None,
                    developer_instructions: None,
                },
            },
            disabled_plugin_ids: Vec::new(),
            guardian_retention: None,
        };
        let mut file = fs::File::create(&path)?;
        let mut append = |ordinal, item| -> anyhow::Result<()> {
            serde_json::to_writer(
                &mut file,
                &RolloutLine {
                    timestamp: "2026-01-01T00:00:00Z".to_string(),
                    ordinal: Some(ordinal),
                    item,
                },
            )?;
            writeln!(file)?;
            Ok(())
        };
        append(
            0,
            RolloutItem::SessionMeta(Box::new(SessionMetaLine {
                meta: SessionMeta {
                    id: thread,
                    session_id: thread.into(),
                    ..Default::default()
                },
                git: None,
            })),
        )?;
        for (index, (owner, mode)) in [
            (thread, Some(ResponseMode::Simple)),
            (thread, Some(ResponseMode::Agentic)),
            (ThreadId::new(), Some(ResponseMode::LongRun)),
            (thread, None),
        ]
        .into_iter()
        .enumerate()
        {
            append(
                index as u64 + 1,
                RolloutItem::EventMsg(EventMsg::ThreadSettingsApplied(
                    ThreadSettingsAppliedEvent {
                        thread_id: Some(owner),
                        thread_settings: snapshot.clone(),
                        codey_response_mode: mode.map(|mode| mode.as_str().to_string()),
                    },
                )),
            )?;
        }
        drop(file);
        assert!(ResponseSettings::load(home.path(), thread).is_none());
        assert_eq!(
            ResponseMode::read_rollout(home.path(), path, thread).await?,
            Some(ResponseMode::Agentic)
        );
        Ok(())
    }

    #[test]
    fn response_mode_efforts_follow_the_models_supported_levels() {
        use ReasoningEffort::High;
        use ReasoningEffort::Low;
        use ReasoningEffort::Medium;
        use ReasoningEffort::XHigh;
        let supported = |efforts: &[ReasoningEffort]| {
            efforts
                .iter()
                .cloned()
                .map(|effort| ReasoningEffortPreset {
                    effort,
                    description: String::new(),
                })
                .collect::<Vec<_>>()
        };
        let full = supported(&[Low, Medium, High, XHigh]);
        let limited = supported(&[Medium, High]);
        assert_eq!(ResponseMode::Simple.effort_for(&full, &High), Some(Low));
        assert_eq!(
            ResponseMode::Agentic.effort_for(&full, &Medium),
            Some(Medium)
        );
        assert_eq!(ResponseMode::Agentic.effort_for(&full, &High), Some(High));
        assert_eq!(
            ResponseMode::Agentic.effort_for(&full, &XHigh),
            Some(Medium)
        );
        assert_eq!(
            ResponseMode::LongRun.effort_for(&full, &Medium),
            Some(XHigh)
        );
        assert_eq!(
            ResponseMode::Simple.effort_for(&limited, &High),
            Some(Medium)
        );
        assert_eq!(
            ResponseMode::LongRun.effort_for(&limited, &Medium),
            Some(High)
        );
        assert_eq!(ResponseMode::LongRun.effort_for(&[], &Medium), None);
    }

    #[test]
    fn response_mode_and_plan_restore_only_in_their_conversation() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let thread = ThreadId::new();
        let other = ThreadId::new();
        let settings = ResponseSettings {
            mode: ResponseMode::LongRun,
            resume_after_reset: true,
            plan: Some(TurnPlanUpdatedNotification {
                thread_id: thread.to_string(),
                turn_id: "test-turn".to_string(),
                explanation: Some("Changes landed. Verification is next.".to_string()),
                plan: vec![TurnPlanStep {
                    step: "Verify the changes".to_string(),
                    status: TurnPlanStepStatus::InProgress,
                }],
            }),
            ..Default::default()
        };
        settings.save(home.path(), thread)?;

        let loaded = ResponseSettings::load(home.path(), thread).expect("saved settings");
        assert_eq!(loaded.mode, ResponseMode::LongRun);
        assert!(loaded.resume_after_reset);
        assert_eq!(loaded.plan, settings.plan);
        assert_eq!(
            loaded.turn_context().expect("Long Run context")["codey_previous_checklist"].kind,
            AdditionalContextKind::Untrusted,
        );
        assert!(ResponseSettings::load(home.path(), other).is_none());

        let agentic = ResponseSettings {
            mode: ResponseMode::Agentic,
            ..loaded
        };
        agentic.save(home.path(), thread)?;
        assert!(
            ResponseSettings::load(home.path(), thread)
                .expect("saved settings")
                .turn_context()
                .expect("reset the previous Codey context")
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn scheduled_resume_requires_the_same_usage_limited_goal() {
        let mut goal = ThreadGoal {
            thread_id: ThreadId::new().to_string(),
            objective: "Verify the change".to_string(),
            status: ThreadGoalStatus::UsageLimited,
            token_budget: None,
            tokens_used: 123,
            time_used_seconds: 120,
            created_at: 10,
            updated_at: 20,
        };
        let scheduled = ScheduledResume::new(100, &goal);
        assert!(scheduled.matches(&goal));
        goal.status = ThreadGoalStatus::Paused;
        assert!(!scheduled.matches(&goal));
        goal.status = ThreadGoalStatus::UsageLimited;
        goal.updated_at += 1;
        assert!(!scheduled.matches(&goal));
    }
}
