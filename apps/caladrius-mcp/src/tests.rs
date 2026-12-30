use serde_json::{Value, json};

use super::*;

fn send(server: &mut Server, message: Value) -> Value {
    let line = server
        .handle_line(&message.to_string())
        .expect("a request is answered");
    serde_json::from_str(&line).unwrap()
}

fn call(server: &mut Server, id: u64, tool: &str, arguments: Value) -> Value {
    send(
        server,
        json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": { "name": tool, "arguments": arguments } }),
    )
}

fn assert_jsonrpc(answer: &Value) {
    assert_eq!(answer["jsonrpc"], "2.0", "{answer}");
    assert!(answer.get("id").is_some(), "{answer}");
    assert!(
        answer.get("result").is_some() ^ answer.get("error").is_some(),
        "exactly one of result and error: {answer}"
    );
}

#[test]
fn initialize_negotiates_the_version_and_announces_tools() {
    let mut s = Server::new();
    let r = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2024-11-05", "capabilities": {},
                            "clientInfo": { "name": "t", "version": "0" } } }),
    );
    assert_jsonrpc(&r);
    assert_eq!(r["id"], 1);
    assert_eq!(r["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(r["result"]["serverInfo"]["name"], "caladrius-mcp");
    assert!(r["result"]["capabilities"]["tools"].is_object());
    assert!(
        r["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("nca_run")
    );
    // An unknown version gets the newest we speak; missing params are tolerated.
    let r = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": "a", "method": "initialize",
                "params": { "protocolVersion": "1999-01-01" } }),
    );
    assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
    assert_eq!(r["id"], "a");
    let r = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize" }),
    );
    assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
}

#[test]
fn notifications_get_no_answer_and_ping_gets_an_empty_result() {
    let mut s = Server::new();
    for method in [
        "notifications/initialized",
        "notifications/cancelled",
        "anything/else",
    ] {
        let line = json!({ "jsonrpc": "2.0", "method": method }).to_string();
        assert_eq!(s.handle_line(&line), None, "{method}");
    }
    assert_eq!(s.handle_line(""), None);
    assert_eq!(s.handle_line("   "), None);
    let r = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 7, "method": "ping" }),
    );
    assert_eq!(r["result"], json!({}));
    // A response from the client (we send no requests) is ignored.
    let line = json!({ "jsonrpc": "2.0", "id": 1, "result": {} }).to_string();
    assert_eq!(s.handle_line(&line), None);
}

#[test]
fn every_command_is_a_tool_with_the_registry_schemas() {
    let mut s = Server::new();
    let r = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    );
    let tools = r["result"]["tools"].as_array().unwrap();
    let commands = caladrius_engine::describe();
    assert_eq!(tools.len(), commands.len());
    for (tool, command) in tools.iter().zip(&commands) {
        let name = tool["name"].as_str().unwrap();
        assert_eq!(name, tool_name(&command.id));
        assert!(
            name.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
            "{name}"
        );
        assert!(name.len() <= 64);
        assert_eq!(tool["inputSchema"], command.params_schema, "{name}");
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert_eq!(tool["outputSchema"], command.result_schema, "{name}");
        assert!(tool["description"].as_str().unwrap().contains(&command.id));
        assert_eq!(tool["annotations"]["readOnlyHint"], !command.mutates);
    }
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in [
        "nca_run",
        "fit_run",
        "popnca_run",
        "data_import",
        "model_simulate",
        "export_table",
    ] {
        assert!(names.contains(&expected), "{expected}");
    }
    // Same list outside a session.
    assert_eq!(super::tools().len(), tools.len());
}

#[test]
fn a_session_keeps_its_worksheets_between_calls() {
    let mut s = Server::new();
    let r = call(
        &mut s,
        1,
        "data_import",
        json!({ "name": "w", "csv": "time,conc,dose\n0,0,10\n1,5,10\n2,3,10\n4,1,10\n8,0.2,10\n" }),
    );
    assert_jsonrpc(&r);
    assert_eq!(r["result"]["isError"], false);
    let id = r["result"]["structuredContent"]["worksheet"]["id"].clone();
    // The text content is the same JSON.
    let text: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, r["result"]["structuredContent"]);
    // The dotted command id works too.
    let r = call(&mut s, 2, "data.describe", json!({ "worksheet": id }));
    assert_eq!(r["result"]["isError"], false);
    assert_eq!(r["result"]["structuredContent"]["worksheet"]["rows"], 5);
    let r = call(
        &mut s,
        3,
        "nca_run",
        json!({ "worksheet": id, "route": "extravascular" }),
    );
    assert_eq!(
        r["result"]["structuredContent"]["status"],
        json!({ "state": "fresh" })
    );
    assert_eq!(s.engine().project().analyses().len(), 1);
}

#[test]
fn a_failing_command_is_a_tool_error_with_the_readable_message() {
    let mut s = Server::new();
    let r = call(&mut s, 1, "data_describe", json!({ "worksheet": 3 }));
    assert_jsonrpc(&r);
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("unknown_worksheet: "), "{text}");
    assert!(r["result"].get("structuredContent").is_none());
    // Bad arguments are tool errors too, whatever their shape.
    for arguments in [
        json!({ "bogus": 1 }),
        json!([1, 2]),
        json!("text"),
        json!(null),
        json!(12),
    ] {
        let r = call(&mut s, 2, "nca_run", arguments);
        assert_eq!(r["result"]["isError"], true, "{r}");
        assert!(
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("invalid_parameters: ")
        );
    }
    // No arguments at all.
    let r = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "project_describe" } }),
    );
    assert_eq!(r["result"]["isError"], false);
}

