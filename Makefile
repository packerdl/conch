.PHONY: install uninstall check

install:
	cargo install --path . --locked
	orch skill install

uninstall:
	orch skill uninstall
	cargo uninstall agent-orchestration

check:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	cargo test
