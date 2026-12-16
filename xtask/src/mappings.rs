//! Spec-check suites: where each protocol module starts in the official
//! spec, and the review decisions for everything we deliberately do not
//! model one-to-one.
//!
//! Only entry points are listed; the checker discovers every nested schema
//! by walking the spec from them. Paths are wire paths from the entry point
//! (syntax in the `spec_check` module docs; `*` matches one segment).
//!
//! Every entry is a reviewed decision. The checker fails on entries that no
//! longer match anything, so this table cannot silently go stale.

use crate::spec_check::{Entry, SpecFormat, Suite};

pub(crate) const SUITES: &[Suite] = &[OPENAI_CHAT, OPENAI_RESPONSES, ANTHROPIC, GEMINI];

const OPENAI_CHAT: Suite = Suite {
    name: "openai_chat",
    src: &["crates/protocol/src/openai_chat"],
    spec: "reference/official/openai/openapi.json",
    format: SpecFormat::OpenApi,
    entries: &[
        Entry {
            name: "request",
            rust: "ChatCompletionRequest",
            schema: "CreateChatCompletionRequest",
        },
        Entry {
            name: "response",
            rust: "ChatCompletionResponse",
            schema: "CreateChatCompletionResponse",
        },
        Entry {
            name: "chunk",
            rust: "ChatCompletionChunk",
            schema: "CreateChatCompletionStreamResponse",
        },
    ],
    passthrough: &[
        // Sampling / decoding knobs: forwarded as-is, never read by the gateway.
        "request.frequency_penalty",
        "request.presence_penalty",
        "request.logit_bias",
        "request.logprobs",
        "request.top_logprobs",
        "request.seed",
        "request.verbosity",
        "request.prediction",
        // Output modalities / built-in tools: no cross-format conversion yet.
        "request.audio",
        "request.modalities",
        "request.web_search_options",
        "request.messages[].assistant.audio",
        "response.choices[].message.audio",
        "response.choices[].message.annotations",
        "chunk.choices[].delta.audio",
        // OpenAI platform features with no meaning for other upstreams.
        "request.store",
        "request.metadata",
        "request.moderation",
        "request.safety_identifier",
        "response.metadata",
        "response.moderation",
        "chunk.moderation",
        "chunk.obfuscation",
        "request.stream_options.include_obfuscation",
        // Prompt caching controls: OpenAI-specific; passed through unchanged.
        // Cross-format cache mapping is handled in the IR, not here.
        "request.prompt_cache_key",
        "request.prompt_cache_options",
        "request.prompt_cache_retention",
        "request.messages[].*.content.#array[].*.prompt_cache_breakpoint",
        // Deprecated function-calling API (replaced by tools).
        "request.functions",
        "request.function_call",
        "response.choices[].message.function_call",
        "chunk.choices[].delta.function_call",
    ],
    extensions: &[
        // De-facto field of DeepSeek, Qwen, vLLM and others; needed to carry
        // Anthropic thinking through Chat Completions.
        "request.messages[].assistant.reasoning_content",
        "response.choices[].message.reasoning_content",
        "chunk.choices[].delta.reasoning_content",
    ],
    supersets: &[
        // One `ContentPart` enum serves every role; the spec narrows the
        // allowed part types per role. Rejecting e.g. an image in a system
        // message is the upstream's job, not the gateway's.
        "request.messages[].system.content.#array[]",
        "request.messages[].developer.content.#array[]",
        "request.messages[].assistant.content.#array[]",
        "request.messages[].tool.content.#array[]",
        "request.messages[].user.content.#array[]",
    ],
};

