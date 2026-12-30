use std::collections::BTreeMap;

use codex_protocol::models::ContentItemProvenance;
use codex_tools::ToolSpec;

use super::*;

impl ContextManager {
    /// Estimates the retained model history by source, without exposing any content.
    pub(crate) fn context_usage_by_source(
        &self,
        base_instructions: &BaseInstructions,
        top_level_tools: &[ToolSpec],
    ) -> BTreeMap<String, i64> {
        let mut bytes = BTreeMap::<&str, i64>::new();
        let mut add = |source, size| {
            if size > 0 {
                let total = bytes.entry(source).or_default();
                *total = total.saturating_add(size);
            }
        };

        if !self.has_tool_declarations()
            && !self
                .raw_items()
                .any(|item| BaseInstructionsFragment::text_from_item(item).is_some())
        {
            add("instructions", text_bytes(&base_instructions.text));
        }
        for tool in top_level_tools {
            add(tool_source(tool.name()), json_content_bytes(tool));
        }

        for item in self.raw_items() {
            let schema_values = match item {
                ResponseItem::AdditionalTools { tools, .. } => Some(tools.as_ref()),
                ResponseItem::ToolSearchOutput { tools, .. } => Some(tools.as_slice()),
                _ => None,
            };
            if let Some(tools) = schema_values {
                for tool in tools {
                    let name = tool
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    add(tool_source(name), json_content_bytes(tool));
                }
                continue;
            }
            let source = match item {
                ResponseItem::Message {
                    content,
                    role,
                    internal_chat_message_metadata_passthrough: metadata,
                    ..
                } => {
                    let kinds = metadata
                        .as_ref()
                        .and_then(|m| m.content_item_kinds.as_deref());
                    let metadata = metadata
                        .as_ref()
                        .and_then(|m| m.content_item_metadata.as_deref());
                    for (index, part) in content.iter().enumerate() {
                        let kind = kinds
                            .and_then(|kinds| kinds.get(index))
                            .map(codex_extension_api::ContentItemKind::as_str);
                        let provenance = metadata
                            .and_then(|items| items.get(index))
                            .map(|item| &item.provenance);
                        add(
                            message_source(role, kind, provenance),
                            estimate_message_part_bytes(part, &self.file_audio_durations, None),
                        );
                    }
                    continue;
                }
                ResponseItem::FunctionCallOutput { .. }
                | ResponseItem::CustomToolCallOutput { .. } => "toolOutput",
                ResponseItem::FunctionCall { .. }
                | ResponseItem::CustomToolCall { .. }
                | ResponseItem::ToolSearchCall { .. }
                | ResponseItem::LocalShellCall { .. }
                | ResponseItem::WebSearchCall { .. }
                | ResponseItem::ImageGenerationCall { .. } => "toolCalls",
                ResponseItem::Compaction { .. } | ResponseItem::ContextCompaction { .. } => {
                    "compaction"
                }
                ResponseItem::Reasoning { .. } => "reasoning",
                ResponseItem::AgentMessage { .. } => "conversation",
                _ => "other",
            };
            add(
                source,
                estimate_response_item_model_visible_bytes(item, &self.file_audio_durations, None),
            );
        }
        bytes
            .into_iter()
            .map(|(source, bytes)| (source.to_string(), approx_tokens_from_byte_count_i64(bytes)))
            .collect()
    }
}

fn message_source(
    role: &str,
    kind: Option<&str>,
    provenance: Option<&ContentItemProvenance>,
) -> &'static str {
    if kind.is_some_and(|kind| kind.starts_with("memories.")) {
        return "memory";
    }
    if kind == Some(BaseInstructionsFragment::KIND) {
        return "instructions";
    }
    match provenance {
        Some(ContentItemProvenance::AgentsMd) => "projectInstructions",
        Some(ContentItemProvenance::Skills) => "skills",
        Some(
            ContentItemProvenance::Tool { .. } | ContentItemProvenance::Harness { hook: true },
        ) => "toolOutput",
        Some(ContentItemProvenance::DeveloperInstructions { .. }) => "instructions",
        Some(ContentItemProvenance::Harness { hook: false }) => "other",
        Some(ContentItemProvenance::User) => "conversation",
        _ if matches!(role, "system" | "developer") => "instructions",
        _ if role == "tool" => "toolOutput",
        _ => "conversation",
    }
}

fn tool_source(name: &str) -> &'static str {
    if name.starts_with("mcp__") {
        "mcpSchemas"
    } else {
        "toolSchemas"
    }
}
