BEGIN {
  if (role !~ /^(control|baseline|donor|repeat)$/ || profile !~ /^(original|text|complete)$/) exit 1
  if (role == "control") {
    expected = "93004 cases: 28349 pass, 64655 unsupported"
    count = 64655
  } else if (profile == "complete") {
    expected = "93004 cases: 93004 pass"
    count = 0
  } else if (profile == "text") {
    expected = "93004 cases: 14 fail, 92990 pass"
    count = 14
  } else {
    expected = "93004 cases: 21 fail, 92983 pass"
    count = 21
  }
}
profile == "complete" && $0 != expected { exit 1 }
/^test262\// {
  if ($0 !~ /^test262\/[^:]+#(sloppy|strict|module): /) exit 1
  if (role == "control" ? $0 !~ /: unsupported: / : $0 !~ /: fail: /) exit 1
  if (profile == "text" && $0 !~ /^test262\/built-ins\/DataView\/[^:]+#(strict|sloppy): fail: uncaught runtime Test262Error:/) exit 1
  sub(/:.*/, "")
  if (seen[$0]++) exit 1
  print
  n++
}
/^[0-9]+ cases:/ {
  if ($0 != expected) exit 1
  reports++
}
END { if (reports != 1 || n != count) exit 1 }
