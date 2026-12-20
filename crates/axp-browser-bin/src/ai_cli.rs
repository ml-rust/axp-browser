//! CLI subcommand definitions and execution for `axp-browser ai`.

use std::process::ExitCode;

use axp_browser_host::{AiLiveRequest, ai_ask, ai_frame_content, ai_status, ai_summarize};
use axp_browser_proto::AiProviderKind;
use clap::{Args, ValueEnum};

/// Action verbs accepted by `axp-browser ai`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AiAction {
    /// Print default opt-in AI posture and supported execution modes.
    Status,
    /// Wrap untrusted page text in a prompt-injection isolation boundary.
    Frame,
    /// Summarize untrusted page text through an explicitly opted-in provider.
    Summarize,
    /// Answer a question over untrusted page text through an explicitly opted-in provider.
    Ask,
}

/// Supported CLI provider identifiers for explicit AI opt-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AiProviderCli {
    /// Local Ollama server (loopback only).
    Ollama,
    /// Local Blazr server (loopback only).
    Blazr,
    /// OpenAI chat completions API (BYOK).
    OpenAi,
    /// Anthropic Messages API (BYOK).
    Anthropic,
    /// Google Gemini API (BYOK).
    Gemini,
    /// OpenRouter API (BYOK).
    OpenRouter,
}

impl From<AiProviderCli> for AiProviderKind {
    fn from(value: AiProviderCli) -> Self {
        match value {
            AiProviderCli::Ollama => Self::Ollama,
            AiProviderCli::Blazr => Self::Blazr,
            AiProviderCli::OpenAi => Self::OpenAi,
            AiProviderCli::Anthropic => Self::Anthropic,
            AiProviderCli::Gemini => Self::Gemini,
            AiProviderCli::OpenRouter => Self::OpenRouter,
        }
    }
}

/// Arguments accepted by `axp-browser ai`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct AiArgs {
    /// AI operation to execute.
    #[arg(value_enum)]
    pub action: AiAction,
    /// Page origin or URL string (used by `frame`, `summarize`, and `ask`).
    #[arg(long, default_value = "")]
    pub origin: String,
    /// Page title string (used by `frame`, `summarize`, and `ask`).
    #[arg(long, default_value = "")]
    pub title: String,
    /// Untrusted page text body (used by `frame`, `summarize`, and `ask`).
    #[arg(long, default_value = "")]
    pub text: String,
    /// Question to answer (required for `ask`).
    #[arg(long, default_value = "")]
    pub question: String,
    /// Explicit provider opt-in (required for `summarize` and `ask`; disabled by default).
    #[arg(long, value_enum)]
    pub provider: Option<AiProviderCli>,
    /// Provider HTTP base URL (required for `summarize` and `ask`).
    #[arg(long)]
    pub endpoint: Option<String>,
    /// Model identifier sent to the provider (required for `summarize` and `ask`).
    #[arg(long)]
    pub model: Option<String>,
    /// Environment variable name holding an optional BYOK API key.
    #[arg(long)]
    pub api_key_env: Option<String>,
    /// Maximum output tokens requested from the provider.
    #[arg(long, default_value_t = 512)]
    pub max_tokens: u32,
}

/// Execute `axp-browser ai` and print status JSON, framed prompt, or completion JSON.
pub fn run_ai(args: AiArgs) -> ExitCode {
    match args.action {
        AiAction::Status => {
            let report = ai_status();
            print_json(&report)
        }
        AiAction::Frame => {
            let framed = ai_frame_content(&args.origin, &args.title, &args.text);
            println!("{framed}");
            ExitCode::SUCCESS
        }
        AiAction::Summarize => run_live_completion(&args, false),
        AiAction::Ask => run_live_completion(&args, true),
    }
}

fn run_live_completion(args: &AiArgs, is_ask: bool) -> ExitCode {
    let req = match build_live_request(args) {
        Ok(req) => req,
        Err(msg) => {
            eprintln!("ai error: {msg}");
            return ExitCode::from(2);
        }
    };
    if is_ask && args.question.trim().is_empty() {
        eprintln!("ai error: --question is required for `axp-browser ai ask`");
        return ExitCode::from(2);
    }

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("ai error: failed to initialize runtime: {err}");
            return ExitCode::from(1);
        }
    };

    let result = if is_ask {
        rt.block_on(ai_ask(
            &req,
            &args.question,
            &args.origin,
            &args.title,
            &args.text,
        ))
    } else {
        rt.block_on(ai_summarize(&req, &args.origin, &args.title, &args.text))
    };

    match result {
        Ok(report) => print_json(&report),
        Err(err) => {
            eprintln!("ai error: {err}");
            ExitCode::from(1)
        }
    }
}

fn build_live_request(args: &AiArgs) -> Result<AiLiveRequest, String> {
    let provider = args.provider.ok_or_else(|| {
        "AI is disabled by default; pass --provider, --endpoint, and --model to opt in".to_owned()
    })?;
    let endpoint_url = args
        .endpoint
        .clone()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "--endpoint is required to opt in to live AI calls".to_owned())?;
    let model = args
        .model
        .clone()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "--model is required to opt in to live AI calls".to_owned())?;
    let api_key = match args.api_key_env.as_deref() {
        Some(var_name) if !var_name.trim().is_empty() => {
            let val = std::env::var(var_name).map_err(|_| {
                format!("environment variable `{var_name}` is not set or invalid UTF-8")
            })?;
            Some(val)
        }
        _ => None,
    };
    Ok(AiLiveRequest {
        provider: provider.into(),
        endpoint_url,
        model,
        api_key,
        max_tokens: args.max_tokens,
    })
}

fn print_json<T: serde::Serialize>(value: &T) -> ExitCode {
    match serde_json::to_string_pretty(value) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("ai error: {err}");
            ExitCode::from(1)
        }
    }
}
