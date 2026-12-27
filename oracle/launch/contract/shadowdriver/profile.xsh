use driver

enum Stage { Seed, Read }

proc visit(client: ProcessHandle, step: Stage) -> Result[Any] {
  let query = match step {
    Seed => "?seed"
    Read => ""
  }
  let _ = driver.request(client, "navigate", "http://forms.test/profile" + query)?
  let cookies = driver.request(client, "cookies", null)?
  let found = json.get(cookies, ["cookies"])?.require(List[Any])? |> any { |cookie|
    json.get(cookie, ["name"], null) == "contract_profile" and
      json.get(cookie, ["value"], null) == "persisted" and json.get(cookie, ["httpOnly"], false) == true
  }
  fail "missing persistent HttpOnly cookie" unless found
  cookies
}

cli main(step: Str) {
  let stage = match step {
    "seed" => Seed
    "read" => Read
    else => { fail "expected seed or read" }
  }
  let client = driver.start()?
  defer { client.cancel() }
  driver.attach(client)
  let result = visit(client, stage)
  let detached = driver.detach(client)
  let closed = driver.close(client)
  let cookies = result?
  detached?
  closed?
  print (json.encode({cookies})?)
}
