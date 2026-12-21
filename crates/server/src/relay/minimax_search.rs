//! MiniMax Messages can emit search blocks without usage counters.

use std::collections::HashSet;

use fastllm_protocol::relay::Usage;
use serde_json::Value;

#[derive(Default)]
pub(super) struct SearchMeter {
    calls: HashSet<String>,
    reported: Option<u64>,
}

impl SearchMeter {
    fn observe_block(&mut self, block: &Value) {
        if block["type"] == "server_tool_use"
            && block["name"] == "web_search"
            && let Some(id) = block["id"].as_str()
        {
            self.calls.insert(id.into());
        }
    }

    fn observe_usage(&mut self, usage: &Value) {
        if let Some(count) = usage["server_tool_use"]["web_search_requests"].as_u64() {
            self.reported = Some(count);
        }
    }

    pub(super) fn observe_event(&mut self, data: &[u8]) {
        if memchr::memmem::find(data, b"server_tool_use").is_none() {
            return;
        }
        let Ok(event) = serde_json::from_slice::<Value>(data) else {
            return;
        };
        match event["type"].as_str() {
            Some("message_delta") => self.observe_usage(&event["usage"]),
            Some("content_block_start") => self.observe_block(&event["content_block"]),
            _ => {}
        }
    }

    pub(super) fn finish(&self, mut usage: Usage) -> Usage {
        usage.web_searches = self
            .reported
            .unwrap_or_else(|| usage.web_searches.max(self.calls.len() as u64));
        usage
    }
}

pub(super) fn response_usage(body: &[u8], usage: Usage) -> Usage {
    let Ok(message) = serde_json::from_slice::<Value>(body) else {
        return usage;
    };
    let mut meter = SearchMeter::default();
    meter.observe_usage(&message["usage"]);
    if let Some(blocks) = message["content"].as_array() {
        for block in blocks {
            meter.observe_block(block);
        }
    }
    meter.finish(usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_unique_searches_when_usage_omits_the_counter() {
        let block = br#"{"type":"content_block_start","content_block":{"type":"server_tool_use","name":"web_search","id":"one"}}"#;
        let mut meter = SearchMeter::default();
        meter.observe_event(block);
        meter.observe_event(block);
        meter.observe_event(br#"{"type":"content_block_start","content_block":{"type":"server_tool_use","name":"web_search","id":"two"}}"#);
        meter.observe_event(br#"{"type":"content_block_start","content_block":{"type":"tool_use","name":"web_search","id":"three"}}"#);
        assert_eq!(meter.finish(Usage::default()).web_searches, 2);
        meter.observe_event(
            br#"{"type":"message_delta","usage":{"server_tool_use":{"web_search_requests":0}}}"#,
        );
        assert_eq!(meter.finish(Usage::default()).web_searches, 0);
    }

    #[test]
    fn reads_non_streaming_search_blocks_without_changing_token_usage() {
        let body = br#"{"content":[{"type":"server_tool_use","name":"web_search","id":"one"},{"type":"web_search_tool_result","tool_use_id":"one"}],"usage":{"input_tokens":100}}"#;
        let usage = fastllm_protocol::relay::response_usage(
            fastllm_protocol::relay::Protocol::Anthropic,
            body,
        )
        .expect("the fixture reports token usage");
        let usage = response_usage(body, usage);
        assert_eq!((usage.input, usage.web_searches), (100, 1));
    }
}