#[test]
fn protocol_errors_use_the_json_rpc_codes() {
    let mut s = Server::new();
    let cases: [(Value, i64); 9] = [
        (
            json!({ "jsonrpc": "2.0", "id": 1, "method": "resources/list" }),
            METHOD_NOT_FOUND,
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call" }),
            INVALID_PARAMS,
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": [] }),
            INVALID_PARAMS,
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": 5 } }),
            INVALID_PARAMS,
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "nope" } }),
            INVALID_PARAMS,
        ),
        (json!({ "jsonrpc": "2.0", "id": 1 }), INVALID_REQUEST),
        (
            json!({ "jsonrpc": "1.0", "id": 1, "method": "ping" }),
            INVALID_REQUEST,
        ),
        (json!({ "id": 1, "method": "ping" }), INVALID_REQUEST),
        (
            json!({ "jsonrpc": "2.0", "id": [1], "method": "ping" }),
            INVALID_REQUEST,
        ),
    ];
    for (message, code) in cases {
        let r = send(&mut s, message.clone());
        assert_jsonrpc(&r);
        assert_eq!(r["error"]["code"], code, "{message} -> {r}");
        assert!(!r["error"]["message"].as_str().unwrap().is_empty());
    }
    let r = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "nope" } }),
    );
    assert!(r["error"]["message"].as_str().unwrap().contains("nca_run"));
    // The id is echoed as it came.
    let r = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": "req-9", "method": "nope" }),
    );
    assert_eq!(r["id"], "req-9");
    let r = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": null, "method": "nope" }),
    );
    assert_eq!(r["id"], Value::Null);
}

#[test]
fn malformed_text_gets_a_parse_error_and_the_server_carries_on() {
    let mut s = Server::new();
    for line in [
        "{",
        "}",
        "nonsense",
        "[",
        "{\"jsonrpc\":",
        "\"just a string\"",
        "42",
        "null",
        "[]",
        "[1,2]",
        "true",
    ] {
        let answer = s.handle_line(line).expect(line);
        let v: Value = serde_json::from_str(&answer).unwrap();
        // A batch is answered by an array with one error per bad item.
        let items = if let Value::Array(items) = &v {
            items.clone()
        } else {
            vec![v]
        };
        assert!(!items.is_empty(), "{line}");
        for item in items {
            assert_eq!(item["jsonrpc"], "2.0", "{line}");
            assert!(item["error"]["code"].is_i64(), "{line}: {item}");
        }
    }
    let r = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
    );
    assert_eq!(r["result"], json!({}));
}

#[test]
fn a_batch_is_answered_in_order_without_the_notifications() {
    let mut s = Server::new();
    let line = json!([
        { "jsonrpc": "2.0", "id": 1, "method": "ping" },
        { "jsonrpc": "2.0", "method": "notifications/initialized" },
        { "jsonrpc": "2.0", "id": 2, "method": "nope" },
    ])
    .to_string();
    let answer: Value = serde_json::from_str(&s.handle_line(&line).unwrap()).unwrap();
    let list = answer.as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["id"], 1);
    assert_eq!(list[1]["error"]["code"], METHOD_NOT_FOUND);
    // Only notifications: nothing to say.
    let line = json!([{ "jsonrpc": "2.0", "method": "x" }]).to_string();
    assert_eq!(s.handle_line(&line), None);
}

/// A tiny deterministic generator, so the fuzz run is the same every time.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

#[test]
fn mutated_messages_never_break_the_server() {
    let valid = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "data_import",
                "arguments": { "name": "w", "csv": "time,conc\n0,0\n1,5\n2,3\n" } } }),
        json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "nca_run",
                "arguments": { "worksheet": 1, "route": "extravascular" } } }),
        json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "model_simulate",
                "arguments": { "model": "pk1.oral_1", "dose": 1, "params": { "v": 1, "k": 1, "ka": 2 },
                               "grid": { "start": 0, "end": 5, "points": 4 } } } }),
    ];
    let mut rng = Lcg(0x5eed);
    let mut s = Server::new();
    let mut answered = 0;
    for round in 0..4000 {
        let base = valid[round % valid.len()].to_string();
        let mut bytes = base.clone().into_bytes();
        for _ in 0..=rng.below(4) {
            match rng.below(5) {
                0 if !bytes.is_empty() => {
                    let at = rng.below(bytes.len());
                    bytes.truncate(at);
                }
                1 if !bytes.is_empty() => {
                    let at = rng.below(bytes.len());
                    if let Some(b) = bytes.get_mut(at) {
                        *b = (rng.next() & 0xff) as u8;
                    }
                }
                2 if !bytes.is_empty() => {
                    let at = rng.below(bytes.len());
                    bytes.remove(at);
                }
                3 => {
                    let at = rng.below(bytes.len() + 1);
                    let junk = b"{}[]\",:-9e\\";
                    bytes.insert(at, junk.get(rng.below(junk.len())).copied().unwrap_or(b'{'));
                }
                _ => {
                    let copy = bytes.clone();
                    bytes.extend_from_slice(&copy);
                }
            }
        }
        // Replaced bytes may not be UTF-8: the line reader handles that; here, the lossy form.
        let line = String::from_utf8_lossy(&bytes).replace('\n', " ");
        if let Some(answer) = s.handle_line(&line) {
            answered += 1;
            let v: Value = serde_json::from_str(&answer).expect("an answer is JSON");
            let all = if let Value::Array(items) = &v {
                items.clone()
            } else {
                vec![v]
            };
            for item in &all {
                assert_eq!(item["jsonrpc"], "2.0", "{line} -> {answer}");
                assert!(
                    item.get("result").is_some() ^ item.get("error").is_some(),
                    "{answer}"
                );
            }
        }
    }
    assert!(
        answered > 1000,
        "the generator produced mostly unanswerable input"
    );
    // Still alive and well.
    let r = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 99, "method": "ping" }),
    );
    assert_eq!(r["result"], json!({}));
}

