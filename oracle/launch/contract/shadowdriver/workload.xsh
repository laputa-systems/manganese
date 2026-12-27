use driver

type Event = {method: Str, params: Any}
type Targets = {targetInfos: List[Any]}
type Frame = {x: Float, y: Float}
type Shot = {data: Str}
type Tree = {nodes: List[Any]}

proc evaluate(client: ProcessHandle, expr: Str) -> Result[Any] {
  driver.request(client, "evaluate", expr)?
}

proc button(client: ProcessHandle, selector: Str) -> Result[Any] {
  evaluate(client, "(() => {const r=document.querySelector('#" + selector + "').getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()")?
}

proc click(client: ProcessHandle, selector: Str) {
  let _ = driver.request(client, "click", button(client, selector)?)?
}

proc targets(client: ProcessHandle) -> Result[Targets] {
  driver.request(client, "Target.getTargets", {})?.require()?
}

proc received(url: Str) -> Result[List[Any]] {
  let file = p"/evidence/requests.jsonl"
  for _ in range(100) {
    let records: List[Any] = collect {
      if file.exists() {
        for line in file.lines()? {
          let item = json.decode(line)?
          yield item when json.get(item, ["path"])? == url
        }
      }
    }
    return records if !records.is_empty()
    time.sleep(100ms)
  }
  fail f"no fixture request for {url}"
}

proc form(client: ProcessHandle) -> Result[Bool] {
  let _ = evaluate(client, "document.querySelector('#text').value='shadowdriver submission'")?
  click(client, "submit")
  let submitted = received("/submit")? |> any { json.get(., ["body"], null) == "text=shadowdriver+submission" }
  fail "missing submitted text" unless submitted
  submitted
}

proc wait_for_frame(client: ProcessHandle) {
  for _ in range(100) {
    return when evaluate(client, "window.crossReady === true")? == true
    time.sleep(100ms)
  }
  fail "cross-origin frame did not become ready"
}

proc coordinate(value: Any) -> Result[Float] {
  if let Ok(n) = value.require(Int) { n.float() } else { value.require()? }
}

proc point_at_frame(client: ProcessHandle, frame: Frame) {
  for attempt in range(100) {
    let _ = driver.request(client, "Input.dispatchMouseEvent", {type: "mouseMoved", x: frame.x + (attempt % 2).float(), y: frame.y})?
    time.sleep(100ms)
    let events = evaluate(client, "window.crossEvents")?.require(List[Any])?
    let moved = events |> any { |event| json.get(event, ["type"], null) == "pointermove" and json.get(event, ["target"], null) == "cross-click" }
    return when moved
  }
  fail "cross-origin button did not receive pointer movement"
}

proc frames(client: ProcessHandle, result: Map[Any]) -> Result[Map[Any]] {
  var out = result
  wait_for_frame(client)
  let same = evaluate(client, "document.querySelector('#same').contentDocument.querySelector('#same-text').textContent")?
  fail "same-origin frame content differs" unless same == "same-origin frame"
  out["same_frame"] = same
  let _ = driver.request(client, "Target.setDiscoverTargets", {discover: true})?
  let before = targets(client)?
  let iframe = before.targetInfos |> any { |item| json.get(item, ["type"], null) == "iframe" and json.get(item, ["url"], null) == "http://frame.test/cross" }
  fail "cross-origin frame target missing" unless iframe
  out["frame_targets"] = before
  let box = evaluate(client, "(()=>{let r=document.querySelector('#cross').getBoundingClientRect();return {x:r.x+30,y:r.y+15}})()")?
  let frame = Frame(x: coordinate(json.get(box, ["x"])?)?, y: coordinate(json.get(box, ["y"])?)?)
  let hit = driver.request(client, "DOM.getNodeForLocation", {x: frame.x.floor()?, y: frame.y.floor()?})?
  let node = driver.request(client, "DOM.describeNode", {backendNodeId: json.get(hit, ["backendNodeId"])?})?
  point_at_frame(client, frame)
  let _ = driver.request(client, "click", frame)?
  let clicked = received("/frame-click")? |> any { json.get(., ["body"], null) == "clicked" }
  fail "missing cross-origin click" unless clicked
  out["cross_clicked"] = clicked
  out["frame_hit"] = {frame, node, events: evaluate(client, "window.crossEvents")?}
  out
}

