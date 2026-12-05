.PHONY: install uninstall check

install:
	cargo install --path . --locked
	conch skill install

uninstall:
	conch skill uninstall
	cargo uninstall conch

check:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	cargo test
