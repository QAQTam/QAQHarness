#![allow(clippy::unwrap_used)]

use qaqh_protocol::mcp::{
    MAX_CONCURRENT_CALLS, MAX_SERVER_NAME_CHARS, McpConnState, McpExternalCandidate,
    McpExternalScan, McpImportOutcome, McpProbeOutcome, McpRequest, McpResponse, McpRuntimeSnapshot,
    McpSecretEntry, McpSecretInput, McpServerRuntimeView, McpServerUpsert, McpToolBrief,
    McpTransportView,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

fn round_trip<T>(value: T)
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let bytes = postcard::to_stdvec(&value).expect("encode");
    let back: T = postcard::from_bytes(&bytes).expect("decode");
    assert_eq!(back, value);
}

fn stdio_server() -> McpServerUpsert {
    McpServerUpsert {
        name: "context7".to_owned(),
        transport: McpTransportView::Stdio,
        command: "npx".to_owned(),
        args: vec!["-y".to_owned(), "@upstash/context7-mcp".to_owned()],
        cwd: String::new(),
        env: vec![],
        url: String::new(),
        headers: vec![],
        tools: None,
        default_timeout_secs: 60,
        max_concurrent_calls: 1,
        enabled: true,
    }
}

#[test]
fn mcp_requests_and_responses_roundtrip_through_postcard() {
    let view = McpServerRuntimeView {
        name: "context7".to_owned(),
        transport: McpTransportView::Stdio,
        origin: "plugin:agents:review".to_owned(),
        enabled: true,
        command: "npx".to_owned(),
        args: vec!["-y".to_owned()],
        cwd: "/tmp".to_owned(),
        url: String::new(),
        env_keys: vec!["CONTEXT7_API_KEY".to_owned()],
        header_keys: vec![],
        tools: Some(vec!["get_code".to_owned()]),
        default_timeout_secs: 120,
        max_concurrent_calls: 2,
        state: McpConnState::Ready,
        inflight: 1,
        idle_secs_left: Some(299),
        cached_tools: vec![McpToolBrief {
            name: "get_code".to_owned(),
            description: "fetch docs".to_owned(),
            params: Some("{query*: string}".to_owned()),
        }],
        last_error: None,
    };
    let requests = vec![
        McpRequest::ListStatus,
        McpRequest::UpsertServer {
            server: stdio_server(),
        },
        McpRequest::DeleteServer {
            name: "context7".to_owned(),
        },
        McpRequest::SetServerEnabled {
            name: "context7".to_owned(),
            enabled: false,
        },
        McpRequest::ProbeServer {
            name: "context7".to_owned(),
        },
        McpRequest::DisconnectServer {
            name: "context7".to_owned(),
        },
        McpRequest::ScanExternal,
        McpRequest::ImportExternal {
            names: vec!["context7".to_owned()],
        },
    ];
    for request in requests {
        round_trip(request);
    }

    let responses = vec![
        McpResponse::Status(McpRuntimeSnapshot {
            enabled: true,
            explicit_enabled: None,
            import_external: true,
            idle_shutdown_secs: 0,
            servers: vec![view.clone()],
        }),
        McpResponse::Server(view),
        McpResponse::Deleted {
            name: "context7".to_owned(),
        },
        McpResponse::Enabled {
            name: "context7".to_owned(),
            enabled: true,
        },
        McpResponse::Probe(McpProbeOutcome {
            server: "context7".to_owned(),
            ok: false,
            elapsed_ms: 12,
            tool_count: 0,
            error: Some("transport closed".to_owned()),
            stderr_tail: "boom".to_owned(),
        }),
        McpResponse::Disconnected {
            name: "context7".to_owned(),
        },
        McpResponse::External(McpExternalScan {
            candidates: vec![McpExternalCandidate {
                source: "codex".to_owned(),
                name: "docs".to_owned(),
                suggested_name: "ext-codex-docs".to_owned(),
                transport: McpTransportView::Http,
                summary: "https://mcp.example/mcp".to_owned(),
                already_present: false,
            }],
            scanned_paths: vec!["/home/u/.codex/config.toml".to_owned()],
        }),
        McpResponse::Imported(McpImportOutcome {
            imported: vec!["ext-codex-docs".to_owned()],
            skipped: vec![],
            rejected: vec![],
        }),
    ];
    for response in responses {
        round_trip(response);
    }
}

#[test]
fn server_name_boundaries_are_rejected_before_any_side_effect() {
    let ok = stdio_server();
    ok.validate().expect("baseline must be valid");

    for name in ["", ".", "..", "a:b", "a/b", "a\\b", "a b", "服务器"] {
        let mut bad = stdio_server();
        bad.name = name.to_owned();
        assert!(bad.validate().is_err(), "name {name:?} must be rejected");
    }

    let mut longest = stdio_server();
    longest.name = "a".repeat(MAX_SERVER_NAME_CHARS);
    longest.validate().expect("boundary length is allowed");

    let mut too_long = stdio_server();
    too_long.name = "a".repeat(MAX_SERVER_NAME_CHARS + 1);
    assert!(too_long.validate().is_err(), "over-long name must be rejected");
}