#[test]
fn deeply_nested_input_is_a_parse_error_not_a_crash() {
    let mut s = Server::new();
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let answer = s.handle_line(&deep).unwrap();
    assert!(answer.contains("-32700"), "{answer}");
    let deep_object = format!("{}1{}", "{\"a\":".repeat(5000), "}".repeat(5000));
    assert!(s.handle_line(&deep_object).is_some());
    // Huge numbers and odd tokens in the parameters are the engine's to refuse.
    let r = call(
        &mut s,
        1,
        "model_simulate",
        json!({ "model": "pk1.iv_bolus", "dose": 1e308,
        "params": { "v": 1e-308, "k": 1 }, "times": [1e308] }),
    );
    assert_jsonrpc(&r);
}

#[test]
fn serve_reads_lines_and_survives_bytes_that_are_not_text() {
    let mut s = Server::new();
    let mut input: Vec<u8> = Vec::new();
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n");
    input.extend_from_slice(&[0xff, 0xfe, 0xfd, b'\n']);
    input.extend_from_slice(b"\n\n");
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n");
    // The last line has no newline.
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}");
    let mut output = Vec::new();
    s.serve(&input[..], &mut output).unwrap();
    let text = String::from_utf8(output).unwrap();
    let answers: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(answers.len(), 3);
    assert_eq!(answers[0]["id"], 1);
    assert_eq!(answers[1]["error"]["code"], PARSE_ERROR);
    assert_eq!(answers[2]["id"], 2);
}

#[test]
fn a_message_without_an_id_is_a_notification_and_is_never_answered() {
    let mut s = Server::new();
    for message in [
        json!({}),
        json!({ "foo": 1 }),
        json!({ "method": "ping" }),
        json!({ "jsonrpc": "1.0", "method": "ping" }),
        json!({ "jsonrpc": "2.0" }),
        json!({ "jsonrpc": "2.0", "method": 5 }),
        json!({ "jsonrpc": "2.0", "method": "tools/call", "params": { "name": "nope" } }),
        json!({ "jsonrpc": "2.0", "method": "initialize" }),
    ] {
        assert_eq!(s.handle_line(&message.to_string()), None, "{message}");
    }
    // The same inside a batch: only the requests are answered.
    let line = json!([
        { "jsonrpc": "2.0", "method": "tools/call", "params": { "name": "nope" } },
        { "method": "ping" },
        { "jsonrpc": "2.0", "id": 1, "method": "ping" },
    ])
    .to_string();
    let answer: Value = serde_json::from_str(&s.handle_line(&line).unwrap()).unwrap();
    assert_eq!(answer.as_array().unwrap().len(), 1);
    // A present id (even null) makes it a request, answered even when invalid.
    let r = send(&mut s, json!({ "id": null, "method": "ping" }));
    assert_eq!(r["error"]["code"], INVALID_REQUEST);
    // A top-level value that is not an object cannot be a notification.
    assert!(s.handle_line("5").is_some());
}

#[test]
fn a_batch_is_limited() {
    let mut s = Server::new();
    let ping = |i: usize| json!({ "jsonrpc": "2.0", "id": i, "method": "ping" });
    let at_limit: Vec<Value> = (0..MAX_BATCH).map(ping).collect();
    let answer: Value =
        serde_json::from_str(&s.handle_line(&json!(at_limit).to_string()).unwrap()).unwrap();
    assert_eq!(answer.as_array().unwrap().len(), MAX_BATCH);
    let over: Vec<Value> = (0..=MAX_BATCH).map(ping).collect();
    let answer: Value =
        serde_json::from_str(&s.handle_line(&json!(over).to_string()).unwrap()).unwrap();
    assert_eq!(answer["error"]["code"], INVALID_REQUEST);
    assert!(
        answer["error"]["message"]
            .as_str()
            .unwrap()
            .contains("too many")
    );
}

#[test]
fn a_line_that_is_too_long_is_skipped_and_the_server_goes_on() {
    let mut s = Server::new();
    let ping = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let mut input: Vec<u8> = Vec::new();
    input.extend_from_slice(ping);
    input.push(b'\n');
    input.extend(std::iter::repeat_n(b'x', 1000));
    input.push(b'\n');
    input.extend_from_slice(ping);
    input.push(b'\n');
    // A last line that is too long and has no newline at all.
    input.extend(std::iter::repeat_n(b'y', 500));
    let mut output = Vec::new();
    s.serve_with_limit(&input[..], &mut output, 200).unwrap();
    let text = String::from_utf8(output).unwrap();
    let answers: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(answers.len(), 4, "{text}");
    assert_eq!(answers[0]["id"], 1);
    assert_eq!(answers[1]["error"]["code"], INVALID_REQUEST);
    assert!(
        answers[1]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("too long")
    );
    assert_eq!(answers[2]["id"], 1);
    assert_eq!(answers[3]["error"]["code"], INVALID_REQUEST);

    // A line exactly at the limit is read.
    let exact = format!(
        "{}{}",
        r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#,
        " ".repeat(60)
    );
    let mut output = Vec::new();
    let mut input = exact.clone().into_bytes();
    input.push(b'\n');
    s.serve_with_limit(&input[..], &mut output, exact.len())
        .unwrap();
    assert!(String::from_utf8(output).unwrap().contains("\"id\":3"));
}

