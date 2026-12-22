.PHONY: check
check:
	nix fmt -- --ci
	cargo clippy --all-targets -- -D warnings
	cargo deny --locked check advisories licenses sources
	lake -d lean build --wfail
	leankeel --output text source check-source --config leankeel.toml --paths lean/LeanRustGen
	git diff --exit-code -- .leanfran lean
	test -z "$$(git ls-files --others --exclude-standard -- .leanfran lean)"
	cargo run --quiet -- schema get-sdl --output text | diff -u schema.graphql -
	cargo test

.PHONY: audit
audit:
	lake -d audit build --wfail

.PHONY: format
format:
	nix fmt