proc popup(client: ProcessHandle) -> Result[Targets] {
  click(client, "popup")
  for _ in range(100) {
    let after = targets(client)?
    let popups = after.targetInfos |> where { json.get(., ["url"], null) == "http://forms.test/popup" }
    if !popups.is_empty() {
      for item in popups {
        let _ = driver.request(client, "Target.closeTarget", {targetId: json.get(item, ["targetId"])?})?
      }
      return after
    }
    time.sleep(100ms)
  }
  fail "missing popup target"
}

proc upload(client: ProcessHandle) -> Result[List[Any]] {
  let file = p"/profile/shadowdriver-upload.bin"
  let block = bytes.from_ints([i for i in range(256)])?
  let payload = bytes.concat([block for i in range(586)])[0..150000]
  file.write(payload, mode: 0o644)
  let document = driver.request(client, "DOM.getDocument", {})?
  let control = driver.request(client, "DOM.querySelector", {nodeId: json.get(document, ["root", "nodeId"])?, selector: "#upload"})?
  let _ = driver.request(client, "DOM.setFileInputFiles", {nodeId: json.get(control, ["nodeId"])?, files: [file.display()]})?
  click(client, "send-upload")
  let uploaded = received("/upload")?
  let digest = hash.sha256(payload).hex()
  let intact = uploaded |> any { |item| json.get(item, ["length"], null) == 150000 and json.get(item, ["sha256"], null) == digest }
  fail "uploaded bytes differ" unless intact
  uploaded
}

proc dialog(client: ProcessHandle) -> Result[List[Any]] {
  let _ = driver.request(client, "Page.enable", {})?
  let _ = evaluate(client, "setTimeout(()=>document.querySelector('#confirm').click(),0);true")?
  for _ in range(100) {
    let events = driver.request(client, "events", null)?.require(List[Event])?
    let dialogs = [event.params for event in events if event.method == "Page.javascriptDialogOpening"]
    if !dialogs.is_empty() {
      let _ = driver.request(client, "Page.handleJavaScriptDialog", {accept: true})?
      return dialogs
    }
    time.sleep(100ms)
  }
  fail "missing dialog"
}

proc download(client: ProcessHandle, result: Map[Any]) -> Result[Map[Any]] {
  var out = result
  let _ = driver.request(client, "Browser.setDownloadBehavior", {behavior: "allow", downloadPath: "/home/browser/Downloads", eventsEnabled: true})?
  let _ = driver.request(client, "activate", null)?
  let _ = driver.request(client, "Page.bringToFront", {})?
  let _ = evaluate(client, "window.downloadClicks=0;window.downloadErrors=[];window.addEventListener('error',e=>window.downloadErrors.push(e.message));document.querySelector('#blob').addEventListener('click',e=>{window.downloadClicks++;window.downloadClick={trusted:e.isTrusted,active:navigator.userActivation.isActive}})")?
  let point = button(client, "blob")?
  let hit = evaluate(client, "((p)=>document.elementFromPoint(p.x,p.y)?.id)(" + json.encode(point)? + ")")?
  fail "blob button obscured" unless hit == "blob"
  out["download_hit"] = hit
  let _ = driver.request(client, "click", point)?
  let file = p"/downloads/client-download.txt"
  var events: List[Event] = []
  for _ in range(100) {
    events += driver.request(client, "events", null)?.require(List[Event])?
    let completed = events |> any { .method == "Browser.downloadProgress" and json.get(.params, ["state"], null) == "completed" }
    break when completed and file.exists()
    time.sleep(100ms)
  }
  let downloaded = file.read_bytes()?
  fail "download bytes differ" unless downloaded == b"client download"
  out["download"] = downloaded as Str
  let clicks = evaluate(client, "window.downloadClicks")?
  let detail = evaluate(client, "({click:window.downloadClick,errors:window.downloadErrors,handler:String(document.querySelector(\"#blob\").onclick),url:String(URL),create:typeof URL.createObjectURL})")?
  fail "download click failed" unless clicks == 1 and json.get(detail, ["errors"])?.require(List[Any])?.len() == 0
  out["download_clicks"] = clicks
  out["download_click_detail"] = detail
  let _ = driver.request(client, "Browser.getVersion", {})?
  events += driver.request(client, "events", null)?.require(List[Event])?
  let began = events |> any { .method == "Browser.downloadWillBegin" }
  let done = events |> any { .method == "Browser.downloadProgress" and json.get(.params, ["state"], null) == "completed" }
  fail "blob download did not complete" unless began and done
  out["download_events"] = events |> where .method.starts_with("Browser.download")
  out
}