#[test]
fn endless_input_without_a_newline_does_not_grow_the_memory() {
    // 40 MiB of one line, limit 1 MiB: the server answers once and reaches the end of the input.
    let mut s = Server::new();
    let endless = std::io::BufReader::new(Read::take(std::io::repeat(b'z'), 40 * 1024 * 1024));
    let mut output = Vec::new();
    s.serve_with_limit(endless, &mut output, 1024 * 1024)
        .unwrap();
    let text = String::from_utf8(output).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(text.contains("too long"));
}

#[test]
fn a_byte_order_mark_on_the_first_line_is_ignored() {
    let mut s = Server::new();
    let mut input: Vec<u8> = vec![0xef, 0xbb, 0xbf];
    input.extend_from_slice(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#);
    input.push(b'\n');
    input.extend_from_slice(&[0xef, 0xbb, 0xbf]);
    input.extend_from_slice(br#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#);
    input.push(b'\n');
    let mut output = Vec::new();
    s.serve(&input[..], &mut output).unwrap();
    let answers: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0]["result"], json!({}));
    // Only the first line may carry one: a mark later is part of the text, hence a parse error.
    assert_eq!(answers[1]["error"]["code"], PARSE_ERROR);
}

#[test]
fn a_pk2_fit_runs_over_mcp_and_its_initial_estimates_are_refused_readably() {
    let mut s = Server::new();
    // The tool schema lists the two-compartment ids.
    let list = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    );
    let fit_run = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "fit_run")
        .unwrap();
    assert!(
        fit_run["inputSchema"]
            .to_string()
            .contains("pk2.oral_1_lag")
    );
    // A pk2 profile from model_simulate (public oracle parameters), 1 % alternating error.
    let times = [
        0.1, 0.25, 0.5, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 36.0, 48.0,
    ];
    let sim = call(
        &mut s,
        2,
        "model_simulate",
        json!({ "model": "pk2.iv_bolus", "dose": 100,
                "params": { "cl": 2, "vc": 10, "q": 4, "vp": 8 }, "times": times }),
    );
    assert_eq!(sim["result"]["isError"], false, "{sim}");
    let conc = sim["result"]["structuredContent"]["conc"]
        .as_array()
        .unwrap();
    let mut csv = String::from("time,conc,dose\n");
    for (i, (t, c)) in times.iter().zip(conc).enumerate() {
        let noise = if i % 2 == 0 { 1.01 } else { 0.99 };
        csv.push_str(&format!("{t},{},100\n", c.as_f64().unwrap() * noise));
    }
    let r = call(
        &mut s,
        3,
        "data_import",
        json!({ "name": "pk2", "csv": csv }),
    );
    let id = r["result"]["structuredContent"]["worksheet"]["id"].clone();
    let fit = call(
        &mut s,
        4,
        "fit_run",
        json!({ "worksheet": id, "model": "pk2.iv_bolus",
                "initial": { "cl": 1.6, "vc": 11, "q": 3.2, "vp": 9 } }),
    );
    assert_jsonrpc(&fit);
    assert_eq!(fit["result"]["isError"], false, "{fit}");
    let ok = &fit["result"]["structuredContent"]["result"]["outcome"]["ok"];
    assert_eq!(ok["status"], "converged", "{ok}");
    assert!(ok["values"]["estimate.cl"].as_f64().is_some());
    // No automatic initial estimates for pk2: a tool error that says what to do.
    let r = call(
        &mut s,
        5,
        "fit_initial_estimates",
        json!({ "worksheet": id, "model": "pk2.iv_bolus" }),
    );
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("fit_error: "), "{text}");
    assert!(text.contains("enter initial estimates"), "{text}");
}

/// The `tools/list` entry of `analysis_compare` may add at most this many bytes to the list
/// (T-042: a small tool; every tool is read by the model at the start of every conversation).
const COMPARE_TOOL_BUDGET: usize = 600;

#[test]
fn the_compare_tool_is_small_and_read_only() {
    let mut s = Server::new();
    let r = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    );
    let tools = r["result"]["tools"].as_array().unwrap();
    let tool = tools
        .iter()
        .find(|t| t["name"] == "analysis_compare")
        .expect("analysis_compare is a tool");
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert_eq!(tool["inputSchema"]["required"], json!(["a", "b"]));
    // The entry plus the comma that separates it from the next one.
    let growth = tool.to_string().len() + 1;
    assert!(
        growth < COMPARE_TOOL_BUDGET,
        "analysis_compare adds {growth} bytes to tools/list; the budget is {COMPARE_TOOL_BUDGET}"
    );
    // One line of description.
    let description = tool["description"].as_str().unwrap();
    assert!(!description.contains('\n'), "{description}");
}

