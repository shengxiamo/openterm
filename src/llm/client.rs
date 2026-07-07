use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::config::Config;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String, // JSON string
}

#[derive(Debug, Clone)]
pub enum LlmResponse {
    Text(String),
    ToolCalls(Vec<ToolCall>),
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum ChatMessage {
    #[serde(rename = "system")]
    System { content: String },
    #[serde(rename = "user")]
    User { content: String },
    #[serde(rename = "assistant")]
    Assistant {
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tool_calls: Option<Vec<ToolCallMsg>>,
    },
    #[serde(rename = "tool")]
    Tool {
        tool_call_id: String,
        content: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolCallMsg {
    pub id: String,
    #[serde(rename = "type")]
    pub call_type: String, // "function"
    pub function: FunctionCall,
}

#[derive(Debug, Clone, Serialize)]
pub struct FunctionCall {
    pub name: String,
    pub arguments: String,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self::System {
            content: content.into(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self::User {
            content: content.into(),
        }
    }

    pub fn assistant_tool_calls(calls: &[ToolCall]) -> Self {
        Self::Assistant {
            content: None,
            tool_calls: Some(
                calls
                    .iter()
                    .map(|tc| ToolCallMsg {
                        id: tc.id.clone(),
                        call_type: "function".to_string(),
                        function: FunctionCall {
                            name: tc.name.clone(),
                            arguments: tc.arguments.clone(),
                        },
                    })
                    .collect(),
            ),
        }
    }

    #[allow(dead_code)]
    pub fn assistant_text(content: &str) -> Self {
        Self::Assistant {
            content: Some(content.to_string()),
            tool_calls: None,
        }
    }

    pub fn tool(tool_call_id: String, content: String) -> Self {
        Self::Tool {
            tool_call_id,
            content,
        }
    }
}

/// Async HTTP client for OpenAI-compatible chat completions API.
pub struct LlmClient {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
}

impl LlmClient {
    pub fn new(config: &Config) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: config.openai_base_url.clone(),
            api_key: config.openai_api_key.clone(),
            model: config.openai_model.clone(),
        }
    }

    /// Send a chat completion request and return either a text response
    /// or a list of tool calls.
    pub async fn chat(
        &self,
        messages: &[ChatMessage],
        tools: &[serde_json::Value],
        timeout_secs: u64,
    ) -> anyhow::Result<LlmResponse> {
        let url = format!("{}/chat/completions", self.base_url);

        let body = serde_json::json!({
            "model": self.model,
            "messages": messages,
            "tools": tools,
            "tool_choice": "auto",
        });

        let response = self
            .http
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .json(&body)
            .timeout(std::time::Duration::from_secs(timeout_secs))
            .send()
            .await
            .context("LLM HTTP request failed")?;

        let status = response.status();
        let json: serde_json::Value = response
            .json()
            .await
            .context("failed to parse LLM response JSON")?;

        if !status.is_success() {
            let err_msg = json["error"]["message"]
                .as_str()
                .unwrap_or("unknown error");
            return Err(anyhow::anyhow!("LLM API error ({}): {}", status, err_msg));
        }

        let choice = &json["choices"]
            .as_array()
            .context("missing choices array")?[0];
        let message = &choice["message"];

        // Check for tool calls first
        if let Some(tool_calls) = message["tool_calls"].as_array() {
            let calls: Vec<ToolCall> = tool_calls
                .iter()
                .map(|tc| ToolCall {
                    id: tc["id"].as_str().unwrap_or("").to_string(),
                    name: tc["function"]["name"]
                        .as_str()
                        .unwrap_or("")
                        .to_string(),
                    arguments: tc["function"]["arguments"]
                        .as_str()
                        .unwrap_or("{}")
                        .to_string(),
                })
                .collect();

            if calls.is_empty() {
                let text = message["content"]
                    .as_str()
                    .unwrap_or("(empty response)")
                    .to_string();
                Ok(LlmResponse::Text(text))
            } else {
                Ok(LlmResponse::ToolCalls(calls))
            }
        } else {
            let text = message["content"]
                .as_str()
                .unwrap_or("(no content)")
                .to_string();
            Ok(LlmResponse::Text(text))
        }
    }
}