proc exercise(client: ProcessHandle) -> Result[Map[Any]] {
  var result: Map[Any] = {}
  let version = driver.request(client, "Browser.getVersion", {})?
  let initial = targets(client)?
  fail "empty browser discovery" if initial.targetInfos.is_empty()
  result["version"] = version
  result["targets"] = initial
  let site = "http://forms.test/workload"
  let _ = driver.request(client, "navigate", site)?
  result["download_url_api_initial"] = evaluate(client, "({url:String(URL),create:typeof URL.createObjectURL,blob:typeof Blob,origin:location.origin})")?
  result["user_agent"] = evaluate(client, "navigator.userAgent")?
  let tree = driver.request(client, "Accessibility.getFullAXTree", {})?.require(Tree)?
  fail "empty accessibility tree" if tree.nodes.is_empty()
  result["ax_nodes"] = tree.nodes.len()
  let shot = driver.request(client, "Page.captureScreenshot", {format: "png"})?.require(Shot)?
  let png = shot.data.base64_decode()?
  fail "invalid screenshot" unless png.len() > 8 and png[0..8].hex() == "89504e470d0a1a0a"
  p"/evidence/shadowdriver.png".write(png, mode: 0o644)
  result["png_bytes"] = png.len()
  result["png_signature"] = png[0..8].hex()
  result["form_submission"] = form(client)?
  let _ = driver.request(client, "navigate", site)?
  result = frames(client, result)?
  result["before_popup"] = targets(client)?
  result["after_popup"] = popup(client)?
  result["uploads"] = upload(client)?
  result["upload_expected_sha256"] = hash.sha256(p"/profile/shadowdriver-upload.bin")?.hex()
  result["dialogs"] = dialog(client)?
  let answer = evaluate(client, "document.body.dataset.confirm")?
  fail "confirmation was not accepted" unless answer == "true"
  result["confirm"] = answer
  download(client, result)?
}

proc sockets() -> Result[List[List[Str]]] {
  let live: List[List[Str]] = collect {
    for file in [p"/proc/net/tcp", p"/proc/net/tcp6"] {
      if file == p"/proc/net/tcp" or file.exists() {
        for line in file.lines()? {
          let columns = line.fields()
          if columns[3] == "01" {
            let pair = columns[1..3]
            yield pair when pair |> any { .ends_with(":2405") or .ends_with(":240D") }
          }
        }
      }
    }
  }
  live
}

type Sessions = {cycles: Int, sockets_before: List[List[Str]], sockets_after: List[List[Str]]}

proc cycles(client: ProcessHandle) -> Result[Sessions] {
  time.sleep(200ms)
  let before = sockets()?
  for _ in range(10) {
    driver.attach(client)
    let version = driver.request(client, "Browser.getVersion", {})
    let detached = driver.detach(client)
    let _ = version?
    detached?
  }
  time.sleep(200ms)
  let after = sockets()?
  fail "live CDP sockets after detach" unless before.is_empty() and after.is_empty()
  Sessions(cycles: 10, sockets_before: before, sockets_after: after)
}

proc qualify(client: ProcessHandle) -> Result[Map[Any]] {
  driver.attach(client)
  let data = exercise(client)
  let detached = driver.detach(client)
  var observation = data?
  detached?
  observation["sessions"] = cycles(client)?
  observation
}

let client = driver.start()?
defer { client.cancel() }
let result = qualify(client)
let closed = driver.close(client)
let evidence = result?
closed?
print (json.encode(evidence)?)
