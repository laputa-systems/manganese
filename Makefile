.POSIX:

ARCH = x86_64
MODE = headless
LANE = seen
ARCHIVE = hydrogen-r2-amd64
CLAUSES =

.PHONY: setup
setup:
	sh scripts/setup-dev

.PHONY: check
check:
	sh scripts/check

.PHONY: lint
lint:
	shellcheck -s sh scripts/setup-dev scripts/prepare-network-stdlib scripts/check scripts/native scripts/artifact scripts/artifact-selftest scripts/box scripts/accept scripts/assembly oracle/source-oracle
	shellcheck -x -P oracle/harness/wpt/linux -s sh --enable=check-extra-masked-returns oracle/harness/wpt/linux/*.sh
	shellcheck -x -P . -s sh --enable=check-extra-masked-returns oracle/harness/engine-js/*.sh oracle/harness/engine-page/*.sh oracle/harness/engine-wasm/*.sh
	shellcheck -x -P . -s sh --enable=check-extra-masked-returns oracle/harness/engine-host/*.sh oracle/harness/native-shadowdriver/linux/*.sh oracle/launch/contract/shadowdriver/*.sh

.PHONY: native native-test native-release
native native-test native-release:
	sh scripts/native $@

.PHONY: native-contracts native-compare
native-contracts native-compare: native
	sh oracle/harness/wpt/linux/compare.sh $@

.PHONY: native-qualify-web
native-qualify-web: native-contracts
	sh oracle/harness/wpt/linux/qualify.sh

.PHONY: test
test: check

.PHONY: test-ci
test-ci:
	cargo test --locked -p cert-verify -p tls-client
	python3 -B oracle/harness/cert-verify/selftest.py

.PHONY: openssl-reference
openssl-reference:
	command -v openssl >/dev/null || { echo "openssl-reference needs an explicitly installed openssl" >&2; exit 1; }
	mkdir -p .work/tmp
	TMPDIR=$(CURDIR)/.work/tmp CARGO_TARGET_DIR=$(CURDIR)/.work/tmp/target RUSTC_WRAPPER=kache cargo test --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch --test openssl_reference -- --ignored

.PHONY: https-suites-openssl-reference
https-suites-openssl-reference:
	python3 -B oracle/harness/https/suites_openssl_reference.py

.PHONY: artifact-selftest
artifact-selftest:
	sh scripts/artifact-selftest

.PHONY: oracle-launch
oracle-launch:
	python3 -B oracle/launch/launch.py --arch $(ARCH) --mode $(MODE)

.PHONY: oracle-gate-a
oracle-gate-a:
	sh oracle/source-oracle image ensure-source gate-a

.PHONY: contract
contract:
	python3 -B oracle/launch/contract/contract.py --archive '$(ARCHIVE)' --clauses '$(CLAUSES)'

.PHONY: contract-selftest
contract-selftest:
	python3 -B oracle/launch/contract/selftest.py

.PHONY: census
census:
	python3 -B oracle/probes/census/census.py

.PHONY: box
box:
	sh scripts/box "$(BOX)" "$(LANE)"

.PHONY: accept
accept:
	sh scripts/accept "$(BOX)"

.PHONY: box-fuzz
box-fuzz:
	SEED="$(SEED)" CASES="$(CASES)" INJECT="$(INJECT)" sh scripts/box "$(BOX)" fuzz

.PHONY: assembly
assembly:
	sh scripts/assembly "$(A)"

.PHONY: abi-check
abi-check:
	sh scripts/assembly "$(A)" abi-check

.PHONY: capability-probes
capability-probes:
	python3 -B oracle/probes/capability/run.py $(PROBE_ARGS)

.PHONY: persona-inventory
persona-inventory:
	python3 -B oracle/probes/persona/run.py $(PROBE_ARGS)

.PHONY: oracle-equivalence
oracle-equivalence:
	python3 -B oracle/probes/equivalence/run.py --rebuild '$(REBUILD)' $(EQUIVALENCE_ARGS)

.PHONY: zlib-harness
zlib-harness:
	mkdir -p .work/tmp/zlib
	docker run --rm --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/zlib $$(sh oracle/source-oracle image-tag) python3 -B /lane/oracle/harness/zlib/build.py

.PHONY: numerics-harness
numerics-harness:
	mkdir -p .work/tmp/numerics
	set -e; image=$$(sh oracle/source-oracle image-tag); docker run --rm --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/numerics "$$image" python3 -B /lane/oracle/harness/numerics/build_json.py
	set -e; image=$$(sh oracle/source-oracle image-tag); docker run --rm --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/numerics "$$image" python3 -B /lane/oracle/harness/numerics/build.py

.PHONY: url-harness
url-harness:
	mkdir -p .work/tmp/url
	set -e; image=$$(sh oracle/source-oracle image-tag); docker run --rm --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/url "$$image" python3 -B /lane/oracle/harness/url/build.py

.PHONY: checksums-harness
checksums-harness:
	mkdir -p .work/tmp/checksums
	docker run --rm --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/checksums $$(sh oracle/source-oracle image-tag) python3 -B /lane/oracle/harness/checksums/build.py
.PHONY: runtime-harness
runtime-harness:
	mkdir -p .work/tmp/runtime
	docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/runtime $$(sh oracle/source-oracle image-tag) python3 -B /lane/oracle/harness/runtime/build.py
.PHONY: zstd-harness
zstd-harness:
	mkdir -p .work/tmp/zstd
	docker run --rm --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/zstd $$(sh oracle/source-oracle image-tag) python3 -B /lane/oracle/harness/zstd/build.py

.PHONY: png-harness
png-harness:
	mkdir -p .work/tmp/png
	docker run --rm --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/png $$(sh oracle/source-oracle image-tag) python3 -B /lane/oracle/harness/png/build.py

.PHONY: png-anchor
png-anchor:
	python3 -B oracle/harness/png/anchor.py

.PHONY: zlib-anchor
zlib-anchor:
	PYTHONPATH=oracle/harness/zlib python3 -B oracle/harness/zlib/anchor.py
	python3 -B oracle/probes/capability/run.py
.PHONY: abi-census
abi-census:
	python3 -B oracle/probes/abi/census.py
.PHONY: cdp-trace
cdp-trace:
	python3 -B oracle/probes/cdp/run.py

.PHONY: devtools-endpoint-oracle
devtools-endpoint-oracle:
	python3 -B oracle/harness/devtools-endpoint/daemon.py

.PHONY: devtools-endpoint-record
devtools-endpoint-record:
	CARGO_TARGET_DIR=$(CURDIR)/.work/tmp/target RUSTC_WRAPPER=kache cargo build --locked --offline --target x86_64-unknown-linux-musl -p devtools-endpoint
	python3 -B oracle/harness/devtools-endpoint/record.py

.PHONY: brotli-harness
brotli-harness:
	mkdir -p .work/tmp/brotli
	docker run --rm --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/brotli $$(sh oracle/source-oracle image-tag) python3 -B /lane/oracle/harness/brotli/build.py

.PHONY: brotli-anchor
brotli-anchor:
	PYTHONPATH=oracle/harness/brotli python3 -B oracle/harness/brotli/anchor.py

.PHONY: leveldb-harness
leveldb-harness:
	mkdir -p .work/tmp/leveldb
	docker run --rm --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/leveldb $$(sh oracle/source-oracle image-tag) python3 -B /lane/oracle/harness/leveldb/build.py

.PHONY: leveldb-record
leveldb-record:
	python3 -B oracle/harness/leveldb/record.py

.PHONY: leveldb-anchor
leveldb-anchor:
	python3 -B oracle/harness/leveldb/anchor.py

.PHONY: encoding-harness
encoding-harness:
	mkdir -p .work/tmp/encoding
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/encoding "$$tag" python3 -B /lane/oracle/harness/encoding/build.py

.PHONY: zstd-anchor
zstd-anchor:
	PYTHONPATH=oracle/harness/zstd python3 -B oracle/harness/zstd/anchor.py

.PHONY: compression-misc-harness
compression-misc-harness:
	mkdir -p .work/tmp/compression-misc
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/compression-misc "$$tag" python3 -B /lane/oracle/harness/compression-misc/build.py

.PHONY: compression-misc-record
compression-misc-record:
	PYTHONPATH=oracle/harness/compression-misc python3 -B oracle/harness/compression-misc/record.py

.PHONY: compression-misc-anchor
compression-misc-anchor:
	PYTHONPATH=oracle/harness/compression-misc python3 -B oracle/harness/compression-misc/anchor.py

.PHONY: protobuf-harness
protobuf-harness:
	mkdir -p .work/tmp/protobuf
	docker run --rm --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/protobuf $$(sh oracle/source-oracle image-tag) python3 -B /lane/oracle/harness/protobuf/build.py

.PHONY: http1-harness
http1-harness:
	mkdir -p .work/tmp/http1
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/http1 "$$tag" python3 -B /lane/oracle/harness/http1/build.py

.PHONY: http1-record
http1-record:
	python3 -B oracle/harness/http1/record.py

.PHONY: socks-egress-harness
socks-egress-harness:
	mkdir -p .work/tmp/socks-egress
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/socks-egress "$$tag" python3 -B /lane/oracle/harness/socks-egress/build.py

.PHONY: socks-egress-record
socks-egress-record:
	python3 -B oracle/harness/socks-egress/record.py

.PHONY: http1-anchor
http1-anchor:
	PYTHONPATH=oracle/harness/http1 python3 -B oracle/harness/http1/anchor.py

.PHONY: http1-netlog
http1-netlog:
	python3 -B oracle/harness/http1/netlog.py

.PHONY: http1-netlog-browser
http1-netlog-browser:
	python3 -B oracle/harness/http1/netlog-browser.py

.PHONY: http2-harness
http2-harness:
	mkdir -p .work/tmp/http2
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/http2 "$$tag" python3 -B /lane/oracle/harness/http2/build.py

.PHONY: http2-record
http2-record:
	PYTHONPATH=oracle/harness/http2 python3 -B oracle/harness/http2/record.py

.PHONY: http2-anchor
http2-anchor:
	PYTHONPATH=oracle/harness/http2 python3 -B oracle/harness/http2/anchor.py

.PHONY: http2-netlog
http2-netlog:
	python3 -B oracle/harness/http2/netlog.py

.PHONY: websocket-harness
websocket-harness:
	mkdir -p .work/tmp/websocket
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/websocket "$$tag" python3 -B /lane/oracle/harness/websocket/build.py

.PHONY: websocket-record
websocket-record:
	PYTHONPATH=oracle/harness/websocket python3 -B oracle/harness/websocket/record.py

.PHONY: websocket-live
websocket-live:
	python3 -B oracle/harness/websocket/live.py

.PHONY: websocket-anchor
websocket-anchor:
	PYTHONPATH=oracle/harness/websocket python3 -B oracle/harness/websocket/anchor.py

.PHONY: cookies-harness
cookies-harness:
	mkdir -p .work/tmp/cookies
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/cookies "$$tag" python3 -B /lane/oracle/harness/cookies/build.py

.PHONY: cookies-record
cookies-record:
	PYTHONPATH=oracle/harness/cookies python3 -B oracle/harness/cookies/record.py

.PHONY: cookies-anchor
cookies-anchor:
	PYTHONPATH=oracle/harness/cookies python3 -B oracle/harness/cookies/anchor.py

.PHONY: http-cache-harness
http-cache-harness:
	mkdir -p .work/tmp/http-cache
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/http-cache "$$tag" python3 -B /lane/oracle/harness/http-cache/build.py

.PHONY: http-cache-record
http-cache-record:
	PYTHONPATH=oracle/harness/http-cache python3 -B oracle/harness/http-cache/record.py

.PHONY: fetch-harness
fetch-harness:
	mkdir -p .work/tmp/fetch
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/fetch "$$tag" python3 -B /lane/oracle/harness/fetch/build.py

.PHONY: fetch-record
fetch-record:
	PYTHONPATH=oracle/harness/fetch python3 -B oracle/harness/fetch/record.py

.PHONY: net-policy-harness
net-policy-harness:
	mkdir -p .work/tmp/net-policy
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/net-policy "$$tag" python3 -B /lane/oracle/harness/net-policy/build.py

.PHONY: net-policy-record
net-policy-record:
	PYTHONPATH=oracle/harness/net-policy python3 -B oracle/harness/net-policy/record.py

.PHONY: media-demux-harness
media-demux-harness:
	mkdir -p .work/tmp/media-demux
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/media-demux "$$tag" python3 -B /lane/oracle/harness/media-demux/build.py

.PHONY: media-demux-record
media-demux-record:
	python3 -B oracle/harness/media-demux/record.py

.PHONY: media-demux-anchor
media-demux-anchor:
	PYTHONPATH=oracle/harness/media-demux python3 -B oracle/harness/media-demux/anchor.py

.PHONY: cert-verify-harness
cert-verify-harness:
	mkdir -p .work/tmp/cert-verify
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/cert-verify "$$tag" python3 -B /lane/oracle/harness/cert-verify/build.py

.PHONY: cert-verify-record
cert-verify-record:
	mkdir -p .work/tmp/cert-verify
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --user "$$(id -u):$$(id -g)" --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/cert-verify -w /lane/oracle/harness/cert-verify "$$tag" python3 -B cases.py /work/src /lane/.work/tmp/cert-verify/cases.bin
	python3 -B oracle/harness/cert-verify/record.py

.PHONY: cert-verify-trust-data
cert-verify-trust-data:
	.work/tmp/cert-verify/oracle --dump-trust-data > crates/cert-verify/data/trust-data.txt.tmp
	mv crates/cert-verify/data/trust-data.txt.tmp crates/cert-verify/data/trust-data.txt

.PHONY: cert-verify-anchor
cert-verify-anchor:
	python3 -B oracle/harness/cert-verify/anchor.py

.PHONY: tls-handshake-harness
tls-handshake-harness:
	mkdir -p .work/tmp/tls-handshake
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/tls-handshake "$$tag" python3 -B /lane/oracle/harness/tls-handshake/build.py

.PHONY: tls-handshake-record
tls-handshake-record:
	python3 -B oracle/harness/tls-handshake/record.py

.PHONY: tls-handshake-anchor
tls-handshake-anchor:
	PYTHONPATH=oracle/harness/tls-handshake python3 -B oracle/harness/tls-handshake/anchor.py

.PHONY: tls-handshake-ml-dsa-anchor
tls-handshake-ml-dsa-anchor:
	mkdir -p .work/tmp
	TMPDIR=$(CURDIR)/.work/tmp CARGO_TARGET_DIR=$(CURDIR)/.work/tmp/target RUSTC_WRAPPER=kache cargo build --locked --offline --target x86_64-unknown-linux-musl -p tls-client --example handshake_peer
	python3 -B oracle/harness/tls-handshake/ml_dsa_anchor.py

.PHONY: https-fixture
https-fixture:
	python3 -B oracle/harness/https/fixture.py build

.PHONY: https-fixture-inspect
https-fixture-inspect:
	python3 -B oracle/harness/https/fixture.py inspect

.PHONY: https-fixture-witness
https-fixture-witness:
	python3 -B oracle/harness/https/witness.py

.PHONY: https-netlog
https-netlog:
	python3 -B oracle/harness/https/netlog.py

.PHONY: https-netlog-failures
https-netlog-failures:
	python3 -B oracle/harness/https/netlog_failures.py

.PHONY: https-network
https-network:
	python3 -B oracle/harness/https/network.py

.PHONY: https-page-navigate
https-page-navigate:
	python3 -B oracle/harness/https/page_navigate.py

.PHONY: https-document-service
https-document-service:
	python3 -B oracle/harness/https/document_service.py

.PHONY: https-document-service-idle
https-document-service-idle:
	python3 -B oracle/harness/https/document_service.py --idle

.PHONY: https-document-service-cookies
https-document-service-cookies:
	python3 -B oracle/harness/https/document_service.py --cookies

.PHONY: https-document-service-bodies
https-document-service-bodies:
	python3 -B oracle/harness/https/document_service.py --bodies

.PHONY: https-document-redirects
https-document-redirects:
	python3 -B oracle/harness/https/document_redirects.py

.PHONY: https-h2-navigation
https-h2-navigation:
	python3 -B oracle/harness/https/h2_navigation.py

.PHONY: https-misdirected-h2
https-misdirected-h2:
	python3 -B oracle/harness/https/misdirected_h2.py

.PHONY: https-h2-idle
https-h2-idle:
	python3 -B oracle/harness/https/h2_idle.py

.PHONY: https-h2-errors
https-h2-errors:
	python3 -B oracle/harness/https/h2_errors.py

.PHONY: https-h2-body-errors
https-h2-body-errors:
	python3 -B oracle/harness/https/h2_body_errors.py

.PHONY: https-h2-transfer
https-h2-transfer:
	python3 -B oracle/harness/https/h2_transfer.py

.PHONY: https-h2-upload
https-h2-upload:
	python3 -B oracle/harness/https/h2_upload.py

.PHONY: https-same-origin-form
https-same-origin-form:
	python3 -B oracle/harness/https/same_origin_form.py

.PHONY: https-h2-refused
https-h2-refused:
	python3 -B oracle/harness/https/h2_refused.py

.PHONY: https-h2-http1-required
https-h2-http1-required:
	python3 -B oracle/harness/https/h2_http1_required.py

.PHONY: https-h2-goaway
https-h2-goaway:
	python3 -B oracle/harness/https/h2_goaway.py

.PHONY: https-h2-upload-replay
https-h2-upload-replay:
	python3 -B oracle/harness/https/h2_upload_replay.py

.PHONY: https-h2-stream-upload
https-h2-stream-upload:
	python3 -B oracle/harness/https/h2_stream_upload.py

.PHONY: jpeg-decode-harness
jpeg-decode-harness:
	mkdir -p .work/tmp/jpeg-decode
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/jpeg-decode "$$tag" python3 -B /lane/oracle/harness/jpeg-decode/build.py

.PHONY: shaping-harness
shaping-harness:
	mkdir -p .work/tmp/shaping
	tag=$$(sh oracle/source-oracle image-tag) && uid=$$(id -u) && gid=$$(id -g) && docker run --rm --network none --user "$$uid:$$gid" --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount "type=bind,src=$(CURDIR),dst=/lane" -e TMPDIR=/lane/.work/tmp/shaping "$$tag" python3 -B /lane/oracle/harness/shaping/build.py

.PHONY: shaping-record
shaping-record:
	PYTHONPATH=oracle/harness python3 -B oracle/harness/shaping/record.py

.PHONY: shaping-anchor
shaping-anchor:
	PYTHONPATH=oracle/harness python3 -B oracle/harness/shaping/anchor.py

.PHONY: jpeg-decode-anchor
jpeg-decode-anchor:
	PYTHONPATH=oracle/harness/jpeg-decode python3 -B oracle/harness/jpeg-decode/anchor.py

.PHONY: jpeg-decode-record
jpeg-decode-record:
	PYTHONPATH=oracle/harness/jpeg-decode python3 -B oracle/harness/jpeg-decode/record.py

.PHONY: jpeg-encode-harness
jpeg-encode-harness:
	mkdir -p .work/tmp/jpeg-encode
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/jpeg-encode "$$tag" python3 -B /lane/oracle/harness/jpeg-encode/build.py

.PHONY: jpeg-encode-anchor
jpeg-encode-anchor:
	PYTHONPATH=oracle/harness/jpeg-encode python3 -B oracle/harness/jpeg-encode/anchor.py

.PHONY: jpeg-encode-record
jpeg-encode-record:
	PYTHONPATH=oracle/harness/jpeg-encode python3 -B oracle/harness/jpeg-encode/record.py

.PHONY: regex-harness
regex-harness:
	mkdir -p .work/tmp/regex
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/regex "$$tag" python3 -B /lane/oracle/harness/regex/build.py

.PHONY: regex-record
regex-record:
	PYTHONPATH=oracle/harness/regex python3 -B oracle/harness/regex/record.py

.PHONY: regex-anchor
regex-anchor:
	PYTHONPATH=oracle/harness/regex python3 -B oracle/harness/regex/anchor.py
.PHONY: webp-harness
webp-harness:
	mkdir -p .work/tmp/webp
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/webp "$$tag" python3 -B /lane/oracle/harness/webp/build.py

.PHONY: webp-record
webp-record:
	PYTHONPATH=oracle/harness/webp python3 -B oracle/harness/webp/record.py

.PHONY: webp-anchor
webp-anchor:
	PYTHONPATH=oracle/harness/webp python3 -B oracle/harness/webp/anchor.py
.PHONY: zip-harness
zip-harness:
	mkdir -p .work/tmp/zip
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/zip "$$tag" python3 -B /lane/oracle/harness/zip/build.py

.PHONY: zip-record
zip-record:
	PYTHONPATH=oracle/harness/zip python3 -B oracle/harness/zip/record.py

.PHONY: zip-anchor
zip-anchor:
	PYTHONPATH=oracle/harness/zip python3 -B oracle/harness/zip/anchor.py

.PHONY: structured-data-harness
structured-data-harness:
	mkdir -p .work/tmp/structured-data
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/structured-data "$$tag" python3 -B /lane/oracle/harness/structured-data/build.py

.PHONY: structured-data-record
structured-data-record:
	PYTHONPATH=oracle/harness/structured-data python3 -B oracle/harness/structured-data/record.py

.PHONY: structured-data-anchor
structured-data-anchor:
	PYTHONPATH=oracle/harness/structured-data python3 -B oracle/harness/structured-data/anchor.py

.PHONY: gif-harness
gif-harness:
	mkdir -p .work/tmp/gif
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/gif "$$tag" python3 -B /lane/oracle/harness/gif/build.py

.PHONY: gif-record
gif-record:
	PYTHONPATH=oracle/harness/gif python3 -B oracle/harness/gif/record.py

.PHONY: gif-anchor
gif-anchor:
	PYTHONPATH=oracle/harness/gif python3 -B oracle/harness/gif/anchor.py
.PHONY: sqlite-harness
sqlite-harness:
	mkdir -p .work/tmp/sqlite
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane -e TMPDIR=/lane/.work/tmp/sqlite "$$tag" python3 -B /lane/oracle/harness/sqlite/build.py

.PHONY: sqlite-record
sqlite-record:
	python3 -B oracle/harness/sqlite/record.py

.PHONY: sqlite-anchor
sqlite-anchor:
	python3 -B oracle/harness/sqlite/anchor.py

.PHONY: clean
clean:
	@for artifact in ./target; do \
	  if test -L "$$artifact" || { test -e "$$artifact" && ! test -d "$$artifact"; }; then \
	    printf 'make clean: %s must be a local build directory\n' "$$artifact" >&2; exit 1; \
	  fi; \
	done
	rm -rf -- ./target

.PHONY: sandbox-harness sandbox-record sandbox-anchor sandbox-rules
sandbox-record:
	python3 -B oracle/harness/sandbox/record.py

sandbox-anchor:
	python3 -B oracle/harness/sandbox/anchor.py

sandbox-rules:
	mkdir -p .work/tmp/sandbox
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --user "$$(id -u):$$(id -g)" --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src="$(CURDIR)",dst=/lane -e TMPDIR=/lane/.work/tmp/sandbox "$$tag" python3 -B /lane/oracle/harness/sandbox/build.py export
	python3 -B oracle/harness/sandbox/generate.py

sandbox-harness:
	mkdir -p .work/tmp/sandbox
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --user "$$(id -u):$$(id -g)" --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src="$(CURDIR)",dst=/lane -e TMPDIR=/lane/.work/tmp/sandbox "$$tag" python3 -B /lane/oracle/harness/sandbox/build.py

.PHONY: glyph-outlines-harness glyph-outlines-record glyph-outlines-anchor
glyph-outlines-harness:
	mkdir -p .work/tmp/glyph-outlines
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane "$$tag" sh -c 'trap "chown -R $$1:$$2 /lane/.work/tmp/glyph-outlines" EXIT; python3 -B /lane/oracle/harness/glyph-outlines/build.py' sh "$$(id -u)" "$$(id -g)"

glyph-outlines-record:
	python3 -B oracle/harness/glyph-outlines/record.py

glyph-outlines-anchor:
	python3 -B oracle/harness/glyph-outlines/anchor.py

.PHONY: color-harness color-record color-anchor
color-harness:
	mkdir -p .work/tmp/color
	tag=$$(sh oracle/source-oracle image-tag) && uid=$$(id -u) && gid=$$(id -g) && docker run --rm --user "$$uid:$$gid" --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src="$(CURDIR)",dst=/lane "$$tag" python3 -B /lane/oracle/harness/color/build.py

color-record:
	python3 -B oracle/harness/color/record.py

color-anchor:
	python3 -B oracle/harness/color/anchor.py
.PHONY: bmp-ico-harness bmp-ico-record bmp-ico-anchor
bmp-ico-harness:
	mkdir -p .work/tmp/bmp-ico
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --user "$$(id -u):$$(id -g)" --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane "$$tag" python3 -B /lane/oracle/harness/bmp-ico/build.py

bmp-ico-record:
	python3 -B oracle/harness/bmp-ico/record.py

bmp-ico-anchor:
	python3 -B oracle/harness/bmp-ico/anchor.py
.PHONY: font-match-harness font-match-record font-match-anchor
font-match-harness:
	mkdir -p .work/tmp/font-match
	TMPDIR="$(CURDIR)/.work/tmp" python3 -B oracle/harness/font-match/assets.py
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --user "$$(id -u):$$(id -g)" --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount "type=bind,src=$(CURDIR),dst=/lane" -e TMPDIR=/lane/.work/tmp/font-match "$$tag" python3 -B /lane/oracle/harness/font-match/build.py

font-match-record:
	python3 -B oracle/harness/font-match/record.py

font-match-anchor:
	python3 -B oracle/harness/font-match/anchor.py

.PHONY: font-match-embedded
font-match-embedded:
	TMPDIR="$(CURDIR)/.work/tmp" CARGO_TARGET_DIR="$(CURDIR)/.work/tmp/target" RUSTC_WRAPPER=kache FONT_MATCH_ASSETS="$(CURDIR)/.work/tmp/font-match/assets" cargo test --locked --offline --target x86_64-unknown-linux-musl -p font-match --features embedded-fonts
.PHONY: glyph-masks-harness glyph-masks-record glyph-masks-anchor
glyph-masks-harness:
	mkdir -p .work/tmp/glyph-masks
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --user "$$(id -u):$$(id -g)" --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane "$$tag" python3 -B /lane/oracle/harness/glyph-masks/build.py

glyph-masks-record:
	python3 -B oracle/harness/glyph-masks/record.py

glyph-masks-anchor:
	python3 -B oracle/harness/glyph-masks/anchor.py

.PHONY: font-subset-harness font-subset-record font-subset-anchor
font-subset-harness:
	mkdir -p .work/tmp/font-subset
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --user "$$(id -u):$$(id -g)" --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount "type=bind,src=$(CURDIR),dst=/lane" "$$tag" python3 -B /lane/oracle/harness/font-subset/build.py

font-subset-record:
	python3 -B oracle/harness/font-subset/record_goldens.py

font-subset-anchor:
	python3 -B oracle/harness/font-subset/anchor.py

.PHONY: yuv-harness yuv-record yuv-anchor
yuv-harness:
	mkdir -p .work/tmp/yuv
	tag=$$(sh oracle/source-oracle image-tag) && uid=$$(id -u) && gid=$$(id -g) && docker run --rm --network none --user "$$uid:$$gid" --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount "type=bind,src=$(CURDIR),dst=/lane" "$$tag" python3 -B /lane/oracle/harness/yuv/build.py

yuv-record:
	python3 -B oracle/harness/yuv/record.py

yuv-anchor:
	python3 -B oracle/harness/yuv/anchor.py
.PHONY: font-sanitize-harness font-sanitize-record font-sanitize-anchor
font-sanitize-harness:
	mkdir -p .work/tmp/font-sanitize
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --user "$$(id -u):$$(id -g)" --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount type=bind,src=$(CURDIR),dst=/lane "$$tag" python3 -B /lane/oracle/harness/font-sanitize/build.py

font-sanitize-record:
	python3 -B oracle/harness/font-sanitize/record.py

font-sanitize-anchor:
	python3 -B oracle/harness/font-sanitize/anchor.py

.PHONY: audio-dsp-harness audio-dsp-record audio-dsp-anchor
audio-dsp-harness:
	mkdir -p .work/tmp/audio-dsp
	tag=$$(sh oracle/source-oracle image-tag) && uid=$$(id -u) && gid=$$(id -g) && docker run --rm --network none --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount "type=bind,src=$(CURDIR),dst=/lane" -e "AUDIO_DSP_UID=$$uid" -e "AUDIO_DSP_GID=$$gid" "$$tag" python3 -B /lane/oracle/harness/audio-dsp/build.py

audio-dsp-record:
	python3 -B oracle/harness/audio-dsp/record.py

audio-dsp-anchor:
	python3 -B oracle/harness/audio-dsp/anchor.py

.PHONY: audio-decode-harness audio-decode-record audio-decode-anchor audio-decode-pcm-anchor
audio-decode-harness:
	mkdir -p .work/tmp/audio-decode
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none --user "$$(id -u):$$(id -g)" --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly --mount "type=bind,src=$(CURDIR),dst=/lane" -e TMPDIR=/lane/.work/tmp/audio-decode "$$tag" python3 -B /lane/oracle/harness/audio-decode/build.py

audio-decode-record:
	python3 -B oracle/harness/audio-decode/record.py

audio-decode-anchor:
	python3 -B oracle/harness/audio-decode/anchor.py

audio-decode-pcm-anchor:
	python3 -B oracle/harness/audio-decode/anchor.py --ordinary
.PHONY: video-harness video-record video-av1-anchor video-h264-anchor video-vpx-anchor
video-harness:
	mkdir -p .work/tmp/video
	tag=$$(sh oracle/source-oracle image-tag) && uid=$$(id -u) && gid=$$(id -g) && docker run --rm --network none --user "$$uid:$$gid" -v manganese-oracle-work-amd64:/work:ro -v "$(CURDIR):/lane" -w /work/out/chromium-wayland-release "$$tag" python3 -B /lane/oracle/harness/video/build.py
	cd .work/tmp/video/first && sha256sum -c ../../../../crates/video-frame/archives.sha256

video-record:
	python3 -B oracle/harness/video/browser.py
	python3 -B oracle/harness/video/corpus.py

video-av1-anchor video-h264-anchor video-vpx-anchor:
	python3 -B oracle/harness/video/anchor.py $(@:-anchor=)

.PHONY: video-static
video-static:
	python3 -B oracle/harness/video/static.py
.PHONY: mojo-harness mojo-record mojo-anchor
mojo-harness:
	mkdir -p .work/tmp/mojo
	tag=$$(sh oracle/source-oracle image-tag) && uid=$$(id -u) && gid=$$(id -g) && \
	docker run --rm --network none --user "$$uid:$$gid" \
		--mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly \
		--mount "type=bind,src=$(CURDIR),dst=/lane" "$$tag" python3 -B /lane/oracle/harness/mojo/build.py

mojo-record:
	python3 -B oracle/harness/mojo/record.py

mojo-anchor:
	python3 -B oracle/harness/mojo/anchor.py

.PHONY: compositor-harness compositor-record compositor-anchor
compositor-harness:
	sh oracle/harness/compositor/build

compositor-record:
	python3 -B oracle/harness/compositor/record.py

compositor-anchor:
	python3 -B oracle/harness/compositor/anchor.py

.PHONY: svg-harness svg-record svg-anchor
svg-harness:
	sh oracle/harness/svg/build

svg-record:
	python3 -B oracle/harness/svg/record.py

svg-anchor:
	python3 -B oracle/harness/svg/anchor.py

.PHONY: jxl-harness jxl-record jxl-anchor
jxl-harness:
	mkdir -p .work/tmp/jxl
	tag=$$(sh oracle/source-oracle image-tag) && docker run --rm --network none -v manganese-oracle-work-amd64:/work:ro -v "$(CURDIR):/lane" "$$tag" sh -c 'trap "chown -R $$1:$$2 /lane/.work/tmp/jxl" EXIT; python3 -B /lane/oracle/harness/jxl/build.py' sh "$$(id -u)" "$$(id -g)"

jxl-record:
	python3 -B oracle/harness/jxl/fixtures.py
	python3 -B oracle/harness/jxl/record.py

jxl-anchor:
	python3 -B oracle/harness/jxl/anchor.py

.PHONY: webgl-harness webgl-record webgl-anchor
webgl-harness:
	mkdir -p .work/tmp/webgl
	kache rustc --edition=2024 --target x86_64-unknown-linux-musl -C linker=cc -C link-arg=-fuse-ld=mold oracle/harness/webgl/oracle.rs -o .work/tmp/webgl/oracle

webgl-record:
	python3 -B oracle/harness/webgl/browser.py python3 -B oracle/harness/webgl/record.py

webgl-anchor:
	python3 -B oracle/harness/webgl/browser.py python3 -B oracle/harness/webgl/anchor.py

.PHONY: webgl2-harness webgl2-record webgl2-anchor
webgl2-harness:
	mkdir -p .work/tmp/webgl2
	kache rustc --edition=2024 --target x86_64-unknown-linux-musl -C linker=cc -C link-arg=-fuse-ld=mold oracle/harness/webgl2/oracle.rs -o .work/tmp/webgl2/oracle

webgl2-record:
	python3 -B oracle/harness/webgl2/browser.py python3 -B oracle/harness/webgl2/record.py

webgl2-anchor:
	python3 -B oracle/harness/webgl2/browser.py python3 -B oracle/harness/webgl2/anchor.py
