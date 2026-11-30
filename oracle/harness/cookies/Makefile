.POSIX:

ROOT := $(abspath $(CURDIR)/../../..)

.PHONY: cookies-harness
cookies-harness:
	mkdir -p $(ROOT)/.work/tmp/cookies
	tag=$$(sh $(ROOT)/oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(ROOT),dst=/lane -e TMPDIR=/lane/.work/tmp/cookies "$$tag" python3 -B /lane/oracle/harness/cookies/build.py

.PHONY: cookies-record
cookies-record:
	PYTHONPATH=$(ROOT)/oracle/harness/cookies python3 -B $(ROOT)/oracle/harness/cookies/record.py
