//! The web ports at their final boundary: a config that names the searxng
//! instance must move what the running turn actually sends — one real
//! assembly, hub, and turn, asserted on the relay's captured requests
//! (`posture_effect.rs` is the template; Go `boot.Build` wires the chain the
//! same way from `config.Tools`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::host::runtime_spec;
use reasonix_serve::boot::Config;
use reasonix_session::fanout::SubscriptionMode;
use reasonix_session::hub::{Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_testkit::relay;

struct RealKit;

impl RuntimeKitFactory for RealKit {
    fn kit(&self) -> RuntimeKit {
        let broadcaster = Arc::new(reasonix_serve::broadcaster::Broadcaster::new());
        RuntimeKit {
            sink: turn_emit_pipeline(broadcaster.clone(), false),
            broadcaster,
            approval: None,
        }
    }
}

fn chunked_sse(frames: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    for frame in frames {
        let line = format!("data: {frame}\n\n");
        out.extend_from_slice(format!("{:x}\r\n", line.len()).into_bytes().as_slice());
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

fn tool_call_frame(id: &str, name: &str, arguments: &str) -> String {
    let escaped = arguments.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r#"{{"choices":[{{"delta":{{"tool_calls":[{{"index":0,"id":"{id}","function":{{"name":"{name}","arguments":"{escaped}"}}}}]}}}}]}}"#
    )
}

fn usage_frame(prompt: i64, completion: i64, finish: &str) -> String {
    format!(
        r#"{{"choices":[{{"delta":{{}},"finish_reason":"{finish}"}}],"usage":{{"prompt_tokens":{prompt},"completion_tokens":{completion},"total_tokens":{}}}}}"#,
        prompt + completion
    )
}

fn text_frame(t: &str) -> String {
    let escaped = t.replace('\\', "\\\\").replace('"', "\\\"");
    format!(r#"{{"choices":[{{"delta":{{"content":"{escaped}"}}}}]}}"#)
}

fn http_response(status: &str, content_type: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("reasonix-webhost-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch");
    root
}

fn binding(home: &Path) -> reasonix_serve::boot::reasonix_config::RootEnv {
    use reasonix_serve::boot::reasonix_config::paths::DirEnv;
    let mut vars = std::collections::BTreeMap::new();
    #[cfg(windows)]
    {
        vars.insert(
            "USERPROFILE".to_owned(),
            home.to_string_lossy().into_owned(),
        );
        vars.insert(
            "APPDATA".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "LOCALAPPDATA".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    #[cfg(not(windows))]
    {
        vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        vars.insert(
            "XDG_CONFIG_HOME".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "XDG_CACHE_HOME".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    reasonix_serve::boot::reasonix_config::RootEnv {
        env: DirEnv::with_vars(vars, home.to_path_buf()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    }
}

/// A real launch whose config names a searxng instance: the turn's
/// `web_search` call must speak GET `/search` to that address and carry the
/// backend's answer back to the model — not answer the seam refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_searches_through_the_backend_the_preset_names() {
    // The relay answers, per connection: the first chat request with a
    // web_search tool call, the search itself with searxng JSON, and the
    // re-sample with the final text. Serving runs on its own thread so the
    // synchronous tool call inside the turn cannot starve it.
    let relay = relay::threaded(vec![
        chunked_sse(&[
            &tool_call_frame("call_1", "web_search", r#"{"query":"deep work adoption"}"#),
            &usage_frame(20, 15, "tool_calls"),
            "[DONE]",
        ]),
        http_response(
            "200 OK",
            "application/json",
            r#"{"results":[{"title":"Deep Work","url":"https://example.test/dw","snippet":"Calming."}]}"#,
        ),
        chunked_sse(&[
            &text_frame("the search reached the model"),
            &usage_frame(60, 6, "stop"),
            "[DONE]",
        ]),
    ]);

    let root_dir = scratch("search");
    let home = root_dir.join("home");
    std::fs::create_dir_all(&home).expect("home");
    let bind = binding(&home);
    let config = bind.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("config dir");
    let seed = format!(
        "default_model = \"deepseek/chat\"\n[[providers]]\nname = \"deepseek\"\nkind = \"openai\"\nbase_url = \"{}\"\nmodels = [\"chat\"]\nreasoning_protocol = \"openai\"\n\n[tools]\nweb_search_backends = [\"searxng\"]\nsearxng_url = \"{}\"\n",
        relay.base, relay.base
    );
    std::fs::write(&config, seed).expect("seed the config");

    let workspace = root_dir.join("ws");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let root = workspace.to_string_lossy().into_owned();
    let model_config = Config::load_for_edit(&config);
    let spec = runtime_spec(&model_config, &root);
    let debug = format!("{spec:?}");
    assert!(
        debug.contains("search: true"),
        "spec never carried a search backend: {debug}"
    );

    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: root_dir.join("state"),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.open_runtime(OpenRuntimeRequest {
        root,
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime open");

    let ctrl = hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("ctrl");
    let broadcaster = hub
        .broadcaster(RuntimeId("r1".to_owned()))
        .expect("fan-out");
    let mut sub = broadcaster.subscribe(SubscriptionMode::From(0));
    ctrl.submit("search the web please")
        .await
        .expect("turn admitted");
    loop {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(30), sub.recv())
            .await
            .expect("turn ends before timeout")
            .expect("subscription open");
        let json: serde_json::Value = serde_json::from_slice(&frame.data).expect("event json");
        if json["kind"] == "turn_done" {
            break;
        }
    }

    // The search verb went out through the assembly-bound backend.
    let raws = relay.raws.lock().expect("relay raws");
    let search_head = raws
        .iter()
        .map(|raw| String::from_utf8_lossy(raw).into_owned())
        .find(|raw| raw.starts_with("GET /search?"))
        .expect("the turn dialed GET /search on the named instance");
    assert!(search_head.contains("format=json"), "{search_head}");

    // And the backend's answer — with its name — rode the re-sample back to
    // the model.
    let bodies = relay.bodies.lock().expect("relay bodies");
    let resample = bodies
        .iter()
        .filter_map(|body| serde_json::from_slice::<serde_json::Value>(body).ok())
        .find(|json| {
            json["messages"]
                .as_array()
                .is_some_and(|msgs| msgs.iter().any(|m| m["role"] == "tool"))
        })
        .expect("the re-sample carries the tool result");
    let carried = resample
        .pointer("/messages")
        .and_then(|m| m.as_array())
        .into_iter()
        .flatten()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| m["content"].as_str())
        .next()
        .unwrap_or_default()
        .to_owned();
    assert!(
        carried.contains("searxng") && carried.contains("Deep Work"),
        "the model never saw the backend's answer: {carried}"
    );
}

/// The unbound posture survives the real assembly: a config that names no
/// web backend keeps today's refusal on the running card.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unbound_launch_still_refuses_at_the_registry() {
    let relay = relay::threaded(vec![
        chunked_sse(&[
            &tool_call_frame("call_1", "web_search", r#"{"query":"anything"}"#),
            &usage_frame(20, 15, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &text_frame("it refused, fine"),
            &usage_frame(60, 4, "stop"),
            "[DONE]",
        ]),
    ]);

    let root_dir = scratch("unbound");
    let home = root_dir.join("home");
    std::fs::create_dir_all(&home).expect("home");
    let bind = binding(&home);
    let config = bind.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("config dir");
    let seed = format!(
        "default_model = \"deepseek/chat\"\n[[providers]]\nname = \"deepseek\"\nkind = \"openai\"\nbase_url = \"{}\"\nmodels = [\"chat\"]\nreasoning_protocol = \"openai\"\n",
        relay.base
    );
    std::fs::write(&config, seed).expect("seed the config");

    let workspace = root_dir.join("ws");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let root = workspace.to_string_lossy().into_owned();
    let model_config = Config::load_for_edit(&config);
    let spec = runtime_spec(&model_config, &root);
    let debug = format!("{spec:?}");
    assert!(
        debug.contains("search: false"),
        "an unbound config built a backend: {debug}"
    );

    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: root_dir.join("state"),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.open_runtime(OpenRuntimeRequest {
        root,
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime open");

    let ctrl = hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("ctrl");
    let broadcaster = hub
        .broadcaster(RuntimeId("r1".to_owned()))
        .expect("fan-out");
    let mut sub = broadcaster.subscribe(SubscriptionMode::From(0));
    ctrl.submit("search anyway").await.expect("turn admitted");
    loop {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(30), sub.recv())
            .await
            .expect("turn ends before timeout")
            .expect("subscription open");
        let json: serde_json::Value = serde_json::from_slice(&frame.data).expect("event json");
        if json["kind"] == "turn_done" {
            break;
        }
    }

    // The refusal the model was handed is still the seam's own identity.
    let bodies = relay.bodies.lock().expect("relay bodies");
    let refused = bodies
        .iter()
        .filter_map(|body| serde_json::from_slice::<serde_json::Value>(body).ok())
        .flat_map(|json| {
            json["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|m| m["role"] == "tool")
                .filter_map(|m| m["content"].as_str().map(str::to_owned))
                .collect::<Vec<String>>()
        })
        .any(|content| content.contains("web search provider unavailable"));
    assert!(
        refused,
        "the unbound launch must answer today's seam refusal verbatim"
    );
}
