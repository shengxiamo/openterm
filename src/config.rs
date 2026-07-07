use anyhow::Context;
use std::env;

pub struct Config {
    pub openai_api_key: String,
    pub openai_base_url: String,
    pub openai_model: String,
    pub max_context_bytes: usize,
    pub llm_timeout_secs: u64,
    pub max_tool_calls: usize,
    pub default_shell: String,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        dotenvy::dotenv().ok();

        Ok(Self {
            openai_api_key: env::var("OPENAI_API_KEY")
                .context("OPENAI_API_KEY not set")?,
            openai_base_url: env::var("OPENAI_BASE_URL")
                .unwrap_or_else(|_| "https://api.openai.com/v1".to_string()),
            openai_model: env::var("OPENAI_MODEL")
                .unwrap_or_else(|_| "gpt-4o".to_string()),
            max_context_bytes: env::var("MAX_CONTEXT_BYTES")
                .unwrap_or_else(|_| "32000".to_string())
                .parse()
                .context("Invalid MAX_CONTEXT_BYTES")?,
            llm_timeout_secs: env::var("LLM_TIMEOUT_SECS")
                .unwrap_or_else(|_| "60".to_string())
                .parse()
                .context("Invalid LLM_TIMEOUT_SECS")?,
            max_tool_calls: env::var("MAX_TOOL_CALLS")
                .unwrap_or_else(|_| "25".to_string())
                .parse()
                .context("Invalid MAX_TOOL_CALLS")?,
            default_shell: env::var("DEFAULT_SHELL")
                .unwrap_or_else(|_| "/bin/bash".to_string()),
        })
    }
}
