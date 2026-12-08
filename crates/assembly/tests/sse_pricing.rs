//! SSE-011 end-to-end: a provider entry's price reaches `AgentConfig.pricing`
//! through the real boot plan, and a real turn's usage event carries a priced
//! quote out of the assembly pipeline's CostQuoteSink.

use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use reasonix_assembly::boot::{BootInput, plan};
use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_session::fanout::{Frame, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};

struct RealKit {
    broadcaster: Arc<reasonix_serve::broadcaster::Broadcaster>,
}

impl RuntimeKitFactory for RealKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: self.broadcaster.clone(),
            sink: turn_emit_pipeline(self.broadcaster.clone(), false),
            approval: None,
        }
    }
}

fn sse_body(content: &str, prompt: i64, completion: i64) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    for frame in [
        format!(r#"{{"choices":[{{"delta":{{"content":"{content}"}}}}]}}"#),
        format!(
            r#"{{"choices":[{{"delta":{{}},"finish_reason":"stop"}}],"usage":{{"prompt_tokens":{prompt},"completion_tokens":{completion},"total_tokens":{}}}}}"#,
            prompt + completion
        ),
        "[DONE]".to_owned(),
    ] {
        let line = format!("data: {frame}\n\n");
        out.extend_from_slice(format!("{:x}\r\n", line.len()).into_bytes().as_slice());
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

async fn serve_once(body: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        let mut buf = vec![0u8; 65536];
        let _ = sock.read(&mut buf).await;
        sock.write_all(&body).await.ok();
        sock.shutdown().await.ok();
    });
    format!("http://{addr}")
}

async fn next_frame(sub: &mut Subscription) -> Frame {
    tokio::time::timeout(std::time::Duration::from_secs(20), sub.recv())
        .await
        .expect("frame before timeout")
        .expect("subscription open")
}

fn scratch(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "reasonix-sse-pricing-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch");
    root
}

#[tokio::test]
async fn boot_prices_the_runtime_and_a_real_turn_quotes_with_it() {
    let tmp = scratch("boot");
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let workspace = tmp.join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let state_root = tmp.join("state");
    std::fs::create_dir_all(&state_root).unwrap();

    let base = serve_once(sse_body("done", 120, 30)).await;
    std::fs::write(
        home.join("config.toml"),
        format!(
            "default_model = \"vendor/m\"\n\n[[providers]]\nname = \"vendor\"\nkind = \"openai\"\nbase_url = \"{base}/v1\"\nmodel = \"m\"\nbilling_currency = \"CNY\"\n\n[providers.price]\ncache_hit = 0.10\ninput = 2.00\noutput = 8.00\ncurrency = \"CNY\"\n"
        ),
    )
    .expect("config");

    let previous = std::env::var_os("REASONIX_RS_HOME");
    unsafe { std::env::set_var("REASONIX_RS_HOME", &home) };

    let spec = RuntimeSpec {
        endpoint: format!("{base}/v1"),
        api_key: "k".to_owned(),
        model: "vendor/m".to_owned(),
        workspace_root: workspace.to_string_lossy().into_owned(),
        ..RuntimeSpec::default()
    };
    let broadcaster = Arc::new(reasonix_serve::broadcaster::Broadcaster::new());
    let outcome = plan(
        BootInput {
            workspace_root: workspace.to_string_lossy().into_owned(),
            spec,
            kit: Some(Arc::new(RealKit {
                broadcaster: broadcaster.clone(),
            })),
            ..BootInput::default()
        },
        &reasonix_assembly::boot::BootProbe::new(),
    )
    .expect("boot plans");

    let card = outcome
        .hub_options
        .spec
        .pricing
        .clone()
        .expect("the provider's descriptor priced the runtime");
    assert_eq!(card.input, 2.0);
    assert_eq!(card.output, 8.0);
    assert_eq!(card.cache_hit, 0.10);
    assert_eq!(card.currency, "CNY");
    assert_eq!(outcome.hub_options.spec.provider_ref, "vendor/m");

    let hub = Hub::with_options(
        HubPaths {
            state_root: state_root.clone(),
        },
        HubOptions {
            spec: outcome.hub_options.spec,
            kit: outcome.hub_options.kit,
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    );
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opens");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("turn controller");
    let mut sub = broadcaster.subscribe(SubscriptionMode::From(0));
    ctrl.submit("hello").await.expect("turn admitted");

    let mut usage = None;
    loop {
        let frame = next_frame(&mut sub).await;
        let json: serde_json::Value = serde_json::from_slice(&frame.data).expect("event json");
        let done = json["kind"] == "turn_done";
        if json["kind"] == "usage" {
            usage = Some(json);
        }
        if done {
            break;
        }
    }

    let quote = usage.expect("the turn emitted usage")["usage"]["costQuote"].clone();
    assert!(
        !quote.is_null(),
        "a priced runtime's usage event carries the quote: {quote}"
    );
    assert_eq!(quote["original"]["currency"], "CNY");
    assert!(
        quote["original"]["amount"].as_str().unwrap() != "0",
        "the quote prices the tokens: {quote}"
    );
    assert_eq!(
        quote["complete"], true,
        "all three rates were known: {quote}"
    );
    assert_eq!(quote["modelRef"], "vendor/m");
    assert!(
        quote["incompleteReason"].is_null(),
        "a complete quote names no missing rate: {quote}"
    );

    match previous {
        Some(value) => unsafe { std::env::set_var("REASONIX_RS_HOME", value) },
        None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
    }
}
