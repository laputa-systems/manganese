use driver

type Event = {method: Str, params: Any}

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
      if event.method not in ["Browser.downloadWillBegin", "Browser.downloadProgress"] { continue }
      let id = json.get(event.params, ["guid"])?.require(Str)?
      fail "unmatched download" if id == "" or (guid != "" and id != guid)
      guid = id
      if event.method == "Browser.downloadWillBegin" {
        fail "unexpected download" if began or json.get(event.params, ["suggestedFilename"])? != "client-download.txt"
        began = true
      } else {
        let state = json.get(event.params, ["state"])?.require(Str)?
        fail "unexpected progress" if completed or state not in ["inProgress", "completed"]
        completed = state == "completed"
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