#[test]
fn two_analyses_are_compared_over_the_session() {
    let mut s = Server::new();
    let r = call(
        &mut s,
        1,
        "data_import",
        json!({ "name": "w", "csv": "time (h),conc (mg/L),dose (mg)\n0,0,10\n0.5,4,10\n1,5,10\n2,3,10\n4,1,10\n8,0.2,10\n" }),
    );
    let ws = r["result"]["structuredContent"]["worksheet"]["id"].clone();
    let mut ids = Vec::new();
    for (i, method) in ["linear", "lin_up_log_down"].iter().enumerate() {
        let r = call(
            &mut s,
            2 + i as u64,
            "nca_run",
            json!({ "worksheet": ws, "route": "extravascular",
                    "options": { "auc_method": method,
                                 "units": { "time": "h", "concentration": "mg/L", "dose": "mg" } } }),
        );
        assert_eq!(r["result"]["isError"], false, "{r}");
        ids.push(r["result"]["structuredContent"]["id"].clone());
    }
    let r = call(
        &mut s,
        9,
        "analysis_compare",
        json!({ "a": ids[0], "b": ids[1], "parameters": ["auclast", "cmax"] }),
    );
    assert_jsonrpc(&r);
    assert_eq!(r["result"]["isError"], false, "{r}");
    let out = &r["result"]["structuredContent"];
    let rows = out["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let auc = &rows[0];
    let (a, b) = (auc["a"].as_f64().unwrap(), auc["b"].as_f64().unwrap());
    assert!(b < a, "{auc}");
    assert_eq!(auc["difference"], b - a);
    assert_eq!(auc["relative_percent"], (b - a) / a * 100.0);
    assert_eq!(auc["ratio"], b / a);
    assert_eq!(auc["difference_unit"], "h·mg/L");
    assert_eq!(rows[1]["difference"], 0.0);
    // The text content is the same JSON, and the dotted id works too.
    let text: Value =
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(&text, out);
    let r = call(
        &mut s,
        10,
        "analysis.compare",
        json!({ "a": ids[0], "b": 99 }),
    );
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("unknown_analysis: "), "{text}");
    // Nothing was stored by comparing.
    assert_eq!(s.engine().project().analyses().len(), 2);
}

