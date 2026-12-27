type Report = {ok: Bool, archive: Str, clients: Map[Any]}
enum ReportStatus: Str { Matches = "ok", Differs = "oracle-differs" }
type Observation = {status: ReportStatus, evidence: Map[Any]}
type Sessions = {cycles: Int, before: List[Any], after: List[Any], outputs: List[Any]}

proc accepted(name: Str, item: Observation) {
  match item.status {
    Matches => { fail f"missing {name} evidence" if item.evidence.is_empty() }
    Differs => { fail f"{name} differed from the oracle" }
  }
}

proc verify_cycles(value: Map[Any]) {
  let cycles = value.get("cycles")?
  let before = value.get("sockets_before")?.require(List[Any])?
  let after = value.get("sockets_after")?.require(List[Any])?
  fail "expected ten SDK cycles without live sockets" unless cycles == 10 and before.is_empty() and after.is_empty()
}

proc verify_files(directory: Path, files: Map[Any]) {
  let digest = hash.sha256(directory / "profile/shadowdriver-upload.bin")?.hex()
  fail "upload source changed" unless digest == "fdd3a150eb287e97ae7fe655253a09ede06d0dc91da1c0fd0ef89f24333f475b"
  let uploads = files.get("uploads")?.require(List[Any])?
  let intact = uploads |> any { |entry| json.get(entry, ["sha256"], null) == digest and json.get(entry, ["length"], null) == 150000 }
  fail "fixture did not receive exact upload" unless intact and files.get("expected_sha256")? == digest
  let download = directory / "downloads/client-download.txt"
  fail "wrong blob download" unless download.read_bytes()? == b"client download" and files.get("download")? == "client download"
  let events = files.get("events")?.require(List[Any])?
  let first = json.get(events, [0, "params", "guid"])?.require(Str)?
  let completed = events |> any { |event|
    json.get(event, ["method"], null) == "Browser.downloadProgress" and
      json.get(event, ["params", "guid"], null) == first and json.get(event, ["params", "state"], null) == "completed"
  }
  fail "missing download events" unless completed and json.get(events, [0, "method"])? == "Browser.downloadWillBegin"
}

proc verify_profile(cookies: Any) {
  let snapshots = cookies.require(List[List[Any]])?
  fail "expected both profile sessions" unless snapshots.len() == 2
  for items in snapshots {
    let persisted = items |> any { |cookie|
      json.get(cookie, ["name"], null) == "contract_profile" and json.get(cookie, ["value"], null) == "persisted" and
        json.get(cookie, ["httpOnly"], null) == true and json.get(cookie, ["domain"], null) == "forms.test" and
        json.get(cookie, ["session"], null) == false
    }
    fail "missing persistent HttpOnly cookie" unless persisted
  }
}

proc facts(dir: Path) -> Result[Map[Any]] {
  let receipt = dir / "report.json"
  let select_clients = r"""{ok, archive, clients: (.clauses["7.5"].clients | with_entries(select(.key | startswith("shadowdriver-"))))}"""
  let raw = run.text jaq -c $select_clients $receipt
  let report = json.decode(raw)?.require(Report)?
  fail "expected a passing frozen 7.5 run" unless report.ok and report.archive == "hydrogen-r2-amd64"
  let archive = dir / "archive/chromium-156.0.8078.79-r2-linux-x86_64-musl.tar.xz"
  let clients = report.clients
  let sdk = json.get(clients, ["shadowdriver-sdk"])?.require(Map[Observation])?
  let crawler = json.get(clients, ["shadowdriver-crawler", "sessions"])?.require(Observation)?
  accepted("crawler", crawler)
  let sessions = crawler.evidence.require(Sessions)?
  fail "expected ten crawler cycles without live sockets" unless sessions.cycles == 10 and
    sessions.outputs.len() == 10 and sessions.before.is_empty() and sessions.after.is_empty()
  let names = ["discovery", "forms", "accessibility", "screenshot", "dialogs", "popups", "frames", "page-js", "sessions", "files", "profiles"]
  fail "wrong SDK workload inventory" unless sdk.len() == names.len()
  for name in names {
    accepted(name, sdk.get(name)?)
  }
  let directory = dir / "clients/shadowdriver-sdk"
  verify_cycles(sdk.get("sessions")?.evidence)
  verify_files(directory, sdk.get("files")?.evidence)
  verify_profile(sdk.get("profiles")?.evidence.get("cookies")?)
  let png = (directory / "shadowdriver.png").read_bytes()?
  let shot = sdk.get("screenshot")?.evidence
  fail "screenshot does not match its receipt" unless png.len() > 24 and png.len() == shot.get("bytes")? and
    png[0..8].hex() == "89504e470d0a1a0a" and shot.get("signature")? == png[0..8].hex()
  let events = sdk.get("dialogs")?.evidence.get("events")?
  var stable: Map[Any] = {}
  stable["archive"] = hash.sha256(archive)?.hex()
  stable["viewport"] = png[16..24].hex()
  stable["version"] = sdk.get("discovery")?.evidence.get("version")?
  stable["dialog"] = json.get(events, [0, "message"])?
  stable["dialog_kind"] = json.get(events, [0, "type"])?
  for name in ["accessibility", "forms", "page-js", "sessions"] {
    stable[name] = sdk.get(name)?.evidence
  }
  for i in range(10) {
    let file = dir / fp"clients/shadowdriver-crawler/capture-{i}/forms.test/workload/index.html"
    fail "capture missing the fixture" unless "Client workload" in file.read_text()?
    stable[f"capture-{i}"] = hash.sha256(file)?.hex()
  }
  stable
}

cli main(baseline: Path, candidate: Path) {
  fail "expected distinct run directories" if baseline == candidate
  let expected = facts(baseline)?
  let observed = facts(candidate)?
  for {key, value} in expected {
    fail f"Shadowdriver parity mismatch in {key}" unless observed.get(key)? == value
  }
  print "Matched all eleven SDK checks and ten crawler captures"
}
