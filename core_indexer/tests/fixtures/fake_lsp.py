#!/usr/bin/env python3
"""Minimal deterministic stdio LSP server for CodeRadar's Rust tests.

Only the handful of protocol interactions exercised by `core_indexer::lsp`
are implemented. Incoming client messages are logged as JSON lines to the
path given by `--log` so tests can assert ordering, ids, versions and
document sync without a real language server.
"""

from __future__ import annotations

import argparse
import json
import os
import sys


def read_message():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line in (b"\r\n", b"\n"):
            break
        if b":" in line:
            key, value = line.split(b":", 1)
            headers[key.strip().lower()] = value.strip()
    length = int(headers.get(b"content-length", b"0"))
    body = sys.stdin.buffer.read(length)
    if len(body) < length:
        return None
    return json.loads(body.decode("utf-8"))


def send_message(message):
    payload = json.dumps(message, separators=(",", ":"), ensure_ascii=False).encode(
        "utf-8"
    )
    sys.stdout.buffer.write(
        b"Content-Length: " + str(len(payload)).encode("ascii") + b"\r\n\r\n"
    )
    sys.stdout.buffer.write(payload)
    sys.stdout.buffer.flush()


def location(uri, line, character):
    return {
        "uri": uri,
        "range": {
            "start": {"line": line, "character": character},
            "end": {"line": line, "character": character + 5},
        },
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--log", required=True)
    parser.add_argument("--mode", default="location")
    args = parser.parse_args()

    log_path = args.log
    mode = args.mode

    def log(entry):
        with open(log_path, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(entry, ensure_ascii=False) + "\n")
            handle.flush()

    try:
        log({"event": "started", "pid": os.getpid(), "mode": mode})
        if mode == "exit-on-start":
            os._exit(5)

        definitions = 0
        while True:
            message = read_message()
            if message is None:
                break
            log(message)
            method = message.get("method")
            msg_id = message.get("id")

            if method == "initialize":
                if mode == "hang-initialize":
                    continue
                if mode == "crash-on-initialize":
                    os._exit(4)
                if mode == "handshake":
                    send_message(
                        {
                            "jsonrpc": "2.0",
                            "id": 9001,
                            "method": "workspace/configuration",
                            "params": {"items": [{"section": "a"}, {"section": "b"}]},
                        }
                    )
                    send_message(
                        {
                            "jsonrpc": "2.0",
                            "id": 9002,
                            "method": "workspace/applyEdit",
                            "params": {"edit": {"changes": {}}},
                        }
                    )
                send_message(
                    {
                        "jsonrpc": "2.0",
                        "id": msg_id,
                        "result": {"capabilities": {"definitionProvider": True}},
                    }
                )
            elif method == "textDocument/definition":
                definitions += 1
                uri = message["params"]["textDocument"]["uri"]
                if mode in ("location", "handshake"):
                    send_message(
                        {"jsonrpc": "2.0", "id": msg_id, "result": [location(uri, 10, 4)]}
                    )
                elif mode == "locationlink":
                    start = {"line": 12, "character": 2}
                    end = {"line": 12, "character": 3}
                    send_message(
                        {
                            "jsonrpc": "2.0",
                            "id": msg_id,
                            "result": [
                                {
                                    "targetUri": uri,
                                    "targetRange": {"start": start, "end": end},
                                    "targetSelectionRange": {
                                        "start": start,
                                        "end": end,
                                    },
                                }
                            ],
                        }
                    )
                elif mode == "warming":
                    if definitions == 1:
                        send_message({"jsonrpc": "2.0", "id": msg_id, "result": None})
                    else:
                        send_message(
                            {
                                "jsonrpc": "2.0",
                                "id": msg_id,
                                "result": [location(uri, 10, 4)],
                            }
                        )
                elif mode == "transient":
                    if definitions == 1:
                        send_message(
                            {
                                "jsonrpc": "2.0",
                                "id": msg_id,
                                "error": {
                                    "code": -32801,
                                    "message": "content modified",
                                },
                            }
                        )
                    else:
                        send_message(
                            {
                                "jsonrpc": "2.0",
                                "id": msg_id,
                                "result": [location(uri, 10, 4)],
                            }
                        )
                elif mode == "provisional":
                    if definitions == 1:
                        send_message(
                            {
                                "jsonrpc": "2.0",
                                "id": msg_id,
                                "result": [location(uri, 0, 9)],
                            }
                        )
                    else:
                        send_message(
                            {
                                "jsonrpc": "2.0",
                                "id": msg_id,
                                "result": [location(uri, 10, 4)],
                            }
                        )
                elif mode == "hang-definition":
                    continue
                elif mode == "crash-on-definition":
                    os._exit(3)
                elif mode == "crash-once":
                    marker = log_path + ".crashed"
                    if not os.path.exists(marker):
                        with open(marker, "w", encoding="utf-8"):
                            pass
                        os._exit(3)
                    send_message(
                        {"jsonrpc": "2.0", "id": msg_id, "result": [location(uri, 10, 4)]}
                    )
                else:
                    send_message({"jsonrpc": "2.0", "id": msg_id, "result": None})
            elif method == "shutdown" and msg_id is not None:
                send_message({"jsonrpc": "2.0", "id": msg_id, "result": None})
            elif method == "exit":
                break
    except (BrokenPipeError, KeyboardInterrupt):
        return
    except Exception as error:  # pragma: no cover - debugging aid only
        try:
            log({"event": "error", "error": repr(error)})
        except Exception:
            pass
        raise


if __name__ == "__main__":
    main()
