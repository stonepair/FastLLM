//! Bridge Anthropic's hosted search to the official Moonshot Responses API.

use fastllm_protocol::{anthropic as a, common::Nullable, openai_responses as r};
use serde_json::{Map, Value, json};

use crate::error::RelayError;

pub(super) const SEARCH_ID_PREFIX: &str = "srvtoolu_fastllm_moonshot_";

/// Extracts the hosted tool before the ordinary Messages converter handles the
/// rest of the request. Moonshot supports allowlists on the search tool.
pub(super) fn take_tool(request: &mut a::MessagesRequest) -> Result<Option<r::Tool>, RelayError> {
    let mut search = None;
    if let Some(tools) = &mut request.tools {
        for tool in std::mem::take(tools) {
            let a::Tool::Other(value) = &tool else {
                tools.push(tool);
                continue;
            };
            if !matches!(
                value.get("type").and_then(Value::as_str),
                Some("web_search_20250305" | "web_search_20260209")
            ) {
                tools.push(tool);
                continue;
            }
            if search.is_some() {
                return Err(RelayError::BadRequest(
                    "only one Moonshot web search tool is allowed".into(),
                ));
            }
            if value.get("blocked_domains").is_some_and(|domains| {
                !domains.is_null() && !domains.as_array().is_some_and(Vec::is_empty)
            }) {
                return Err(RelayError::BadRequest(
                    "Moonshot web search does not support blocked_domains".into(),
                ));
            }
            if value
                .get("max_uses")
                .is_some_and(|limit| limit.as_u64().is_none_or(|n| n == 0))
            {
                return Err(RelayError::BadRequest(
                    "web search max_uses must be positive".into(),
                ));
            }
            let mut mapped = json!({"type": "web_search"});
            if let Some(domains) = value
                .get("allowed_domains")
                .filter(|value| !value.is_null())
            {
                mapped["filters"] = json!({"allowed_domains": domains});
            }
            search = Some(r::Tool::Other(mapped));
        }
    }
    if search.is_some() && !matches!(request.tool_choice, None | Some(a::ToolChoice::Auto { .. })) {
        return Err(RelayError::BadRequest(
            "Moonshot web search requires automatic tool choice".into(),
        ));
    }
    Ok(search)
}

/// Native Moonshot Messages has no search blocks. On replay, preserve the
/// pages from this adapter as assistant text and discard its protocol envelope.
pub(super) fn replay_history(request: &mut a::MessagesRequest) -> bool {
    let mut changed = false;
    for message in &mut request.messages {
        let a::Message::Assistant(message) = message else {
            continue;
        };
        let a::Content::Blocks(blocks) = &mut message.content else {
            continue;
        };
        blocks.retain_mut(|block| match block {
            a::ContentBlock::ServerToolUse(call)
                if call.name == "web_search" && call.id.starts_with(SEARCH_ID_PREFIX) =>
            {
                changed = true;
                false
            }
            a::ContentBlock::Other(result)
                if result["type"] == "web_search_tool_result"
                    && result["tool_use_id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with(SEARCH_ID_PREFIX)) =>
            {
                changed = true;
                let Some(pages) = result["content"]
                    .as_array()
                    .filter(|pages| !pages.is_empty())
                else {
                    return false;
                };
                let mut sources = String::from("Web search sources:");
                for page in pages {
                    if let Some(url) = page["url"].as_str() {
                        use std::fmt::Write as _;
                        let _ = write!(
                            sources,
                            "\n- {} ({url})",
                            page["title"].as_str().unwrap_or(url)
                        );
                    }
                }
                *block = a::ContentBlock::Text(a::TextBlock {
                    text: sources,
                    cache_control: None,
                    citations: Nullable::Absent,
                    extra: Map::new(),
                });
                true
            }
            _ => true,
        });
    }
    changed
}

pub(super) fn configure(request: &mut r::ResponsesRequest, search: r::Tool) {
    request.tools.get_or_insert_with(Vec::new).push(search);
    request
        .extra
        .insert("include".into(), json!(["web_search_call.action.sources"]));
    if let Some(reasoning) = &mut request.reasoning {
        use fastllm_protocol::openai_chat::ReasoningEffort as Effort;
        reasoning.summary = Nullable::Absent;
        reasoning.effort = match reasoning.effort.as_ref() {
            Some(Effort::None) | None => Nullable::Absent,
            Some(Effort::Low | Effort::Minimal) => Nullable::Value(Effort::Low),
            Some(Effort::Xhigh | Effort::Max) => Nullable::Value(Effort::Max),
            Some(_) => Nullable::Value(Effort::High),
        };
    }
}

pub(super) fn completed_item(item: &r::Item) -> Option<&Value> {
    match item {
        r::Item::Other(item)
            if item["type"] == "web_search_call" && item["status"] == "completed" =>
        {
            Some(item)
        }
        _ => None,
    }
}

pub(super) fn blocks(item: &Value, id: &str) -> [a::ContentBlock; 2] {
    let id = format!("{SEARCH_ID_PREFIX}{id}");
    let query = item["action"]["query"].as_str().unwrap_or_default();
    let pages: Vec<_> = item["action"]["sources"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|source| {
            let url = source["url"].as_str()?;
            let title = source["title"].as_str().unwrap_or(url);
            Some(json!({
                "type": "web_search_result",
                "title": title,
                "url": url,
                "page_age": null,
                "encrypted_content": ""
            }))
        })
        .collect();
    [
        a::ContentBlock::ServerToolUse(a::ToolUseBlock {
            id: id.clone(),
            name: "web_search".into(),
            input: json!({"query": query}),
            cache_control: None,
            extra: Map::new(),
        }),
        a::ContentBlock::Other(json!({
            "type": "web_search_tool_result",
            "tool_use_id": id,
            "content": pages
        })),
    ]
}
