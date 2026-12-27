cli main(output: Path) {
  let endpoint = e"CDP_ENDPOINT"?
  fail "invalid capture endpoint" unless endpoint in ["http://127.0.0.1:9221", "http://127.0.0.1:9229"]
  env ({BCTL_CDP_URL: endpoint, ALL_PROXY: "socks5h://127.0.0.1:1080"}) {
    run --timeout=145s /bin/grab --control-url-env --single --no-sitemap --no-ublock --no-stealth --out $output http://forms.test/workload
  }
  for entry in fs.walk(output, gitignore: false, hidden: true)? {
    if entry.kind == "file" and entry.path.name().ends_with(".html") and "Client workload" in entry.path.read_text()? {
      return
    }
  }
  fail "crawler capture omitted the client fixture"
}