const OPENAI_RESPONSES: Suite = Suite {
    name: "openai_responses",
    src: &[
        "crates/protocol/src/openai_responses",
        // Shared enums (ReasoningEffort, ImageDetail, ToolChoiceMode).
        "crates/protocol/src/openai_chat",
    ],
    spec: "reference/official/openai/openapi.json",
    format: SpecFormat::OpenApi,
    entries: &[
        Entry {
            name: "request",
            rust: "ResponsesRequest",
            schema: "CreateResponse",
        },
        Entry {
            name: "response",
            rust: "Response",
            schema: "Response",
        },
        Entry {
            name: "event",
            rust: "StreamEvent",
            schema: "ResponseStreamEvent",
        },
    ],
    passthrough: &[
        // Hosted tools: run on OpenAI's side; forwarded via `Tool::Other`.
        "**.tools[].apply_patch",
        "**.tools[].clock",
        "**.tools[].code_interpreter",
        "**.tools[].computer",
        "**.tools[].computer_use_preview",
        "**.tools[].file_search",
        "**.tools[].image_generation",
        "**.tools[].mcp",
        "**.tools[].namespace",
        "**.tools[].programmatic_tool_calling",
        "**.tools[].shell",
        "**.tools[].tool_search",
        "**.tools[].video_read",
        "**.tools[].web_search*",
        // Forcing a hosted tool: via `ToolChoiceObject::Other`.
        "**.tool_choice.apply_patch",
        "**.tool_choice.code_interpreter",
        "**.tool_choice.computer*",
        "**.tool_choice.file_search",
        "**.tool_choice.image_generation",
        "**.tool_choice.mcp",
        "**.tool_choice.programmatic_tool_calling",
        "**.tool_choice.shell",
        "**.tool_choice.web_search_preview*",
        // Hosted-tool call / output items, item references, compaction and
        // configuration items: forwarded via `Item::Other` / `InputItem::Other`.
        "**.additional_tools",
        "**.apply_patch_call*",
        "**.clock_call*",
        "**.code_interpreter_call",
        "**.compaction",
        "**.compaction_trigger",
        "**.computer_call*",
        "**.configuration_update",
        "**.current_time_reminder",
        "**.file_search_call",
        "**.image_generation_call",
        "**.item_reference",
        "**.mcp_approval_request",
        "**.mcp_approval_response",
        "**.mcp_call",
        "**.mcp_list_tools",
        "**.program",
        "**.program_output",
        "**.reasoning_deadline",
        "**.shell_call",
        "**.shell_call_output",
        "**.tool_search_call",
        "**.tool_search_output",
        "**.video_metadata_call*",
        "**.video_read_call*",
        "**.web_search_call",
        // These media types have no cross-protocol encoder yet.
        "request.input.#array[].message.content.#array[].input_audio",
        "request.input.#array[].message.content.#array[].input_video_reference",
        // Hosted-tool progress, audio and compaction stream events:
        // forwarded via `StreamEvent::Other`.
        "event.response.audio*.**",
        "event.response.code_interpreter_call*.**",
        "event.response.compaction*.**",
        "event.response.file_search_call*.**",
        "event.response.image_generation_call*.**",
        "event.response.mcp_call*.**",
        "event.response.mcp_list_tools*.**",
        "event.response.shell_call*.**",
        "event.response.web_search_call*.**",
        // Programmatic tool calling, tool search and async tools: fields that
        // only matter to OpenAI's runtime.
        "**.async",
        "**.caller",
        "**.namespace",
        "**.created_by",
        "**.allowed_callers",
        "**.defer_loading",
        "**.output_schema",
        "**.function_call_output.name",
        // Presentation / platform options forwarded unchanged.
        "**.prompt_cache_breakpoint",
        "**.input_file.detail",
        "**.message.phase",
        "**.reasoning.context",
        "**.reasoning.experimental",
        "**.reasoning.generate_summary",
        "**.reasoning.mode",
        "event.response.output_text.*.logprobs",
        "event.response.reasoning_summary_part.done.status",
        "*.access_programs",
        "*.background",
        "*.background_options",
        "*.context_management",
        "*.image",
        "*.include",
        "*.max_tool_calls",
        "*.moderation",
        "*.prompt",
        "*.prompt_cache_options",
        "*.prompt_cache_retention",
        "request.storage_routing",
        "*.top_logprobs",
        "*.truncation",
        // Response-object fields (also inside lifecycle-event snapshots)
        // that the gateway forwards but never reads.
        "**.response.access_programs",
        "**.response.background",
        "**.response.completed_at",
        "**.response.conversation",
        "**.response.error.misalignment",
        "**.response.error.param",
        "**.response.error.type",
        "**.response.image",
        "**.response.input_transformations",
        "**.response.max_tool_calls",
        "**.response.metadata",
        "**.response.moderation",
        "**.response.output_text",
        "**.response.prompt",
        "**.response.prompt_cache_diagnostics",
        "**.response.prompt_cache_key",
        "**.response.prompt_cache_options",
        "**.response.prompt_cache_retention",
        "**.response.safety_identifier",
        "**.response.tool_usage",
        "**.response.top_logprobs",
        "**.response.truncation",
        "**.response.user",
    ],
    extensions: &[
        // `custom_tool_call_output` reuses the `function_call_output`
        // struct; the input-side schema has no `status`.
        "request.input.#array[].custom_tool_call_output.status",
    ],
    supersets: &[
        // One `Message` struct models the spec's input and output message
        // schemas, and one `ContentPart` enum serves input and output
        // positions, so replayed output messages parse unchanged. At output
        // positions the spec allows fewer roles, part types and shapes.
        "**.message.role",
        "**.message.content.#string",
        "**.content.#array[]",
        "**.reasoning.content[]",
        "**.output.#array[]",
        "event.response.content_part.*.part",
    ],
};