/// The seal is for programs that verify. What the model reads, and what a number gate checks a
/// quotation against, is the text and the structured content: they must not change.
#[test]
fn the_seal_of_a_result_is_in_its_meta_and_nowhere_else() {
    let mut s = Server::new();
    let r = call(
        &mut s,
        1,
        "data_import",
        json!({ "name": "w", "csv": "time,conc,dose\n0,0,10\n1,5,10\n2,3,10\n4,1,10\n8,0.2,10\n" }),
    );
    let result = &r["result"];
    let mut members: Vec<&str> = result
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    members.sort_unstable();
    assert_eq!(
        members,
        ["_meta", "content", "isError", "structuredContent"]
    );

    let seal = &result["_meta"][SEAL_KEY];
    assert_eq!(seal["format"], 1);
    assert_eq!(seal["engine"], env!("CARGO_PKG_VERSION"));
    let hash = seal["sha256"].as_str().unwrap();
    assert!(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(seal["input"].as_str().map(str::len), Some(64));
    assert!(
        result["_meta"][AT_KEY]
            .as_str()
            .is_some_and(|t| t.len() == 20 && t.ends_with('Z')),
        "{}",
        result["_meta"]
    );
    // The same seal as the engine's history holds.
    let entry = s.engine().history().entries().last().unwrap();
    assert_eq!(entry.seal.as_ref().map(|x| x.sha256.as_str()), Some(hash));

    // Neither the hash nor any member of the seal is in what the model reads.
    let read = format!("{} {}", result["content"], result["structuredContent"]);
    for word in [hash, "sha256", "caladrius/", "\"engine\"", "\"commit\""] {
        assert!(!read.contains(word), "`{word}` is in {read}");
    }
    let input = seal["input"].as_str().unwrap();
    assert!(!read.contains(input));

    // A failure carries its seal in the same place and says nothing of it in its text.
    let r = call(&mut s, 2, "nca_run", json!({ "worksheet": 99 }));
    assert_eq!(r["result"]["isError"], true);
    let failed = r["result"]["_meta"][SEAL_KEY]["sha256"].as_str().unwrap();
    assert!(!r["result"]["content"].to_string().contains(failed));
    assert_ne!(failed, hash);
}

#[test]
fn the_same_session_gives_the_same_seals_over_mcp_and_every_tool_keeps_its_answer_clean() {
    let session = |server: &mut Server| -> Vec<(String, Value)> {
        let mut seen = Vec::new();
        for (n, command) in caladrius_engine::describe().into_iter().enumerate() {
            let r = call(server, n as u64, &command.id, command.example.clone());
            let result = r["result"].clone();
            let read = format!("{} {}", result["content"], result["structuredContent"]);
            match result["_meta"][SEAL_KEY]["sha256"].as_str() {
                Some(hash) => {
                    assert!(
                        !read.contains(hash),
                        "{}: the seal is in the answer",
                        command.id
                    );
                    seen.push((
                        command.id.clone(),
                        result["_meta"][SEAL_KEY]["sha256"].clone(),
                    ));
                }
                None => assert!(
                    matches!(command.id.as_str(), "project.load" | "project.replay"),
                    "{}: no seal",
                    command.id
                ),
            }
            assert!(
                !has_digest(&read),
                "{}: a digest is in the answer",
                command.id
            );
        }
        seen
    };
    let first = session(&mut Server::new());
    let second = session(&mut Server::new());
    assert!(first.len() >= 20, "{}", first.len());
    assert_eq!(first, second);
}

/// A string of 40 or more lower-case hexadecimal digits: a hash, a commit.
fn has_digest(text: &str) -> bool {
    let mut run = 0;
    for b in text.bytes() {
        if matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            run += 1;
            if run >= 40 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

/// What the model reads of a result: its text and its structured content.
fn read_by_the_model(result: &Value) -> String {
    format!("{} {}", result["content"], result["structuredContent"])
}

const TABLE: &str = "time,conc,dose\n0,0,10\n1,5,10\n2,3,10\n4,1,10\n8,0.2,10\n";

#[test]
fn a_listing_and_a_save_show_the_model_no_seal_and_keep_the_whole_answer_in_meta() {
    let mut s = Server::new();
    call(
        &mut s,
        1,
        "data_import",
        json!({ "name": "w", "csv": TABLE }),
    );
    call(
        &mut s,
        2,
        "nca_run",
        json!({ "worksheet": 1, "route": "iv_bolus" }),
    );

    let listed = call(&mut s, 3, "history_list", json!({}))["result"].clone();
    let shown = &listed["structuredContent"]["entries"];
    assert_eq!(shown.as_array().map(Vec::len), Some(2));
    for entry in shown.as_array().unwrap() {
        assert!(
            entry.get("seal").is_none() && entry.get("at").is_none(),
            "{entry}"
        );
    }
    assert!(!has_digest(&read_by_the_model(&listed)));
    assert!(!read_by_the_model(&listed).contains("sha256"));
    // The whole answer is in the metadata, and it is the engine's own.
    let whole = &listed["_meta"][RESULT_KEY];
    let sealed = &whole["entries"][0]["seal"];
    let expected = s.engine().history().entries()[0].seal.as_ref().unwrap();
    assert_eq!(sealed["sha256"].as_str(), Some(expected.sha256.as_str()));
    assert!(whole["entries"][0]["at"].is_string());
    assert_eq!(whole["total"], listed["structuredContent"]["total"]);

    // A save: the project to keep is complete in the metadata, and the model reads the project
    // as it was before seals existed.
    let saved = call(&mut s, 4, "project_save", json!({}))["result"].clone();
    assert!(!has_digest(&read_by_the_model(&saved)));
    let history = saved["structuredContent"]["project"]["history"]
        .as_array()
        .unwrap();
    assert!(
        history
            .iter()
            .all(|e| e.get("seal").is_none() && e.get("at").is_none())
    );
    let kept = &saved["_meta"][RESULT_KEY]["project"];
    assert!(kept["history"][0]["seal"]["sha256"].is_string());
    // The rest of the project is the same text in both.
    let mut a = kept.clone();
    let mut b = saved["structuredContent"]["project"].clone();
    a.as_object_mut().unwrap().remove("history");
    b.as_object_mut().unwrap().remove("history");
    assert_eq!(a, b);
    // The command's own seal is still where it was.
    assert!(saved["_meta"][SEAL_KEY]["sha256"].is_string());

    // Another answer is shown as it is, and has nothing but its seal in the metadata.
    let described = call(&mut s, 5, "project_describe", json!({}))["result"].clone();
    assert!(described["_meta"].get(RESULT_KEY).is_none());
}

#[test]
fn a_replay_tells_the_model_the_verdict_and_keeps_the_digests_for_the_program() {
    let mut s = Server::new();
    call(
        &mut s,
        1,
        "data_import",
        json!({ "name": "w", "csv": TABLE }),
    );
    call(
        &mut s,
        2,
        "nca_run",
        json!({ "worksheet": 1, "route": "iv_bolus" }),
    );
    let replayed = call(&mut s, 3, "project_replay", json!({}))["result"].clone();
    assert_eq!(replayed["isError"], false);
    let report = &replayed["structuredContent"];
    assert_eq!(report["verdict"], "verified", "{report}");
    assert_eq!(report["counts"]["matched"], 2);
    assert!(report["summary"].as_str().unwrap().contains("bit for bit"));
    // Words and counts for the model; no digest, no engine, nothing a gate would take for numbers.
    let read = read_by_the_model(&replayed);
    assert!(!has_digest(&read), "{read}");
    assert!(!read.contains("sha256"));
    assert!(report.get("engine").is_none() && report.get("sealed_by").is_none());
    assert!(report["state"].get("stored").is_none() && report["state"].get("replayed").is_none());
    assert!(report["steps"][0].get("stored").is_none());
    assert!(report["steps"][0].get("recomputed").is_none());
    assert_eq!(report["steps"][0]["status"], "match");
    // The program that checks finds them in the metadata; a replay carries no seal of its own.
    let whole = &replayed["_meta"][RESULT_KEY];
    let first = s.engine().history().entries()[0].seal.as_ref().unwrap();
    assert_eq!(
        whole["steps"][0]["stored"].as_str(),
        Some(first.sha256.as_str())
    );
    assert_eq!(whole["steps"][0]["recomputed"], whole["steps"][0]["stored"]);
    assert_eq!(whole["engine"]["version"], env!("CARGO_PKG_VERSION"));
    assert!(replayed["_meta"].get(SEAL_KEY).is_none());
    assert!(
        s.engine()
            .history()
            .entries()
            .last()
            .unwrap()
            .seal
            .is_none()
    );

    // A project given to the tool, with one cell of its data changed in the history.
    let saved = call(&mut s, 4, "project_save", json!({}))["result"].clone();
    let mut project = saved["_meta"][RESULT_KEY]["project"].clone();
    let csv = project["history"][0]["params"]["csv"]
        .as_str()
        .unwrap()
        .to_owned();
    project["history"][0]["params"]["csv"] = json!(csv.replacen("1,5,10", "1,6,10", 1));
    let bad = call(&mut s, 5, "project_replay", json!({ "project": project }))["result"].clone();
    let report = &bad["structuredContent"];
    assert_eq!(report["verdict"], "diverged", "{report}");
    assert_eq!(report["first_divergence"]["seq"], 1);
    assert_eq!(report["first_divergence"]["command"], "data.import");
    assert!(report["first_divergence"].get("stored").is_none());
    assert!(!has_digest(&read_by_the_model(&bad)));
    let whole = &bad["_meta"][RESULT_KEY];
    assert_ne!(
        whole["first_divergence"]["stored"],
        whole["first_divergence"]["recomputed"]
    );
}

#[test]
fn fit_run_with_subject_all_fits_every_subject_and_the_help_says_so() {
    let mut s = Server::new();
    let r = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2024-11-05", "capabilities": {},
                            "clientInfo": { "name": "t", "version": "0" } } }),
    );
    let help = r["result"]["instructions"].as_str().unwrap();
    assert!(
        help.contains("\"all\" for one independent fit per subject"),
        "{help}"
    );
    assert!(help.contains("really labelled \"all\""), "{help}");
    let csv = "subject,time,conc,dose\n\
a,0,10,100\na,1,6,100\na,2,3.7,100\na,4,1.4,100\na,8,0.2,100\n\
b,0,12,100\nb,1,7,100\nb,2,4.4,100\nb,4,1.7,100\nb,8,0.3,100\n";
    let r = call(&mut s, 2, "data_import", json!({ "name": "w", "csv": csv }));
    let id = r["result"]["structuredContent"]["worksheet"]["id"].clone();
    // The default is unchanged.
    let r = call(
        &mut s,
        3,
        "fit_run",
        json!({ "worksheet": id, "model": "pk1.iv_bolus" }),
    );
    assert_eq!(r["result"]["isError"], true);
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("subject_required")
    );
    let r = call(
        &mut s,
        4,
        "fit_run",
        json!({ "worksheet": id, "subject": "all", "model": "pk1.iv_bolus" }),
    );
    assert_eq!(r["result"]["isError"], false, "{r}");
    let result = &r["result"]["structuredContent"]["result"];
    assert_eq!(result["kind"], "fits");
    let subjects: Vec<&str> = result["subjects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["subject"].as_str().unwrap())
        .collect();
    assert_eq!(subjects, ["a", "b"]);
    // The tool description says what `all` gives.
    let tools = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/list" }),
    );
    let fit = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "fit_run")
        .unwrap();
    assert!(
        fit["description"]
            .as_str()
            .unwrap()
            .contains("`subject` = all")
    );
}

