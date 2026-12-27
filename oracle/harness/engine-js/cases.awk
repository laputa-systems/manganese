/^test262\// {
  if ($0 !~ /^test262\/[^:]+#(sloppy|strict|module): /) exit 1
  if (role == "control" ? $0 !~ /: unsupported: / : $0 !~ /: fail: /) exit 1
  sub(/:.*/, "")
  if (seen[$0]++) exit 1
  print
  n++
}
/^[0-9]+ cases:/ {
  if (role == "control" ? $0 != "93004 cases: 28349 pass, 64655 unsupported" : $0 != "93004 cases: 21 fail, 92983 pass") exit 1
  reports++
}
END { if (reports != 1 || n != (role == "control" ? 64655 : 21)) exit 1 }
