//! The model behind support: Claude, through the Messages API.

use std::time::Duration;

use anthropic::types::messages::{
    EffortLevel, MessageCreateParams, MessageParam, OutputConfig, StopReason, Tool, ToolChoice,
    ToolInputSchema,
};
use error_stack::ResultExt;
use futures::future::BoxFuture;
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    errors::{ApiError, AppResult},
    settings,
};

/// Room for a handful of tool calls without arguments.
const MAX_TOKENS: i64 = 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
}

impl Message {
    pub fn new(role: &str, content: String) -> Self {
        Self {
            role: role.to_owned(),
            content: Some(content),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type", default = "function")]
    pub kind: String,
    pub function: FunctionCall,
}

fn function() -> String {
    "function".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    /// JSON, as text.
    pub arguments: String,
}

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("request failed: {0}")]
    Call(#[from] anthropic::CallError),
    #[error("malformed answer: {0}")]
    Malformed(&'static str),
    #[error("timed out")]
    Timeout,
}

/// A trait so that tests can script the model.
pub trait LlmClient: Send + Sync {
    /// Sends the conversation and returns the assistant's next message, which must be a
    /// choice among `tools`: a list of `{"name", "description"}`.
    fn chat<'a>(
        &'a self,
        messages: &'a [Message],
        tools: &'a Value,
    ) -> BoxFuture<'a, Result<Message, LlmError>>;
}

pub struct Claude {
    client: anthropic::Client,
    model: String,
}

impl Claude {
    /// `None` unless both a key and a model are configured.
    pub fn from_settings(settings: &settings::Llm) -> AppResult<Option<Self>> {
        if !settings.is_enabled() {
            return Ok(None);
        }
        let client = anthropic::Client::builder()
            .api_key(settings.api_key.expose_secret())
            .base_url(settings.base_url.trim_end_matches('/'))
            .timeout(Duration::from_secs(settings.timeout_secs))
            // The caller gives up after the same time, so a second attempt is all there is
            // room for.
            .max_retries(1)
            .build()
            .change_context(ApiError::Internal)?;
        Ok(Some(Self {
            client,
            model: settings.model.clone(),
        }))
    }
}

/// The tools take no arguments.
fn tool(definition: &Value) -> Result<Tool, LlmError> {
    let text = |key: &str| definition.get(key).and_then(Value::as_str);
    let name = text("name").ok_or(LlmError::Malformed("a tool without a name"))?;
    let schema = ToolInputSchema::try_from(json!({"type": "object", "properties": {}}))
        .map_err(|_| LlmError::Malformed("tool schema"))?;
    Ok(Tool::new(name, schema).description(text("description").map(str::to_owned)))
}

impl LlmClient for Claude {
    fn chat<'a>(
        &'a self,
        messages: &'a [Message],
        tools: &'a Value,
    ) -> BoxFuture<'a, Result<Message, LlmError>> {
        Box::pin(async move {
            let said_by = |role: &'static str| {
                messages
                    .iter()
                    .filter(move |message| message.role == role)
                    .filter_map(|message| message.content.as_deref())
            };
            let system = said_by("system").collect::<Vec<_>>().join("\n\n");
            let asked: Vec<MessageParam> = said_by("user").map(MessageParam::user).collect();

            let mut params = MessageCreateParams::new(self.model.as_str(), asked, MAX_TOKENS)
                .system(system)
                // The answer is a choice of tools and nothing else, so one must be called.
                .tool_choice(ToolChoice::any())
                .output_config(OutputConfig::new().effort(EffortLevel::Low));
            for definition in tools.as_array().into_iter().flatten() {
                params = params.add_tool(tool(definition)?);
            }

            let reply = self.client.messages().create(&params).await?;
            // After a refusal or a cut-off, a tool call may be missing or incomplete.
            if reply.stop_reason != Some(StopReason::ToolUse) {
                return Err(LlmError::Malformed("the model called no tool"));
            }
            let calls = reply
                .tool_uses()
                .map(|call| ToolCall {
                    id: call.id.clone(),
                    kind: function(),
                    function: FunctionCall {
                        name: call.name.clone(),
                        arguments: call.input.to_string(),
                    },
                })
                .collect();
            Ok(Message {
                role: "assistant".to_owned(),
                content: None,
                tool_calls: Some(calls),
            })
        })
    }
}