#[test]
fn a_pk3_fit_runs_over_mcp_and_its_initial_estimates_are_refused_readably() {
    let mut s = Server::new();
    // The tool schema lists the three-compartment ids and their parameter sets.
    let list = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    );
    for name in [
        "fit_run",
        "fit_evaluate",
        "fit_initial_estimates",
        "model_simulate",
    ] {
        let tool = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap();
        let schema = tool["inputSchema"].to_string();
        assert!(schema.contains("pk3.oral_0_lag"), "{name}");
        assert!(schema.contains("cl,vc,q2,vp2,q3,vp3"), "{name}");
    }
    // A pk3 profile from model_simulate (public oracle parameters), 1 % alternating error.
    let times = [
        0.05, 0.1, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 36.0,
        48.0, 72.0, 96.0, 120.0,
    ];
    let sim = call(
        &mut s,
        2,
        "model_simulate",
        json!({ "model": "pk3.iv_bolus", "dose": 100,
                "params": { "cl": 3, "vc": 8, "q2": 9.5, "vp2": 9.5, "q3": 6.3, "vp3": 31.5 },
                "times": times }),
    );
    assert_eq!(sim["result"]["isError"], false, "{sim}");
    let conc = sim["result"]["structuredContent"]["conc"]
        .as_array()
        .unwrap();
    let mut csv = String::from("time,conc,dose\n");
    for (i, (t, c)) in times.iter().zip(conc).enumerate() {
        let noise = if i % 2 == 0 { 1.01 } else { 0.99 };
        csv.push_str(&format!("{t},{},100\n", c.as_f64().unwrap() * noise));
    }
    let r = call(
        &mut s,
        3,
        "data_import",
        json!({ "name": "pk3", "csv": csv }),
    );
    let id = r["result"]["structuredContent"]["worksheet"]["id"].clone();
    let fit = call(
        &mut s,
        4,
        "fit_run",
        json!({ "worksheet": id, "model": "pk3.iv_bolus",
                "initial": { "cl": 3.2, "vc": 7.5, "q2": 9.0, "vp2": 10.0, "q3": 6.0, "vp3": 30.0 } }),
    );
    assert_jsonrpc(&fit);
    assert_eq!(fit["result"]["isError"], false, "{fit}");
    let ok = &fit["result"]["structuredContent"]["result"]["outcome"]["ok"];
    assert!(ok["status"].is_string(), "{ok}");
    assert!(ok["values"]["estimate.cl"].as_f64().is_some());
    // No automatic initial estimates for pk3: a tool error that says what to do.
    let r = call(
        &mut s,
        5,
        "fit_initial_estimates",
        json!({ "worksheet": id, "model": "pk3.iv_bolus" }),
    );
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("fit_error: "), "{text}");
    assert!(text.contains("three-compartment"), "{text}");
    assert!(text.contains("initial value"), "{text}");
    // A refusal of the model is a tool error with its sentence.
    let r = call(
        &mut s,
        6,
        "model_simulate",
        json!({ "model": "pk3.iv_bolus", "dose": 100,
                "params": { "cl": 0, "vc": 8, "q2": 9.5, "vp2": 9.5, "q3": 6.3, "vp3": 31.5 },
                "times": [1] }),
    );
    assert_eq!(r["result"]["isError"], true);
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.starts_with("model_error: ") && text.contains("cl"),
        "{text}"
    );
}