const ANTHROPIC: Suite = Suite {
    name: "anthropic",
    src: &["crates/protocol/src/anthropic"],
    spec: "reference/official/anthropic/openapi.json",
    format: SpecFormat::OpenApi,
    entries: &[
        Entry {
            name: "request",
            rust: "MessagesRequest",
            schema: "CreateMessageParams",
        },
        Entry {
            name: "count_tokens",
            rust: "MessagesRequest",
            schema: "CountMessageTokensParams",
        },
        Entry {
            name: "response",
            rust: "MessagesResponse",
            schema: "Message",
        },
        Entry {
            name: "event",
            rust: "StreamEvent",
            schema: "MessageStreamEvent",
        },
        Entry {
            name: "error",
            rust: "ErrorResponse",
            schema: "ErrorResponse",
        },
        Entry {
            name: "count_tokens_response",
            rust: "CountTokensResponse",
            schema: "CountMessageTokensResponse",
        },
    ],
    passthrough: &[
        // Anthropic-hosted (server) tool definitions: versioned `type`
        // (`web_search_20250305`, `bash_20250124`, …). Dozens of them and
        // new versions ship often; forwarded as raw JSON via `Tool::Other`.
        "*.tools[].bash_*",
        "*.tools[].browser_toolset_*",
        "*.tools[].code_execution_*",
        "*.tools[].computer_toolset_*",
        "*.tools[].memory_*",
        "*.tools[].text_editor_*",
        "*.tools[].tool_search_tool_*",
        "*.tools[].wait_*",
        "*.tools[].web_fetch_*",
        "*.tools[].web_search_*",
        // Server-tool result blocks and other hosted-feature blocks: opaque
        // to the gateway, forwarded via `ContentBlock::Other`.
        "**.bash_code_execution_tool_result",
        "**.code_execution_tool_result",
        "**.container_upload",
        "**.text_editor_code_execution_tool_result",
        "**.tool_search_tool_result",
        "**.web_fetch_tool_result",
        "**.web_search_tool_result",
        "**.search_result",
        "**.tool_reference",
        "**.browser_state",
        // Code-execution containers, prompt-cache diagnostics, data
        // residency: Anthropic platform features.
        "*.container",
        "*.diagnostics",
        "*.inference_geo",
        "response.usage.inference_geo",
        "event.message_start.message.container",
        "event.message_start.message.diagnostics",
        "event.message_start.message.usage.inference_geo",
        "event.message_delta.delta.container",
        // Programmatic tool calling and tool search: fields on tool_use /
        // tool definitions that only matter to Anthropic's runtime.
        "**.tool_use.caller",
        "**.tool_use.toolset_name",
        "**.server_tool_use.caller",
        "**.tool_result.toolset_name",
        "*.tools[].custom.allowed_callers",
        "*.tools[].custom.defer_loading",
        "*.tools[].custom.eager_input_streaming",
        "*.tools[].custom.input_examples",
        // Document / image presentation options; forwarded unchanged.
        "**.document.citations",
        "**.document.context",
        "**.document.title",
        "**.image.transformations",
    ],
    extensions: &[
        // Removed from the spec and SDK signatures, but older models still
        // honour them and clients still send them (SDK MIGRATION.md).
        "request.temperature",
        "request.top_p",
        "request.top_k",
        // `MessagesRequest` also models count_tokens bodies, which omit
        // generation-only parameters. Clients that reuse a create body for
        // counting send them anyway; they are forwarded unchanged.
        "count_tokens.max_tokens",
        "count_tokens.stream",
        "count_tokens.stop_sequences",
        "count_tokens.metadata",
        "count_tokens.service_tier",
        "count_tokens.temperature",
        "count_tokens.top_p",
        "count_tokens.top_k",
        // Request and response blocks share one struct per block type; the
        // response variant of the spec has no `cache_control`.
        "response.content[].*.cache_control",
        "event.message_start.message.content[].*.cache_control",
        "event.content_block_start.content_block.*.cache_control",
    ],
    supersets: &[
        // One `ContentBlock` enum serves request and response positions.
        // Request-only block types (image, document, tool_result) do not
        // appear in responses, and the spec narrows the allowed types for
        // system messages and nested tool_result content.
        "**.content.#array[]",
        "response.content[]",
        "event.message_start.message.content[]",
        "event.content_block_start.content_block",
        // Sent by the API but absent from the OpenAPI spec (the SDK's own
        // test recordings and error handling cover them).
        "event.ping",
        "event.error",
    ],
};

