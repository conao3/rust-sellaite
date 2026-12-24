GENERATED := .leanfran leanfran.lock leanfran.manifest.json

.PHONY: check
check:
	nix fmt -- --ci
	cargo clippy --all-targets -- -D warnings
	cargo deny --locked check advisories licenses sources
	leanfran --lang rust check --require proved
	leankeel --output text source check-source --config leankeel.toml --paths .leanfran/rust/workspace/LeanRustGen/Embed
	git diff --exit-code -- $(GENERATED)
	test -z "$$(git ls-files --others --exclude-standard -- $(GENERATED))"
	cargo run --quiet -- schema get-sdl --output text | diff -u schema.graphql -
	cargo test

.PHONY: audit
audit:
	leanfran --lang rust sync
	lake -d audit build --wfail

.PHONY: format
format:
	nix fmt
