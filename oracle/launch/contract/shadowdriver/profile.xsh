use driver

proc visit(client: ProcessHandle, step: Str) -> Result[Any] {
  let query = if step == "seed" { "?seed" } else { "" }
  let _ = driver.request(client, "navigate", "http://forms.test/profile" + query)?
  let cookies = driver.request(client, "cookies", null)?
  let found = json.get(cookies, ["cookies"])?.require(List[Any])? |> any { |cookie|
    json.get(cookie, ["name"], null) == "contract_profile" and
      json.get(cookie, ["value"], null) == "persisted" and json.get(cookie, ["httpOnly"], false) == true
  }
  fail f"missing persistent HttpOnly cookie at {step}" unless found
  cookies
}

cli main(step: Str) {
  fail "expected seed or read" unless step in ["seed", "read"]
  let client = driver.start()?
  defer { client.cancel() }
  driver.attach(client)
  let result = visit(client, step)
  let detached = driver.detach(client)
  let closed = driver.close(client)
  let cookies = result?
  detached?
  closed?
  print (json.encode({cookies})?)
}
