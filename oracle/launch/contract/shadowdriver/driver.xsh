##! JSON lines for the contract client's Rust Shadowdriver process.

proc send(client: ProcessHandle, text: Str) {
  let line = bytes.from_text(text + "\n")
  var sent = 0
  while sent < line.len() {
    let written = client.write_stdin(line.slice(sent), timeout: 5s)?
    fail "SDK input closed" if written == 0
    sent += written
  }
}

proc expect(client: ProcessHandle, state: Str) {
  let line = client.read_stdout_line(64, timeout: 15s)?
  fail f"SDK did not report {state}" unless line == bytes.from_text(state)
}

## Start one SDK process for all connections in this workload.
export proc start() -> Result[ProcessHandle, Error] {
  let endpoint = e"CDP_ENDPOINT"?
  fail "invalid contract endpoint" unless endpoint in ["http://127.0.0.1:9221", "http://127.0.0.1:9229"]
  let client = process.spawn_duplex(process.command_argv(p"/bin/sdk", ["sdk"]), 115s)?
  send(client, endpoint)
  client
}

## Open a new external browser session and tab without stealth.
export proc attach(client: ProcessHandle) {
  send(client, "attach")
  expect(client, "attached")
}

## Send one SDK call and receive its unmodified JSON payload.
export proc request(client: ProcessHandle, method: Str, params: Any) -> Result[Any, Error] {
  send(client, json.encode({method, params})?)
  guard let line = client.read_stdout_line(8388608, timeout: 35s)? else {
    fail f"SDK closed during {method}"
  }
  json.decode(line as Str)?
}

## Wait until both the tab and the session have closed.
export proc detach(client: ProcessHandle) {
  send(client, json.encode({method: "detach", params: null})?)
  expect(client, "detached")
}

## Shut down the transport and verify its exit status.
export proc close(client: ProcessHandle) {
  client.close_stdin()
  expect(client, "closed")
  let status = wait client?
  fail "SDK cleanup failed" unless status.ok
}