#[test]
fn transport_mutual_exclusion_and_url_scheme_are_enforced() {
    let mut both = stdio_server();
    both.url = "https://example.invalid/mcp".to_owned();
    assert!(both.validate().is_err(), "stdio + url must be rejected");

    let mut http_with_command = stdio_server();
    http_with_command.transport = McpTransportView::Http;
    http_with_command.url = "https://example.invalid/mcp".to_owned();
    assert!(
        http_with_command.validate().is_err(),
        "http + command must be rejected"
    );

    for scheme in ["ftp://x", "file:///tmp/x", "example.invalid", ""] {
        let mut bad = stdio_server();
        bad.transport = McpTransportView::Http;
        bad.command = String::new();
        bad.url = scheme.to_owned();
        assert!(
            bad.validate().is_err(),
            "url scheme {scheme:?} must be rejected"
        );
    }

    for scheme in ["http://x", "https://x", "unix:///tmp/mcp.sock"] {
        let mut good = stdio_server();
        good.transport = McpTransportView::Http;
        good.command = String::new();
        good.url = scheme.to_owned();
        good.validate().expect("allowed scheme");
    }
}

#[test]
fn numeric_limits_are_closed_intervals() {
    let mut zero_timeout = stdio_server();
    zero_timeout.default_timeout_secs = 0;
    assert!(zero_timeout.validate().is_err());

    let mut max_timeout = stdio_server();
    max_timeout.default_timeout_secs = 3600;
    max_timeout.validate().expect("3600 is the inclusive cap");

    let mut over_timeout = stdio_server();
    over_timeout.default_timeout_secs = 3601;
    assert!(over_timeout.validate().is_err());

    let mut zero_concurrency = stdio_server();
    zero_concurrency.max_concurrent_calls = 0;
    assert!(zero_concurrency.validate().is_err());

    let mut max_concurrency = stdio_server();
    max_concurrency.max_concurrent_calls = MAX_CONCURRENT_CALLS;
    max_concurrency.validate().expect("16 is the inclusive cap");

    let mut over_concurrency = stdio_server();
    over_concurrency.max_concurrent_calls = MAX_CONCURRENT_CALLS + 1;
    assert!(over_concurrency.validate().is_err());
}

#[test]
fn secret_entries_enforce_shape_and_detect_duplicates() {
    let mut bad_key = stdio_server();
    bad_key.env = vec![McpSecretEntry {
        key: "BAD KEY".to_owned(),
        value: McpSecretInput::Plain("x".to_owned()),
    }];
    assert!(bad_key.validate().is_err());

    let mut empty_secret = stdio_server();
    empty_secret.env = vec![McpSecretEntry {
        key: "TOKEN".to_owned(),
        value: McpSecretInput::SecretPlaintext("   ".to_owned()),
    }];
    assert!(
        empty_secret.validate().is_err(),
        "blank secret must be rejected instead of stored"
    );

    let mut bad_ref = stdio_server();
    bad_ref.env = vec![McpSecretEntry {
        key: "TOKEN".to_owned(),
        value: McpSecretInput::KeepSecretRef("${secret:}".to_owned()),
    }];
    assert!(bad_ref.validate().is_err());

    let mut duplicate = stdio_server();
    duplicate.env = vec![
        McpSecretEntry {
            key: "TOKEN".to_owned(),
            value: McpSecretInput::Plain("a".to_owned()),
        },
        McpSecretEntry {
            key: "TOKEN".to_owned(),
            value: McpSecretInput::Plain("b".to_owned()),
        },
    ];
    assert!(
        duplicate.validate().is_err(),
        "duplicate keys must not silently last-wins"
    );

    let mut good = stdio_server();
    good.env = vec![
        McpSecretEntry {
            key: "PLAIN_FLAG".to_owned(),
            value: McpSecretInput::Plain("1".to_owned()),
        },
        McpSecretEntry {
            key: "API_KEY".to_owned(),
            value: McpSecretInput::KeepSecretRef("${secret:mcp-context7-api_key}".to_owned()),
        },
    ];
    good.validate().expect("valid entries");
}

#[test]
fn empty_allowlist_is_valid_and_blank_entries_are_not() {
    let mut deny_all = stdio_server();
    deny_all.tools = Some(Vec::new());
    deny_all
        .validate()
        .expect("tools=[] is the explicit deny-all shape");

    let mut blank = stdio_server();
    blank.tools = Some(vec!["get_code".to_owned(), "  ".to_owned()]);
    assert!(blank.validate().is_err());

    let mut duplicated = stdio_server();
    duplicated.tools = Some(vec!["get_code".to_owned(), "get_code".to_owned()]);
    assert!(duplicated.validate().is_err());

    let mut too_many = stdio_server();
    too_many.tools = Some((0..257).map(|index| format!("t{index}")).collect());
    assert!(too_many.validate().is_err());
}