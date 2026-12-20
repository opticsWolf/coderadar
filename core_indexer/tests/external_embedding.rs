//! External HTTP embedding lane against a tiny local OpenAI-compatible stub.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

/// Read one HTTP request (headers + Content-Length body) and return
/// `(request_line, body)`.
fn read_request(stream: &mut std::net::TcpStream) -> (String, String) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut chunk).expect("read request");
        if n == 0 {
            panic!("connection closed before headers");
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let request_line = head.lines().next().unwrap_or("").to_string();
    let length = head
        .lines()
        .find_map(|line| {
            let lower = line.to_ascii_lowercase();
            lower
                .strip_prefix("content-length:")
                .and_then(|value| value.trim().parse::<usize>().ok())
        })
        .unwrap_or(0);
    while buf.len() < header_end + length {
        let n = stream.read(&mut chunk).expect("read body");
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..header_end + length]).to_string();
    (request_line, body)
}

#[test]
fn http_embedding_lane_serves_documents_and_queries() {
    std::env::remove_var("CODERADAR_DETERMINISTIC_EMBEDDINGS");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
    let addr = listener.local_addr().expect("addr");
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_server = Arc::clone(&seen);
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let (line, body) = read_request(&mut stream);
            assert_eq!(line, "POST /v1/embeddings HTTP/1.1");
            let request: Value = serde_json::from_str(&body).expect("json request");
            let count = request
                .get("input")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            seen_server.lock().expect("seen").push(request);
            let data: Vec<Value> = (0..count)
                .map(|index| {
                    json!({
                        "object": "embedding",
                        "index": index,
                        "embedding": [1.25, -0.5],
                    })
                })
                .collect();
            let payload = json!({"object": "list", "data": data});
            let text = payload.to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                text.len(),
                text
            );
            stream
                .write_all(response.as_bytes())
                .expect("write response");
            stream.flush().expect("flush");
        }
    });

    let config = json!({
        "embedding": {
            "model": "google/embeddinggemma-2",
            "dimension": 2,
            "endpoint_url": format!("http://{addr}"),
            "timeout_ms": 5000
        }
    });
    core_indexer::config_activation::apply_config(&config).expect("apply config");

    let vectors = core_indexer::api::embed_texts_checked(
        "google/embeddinggemma-2",
        &["fn a() {}".to_string(), "fn b() {}".to_string()],
        32,
        2,
        false,
    )
    .expect("embed texts");
    assert_eq!(vectors, vec![vec![1.25, -0.5], vec![1.25, -0.5]]);

    let query = core_indexer::api::embed_query_text("google/embeddinggemma-2", "find a", 2)
        .expect("embed query");
    assert_eq!(query, vec![1.25, -0.5]);

    server.join().expect("stub server");
    let requests = seen.lock().expect("seen").clone();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["model"], "google/embeddinggemma-2");
    assert_eq!(requests[0]["task"], "Document");
    assert_eq!(requests[0]["dimensions"], 2);
    assert_eq!(requests[0]["input"], json!(["fn a() {}", "fn b() {}"]));
    assert_eq!(requests[1]["task"], "Query");
    assert_eq!(requests[1]["input"], json!(["find a"]));
}
