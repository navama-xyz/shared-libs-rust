//! MCP over stdio: newline-delimited JSON-RPC 2.0 on standard input and
//! output. Only JSON goes to standard output; anything else to standard
//! error.

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui_plugin::plugin::Host;
use serde_json::{Value, json};

use crate::Server;
use crate::tools::Tools;

/// Protocol versions this server speaks, newest first.
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

pub fn serve(host: Host, server: Server, stopped: Arc<AtomicBool>) {
    let mut tools = Tools::new(host, server.name);
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        if stopped.load(Ordering::SeqCst) {
            break;
        }
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(answer) = handle(&line, &server, &mut tools) {
            let mut out = std::io::stdout().lock();
            if writeln!(out, "{answer}").and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }
    // The agent went away (or the app is stopping).
    tools.disconnected();
}

/// Answers one message; `None` for notifications.
pub fn handle(line: &str, server: &Server, tools: &mut Tools) -> Option<Value> {
    let message: Value = match serde_json::from_str(line) {
        Ok(m) => m,
        Err(e) => return Some(error(Value::Null, -32700, &format!("Parse error: {e}"))),
    };
    if let Some(batch) = message.as_array() {
        // JSON-RPC batches (2025-03-26): answer each request.
        let answers: Vec<Value> =
            batch.iter().filter_map(|m| handle(&m.to_string(), server, tools)).collect();
        return (!answers.is_empty()).then_some(Value::Array(answers));
    }
    let id = message.get("id").cloned();
    let method = message.get("method").and_then(Value::as_str).unwrap_or_default();
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let Some(id) = id else {
        // A notification.
        if method == "notifications/initialized" {
            tools.connected();
        }
        return None;
    };
    let result = match method {
        "initialize" => {
            tools.connected();
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
            let version = PROTOCOL_VERSIONS.iter().find(|v| **v == asked).unwrap_or(&PROTOCOL_VERSIONS[0]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": server.name, "version": server.version },
                "instructions": server.instructions,
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": crate::tools::list() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            Ok(tools.call(name, &args))
        }
        "resources/list" => Ok(json!({ "resources": [] })),
        "prompts/list" => Ok(json!({ "prompts": [] })),
        _ => Err((-32601, format!("Method not found: {method}"))),
    };
    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => error(id, code, &message),
    })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: Server = Server { name: "test-app", version: "9.9.9", instructions: "Be nice." };

    fn tools() -> Tools {
        Tools::with_call(Box::new(|_, _| Ok(json!({ "ok": true }))), "test-app")
    }

    #[test]
    fn initialize_agrees_on_a_protocol_version() {
        let mut tools = tools();
        let answer = handle(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#, &SERVER, &mut tools).unwrap();
        assert_eq!(answer["id"], 1);
        assert_eq!(answer["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(answer["result"]["serverInfo"], json!({ "name": "test-app", "version": "9.9.9" }));
        assert_eq!(answer["result"]["instructions"], "Be nice.");
        assert!(answer["result"]["capabilities"]["tools"].is_object());
        // An unknown version gets the newest one this server speaks.
        let answer = handle(r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#, &SERVER, &mut tools).unwrap();
        assert_eq!(answer["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
    }

    #[test]
    fn notifications_get_no_answer_and_unknown_methods_an_error() {
        let mut tools = tools();
        assert_eq!(handle(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#, &SERVER, &mut tools), None);
        let answer = handle(r#"{"jsonrpc":"2.0","id":"a","method":"fly"}"#, &SERVER, &mut tools).unwrap();
        assert_eq!(answer["error"]["code"], -32601);
        assert_eq!(answer["id"], "a");
        let answer = handle("{not json", &SERVER, &mut tools).unwrap();
        assert_eq!(answer["error"]["code"], -32700);
        assert_eq!(handle(r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#, &SERVER, &mut tools).unwrap()["result"], json!({}));
    }

    #[test]
    fn tools_are_listed_and_called() {
        let mut tools = tools();
        let answer = handle(r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#, &SERVER, &mut tools).unwrap();
        assert_eq!(answer["result"]["tools"].as_array().unwrap().len(), 15);
        let answer = handle(r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"get_state","arguments":{}}}"#, &SERVER, &mut tools).unwrap();
        assert_eq!(answer["result"]["isError"], false);
        assert_eq!(answer["result"]["content"][0]["text"], r#"{"ok":true}"#);
    }

    #[test]
    fn batches_answer_each_request() {
        let mut tools = tools();
        let answer = handle(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/initialized"},{"jsonrpc":"2.0","id":2,"method":"ping"}]"#, &SERVER, &mut tools).unwrap();
        assert_eq!(answer.as_array().unwrap().len(), 2);
    }
}
