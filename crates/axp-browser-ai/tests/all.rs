//! Integration tests for `axp-browser-ai`.

use std::sync::Arc;

use axp_browser_ai::{
    AiError, AiProviderConfig, AiRouter, HttpAiProvider, UntrustedDocument, build_wire_request,
    cancel_pair, cross_tab_qa, parse_wire_response, summarize_page, table_to_csv,
};
use axp_browser_proto::{AiCapabilityKind, AiMode, AiProviderKind};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_mock_json_server(
    response_body: &'static str,
) -> Result<
    (
        String,
        tokio::task::JoinHandle<Result<String, std::io::Error>>,
    ),
    std::io::Error,
> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}");

    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await?;
        let mut buf = vec![0u8; 8192];
        let n = stream.read(&mut buf).await?;
        let captured = String::from_utf8_lossy(&buf[..n]).into_owned();
        let http_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            response_body.len(),
            response_body
        );
        stream.write_all(http_resp.as_bytes()).await?;
        stream.shutdown().await?;
        Ok(captured)
    });

    Ok((url, task))
}

#[tokio::test]
async fn summarize_page_end_to_end_against_local_openai_mock()
-> Result<(), Box<dyn std::error::Error>> {
    let body = r#"{"choices":[{"message":{"content":"Concise page summary."}}]}"#;
    let (endpoint, server) = spawn_mock_json_server(body).await?;

    let cfg = AiProviderConfig::new(AiProviderKind::Ollama, endpoint, "llama3.2");
    let provider = Arc::new(HttpAiProvider::new(cfg)?);
    let router = AiRouter::new(AiMode::Local, Some(provider), None);
    let (_handle, mut cancel) = cancel_pair();

    let doc = UntrustedDocument {
        origin: "https://news.example/article",
        title: "Daily News",
        text: "Rust 1.89 improves ergonomics and compile times.",
    };
    let resp = summarize_page(&router, doc, 200, &mut cancel).await?;
    assert_eq!(resp.provider, AiProviderKind::Ollama);
    assert_eq!(resp.text, "Concise page summary.");

    let captured = server.await??;
    assert!(captured.starts_with("POST /v1/chat/completions "));
    assert!(captured.contains("untrusted_web_data_"));
    Ok(())
}

#[tokio::test]
async fn cross_tab_qa_and_table_to_csv_end_to_end() -> Result<(), Box<dyn std::error::Error>> {
    let qa_body = r#"{"choices":[{"message":{"content":"Tab 2 lists the release date."}}]}"#;
    let (qa_endpoint, qa_server) = spawn_mock_json_server(qa_body).await?;
    let qa_provider = Arc::new(HttpAiProvider::new(AiProviderConfig::new(
        AiProviderKind::Blazr,
        qa_endpoint,
        "local-qwen",
    ))?);
    let qa_router = AiRouter::new(AiMode::Local, Some(qa_provider), None);
    let (_h1, mut c1) = cancel_pair();

    let tabs = [
        UntrustedDocument {
            origin: "https://a.example",
            title: "Overview",
            text: "Project Alpha overview.",
        },
        UntrustedDocument {
            origin: "https://b.example",
            title: "Schedule",
            text: "Release date is 2026-12-20.",
        },
    ];
    let qa_resp = cross_tab_qa(&qa_router, "When is the release?", &tabs, 128, &mut c1).await?;
    assert_eq!(qa_resp.text, "Tab 2 lists the release date.");
    let qa_raw = qa_server.await??;
    assert!(qa_raw.contains("When is the release?"));

    let csv_body = r#"{"choices":[{"message":{"content":"name,score\nalpha,42"}}]}"#;
    let (csv_endpoint, csv_server) = spawn_mock_json_server(csv_body).await?;
    let csv_provider = Arc::new(HttpAiProvider::new(AiProviderConfig::new(
        AiProviderKind::Ollama,
        csv_endpoint,
        "llama3.2",
    ))?);
    let csv_router = AiRouter::new(AiMode::Local, Some(csv_provider), None);
    let (_h2, mut c2) = cancel_pair();

    let table = UntrustedDocument {
        origin: "https://data.example",
        title: "Scores",
        text: "name | score\nalpha | 42",
    };
    let csv_resp = table_to_csv(&csv_router, table, 128, &mut c2).await?;
    assert_eq!(csv_resp.text, "name,score\nalpha,42");
    let _ = csv_server.await??;
    Ok(())
}

#[tokio::test]
async fn anthropic_wire_round_trip_and_loopback_ssrf_block()
-> Result<(), Box<dyn std::error::Error>> {
    let body = r#"{"content":[{"type":"text","text":"Anthropic response text."}]}"#;
    let parsed = parse_wire_response(AiProviderKind::Anthropic, body.as_bytes())?;
    assert_eq!(parsed, "Anthropic response text.");

    let cfg = AiProviderConfig::new(
        AiProviderKind::Anthropic,
        "https://127.0.0.1:9",
        "claude-sonnet-4-5",
    )
    .with_api_key("test-anthropic-key");
    let wire = build_wire_request(
        &cfg,
        &axp_browser_ai::AiRequest {
            capability: AiCapabilityKind::Summarize,
            system_instruction: "sys".to_owned(),
            user_content: "user".to_owned(),
            max_tokens: 64,
        },
    )?;
    assert!(wire.url.ends_with("/v1/messages"));

    let provider = HttpAiProvider::new(cfg)?;
    let router = AiRouter::new(AiMode::Byok, None, Some(Arc::new(provider)));
    let (_handle, mut cancel) = cancel_pair();
    let res = summarize_page(
        &router,
        UntrustedDocument {
            origin: "https://example.com",
            title: "Example",
            text: "Hello",
        },
        64,
        &mut cancel,
    )
    .await;
    assert!(matches!(res, Err(AiError::Network(_))));
    Ok(())
}
