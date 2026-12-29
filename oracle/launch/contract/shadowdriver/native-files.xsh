use driver

enum Step { Start, Progress, Complete }
type Download = {guid: Str, step: Step}
type StartParams = {guid: Str, suggestedFilename: Str}
type ProgressParams = {guid: Str, state: Str}
type Event = {method: Str, params: Any}

pure download(event: Event) -> Result[Download?] {
  match event.method {
    "Browser.downloadWillBegin" => {
      let start = event.params.require(StartParams)?
      fail "unexpected filename" unless start.suggestedFilename == "client-download.txt"
      let step: Step = .Start
      {guid: start.guid, step}
    }
    "Browser.downloadProgress" => {
      let progress = event.params.require(ProgressParams)?
      let step: Step = match progress.state {
        "inProgress" => .Progress
        "completed" => .Complete
        else => { fail f"unexpected progress {progress.state}" }
      }
      {guid: progress.guid, step}
    }
    else => null
  }
}

proc click(client: ProcessHandle, id: Str) {
  let point = driver.request(client, "evaluate", "(()=>{const r=document.getElementById('" + id + "').getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()")?
  let _ = driver.request(client, "click", point)?
}

proc submit(client: ProcessHandle, site: Str) {
  let _ = driver.request(client, "navigate", site)?
  let _ = driver.request(client, "activate", null)?
  let _ = driver.request(client, "Page.bringToFront", {})?
  let file = p"/home/browser/Uploads/shadowdriver-upload.bin"
  let block = bytes.from_ints([i for i in range(256)])?
  file.write(bytes.concat([block for i in range(586)])[0..150000], mode: 0o600)
  let document = driver.request(client, "DOM.getDocument", {})?
  let root = json.get(document, ["root", "nodeId"])?
  let input = driver.request(client, "DOM.querySelector", {nodeId: root, selector: "#upload"})?
  let _ = driver.request(client, "DOM.setFileInputFiles", {nodeId: json.get(input, ["nodeId"])?, files: [file.display()]})?
  click(client, "send-upload")
  for _ in range(100) {
    return when driver.request(client, "evaluate", "document.title")? == "Stored 150000"
    time.sleep(50ms)
  }
  fail "missing upload acknowledgement"
}

proc receive(client: ProcessHandle) -> Result[Str] {
  let _ = driver.request(client, "Browser.setDownloadBehavior", {behavior: "allow", downloadPath: "/home/browser/Downloads", eventsEnabled: true})?
  click(client, "blob")
  let file = p"/home/browser/Downloads/client-download.txt"
  var guid = ""
  var began = false
  var completed = false
  for _ in range(100) {
    let events = driver.request(client, "events", null)?.require(List[Event])?
    for event in events {
      let update = download(event)?
      continue when update == null
      fail "unmatched download" if update.guid == "" or (guid != "" and update.guid != guid)
      guid = update.guid
      match update.step {
        Start => {
          fail "duplicate download" if began
          began = true
        }
        Progress => fail "progress after completion" if completed
        Complete => {
          fail "duplicate completion" if completed
          completed = true
        }
      }
    }
    if began and completed {
      fail "wrong download" unless file.read_bytes()? == b"client download"
      return guid
    }
    time.sleep(50ms)
  }
  fail "download did not complete"
}

proc exercise(client: ProcessHandle, site: Str) -> Result[Str] {
  submit(client, site)
  receive(client)?
}

cli main(site: Str) {
  let client = driver.start()?
  defer { client.cancel() }
  driver.attach(client)
  let result = exercise(client, site)
  let detached = driver.detach(client)
  let closed = driver.close(client)
  let guid = result?
  detached?
  closed?
  print (json.encode({guid})?)
}