#[test]
fn popnca_run_and_export_work_over_mcp() {
    let mut s = Server::new();
    let list = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    );
    let popnca_tool = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "popnca_run")
        .expect("popnca_run tool exposed");
    assert_eq!(popnca_tool["annotations"]["readOnlyHint"], false);
    assert!(
        popnca_tool["inputSchema"]["properties"]
            .get("residual")
            .is_some()
    );

    let csv = "Subject,Time (h),Conc (mg/L),Dose (mg)\n\
S1,1.5,4.0,100\nS1,5.5,7.0,100\nS1,12.5,3.0,100\nS1,22.0,<1.0,100\n\
S2,1.5,3.0,100\nS2,5.5,5.0,100\nS2,12.5,3.2,100\nS2,22.0,<1.0,100\n\
S3,1.5,6.0,100\nS3,5.5,5.0,100\nS3,12.5,4.0,100\nS3,22.0,1.5,100\n\
S4,1.5,<1.0,100\nS4,5.5,4.0,100\nS4,12.5,2.0,100\nS4,22.0,<1.0,100\n";
    let imp = call(
        &mut s,
        2,
        "data_import",
        json!({ "name": "oral", "csv": csv }),
    );
    assert_eq!(imp["result"]["isError"], false, "{imp}");
    let ws = imp["result"]["structuredContent"]["worksheet"]["id"].clone();

    let run = call(
        &mut s,
        3,
        "popnca_run",
        json!({
            "worksheet": ws,
            "route": "oral",
            "lloq": 1.0,
            "ci_seed": 12345,
            "eval_times": [1.5, 5.5],
        }),
    );
    assert_jsonrpc(&run);
    assert_eq!(run["result"]["isError"], false, "{run}");
    let sc = &run["result"]["structuredContent"];
    assert_eq!(sc["kind"], "popnca");
    assert_eq!(sc["status"], json!({ "state": "fresh" }));
    assert_eq!(sc["result"]["subjects"][0]["peak_status"], "computed");

    let exp = call(
        &mut s,
        4,
        "export_table",
        json!({ "table": "popnca.subjects", "analysis": sc["id"] }),
    );
    assert_eq!(exp["result"]["isError"], false, "{exp}");
    assert_eq!(
        exp["result"]["structuredContent"]["rows"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

#[test]
fn pop_fit_saem_works_over_mcp_with_seal_and_replay() {
    let mut s = Server::new();
    let list = send(
        &mut s,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    );
    let pop_tool = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "pop_fit")
        .expect("pop_fit tool exposed");
    let method_enum =
        pop_tool["inputSchema"]["$defs"]["PopOptions"]["properties"]["method"]["anyOf"][0]["enum"]
            .as_array()
            .expect("PopOptions method enum");
    assert!(
        method_enum.iter().any(|v| v == "saem"),
        "expected saem in {method_enum:?}"
    );
    assert!(
        pop_tool["inputSchema"]["$defs"]["PopOptions"]["properties"]
            .get("seed")
            .is_some()
    );
    assert!(
        pop_tool["inputSchema"]["$defs"]
            .get("SaemOptions")
            .is_some()
    );

    let csv_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../oracle/data/population/event_theoph.csv");
    let csv = std::fs::read_to_string(&csv_path).unwrap();
    let imp = call(
        &mut s,
        2,
        "data_import",
        json!({ "name": "theoph", "csv": csv }),
    );
    assert_eq!(imp["result"]["isError"], false, "{imp}");
    let ws = imp["result"]["structuredContent"]["worksheet"]["id"].clone();

    let run = call(
        &mut s,
        3,
        "pop_fit",
        json!({
            "worksheet": ws,
            "model": "pk1.oral_1",
            "initial": { "v": 32.0, "cl": 2.8, "ka": 1.5 },
            "random_effects": ["cl", "v", "ka"],
            "omega": [[0.09, 0.0, 0.0], [0.0, 0.04, 0.0], [0.0, 0.0, 0.25]],
            "omega_shape": "diagonal",
            "error_model": "additive",
            "error_init": [0.7],
            "options": {
                "method": "saem",
                "seed": 42,
                "saem": {
                    "k1": 12,
                    "k2": 8,
                    "n_chains": 2,
                    "burn_in": 2,
                    "mcmc_steps": [1, 1, 1],
                    "is_draws": 200,
                },
            },
        }),
    );
    assert_jsonrpc(&run);
    assert_eq!(run["result"]["isError"], false, "{run}");
    let sc = &run["result"]["structuredContent"];
    assert_eq!(sc["method"], "saem");
    assert!(sc["bic_lme"].as_f64().is_some_and(f64::is_finite));
    assert!(sc["saem"]["mcmc"].is_object());
    assert!(
        sc["saem"]["importance_sampling"]["ess_min"]
            .as_f64()
            .is_some()
    );
    assert!(run["result"]["_meta"][SEAL_KEY]["sha256"].is_string());
    assert!(
        !has_digest(&read_by_the_model(&run["result"])),
        "model-visible reply must not leak seal digest"
    );

    let replayed = call(&mut s, 4, "project_replay", json!({}))["result"].clone();
    assert_eq!(replayed["isError"], false, "{replayed}");
    assert_eq!(replayed["structuredContent"]["verdict"], "verified");
    assert_eq!(replayed["structuredContent"]["counts"]["matched"], 2);
}