const GEMINI: Suite = Suite {
    name: "gemini",
    src: &["crates/protocol/src/gemini"],
    spec: "reference/official/gemini/discovery-v1beta.json",
    format: SpecFormat::Discovery,
    entries: &[
        Entry {
            name: "request",
            rust: "GenerateContentRequest",
            schema: "GenerateContentRequest",
        },
        Entry {
            name: "response",
            rust: "GenerateContentResponse",
            schema: "GenerateContentResponse",
        },
        Entry {
            name: "count_tokens",
            rust: "CountTokensRequest",
            schema: "CountTokensRequest",
        },
        Entry {
            name: "count_tokens_response",
            rust: "CountTokensResponse",
            schema: "CountTokensResponse",
        },
        Entry {
            name: "error",
            rust: "Status",
            schema: "Status",
        },
    ],
    passthrough: &[
        // Part kinds and part metadata the gateway does not model: built-in
        // tool calls/results, audio transcription, media metadata.
        "**.parts[].toolCall",
        "**.parts[].toolResponse",
        "**.parts[].audioTranscription",
        "**.parts[].audioMetadata",
        "**.parts[].documentMetadata",
        "**.parts[].speechMetadata",
        "**.parts[].spreadsheetMetadata",
        "**.parts[].videoMetadata",
        "**.parts[].mediaProcessing",
        "**.parts[].mediaResolution",
        "**.parts[].partMetadata",
        "**.parts[].inlineData.displayName",
        "**.parts[].fileData.displayName",
        // Multimodal function responses and async function calling.
        "**.functionResponse.parts",
        "**.functionResponse.scheduling",
        "**.functionResponse.willContinue",
        "**.functionDeclarations[].behavior",
        "**.functionDeclarations[].response",
        "**.functionDeclarations[].responseJsonSchema",
        // Built-in (Google-hosted) tools.
        "**.tools[].codeExecution",
        "**.tools[].computerUse",
        "**.tools[].fileSearch",
        "**.tools[].googleMaps",
        "**.tools[].googleSearch",
        "**.tools[].googleSearchRetrieval",
        "**.tools[].mcpServers",
        "**.tools[].urlContext",
        "**.toolConfig.includeServerSideToolInvocations",
        "**.toolConfig.retrievalConfig",
        // Generation options forwarded unchanged: sampling penalties,
        // logprobs, output modalities (image/audio), speech, translation.
        "**.generationConfig._responseJsonSchema",
        "**.generationConfig.audioTranscriptionConfig",
        "**.generationConfig.enableAffectiveDialog",
        "**.generationConfig.enableEnhancedCivicAnswers",
        "**.generationConfig.frequencyPenalty",
        "**.generationConfig.presencePenalty",
        "**.generationConfig.seed",
        "**.generationConfig.logprobs",
        "**.generationConfig.responseLogprobs",
        "**.generationConfig.imageConfig",
        "**.generationConfig.mediaResolution",
        "**.generationConfig.responseFormat",
        "**.generationConfig.responseModalities",
        "**.generationConfig.speechConfig",
        "**.generationConfig.translationConfig",
        // Platform fields.
        "**.continuationToken",
        "*.labels",
        "*.store",
        "count_tokens.generateContentRequest.labels",
        "count_tokens.generateContentRequest.store",
        "response.modelStatus",
        // Safety ratings, grounding, citations, logprobs on candidates.
        "response.candidates[].avgLogprobs",
        "response.candidates[].citationMetadata",
        "response.candidates[].groundingAttributions",
        "response.candidates[].groundingMetadata",
        "response.candidates[].logprobsResult",
        "response.candidates[].safetyRatings",
        "response.candidates[].tokenCount",
        "response.candidates[].urlContextMetadata",
        "response.promptFeedback.safetyRatings",
        // Per-modality breakdowns not needed for billing totals.
        "response.usageMetadata.toolUsePromptTokensDetails",
        "count_tokens_response.cacheTokensDetails",
        "count_tokens_response.promptTokensDetails",
    ],
    extensions: &[
        // Canonical code name (`RESOURCE_EXHAUSTED`, …): always sent by the
        // REST error envelope, absent from the discovery `Status` schema.
        "error.status",
    ],
    supersets: &[],
};
